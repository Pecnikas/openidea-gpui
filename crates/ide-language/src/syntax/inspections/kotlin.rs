//! Exceptions thrown and results dropped where Arrow's typed errors are at hand: in the block of `either`, `effect`,
//! `ior` or `recover`, and in a function with a `Raise` receiver or context parameter. Calls that block the thread of a
//! coroutine, secrets in string literals, and mistyped path parameters of Ktor's routes.

use super::{Finding, LanguageId, fixed, parse};
use crate::syntax::intentions::{Ask, Intention};
use crate::syntax::kotlin::replace::header_end;
use crate::syntax::rewrites::{all_children, ancestors, child_of_kind, children, operands};
use std::collections::HashMap;
use std::sync::LazyLock;
use tree_sitter::{Node, Tree};

const BUILDERS: [&str; 4] = ["either", "effect", "ior", "recover"];

/// `context(…)` and what may stand between it and `fun`.
static CONTEXT: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"\bcontext\s*\(((?:[^()]|\([^()]*\))*)\)\s*(?:(?:@[\w.]+(?:\([^()]*\))?|[a-z]+)\s+)*$")
        .expect("a valid pattern")
});

/// Where the context parameters of a declaration are.
static CLAUSES: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"\b(context\s*\((?:[^()]|\([^()]*\))*\))\s*(?:(?:@[\w.]+(?:\([^()]*\))?|[a-z]+)\s+)*?(?:fun|val|var)\b",
    )
    .expect("a valid pattern")
});

static PACKAGE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?m)^package\s+[\w.`]+").expect("a valid pattern"));

/// `text` with blanks for its context parameters: the grammar does not know them and reads nothing of such a file.
pub(in crate::syntax) fn without_contexts(text: &str) -> Option<String> {
    let mut out: Option<String> = None;
    for clause in CLAUSES.captures_iter(text).filter_map(|c| c.get(1)) {
        let blank: String = clause.as_str().bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }).collect();
        out.get_or_insert_with(|| text.to_owned()).replace_range(clause.range(), &blank);
    }
    out
}

/// The imports of the file: the name it uses, and the full one; a star import has the package alone.
struct Imports<'t> {
    names: Vec<(&'t str, &'t str)>,
    stars: Vec<&'t str>,
    /// Where the first one goes in a file without a package: below what has to stay on top.
    header: usize,
}

fn in_arrow(name: &str) -> bool {
    name.strip_prefix("arrow.core").is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

impl<'t> Imports<'t> {
    fn of(root: Node, text: &'t str) -> Self {
        let mut imports = Imports { names: Vec::new(), stars: Vec::new(), header: header_end(root, text) };
        for import in all_children(root).into_iter().filter(|n| n.kind() == "import") {
            let line = text[import.byte_range()].lines().next().unwrap_or_default();
            let line =
                line.split("//").next().unwrap_or_default().trim_start_matches("import").trim().trim_end_matches(';');
            if let Some(package) = line.strip_suffix(".*") {
                imports.stars.push(package);
            } else if let Some((full, alias)) = line.split_once(" as ") {
                imports.names.push((alias.trim(), full.trim()));
            } else {
                imports.names.push((line.rsplit('.').next().unwrap_or(line), line));
            }
        }
        imports
    }

    fn arrow(&self) -> bool {
        self.names.iter().map(|(_, full)| full).chain(&self.stars).any(|name| in_arrow(name))
    }

    /// What `name` means in Arrow (an alias has another name there); `None` when it is something else.
    fn in_arrow(&self, name: &'t str) -> Option<&'t str> {
        match self.names.iter().find(|(used, _)| *used == name) {
            Some((_, full)) => in_arrow(full).then(|| full.rsplit('.').next().unwrap_or(full)),
            None => self.stars.iter().any(|star| in_arrow(star)).then_some(name),
        }
    }
}

/// The type of the errors that a scope raises.
#[derive(Clone, Copy, PartialEq)]
enum Errors<'t> {
    Written(&'t str),
    /// The compiler takes it from what the block raises.
    Inferred,
    /// Something around the block sets it that is not read here.
    Unknown,
}

impl Errors<'_> {
    /// Whether a scope with these errors can raise `others`. What one type is to another is not known here: a subtype
    /// that is not seen as one costs a fix, a wrong fix breaks the code.
    fn take(self, others: Errors) -> bool {
        let plain = |ty: &str| ty.split_whitespace().collect::<String>();
        match (self, others) {
            (Errors::Unknown, _) | (_, Errors::Unknown) => false,
            (Errors::Inferred, _) | (_, Errors::Inferred) => true,
            (Errors::Written(all), Errors::Written(one)) => {
                let (all, one) = (plain(all), plain(one));
                all == one || one == "Nothing" || all == "Any?" || all.strip_suffix('?') == Some(&one)
            }
        }
    }
}

/// A place an error can be raised from.
#[derive(Clone, Copy)]
struct Scope<'t> {
    errors: Errors<'t>,
    /// `raise` is a member there: the scope is the receiver.
    receiver: bool,
}

/// The first of the type arguments that `list` begins with: `Map<Int, A>` of `<Map<Int, A>, B>`.
fn first_argument(list: &str) -> &str {
    let list = list.trim();
    let list = list.strip_prefix('<').unwrap_or(list);
    let mut depth = 0i32;
    let end = list.char_indices().find(|&(at, c)| {
        // The arrow of a function type closes nothing.
        let closes = c == ')' || c == '>' && !list[..at].ends_with('-');
        let ends = depth == 0 && (c == ',' || closes);
        depth += i32::from(matches!(c, '<' | '(')) - i32::from(closes);
        ends
    });
    list[..end.map_or(list.len(), |(at, _)| at)].trim()
}

struct Checked<'t> {
    text: &'t str,
    imports: Imports<'t>,
}

impl<'t> Checked<'t> {
    /// The name a call without a receiver has.
    fn called(&self, call: Node) -> Option<&'t str> {
        let callee = call.child(0)?;
        match callee.kind() {
            "identifier" => Some(&self.text[callee.byte_range()]),
            // `recover({ … }) { … }`: the call with the block is the callee.
            "call_expression" => self.called(callee),
            _ => None,
        }
    }

    /// The scope a lambda opens as the block of one of the builders.
    fn block_scope(&self, lambda: Node) -> Option<Scope<'t>> {
        let holder = lambda.parent()?;
        let (call, trailing) = match holder.kind() {
            "annotated_lambda" => (holder.parent()?, true),
            "value_argument" => {
                let list = holder.parent().filter(|n| n.kind() == "value_arguments")?;
                let label = child_of_kind(holder, "identifier").map(|n| &self.text[n.byte_range()]);
                let first = list.named_child(0) == Some(holder);
                if !label.map_or(first, |label| label == "block") {
                    return None;
                }
                (list.parent()?, false)
            }
            _ => return None,
        };
        if call.kind() != "call_expression" {
            return None;
        }
        let name = self.imports.in_arrow(self.called(call)?).filter(|name| BUILDERS.contains(name))?;
        // The lambda behind `recover({ … })` handles its errors; `result.recover { … }` has a receiver.
        if trailing == (name == "recover") {
            return None;
        }
        let written = child_of_kind(call, "type_arguments").map(|n| first_argument(&self.text[n.byte_range()]));
        let errors = match written.filter(|ty| *ty != "_") {
            Some(ty) => Errors::Written(ty),
            // Its result does not name the errors, which its handler takes.
            None if name == "recover" => Errors::Unknown,
            None => self.expected(call),
        };
        Some(Scope { errors, receiver: true })
    }

    /// The errors of a builder's `call` without type arguments: those of the type that its result must have.
    fn expected<'n>(&self, call: Node<'n>) -> Errors<'t> {
        let Some(around) = call.parent() else { return Errors::Unknown };
        let is_type = |n: &Node| n.kind().ends_with("_type");
        let returned = |function: Node<'n>| {
            let parts = children(function);
            let list = parts.iter().position(|n| n.kind() == "function_value_parameters")?;
            Some(parts[list..].iter().copied().find(is_type))
        };
        let is_function = |n: &Node| n.kind() == "function_declaration";
        let declared = match around.kind() {
            // `val result: Either<Problem, Int> = either { … }`
            "property_declaration" => {
                child_of_kind(around, "variable_declaration").map(|n| children(n).into_iter().find(is_type))
            }
            // `fun f(): Either<Problem, Int> = either { … }`
            "function_body" => around.parent().filter(is_function).and_then(returned),
            // `return either { … }`, of a function and not of a lambda in it.
            "return_expression" => ancestors(around)
                .find(|n| is_function(n) || matches!(n.kind(), "lambda_literal" | "anonymous_function" | "getter"))
                .filter(is_function)
                .and_then(returned),
            _ => None,
        };
        match declared {
            None => Errors::Unknown,
            Some(None) => Errors::Inferred,
            Some(Some(ty)) => {
                let (name, errors) = self.text[ty.byte_range()].split_once('<').unwrap_or_default();
                let name = name.trim();
                let known = |n: &str| matches!(n, "Either" | "Effect" | "Ior");
                let known = self.imports.in_arrow(name).or(name.strip_prefix("arrow.core.")).is_some_and(known);
                if known { Errors::Written(first_argument(errors)) } else { Errors::Unknown }
            }
        }
    }

    /// The scope a function has from its receiver or its context parameters.
    fn function_scope(&self, function: Node) -> Option<Scope<'t>> {
        let is_raise = |ty: &'t str| {
            let (name, errors) = ty.trim().split_once('<')?;
            let name = name.trim();
            let known = name == "arrow.core.raise.Raise" || self.imports.in_arrow(name) == Some("Raise");
            known.then(|| Errors::Written(first_argument(errors)))
        };
        let name = function.child_by_field_name("name")?;
        let children = all_children(function);
        let keyword = children.iter().find(|n| n.kind() == "fun")?;
        let head = self.text[keyword.end_byte()..name.start_byte()].trim();
        // The type parameters stand before the receiver.
        let head = match children.iter().find(|n| n.kind() == "type_parameters") {
            Some(n) if n.start_byte() < name.start_byte() => self.text[n.end_byte()..name.start_byte()].trim(),
            _ => head,
        };
        if let Some(errors) = is_raise(head.trim_end_matches('.').trim_start_matches('(')) {
            return Some(Scope { errors, receiver: true });
        }
        let before = &self.text[..keyword.start_byte()];
        let from = before.len().saturating_sub(1000);
        let from = (from..=before.len()).find(|i| before.is_char_boundary(*i))?;
        let context = CONTEXT.captures(&before[from..])?.get(1)?;
        let context = &self.text[from + context.start()..from + context.end()];
        let raise = split_top(context).find_map(|p| is_raise(p.split_once(':').map_or(p, |(_, ty)| ty)));
        raise.map(|errors| Scope { errors, receiver: false })
    }

    /// The scope whose errors `node` could raise instead of throwing.
    fn scope(&self, node: Node) -> Option<Scope<'t>> {
        let mut inner = node;
        while let Some(outer) = inner.parent() {
            match outer.kind() {
                "lambda_literal" => return self.block_scope(outer),
                "function_declaration" => {
                    // A default value of a parameter is not in the body.
                    return (inner.kind() == "function_body").then(|| self.function_scope(outer)).flatten();
                }
                // Thrown for the handler around it, or on its way out of one.
                "try_expression" if inner.kind() == "block" && child_of_kind(outer, "catch_block").is_some() => {
                    return None;
                }
                "catch_block" | "anonymous_function" | "class_body" | "enum_class_body" | "object_literal"
                | "getter" | "setter" | "ERROR" => return None,
                _ => {}
            }
            inner = outer;
        }
        None
    }

    /// The string literal an `error(…)` or the message of a `require(…) { … }` is.
    fn string<'n>(&self, node: Node<'n>) -> Option<Node<'n>> {
        let only = (node.named_child_count() == 1).then(|| node.named_child(0)).flatten()?;
        match only.kind() {
            "string_literal" => Some(only),
            "value_argument" => self.string(only),
            _ => None,
        }
    }

    /// `error("…")` and `require(…) { "…" }` where the errors are strings: the message becomes the error.
    fn fix(&self, call: Node, name: &str, scope: Scope) -> Option<Intention> {
        if scope.errors != Errors::Written("String") || !scope.receiver || child_of_kind(call, "ERROR").is_some() {
            return None;
        }
        let callee = call.child(0)?;
        let mut edits = Vec::new();
        let to = if name == "error" {
            self.string(child_of_kind(call, "value_arguments")?)?;
            "raise"
        } else {
            let inner = if callee.kind() == "call_expression" { callee } else { call };
            let condition = child_of_kind(inner, "value_arguments").filter(|n| n.named_child_count() == 1)?;
            child_of_kind(condition.named_child(0)?, "identifier").is_none().then_some(())?;
            self.string(child_of_kind(child_of_kind(call, "annotated_lambda")?, "lambda_literal")?)?;
            edits.extend(self.import("arrow.core.raise.ensure")?);
            "ensure"
        };
        let mut word = callee;
        while word.kind() == "call_expression" {
            word = word.child(0)?;
        }
        edits.push((word.byte_range(), to.to_owned()));
        let caret = word.start_byte() + edits.iter().rev().skip(1).map(|(_, new)| new.len()).sum::<usize>();
        Some(Intention {
            title: "Replace with '{name}'".into(),
            values: vec![("name", to.to_owned())],
            edits,
            select: caret..caret,
            also: None,
            copy: None,
        })
    }

    /// The edit that imports `full`, none when it is; `None` when its name means something else here.
    fn import(&self, full: &str) -> Option<Option<(std::ops::Range<usize>, String)>> {
        let name = full.rsplit('.').next()?;
        if let Some((_, known)) = self.imports.names.iter().find(|(used, _)| *used == name) {
            return (*known == full).then_some(None);
        }
        let package = full.strip_suffix(name)?.trim_end_matches('.');
        if self.imports.stars.contains(&package) {
            return Some(None);
        }
        // Before the first import that sorts behind it, else below the last one.
        let start = |full: &str| full.as_ptr() as usize - self.text.as_ptr() as usize;
        let mut lines: Vec<&str> =
            self.imports.names.iter().map(|(_, f)| *f).chain(self.imports.stars.iter().copied()).collect();
        lines.sort_by_key(|l| start(l));
        let line_of = |full: &str| self.text[..start(full)].rfind('\n').map_or(0, |i| i + 1);
        Some(Some(match lines.iter().find(|l| **l > full) {
            Some(next) => (line_of(next)..line_of(next), format!("import {full}\n")),
            None => {
                let Some(last) = lines.last().map(|l| start(l)) else {
                    // The first one stands below the package.
                    let package = PACKAGE.find(self.text);
                    return Some(Some(match package.map(|p| p.end()) {
                        Some(end) => (end..end, format!("\n\nimport {full}")),
                        None => self.imports.first(full, self.text),
                    }));
                };
                let end = self.text[last..].find('\n').map_or(self.text.len(), |i| last + i);
                (end..end, format!("\nimport {full}"))
            }
        }))
    }
}

impl Imports<'_> {
    /// The edit that imports `full` in a file without a package and other imports.
    fn first(&self, full: &str, text: &str) -> (std::ops::Range<usize>, String) {
        let at = self.header;
        let above = match &text[..at] {
            "" => "",
            header if header.ends_with('\n') => "\n",
            _ => "\n\n",
        };
        let below = if text[at..].starts_with(['\n', '\r']) { "\n" } else { "\n\n" };
        (at..at, format!("{above}import {full}{below}"))
    }
}

/// `list` split at the commas outside `<…>` and `(…)`.
fn split_top(list: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0i32;
    list.split(move |c: char| {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            _ => {}
        }
        c == ',' && depth == 0
    })
}

/// The tree of a file with context parameters, read without them.
fn plain(ask: &Ask) -> Option<Tree> {
    let text = without_contexts(ask.text)?;
    let grammar = ask.syntax.grammar(&LanguageId::new(ask.lang))?;
    parse(&grammar.language, &text, None)
}

/// `call.parameters["nmae"]` in the handler of a Ktor route whose path has `{name}`.
pub(super) fn path_parameter(ask: &Ask, out: &mut Vec<Finding>) {
    for found in crate::kotlin_dsl::unknown_path_parameters(ask.text) {
        let fix = found.meant.as_ref().map(|meant| Intention {
            title: "Replace with '{name}'".into(),
            values: vec![("name", meant.clone())],
            edits: vec![(found.range.clone(), meant.clone())],
            select: found.range.start + meant.len()..found.range.start + meant.len(),
            also: None,
            copy: None,
        });
        out.push(Finding {
            producer: "ktor-path-parameter",
            reach: found.range.clone(),
            range: found.range,
            message: "The path of the route has no parameter '{name}'".into(),
            values: vec![("name", found.name)],
            fixes: fix.into_iter().collect(),
        });
    }
}

pub(super) fn throw_in_raise(ask: &Ask, out: &mut Vec<Finding>) {
    if !ask.text.contains("arrow.core") {
        return;
    }
    let plain = plain(ask);
    let Some(root) = plain.as_ref().or(ask.tree).map(|t| t.root_node()) else { return };
    let checked = Checked { text: ask.text, imports: Imports::of(root, ask.text) };
    if !checked.imports.arrow() {
        return;
    }
    let (mut stack, mut thrown, mut declared) = (vec![root], Vec::new(), Vec::new());
    while let Some(node) = stack.pop() {
        match node.kind() {
            "throw_expression" => thrown.push((node, "throw")),
            "function_declaration" => {
                declared.extend(node.child_by_field_name("name").map(|n| &ask.text[n.byte_range()]));
            }
            "call_expression" => {
                let name = checked.called(node).filter(|n| matches!(*n, "require" | "check" | "error"));
                // Of `require(…) { … }` the whole.
                let inner = node.parent().is_some_and(|p| p.kind() == "call_expression" && p.child(0) == Some(node));
                thrown.extend(name.filter(|_| !inner).map(|name| (node, name)));
            }
            _ => {}
        }
        stack.extend(all_children(node));
    }
    for (node, name) in thrown {
        // A function of the same name that is no longer Kotlin's own.
        if declared.contains(&name) || checked.imports.names.iter().any(|(used, _)| *used == name) {
            continue;
        }
        if name == "throw" {
            let what = node.named_child(0).map_or("", |n| &ask.text[n.byte_range()]);
            // Cancelling a coroutine is no error of the program.
            if what.split('(').next().is_some_and(|class| class.trim_end().ends_with("CancellationException")) {
                continue;
            }
        }
        let Some(scope) = checked.scope(node) else { continue };
        let mut word = node;
        while let Some(first) = word.child(0) {
            word = first;
        }
        let instead = if matches!(name, "throw" | "error") { "raise" } else { "ensure" };
        out.push(Finding {
            producer: "kotlin-throw-in-raise",
            range: word.byte_range(),
            reach: node.byte_range(),
            message: "'{name}' throws past the typed errors of this Raise scope; use '{instead}'".into(),
            values: vec![("name", name.to_owned()), ("instead", instead.to_owned())],
            fixes: checked.fix(node, name, scope).into_iter().collect(),
        });
    }
}

/// Results of functions of the file that are an `Either`, dropped where `.bind()` would raise their error.
pub(super) fn unused_either(ask: &Ask, out: &mut Vec<Finding>) {
    if !ask.text.contains("arrow.core") || !ask.text.contains("Either<") {
        return;
    }
    let plain = plain(ask);
    let Some(root) = plain.as_ref().or(ask.tree).map(|t| t.root_node()) else { return };
    let checked = Checked { text: ask.text, imports: Imports::of(root, ask.text) };
    let (mut stack, mut statements) = (vec![root], Vec::new());
    // Where each name is declared, and the errors of the `Either` when it is a function that returns one.
    let mut declared: HashMap<&str, Vec<(Node, Option<Errors>)>> = HashMap::new();
    while let Some(node) = stack.pop() {
        match node.kind() {
            "function_declaration" => {
                let name = node.child_by_field_name("name").map(|n| &ask.text[n.byte_range()]);
                if let (Some(name), Some(around)) = (name, node.parent()) {
                    declared.entry(name).or_default().push((around, checked.returned_errors(node)));
                }
            }
            "variable_declaration" | "parameter" | "class_parameter" => {
                let name = child_of_kind(node, "identifier").map(|n| &ask.text[n.byte_range()]);
                declared.entry(name.unwrap_or_default()).or_default().push((node, None));
            }
            "call_expression" if is_dropped(node) => statements.push(node),
            _ => {}
        }
        stack.extend(all_children(node));
    }
    for call in statements {
        let Some(name) = checked.called(call) else { continue };
        let Some(of_name) = declared.get(name) else { continue };
        let reached = |around: Node| ancestors(call).any(|n| n == around);
        // Another function of the name may be the one that is called.
        if !of_name.iter().all(|(around, errors)| errors.is_some() && reached(*around))
            || checked.imports.names.iter().any(|(used, _)| *used == name)
        {
            continue;
        }
        let Some(scope) = checked.scope(call) else { continue };
        let mut word = call;
        while let Some(first) = word.child(0) {
            word = first;
        }
        let end = call.end_byte();
        // With a context parameter `bind` has to be imported.
        let raises = of_name.iter().all(|(_, errors)| errors.is_some_and(|e| scope.errors.take(e)));
        let fix =
            (scope.receiver && raises).then(|| fixed("Add '.bind()'", vec![(end..end, ".bind()".to_owned())], end + 7));
        out.push(Finding {
            producer: "kotlin-unused-either",
            range: word.byte_range(),
            reach: call.byte_range(),
            message: "The 'Either' that '{name}' returns is dropped, and its error with it".into(),
            values: vec![("name", name.to_owned())],
            fixes: fix.unwrap_or_default(),
        });
    }
}

/// Whether the call `node` is a statement whose value nothing takes.
fn is_dropped(node: Node) -> bool {
    let Some(parent) = node.parent() else { return false };
    let last = || children(parent).into_iter().rfind(|n| n.is_named()) == Some(node);
    match parent.kind() {
        "block" => parent.parent().is_some_and(|p| p.kind() == "function_body") || !last(),
        "lambda_literal" => !last(),
        _ => false,
    }
}

impl<'t> Checked<'t> {
    /// The errors of the `Either<…>` that a function without a receiver has written out as what it returns.
    fn returned_errors(&self, function: Node) -> Option<Errors<'t>> {
        let parts = children(function);
        let list = parts.iter().position(|n| n.kind() == "function_value_parameters")?;
        let is_type = |n: &&Node| n.kind().ends_with("_type");
        let returns = parts[list..].iter().find(is_type).filter(|n| n.kind() == "user_type");
        let (name, arguments) = self.text[returns?.byte_range()].split_once('<')?;
        let name = name.trim();
        let either = name == "arrow.core.Either" || self.imports.in_arrow(name) == Some("Either");
        if !either || parts[..list].iter().any(|n| is_type(&n)) {
            return None;
        }
        let errors = first_argument(arguments);
        let own = child_of_kind(function, "type_parameters").map_or("", |n| &self.text[n.byte_range()]);
        // A type parameter of the function is what its caller makes of it, as far as its bound lets it.
        let own = own.trim_matches(['<', '>']).split(',').any(|parameter| parameter.trim() == errors);
        Some(if own { Errors::Inferred } else { Errors::Written(errors) })
    }

    /// Whether `name` is the one of `package` here.
    fn is_of(&self, name: &str, package: &str) -> bool {
        match self.imports.names.iter().find(|(used, _)| *used == name) {
            Some((_, full)) => full.strip_suffix(name).and_then(|p| p.strip_suffix('.')) == Some(package),
            None => self.imports.stars.contains(&package),
        }
    }

    fn of(&self, node: Node) -> &'t str {
        &self.text[node.byte_range()]
    }
}

/// Whether code runs on a thread that other coroutines wait for.
#[derive(Clone, Copy, PartialEq)]
enum Runs {
    Coroutine,
    Elsewhere,
}

/// The types whose calls block, and the package of each.
const BLOCKING: &[(&str, &str)] = &[
    ("File", "java.io"),
    ("Path", "java.nio.file"),
    ("Path", "kotlin.io.path"),
    ("InputStream", "java.io"),
    ("FileInputStream", "java.io"),
    ("BufferedInputStream", "java.io"),
    ("BufferedReader", "java.io"),
    ("FileReader", "java.io"),
    ("Future", "java.util.concurrent"),
    ("ScheduledFuture", "java.util.concurrent"),
    ("CompletableFuture", "java.util.concurrent"),
];
const FILE_CALLS: &[&str] = &[
    "readText",
    "readLines",
    "readBytes",
    "writeText",
    "writeLines",
    "writeBytes",
    "appendText",
    "appendLines",
    "appendBytes",
    "forEachLine",
    "useLines",
];
const READS: &[&str] = &["read", "readAllBytes", "readBytes", "readNBytes", "readLine", "readLines", "readText"];

struct Coroutines<'t> {
    checked: Checked<'t>,
    /// The type of each name of the file; none when it has several or one that is not written out.
    types: HashMap<&'t str, Option<&'t str>>,
    /// The file has threads for blocking calls: a scope may stand for them.
    other_threads: bool,
}

impl<'t> Coroutines<'t> {
    fn of(checked: Checked<'t>, root: Node<'t>) -> Self {
        let other_threads = ["Dispatchers.IO", "asCoroutineDispatcher", "limitedParallelism", "ThreadPoolContext"];
        let other_threads = other_threads.iter().any(|word| checked.text.contains(word));
        let mut this = Coroutines { checked, types: HashMap::new(), other_threads };
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if matches!(node.kind(), "variable_declaration" | "parameter" | "class_parameter")
                && let Some(name) = child_of_kind(node, "identifier")
            {
                let written = children(node).into_iter().find(|n| n.kind().ends_with("_type"));
                let ty = match written {
                    Some(n) => this.known(this.checked.of(n).split(['<', '?']).next().unwrap_or_default().trim()),
                    None => {
                        let property = node.parent().filter(|p| p.kind() == "property_declaration");
                        property.and_then(|p| children(p).into_iter().last()).and_then(|value| this.type_of(value))
                    }
                };
                this.types.entry(this.checked.of(name)).and_modify(|t| *t = t.filter(|t| Some(*t) == ty)).or_insert(ty);
            }
            // In the order of the text: a value may be of a name above it.
            stack.extend(all_children(node).into_iter().rev());
        }
        this
    }

    /// The type of [`BLOCKING`] that `name` is here.
    fn known(&self, name: &'t str) -> Option<&'t str> {
        let (package, short) = name.rsplit_once('.').unwrap_or(("", name));
        let mut of_name = BLOCKING.iter().filter(|(ty, _)| *ty == short);
        let known =
            of_name.any(|(ty, of)| if package.is_empty() { self.checked.is_of(ty, of) } else { *of == package });
        known.then_some(short)
    }

    /// The type of an expression that shows it.
    fn type_of(&self, node: Node<'t>) -> Option<&'t str> {
        match node.kind() {
            "identifier" => self.types.get(self.checked.of(node)).copied().flatten(),
            "call_expression" => {
                let callee = node.child(0)?;
                let written = self.checked.of(callee);
                if let Some(ty) = self.known(written) {
                    return Some(ty);
                }
                let (receiver, name) = member(callee, self.checked.text)?;
                let receiver_type = || self.type_of(receiver);
                match (self.checked.of(receiver), name) {
                    ("Path" | "Paths", "of" | "get") => self.checked.is_of("Paths", "java.nio.file").then_some("Path"),
                    ("CompletableFuture", "supplyAsync" | "runAsync") => self.known("CompletableFuture"),
                    (_, "inputStream") => matches!(receiver_type()?, "File" | "Path").then_some("InputStream"),
                    (_, "bufferedReader") => {
                        matches!(receiver_type()?, "File" | "Path" | "InputStream").then_some("BufferedReader")
                    }
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The name of the blocking function that `call` is of, and the text to mark.
    fn blocks(&self, call: Node<'t>) -> Option<(Node<'t>, String)> {
        let mut callee = call.child(0)?;
        if callee.kind() == "call_expression" {
            callee = callee.child(0)?;
        }
        let whole = |callee: Node<'t>| Some((callee, self.checked.of(callee).to_owned()));
        if callee.kind() == "identifier" {
            let name = self.checked.of(callee);
            return (name == "runBlocking" && self.checked.is_of(name, "kotlinx.coroutines")).then(|| whole(callee))?;
        }
        let (receiver, name) = member(callee, self.checked.text)?;
        let on = self.checked.of(receiver);
        let own = |class: &str| !self.checked.imports.names.iter().any(|(used, _)| *used == class);
        let word = || whole(children(callee).into_iter().rfind(|n| n.is_named())?);
        match (on, name) {
            ("Thread", "sleep") if own("Thread") => whole(callee),
            ("java.lang.Thread", "sleep") => whole(callee),
            ("kotlinx.coroutines", "runBlocking") => whole(callee),
            ("java.nio.file.Files", _) if name.starts_with("read") => whole(callee),
            ("Files", _) if name.starts_with("read") && self.checked.is_of("Files", "java.nio.file") => whole(callee),
            (_, "sleep") if on.starts_with("TimeUnit.") && self.checked.is_of("TimeUnit", "java.util.concurrent") => {
                whole(callee)
            }
            (_, "executeQuery" | "executeUpdate") => {
                let names = self.checked.imports.names.iter().map(|(_, full)| full).chain(&self.checked.imports.stars);
                names.into_iter().any(|n| n.starts_with("java.sql") || n.starts_with("javax.sql")).then(word)?
            }
            _ => {
                let of = match name {
                    "get" => &["Future", "ScheduledFuture", "CompletableFuture"][..],
                    "join" => &["CompletableFuture"],
                    _ if FILE_CALLS.contains(&name) && !READS.contains(&name) => &["File", "Path"],
                    "read" | "readAllBytes" | "readNBytes" | "readLine" => READERS,
                    _ if READS.contains(&name) => ALL_FILES,
                    _ => return None,
                };
                let ty = self.type_of(receiver)?;
                of.contains(&ty).then(word)?
            }
        }
    }

    /// What runs the code of the lambda `node`; `None`: what runs the code around it.
    fn lambda(&self, node: Node<'t>) -> Option<Runs> {
        let call = ancestors(node)
            .skip(1)
            .find(|n| !matches!(n.kind(), "annotated_lambda" | "value_argument" | "value_arguments"));
        let Some(call) = call.filter(|n| n.kind() == "call_expression") else { return Some(Runs::Elsewhere) };
        let inner = call.child(0).filter(|n| n.kind() == "call_expression").unwrap_or(call);
        let name = match inner.child(0) {
            Some(n) if n.kind() == "identifier" => self.checked.of(n),
            Some(n) => member(n, self.checked.text).map_or("", |(_, name)| name),
            None => "",
        };
        if !self.checked.is_of(name, "kotlinx.coroutines") {
            return Some(Runs::Elsewhere);
        }
        // `Dispatchers.IO + job`, a dispatcher that was handed in.
        let given = child_of_kind(inner, "value_arguments").map(operands).unwrap_or_default();
        let given: Vec<&str> = given.into_iter().map(|n| self.checked.of(n)).filter(|t| !t.starts_with('{')).collect();
        let shared = |text: &&str| {
            let dispatcher = text.trim_start_matches("context").trim_start_matches([' ', '=']);
            ["Dispatchers.Default", "Dispatchers.Main"].iter().any(|d| dispatcher.starts_with(d))
        };
        match name {
            "coroutineScope" | "supervisorScope" | "withTimeout" | "withTimeoutOrNull" => None,
            "withContext" => Some(if given.iter().any(shared) { Runs::Coroutine } else { Runs::Elsewhere }),
            "launch" | "async" => {
                let context = given.iter().filter(|t| !t.starts_with("start") && !t.starts_with("CoroutineStart"));
                match context.collect::<Vec<_>>().as_slice() {
                    [] if self.other_threads => Some(Runs::Elsewhere),
                    [] => Some(Runs::Coroutine),
                    [first, ..] => Some(if shared(first) { Runs::Coroutine } else { Runs::Elsewhere }),
                }
            }
            _ => Some(Runs::Elsewhere),
        }
    }

    /// Whether `node` runs directly in a coroutine.
    fn in_coroutine(&self, node: Node<'t>) -> bool {
        let mut inner = node;
        while let Some(outer) = inner.parent() {
            match outer.kind() {
                "lambda_literal" => {
                    if let Some(runs) = self.lambda(outer) {
                        return runs == Runs::Coroutine;
                    }
                }
                "function_declaration" => {
                    let words = child_of_kind(outer, "modifiers").map_or("", |n| self.checked.of(n));
                    let name = outer.child_by_field_name("name").map_or("", |n| self.checked.of(n));
                    // What a program does before it serves anybody holds up nobody.
                    return inner.kind() == "function_body"
                        && name != "main"
                        && words.split_whitespace().any(|w| w == "suspend");
                }
                "anonymous_function" | "class_body" | "enum_class_body" | "object_literal" | "getter" | "setter"
                | "ERROR" => return false,
                _ => {}
            }
            inner = outer;
        }
        false
    }
}

const READERS: &[&str] = &["InputStream", "FileInputStream", "BufferedInputStream", "BufferedReader", "FileReader"];
const ALL_FILES: &[&str] =
    &["File", "Path", "InputStream", "FileInputStream", "BufferedInputStream", "BufferedReader", "FileReader"];

/// The receiver and the name of `receiver.name`.
fn member<'t>(callee: Node<'t>, text: &'t str) -> Option<(Node<'t>, &'t str)> {
    let parts = Some(callee).filter(|n| n.kind() == "navigation_expression").map(operands)?;
    let [receiver, name] = parts[..] else { return None };
    Some((receiver, &text[name.byte_range()]))
}

/// Calls that hold the thread of a coroutine, whose dispatcher has few.
pub(super) fn blocking(ask: &Ask, out: &mut Vec<Finding>) {
    if !ask.text.contains("suspend") && !ask.text.contains("kotlinx.coroutines") {
        return;
    }
    let plain = plain(ask);
    let Some(root) = plain.as_ref().or(ask.tree).map(|t| t.root_node()) else { return };
    let coroutines = Coroutines::of(Checked { text: ask.text, imports: Imports::of(root, ask.text) }, root);
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        stack.extend(all_children(node));
        if node.kind() != "call_expression" {
            continue;
        }
        // Of `runBlocking(…) { … }` the whole.
        let part = node.parent().is_some_and(|p| p.kind() == "call_expression" && p.child(0) == Some(node));
        let Some((word, name)) = coroutines.blocks(node).filter(|_| !part && coroutines.in_coroutine(node)) else {
            continue;
        };
        out.push(Finding {
            producer: "kotlin-blocking-in-coroutine",
            range: word.byte_range(),
            reach: word.byte_range(),
            fixes: if name.ends_with("Thread.sleep") { coroutines.delay(node, word) } else { Vec::new() },
            message: "'{name}' blocks the thread of this coroutine".into(),
            values: vec![("name", name)],
        });
    }
}

impl Coroutines<'_> {
    /// `Thread.sleep(ms)` as `delay(ms)`.
    fn delay(&self, call: Node, word: Node) -> Vec<Intention> {
        let arguments = child_of_kind(call, "value_arguments").map(operands).unwrap_or_default();
        let [time] = arguments[..] else { return Vec::new() };
        // Java's `Duration` is another one than Kotlin's.
        if self.checked.of(time).contains("uration") || self.checked.text.contains("fun delay(") {
            return Vec::new();
        }
        let Some(import) = self.checked.import("kotlinx.coroutines.delay") else { return Vec::new() };
        let caret = word.start_byte() + import.as_ref().map_or(0, |(_, line)| line.len());
        let mut edits: Vec<_> = import.into_iter().collect();
        edits.push((word.byte_range(), "delay".to_owned()));
        let mut fix = fixed("Replace with '{name}'", edits, caret);
        fix[0].values = vec![("name", "delay".to_owned())];
        fix
    }
}

/// String literals given to a name such as `password` or `apiKey`. The text of the literal goes nowhere.
pub(super) fn secret(ask: &Ask, out: &mut Vec<Finding>) {
    static TESTS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?m)^import\s+(?:org\.junit|kotlin\.test|io\.kotest|org\.testng)\b")
            .expect("a valid pattern")
    });
    if TESTS.is_match(ask.text) {
        return;
    }
    let plain = plain(ask);
    let Some(root) = plain.as_ref().or(ask.tree).map(|t| t.root_node()) else { return };
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        stack.extend(all_children(node));
        if !matches!(node.kind(), "string_literal" | "multiline_string_literal") {
            continue;
        }
        let Some(parent) = node.parent() else { continue };
        let parts = operands(parent);
        if parts.last() != Some(&node) {
            continue;
        }
        let name = match parent.kind() {
            "property_declaration" => {
                child_of_kind(parent, "variable_declaration").and_then(|n| child_of_kind(n, "identifier"))
            }
            "class_parameter" => child_of_kind(parent, "identifier"),
            "assignment" | "value_argument" if parts.len() == 2 => match parts[0].kind() {
                "navigation_expression" => operands(parts[0]).last().copied(),
                "identifier" => Some(parts[0]),
                _ => None,
            },
            _ => None,
        };
        let Some(name) = name.map(|n| &ask.text[n.byte_range()]) else { continue };
        let value = ask.text[node.byte_range()].trim_matches('"').trim();
        if !is_secret(name, value) {
            continue;
        }
        out.push(Finding {
            producer: "kotlin-hardcoded-secret",
            range: node.byte_range(),
            reach: node.byte_range(),
            message: "The value of '{name}' is written in the code".into(),
            values: vec![("name", name.to_owned())],
            fixes: Vec::new(),
        });
    }
}

/// Whether the literal `value` of `name` looks like a secret, not like a name, a placeholder or a text.
fn is_secret(name: &str, value: &str) -> bool {
    const PASSWORDS: &[&str] = &["password", "passwd", "passphrase", "secret"];
    const KEYS: &[&str] = &["token", "apikey", "secretkey", "accesskey", "privatekey"];
    const PLACEHOLDERS: &[&str] = &[
        "changeme",
        "changeit",
        "example",
        "placeholder",
        "your",
        "xxx",
        "todo",
        "dummy",
        "sample",
        "replace",
        "redacted",
    ];
    let letters =
        |text: &str| -> String { text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect() };
    let (name, plain) = (letters(name), letters(value));
    let password = PASSWORDS.iter().any(|end| name.ends_with(end));
    if !password && !KEYS.iter().any(|end| name.ends_with(end)) {
        return false;
    }
    let first = plain.chars().next();
    let digits = value.chars().any(|c| c.is_ascii_digit());
    let names_one = PASSWORDS.iter().chain(KEYS).any(|word| plain.contains(word));
    value.chars().count() >= 6
        && !plain.chars().all(|c| Some(c) == first)
        && !value.contains(char::is_whitespace)
        && !value.contains(['$', '{', '<', '*', '%'])
        && !["http://", "https://", "file:", "classpath:", "/"].iter().any(|start| value.starts_with(start))
        && !PLACEHOLDERS.iter().any(|word| plain.contains(word))
        // `spring.datasource.password`, `X-Api-Key`, `refresh_token`
        && (digits || !names_one && !(value.contains(['.', '-', '_', '/']) && value == value.to_lowercase()))
        && (password || digits || value.chars().count() >= 16)
}

#[cfg(test)]
mod tests {
    use super::super::testing::{check, fixes};

    const HEAD: &str = "package shop\n\nimport arrow.core.raise.Raise\nimport arrow.core.raise.effect\nimport arrow.core.raise.either\nimport arrow.core.raise.ior\nimport arrow.core.raise.recover\n\n";

    /// The words marked in `code` below the imports.
    fn marked(code: &str) -> Vec<String> {
        in_file(&format!("{HEAD}{code}"))
    }

    fn in_file(text: &str) -> Vec<String> {
        check("kotlin", "kotlin-throw-in-raise", text).into_iter().map(|(_, word, _)| word).collect()
    }

    #[test]
    fn exceptions_in_the_blocks_of_the_builders() {
        assert_eq!(
            marked(
                "fun f(a: Int) = either {\n    require(a > 0) { \"no\" }\n    check(a < 9)\n    if (a == 3) throw OrderError()\n    error(\"x\")\n}\n"
            ),
            ["require", "check", "throw", "error"]
        );
        assert_eq!(marked("val e = effect<Problem, Int> { throw OrderError() }\n"), ["throw"]);
        assert_eq!(marked("val i = ior(::merge) { error(\"x\") }\n"), ["error"]);
        assert_eq!(marked("val r = recover({ error(\"x\") }) { e: Problem -> 0 }\n"), ["error"]);
        assert_eq!(marked("val r = recover(block = { error(\"x\") }, recover = { 0 })\n"), ["error"]);
        let message = &check("kotlin", "kotlin-throw-in-raise", &format!("{HEAD}val e = either {{ check(a) }}\n"))[0].0;
        assert_eq!(message, "'check' throws past the typed errors of this Raise scope; use 'ensure'");
    }

    #[test]
    fn exceptions_in_functions_that_can_raise() {
        assert_eq!(
            marked(
                "fun Raise<Problem>.f() {\n    when (a) {\n        1 -> throw OrderError()\n        else -> Unit\n    }\n}\n"
            ),
            ["throw"]
        );
        assert_eq!(marked("suspend fun <T : Any> Raise<Problem>.f(): T = error(\"x\")\n"), ["error"]);
        assert_eq!(marked("context(raise: Raise<Problem>)\nfun f() {\n    throw OrderError()\n}\n"), ["throw"]);
        assert_eq!(
            marked(
                "context(_: Clock, _: Raise<Map<Int, Problem>>) private suspend fun f() {\n    throw OrderError()\n}\n"
            ),
            ["throw"]
        );
        let both = "context(raise: Raise<é>)\nfun f() {}\nfun g() = either { throw OrderError() }\n";
        assert_eq!(marked(both), ["throw"], "the rest of the file is read as well");
        assert_eq!(marked("class A {\n    context(Raise<Problem>)\n    fun f() = error(\"x\")\n}\n"), ["error"]);
    }

    #[test]
    fn code_outside_a_scope_may_throw() {
        for code in [
            "fun f() { throw OrderError() }\n",
            "fun f(raise: Raise<Problem>) { throw OrderError() }\n",
            "fun List<Raise<Problem>>.f() { throw OrderError() }\n",
            "context(clock: Clock)\nfun f() { throw OrderError() }\n",
            "context(raise: Raise<Problem>)\nfun f() { a.map { throw OrderError() } }\n",
            // The scope of the function above is not that of the next one.
            "context(raise: Raise<Problem>)\nfun f() {}\n\nfun g() { throw OrderError() }\n",
            "val e = either { a.map { throw OrderError() } }\n",
            "val e = either { fun local() { throw OrderError() } }\n",
            "val e = either { object : Shop { override fun f() { throw OrderError() } } }\n",
            "val e = either { fun(): Int { throw OrderError() } }\n",
            "val e = either { catch({ throw OrderError() }) { t -> throw t } }\n",
            "val e = either { try { throw OrderError() } catch (e: OrderError) { throw e } }\n",
            "val r = recover({ 1 }) { throw OrderError() }\n",
            "val r = runCatching { 1 }.recover { throw OrderError() }\n",
            "val e = shop.either { throw OrderError() }\n",
            "suspend fun f() = either { throw CancellationException(\"stop\") }\n",
            "val e = either { log.error(\"x\"); order.check(a) }\n",
            "fun Raise<Problem>.f(a: Int = error(\"x\")) {}\n",
        ] {
            assert_eq!(marked(code), [""; 0], "{code}");
        }
        assert_eq!(marked("val e = either { try { throw OrderError() } finally { close() } }\n"), ["throw"]);
    }

    #[test]
    fn only_names_of_arrow_count() {
        let body = "val e = either { throw OrderError() }\n";
        assert_eq!(in_file(body), [""; 0]);
        assert_eq!(in_file(&format!("import com.example.either\nimport arrow.core.Either\n\n{body}")), [""; 0]);
        assert_eq!(in_file(&format!("import arrow.coreless.either\n\n{body}")), [""; 0]);
        assert_eq!(in_file(&format!("import arrow.core.raise.*\n\n{body}")), ["throw"]);
        assert_eq!(in_file(&format!("import com.example.either\nimport arrow.core.raise.*\n\n{body}")), [""; 0]);
        assert_eq!(
            in_file("import arrow.core.raise.either as attempt\n\nval e = attempt { throw OrderError() }\n"),
            ["throw"]
        );
        assert_eq!(marked("fun check(a: Int) {}\nval e = either { check(1) }\n"), [""; 0], "the file's own");
        assert_eq!(in_file(&format!("import com.example.require\n{HEAD}val e = either {{ require(1) }}\n")), [""; 0]);
    }

    #[test]
    fn broken_code_is_no_reason_to_stop() {
        marked("val e = either { throw }\nval f = either {");
        marked("context(raise: Raise<\nfun f( = error(\"\nval é = either { check(");
        for producer in ["kotlin-blocking-in-coroutine", "kotlin-unused-either", "kotlin-hardcoded-secret"] {
            words(producer, &format!("{HEAD}suspend fun f(é: ) {{ save(; Thread.sleep(\nval password = \"é"));
        }
    }

    #[test]
    fn a_message_becomes_the_error_where_errors_are_strings() {
        let fixed = |code: &str| {
            let head = "import arrow.core.raise.Raise\nimport arrow.core.raise.either\nimport kotlin.math.abs\n\n";
            fixes("kotlin", "kotlin-throw-in-raise", &format!("{head}{code}"))
        };
        let with_ensure = "import arrow.core.raise.Raise\nimport arrow.core.raise.either\nimport arrow.core.raise.ensure\nimport kotlin.math.abs\n\n";
        assert_eq!(
            fixed("fun Raise<String>.f() { require(a > 0) { \"no $a\" } }\n"),
            [format!("{with_ensure}fun Raise<String>.f() {{ ensure(a > 0) {{ \"no $a\" }} }}\n")]
        );
        assert!(
            fixed("val e = either<String, Int> { error(\"no\") }\n")[0]
                .ends_with("either<String, Int> { raise(\"no\") }\n")
        );
        for code in [
            "fun Raise<Problem>.f() { error(\"no\") }\n",
            "val e = either { error(\"no\") }\n",
            "fun Raise<String>.f() { throw OrderError(\"no\") }\n",
            "fun Raise<String>.f() { error(a) }\n",
            "fun Raise<String>.f() { require(a > 0) }\n",
            "fun Raise<String>.f() { require(a > 0) { log(); \"no\" } }\n",
            "context(raise: Raise<String>)\nfun f() { error(\"no\") }\n",
        ] {
            assert_eq!(fixed(code), [""; 0], "{code}");
        }
    }

    /// The words `producer` marks in `code`.
    fn words(producer: &str, code: &str) -> Vec<String> {
        check("kotlin", producer, code).into_iter().map(|(_, word, _)| word).collect()
    }

    const IO: &str = "package shop\n\nimport java.io.File\nimport java.io.InputStream\nimport java.nio.file.Files\nimport java.nio.file.Paths\nimport java.sql.Connection\nimport java.util.concurrent.*\nimport kotlinx.coroutines.*\n\n";

    fn blocked(code: &str) -> Vec<String> {
        words("kotlin-blocking-in-coroutine", &format!("{IO}{code}"))
    }

    #[test]
    fn blocking_calls_in_coroutines() {
        let suspend = |call: &str| {
            blocked(&format!("suspend fun f(file: File, input: InputStream, c: Connection) {{\n    {call}\n}}\n"))
        };
        assert_eq!(suspend("Thread.sleep(100)"), ["Thread.sleep"]);
        assert_eq!(suspend("java.lang.Thread.sleep(100)"), ["java.lang.Thread.sleep"]);
        assert_eq!(suspend("TimeUnit.SECONDS.sleep(1)"), ["TimeUnit.SECONDS.sleep"]);
        assert_eq!(suspend("runBlocking { load() }"), ["runBlocking"]);
        assert_eq!(suspend("val rows = c.prepareStatement(sql).executeQuery()"), ["executeQuery"]);
        assert_eq!(suspend("val text = Files.readString(path)"), ["Files.readString"]);
        assert_eq!(suspend("val text = File(\"a\").readText()"), ["readText"]);
        assert_eq!(suspend("file.writeText(\"a\")"), ["writeText"]);
        assert_eq!(suspend("val path = Paths.get(\"a\")\n    path.readLines()"), ["readLines"]);
        assert_eq!(suspend("input.readAllBytes()"), ["readAllBytes"]);
        assert_eq!(suspend("val text = file.inputStream().bufferedReader().readText()"), ["readText"]);
        assert_eq!(suspend("val job: Future<Int> = submit()\n    job.get()"), ["get"]);
        assert_eq!(suspend("CompletableFuture.supplyAsync { 1 }.join()"), ["join"]);
        for around in [
            "scope.launch { Thread.sleep(1) }",
            "val a = scope.async(start = CoroutineStart.LAZY) { Thread.sleep(1) }",
            "scope.launch(Dispatchers.Default) { Thread.sleep(1) }",
        ] {
            assert_eq!(blocked(&format!("fun f() {{ {around} }}\n")), ["Thread.sleep"], "{around}");
        }
        for around in [
            "withContext(Dispatchers.Main) { Thread.sleep(1) }",
            "withContext(Dispatchers.Default + job) { Thread.sleep(1) }",
            "coroutineScope { Thread.sleep(1) }",
            "withTimeout(100) { if (a) Thread.sleep(1) }",
        ] {
            assert_eq!(blocked(&format!("suspend fun f() {{ {around} }}\n")), ["Thread.sleep"], "{around}");
        }
        let message = &check("kotlin", "kotlin-blocking-in-coroutine", "suspend fun f() { Thread.sleep(1) }\n")[0].0;
        assert_eq!(message, "'Thread.sleep' blocks the thread of this coroutine");
    }

    #[test]
    fn code_that_may_block() {
        for code in [
            "fun f() { Thread.sleep(1) }\n",
            "suspend fun main() { Thread.sleep(1) }\n",
            "suspend fun f() { withContext(Dispatchers.IO) { Thread.sleep(1) } }\n",
            "suspend fun f() { withContext(Dispatchers.IO + job) { launch { Thread.sleep(1) } } }\n",
            "suspend fun f() { withContext(io) { Thread.sleep(1) } }\n",
            "suspend fun f() { withContext(Dispatchers.IO) { coroutineScope { Thread.sleep(1) } } }\n",
            "suspend fun f() { runInterruptible { Thread.sleep(1) } }\n",
            "suspend fun f() { items.map { Thread.sleep(1) } }\n",
            "suspend fun f() { thread { Thread.sleep(1) } }\n",
            "suspend fun f() { fun g() { Thread.sleep(1) } }\n",
            "suspend fun f() { val r = object : Runnable { override fun run() { Thread.sleep(1) } } }\n",
            "suspend fun f() { val g = fun() { Thread.sleep(1) } }\n",
            "suspend fun f(a: Unit = Thread.sleep(1)) {}\n",
            "fun f() { runBlocking { Thread.sleep(1) } }\n",
            "fun f() { scope.launch(io) { Thread.sleep(1) } }\n",
            "fun f() { scope.launch(Dispatchers.IO) { Thread.sleep(1) } }\n",
            "val scope = CoroutineScope(Dispatchers.IO)\nfun f() { scope.launch { Thread.sleep(1) } }\n",
            "fun f() = flow { emit(File(\"a\").readText()) }\n",
            // Whose type is not to be seen.
            "suspend fun f() { response.readText() }\n",
            "suspend fun f() { cache.get() }\n",
            "suspend fun f(map: Map<String, Int>) { map.get(\"a\") }\n",
            "suspend fun f(file: Upload) { file.readBytes() }\n",
            "fun g(file: File) {}\nsuspend fun f(file: Upload) { file.readBytes() }\n",
            "suspend fun f() { uploads.forEach { file -> file.readBytes() } }\nfun g(file: File) {}\n",
            "suspend fun f() { job.join() }\n",
            "suspend fun f() { clock.sleep(1) }\n",
        ] {
            assert_eq!(blocked(code), [""; 0], "{code}");
        }
        for text in [
            "import com.example.File\n\nsuspend fun f() { File(\"a\").readText() }\n",
            "import com.example.Thread\n\nsuspend fun f() { Thread.sleep(1) }\n",
            "import com.example.runBlocking\n\nsuspend fun f() { runBlocking { } }\n",
            "suspend fun f() { statement.executeQuery() }\n",
            "suspend fun f() { Files.readString(path) }\n",
            "import com.example.launch\n\nfun f() { launch { Thread.sleep(1) } }\n",
        ] {
            assert_eq!(words("kotlin-blocking-in-coroutine", text), [""; 0], "{text}");
        }
    }

    #[test]
    fn a_thread_that_sleeps_becomes_a_delay() {
        let fixed = |code: &str| fixes("kotlin", "kotlin-blocking-in-coroutine", code);
        assert_eq!(
            fixed("package shop\n\nimport java.io.File\n\nsuspend fun f() { Thread.sleep(100) }\n"),
            [
                "package shop\n\nimport java.io.File\nimport kotlinx.coroutines.delay\n\nsuspend fun f() { delay(100) }\n"
            ]
        );
        assert_eq!(
            fixed("package shop\n\nsuspend fun f() { Thread.sleep(a * 2) }\n"),
            ["package shop\n\nimport kotlinx.coroutines.delay\n\nsuspend fun f() { delay(a * 2) }\n"]
        );
        assert_eq!(
            fixed("suspend fun f() { Thread.sleep(1) }\n"),
            ["import kotlinx.coroutines.delay\n\nsuspend fun f() { delay(1) }\n"]
        );
        assert_eq!(
            fixed("import kotlinx.coroutines.*\n\nsuspend fun f() { Thread.sleep(1) }\n"),
            ["import kotlinx.coroutines.*\n\nsuspend fun f() { delay(1) }\n"]
        );
        // What has to be the first in a file stays there.
        let code = "suspend fun f() { Thread.sleep(1) }\n";
        let done = "import kotlinx.coroutines.delay\n\nsuspend fun f() { delay(1) }\n";
        for header in [
            "@file:JvmName(\"Utils\")\n",
            "// Ours.\n@file:JvmName(\"Utils\") // for Java\n",
            "@file:JvmName(\"Utils\")\n@file:[JvmMultifileClass Suppress(\"unused\")]\n",
            "#!/usr/bin/env kotlin\n",
            "#!/usr/bin/env kotlin\n@file:DependsOn(\"a:b:1\")\n",
        ] {
            assert_eq!(fixed(&format!("{header}{code}")), [format!("{header}\n{done}")]);
            assert_eq!(fixed(&format!("{header}\n{code}")), [format!("{header}\n{done}")]);
        }
        assert_eq!(
            fixed(&format!("@file:JvmName(\"Utils\") {code}")),
            ["@file:JvmName(\"Utils\")\n\nimport kotlinx.coroutines.delay\n\n suspend fun f() { delay(1) }\n"]
        );
        assert_eq!(
            fixed(&format!("@file:JvmName(\"Utils\")\n\npackage shop\n\n{code}")),
            [format!("@file:JvmName(\"Utils\")\n\npackage shop\n\n{done}")]
        );
        for code in [
            "import com.example.delay\n\nsuspend fun f() { Thread.sleep(1) }\n",
            "suspend fun f() { Thread.sleep(1, 5) }\n",
            "suspend fun f() { Thread.sleep(Duration.ofSeconds(1)) }\n",
            "suspend fun delay(a: Int) {}\nsuspend fun f() { Thread.sleep(1) }\n",
        ] {
            assert_eq!(fixed(code), [""; 0], "{code}");
        }
    }

    const EITHER: &str = "import arrow.core.Either\nimport arrow.core.raise.Raise\nimport arrow.core.raise.either\n\n";

    fn dropped(code: &str) -> Vec<String> {
        words("kotlin-unused-either", &format!("{EITHER}{code}"))
    }

    #[test]
    fn results_that_are_dropped() {
        let save = "fun save(a: Int): Either<Problem, Unit> = TODO()\n";
        let of = |code: &str| dropped(&format!("{save}{code}"));
        assert_eq!(of("val e = either {\n    save(1)\n    2\n}\n"), ["save"]);
        assert_eq!(of("fun Raise<Problem>.f() {\n    save(1)\n}\n"), ["save"]);
        assert_eq!(
            of("fun Raise<Problem>.f() {\n    if (a) {\n        save(1)\n        save(2)\n    }\n}\n"),
            ["save"]
        );
        assert_eq!(of("context(raise: Raise<Problem>)\nfun f() {\n    save(1)\n}\n"), ["save"]);
        assert_eq!(
            dropped(
                "class Shop {\n    private suspend fun save(): Either<Problem, Unit> = TODO()\n    suspend fun f() = either { save(); 1 }\n}\n"
            ),
            ["save"]
        );
        let text = format!("{EITHER}{save}val e = either {{ save(1); 2 }}\n");
        assert_eq!(fixes("kotlin", "kotlin-unused-either", &text), [text.replace("save(1);", "save(1).bind();")]);
        for (errors, scope) in [
            ("Problem", "val e: Either<Problem, Int> = either { save(); 2 }"),
            ("Problem", "fun f(): Either<Problem, Int> = either { save(); 2 }"),
            ("Problem", "fun f(): Either<Problem, Int> { return either { save(); 2 } }"),
            ("Problem", "fun f() = either<Problem, Int> { save(); 2 }"),
            ("Problem", "fun Raise<Problem?>.f() { save() }"),
            ("Map<Int, String>", "fun Raise<Map<Int,String>>.f() { save() }"),
            ("(Int) -> Int", "fun Raise<(Int) -> Int>.f() { save() }"),
            ("Nothing", "fun Raise<Problem>.f() { save() }"),
            ("Problem", "fun Raise<Any?>.f() { save() }"),
        ] {
            let text = format!("{EITHER}fun save(): Either<{errors}, Unit> = TODO()\n{scope}\n");
            assert_eq!(fixes("kotlin", "kotlin-unused-either", &text).len(), 1, "{errors} in {scope}");
        }
        let own = format!("{EITHER}fun <E> save(): Either<E, Unit> = TODO()\nfun Raise<String>.f() {{ save() }}\n");
        assert_eq!(fixes("kotlin", "kotlin-unused-either", &own).len(), 1);
        let context = format!("{EITHER}{save}context(raise: Raise<Problem>)\nfun f() {{\n    save(1)\n}}\n");
        assert_eq!(fixes("kotlin", "kotlin-unused-either", &context), [""; 0]);
    }

    /// `.bind()` would not compile, the result is dropped all the same.
    #[test]
    fn errors_that_the_scope_cannot_raise() {
        for scope in [
            "fun Raise<String>.write() { save() }",
            "fun Raise<Map<Int, String>>.write() { save() }",
            "val e = either<String, Int> { save(); 2 }",
            "val e: Either<String, Int> = either { save(); 2 }",
            "fun f(): Either<String, Int> = either { save(); 2 }",
            "fun f(): Either<String, Int> { return either { save(); 2 } }",
            "val e = take(either { save(); 2 })",
            "val e: Result = either { save(); 2 }",
            "val r = recover({ save(); 2 }) { e: String -> 3 }",
        ] {
            let imports = "import arrow.core.raise.recover\n";
            let text = format!("{imports}{EITHER}fun save(): Either<Int, Unit> = TODO()\n{scope}\n");
            assert_eq!(words("kotlin-unused-either", &text), ["save"], "{scope}");
            assert_eq!(fixes("kotlin", "kotlin-unused-either", &text), [""; 0], "{scope}");
        }
    }

    #[test]
    fn results_that_are_used_or_not_known() {
        let save = "fun save(a: Int): Either<Problem, Unit> = TODO()\n";
        for code in [
            "val e = either { save(1).bind(); 2 }\n",
            "val e = either { val a = save(1); 2 }\n",
            "val e = either { save(1) }\n",
            "val e = either { use(save(1)); 2 }\n",
            "fun f() { save(1) }\n",
            "val e = either { items.map { save(1); 2 }; 3 }\n",
            "val e = either { shop.save(1); 2 }\n",
            "val e = either { val a = if (b) { save(1) } else { save(2) }; 3 }\n",
            "val e = either { try { save(1); 2 } catch (e: Exception) { 3 }; 4 }\n",
            "class Shop { fun save(a: Int) {} }\nval e = either { save(1); 2 }\n",
            "fun save(a: String) {}\nval e = either { save(1); 2 }\n",
            "fun Raise<Problem>.f(save: (Int) -> Unit) {\n    save(1)\n}\n",
        ] {
            assert_eq!(dropped(&format!("{save}{code}")), [""; 0], "{code}");
        }
        for code in [
            "fun save(): Either<Problem, Unit>? = null\nval e = either { save(); 2 }\n",
            "fun save() = find()\nval e = either { save(); 2 }\n",
            "fun Shop.save(): Either<Problem, Unit> = TODO()\nval e = either { save(); 2 }\n",
            "class Shop { fun save(): Either<Problem, Unit> = TODO() }\nval e = either { save(); 2 }\n",
            "val e = either { save(); 2 }\n",
        ] {
            assert_eq!(dropped(code), [""; 0], "{code}");
        }
        let own = "import com.example.Either\nimport arrow.core.raise.either\n\nfun save(): Either<A, B> = TODO()\nval e = either { save(); 2 }\n";
        assert_eq!(words("kotlin-unused-either", own), [""; 0]);
    }

    #[test]
    fn secrets_in_literals() {
        let found = |code: &str| check("kotlin", "kotlin-hardcoded-secret", code);
        for code in [
            "val dbPassword = \"hunter42\"\n",
            "class Config(val password: String = \"s3cr3t!\")\n",
            "fun f() { config.password = \"Tr0ub4dor\" }\n",
            "val c = connect(user = \"app\", password = \"postgres\")\n",
            "const val API_KEY = \"AKfycbx12345\"\n",
            "val accessToken = \"\"\"eyJhbGciOiJIUzI1NiJ9.e30.abc\"\"\"\n",
            "val clientSecret = \"QWxhZGRpbjpvcGVu\"\n",
        ] {
            let found = found(code);
            assert_eq!(found.len(), 1, "{code}");
            let value = found[0].1.trim_matches('"');
            assert!(!found[0].0.contains(value), "the message has the secret");
        }
        assert_eq!(found("val dbPassword = \"hunter42\"\n")[0].0, "The value of 'dbPassword' is written in the code");
    }

    #[test]
    fn cyrillic_names_and_values() {
        assert_eq!(words("kotlin-hardcoded-secret", "val парольPassword = \"секрет42\"\n"), ["\"секрет42\""]);
        for code in ["val пароль = \"секрет42\"\n", "val токенToken = \"предъявитель\"\n", "val яToken = \"я\"\n"]
        {
            assert_eq!(words("kotlin-hardcoded-secret", code), [""; 0], "{code}");
        }
        let suspend =
            "package магазин\n\nsuspend fun ждать(файл: Файл) { /* ж */ файл.readText(); Thread.sleep(пауза) }\n";
        assert_eq!(words("kotlin-blocking-in-coroutine", suspend), ["Thread.sleep"]);
        assert_eq!(
            fixes("kotlin", "kotlin-blocking-in-coroutine", suspend),
            [suspend
                .replace("магазин\n", "магазин\n\nimport kotlinx.coroutines.delay\n")
                .replace("Thread.sleep", "delay")]
        );
        let save = "fun сохранить(): Either<Ошибка, Unit> = TODO()\nval итог = either { сохранить(); 2 }\n";
        assert_eq!(dropped(save), ["сохранить"]);
    }

    #[test]
    fn literals_that_are_no_secret() {
        for code in [
            "val password = \"\"\n",
            "val password = \"$base-42abc\"\n",
            "val password = \"${env(\"X\")}abc42\"\n",
            "val password = System.getenv(\"DB_PASSWORD_1\")\n",
            "val password = props[\"password42\"]\n",
            "val password = \"changeme1\"\n",
            "val password = \"<your-password-1>\"\n",
            "val password = \"xxxxxxxx\"\n",
            "val password = \"********\"\n",
            "val password = \"Enter your password 1\"\n",
            "val password = \"spring.datasource.password\"\n",
            "val apiKey = \"X-Api-Key\"\n",
            "val refreshToken = \"refresh_token\"\n",
            "val token = \"bearer\"\n",
            "val secret = \"/run/secrets/db1\"\n",
            "val passwordField = \"hunter42\"\n",
            "val tokenUrl = \"abc123def\"\n",
            "val name = \"hunter42\"\n",
            "fun f() { login(\"hunter42\") }\n",
            "val password = \"hunter42\" + salt\n",
            "import org.junit.jupiter.api.Test\n\nval password = \"hunter42\"\n",
        ] {
            assert_eq!(words("kotlin-hardcoded-secret", code), [""; 0], "{code}");
        }
    }
}
