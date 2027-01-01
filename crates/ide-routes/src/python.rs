//! Flask, FastAPI and Starlette: decorated functions and `Route(…)` lists, under the prefixes of the blueprints, routers and apps they are registered
//! with, across modules. A route whose path or prefix is known only at run time is left out rather than listed under
//! a wrong URL. Django's routes are read in `django.rs`, from the same parsed files.

pub(in crate::ops::routes) mod django;
pub(in crate::ops::routes) mod drf;
pub(in crate::ops::routes) mod python_body;
pub(in crate::ops::routes) mod python_calls;

use super::source::{Lang, Source, is_word};
use super::{Endpoint, RouteSource, found};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options", "trace"];
/// The method an endpoint of a WebSocket is listed with.
pub(super) const WEBSOCKET: &str = "WS";
/// How many names and modules a lookup goes through.
const MAX_HOPS: usize = 6;

pub(super) type Span = Range<usize>;

/// A field of a class: its name, and where its type with the default is.
pub(super) type Field = (String, Span);

/// What a local name was imported as: a module, or a name in it.
pub(super) struct Import {
    pub module: String,
    pub name: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Flask,
    FastApi,
    Blueprint,
    ApiRouter,
    /// An app of Starlette, or a router of it.
    Starlette,
}

impl Kind {
    fn is_asgi_app(self) -> bool {
        matches!(self, Kind::FastApi | Kind::Starlette)
    }
}

/// An app, blueprint or router assigned to a name.
struct Object {
    name: String,
    kind: Kind,
    prefix: Option<Span>,
    /// What a blueprint calls itself.
    title: Option<Span>,
}

/// `parent.register_blueprint(child, …)`, `parent.include_router(child, …)` or `parent.mount(path, child)`.
struct Registration {
    parent: String,
    child: String,
    prefix: Option<Span>,
    mount: bool,
}

/// A route decorator, or an `add_url_rule` call.
struct Decorator {
    receiver: String,
    verb: String,
    path: Span,
    methods: Option<Span>,
    handler: String,
    /// Where the handler's name is defined, when it is in this file.
    defined: Option<usize>,
    endpoint: Option<Span>,
    at: usize,
}

/// `Route("/x", endpoint, methods=[…])` or `WebSocketRoute(…)` in a list of routes of Starlette.
struct Listed {
    path: Span,
    methods: Option<Span>,
    /// What answers: a function, or a class with a method per HTTP method.
    handler: String,
    websocket: bool,
    at: usize,
}

/// `Mount("/api", routes=[…])`, `Mount("/api", routes=NAME)` or `Mount("/api", app=NAME)`.
struct Mount {
    whole: Span,
    prefix: Option<Span>,
    /// The name of the list of routes, or of the app.
    child: Option<String>,
}

pub(super) struct File<'a> {
    pub path: &'a Path,
    /// The whole path, dotted: a module is found by the end of it.
    pub module: String,
    pub src: Source<'a>,
    /// By local name; a star import by `*module`.
    pub imports: BTreeMap<String, Import>,
    objects: Vec<Object>,
    decorators: Vec<Decorator>,
    registrations: Vec<Registration>,
    listed: Vec<Listed>,
    mounts: Vec<Mount>,
    pub constants: BTreeMap<String, Span>,
    /// `name = Class(…)`: the class.
    instances: HashMap<String, String>,
    pub classes: BTreeMap<String, BTreeMap<String, Span>>,
}

pub(super) fn is_name(text: &str, dots: bool) -> bool {
    !text.is_empty() && text.bytes().all(|c| is_word(c) || (dots && c == b'.'))
}

fn module_of(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.strip_suffix(".py").unwrap_or(&text);
    let text = text.strip_suffix("/__init__").unwrap_or(text);
    text.trim_matches('/').replace('/', ".")
}

pub(super) fn join_module(a: &str, b: &str) -> String {
    [a, b].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(".")
}

/// `name = value` or `name: type = value`: the name and where the value starts in the line.
fn assignment(line: &str) -> Option<(&str, usize)> {
    let end = line.bytes().position(|c| !is_word(c)).filter(|&n| n > 0)?;
    let mut sign = end + (line.len() - end - line[end..].trim_start().len());
    if line[sign..].starts_with(':') {
        sign += line[sign..].find('=')?;
    }
    let value = line[sign..].strip_prefix('=').filter(|v| !v.starts_with('='))?;
    Some((&line[..end], line.len() - value.trim_start().len()))
}

impl<'a> File<'a> {
    pub(super) fn new(path: &'a Path, text: &'a str) -> Self {
        let mut file = File {
            path,
            module: module_of(path),
            src: Source::new(text, Lang::Python),
            imports: BTreeMap::new(),
            objects: Vec::new(),
            decorators: Vec::new(),
            registrations: Vec::new(),
            listed: Vec::new(),
            mounts: Vec::new(),
            constants: BTreeMap::new(),
            instances: HashMap::new(),
            classes: BTreeMap::new(),
        };
        file.read_lines();
        file.read_calls();
        file.read_route_lists();
        file
    }

    fn read_lines(&mut self) {
        // The class whose body the lines are in, and the indentation of that body.
        let mut class: Option<(String, Option<usize>)> = None;
        let mut next = 0;
        let code = std::mem::take(&mut self.src.code);
        let lines: Vec<(usize, &str)> = code
            .split_inclusive('\n')
            .map(|line| {
                next += line.len();
                (next - line.len(), line.trim_end())
            })
            .filter(|(_, line)| !line.is_empty())
            .collect();
        self.src.code = code.clone();
        for (start, line) in lines {
            let text = line.trim_start();
            let indent = line.len() - text.len();
            let at = start + indent;
            if indent == 0 {
                class = text.strip_prefix("class ").map(|rest| {
                    let rest = rest.trim_start();
                    let end = rest.bytes().position(|c| !is_word(c)).unwrap_or(rest.len());
                    (rest[..end].to_owned(), None)
                });
                if let Some((name, _)) = &class {
                    self.classes.insert(name.clone(), BTreeMap::new());
                }
            } else if let Some((_, body)) = &mut class {
                body.get_or_insert(indent);
            }
            if text.starts_with("from ") || text.starts_with("import ") {
                let end = self.src.statement_end(at);
                self.read_import(&code[at..end]);
            } else if text.starts_with('@') {
                self.read_decorator(at);
            } else if let Some((name, value)) = assignment(text) {
                let value = at + value;
                let span = value..self.src.statement_end(value);
                self.read_object(name, value);
                if indent == 0 {
                    let callee = self.src.word(value, true);
                    if !callee.is_empty()
                        && code[value + callee.len()..].trim_start_matches([' ', '\t']).starts_with('(')
                    {
                        self.instances.insert(name.to_owned(), callee.to_owned());
                    }
                    self.constants.insert(name.to_owned(), span);
                } else if let Some((class, body)) = &class
                    && *body == Some(indent)
                    && let Some(attributes) = self.classes.get_mut(class)
                {
                    attributes.insert(name.to_owned(), span);
                }
            }
        }
    }

    fn read_import(&mut self, statement: &str) {
        let items = |list: &str| -> Vec<(String, Option<String>)> {
            let list = list.replace(['(', ')', '\\'], " ");
            let item = |item: &str| {
                let words: Vec<&str> = item.split_whitespace().collect();
                match words[..] {
                    [name] => Some((name.to_owned(), None)),
                    [name, "as", alias] => Some((name.to_owned(), Some(alias.to_owned()))),
                    _ => None,
                }
            };
            list.split(',').filter_map(item).collect()
        };
        if let Some(rest) = statement.strip_prefix("from ") {
            let Some((from, names)) = rest.split_once("import") else { return };
            let from = from.trim();
            let name = from.trim_start_matches('.');
            let dots = from.len() - name.len();
            let module = if dots == 0 {
                name.to_owned()
            } else {
                let mut package: Vec<&str> = self.module.split('.').collect();
                let up = if self.path.ends_with("__init__.py") { dots - 1 } else { dots };
                package.truncate(package.len().saturating_sub(up));
                join_module(&package.join("."), name)
            };
            for (name, alias) in items(names) {
                if name == "*" {
                    self.imports.insert(format!("*{module}"), Import { module: module.clone(), name: None });
                } else if is_name(&name, false) {
                    let import = Import { module: module.clone(), name: Some(name.clone()) };
                    self.imports.insert(alias.unwrap_or(name), import);
                }
            }
        } else if let Some(rest) = statement.strip_prefix("import ") {
            for (module, alias) in items(rest).into_iter().filter(|(m, _)| is_name(m, true)) {
                // `import a.b` binds `a`; `import a.b as c` binds `c` to `a.b`.
                let bound =
                    if alias.is_some() { module.as_str() } else { module.split('.').next().unwrap_or_default() };
                let import = Import { module: bound.to_owned(), name: None };
                self.imports.insert(alias.unwrap_or_else(|| bound.to_owned()), import);
            }
        }
    }

    fn read_object(&mut self, name: &str, value: usize) {
        let callee = self.src.word(value, true);
        let kind = match callee.rsplit('.').next() {
            Some("Flask") => Kind::Flask,
            Some("FastAPI") => Kind::FastApi,
            Some("Blueprint") => Kind::Blueprint,
            Some("APIRouter") => Kind::ApiRouter,
            Some("Starlette") => Kind::Starlette,
            Some("Router") if self.is_from_starlette("Router") => Kind::Starlette,
            _ => return,
        };
        let open = self.src.skip_space(value + callee.len());
        if self.src.bytes().get(open) == Some(&b'(') {
            let key = if kind == Kind::Blueprint { "url_prefix" } else { "prefix" };
            let args = self.call(open);
            let prefix = args.named(key);
            let title = args.positional(0).or_else(|| args.named("name")).filter(|_| kind == Kind::Blueprint);
            self.objects.push(Object { name: name.to_owned(), kind, prefix, title });
        }
    }

    /// Whether `name` is imported from Starlette or from FastAPI, which hands on its classes.
    fn is_from_starlette(&self, name: &str) -> bool {
        let from = |module: &str| matches!(module.split('.').next(), Some("starlette" | "fastapi"));
        self.imports.get(name).is_some_and(|i| i.name.as_deref() == Some(name) && from(&i.module))
    }

    fn read_route_lists(&mut self) {
        let arguments = |name: &str| -> Vec<(usize, usize)> {
            if !self.is_from_starlette(name) {
                return Vec::new();
            }
            let open = |at: usize| (at, self.src.skip_space(at + name.len()));
            self.src.words(name).map(open).filter(|(_, open)| self.src.bytes().get(*open) == Some(&b'(')).collect()
        };
        let mut listed = Vec::new();
        for (name, websocket) in [("Route", false), ("APIRoute", false), ("WebSocketRoute", true)] {
            for (at, open) in arguments(name) {
                let args = self.call(open);
                let Some(path) = args.positional(0).or_else(|| args.named("path")) else { continue };
                let handler = args.positional(1).or_else(|| args.named("endpoint"));
                let handler = handler.map_or("", |r| self.src.word(r.start, true));
                let handler = last_name(handler).to_owned();
                listed.push(Listed { path, methods: args.named("methods"), handler, websocket, at });
            }
        }
        let mut mounts = Vec::new();
        for (at, open) in arguments("Mount") {
            let args = self.call(open);
            let child = args.named("routes").or_else(|| args.named("app")).or_else(|| args.positional(1));
            let child = child.map(|r| self.src.code[r].to_owned()).filter(|name| is_name(name, true));
            let prefix = args.positional(0).or_else(|| args.named("path"));
            mounts.push(Mount { whole: at..self.src.close(open).unwrap_or(open), prefix, child });
        }
        (self.listed, self.mounts) = (listed, mounts);
    }

    fn read_decorator(&mut self, at: usize) {
        let start = self.src.skip_space(at + 1);
        let name = self.src.word(start, true);
        let open = self.src.skip_space(start + name.len());
        let Some((receiver, verb)) = name.rsplit_once('.') else { return };
        if self.src.bytes().get(open) != Some(&b'(')
            || !(VERBS.contains(&verb) || matches!(verb, "route" | "api_route" | "websocket" | "websocket_route"))
        {
            return;
        }
        let args = self.call(open);
        let Some(path) = args.positional(0).or_else(|| args.named("rule")).or_else(|| args.named("path")) else {
            return;
        };
        let after = self.src.close(open).map_or(self.src.code.len(), |n| n + 1);
        let code = &self.src.code[after..];
        let def = code.match_indices("def").map(|(i, _)| after + i).find(|&i| {
            let b = self.src.bytes();
            !is_word(b[i - 1]) && b.get(i + 3).is_some_and(u8::is_ascii_whitespace)
        });
        let defined = def.map(|def| self.src.skip_space(def + 3));
        let handler = defined.map_or("", |at| self.src.word(at, false));
        let decorator = Decorator {
            receiver: receiver.to_owned(),
            verb: verb.to_owned(),
            path,
            methods: args.named("methods"),
            handler: handler.to_owned(),
            defined,
            endpoint: args.named("endpoint"),
            at,
        };
        self.decorators.push(decorator);
    }

    /// The name after the only `def` or `class` of it in the file.
    fn definition(&self, name: &str) -> Option<usize> {
        let mut all = self.src.words(name).filter(|&at| {
            let line = self.src.code[..at].rfind('\n').map_or(0, |n| n + 1);
            matches!(self.src.code[line..at].split_whitespace().last(), Some("def" | "class"))
        });
        all.next().filter(|_| !name.is_empty() && all.next().is_none())
    }

    /// The calls of a method `name`: what is before the dot, and where its arguments open.
    pub fn calls(&self, name: &str) -> Vec<(usize, usize)> {
        let b = self.src.bytes();
        let call = |at: usize| {
            let open = self.src.skip_space(at + name.len());
            let start = b[..at].iter().rposition(|c| !is_word(*c) && *c != b'.').map_or(0, |n| n + 1);
            (at > start + 1 && b[at - 1] == b'.' && b.get(open) == Some(&b'(')).then_some((start, open))
        };
        self.src.words(name).filter_map(call).collect()
    }

    fn read_calls(&mut self) {
        let receiver = |start: usize, name: &str| {
            let whole = self.src.word(start, true);
            whole.strip_suffix(name).and_then(|w| w.strip_suffix('.')).unwrap_or_default().to_owned()
        };
        // `app.add_url_rule("/", view_func=index)`: Flask's route without a decorator.
        let mut rules = Vec::new();
        for (start, open) in self.calls("add_url_rule") {
            let args = self.call(open);
            let Some(path) = args.positional(0).or_else(|| args.named("rule")) else { continue };
            let view = args.named("view_func").or_else(|| args.positional(2));
            let at = view.map_or(0, |r| r.start);
            let whole = if at == 0 { "" } else { self.src.word(at, true) };
            let view = whole.strip_suffix(".as_view").unwrap_or(whole);
            // `Items.as_view("items")` names itself.
            let named = (view.len() < whole.len()).then(|| self.call(at + whole.len()).positional(0)).flatten();
            rules.push(Decorator {
                receiver: receiver(start, "add_url_rule"),
                verb: "route".to_owned(),
                path,
                methods: args.named("methods"),
                handler: view.rsplit('.').next().unwrap_or_default().to_owned(),
                defined: Some(view).filter(|v| !v.contains('.')).and_then(|v| self.definition(v)),
                endpoint: args.positional(1).or_else(|| args.named("endpoint")).or(named),
                at: start,
            });
        }
        // `router.add_api_route("/x", read, methods=["GET"])`: FastAPI's and Starlette's.
        for (name, verb) in [
            ("add_api_route", "route"),
            ("add_route", "route"),
            ("add_api_websocket_route", "websocket"),
            ("add_websocket_route", "websocket"),
        ] {
            for (start, open) in self.calls(name) {
                let args = self.call(open);
                let Some(path) = args.positional(0).or_else(|| args.named("path")) else { continue };
                let view = args.positional(1).or_else(|| args.named("endpoint")).or_else(|| args.named("route"));
                let view = view.map_or("", |r| self.src.word(r.start, true));
                rules.push(Decorator {
                    receiver: receiver(start, name),
                    verb: verb.to_owned(),
                    path,
                    methods: args.named("methods"),
                    handler: last_name(view).to_owned(),
                    defined: Some(view).filter(|v| !v.contains('.')).and_then(|v| self.definition(v)),
                    endpoint: None,
                    at: start,
                });
            }
        }
        let mut registrations = Vec::new();
        for (name, key) in [("register_blueprint", "url_prefix"), ("include_router", "prefix"), ("mount", "path")] {
            let mount = name == "mount";
            for (start, open) in self.calls(name) {
                let args = self.call(open);
                let child = match name {
                    "mount" => args.positional(1).or_else(|| args.named("app")),
                    "include_router" => args.positional(0).or_else(|| args.named("router")),
                    _ => args.positional(0).or_else(|| args.named("blueprint")),
                };
                let Some(child) = child else { continue };
                let prefix = args.positional(0).filter(|_| mount).or_else(|| args.named(key));
                let child = self.src.code[child].to_owned();
                registrations.push(Registration { parent: receiver(start, name), child, prefix, mount });
            }
        }
        self.decorators.extend(rules);
        self.registrations = registrations;
    }

    pub fn call(&self, open: usize) -> Call<'_> {
        Call(self.src.arguments(open))
    }

    /// The text of a string literal, its escapes undone; `None` for an f-string.
    pub(super) fn literal(&self, span: Span) -> Option<String> {
        self.formatted(span, &|_| None)
    }

    /// The text of a string, with what `value` gives for the names in the braces of an f-string.
    fn formatted(&self, span: Span, value: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        let mut out = String::new();
        for (prefix, text) in self.src.adjacent(span)? {
            let text = if prefix.contains(['r', 'R']) { text.to_owned() } else { unescape(text) };
            if !prefix.contains(['f', 'F']) {
                out.push_str(&text);
                continue;
            }
            let mut rest = text.as_str();
            while let Some(at) = rest.find(['{', '}']) {
                out.push_str(&rest[..at]);
                let brace = &rest[at..at + 1];
                if let Some(after) = rest[at + 1..].strip_prefix(brace) {
                    out.push_str(brace);
                    rest = after;
                    continue;
                }
                let (name, after) = rest[at..].strip_prefix('{')?.split_once('}')?;
                out.push_str(&value(name.trim())?);
                rest = after;
            }
            out.push_str(rest);
        }
        Some(out)
    }

    /// Where the parameters of the function open whose route is declared on `line`.
    pub(super) fn function_at(&self, line: u32, name: &str) -> Option<usize> {
        let d = self.decorators.iter().find(|d| d.handler == name && self.src.position(d.at).0 == line)?;
        let open = self.src.skip_space(d.defined? + name.len());
        (self.src.bytes().get(open) == Some(&b'(')).then_some(open)
    }

    /// The bases of a top-level class, and the fields it declares with a type: each name, and its type with the default.
    pub(super) fn class_body(&self, class: &str) -> Option<(Vec<String>, Vec<Field>)> {
        let code = &self.src.code;
        let starts =
            |at: usize| at >= 6 && code[..at].ends_with("class ") && (at == 6 || code.as_bytes()[at - 7] == b'\n');
        let at = self.src.words(class).find(|at| starts(*at))?;
        let open = self.src.skip_space(at + class.len());
        let bases = if self.src.bytes().get(open) == Some(&b'(') { self.src.arguments(open) } else { Vec::new() };
        let bases = bases.into_iter().filter(|(name, _)| name.is_none());
        let bases = bases.map(|(_, r)| last_name(self.src.word(r.start, true)).to_owned()).collect();
        let mut out = Vec::new();
        let (mut next, mut body) = (self.src.statement_end(at) + 1, None);
        while next < code.len() {
            let start = next;
            let end = self.src.statement_end(start);
            next = end + 1;
            let line = code[start..end].trim_end();
            let text = line.trim_start();
            if text.is_empty() {
                continue;
            }
            let indent = line.len() - text.len();
            if indent == 0 {
                break;
            }
            let word = self.src.word(start + indent, false);
            if indent == *body.get_or_insert(indent)
                && !word.is_empty()
                && let Some(rest) = text[word.len()..].trim_start().strip_prefix(':')
            {
                out.push((word.to_owned(), self.src.trim(start + line.len() - rest.len()..start + line.len())));
            }
        }
        Some((bases, out))
    }

    /// The names a path is made of: `settings.API` alone, in `settings.API + "/x"` and in `f"{settings.API}/x"`.
    fn names_in(&self, span: Span) -> Vec<String> {
        let names = std::cell::RefCell::new(Vec::new());
        for part in self.src.split(span, b'+') {
            let name = &self.src.code[part.clone()];
            if is_name(name, true) {
                names.borrow_mut().push(name.to_owned());
            } else {
                self.formatted(part, &|name| {
                    names.borrow_mut().push(name.to_owned());
                    Some(String::new())
                });
            }
        }
        names.into_inner()
    }
}

fn unescape(text: &str) -> String {
    let mut chars = text.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        out.extend(if c == '\\' { chars.next() } else { Some(c) });
    }
    out
}

pub(super) struct Call<'s>(Vec<(Option<&'s str>, Span)>);

impl Call<'_> {
    pub fn positional(&self, n: usize) -> Option<Span> {
        self.0.iter().filter(|(name, _)| name.is_none()).nth(n).map(|(_, r)| r.clone())
    }

    pub fn named(&self, key: &str) -> Option<Span> {
        self.0.iter().find(|(name, _)| *name == Some(key)).map(|(_, r)| r.clone())
    }
}

/// The files a module may be, the likeliest first.
struct Candidates {
    files: Vec<usize>,
    /// Whether the first is found from a folder above the importing file.
    above: bool,
}

/// Finds the file a module is where a file imports it: first those in a folder above both (`one/app/api.py` for
/// `app.api` in `one/app/main.py`), the outermost first, then any other, the nearest first.
pub(super) struct Modules<'f, 'a> {
    pub files: &'f [File<'a>],
    by_name: HashMap<&'f str, Vec<usize>>,
    found: RefCell<HashMap<(usize, String), Rc<Candidates>>>,
}

fn last_name(module: &str) -> &str {
    module.rsplit('.').next().unwrap_or(module)
}

fn shared_folders(a: &Path, b: &Path) -> usize {
    a.components().zip(b.components()).take_while(|(a, b)| a == b).count()
}

impl<'f, 'a> Modules<'f, 'a> {
    fn new(files: &'f [File<'a>]) -> Self {
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, file) in files.iter().enumerate() {
            by_name.entry(last_name(&file.module)).or_default().push(i);
        }
        Modules { files, by_name, found: RefCell::default() }
    }

    fn candidates(&self, module: &str, user: usize) -> Rc<Candidates> {
        let key = (user, module.to_owned());
        if let Some(known) = self.found.borrow().get(&key) {
            return known.clone();
        }
        let importer = &self.files[user];
        let (mut above, mut others) = (Vec::new(), Vec::new());
        for &i in self.by_name.get(last_name(module)).into_iter().flatten() {
            let file = &self.files[i];
            let Some(root) = file.module.strip_suffix(module).filter(|r| r.is_empty() || r.ends_with('.')) else {
                continue;
            };
            if format!("{}.", importer.module).starts_with(root) {
                above.push((root.len(), i));
            } else {
                others.push((usize::MAX - shared_folders(file.path, importer.path), i));
            }
        }
        above.sort_by_key(|(rank, _)| *rank);
        others.sort_by_key(|(rank, _)| *rank);
        let found = Rc::new(Candidates {
            above: !above.is_empty(),
            files: above.into_iter().chain(others).map(|(_, i)| i).collect(),
        });
        self.found.borrow_mut().insert(key, found.clone());
        found
    }

    pub fn file_of(&self, module: &str, user: usize) -> Option<usize> {
        self.candidates(module, user).files.first().copied()
    }

    /// The strings an expression is: a literal, a list of them, or a name for one.
    fn values(&self, file: usize, span: Span, hops: usize) -> Option<Vec<String>> {
        let f = &self.files[file];
        let span = f.src.trim(span);
        if span.is_empty() {
            return None;
        }
        if let Some(text) = f.literal(span.clone()) {
            return Some(vec![text]);
        }
        let single = |mut values: Vec<String>| if values.len() == 1 { values.pop() } else { None };
        let parts = f.src.split(span.clone(), b'+');
        if parts.len() > 1 {
            let parts: Option<Vec<String>> = parts.into_iter().map(|r| single(self.values(file, r, hops)?)).collect();
            return parts.map(|p| vec![p.concat()]);
        }
        let named = |name: &str| {
            let known = hops < MAX_HOPS && is_name(name, true);
            known.then(|| self.named(file, name, hops + 1)).flatten().and_then(single)
        };
        if let Some(text) = f.formatted(span.clone(), &named) {
            return Some(vec![text]);
        }
        let first = f.src.bytes()[span.start];
        if matches!(first, b'[' | b'(' | b'{') && f.src.close(span.start) == Some(span.end - 1) {
            let items = f.src.split(span.start + 1..span.end - 1, b',');
            let items: Option<Vec<_>> = items.into_iter().map(|r| self.values(file, r, hops)).collect();
            return items.map(|v| v.concat());
        }
        let name = &f.src.code[span];
        if hops < MAX_HOPS && is_name(name, true) { self.named(file, name, hops + 1) } else { None }
    }

    /// The value of `NAME`, `module.NAME` or `instance.ATTRIBUTE` in a file.
    fn named(&self, file: usize, dotted: &str, hops: usize) -> Option<Vec<String>> {
        let f = &self.files[file];
        let Some((head, attribute)) = dotted.split_once('.') else {
            if let Some(own) = f.constants.get(dotted) {
                return self.values(file, own.clone(), hops);
            }
            let bound = f.imports.get(dotted)?;
            let name = bound.name.as_ref().filter(|_| hops < MAX_HOPS)?;
            return self.named(self.file_of(&bound.module, file)?, name, hops + 1);
        };
        if attribute.contains('.') || hops >= MAX_HOPS {
            return None;
        }
        if let Some(class) = f.instances.get(head) {
            return self.attribute(file, class, attribute, hops);
        }
        let bound = f.imports.get(head)?;
        let Some(name) = &bound.name else {
            return self.named(self.file_of(&bound.module, file)?, attribute, hops + 1);
        };
        // `from app.core.config import settings`, or `from app import config`.
        if let Some(owner) = self.file_of(&bound.module, file)
            && let Some(class) = self.files[owner].instances.get(name)
        {
            return self.attribute(owner, class, attribute, hops);
        }
        self.named(self.file_of(&join_module(&bound.module, name), file)?, attribute, hops + 1)
    }

    /// An attribute of a class named in a file: `Settings().API_V1_STR`.
    fn attribute(&self, file: usize, class: &str, attribute: &str, hops: usize) -> Option<Vec<String>> {
        let f = &self.files[file];
        let (owner, class) = match class.split_once('.') {
            Some((_, name)) if name.contains('.') => return None,
            Some((module, name)) => {
                let bound = f.imports.get(module).filter(|b| b.name.is_none())?;
                (self.file_of(&bound.module, file)?, name)
            }
            None if f.classes.contains_key(class) => (file, class),
            None => {
                let bound = f.imports.get(class)?;
                (self.file_of(&bound.module, file)?, bound.name.as_deref()?)
            }
        };
        self.values(owner, self.files[owner].classes.get(class)?.get(attribute)?.clone(), hops + 1)
    }

    /// Whether a name is a class of a request's body: one the project has, or whose module was not read, and not what
    /// stands for a dependency (`SessionDep = Annotated[Session, Depends(…)]`).
    fn is_model(&self, file: usize, name: &str, hops: usize) -> bool {
        let f = &self.files[file];
        if f.classes.contains_key(name) {
            return true;
        }
        let Some(bound) = f.imports.get(name).filter(|_| hops < MAX_HOPS) else { return false };
        let Some(own) = &bound.name else { return false };
        match self.file_of(&bound.module, file) {
            Some(owner) => self.is_model(owner, own, hops + 1),
            // Classes of libraries are the request itself, its parts or what answers it.
            None => ["schema", "model", "dto"].iter().any(|part| bound.module.to_lowercase().contains(part)),
        }
    }

    pub fn strings(&self, file: usize, span: Span) -> Option<Vec<String>> {
        self.values(file, span, 0)
    }

    pub fn string(&self, file: usize, span: Span) -> Option<String> {
        let mut values = self.values(file, span, 0)?;
        if values.len() == 1 { values.pop() } else { None }
    }
}

/// An object by its file and its place there.
type Id = (usize, usize);

/// Finds the object a name refers to, also through modules that only pass it on (`from .items import router` in an
/// `__init__.py`). Modules that are not above the importing file are kept as `missing`.
struct Resolver<'m, 'f, 'a> {
    modules: &'m Modules<'f, 'a>,
    missing: RefCell<Vec<(usize, String)>>,
}

impl Resolver<'_, '_, '_> {
    fn own(&self, file: usize, name: &str) -> Option<Id> {
        let objects = &self.modules.files[file].objects;
        objects.iter().position(|o| o.name == name).map(|i| (file, i))
    }

    fn resolve(&self, file: usize, dotted: &str) -> Option<Id> {
        let path: Vec<&str> = dotted.split('.').collect();
        self.own(file, dotted).or_else(|| self.imported(file, &path, 0, &mut HashSet::new()))
    }

    fn imported(&self, file: usize, path: &[&str], hops: usize, seen: &mut HashSet<(usize, String)>) -> Option<Id> {
        let bound = self.modules.files[file].imports.get(*path.first()?)?;
        // Modules may import a name from each other in a circle.
        if !seen.insert((file, path.join("."))) {
            return None;
        }
        let names: Vec<&str> = bound.name.as_deref().into_iter().chain(path[1..].iter().copied()).collect();
        self.lookup(file, &bound.module, &names, hops, seen)
    }

    fn lookup(
        &self,
        from: usize,
        module: &str,
        path: &[&str],
        hops: usize,
        seen: &mut HashSet<(usize, String)>,
    ) -> Option<Id> {
        let (head, rest) = path.split_first()?;
        // `from app.routers import items`, then `items.router`: `items` is a module or a name in `app.routers`.
        if !rest.is_empty()
            && let Some(inner) = self.lookup(from, &join_module(module, head), rest, hops, seen)
        {
            return Some(inner);
        }
        let found = self.modules.candidates(module, from);
        if !found.above && !module.is_empty() {
            self.missing.borrow_mut().push((from, module.to_owned()));
        }
        found.files.iter().find_map(|&file| {
            let own = if rest.is_empty() { self.own(file, head) } else { None };
            own.or_else(|| if hops < MAX_HOPS { self.imported(file, path, hops + 1, seen) } else { None })
        })
    }
}

fn parse(sources: &[RouteSource]) -> Vec<File<'_>> {
    let python = sources.iter().filter(|s| s.path.0.extension().is_some_and(|e| e == "py"));
    python.map(|s| File::new(&s.path.0, &s.text)).collect()
}

/// The modules that a path or prefix takes a value from, or a router comes through, and that `files` lacks: a settings
/// module or a package's `__init__.py` names no framework, so the scan leaves it out.
fn missing(files: &[File]) -> Vec<(usize, String)> {
    let modules = Modules::new(files);
    let resolver = Resolver { modules: &modules, missing: RefCell::default() };
    let mut out = Vec::new();
    for (i, file) in files.iter().enumerate() {
        let known = |module: &str| modules.candidates(module, i).above;
        let objects = file.objects.iter().filter_map(|o| o.prefix.clone());
        let registered = file.registrations.iter().filter_map(|r| r.prefix.clone());
        let decorated = file.decorators.iter().flat_map(|d| [Some(d.path.clone()), d.methods.clone()]).flatten();
        let listed =
            file.listed.iter().map(|l| l.path.clone()).chain(file.mounts.iter().filter_map(|m| m.prefix.clone()));
        let all = objects.chain(registered).chain(decorated).chain(listed).chain(django::named_paths(file));
        for name in all.flat_map(|span| file.names_in(span)) {
            if !is_name(&name, true) || name.matches('.').count() > 1 {
                continue;
            }
            let Some(bound) = file.imports.get(name.split('.').next().unwrap_or_default()) else { continue };
            let inner = bound.name.as_ref().map(|name| join_module(&bound.module, name));
            if known(inner.as_ref().unwrap_or(&bound.module)) {
                continue;
            }
            if let Some(name) = &bound.name
                && known(&bound.module)
                && modules.file_of(&bound.module, i).is_some_and(|f| files[f].constants.contains_key(name))
            {
                continue;
            }
            let wanted = std::iter::once(bound.module.clone()).chain(inner);
            out.extend(wanted.filter(|m| !m.is_empty() && !known(m)).map(|m| (i, m)));
        }
        // A route's path starts with `/` or is empty: `@mock.patch("app.x")` is not one.
        let routed = file.decorators.iter().filter(|d| is_route(file, d)).map(|d| &d.receiver);
        let names: HashSet<&String> =
            file.registrations.iter().flat_map(|r| [&r.parent, &r.child]).chain(routed).collect();
        for name in names.into_iter().chain(file.mounts.iter().filter_map(|m| m.child.as_ref())) {
            resolver.resolve(i, name);
        }
    }
    out.append(&mut resolver.missing.borrow_mut());
    out.sort();
    out.dedup();
    out
}

fn is_route(file: &File, decorator: &Decorator) -> bool {
    file.literal(decorator.path.clone()).is_some_and(|p| p.is_empty() || p.starts_with('/'))
}

/// The sources that the ones of the scan name a value or a router from, read from the folders above the file that
/// imports them, up to its folder of `roots`.
pub(super) fn named_modules(sources: &[RouteSource], roots: &[PathBuf]) -> Vec<RouteSource> {
    let mut tried = sources.iter().map(|s| s.path.0.clone()).collect();
    follow(parse(sources), roots, &mut tried, MAX_HOPS)
}

/// The files that `module` may be for the file at `path`, which are in the folders above it up to its one of `roots`.
pub(super) fn module_paths(path: &Path, module: &str, roots: &[PathBuf]) -> Vec<PathBuf> {
    let Some(root) = roots.iter().filter(|r| path.starts_with(r)).max_by_key(|r| r.as_os_str().len()) else {
        return Vec::new();
    };
    // A relative import names the whole path.
    let whole = format!("{}.", module_of(root));
    let whole = module.strip_prefix(&whole).map(|m| (root.as_path(), m));
    let above = path.ancestors().skip(1).take_while(|dir| dir.starts_with(root)).map(|dir| (dir, module));
    let named = whole.into_iter().chain(above).map(|(dir, module)| dir.join(module.replace('.', "/")));
    named.flat_map(|at| [PathBuf::from(format!("{}.py", at.display())), at.join("__init__.py")]).collect()
}

fn follow(files: Vec<File>, roots: &[PathBuf], tried: &mut HashSet<PathBuf>, hops: usize) -> Vec<RouteSource> {
    let mut added = Vec::new();
    for (file, module) in missing(&files) {
        for path in module_paths(files[file].path, &module, roots) {
            if super::PACKAGES.iter().any(|p| path.components().any(|c| c.as_os_str() == *p))
                || !tried.insert(path.clone())
                || std::fs::metadata(&path).map_or(true, |m| m.len() > super::MAX_FILE_BYTES)
            {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                added.push(RouteSource { path: path.into(), text });
            }
        }
    }
    // A module read now may name one more.
    if !added.is_empty() && hops > 1 {
        let all = files.into_iter().chain(parse(&added)).collect();
        let more = follow(all, roots, tried, hops - 1);
        added.extend(more);
    }
    added
}

struct Parent {
    /// None for a `Mount(…)` in a list of routes, whose prefix is the whole one.
    id: Option<Id>,
    /// `Some(None)` for one known only at run time.
    prefix: Option<Option<String>>,
}

/// Every whole prefix of an object, one per chain of registrations up to an app; `None` where one is not known.
fn prefixes(modules: &Modules, parents: &HashMap<Id, Vec<Parent>>, id: Id, seen: &mut Vec<Id>) -> Vec<Option<String>> {
    let object = &modules.files[id.0].objects[id.1];
    let own = match (&object.prefix, object.kind) {
        (Some(span), Kind::Blueprint | Kind::ApiRouter) => modules.string(id.0, span.clone()),
        _ => Some(String::new()),
    };
    let above: Vec<&Parent> =
        parents.get(&id).into_iter().flatten().filter(|p| p.id.is_none_or(|id| !seen.contains(&id))).collect();
    if above.is_empty() {
        return vec![own];
    }
    seen.push(id);
    let mut out = Vec::new();
    for parent in above {
        // A blueprint's prefix given at its registration replaces its own; a router's comes before it.
        let added = match &parent.prefix {
            None => own.clone(),
            Some(given) if object.kind == Kind::Blueprint => given.clone(),
            Some(given) => given.as_ref().zip(own.as_ref()).map(|(given, own)| join_path(given, own)),
        };
        let up = parent.id.map_or_else(|| vec![Some(String::new())], |id| prefixes(modules, parents, id, seen));
        for up in up {
            let whole = up.zip(added.as_ref()).map(|(up, added)| join_path(&up, added));
            if !out.contains(&whole) {
                out.push(whole);
            }
        }
    }
    seen.pop();
    out
}

/// What registers or mounts each object.
fn parents(modules: &Modules, resolver: &Resolver) -> HashMap<Id, Vec<Parent>> {
    let files = modules.files;
    let mut parents: HashMap<Id, Vec<Parent>> = HashMap::new();
    for (i, file) in files.iter().enumerate() {
        for r in &file.registrations {
            let (Some(parent), Some(child)) = (resolver.resolve(i, &r.parent), resolver.resolve(i, &r.child)) else {
                continue;
            };
            let app = |id: Id| files[id.0].objects[id.1].kind.is_asgi_app();
            // Only ASGI apps mount other ones; blueprints and routers are registered.
            if parent == child || r.mount != (app(parent) && app(child)) {
                continue;
            }
            let prefix = r.prefix.clone().map(|span| modules.string(i, span));
            parents.entry(child).or_default().push(Parent { id: Some(parent), prefix });
        }
        for mount in &file.mounts {
            let child = mount.child.as_ref().and_then(|name| resolver.resolve(i, name));
            let Some(child) = child.filter(|id| files[id.0].objects[id.1].kind.is_asgi_app()) else { continue };
            for prefix in mounted(modules, i, mount.whole.end, 0) {
                parents.entry(child).or_default().push(Parent { id: None, prefix: Some(prefix) });
            }
        }
    }
    parents
}

/// The prefixes that the `Mount(…)`s around an offset give, also those around the list it is in, by its name.
fn mounted(modules: &Modules, file: usize, at: usize, hops: usize) -> Vec<Option<String>> {
    let f = &modules.files[file];
    let around = |(i, f): (usize, &File), at: usize| -> Option<Vec<Option<String>>> {
        let mount =
            f.mounts.iter().filter(|m| m.whole.start < at && at <= m.whole.end).max_by_key(|m| m.whole.start)?;
        let own = mount.prefix.clone().and_then(|span| modules.string(i, span));
        let above = mounted(modules, i, mount.whole.start, hops + 1);
        Some(above.into_iter().map(|up| Some(join_path(&up?, own.as_ref()?))).collect())
    };
    if hops >= MAX_HOPS {
        return vec![Some(String::new())];
    }
    if let Some(found) = around((file, f), at) {
        return found;
    }
    let list = f.constants.iter().find(|(_, span)| span.contains(&at)).map(|(name, _)| name);
    let Some(list) = list else { return vec![Some(String::new())] };
    let mut out = Vec::new();
    for (i, user) in modules.files.iter().enumerate() {
        for mount in &user.mounts {
            let named = mount.child.as_deref().is_some_and(|child| {
                let (head, rest) = child.split_once('.').map_or((child, None), |(head, rest)| (head, Some(rest)));
                if i == file && rest.is_none() && !user.imports.contains_key(head) {
                    return head == list;
                }
                let Some(bound) = user.imports.get(head) else { return false };
                let module = match (&bound.name, rest) {
                    (Some(name), None) if name == list => bound.module.clone(),
                    (Some(name), Some(rest)) if rest == list => join_module(&bound.module, name),
                    (None, Some(rest)) if rest == list => bound.module.clone(),
                    _ => return false,
                };
                modules.file_of(&module, i) == Some(file)
            });
            if named {
                out.extend(around((i, user), mount.whole.end).unwrap_or_default());
            }
        }
    }
    if out.is_empty() { vec![Some(String::new())] } else { out }
}

/// The names Flask knows a blueprint's endpoints under, those of the blueprints it is in before its own; one empty for
/// an app, `None` when one is not known.
fn namespaces(
    modules: &Modules,
    parents: &HashMap<Id, Vec<Parent>>,
    id: Id,
    seen: &mut Vec<Id>,
) -> Option<Vec<String>> {
    let object = &modules.files[id.0].objects[id.1];
    let own = match object.kind {
        Kind::Flask => return Some(vec![String::new()]),
        Kind::Blueprint => modules.string(id.0, object.title.clone()?)?,
        _ => return None,
    };
    seen.push(id);
    let above = parents.get(&id).into_iter().flatten().filter_map(|p| p.id).filter(|id| !seen.contains(id));
    let above: Vec<Id> = above.collect();
    let mut out = if above.is_empty() { vec![own.clone()] } else { Vec::new() };
    for parent in above {
        for space in namespaces(modules, parents, parent, seen)? {
            let whole = if space.is_empty() { own.clone() } else { format!("{space}.{own}") };
            if !out.contains(&whole) {
                out.push(whole);
            }
        }
    }
    seen.pop();
    Some(out)
}

/// A Flask endpoint by the name `url_for` knows it by, and where its view is.
#[derive(Debug, PartialEq)]
pub(crate) struct FlaskEndpoint {
    pub name: String,
    pub path: PathBuf,
    pub line: u32,
    pub col: u32,
}

pub(super) fn flask_endpoints(sources: &[RouteSource]) -> Vec<FlaskEndpoint> {
    let files = parse(sources);
    let modules = Modules::new(&files);
    let resolver = Resolver { modules: &modules, missing: RefCell::default() };
    let parents = parents(&modules, &resolver);
    let mut out: Vec<FlaskEndpoint> = Vec::new();
    for (i, file) in files.iter().enumerate() {
        for d in &file.decorators {
            let Some(target) = resolver.resolve(i, &d.receiver) else { continue };
            let Some(spaces) = namespaces(&modules, &parents, target, &mut Vec::new()) else { continue };
            let given = d.endpoint.clone().filter(|span| file.src.code[file.src.trim(span.clone())] != *"None");
            let own = given.map_or_else(|| Some(d.handler.clone()), |span| modules.string(i, span));
            let Some(own) = own.filter(|name| !name.is_empty()) else { continue };
            let (line, col) = file.src.position(d.defined.unwrap_or(d.at));
            for space in spaces {
                let name = if space.is_empty() { own.clone() } else { format!("{space}.{own}") };
                let found = FlaskEndpoint { name, path: file.path.to_path_buf(), line, col };
                if !out.contains(&found) {
                    out.push(found);
                }
            }
        }
    }
    out
}

pub(super) fn endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let files = parse(sources);
    let modules = Modules::new(&files);
    let resolver = Resolver { modules: &modules, missing: RefCell::default() };
    let parents = parents(&modules, &resolver);
    let mut out = Vec::new();
    for (i, file) in files.iter().enumerate() {
        for d in &file.decorators {
            let target = resolver.resolve(i, &d.receiver);
            let (framework, prefixes) = match target {
                Some(id) => {
                    let framework = match files[id.0].objects[id.1].kind {
                        Kind::FastApi | Kind::ApiRouter => "FastAPI",
                        Kind::Starlette => "Starlette",
                        Kind::Flask | Kind::Blueprint => "Flask",
                    };
                    (framework, prefixes(&modules, &parents, id, &mut Vec::new()))
                }
                // An app made by a factory: its routes are at least known by their own path.
                None if is_route(file, d) => {
                    let named = |name: &str| file.src.text.contains(name);
                    let framework = match () {
                        _ if named("fastapi") => "FastAPI",
                        _ if named("starlette") => "Starlette",
                        _ => "Flask",
                    };
                    (framework, vec![Some(String::new())])
                }
                None => continue,
            };
            let websocket = d.verb.starts_with("websocket");
            if framework == "Flask" && (websocket || ["head", "options", "trace"].contains(&d.verb.as_str())) {
                continue;
            }
            let methods = match &d.methods {
                _ if websocket => Some(vec![WEBSOCKET.to_owned()]),
                Some(span) => modules.values(i, span.clone(), 0),
                None if VERBS.contains(&d.verb.as_str()) => Some(vec![d.verb.clone()]),
                None => Some(vec!["GET".to_owned()]),
            };
            let Some((paths, methods)) = modules.values(i, d.path.clone(), 0).zip(methods) else { continue };
            let signature = d.defined.filter(|_| framework == "FastAPI" && !websocket);
            let signature = signature.map(|at| file.src.skip_space(at + d.handler.len()));
            let signature = signature.filter(|at| file.src.bytes().get(*at) == Some(&b'('));
            for prefix in prefixes.iter().flatten() {
                for (path, method) in paths.iter().flat_map(|p| methods.iter().map(move |m| (p, m))) {
                    let url = normalized(&join_path(prefix, path));
                    let method = method.to_uppercase();
                    let stem = last_name(&file.module);
                    let mut one = found(&file.src, file.path, framework, &method, url, stem, &d.handler, d.at);
                    if let Some(open) = signature {
                        let model = |name: &str| modules.is_model(i, name, 0);
                        let inputs = super::python_calls::inputs(&file.src, open, &one.url, &model);
                        let bodied = matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
                        (one.query, one.body) = (inputs.query, bodied && !inputs.body.is_empty());
                    }
                    out.push(one);
                }
            }
        }
        for l in &file.listed {
            let Some(path) = modules.string(i, l.path.clone()) else { continue };
            let methods = match &l.methods {
                _ if l.websocket => Some(vec![WEBSOCKET.to_owned()]),
                Some(span) => modules.values(i, span.clone(), 0),
                // A class answers the methods it has.
                None if l.handler.starts_with(char::is_uppercase) => Some(vec!["ANY".to_owned()]),
                None => Some(vec!["GET".to_owned()]),
            };
            for prefix in mounted(&modules, i, l.at, 0).iter().flatten() {
                for method in methods.iter().flatten() {
                    let url = normalized(&join_path(prefix, &path));
                    let (method, stem) = (method.to_uppercase(), last_name(&file.module));
                    out.push(found(&file.src, file.path, "Starlette", &method, url, stem, &l.handler, l.at));
                }
            }
        }
    }
    out.extend(django::endpoints(&modules));
    out
}

/// The names of the Django URL patterns of a project.
pub(super) fn url_names(sources: &[RouteSource]) -> django::UrlNames {
    let files = parse(sources);
    django::url_names(&Modules::new(&files))
}

/// A prefix and a rule with one `/` between them, as Flask and FastAPI join them.
fn join_path(prefix: &str, rule: &str) -> String {
    match (prefix, rule) {
        ("", path) | (path, "") => path.to_owned(),
        _ => format!("{}/{}", prefix.trim_end_matches('/'), rule.trim_start_matches('/')),
    }
}

/// Flask's `<int:id>` and Starlette's `{id:path}` as `{id}`, after a `/`.
pub(super) fn normalized(path: &str) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(at) = rest.find(['<', '{']) {
        let (before, tail) = rest.split_at(at);
        out.push_str(before);
        let flask = tail.starts_with('<');
        let end = tail.find(if flask { '>' } else { '}' });
        let name = end.map(|end| {
            let inner = &tail[1..end];
            if flask { inner.rsplit(':').next() } else { inner.split(':').next() }.unwrap_or(inner).trim()
        });
        match end.zip(name.filter(|n| is_name(n, false))) {
            Some((end, name)) => {
                out.push_str(&format!("{{{name}}}"));
                rest = &tail[end + 1..];
            }
            None => {
                out.push_str(&tail[..1]);
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    if out.starts_with('/') { out } else { format!("/{out}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources(files: &[(&str, &str)]) -> Vec<RouteSource> {
        let source =
            |(p, t): &(&str, &str)| RouteSource { path: Path::new("/p").join(p).into(), text: (*t).to_owned() };
        files.iter().map(source).collect()
    }

    fn urls(files: &[(&str, &str)]) -> Vec<String> {
        endpoints(&sources(files)).into_iter().map(|e| e.url).collect()
    }

    #[test]
    fn flask_endpoints_are_named_as_url_for_knows_them() {
        let app = "from flask import Flask\nfrom .admin import bp\nfrom .views import Items\napp = Flask(__name__)\napp.register_blueprint(bp)\n@app.route('/')\n@app.route('/home')\ndef index(): ...\n@app.get('/x', endpoint='other')\ndef x(): ...\ndef late(): ...\napp.add_url_rule('/late', view_func=late)\napp.add_url_rule('/items', view_func=Items.as_view('items'))\n";
        let admin = "from flask import Blueprint\nbp = Blueprint('admin', __name__)\ninner = Blueprint('inner', __name__)\nbp.register_blueprint(inner)\n@bp.route('/')\nasync def index(): ...\n@inner.route('/')\ndef deep(): ...\nother = Blueprint(NAME, __name__)\n@other.route('/')\ndef unknown(): ...\n";
        let api = "from fastapi import FastAPI\napi = FastAPI()\n@api.get('/')\ndef root(): ...\n";
        let found = flask_endpoints(&sources(&[("shop/app.py", app), ("shop/admin.py", admin), ("api.py", api)]));
        let show = |e: &FlaskEndpoint| {
            format!("{} {}:{}:{}", e.name, e.path.file_name().unwrap().to_string_lossy(), e.line + 1, e.col)
        };
        assert_eq!(
            found.iter().map(show).collect::<Vec<_>>(),
            [
                "index app.py:8:4",
                "other app.py:10:4",
                "late app.py:11:4",
                "items app.py:13:0",
                "admin.index admin.py:6:10",
                "admin.inner.deep admin.py:8:4",
            ]
        );
    }

    #[test]
    fn blueprints_and_routers_give_their_prefix() {
        let files = [
            (
                "app.py",
                "from fastapi import FastAPI\nfrom .routers import users\napp = FastAPI()\napp.include_router(users.router, prefix=\"/api\")\n",
            ),
            (
                "routers/users.py",
                "from fastapi import APIRouter\nrouter = APIRouter(prefix=\"/users\")\n@router.get(\n    \"/{id:int}\",\n    response_model=User,\n)\n@cached\nasync def one(id: int): ...\n",
            ),
            (
                "shop.py",
                "from flask import Blueprint\nbp = Blueprint('shop', __name__, url_prefix='/shop')\n@bp.route('/<int:id>', methods=['GET', 'POST'])\ndef item(id):\n    pass\n",
            ),
        ];
        let got: Vec<_> = endpoints(&sources(&files))
            .iter()
            .map(|e| format!("{} {} {} {}.{}", e.framework, e.method, e.url, e.controller, e.method_name))
            .collect();
        assert_eq!(
            got,
            [
                "FastAPI GET /api/users/{id} users.one",
                "Flask GET /shop/{id} shop.item",
                "Flask POST /shop/{id} shop.item"
            ]
        );
    }

    fn listed(files: &[(&str, &str)]) -> Vec<String> {
        let show = |e: &Endpoint| format!("{} {} {} {}", e.framework, e.method, e.url, e.method_name);
        endpoints(&sources(files)).iter().map(show).collect()
    }

    #[test]
    fn websockets_and_routes_added_by_a_call_are_listed() {
        let app = r#"from fastapi import APIRouter, FastAPI
app = FastAPI()
router = APIRouter(prefix="/chat")
@router.websocket("/ws/{room}")
async def ws(socket, room: str): ...
@app.api_route("/multi", methods={"GET", "HEAD"})
def multi(): ...
def read(): ...
router.add_api_route("/late", read, methods=["POST"])
router.add_api_websocket_route("/late-ws", ws)
app.include_router(router, prefix="/api")
"#;
        assert_eq!(
            listed(&[("main.py", app)]),
            [
                "FastAPI WS /api/chat/ws/{room} ws",
                "FastAPI GET /multi multi",
                "FastAPI HEAD /multi multi",
                "FastAPI POST /api/chat/late read",
                "FastAPI WS /api/chat/late-ws ws",
            ]
        );
    }

    #[test]
    fn a_fastapi_function_says_what_its_request_has() {
        let main = r#"from fastapi import FastAPI, Request
from .schemas import Item
from .deps import SessionDep
app = FastAPI()
@app.post("/items/{id}")
async def add(id: int, item: Item, db: SessionDep, notify: bool = False): ...
@app.post("/raw")
async def raw(request: Request, db: SessionDep): ...
@app.get("/items")
def many(q: str, limit: int = 10): ...
"#;
        let deps = "from fastapi import Depends\nSessionDep = Annotated[Session, Depends(get_db)]\n";
        let files = [("app/main.py", main), ("app/deps.py", deps)];
        let got: Vec<_> = endpoints(&sources(&files)).into_iter().map(|e| (e.url, e.query, e.body)).collect();
        let owned = |q: &[&str]| q.iter().map(|q| (*q).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            got,
            [
                ("/items/{id}".to_owned(), owned(&["notify=false"]), true),
                ("/raw".to_owned(), vec![], false),
                ("/items".to_owned(), owned(&["q", "limit=10"]), false),
            ]
        );
    }

    #[test]
    fn prefixes_put_together_of_settings_are_known() {
        let main = r#"from fastapi import FastAPI
from . import items
from .config import settings
app = FastAPI()
app.include_router(items.router, prefix=f"{settings.API}/items")
app.include_router(items.router, prefix=settings.API + "/things")
app.include_router(items.router, prefix=f"{unknown()}/no")
"#;
        let config = "class Settings:\n    API: str = \"/v1\"\nsettings = Settings()\n";
        let items =
            "from fastapi import APIRouter\nrouter = APIRouter()\n@router.get(f\"/{{id}}\")\ndef one(id): ...\n";
        let files = [("app/main.py", main), ("app/config.py", config), ("app/items.py", items)];
        assert_eq!(urls(&files), ["/v1/items/{id}", "/v1/things/{id}"]);
        let wanted: Vec<String> = missing(&parse(&sources(&files[..1]))).into_iter().map(|(_, m)| m).collect();
        assert!(wanted.iter().any(|m| m.ends_with("app.config")), "{wanted:?}");
    }

    #[test]
    fn starlette_lists_its_routes_under_their_mounts() {
        let main = r#"from starlette.applications import Starlette
from starlette.routing import Mount, Route, WebSocketRoute
from api import app as api_app
from . import users
inner = [Route("/deep", deep)]
app = Starlette(debug=True, routes=[
    Route("/", home, name="home"),
    Route("/edit/{id:int}", endpoint=views.edit, methods=["POST", "PUT"]),
    Route("/things", Things),
    WebSocketRoute("/ws", ws),
    Mount("/v1", routes=[Route("/a", a), Mount("/in", routes=inner)]),
    Mount("/users", routes=users.routes),
    Mount("/api", app=api_app),
])
"#;
        let users = "from starlette.routing import Route\nroutes = [Route(\"/{name}\", user)]\n";
        let api = "from fastapi import FastAPI\napp = FastAPI()\n@app.get(\"/items\")\ndef items(): ...\n";
        assert_eq!(
            listed(&[("web/main.py", main), ("web/users.py", users), ("api.py", api)]),
            [
                "Starlette GET /v1/in/deep deep",
                "Starlette GET / home",
                "Starlette POST /edit/{id} edit",
                "Starlette PUT /edit/{id} edit",
                "Starlette ANY /things Things",
                "Starlette GET /v1/a a",
                "Starlette WS /ws ws",
                "Starlette GET /users/{name} user",
                "FastAPI GET /api/items items",
            ]
        );
        // Another library's `Route` is none.
        assert!(listed(&[("x.py", "from falcon import Route\nr = Route(\"/x\", y)\n")]).is_empty());
    }

    #[test]
    fn a_router_is_followed_through_the_modules_that_pass_it_on() {
        let router = |path: &str| {
            format!("from fastapi import APIRouter\nrouter = APIRouter()\n\n@router.get(\"{path}\")\ndef read(): ...\n")
        };
        let main = r#"from fastapi import FastAPI
import app.api
from app import api as routes
from app.api import items_router, loop, orders

application = FastAPI()
application.include_router(items_router, prefix="/a")
application.include_router(orders.router, prefix="/b")
application.include_router(routes.users_router, prefix="/c")
application.include_router(app.api.users_router, prefix="/d")
application.include_router(loop, prefix="/e")
"#;
        let api = "from .v1 import items_router, orders\nfrom .v1.users import router as users_router\nfrom .v1 import loop\n";
        let v1 = "from .items import router as items_router\nfrom . import orders\nfrom app.api import loop\n";
        let files = [
            ("app/main.py", main),
            ("app/api/__init__.py", api),
            ("app/api/v1/__init__.py", v1),
            ("app/api/v1/items.py", &router("/items")),
            ("app/api/v1/orders.py", &router("/orders")),
            ("app/api/v1/users.py", &router("/users")),
        ];
        assert_eq!(urls(&files), ["/a/items", "/b/orders", "/c/users", "/d/users"]);
    }

    #[test]
    fn a_module_next_to_the_importing_file_comes_before_another_services() {
        let main = |name: &str| {
            format!(
                "from fastapi import FastAPI\nfrom app.api import router\napp = FastAPI()\napp.include_router(router, prefix=\"/{name}\")\n"
            )
        };
        let child = |name: &str| {
            format!("from fastapi import APIRouter\nrouter = APIRouter()\n@router.get(\"/{name}\")\ndef read(): ...\n")
        };
        let files = [
            ("one/app/main.py", main("one")),
            ("one/app/api/__init__.py", "from .items import router\n".to_owned()),
            ("one/app/api/items.py", child("items")),
            ("two/app/main.py", main("two")),
            ("two/app/api/__init__.py", "from .users import router\n".to_owned()),
            ("two/app/api/users.py", child("users")),
        ];
        let files: Vec<_> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        assert_eq!(urls(&files), ["/one/items", "/two/users"]);
    }

    #[test]
    fn a_nearer_module_without_the_router_is_passed_over_and_circles_end() {
        let files = [
            (
                "svc/app/main.py",
                "from fastapi import FastAPI\nfrom users import router\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\n",
            ),
            ("svc/app/users.py", "import fastapi\nfrom users import router\n"),
            (
                "libs/users/__init__.py",
                "from fastapi import APIRouter\nrouter = APIRouter()\n@router.get(\"/users\")\ndef read(): ...\n",
            ),
        ];
        assert_eq!(urls(&files), ["/api/users"]);
        let mut circle = vec![(
            "tests/t.py".to_owned(),
            "import fastapi\nfrom common import router\n@router.get(\"/a\")\ndef t(): ...\n",
        )];
        for i in 0..12 {
            circle.push((format!("l{i}/common/__init__.py"), "from base import router\n"));
            circle.push((format!("k{i}/base/__init__.py"), "from common import router\n"));
        }
        let circle: Vec<_> = circle.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        assert!(missing(&parse(&sources(&circle))).len() < 100);
    }

    #[test]
    fn the_project_folder_may_be_a_package_itself() {
        let init = "from flask import Flask\nfrom . import auth\nfrom .shop import bp\nfrom . import config\napp = Flask(__name__)
app.register_blueprint(auth.bp, url_prefix=config.AUTH)\napp.register_blueprint(bp, url_prefix=\"/shop\")\n";
        let views = |path: &str| {
            format!(
                "from flask import Blueprint\nbp = Blueprint(\"b\", __name__)\n@bp.get(\"{path}\")\ndef view(): ...\n"
            )
        };
        let files = [
            ("__init__.py", init),
            ("auth.py", &views("/login")),
            ("shop.py", &views("/cart")),
            ("config.py", "AUTH = \"/auth\"\n"),
        ];
        assert_eq!(urls(&files), ["/auth/login", "/shop/cart"]);
        assert_eq!(missing(&parse(&sources(&files))), []);
    }

    #[test]
    fn a_prefix_known_only_at_run_time_leaves_the_routes_out() {
        let main = r#"from fastapi import FastAPI
from .config import settings
from .items import router
app = FastAPI()
app.include_router(router, prefix=PREFIX)
app.include_router(router, prefix=settings.API)
@app.get(f"/{x}")
def dynamic(): ...
@mock.patch("app.items")
def patched(): ...
"#;
        let config = "class Settings(BaseSettings):\n    API: str = \"/v1\"\n\nsettings = Settings()\n";
        let items = "from fastapi import APIRouter\nrouter = APIRouter()\n@router.get(\"/items/\")\ndef read(): ...\n";
        let files = [("app/main.py", main), ("app/config.py", config), ("app/items.py", items)];
        assert_eq!(urls(&files), ["/v1/items/"]);
    }

    #[test]
    fn modules_the_scan_leaves_out_are_read_where_they_are_imported() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        let mut scanned = Vec::new();
        for (rel, text, by_scan) in [
            (
                "app/main.py",
                "from fastapi import FastAPI\nfrom app.api import router\nfrom app.config import settings\napp = FastAPI()\napp.include_router(router, prefix=settings.API)\n",
                true,
            ),
            (
                "app/api/items.py",
                "from fastapi import APIRouter\nrouter = APIRouter()\n@router.get(\"/items\")\ndef read(): ...\n",
                true,
            ),
            ("app/api/__init__.py", "from .v1 import router\n", false),
            ("app/api/v1.py", "from .items import router\n", false),
            ("app/config.py", "class Settings:\n    API = \"/v1\"\n\nsettings = Settings()\n", false),
        ] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            if by_scan {
                scanned.push(RouteSource { path: path.into(), text: text.to_owned() });
            }
        }
        let added = named_modules(&scanned, std::slice::from_ref(&root));
        scanned.extend(added);
        assert_eq!(endpoints(&scanned).iter().map(|e| e.url.as_str()).collect::<Vec<_>>(), ["/v1/items"]);
    }
}
