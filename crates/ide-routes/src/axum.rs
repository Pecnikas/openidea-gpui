//! Axum routes, those of utoipa's and aide's routers included. A router is followed through variables, functions and
//! their parameters, modules and crates to where `nest` gives it a prefix. A route whose path or prefix is only known
//! at run time is left out. The mistakes Axum panics about when the router is built are found on the way.

use super::{Endpoint, RouteSource};
use source::{At, Files, Program, REGISTERS, segments};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use tree_sitter::Node;

mod source;
#[cfg(test)]
mod tests;

/// How deep functions that make routers may call one another.
const MAX_CALLS: usize = 12;
/// How many values may be read on the way to one: values may be defined by one another.
const MAX_DEPTH: usize = 60;
/// More steps than this for one router are not taken.
const MAX_STEPS: usize = 200_000;
const STACK: usize = 64 << 20;

const VERBS: [&str; 9] = ["get", "post", "put", "patch", "delete", "head", "options", "trace", "connect"];

/// What is wrong with a registration.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Mistake {
    /// `users` for `/users`.
    NoSlash,
    /// `/:id` and `/*rest`, which Axum 0.8 writes `/{id}` and `/{*rest}`.
    OldCapture,
    /// `nest("/", …)`, which is `merge`.
    NestAtRoot,
    /// The method and path of a route that is there already: its URL, file and line.
    Overlap { route: String, file: PathBuf, line: u32 },
    /// The path has more parameters than the handler's `Path<…>` takes, which fails every request.
    Captures { path: usize, handler: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Problem {
    pub path: PathBuf,
    /// In bytes, the literal with its quotes.
    pub range: Range<usize>,
    pub mistake: Mistake,
    /// What replaces the path between the quotes.
    pub fix: Option<String>,
}

#[derive(Default)]
pub(super) struct Axum {
    pub endpoints: Vec<Endpoint>,
    pub problems: Vec<Problem>,
    pub links: Vec<Link>,
}

/// A registration and the function that answers it, each a file and a range in bytes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Link {
    /// The path as it is written.
    pub route: (PathBuf, Range<usize>),
    /// The function's name.
    pub handler: (PathBuf, Range<usize>),
    /// From the start of the function to its body.
    pub header: Range<usize>,
}

pub(super) fn read(sources: &[RouteSource]) -> Axum {
    // Whatever depends on Axum says so, in a source or a manifest.
    let rust = |s: &RouteSource| s.path.0.extension().is_some_and(|e| e == "rs" || e == "toml");
    if !sources.iter().any(|s| rust(s) && (s.text.contains("axum") || s.text.contains("aide::"))) {
        return Axum::default();
    }
    // Routers are followed by recursion, which may go deep.
    std::thread::scope(|scope| {
        let read = std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, || {
            let files = Files::read(sources);
            let program = Program::new(&files);
            Reader { program: &program, inner: RefCell::default(), problems: RefCell::default(), steps: Cell::new(0) }
                .read()
        });
        read.ok().and_then(|thread| thread.join().ok()).unwrap_or_default()
    })
}

/// A call being looked into: what the parameters of `func` stand for in it.
struct Frame<'t> {
    func: usize,
    given: HashMap<&'t str, Value<'t>>,
    outer: Look<'t>,
    depth: usize,
}

type Look<'t> = Option<Rc<Frame<'t>>>;

/// An expression and the call it is read in.
#[derive(Clone)]
struct Value<'t> {
    at: At<'t>,
    look: Look<'t>,
    /// Not on every way through the function.
    maybe: bool,
}

#[derive(Clone)]
struct Route<'t> {
    method: String,
    /// As written, its prefixes included.
    url: String,
    handler: Option<At<'t>>,
    /// The path of the registration, or what names the handler.
    at: At<'t>,
    maybe: bool,
}

struct Reader<'t> {
    program: &'t Program<'t>,
    /// Routers that are part of another one.
    inner: RefCell<Vec<(usize, usize)>>,
    problems: RefCell<Vec<Problem>>,
    steps: Cell<usize>,
}

impl<'t> Reader<'t> {
    fn read(self) -> Axum {
        let mut whole = Vec::new();
        let mut seen = HashSet::new();
        for call in &self.program.registrations {
            // The last call of the chain has the whole router.
            let mut node = call.node;
            while let Some(outer) = node
                .parent()
                .filter(|p| p.kind() == "field_expression" && p.child_by_field_name("value") == Some(node))
                .and_then(|p| p.parent())
                .filter(|p| p.kind() == "call_expression")
            {
                node = outer;
            }
            let at = At { file: call.file, node };
            if seen.insert((at.file, node.id())) {
                self.steps.set(0);
                if let Some(routes) = self.chain(&Value { at, look: None, maybe: false }, 0) {
                    whole.push(((at.file, node.id()), routes));
                }
            }
        }
        let inner: HashSet<_> = self.inner.take().into_iter().collect();
        let mut endpoints = Vec::new();
        let mut listed = HashSet::new();
        let mut links = Vec::new();
        for (_, routes) in whole.iter().filter(|(id, _)| !inner.contains(id)) {
            self.overlaps(routes);
            for route in routes {
                let key = (route.at.file, route.at.node.start_byte(), route.method.clone(), route.url.clone());
                self.check_captures(route);
                if listed.insert(key) {
                    endpoints.push(self.endpoint(route));
                    links.extend(self.link(route));
                }
            }
        }
        let mut problems = self.problems.take();
        let mut seen = HashSet::new();
        problems.retain(|p| seen.insert(p.clone()));
        let mut seen = HashSet::new();
        links.retain(|l| seen.insert(l.clone()));
        Axum { endpoints, problems, links }
    }

    // Routers

    /// The routes of a router; none when it is not known to be one. Whatever is read here is part of another router.
    fn router(&self, value: &Value<'t>, depth: usize) -> Option<Vec<Route<'t>>> {
        let step = self.steps.replace(self.steps.get() + 1);
        if depth > MAX_DEPTH || step > MAX_STEPS {
            return None;
        }
        let before = self.inner.borrow().len();
        let node = value.at.node;
        if node.kind() == "call_expression" {
            self.inner.borrow_mut().push((value.at.file, node.id()));
        }
        let found = match node.kind() {
            "call_expression" => match self.callee(value.at) {
                Callee::Method => self.chain(value, depth),
                Callee::Path(path) => self.made(value, path, depth),
                Callee::Other => None,
            },
            _ => self.any_of(self.values(value), depth, Self::router),
        };
        if found.is_none() {
            self.inner.borrow_mut().truncate(before);
        }
        found
    }

    /// What `read` finds in the values an expression can have.
    fn any_of(
        &self,
        values: Vec<Value<'t>>,
        depth: usize,
        read: impl Fn(&Self, &Value<'t>, usize) -> Option<Vec<Route<'t>>>,
    ) -> Option<Vec<Route<'t>>> {
        let mut out: Option<Vec<Route>> = None;
        for value in values {
            let Some(found) = read(self, &value, depth + 1) else { continue };
            let out = out.get_or_insert_default();
            for mut route in found {
                route.maybe |= value.maybe;
                let same = |r: &&mut Route| r.at == route.at && r.method == route.method && r.url == route.url;
                match out.iter_mut().find(same) {
                    Some(known) => known.maybe &= route.maybe,
                    None => out.push(route),
                }
            }
        }
        out
    }

    /// `Router::new()`, or a function that makes a router.
    fn made(&self, value: &Value<'t>, path: &'t str, depth: usize) -> Option<Vec<Route<'t>>> {
        let names = segments(path);
        let args = arguments(value.at);
        if let [.., ty, make] = names.as_slice()
            && matches!(ty.as_str(), "Router" | "OpenApiRouter" | "ApiRouter")
            && matches!(make.as_str(), "new" | "default" | "with_openapi")
        {
            let owner = path.rsplit_once("::").map_or(path, |(owner, _)| owner);
            return self.program.is_axum(owner, value.at).then(Vec::new);
        }
        if matches!(names.last()?.as_str(), "Ok" | "Some") {
            let at = *args.first()?;
            return self.router(&Value { at, ..value.clone() }, depth + 1);
        }
        let func = self.program.function(path, value.at)?;
        self.any_of(self.results(func, &args, value)?, depth, Self::router)
    }

    /// `a.route(…).nest(…)`: its calls from the first to the last.
    fn chain(&self, value: &Value<'t>, depth: usize) -> Option<Vec<Route<'t>>> {
        let (mut calls, mut node) = (Vec::new(), value.at.node);
        while node.kind() == "call_expression"
            && let Some(callee) = node.child_by_field_name("function").filter(|f| f.kind() == "field_expression")
            && let (Some(of), Some(name)) = (callee.child_by_field_name("value"), callee.child_by_field_name("field"))
        {
            calls.push((self.program.text(At { file: value.at.file, node: name }), of, node));
            node = of;
        }
        calls.reverse();
        let here = |node| Value { at: At { file: value.at.file, node }, ..value.clone() };
        let old_captures = calls.iter().any(|(name, ..)| *name == "without_v07_checks");
        let mut routes = self.router(&here(node), depth + 1);
        for (name, of, call) in calls {
            let call = here(call);
            let args: Vec<Value> = arguments(call.at).into_iter().map(|at| Value { at, ..value.clone() }).collect();
            match (name, args.as_slice()) {
                ("route" | "api_route" | "route_service", [path, service]) => {
                    // The `route` of a browser that is driven by a test takes the whole address.
                    if routes.is_none() && self.program.text(path.at).contains("://") {
                        return None;
                    }
                    let listed = if name == "route_service" {
                        Some(vec![("ANY".to_owned(), None)])
                    } else {
                        self.methods(service, depth + 1)
                    };
                    // Many things have a `route`: only what is given a handler is taken for a router.
                    if routes.is_none() && listed.is_none() {
                        return None;
                    }
                    let routes = routes.get_or_insert_default();
                    self.check_path(path, false, old_captures);
                    let Some(url) = self.string(path, depth + 1) else { continue };
                    for (method, handler) in listed.unwrap_or_else(|| vec![("ANY".to_owned(), None)]) {
                        routes.push(Route { method, url: url.clone(), handler, at: path.at, maybe: false });
                    }
                }
                ("nest" | "nest_api_service" | "nest_service", [path, inner]) => {
                    let mut nested = self.router(inner, depth + 1);
                    if nested.is_none() && routes.is_none() {
                        return None;
                    }
                    self.check_path(path, true, old_captures);
                    if nested.is_none() && name == "nest_service" {
                        let (method, url) = ("ANY".to_owned(), "/{*rest}".to_owned());
                        nested = Some(vec![Route { method, url, handler: None, at: path.at, maybe: false }]);
                    }
                    let routes = routes.get_or_insert_default();
                    let (Some(prefix), Some(nested)) = (self.string(path, depth + 1), nested) else { continue };
                    routes.extend(nested.into_iter().map(|r| Route { url: nest(&prefix, &r.url), ..r }));
                }
                ("merge", [other]) => {
                    if let Some(merged) = self.router(other, depth + 1) {
                        routes.get_or_insert_default().extend(merged);
                    }
                }
                ("routes", [handlers]) => {
                    if let Some(described) = self.described(handlers) {
                        routes.get_or_insert_default().extend(described);
                    }
                }
                // `self.routes()`, or an extension of the router itself.
                _ if !REGISTERS.contains(&name) => {
                    let of_self = of.kind() == "self";
                    if (routes.is_none() || !is_routers_own(name))
                        && let Some(func) = self.program.method(name, call.at, of_self)
                        && self.returns_router(func)
                        && let Some(values) = self.results(func, &arguments(call.at), &here(call.at.node))
                        && let Some(found) = self.any_of(values, depth, Self::router)
                    {
                        routes = Some(found);
                    }
                }
                _ => {}
            }
        }
        routes
    }

    fn returns_router(&self, func: usize) -> bool {
        let At { file, node } = self.program.funcs[func].at;
        let returned = node.child_by_field_name("return_type").map(|node| self.program.text(At { file, node }));
        returned.is_some_and(|ty| ty.contains("Router") || ty.contains("Self"))
    }

    /// The methods and handlers of `get(list).post(add)`.
    fn methods(&self, value: &Value<'t>, depth: usize) -> Option<Vec<(String, Option<At<'t>>)>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let node = value.at.node;
        if node.kind() != "call_expression" {
            return self.values(value).iter().find_map(|value| self.methods(value, depth + 1));
        }
        let args = arguments(value.at);
        let given = |name: &str| -> Option<Vec<(String, Option<At<'t>>)>> {
            let verb = name.trim_end_matches("_with").trim_end_matches("_service");
            // Actix's `web::get()` takes nothing.
            let handler = *args.first()?;
            if VERBS.contains(&verb) {
                return Some(vec![(verb.to_uppercase(), Some(handler))]);
            }
            match verb {
                "any" => Some(vec![("ANY".to_owned(), Some(handler))]),
                "on" => {
                    let filter = self.program.text(handler);
                    let named = filter.split(['|', '(', ')', '.', ',']).filter_map(|f| f.trim().rsplit("::").next());
                    let methods = named.filter(|m| VERBS.contains(&m.to_lowercase().as_str()));
                    Some(methods.map(|m| (m.to_owned(), args.get(1).copied())).collect())
                }
                _ => None,
            }
        };
        match self.callee(value.at) {
            Callee::Path(path) => {
                let names = segments(path);
                if let Some(found) = given(names.last()?) {
                    return Some(found);
                }
                let func = self.program.function(path, value.at)?;
                self.results(func, &args, value)?.iter().find_map(|value| self.methods(value, depth + 1))
            }
            Callee::Method => {
                let callee = node.child_by_field_name("function")?;
                let here = |node| Value { at: At { file: value.at.file, node }, ..value.clone() };
                let mut found = self.methods(&here(callee.child_by_field_name("value")?), depth + 1)?;
                let name = self.program.text(here(callee.child_by_field_name("field")?).at);
                let more = match name {
                    "merge" => args.first().and_then(|at| self.methods(&here(at.node), depth + 1)),
                    _ => given(name),
                };
                found.extend(more.into_iter().flatten());
                Some(found)
            }
            Callee::Other => None,
        }
    }

    /// The handlers of utoipa's `routes!(list, add)`, whose attributes have their methods and path.
    fn described(&self, value: &Value<'t>) -> Option<Vec<Route<'t>>> {
        let node = value.at.node;
        let name = node.child_by_field_name("macro").filter(|_| node.kind() == "macro_invocation")?;
        let here = |node| At { file: value.at.file, node };
        if !matches!(self.program.text(here(name)).rsplit("::").next(), Some("routes")) {
            return None;
        }
        let mut cursor = node.walk();
        let tokens = node.named_children(&mut cursor).find(|n| n.kind() == "token_tree")?;
        let mut names: Vec<(Node, Range<usize>)> = Vec::new();
        let mut cursor = tokens.walk();
        for token in tokens.children(&mut cursor) {
            if !matches!(token.kind(), "identifier" | "crate" | "self" | "super") {
                continue;
            }
            let text = self.program.file(value.at.file).text;
            match names.last_mut() {
                // `users :: list`
                Some((_, range)) if text[range.end..token.start_byte()].trim() == "::" => {
                    range.end = token.end_byte();
                }
                _ => names.push((token, token.byte_range())),
            }
        }
        let mut out = Vec::new();
        for (node, range) in names {
            let path = &self.program.file(value.at.file).text[range];
            let Some(func) = self.program.function(path, value.at) else { continue };
            let handler = self.program.funcs[func].at;
            for attribute in self.program.attributes(handler) {
                let (Some((name, inside)), at) = (attribute.split_once('('), here(node)) else { continue };
                if !matches!(name.trim(), "utoipa::path" | "path") {
                    continue;
                }
                let Some(url) = attribute_value(inside, "path") else { continue };
                let words = inside.split(|c: char| !c.is_alphanumeric() && c != '_');
                let first: Vec<&str> = words.filter(|w| !w.is_empty()).take(1 + VERBS.len()).collect();
                let methods: Vec<&str> = match first.split_first() {
                    // `method(get, head)`
                    Some((&"method", rest)) => rest.iter().take_while(|m| VERBS.contains(m)).copied().collect(),
                    Some((verb, _)) if VERBS.contains(verb) => vec![verb],
                    _ => Vec::new(),
                };
                out.extend(methods.into_iter().map(|m| {
                    let (method, url) = (m.to_uppercase(), url.to_owned());
                    Route { method, url, handler: Some(handler), at, maybe: false }
                }));
            }
        }
        Some(out)
    }

    // Values

    fn callee(&self, call: At<'t>) -> Callee<'t> {
        let Some(function) = call.node.child_by_field_name("function") else { return Callee::Other };
        match function.kind() {
            "field_expression" => Callee::Method,
            "identifier" | "scoped_identifier" | "generic_function" => {
                let inner = function.child_by_field_name("function");
                if inner.is_some_and(|f| f.kind() == "field_expression") {
                    return Callee::Other;
                }
                Callee::Path(self.program.text(At { file: call.file, node: inner.unwrap_or(function) }))
            }
            _ => Callee::Other,
        }
    }

    /// The expressions an expression that is no call takes its value from.
    fn values(&self, value: &Value<'t>) -> Vec<Value<'t>> {
        let node = value.at.node;
        let here = |node, maybe| Value {
            at: At { file: value.at.file, node },
            look: value.look.clone(),
            maybe: value.maybe || maybe,
        };
        let field = |name| node.child_by_field_name(name).into_iter().map(|n| here(n, false)).collect::<Vec<_>>();
        match node.kind() {
            "parenthesized_expression" | "try_expression" | "await_expression" | "unary_expression" => {
                node.named_child(0).into_iter().map(|n| here(n, false)).collect()
            }
            "reference_expression" => field("value"),
            "return_expression" | "expression_statement" | "else_clause" | "unsafe_block" | "async_block" => {
                node.named_child(0).into_iter().map(|n| here(n, false)).collect()
            }
            "block" => tail(node, self.program.file(value.at.file).text).map(|n| here(n, false)).into_iter().collect(),
            "if_expression" => {
                let branches = ["consequence", "alternative"].into_iter().filter_map(|f| node.child_by_field_name(f));
                branches.map(|n| here(n, true)).collect()
            }
            "match_expression" => {
                let Some(body) = node.child_by_field_name("body") else { return Vec::new() };
                let mut cursor = body.walk();
                let arms = body.named_children(&mut cursor).filter_map(|arm| arm.child_by_field_name("value"));
                arms.map(|n| here(n, true)).collect()
            }
            "identifier" | "self" => self.variable(self.program.text(value.at), value),
            _ => Vec::new(),
        }
    }

    /// What a variable, a parameter or a constant was given before it is read.
    fn variable(&self, name: &str, value: &Value<'t>) -> Vec<Value<'t>> {
        let text = self.program.file(value.at.file).text;
        let here = |node, maybe| Value {
            at: At { file: value.at.file, node },
            look: value.look.clone(),
            maybe: value.maybe || maybe,
        };
        let mut found = Vec::new();
        let mut inside = value.at.node;
        while let Some(parent) = inside.parent() {
            match parent.kind() {
                "block" => {
                    let mut before = inside.prev_named_sibling();
                    while let Some(statement) = before {
                        if let Some(given) = declared(statement, name, text) {
                            found.extend(given.map(|n| here(n, false)));
                            return found;
                        }
                        let direct = assigned(statement, name, text);
                        if let Some(given) = direct {
                            found.push(here(given, false));
                            return found;
                        }
                        nested_assignments(statement, name, text, &mut |n| found.push(here(n, true)));
                        before = statement.prev_named_sibling();
                    }
                }
                "closure_expression" => {
                    let parameters = parent.child_by_field_name("parameters");
                    if parameters.is_some_and(|p| p.id() != inside.id() && mentions(p, name, text)) {
                        return found;
                    }
                }
                "function_item" => {
                    let func = value.look.as_ref().filter(|look| {
                        let at = self.program.funcs[look.func].at;
                        at == At { file: value.at.file, node: parent }
                    });
                    if let Some(given) = func.and_then(|look| look.given.get(name)) {
                        found.push(Value { maybe: value.maybe || given.maybe, ..given.clone() });
                    }
                    let parameters = parent.child_by_field_name("parameters");
                    if parameters.is_some_and(|p| mentions(p, name, text)) {
                        return found;
                    }
                    break;
                }
                _ => {}
            }
            inside = parent;
        }
        let constant = self.program.constant(name, value.at);
        found.extend(constant.map(|at| Value { at, look: None, maybe: value.maybe }));
        found
    }

    /// What a call of the function returns.
    fn results(&self, func: usize, args: &[At<'t>], call: &Value<'t>) -> Option<Vec<Value<'t>>> {
        let mut outer = call.look.as_ref();
        while let Some(look) = outer {
            if look.func == func {
                return None;
            }
            outer = look.outer.as_ref();
        }
        let depth = call.look.as_ref().map_or(0, |l| l.depth + 1);
        if depth > MAX_CALLS {
            return None;
        }
        let At { file, node } = self.program.funcs[func].at;
        let text = self.program.file(file).text;
        let body = node.child_by_field_name("body")?;
        let mut given = HashMap::new();
        let value = |at| Value { at, look: call.look.clone(), maybe: false };
        if let Some(parameters) = node.child_by_field_name("parameters") {
            let mut cursor = parameters.walk();
            let (mut args, receiver) = (args.iter(), receiver(call.at.node));
            for parameter in parameters.named_children(&mut cursor) {
                if parameter.kind() == "self_parameter" {
                    // `Type::method(value)` passes it as the first argument.
                    let own = receiver.map(|node| At { file: call.at.file, node });
                    given.extend(own.or_else(|| args.next().copied()).map(|at| ("self", value(at))));
                } else if parameter.kind() == "parameter"
                    && let (Some(pattern), Some(at)) = (parameter.child_by_field_name("pattern"), args.next())
                {
                    given.insert(text[pattern.byte_range()].trim_start_matches("mut ").trim(), value(*at));
                }
            }
        }
        let look = Some(Rc::new(Frame { func, given, outer: call.look.clone(), depth }));
        let mut out: Vec<Value> = Vec::new();
        returned(body, &mut |node| out.push(Value { at: At { file, node }, look: look.clone(), maybe: true }));
        out.extend(tail(body, text).map(|node| Value { at: At { file, node }, look, maybe: false }));
        Some(out)
    }

    /// The text of a string expression.
    fn string(&self, value: &Value<'t>, depth: usize) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        let node = value.at.node;
        let text = self.program.text(value.at);
        let here = |node| Value { at: At { file: value.at.file, node }, ..value.clone() };
        match node.kind() {
            "string_literal" | "raw_string_literal" => Some(literal(text)?.replace("\\\"", "\"")),
            "scoped_identifier" => {
                let at = self.program.constant(text, value.at)?;
                self.string(&Value { at, look: None, maybe: false }, depth + 1)
            }
            // `PREFIX.to_owned()`, `format!(…).as_str()`
            "call_expression" => match self.callee(value.at) {
                Callee::Method => {
                    let callee = node.child_by_field_name("function")?;
                    let name = self.program.text(here(callee.child_by_field_name("field")?).at);
                    let same = ["to_owned", "to_string", "into", "as_str", "as_ref", "clone"];
                    let of = same.contains(&name).then(|| callee.child_by_field_name("value")).flatten()?;
                    self.string(&here(of), depth + 1)
                }
                Callee::Path(path) => {
                    let args = arguments(value.at);
                    if path == "String::from" {
                        return self.string(&here(args.first()?.node), depth + 1);
                    }
                    let func = self.program.function(path, value.at)?;
                    self.only(self.results(func, &args, value)?, depth)
                }
                Callee::Other => None,
            },
            "macro_invocation" => self.formatted(value, depth),
            _ => self.only(self.values(value), depth),
        }
    }

    /// The string all the values agree on.
    fn only(&self, values: Vec<Value<'t>>, depth: usize) -> Option<String> {
        let mut found = values.iter().map(|value| self.string(value, depth + 1));
        let first = found.next()??;
        found.all(|other| other.as_ref() == Some(&first)).then_some(first)
    }

    /// `concat!("/a", "/b")` and `format!("{PREFIX}/users/{}", x)`.
    fn formatted(&self, value: &Value<'t>, depth: usize) -> Option<String> {
        let node = value.at.node;
        let name = node.child_by_field_name("macro")?;
        let here = |node| Value { at: At { file: value.at.file, node }, ..value.clone() };
        let mut cursor = node.walk();
        let tokens = node.named_children(&mut cursor).find(|n| n.kind() == "token_tree")?;
        let mut cursor = tokens.walk();
        let parts: Vec<Node> = tokens.named_children(&mut cursor).collect();
        match self.program.text(here(name).at) {
            "concat" => parts.into_iter().map(|part| self.string(&here(part), depth + 1)).collect(),
            "format" => {
                let (format, args) = parts.split_first()?;
                let format = self.string(&here(*format), depth + 1)?;
                let (mut out, mut rest, mut args) = (String::new(), format.as_str(), args.iter());
                while let Some(at) = rest.find(['{', '}']) {
                    out.push_str(&rest[..at]);
                    let brace = &rest[at..at + 1];
                    if rest[at + 1..].starts_with(brace) {
                        out.push_str(brace);
                        rest = &rest[at + 2..];
                        continue;
                    }
                    let end = at + rest[at..].find('}')?;
                    let inside = rest.get(at + 1..end)?;
                    let argument = if inside.is_empty() {
                        self.string(&here(*args.next()?), depth + 1)?
                    } else {
                        self.only(self.variable(inside, value), depth)?
                    };
                    out.push_str(&argument);
                    rest = &rest[end + 1..];
                }
                Some(out + rest)
            }
            _ => None,
        }
    }

    // Mistakes

    /// Reports a path that is written out and that Axum refuses.
    fn check_path(&self, path: &Value<'t>, nests: bool, old_captures: bool) {
        let At { file, node } = path.at;
        let Some(text) =
            Some(node).filter(|n| n.kind() == "string_literal").and_then(|_| literal(self.program.text(path.at)))
        else {
            return;
        };
        let new = self.program.axum(file).is_some_and(|minor| minor >= 8);
        let old = text.split('/').any(|s| s.len() > 1 && s.starts_with([':', '*']));
        let captures = |text: &str| {
            let braces = |s: &str| match s.strip_prefix(':') {
                Some(name) if !name.is_empty() => format!("{{{name}}}"),
                _ if s.len() > 1 && s.starts_with('*') => format!("{{{s}}}"),
                _ => s.to_owned(),
            };
            text.split('/').map(braces).collect::<Vec<_>>().join("/")
        };
        let (mistake, fix) = if nests && new && matches!(text, "" | "/") {
            (Mistake::NestAtRoot, None)
        } else if !text.starts_with('/') && !(nests && text.is_empty()) {
            (Mistake::NoSlash, Some(format!("/{text}")))
        } else if new && old && !old_captures {
            (Mistake::OldCapture, Some(captures(text)))
        } else {
            return;
        };
        let path = self.program.file(file).path.to_path_buf();
        self.problems.borrow_mut().push(Problem { path, range: node.byte_range(), mistake, fix });
    }

    /// Reports the routes of one router that cannot be there together.
    fn overlaps(&self, routes: &[Route<'t>]) {
        let mut known: HashMap<String, Vec<&Route>> = HashMap::new();
        for route in routes.iter().filter(|r| !r.maybe) {
            let others = known.entry(shape(&route.url)).or_default();
            // The same path has room for other methods; one with other parameter names has none at all.
            let clash = others.iter().find(|o| {
                if o.at == route.at {
                    return o.method == route.method && o.method != "ANY" && o.handler != route.handler;
                }
                o.url != route.url || (o.method == route.method && o.method != "ANY")
            });
            if let Some(other) = clash {
                self.problems.borrow_mut().push(Problem {
                    path: self.program.file(route.at.file).path.to_path_buf(),
                    range: route.at.node.byte_range(),
                    mistake: Mistake::Overlap {
                        route: format!("{} {}", other.method, other.url),
                        file: self.program.file(other.at.file).path.to_path_buf(),
                        line: other.at.node.start_position().row as u32,
                    },
                    fix: None,
                });
            }
            others.push(route);
        }
    }

    /// Reports a path with more parameters than the handler takes. Fewer are none of its business: the router may be
    /// nested where nobody sees, and the prefix have the others.
    fn check_captures(&self, route: &Route<'t>) {
        let path = route
            .url
            .split('/')
            .filter(|s| s.contains('{') && !s.contains("{{") || s.len() > 1 && s.starts_with([':', '*']));
        let (path, literal) = (path.count(), route.at.node.kind() == "string_literal");
        let Some(handler) = route.handler.filter(|_| literal && path > 1 && !route.maybe) else { return };
        let taken = self.extracted(handler).into_iter().find_map(|(at, _)| path_parameters(at, self.program.text(at)));
        if let Some(handler) = taken.filter(|n| *n < path) {
            self.problems.borrow_mut().push(Problem {
                path: self.program.file(route.at.file).path.to_path_buf(),
                range: route.at.node.byte_range(),
                mistake: Mistake::Captures { path, handler },
                fix: None,
            });
        }
    }

    // Endpoints

    /// The function a handler names.
    fn handler(&self, handler: At<'t>) -> Option<At<'t>> {
        match handler.node.kind() {
            "function_item" | "closure_expression" => Some(handler),
            "identifier" | "scoped_identifier" | "generic_function" => {
                let path = segments(self.program.text(handler)).join("::");
                self.program.function(&path, handler).map(|func| self.program.funcs[func].at)
            }
            _ => None,
        }
    }

    fn link(&self, route: &Route<'t>) -> Option<Link> {
        let at = self.handler(route.handler?).filter(|at| at.node.kind() == "function_item")?;
        let name = at.node.child_by_field_name("name")?;
        let end = at.node.child_by_field_name("body").map_or(at.node.end_byte(), |b| b.start_byte());
        let path = |at: At<'t>| self.program.file(at.file).path.to_path_buf();
        Some(Link {
            route: (path(route.at), route.at.node.byte_range()),
            handler: (path(at), name.byte_range()),
            header: at.node.start_byte()..end,
        })
    }

    fn endpoint(&self, route: &Route<'t>) -> Endpoint {
        let file = self.program.file(route.at.file);
        let start = route.at.node.start_byte();
        let line_start = file.text[..start].rfind('\n').map_or(0, |n| n + 1);
        let (controller, method_name) = route.handler.map(|at| self.name(at)).unwrap_or_default();
        let types = route.handler.map(|at| self.extracted(at)).unwrap_or_default();
        let is = |ty: &str, names: &[&str]| segments(ty).last().is_some_and(|n| names.contains(&n.as_str()));
        let bodies = ["Json", "Form", "Multipart", "Bytes", "String", "Body", "Protobuf"];
        Endpoint {
            method: route.method.clone(),
            framework: "Axum".to_owned(),
            url: parameters(&route.url),
            controller,
            method_name,
            path: file.path.to_path_buf().into(),
            line: route.at.node.start_position().row as u32,
            col: file.text[line_start..start].encode_utf16().count() as u32,
            query: types.iter().filter(|(_, t)| is(t, &["Query"])).flat_map(|(at, t)| self.fields(t, *at)).collect(),
            body: types.iter().any(|(_, t)| is(t, &bodies)),
        }
    }

    /// The module or type of a handler and its own name; nothing for a closure.
    fn name(&self, handler: At<'t>) -> (String, String) {
        let node = handler.node;
        if node.kind() == "function_item" {
            let func = self.program.funcs.iter().find(|f| f.at == handler);
            return func.map(|f| (f.owner.clone().unwrap_or_default(), f.name.clone())).unwrap_or_default();
        }
        if !matches!(node.kind(), "identifier" | "scoped_identifier" | "generic_function") {
            return Default::default();
        }
        let mut names = segments(self.program.text(handler));
        let own = names.pop().unwrap_or_default();
        (names.pop().filter(|n| !matches!(n.as_str(), "self" | "super" | "crate")).unwrap_or_default(), own)
    }

    /// The types of a handler's parameters, and where they are written.
    fn extracted(&self, handler: At<'t>) -> Vec<(At<'t>, &'t str)> {
        let Some(at) = self.handler(handler) else { return Vec::new() };
        let Some(parameters) = at.node.child_by_field_name("parameters") else { return Vec::new() };
        let mut cursor = parameters.walk();
        let types = parameters.named_children(&mut cursor).filter_map(|p| p.child_by_field_name("type"));
        types.map(|node| At { file: at.file, node }).map(|at| (at, self.program.text(at))).collect()
    }

    /// The fields of `T` in `Query<T>`, as the request names them.
    fn fields(&self, ty: &str, at: At<'t>) -> Vec<String> {
        let inside = ty.split_once('<').and_then(|(_, rest)| rest.rsplit_once('>')).map(|(inside, _)| inside);
        let Some(item) = inside.and_then(|name| self.program.structure(name, at)) else { return Vec::new() };
        let renamed = |at: At<'t>, key: &str| {
            let serde = self.program.attributes(at).filter(|a| a.starts_with("serde"));
            serde.filter_map(|a| attribute_value(a, key).map(str::to_owned)).next()
        };
        let case = renamed(item, "rename_all");
        let Some(body) = item.node.child_by_field_name("body") else { return Vec::new() };
        let mut cursor = body.walk();
        let fields = body.named_children(&mut cursor).filter(|f| f.kind() == "field_declaration");
        fields
            .filter_map(|node| {
                let field = At { file: item.file, node };
                let name = At { file: item.file, node: node.child_by_field_name("name")? };
                let name = self.program.text(name).trim_start_matches("r#");
                Some(renamed(field, "rename").unwrap_or_else(|| cased(name, case.as_deref())))
            })
            .collect()
    }
}

/// How many parameters of the path the extractor `Path<…>` takes, when its type says so: a tuple, or one value. A
/// struct, a map and a type of the program's own take what they like.
fn path_parameters(ty: At, text: &str) -> Option<usize> {
    let name = text.split('<').next()?.trim();
    if ty.node.kind() != "generic_type" || name.rsplit("::").next() != Some("Path") {
        return None;
    }
    let arguments = ty.node.child_by_field_name("type_arguments")?;
    let inner = arguments.named_child(0).filter(|_| arguments.named_child_count() == 1)?;
    let own = &text[inner.start_byte() - ty.node.start_byte()..inner.end_byte() - ty.node.start_byte()];
    match inner.kind() {
        "tuple_type" => Some(inner.named_child_count()),
        "primitive_type" => Some(1),
        "type_identifier" | "scoped_type_identifier" if matches!(own, "String" | "Uuid" | "uuid::Uuid") => Some(1),
        _ => None,
    }
}

enum Callee<'t> {
    Method,
    Path(&'t str),
    Other,
}

/// What a router has that returns a router with the same routes.
fn is_routers_own(name: &str) -> bool {
    let own = ["layer", "route_layer", "with_state", "fallback", "fallback_service", "method_not_allowed_fallback"];
    own.contains(&name) || name.starts_with("into_") || name.starts_with("split_") || name == "clone"
}

fn arguments(call: At) -> Vec<At> {
    let Some(list) = call.node.child_by_field_name("arguments") else { return Vec::new() };
    let mut cursor = list.walk();
    let args = list.named_children(&mut cursor).filter(|n| !n.is_extra() && n.kind() != "attribute_item");
    args.map(|node| At { file: call.file, node }).collect()
}

/// What a method is called on.
fn receiver(call: Node) -> Option<Node> {
    call.child_by_field_name("function").filter(|f| f.kind() == "field_expression")?.child_by_field_name("value")
}

/// The expression a block has the value of.
fn tail<'t>(block: Node<'t>, text: &str) -> Option<Node<'t>> {
    let mut last = block.named_child(block.named_child_count().checked_sub(1)? as u32)?;
    while last.is_extra() {
        last = last.prev_named_sibling()?;
    }
    if last.kind() == "expression_statement" {
        return if text[last.byte_range()].ends_with(';') { None } else { last.named_child(0) };
    }
    (!last.kind().ends_with("_declaration") && !last.kind().ends_with("_item")).then_some(last)
}

/// The expressions `return` is given in a function's own code.
fn returned<'t>(node: Node<'t>, found: &mut impl FnMut(Node<'t>)) {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "closure_expression" | "async_block" | "function_item" => continue,
            "return_expression" => node.named_child(0).into_iter().for_each(&mut *found),
            _ => {}
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
}

/// `let name = value`: the value, if it has one.
fn declared<'t>(statement: Node<'t>, name: &str, text: &str) -> Option<Option<Node<'t>>> {
    let pattern = statement.child_by_field_name("pattern").filter(|_| statement.kind() == "let_declaration")?;
    let value = statement.child_by_field_name("value");
    if pattern.kind() == "identifier" {
        return (&text[pattern.byte_range()] == name).then_some(value);
    }
    if !mentions(pattern, name, text) {
        return None;
    }
    // `let (router, api) = OpenApiRouter::new()….split_for_parts();`
    let first = pattern.named_child(0).filter(|_| pattern.kind() == "tuple_pattern");
    let first = first.is_some_and(|p| text[p.byte_range()].trim_start_matches("mut ") == name);
    Some(value.filter(|v| first && text[v.byte_range()].trim_end().ends_with("split_for_parts()")))
}

/// `name = value;`
fn assigned<'t>(statement: Node<'t>, name: &str, text: &str) -> Option<Node<'t>> {
    let assignment = if statement.kind() == "expression_statement" { statement.named_child(0)? } else { statement };
    let left = assignment.child_by_field_name("left").filter(|_| assignment.kind() == "assignment_expression")?;
    (&text[left.byte_range()] == name).then(|| assignment.child_by_field_name("right")).flatten()
}

/// The assignments inside an `if`, a `match` and the like, the last one first.
fn nested_assignments<'t>(statement: Node<'t>, name: &str, text: &str, found: &mut impl FnMut(Node<'t>)) {
    let mut stack = vec![statement];
    while let Some(node) = stack.pop() {
        if matches!(node.kind(), "closure_expression" | "function_item" | "async_block") {
            continue;
        }
        if let Some(value) = assigned(node, name, text).filter(|_| node.kind() == "assignment_expression") {
            found(value);
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
}

fn mentions(node: Node, name: &str, text: &str) -> bool {
    text[node.byte_range()].split(|c: char| !c.is_alphanumeric() && c != '_').any(|word| word == name)
}

/// What is between the quotes of `"…"` and `r#"…"#`.
fn literal(text: &str) -> Option<&str> {
    let inner = text.trim_start_matches('r').trim_matches('#');
    inner.strip_prefix('"')?.strip_suffix('"')
}

/// `value` of `key = "value"` in an attribute.
fn attribute_value<'a>(attribute: &'a str, key: &str) -> Option<&'a str> {
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    attribute.match_indices(key).find_map(|(i, _)| {
        let rest = attribute[i + key.len()..].trim_start().strip_prefix('=')?.trim_start().strip_prefix('"')?;
        (!word(attribute[..i].chars().next_back())).then(|| rest.split('"').next()).flatten()
    })
}

/// Axum's own way to put a prefix in front of a path.
fn nest(prefix: &str, path: &str) -> String {
    if prefix.ends_with('/') {
        format!("{prefix}{}", path.trim_start_matches('/'))
    } else if path == "/" {
        prefix.to_owned()
    } else {
        format!("{prefix}{path}")
    }
}

/// `/:id/*rest` and `/{id}/{*rest}` as `/{id}/{rest}`.
fn parameters(url: &str) -> String {
    let segment = |s: &str| match s.strip_prefix([':', '*']).filter(|name| !name.is_empty()) {
        Some(name) => format!("{{{name}}}"),
        None => s.replace("{*", "{"),
    };
    url.split('/').map(segment).collect::<Vec<_>>().join("/")
}

/// The URL without the names of its parameters: what tells two routes apart.
fn shape(url: &str) -> String {
    let segment = |s: &str| {
        let rest = s.starts_with('*') && s.len() > 1 || s.starts_with("{*");
        let parameter =
            s.starts_with(':') && s.len() > 1 || s.starts_with('{') && !s.starts_with("{{") && s.ends_with('}');
        if rest {
            "{*}".to_owned()
        } else if parameter {
            "{}".to_owned()
        } else {
            s.to_owned()
        }
    };
    url.split('/').map(segment).collect::<Vec<_>>().join("/")
}

/// A field's name under serde's `rename_all`.
fn cased(name: &str, case: Option<&str>) -> String {
    let mut words = name.split('_').filter(|w| !w.is_empty());
    let capital = |w: &str| {
        let mut letters = w.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default()
    };
    match case {
        Some("camelCase") => words.next().unwrap_or_default().to_owned() + &words.map(capital).collect::<String>(),
        Some("PascalCase") => words.map(capital).collect(),
        Some("kebab-case") => name.replace('_', "-"),
        Some("SCREAMING_SNAKE_CASE" | "UPPERCASE") => name.to_uppercase(),
        _ => name.to_owned(),
    }
}
