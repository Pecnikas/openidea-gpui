//! What just would refuse in a justfile, all of it at once.

use super::Disk;
use super::builtins::{CONFLICTS, CONSTANTS, builtin};
use super::parser::{Arity, Assignment, Expr, Function, Name, Prelude, Recipe, Reference, takes};
use super::scope::{Scope, Source, Sources, Target, beside, clean};
use crate::suggest::closest;
use crate::{Problem, Span};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

/// The problems of the justfile `path` with the content `text`. `disk` gives other files, `project` is where the
/// search for the justfile that imports this one ends.
pub fn check(path: &Path, text: &str, project: Option<&Path>, disk: &Disk<'_>) -> Vec<Problem> {
    let (sources, source) = Sources::new(path, text, disk);
    let scope = sources.around(&source, project);
    let mut check = Check { sources: &sources, scope: &scope, source: &source, problems: Vec::new() };
    check.files();
    check.settings();
    check.definitions();
    check.expressions();
    check.variable_cycles();
    check.dependencies();
    check.recipe_cycles();
    let mut problems = check.problems;
    problems.extend(source.file.problems.iter().cloned());
    problems.sort_by_key(|p| (p.span.start, p.span.end));
    problems.dedup();
    problems
}

struct Check<'a> {
    sources: &'a Sources<'a>,
    scope: &'a Scope,
    source: &'a Rc<Source>,
    problems: Vec<Problem>,
}

/// Something with a name, and the file and place it is defined at.
struct Defined<'a> {
    what: &'static str,
    name: &'a Name,
    systems: u8,
    from: &'a Source,
}

fn suggestion<'n>(name: &str, known: impl Iterator<Item = &'n str>) -> String {
    closest(name, known).map(|best| format!(", did you mean `{best}`?")).unwrap_or_default()
}

impl<'a> Check<'a> {
    fn error(&mut self, span: Span, message: impl Into<String>, code: &'static str) {
        self.problems.push(Problem::error(span, message, code));
    }

    fn here(&self, source: &Source) -> bool {
        source.path == self.source.path
    }

    fn all<T: 'a>(&self, of: impl Fn(&'a Source) -> &'a [T]) -> std::vec::IntoIter<(&'a Source, &'a T)> {
        let files: &'a [Rc<Source>] = &self.scope.files;
        let all: Vec<_> = files.iter().flat_map(|f| of(f).iter().map(move |t| (&**f, t))).collect();
        all.into_iter()
    }

    fn has(&self, setting: &str) -> bool {
        self.scope.files.iter().any(|f| f.file.has(setting))
    }

    /// `on line 3`, or the file for a definition elsewhere.
    fn place(&self, source: &Source, at: usize) -> String {
        if self.here(source) {
            return format!("on line {}", source.text[..at].matches('\n').count() + 1);
        }
        format!("in `{}`", source.path.file_name().unwrap_or_default().to_string_lossy())
    }

    fn files(&mut self) {
        let source: &'a Rc<Source> = self.source;
        for import in source.file.imports.iter().filter(|i| !i.glob) {
            let Some(path) = &import.path else { continue };
            let target = beside(&source.path, path);
            match self.sources.get(&target) {
                None if !import.optional => {
                    self.error(import.span.clone(), format!("could not find `{path}` to import"), "missing-file");
                }
                Some(file) if self.sources.scope(file.clone()).files.iter().any(|f| f.path == clean(&source.path)) => {
                    self.error(import.span.clone(), format!("import `{path}` is circular"), "circular-import");
                }
                _ => {}
            }
        }
        for module in &source.file.modules {
            let span = module.path.as_ref().map_or(module.name.span.clone(), |p| p.0.clone());
            let name = &module.name.text;
            match self.sources.module(source, module) {
                Target::Missing if !module.optional => {
                    self.error(span, format!("could not find source file for module `{name}`"), "missing-file");
                }
                Target::Ambiguous(files) => {
                    let files: Vec<String> = files.iter().map(|f| format!("`{f}`")).collect();
                    let message = format!("found multiple source files for module `{name}`: {}", files.join(", "));
                    self.error(span, message, "ambiguous-module");
                }
                _ => {}
            }
        }
    }

    fn settings(&mut self) {
        let all: Vec<_> = self.all(|s| &s.file.settings).collect();
        for (i, (from, setting)) in all.iter().enumerate() {
            if !self.here(from) {
                continue;
            }
            let name = &setting.name.text;
            let first = all[..i].iter().chain(all[i + 1..].iter().filter(|(f, _)| !self.here(f)));
            let systems = setting.prelude.systems();
            let mut first = first.filter(|(_, s)| s.prelude.systems() & systems != 0);
            if let Some((other, first)) = first.find(|(_, s)| s.name.text == *name) {
                let message = format!("setting `{name}` is already set {}", self.place(other, first.name.span.start));
                self.error(setting.name.span.clone(), message, "duplicate-setting");
            }
            let conflict = all[..i].iter().find(|(_, s)| {
                let pair = (name.as_str(), s.name.text.as_str());
                s.on && setting.on
                    && s.prelude.systems() & systems != 0
                    && CONFLICTS.iter().any(|&(a, b)| pair == (a, b) || pair == (b, a))
            });
            if let Some((other, conflict)) = conflict {
                let place = self.place(other, conflict.name.span.start);
                let message = format!("`{name}` is incompatible with `{}` set {place}", conflict.name.text);
                self.error(setting.name.span.clone(), message, "incompatible-settings");
            }
        }
        let source: &'a Rc<Source> = self.source;
        if !self.has("lists") && !self.scope.open {
            for feature in &source.file.lists {
                let own = |name: &String| self.all(|s| &s.file.functions).any(|(_, f)| f.name.text == *name);
                if !feature.function.as_ref().is_some_and(own) {
                    self.error(feature.span.clone(), feature.message, "lists");
                }
            }
        }
    }

    /// Names defined twice where only one can be, on a system both are for.
    fn twice(&mut self, all: &[Defined<'a>], allowed: Option<&'static str>, code: &'static str) {
        let mut by_name: HashMap<&str, Vec<&Defined<'a>>> = HashMap::new();
        for one in all {
            let named = by_name.entry(&one.name.text).or_default();
            let clash = named.iter().find(|d| {
                d.systems & one.systems != 0 && !(d.what == one.what && allowed.is_some_and(|a| self.has(a)))
            });
            if let Some(first) = clash {
                // Of two files, the open one shows it; of two lines in it, the later one.
                let (shown, other) = match (self.here(first.from), self.here(one.from)) {
                    (true, true) if first.name.span.start > one.name.span.start => (*first, one),
                    (true, false) => (*first, one),
                    _ => (one, *first),
                };
                if self.here(shown.from) {
                    let place = self.place(other.from, other.name.span.start);
                    let message = if shown.what == other.what {
                        format!("{} `{}` is already defined {place}", shown.what, one.name.text)
                    } else {
                        format!("{} `{}` has the name of the {} defined {place}", shown.what, one.name.text, other.what)
                    };
                    let hint = allowed.filter(|_| shown.what == other.what);
                    let hint = hint.map(|a| format!(" (`set {a}` allows it)")).unwrap_or_default();
                    self.problems.push(Problem::error(shown.name.span.clone(), message + &hint, code));
                }
            }
            named.push(one);
        }
    }

    fn definitions(&mut self) {
        fn defined<'a>(what: &'static str, from: &'a Source, name: &'a Name, prelude: &Prelude) -> Defined<'a> {
            Defined { what, name, systems: prelude.systems(), from }
        }
        let mut callable: Vec<Defined<'a>> = Vec::new();
        callable.extend(self.all(|s| &s.file.recipes).map(|(f, r)| defined("recipe", f, &r.name, &r.prelude)));
        callable.extend(self.all(|s| &s.file.aliases).map(|(f, a)| defined("alias", f, &a.name, &a.prelude)));
        callable.extend(self.all(|s| &s.file.modules).map(|(f, m)| defined("module", f, &m.name, &m.prelude)));
        self.twice(&callable, Some("allow-duplicate-recipes"), "duplicate-recipe");
        let variables: Vec<_> =
            self.all(|s| &s.file.assignments).map(|(f, a)| defined("variable", f, &a.name, &a.prelude)).collect();
        self.twice(&variables, Some("allow-duplicate-variables"), "duplicate-variable");
        let functions: Vec<_> =
            self.all(|s| &s.file.functions).map(|(f, a)| defined("function", f, &a.name, &a.prelude)).collect();
        self.twice(&functions, None, "duplicate-function");

        let source: &'a Rc<Source> = self.source;
        for (i, name) in source.file.unexports.iter().enumerate() {
            if source.file.unexports[..i].iter().any(|n| n.text == name.text) {
                let message = format!("variable `{}` is unexported multiple times", name.text);
                self.error(name.span.clone(), message, "duplicate-unexport");
            } else if self.all(|s| &s.file.assignments).any(|(_, a)| a.name.text == name.text) {
                let message = format!("variable `{}` is both defined and unexported", name.text);
                self.error(name.span.clone(), message, "duplicate-unexport");
            }
        }
        for function in &source.file.functions {
            self.parameters("function", &function.name, function.parameters.iter());
        }
        for alias in &source.file.aliases {
            self.alias(&alias.name, &alias.target);
        }
        let mut default: Option<u8> = None;
        for recipe in &source.file.recipes {
            self.recipe(recipe);
            if let Some(attribute) = recipe.prelude.get("default") {
                let systems = recipe.prelude.systems();
                if default.is_some_and(|d| d & systems != 0) {
                    let message = "only one recipe can have the `default` attribute";
                    self.error(attribute.name.span.clone(), message, "duplicate-default");
                }
                default = Some(default.unwrap_or(0) | systems);
            }
        }
    }

    fn alias(&mut self, name: &Name, target: &'a [Name]) {
        // Also a module can be given another name.
        let Some(last) = target.last() else { return };
        let module = self.sources.inside(self.scope, target).is_ok();
        if !module && let Some(missing) = self.unknown_recipe(target) {
            let message = format!("alias `{}` has an unknown target `{}`{}", name.text, path(target), missing);
            self.error(last.span.clone(), message, "unknown-recipe");
        }
    }

    /// Whether a path of modules ending in a recipe leads nowhere, with a hint of what was meant.
    fn unknown_recipe(&self, target: &'a [Name]) -> Option<String> {
        let (last, modules) = target.split_last()?;
        let scope = match self.sources.inside(self.scope, modules) {
            Ok(scope) => scope?,
            Err(name) => return Some(format!(": there is no module `{}`", name.text)),
        };
        let recipes = || scope.files.iter().flat_map(|f| f.file.recipes.iter()).map(|r| r.name.text.as_str());
        if scope.open || recipes().any(|r| r == last.text) {
            return None;
        }
        Some(suggestion(&last.text, recipes()))
    }

    fn parameters<'n>(&mut self, what: &str, name: &Name, parameters: impl Iterator<Item = &'n Name>) {
        let mut seen = HashSet::new();
        for parameter in parameters {
            if !seen.insert(&parameter.text) {
                let message = format!("{what} `{}` has duplicate parameter `{}`", name.text, parameter.text);
                self.error(parameter.span.clone(), message, "duplicate-parameter");
            }
        }
    }

    fn recipe(&mut self, recipe: &'a Recipe) {
        self.parameters("recipe", &recipe.name, recipe.parameters.iter().map(|p| &p.name));
        let mut default = false;
        for parameter in recipe.parameters.iter().filter(|p| !p.option) {
            default |= parameter.default.is_some();
            if default && parameter.required() {
                let message =
                    format!("required parameter `{}` follows a parameter with a default", parameter.name.text);
                self.error(parameter.name.span.clone(), message, "parameter-order");
            }
        }
        for parameter in recipe.parameters.iter().filter(|p| p.flag && p.default.is_some()) {
            let message = format!("flag parameter `{}` may not have a default", parameter.name.text);
            self.error(parameter.name.span.clone(), message, "attribute");
        }
        for pair in [("no-cd", "working-directory"), ("exit-message", "no-exit-message"), ("script", "shell")] {
            if let (Some(_), Some(second)) = (recipe.prelude.get(pair.0), recipe.prelude.get(pair.1)) {
                let message =
                    format!("recipe `{}` has both `{}` and `{}` attributes", recipe.name.text, pair.0, pair.1);
                self.error(second.name.span.clone(), message, "attribute");
            }
        }
        if let Some(signals) = recipe.prelude.get("continue") {
            for (value, signal) in signals.values.iter().filter_map(|v| Some((v, v.literal.as_deref()?))) {
                if !matches!(signal, "SIGHUP" | "SIGINT" | "SIGQUIT") {
                    let message = format!("invalid signal `{signal}`: expected `SIGHUP`, `SIGINT`, or `SIGQUIT`");
                    self.error(value.span.clone(), message, "attribute");
                }
            }
        }
        self.options(recipe);
        for argument in recipe.prelude.attributes.iter().filter(|a| a.name.text == "arg" && !recipe.broken) {
            let Some(value) = argument.values.first() else { continue };
            let Some(name) = &value.literal else { continue };
            if !recipe.parameters.iter().any(|p| p.name.text == *name) {
                let known = recipe.parameters.iter().map(|p| p.name.text.as_str());
                let message =
                    format!("recipe `{}` has no parameter `{name}`{}", recipe.name.text, suggestion(name, known));
                self.error(value.span.clone(), message, "unknown-parameter");
            }
            let key = |k: &str| argument.keys.iter().any(|(key, _)| key.text == k);
            for (key, value) in &argument.keys {
                let needs_option = matches!(key.text.as_str(), "flag" | "multiple" | "value");
                if needs_option && !["long", "short"].iter().any(|k| argument.keys.iter().any(|(o, _)| o.text == *k)) {
                    let message = format!("argument attribute `{}` only valid with `long` or `short`", key.text);
                    self.error(key.span.clone(), message, "attribute");
                } else if value.is_some() && matches!(key.text.as_str(), "flag" | "multiple") {
                    self.error(key.span.clone(), format!("attribute key `{}` takes no value", key.text), "attribute");
                } else if value.is_none() && matches!(key.text.as_str(), "help" | "max" | "min" | "pattern" | "value") {
                    self.error(key.span.clone(), format!("attribute key `{}` requires a value", key.text), "attribute");
                }
            }
            if key("flag") && (key("value") || key("pattern")) {
                let message = format!("argument `{name}` may not have both `flag` and `value` or `pattern`");
                self.error(argument.name.span.clone(), message, "attribute");
            }
        }
        if let Some(dotenv) = recipe.prelude.get("dotenv").filter(|d| d.keys.is_empty()) {
            self.error(dotenv.name.span.clone(), "attribute `dotenv` requires key `path`", "attribute");
        }
    }

    /// The names of a recipe's options, and what only options and lists of arguments can have.
    fn options(&mut self, recipe: &'a Recipe) {
        let lists = self.has("lists") || self.scope.open;
        let mut names = HashSet::new();
        for argument in recipe.prelude.attributes.iter().filter(|a| a.name.text == "arg") {
            let Some(parameter) = argument.values.first().and_then(|v| v.literal.as_deref()) else { continue };
            let arity = recipe.parameters.iter().find(|p| p.name.text == parameter).map(|p| p.arity);
            for (key, value) in &argument.keys {
                let literal = value.as_ref().and_then(|v| v.literal.as_deref());
                let span = value.as_ref().map_or(&key.span, |v| &v.span).clone();
                let kind = key.text.as_str();
                match kind {
                    "long" | "short" => {
                        let name = if value.is_none() { Some(parameter) } else { literal };
                        let Some(name) = name else { continue };
                        // `short` alone takes the first letter of the parameter.
                        let short = if value.is_none() { name.chars().take(1).collect() } else { name.to_owned() };
                        let shown = if kind == "long" { format!("--{name}") } else { format!("-{short}") };
                        let problem = if name.is_empty() {
                            format!("option name for parameter `{parameter}` is empty")
                        } else if name.starts_with('-') || name.contains('=') {
                            format!("option name for parameter `{parameter}` starts with a dash or contains `=`")
                        } else if kind == "short" && short.chars().count() > 1 {
                            format!("short option name for parameter `{parameter}` contains multiple characters")
                        } else if !names.insert(shown.clone()) {
                            format!("recipe `{}` defines option `{shown}` multiple times", recipe.name.text)
                        } else {
                            continue;
                        };
                        self.error(span, problem, "attribute");
                    }
                    "flag" | "multiple" | "min" | "max" if !lists => {
                        self.error(
                            key.span.clone(),
                            format!("argument attribute `{kind}` requires `set lists`"),
                            "lists",
                        );
                    }
                    "min" | "max" => {
                        let number = literal.is_some_and(|l| l.parse::<u64>().is_ok_and(|n| n.to_string() == l));
                        if value.is_some() && !number {
                            self.error(span, format!("`{kind}` must be a number in a string, like `'2'`"), "attribute");
                        } else if arity == Some(Arity::One) && !argument.keys.iter().any(|(k, _)| k.text == "multiple")
                        {
                            let message = format!(
                                "argument attribute `{kind}` only valid with `multiple` or a variadic parameter"
                            );
                            self.error(key.span.clone(), message, "attribute");
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn function(&self, name: &str) -> Option<&'a Function> {
        self.all(|s| &s.file.functions).map(|(_, f)| f).find(|f| f.name.text == name)
    }

    fn resolve(&mut self, expr: &Expr, parameters: &[&str]) {
        for reference in &expr.references {
            match reference {
                Reference::Backtick(_) => {}
                Reference::Variable(name) => {
                    let known = |n: &str| {
                        parameters.contains(&n)
                            || CONSTANTS.iter().any(|c| c.0 == n)
                            || self.all(|s| &s.file.assignments).any(|(_, a)| a.name.text == n)
                    };
                    if self.scope.open || known(&name.text) {
                        continue;
                    }
                    let variables = self.all(|s| &s.file.assignments).map(|(_, a)| a.name.text.as_str());
                    let hint = suggestion(&name.text, variables.chain(parameters.iter().copied()));
                    self.error(
                        name.span.clone(),
                        format!("variable `{}` not defined{hint}", name.text),
                        "unknown-variable",
                    );
                }
                Reference::Call { name, arguments } => {
                    let own = self.function(&name.text).map(|f| (f.parameters.len(), Some(f.parameters.len())));
                    let Some((min, max)) = own.or_else(|| builtin(&name.text).map(|f| (f.min, f.max))) else {
                        if !self.scope.open {
                            let own = self.all(|s| &s.file.functions).map(|(_, f)| f.name.text.as_str());
                            let hint =
                                suggestion(&name.text, own.chain(super::builtins::FUNCTIONS.iter().map(|f| f.name)));
                            let message = format!("call to unknown function `{}`{hint}", name.text);
                            self.error(name.span.clone(), message, "unknown-function");
                        }
                        continue;
                    };
                    if *arguments < min || max.is_some_and(|max| *arguments > max) {
                        let message = format!("function `{}` called with {}", name.text, takes(*arguments, min, max));
                        self.error(name.span.clone(), message, "argument-count");
                    }
                }
            }
        }
    }

    fn expressions(&mut self) {
        let source: &'a Rc<Source> = self.source;
        let file = &source.file;
        for value in file.settings.iter().flat_map(|s| &s.values).chain(file.assignments.iter().map(|a| &a.value)) {
            self.resolve(value, &[]);
        }
        for setting in &file.settings {
            setting.values.iter().for_each(|v| self.constant(v));
        }
        for function in &file.functions {
            let parameters: Vec<&str> = function.parameters.iter().map(|p| p.text.as_str()).collect();
            self.resolve(&function.body, &parameters);
        }
        for module in &file.modules {
            for value in module.prelude.attributes.iter().flat_map(|a| &a.values) {
                self.resolve(value, &[]);
            }
        }
        for recipe in &file.recipes {
            let names: Vec<&str> = recipe.parameters.iter().map(|p| p.name.text.as_str()).collect();
            for (i, default) in recipe.parameters.iter().enumerate().filter_map(|(i, p)| Some((i, p.default.as_ref()?)))
            {
                self.resolve(default, &names[..i]);
            }
            if recipe.broken {
                // Its parameters aren't known.
                continue;
            }
            for attribute in &recipe.prelude.attributes {
                let name = attribute.name.text.as_str();
                let scope = if matches!(name, "doc" | "env") { &[] } else { names.as_slice() };
                attribute.values.iter().for_each(|v| self.resolve(v, scope));
                if name == "doc" {
                    attribute.values.iter().for_each(|v| self.constant(v));
                }
                for (key, value) in &attribute.keys {
                    let Some(value) = value else { continue };
                    let constant = matches!(key.text.as_str(), "help" | "pattern");
                    let argument = attribute.values.first().and_then(|v| v.literal.as_deref());
                    // The value of an option can name the parameters before it.
                    let before = names.iter().position(|n| Some(*n) == argument).unwrap_or(names.len());
                    self.resolve(
                        value,
                        if name != "arg" {
                            &names
                        } else if constant {
                            &[]
                        } else {
                            &names[..before]
                        },
                    );
                    if constant {
                        self.constant(value);
                    }
                }
            }
            recipe.dependencies.iter().flat_map(|d| &d.arguments).for_each(|e| self.resolve(e, &names));
            self.body(recipe, &names);
        }
    }

    fn body(&mut self, recipe: &Recipe, names: &[&str]) {
        let text = |line: &super::parser::Line| line.first.clone().map_or("", |s| &self.source.text[s]);
        let script = recipe.prelude.get("shell").is_none()
            && (recipe.prelude.get("script").is_some()
                || self.has("default-script")
                || recipe.body.first().is_some_and(|l| text(l).starts_with("#!")));
        if !script && !self.scope.open {
            for name in ["cache", "extension"] {
                if let Some(attribute) = recipe.prelude.get(name) {
                    let message =
                        format!("attribute `{name}` is for scripts, but `{}` is a shell recipe", recipe.name.text);
                    self.error(attribute.name.span.clone(), message, "attribute");
                }
            }
        }
        let (guards, ignored) = (self.has("guards"), self.has("ignore-comments") && !script);
        let mut continued = false;
        for line in &recipe.body {
            let first = line.first.clone().map_or("", |s| &self.source.text[s]);
            let comment = !continued && ignored && first.starts_with('#');
            if !script
                && !continued
                && let Some(span) = &line.first
            {
                let sigils: Vec<char> = first.chars().take_while(|c| matches!(c, '-' | '?' | '@')).collect();
                if first.starts_with([' ', '\t']) {
                    let space = first.len() - first.trim_start().len();
                    self.error(
                        span.start..span.start + space,
                        "recipe line has extra leading whitespace",
                        "indentation",
                    );
                } else if guards && sigils.contains(&'?') && sigils.contains(&'-') {
                    let message = "the guard `?` and infallible `-` sigils may not be used together";
                    self.error(span.start..span.start + sigils.len(), message, "attribute");
                }
            }
            if !comment {
                line.interpolations.iter().for_each(|e| self.resolve(e, names));
            }
            continued = line.continues && !comment;
        }
    }

    /// Reports what just can't evaluate before it runs anything: settings and documentation can't use it.
    fn constant(&mut self, expr: &'a Expr) {
        if expr.conditional || self.scope.open {
            return;
        }
        for reference in &expr.references {
            let (span, message) = match reference {
                Reference::Backtick(span) => (span, "backticks can't be used here".to_owned()),
                Reference::Call { name, .. } => (&name.span, "functions can't be called here".to_owned()),
                Reference::Variable(name) if self.varies(&name.text, &mut HashSet::new()) => {
                    let message = "is not constant: its value uses a backtick or a function";
                    (&name.span, format!("variable `{}` {message}", name.text))
                }
                Reference::Variable(_) => continue,
            };
            self.error(span.clone(), message, "constant");
        }
    }

    fn varies(&self, name: &'a str, seen: &mut HashSet<&'a str>) -> bool {
        let Some((_, assignment)) = self.all(|s| &s.file.assignments).find(|(_, a)| a.name.text == name) else {
            return false;
        };
        seen.insert(name)
            && !assignment.value.conditional
            && assignment.value.references.iter().any(|r| match r {
                Reference::Variable(name) => self.varies(&name.text, seen),
                Reference::Call { .. } | Reference::Backtick(_) => true,
            })
    }

    /// The variables `expr` needs, those of the functions it calls included.
    fn needs(&self, expr: &'a Expr, parameters: &[&str], called: &mut HashSet<&'a str>, out: &mut Vec<&'a str>) {
        for reference in &expr.references {
            match reference {
                Reference::Variable(name) if !parameters.contains(&name.text.as_str()) => out.push(&name.text),
                Reference::Variable(_) | Reference::Backtick(_) => {}
                Reference::Call { name, .. } => {
                    if called.insert(&name.text)
                        && let Some(function) = self.function(&name.text)
                    {
                        let parameters: Vec<&str> = function.parameters.iter().map(|p| p.text.as_str()).collect();
                        self.needs(&function.body, &parameters, called, out);
                    }
                }
            }
        }
    }

    fn variable_cycles(&mut self) {
        let all: Vec<(&Source, &Assignment)> = self.all(|s| &s.file.assignments).collect();
        let mut index: HashMap<&str, usize> = HashMap::new();
        for (i, (_, a)) in all.iter().enumerate() {
            index.entry(&a.name.text).or_insert(i);
        }
        let edges: Vec<Vec<usize>> = all
            .iter()
            .map(|(_, a)| {
                let mut names = Vec::new();
                self.needs(&a.value, &[], &mut HashSet::new(), &mut names);
                names.iter().filter_map(|n| index.get(n).copied()).collect()
            })
            .collect();
        for cycle in cycles(&edges) {
            let Some(&at) = cycle.iter().find(|&&i| self.here(all[i].0)) else { continue };
            let name = &all[at].1.name;
            let message = if cycle.len() == 1 {
                format!("variable `{}` is defined in terms of itself", name.text)
            } else {
                let names = cycle.iter().chain(&cycle[..1]).map(|&i| all[i].1.name.text.as_str()).collect::<Vec<_>>();
                format!("variable `{}` depends on its own value: `{}`", name.text, names.join(" -> "))
            };
            self.error(name.span.clone(), message, "circular-variable");
        }
    }

    fn dependencies(&mut self) {
        let lists = self.has("lists") || self.scope.open;
        let source: &'a Rc<Source> = self.source;
        for recipe in &source.file.recipes {
            for dependency in &recipe.dependencies {
                let Some((last, modules)) = dependency.path.split_last() else { continue };
                if dependency.starred && !lists {
                    self.error(last.span.clone(), "mapped dependencies require `set lists`", "lists");
                }
                if let Some(hint) = self.unknown_recipe(&dependency.path) {
                    let name = path(&dependency.path);
                    let message = format!("recipe `{}` has unknown dependency `{name}`{hint}", recipe.name.text);
                    self.error(last.span.clone(), message, "unknown-recipe");
                    continue;
                }
                let Ok(Some(scope)) = self.sources.inside(self.scope, modules) else { continue };
                let named = scope.files.iter().flat_map(|f| &f.file.recipes);
                let named: Vec<&Recipe> = named.filter(|r| r.name.text == last.text).collect();
                let lists = scope.files.iter().any(|f| f.file.has("lists"));
                let range = |r: &Recipe| {
                    let min = r.parameters.iter().filter(|p| p.required()).count();
                    let variadic = !lists && r.parameters.iter().any(|p| p.arity != Arity::One);
                    (min, (!variadic).then_some(r.parameters.len()))
                };
                let found = dependency.arguments.len();
                let fits = |r: &&Recipe| {
                    let (min, max) = range(r);
                    r.broken || found >= min && max.is_none_or(|max| found <= max)
                };
                if let Some(first) = named.first()
                    && !named.iter().any(fits)
                {
                    let (min, max) = range(first);
                    let message = format!("dependency `{}` got {}", path(&dependency.path), takes(found, min, max));
                    self.error(last.span.clone(), message, "argument-count");
                }
            }
        }
    }

    fn recipe_cycles(&mut self) {
        let all: Vec<(&Source, &Recipe)> = self.all(|s| &s.file.recipes).collect();
        let mut index: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, (_, r)) in all.iter().enumerate() {
            index.entry(&r.name.text).or_default().push(i);
        }
        let edges: Vec<Vec<usize>> = all
            .iter()
            .map(|(_, r)| {
                let own = r.dependencies.iter().filter(|d| d.path.len() == 1);
                let named = own.filter_map(|d| index.get(d.path[0].text.as_str())).flatten();
                named.copied().filter(|&i| all[i].1.prelude.systems() & r.prelude.systems() != 0).collect()
            })
            .collect();
        for cycle in cycles(&edges) {
            // Shown at the dependency that closes it, or at one in the open file.
            let last = cycle.len() - 1;
            let shown = (0..cycle.len()).rev().find(|&i| self.here(all[cycle[i]].0));
            let Some(at) = shown else { continue };
            let recipe = all[cycle[at]].1;
            let next = &all[cycle[if at == last { 0 } else { at + 1 }]].1.name.text;
            let Some(place) = recipe.dependencies.iter().find_map(|d| d.path.last().filter(|n| n.text == *next)) else {
                continue;
            };
            let message = if cycle.len() == 1 {
                format!("recipe `{}` depends on itself", recipe.name.text)
            } else {
                let names = cycle.iter().chain(&cycle[..1]).map(|&i| all[i].1.name.text.as_str()).collect::<Vec<_>>();
                format!("recipe `{}` has circular dependency `{}`", recipe.name.text, names.join(" -> "))
            };
            self.error(place.span.clone(), message, "circular-dependency");
        }
    }
}

pub fn path(names: &[Name]) -> String {
    names.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("::")
}

/// The cycles a walk along `edges` closes, each once.
fn cycles(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        New,
        Open,
        Done,
    }
    let mut state = vec![State::New; edges.len()];
    let mut out = Vec::new();
    for start in 0..edges.len() {
        if state[start] != State::New {
            continue;
        }
        // The nodes on the way, and which edge of each comes next.
        let mut way = vec![(start, 0)];
        state[start] = State::Open;
        while let Some((node, next)) = way.last_mut() {
            let Some(&to) = edges[*node].get(*next) else {
                state[*node] = State::Done;
                way.pop();
                continue;
            };
            *next += 1;
            match state[to] {
                State::New => {
                    state[to] = State::Open;
                    way.push((to, 0));
                }
                State::Open => {
                    let from = way.iter().position(|(n, _)| *n == to).unwrap_or(0);
                    out.push(way[from..].iter().map(|(n, _)| *n).collect());
                }
                State::Done => {}
            }
        }
    }
    out
}
