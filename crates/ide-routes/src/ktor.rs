//! Ktor routes (Kotlin): the calls inside `routing { … }`, followed through the project's own functions with the
//! path and the method of the `route`s around them. A function mounted twice gives its routes twice. A route whose
//! path is only known at run time, and one in a function nothing mounts, is left out.

use super::{Endpoint, RouteSource};
use source::{Arg, Call, Found, Function, Index, KotlinFile, Local, Part, Place, children};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use tree_sitter::Node;

mod client;
pub mod config;
pub mod plugins;
pub(super) mod server;
mod source;

pub(super) use client::{asked, asked_at, callers};
pub use source::module_of;
pub(super) use source::{resource_set, source_set};

/// The packages of the routing DSL, those of Ktor 1 last.
const ROUTING: &[&str] = &["io.ktor.server.routing", "io.ktor.routing"];
const CONTENT: &[&str] = &["io.ktor.server.http.content", "io.ktor.http.content"];
const SSE: &[&str] = &["io.ktor.server.sse"];
const SOCKETS: &[&str] = &["io.ktor.server.websocket", "io.ktor.websocket"];
const SWAGGER: &[&str] = &["io.ktor.server.plugins.swagger"];
const OPEN_API: &[&str] = &["io.ktor.server.plugins.openapi"];
const RESOURCES: &[&str] = &["io.ktor.server.resources", "io.ktor.server.locations"];

/// The receivers of functions that declare routes.
const ROUTES: &[&str] = &["Route", "Routing", "RoutingRoot", "RootRoute", "RoutingNode", "RoutingBuilder"];
/// Functions that only add a condition to the route around them; their arguments are no paths.
const CONDITIONS: &[&str] = &[
    "authenticate",
    "host",
    "port",
    "localPort",
    "header",
    "param",
    "optionalParam",
    "accept",
    "contentType",
    "rateLimit",
];
/// How deep functions are followed, and how much is read for one that nothing calls.
const MAX_CALLS: usize = 32;
const MAX_STEPS: usize = 200_000;
/// Expressions nest, and functions are followed by recursion.
const STACK: usize = 128 << 20;

/// What a function of Ktor's routing DSL adds.
#[derive(Clone, Copy, PartialEq)]
enum Builder {
    Routing,
    Route,
    Method,
    Verb(&'static str),
    /// `sse` and `webSocket`: a `GET` when they have a path.
    Stream,
    /// `staticResources("/assets", …)`: everything under a path.
    Files,
    Page,
}

fn builder(name: &str) -> Option<(Builder, &'static [&'static str])> {
    Some(match name {
        "routing" => (Builder::Routing, ROUTING),
        "route" => (Builder::Route, ROUTING),
        "method" => (Builder::Method, ROUTING),
        "get" => (Builder::Verb("GET"), ROUTING),
        "post" => (Builder::Verb("POST"), ROUTING),
        "put" => (Builder::Verb("PUT"), ROUTING),
        "patch" => (Builder::Verb("PATCH"), ROUTING),
        "delete" => (Builder::Verb("DELETE"), ROUTING),
        "head" => (Builder::Verb("HEAD"), ROUTING),
        "options" => (Builder::Verb("OPTIONS"), ROUTING),
        "query" => (Builder::Verb("QUERY"), ROUTING),
        "sse" => (Builder::Stream, SSE),
        "webSocket" | "webSocketRaw" => (Builder::Stream, SOCKETS),
        "staticResources" | "staticFiles" | "staticZip" | "staticPaths" | "staticFileSystem" => {
            (Builder::Files, CONTENT)
        }
        "swaggerUI" => (Builder::Page, SWAGGER),
        "openAPI" => (Builder::Files, OPEN_API),
        _ => return None,
    })
}

/// The path of a route the way Ktor joins it: empty segments don't count, a slash at the end does.
#[derive(Clone, Default, Debug, PartialEq)]
struct Url {
    path: String,
    slash: bool,
}

impl Url {
    fn join(&self, path: &str) -> Url {
        let mut out = self.clone();
        for segment in path.split('/').filter(|s| !s.is_empty()) {
            out.path += "/";
            out.path += segment;
        }
        if !path.is_empty() {
            out.slash = path.ends_with('/');
        }
        out
    }

    /// Ktor writes a regular expression this way too.
    fn matching(&self, pattern: &str) -> Url {
        Url { path: format!("{}/Regex({pattern})", self.path), slash: false }
    }

    fn whole(&self) -> String {
        format!("{}{}", self.path, if self.slash || self.path.is_empty() { "/" } else { "" })
    }
}

#[derive(Clone, PartialEq)]
enum Method {
    Any,
    Of(String),
    Unknown,
}

/// The route that calls add to; no URL when a part of it is only known at run time.
#[derive(Clone)]
struct Mount {
    url: Option<Url>,
    method: Method,
}

#[derive(Clone)]
enum Value<'a> {
    Unknown,
    Text(String),
    Regex(String),
    Method(String),
    Application,
    Route(Mount),
    /// An object, or an instance of a class of the project.
    Instance(&'a str),
    Lambda(Rc<Closure<'a>>),
}

struct Closure<'a> {
    node: Node<'a>,
    env: Rc<Env<'a>>,
    used: Cell<bool>,
}

/// The names of a function or a lambda.
struct Env<'a> {
    place: Rc<Place<'a>>,
    names: RefCell<HashMap<&'a str, Value<'a>>>,
    /// What `this` is; none where it is that of `outer`.
    receiver: Option<Value<'a>>,
    outer: Option<Rc<Env<'a>>>,
    /// The function whose names these are, and the call it is followed from.
    function: Option<(&'a Function<'a>, Site<'a>)>,
}

/// Where a route is declared.
#[derive(Clone)]
struct Site<'a> {
    file: usize,
    node: Node<'a>,
}

impl<'a> Env<'a> {
    fn get(&self, name: &str) -> Option<Value<'a>> {
        self.names.borrow().get(name).cloned().or_else(|| self.outer.as_ref()?.get(name))
    }

    fn this(&self) -> Option<Value<'a>> {
        self.receiver.clone().or_else(|| self.outer.as_ref()?.this())
    }

    /// The route that a call without a receiver adds to, and whether something else is closer: `with(cache) { … }`.
    fn mount(&self) -> Option<(Mount, bool)> {
        match &self.receiver {
            Some(Value::Route(mount)) => return Some((mount.clone(), false)),
            Some(Value::Application) => return None,
            _ => {}
        }
        let (mount, hidden) = self.outer.as_ref()?.mount()?;
        Some((mount, hidden || self.receiver.is_some()))
    }

    /// The type of the project a member may be called on without naming it.
    fn holder(&self) -> Option<&'a str> {
        match &self.receiver {
            Some(Value::Instance(name)) => Some(name),
            _ => self.outer.as_ref()?.holder(),
        }
    }

    /// The parameter of a function that `name` is, by the call it was given in.
    fn given(&self, name: &str) -> Option<Site<'a>> {
        match (&self.function, &self.outer) {
            (Some((function, from)), _) if function.params.iter().any(|p| p.name == name) => Some(from.clone()),
            (_, Some(outer)) => outer.given(name),
            _ => None,
        }
    }
}

/// An argument with its value.
struct Passed<'a> {
    name: Option<&'a str>,
    node: Node<'a>,
    value: Value<'a>,
}

pub(super) fn endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    if !sources.iter().any(|s| s.text.contains("io.ktor")) {
        return Vec::new();
    }
    on_deep_stack(|| Some(read_routes(sources))).unwrap_or_default()
}

fn on_deep_stack<T: Send>(read: impl FnOnce() -> Option<T> + Send) -> Option<T> {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK).spawn_scoped(scope, read);
        thread.ok().and_then(|thread| thread.join().ok()).flatten()
    })
}

fn is_kotlin(source: &&RouteSource) -> bool {
    source.path.0.extension().is_some_and(|e| e == "kt")
}

fn read_routes(sources: &[RouteSource]) -> Vec<Endpoint> {
    let mut files = source::read(sources.iter().filter(is_kotlin));
    files.retain(|f| !f.tests);
    let index = Index::new(&files);
    let mut walker = Walker { index: &index, found: Vec::new(), seen: HashSet::new(), inside: Vec::new(), steps: 0 };
    walker.walk();
    walker.found
}

struct Walker<'a> {
    index: &'a Index<'a>,
    found: Vec<Endpoint>,
    seen: HashSet<(usize, usize, String, String)>,
    /// The functions being followed.
    inside: Vec<usize>,
    steps: usize,
}

impl<'a> Walker<'a> {
    fn walk(&mut self) {
        let index = self.index;
        let ktor = |place: &Place| index.files[place.file].text.contains("io.ktor");
        // A default counts only where no call may give another value.
        let mut given: HashSet<&str> = HashSet::new();
        for file in index.files {
            let mut nodes = vec![file.root()];
            while let Some(node) = nodes.pop() {
                if let Some(call) = file.call(node).filter(|c| !c.args.is_empty()) {
                    given.extend(call.name.map(|n| file.text(n)));
                }
                nodes.extend(children(node));
            }
        }
        for (i, function) in index.functions.iter().enumerate() {
            if !ktor(&function.place) || function.receiver.is_some_and(|r| ROUTES.contains(&r)) {
                continue;
            }
            let receiver = (function.receiver == Some("Application")).then_some(Value::Application);
            let env = self.env(&function.place, receiver, None);
            self.steps = 0;
            for param in &function.params {
                let value = match (param.ty, param.default) {
                    (Some("Application"), _) => Value::Application,
                    (_, Some(default)) if !given.contains(function.name) => self.eval(default, &env),
                    (Some(ty), _) => Value::Instance(ty),
                    _ => Value::Unknown,
                };
                env.names.borrow_mut().insert(param.name, value);
            }
            self.inside.push(i);
            self.run(function, env.clone());
            self.inside.pop();
            // A lambda kept in a variable holds on to its names.
            env.names.borrow_mut().clear();
        }
        for (place, node) in &index.initializers {
            if ktor(place) {
                self.steps = 0;
                let env = self.env(place, None, None);
                self.eval(*node, &env);
            }
        }
    }

    fn file(&self, env: &Env<'a>) -> &'a KotlinFile<'a> {
        &self.index.files[env.place.file]
    }

    fn env(
        &self,
        place: &Place<'a>,
        receiver: Option<Value<'a>>,
        function: Option<(&'a Function<'a>, Site<'a>)>,
    ) -> Rc<Env<'a>> {
        Rc::new(Env { place: Rc::new(place.clone()), names: RefCell::default(), receiver, outer: None, function })
    }

    fn run(&mut self, function: &'a Function<'a>, env: Rc<Env<'a>>) -> Value<'a> {
        function.body.map_or(Value::Unknown, |body| self.eval(body, &env))
    }

    /// What the last of the statements in `node` gives.
    fn statements(&mut self, node: Node<'a>, env: &Rc<Env<'a>>) -> Value<'a> {
        children(node).into_iter().fold(Value::Unknown, |_, statement| self.eval(statement, env))
    }

    /// Reads an expression or a statement, with the routes it declares.
    fn eval(&mut self, node: Node<'a>, env: &Rc<Env<'a>>) -> Value<'a> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Value::Unknown;
        }
        let file = self.file(env);
        match node.kind() {
            "call_expression" => match file.call(node) {
                Some(call) => self.call(call, env),
                None => Value::Unknown,
            },
            "string_literal" | "multiline_string_literal" | "binary_expression" => {
                let text = self.text(node, env);
                if text.is_none() && node.kind() == "binary_expression" {
                    self.statements(node, env);
                }
                text.map_or(Value::Unknown, Value::Text)
            }
            "identifier" => self.name(file.text(node), env),
            "navigation_expression" => {
                let name = file.text(node);
                if let Some(method) = name.rsplit_once("HttpMethod.").map(|(_, m)| m) {
                    return Value::Method(method.to_ascii_uppercase());
                }
                if let Some(own) = name.strip_prefix("this.") {
                    return self.name(own, env);
                }
                match self.text(node, env) {
                    Some(text) => Value::Text(text),
                    None => {
                        self.statements(node, env);
                        if name.ends_with(".application") || name == "application" {
                            return Value::Application;
                        }
                        Value::Unknown
                    }
                }
            }
            "this_expression" => match env.mount() {
                Some((mount, _)) if file.text(node) != "this" => Value::Route(mount),
                _ => env.this().unwrap_or(Value::Unknown),
            },
            "lambda_literal" => Value::Lambda(Rc::new(Closure { node, env: env.clone(), used: Cell::new(false) })),
            "annotated_lambda" | "parenthesized_expression" | "block" | "return_expression" => {
                self.statements(node, env)
            }
            "property_declaration" => {
                let value = children(node).last().map_or(Value::Unknown, |value| match value.kind() {
                    "variable_declaration" | "property_delegate" | "getter" | "setter" => Value::Unknown,
                    _ => self.eval(*value, env),
                });
                // A `var` may hold something else later.
                let fixed = matches!(file.property(node), Some((_, _, Some(_))));
                self.declare(node, if fixed { value } else { Value::Unknown }, env);
                Value::Unknown
            }
            "for_statement" => {
                self.declare(node, Value::Unknown, env);
                self.statements(node, env);
                Value::Unknown
            }
            "function_declaration"
            | "class_declaration"
            | "object_declaration"
            | "object_literal"
            | "callable_reference"
            | "type_arguments" => Value::Unknown,
            _ => {
                self.statements(node, env);
                Value::Unknown
            }
        }
    }

    /// Gives the variables that `node` declares a value.
    fn declare(&mut self, node: Node<'a>, value: Value<'a>, env: &Rc<Env<'a>>) {
        let file = self.file(env);
        for part in children(node) {
            match part.kind() {
                "multi_variable_declaration" | "lambda_parameters" => self.declare(part, Value::Unknown, env),
                "variable_declaration" => {
                    if let Some(name) = children(part).into_iter().find(|n| n.kind() == "identifier") {
                        env.names.borrow_mut().insert(file.text(name), value.clone());
                    }
                }
                _ => {}
            }
        }
    }

    fn name(&mut self, name: &'a str, env: &Rc<Env<'a>>) -> Value<'a> {
        if let Some(value) = env.get(name) {
            return value;
        }
        let index = self.index;
        if let Some(property) = index.property(&env.place, name) {
            let place = self.env(&property.place, None, None);
            return match property.value {
                Some(value) if value.kind() == "lambda_literal" => self.eval(value, &place),
                Some(value) => match index.text(&property.place, value, false, &mut |_| Local::Absent) {
                    Some(text) => Value::Text(text),
                    None => {
                        let file = &index.files[property.place.file];
                        let made = file.call(value).filter(|c| c.receiver.is_none()).and_then(|c| c.name);
                        let made = made.map(|n| file.text(n)).filter(|n| n.starts_with(char::is_uppercase));
                        property.ty.or(made).map_or(Value::Unknown, Value::Instance)
                    }
                },
                None => property.ty.map_or(Value::Unknown, Value::Instance),
            };
        }
        match name {
            "application" => Value::Application,
            _ => index.objects.get_key_value(name).map_or(Value::Unknown, |(name, _)| Value::Instance(name)),
        }
    }

    fn text(&mut self, node: Node<'a>, env: &Rc<Env<'a>>) -> Option<String> {
        let index = self.index;
        index.text(&env.place, node, false, &mut |part| {
            let value = match part {
                Part::Name(name, _) => match name.split_once('.') {
                    Some(("this", name)) => env.get(name),
                    Some((first, _)) => env.get(first).map(|_| Value::Unknown),
                    None => env.get(name),
                },
                Part::Call(node) => Some(self.eval(node, env)),
            };
            match value {
                Some(Value::Text(text)) => Local::Text(text),
                Some(_) => Local::Unknown,
                None => Local::Absent,
            }
        })
    }

    /// Runs a lambda; `args` are for its parameters.
    fn invoke(&mut self, lambda: &Closure<'a>, receiver: Option<Value<'a>>, args: &[Value<'a>]) -> Value<'a> {
        lambda.used.set(true);
        let outer = lambda.env.clone();
        let env = Rc::new(Env {
            place: outer.place.clone(),
            names: RefCell::default(),
            receiver,
            outer: Some(outer),
            function: None,
        });
        let file = self.file(&env);
        let mut body = children(lambda.node);
        if let Some(params) = body.first().copied().filter(|n| n.kind() == "lambda_parameters") {
            body.remove(0);
            for (i, param) in children(params).into_iter().enumerate() {
                let value = args.get(i).cloned().unwrap_or(Value::Unknown);
                match children(param).into_iter().find(|n| n.kind() == "identifier") {
                    Some(name) => drop(env.names.borrow_mut().insert(file.text(name), value)),
                    None => self.declare(param, Value::Unknown, &env),
                }
            }
        } else if let Some(value) = args.first() {
            env.names.borrow_mut().insert("it", value.clone());
        }
        body.into_iter().fold(Value::Unknown, |_, statement| self.eval(statement, &env))
    }

    fn call(&mut self, call: Call<'a>, env: &Rc<Env<'a>>) -> Value<'a> {
        let file = self.file(env);
        let holder = call.receiver.map(|receiver| self.eval(receiver, env));
        let Some(at) = call.name else {
            // `(routes)(this)` and the like.
            return Value::Unknown;
        };
        let name = file.text(at);
        // Their routes are not the project's.
        if matches!(name, "testApplication" | "runTestApplication" | "withTestApplication") {
            return Value::Unknown;
        }
        let mut args: Vec<Passed<'a>> = Vec::new();
        for Arg { name, value: node } in &call.args {
            args.push(Passed { name: *name, node: *node, value: self.eval(*node, env) });
        }
        if let Some(lambda) = call.lambda {
            args.push(Passed { name: None, node: lambda, value: self.eval(lambda, env) });
        }
        let text = |i: usize| match args.get(i).map(|a| &a.value) {
            Some(Value::Text(text)) => Some(text.clone()),
            _ => None,
        };
        match (name, &holder) {
            ("Regex", None) => return text(0).map_or(Value::Unknown, Value::Regex),
            ("toRegex", Some(Value::Text(text))) => return Value::Regex(text.clone()),
            ("HttpMethod", None) => return text(0).map_or(Value::Unknown, Value::Method),
            ("parse", _) if call.receiver.is_some_and(|r| file.text(r).ends_with("HttpMethod")) => {
                return text(0).map_or(Value::Unknown, Value::Method);
            }
            _ => {}
        }

        let around = env.mount();
        // The route the call adds to.
        let mount = match &holder {
            Some(Value::Route(mount)) => Some((mount.clone(), false)),
            Some(_) => None,
            None => around.clone(),
        };

        // `build()` and `route.build()`, where `build` is a `Route.() -> Unit`.
        let called = match &holder {
            Some(Value::Lambda(lambda)) if name == "invoke" => Some(lambda.clone()),
            Some(Value::Route(_)) | None => match self.name(name, env) {
                Value::Lambda(lambda) => Some(lambda),
                _ => None,
            },
            _ => None,
        };
        if let Some(lambda) = called {
            let given: Vec<Value> = args.iter().map(|a| a.value.clone()).collect();
            let receiver = match given.first() {
                Some(Value::Route(mount)) => Some(mount.clone()),
                _ => mount.map(|(mount, _)| mount),
            };
            return self.invoke(&lambda, receiver.map(Value::Route), &given);
        }

        if let Some(done) = self.scope_function(name, &holder, &args, env) {
            return done;
        }
        let explicit = file.imported_by_name(name).find_map(|path| path.rsplit_once('.'));
        let meant = explicit.map_or(name, |(_, own)| own);
        let own = builder(meant).filter(|(_, packages)| file.imported(name, packages).is_some());
        let ktor = explicit.is_some_and(|(package, _)| package.starts_with("io.ktor."));
        // An import of its own name beats the functions of the package, and these an `import io.ktor…*`.
        if !ktor || own.is_none() {
            match self.project_function(at, name, &holder, &mount, &args, env) {
                Found::One(value) => return value,
                Found::Unclear => return Value::Unknown,
                Found::None => {}
            }
        }
        if name == "install" {
            let plugin = args.first().map(|a| file.text(a.node));
            return match plugin {
                Some(plugin @ ("Routing" | "RoutingRoot")) if file.imported(plugin, ROUTING).is_some() => {
                    self.routing(&args)
                }
                _ => Value::Unknown,
            };
        }
        if let Some((builder, _)) = own {
            if builder == Builder::Routing {
                return self.routing(&args);
            }
            let Some((mount, hidden)) = mount else { return Value::Unknown };
            let resource = call.typed && file.imported(name, RESOURCES).is_some();
            return self.build(builder, mount, hidden, resource, &args, Site { file: env.place.file, node: at }, env);
        }
        // Another `get`: its lambda is a handler, as that of a typed route.
        if builder(meant).is_some() {
            return Value::Unknown;
        }
        if let Some((mount, _)) = &mount {
            match name {
                "handle" => {
                    let site = Site { file: env.place.file, node: at };
                    self.found(mount, site, args.last().map(|a| (a.node, env.place.file)));
                    return Value::Unknown;
                }
                "createChild" => return Value::Route(mount.clone()),
                "createRouteFromPath" => {
                    let url = self.extended(mount, args.first().map(|a| &a.value));
                    return Value::Route(Mount { url, ..mount.clone() });
                }
                _ => {}
            }
        }
        // `(0..2).forEach { … }`, `launch { … }`, a plugin's `cached(5.minutes) { … }`. One that takes a path may well
        // add it.
        let condition = CONDITIONS.contains(&name);
        let on_route = matches!(holder, None | Some(Value::Route(_)));
        let target = if on_route { mount.clone() } else { around };
        let path = !condition && args.iter().any(|a| matches!(&a.value, Value::Text(t) if t.starts_with('/')));
        for arg in &args {
            let Value::Lambda(lambda) = &arg.value else { continue };
            let receiver = target
                .clone()
                .filter(|_| on_route || path)
                .map(|(mount, _)| Value::Route(if path { Mount { url: None, ..mount } } else { mount }));
            self.invoke(lambda, receiver, &[Value::Unknown]);
        }
        match mount {
            Some((mount, _)) if condition => Value::Route(mount),
            _ if name.starts_with(char::is_uppercase) && holder.is_none() => Value::Instance(name),
            _ => Value::Unknown,
        }
    }

    /// `apply`, `with` and the others of the standard library.
    fn scope_function(
        &mut self,
        name: &str,
        holder: &Option<Value<'a>>,
        args: &[Passed<'a>],
        env: &Rc<Env<'a>>,
    ) -> Option<Value<'a>> {
        if !matches!(name, "apply" | "also" | "let" | "run" | "with") || self.index.knows_function(name) {
            return None;
        }
        let Some(Value::Lambda(lambda)) = args.last().map(|a| &a.value) else { return Some(Value::Unknown) };
        let subject = match (name, holder) {
            ("with", _) if args.len() > 1 => args[0].value.clone(),
            (_, Some(holder)) => holder.clone(),
            _ => env.this().unwrap_or(Value::Unknown),
        };
        let result = if matches!(name, "also" | "let") {
            self.invoke(lambda, None, std::slice::from_ref(&subject))
        } else {
            self.invoke(lambda, Some(subject.clone()), &[])
        };
        Some(if matches!(name, "also" | "apply") { subject } else { result })
    }

    fn routing(&mut self, args: &[Passed<'a>]) -> Value<'a> {
        let root = Value::Route(Mount { url: Some(Url::default()), method: Method::Any });
        if let Some(Value::Lambda(lambda)) = args.last().map(|a| &a.value) {
            self.invoke(lambda, Some(root.clone()), std::slice::from_ref(&root));
        }
        root
    }

    fn extended(&self, mount: &Mount, path: Option<&Value<'a>>) -> Option<Url> {
        let url = mount.url.as_ref()?;
        match path {
            None => Some(url.clone()),
            Some(Value::Text(path)) => Some(url.join(path)),
            Some(Value::Regex(pattern)) => Some(url.matching(pattern)),
            Some(_) => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        &mut self,
        builder: Builder,
        mount: Mount,
        hidden: bool,
        resource: bool,
        args: &[Passed<'a>],
        at: Site<'a>,
        env: &Rc<Env<'a>>,
    ) -> Value<'a> {
        let callback = |a: &&Passed| matches!(a.value, Value::Lambda(_)) || a.node.kind() == "callable_reference";
        let handler = args.iter().rfind(callback);
        let named = args.iter().find(|a| matches!(a.name, Some("path" | "remotePath")));
        let path = named.or_else(|| args.first().filter(|a| a.name.is_none() && !callback(a)));
        let site = path.and_then(|p| self.given(p.node, env)).unwrap_or(at);
        let handled = handler.map(|h| match &h.value {
            Value::Lambda(lambda) => (lambda.node, lambda.env.place.file),
            _ => (h.node, env.place.file),
        });
        let extended = |this: &Self| Mount { url: this.extended(&mount, path.map(|p| &p.value)), ..mount.clone() };
        let method = |value: Option<&Value<'a>>| match value {
            Some(Value::Method(name)) => Method::Of(name.clone()),
            _ => Method::Unknown,
        };
        let child = match builder {
            Builder::Routing => return Value::Unknown,
            Builder::Route => {
                let mut child = extended(self);
                if path.is_none() {
                    child.url = None;
                }
                let by = args.iter().find(|a| a.name == Some("method")).or_else(|| {
                    args.iter().filter(|a| a.name.is_none() && !callback(a)).nth(usize::from(named.is_none()))
                });
                if let Some(by) = by {
                    child.method = method(Some(&by.value));
                }
                child
            }
            Builder::Method => Mount { method: method(args.first().map(|a| &a.value)), ..mount.clone() },
            Builder::Verb(verb) => {
                // `get("name")` of a map has no handler, and one of `with(map) { … }` may have two arguments.
                if resource || (handler.is_none() && (hidden || args.len() < 2)) {
                    return Value::Unknown;
                }
                let child = Mount { method: Method::Of(verb.to_owned()), ..extended(self) };
                self.found(&child, site, handled);
                return Value::Route(child);
            }
            Builder::Stream => {
                if handler.is_none() {
                    return Value::Unknown;
                }
                let mut child = extended(self);
                if path.is_some() {
                    child.method = Method::Of("GET".to_owned());
                }
                self.found(&child, site, None);
                return Value::Route(child);
            }
            Builder::Files | Builder::Page => {
                let mut child = Mount { method: Method::Of("GET".to_owned()), ..extended(self) };
                if path.is_none() {
                    child.url = None;
                }
                if builder == Builder::Files {
                    child.url = child.url.map(|url| url.join("{...}"));
                }
                self.found(&child, site, None);
                return Value::Route(child);
            }
        };
        if let Some(Value::Lambda(lambda)) = handler.map(|h| &h.value) {
            let route = Value::Route(child.clone());
            self.invoke(lambda, Some(route.clone()), &[route]);
        }
        Value::Route(child)
    }

    /// Where the path of a route comes from, when that is a call of the function it is in.
    fn given(&self, node: Node<'a>, env: &Env<'a>) -> Option<Site<'a>> {
        (node.kind() == "identifier").then(|| env.given(self.file(env).text(node)))?
    }

    /// Follows a call into a function of the project that takes a route or gives a value.
    fn project_function(
        &mut self,
        at: Node<'a>,
        name: &str,
        holder: &Option<Value<'a>>,
        mount: &Option<(Mount, bool)>,
        args: &[Passed<'a>],
        env: &Rc<Env<'a>>,
    ) -> Found<Value<'a>> {
        let index = self.index;
        if !index.knows_function(name) && self.file(env).imported_by_name(name).next().is_none() {
            return Found::None;
        }
        let routed = args.iter().any(|a| matches!(a.value, Value::Route(_) | Value::Application));
        let fits = |f: &Function| {
            let required = f.params.iter().filter(|p| p.default.is_none() && !p.many).count();
            let many = f.params.iter().any(|p| p.many);
            let known = args.iter().filter_map(|a| a.name).all(|n| f.params.iter().any(|p| p.name == n));
            let receiver = match f.receiver {
                Some(r) if ROUTES.contains(&r) => mount.is_some(),
                Some("Application") => !matches!(holder, Some(Value::Route(_) | Value::Text(_))),
                Some(_) => false,
                None => !matches!(holder, Some(Value::Route(_) | Value::Text(_) | Value::Lambda(_))),
            };
            receiver && known && required <= args.len() && (many || args.len() <= f.params.len())
        };
        let (ty, members) = match holder {
            Some(Value::Instance(ty)) => (Some(*ty), false),
            Some(Value::Unknown) if routed => (None, true),
            Some(Value::Unknown) => return Found::None,
            _ => (None, true),
        };
        let found = match (ty, env.holder()) {
            (None, Some(around)) if holder.is_none() => {
                match index.function(&env.place, name, Some(around), false, &fits) {
                    Found::None => index.function(&env.place, name, None, members, &fits),
                    found => found,
                }
            }
            _ => index.function(&env.place, name, ty, members, &fits),
        };
        let id = match found {
            Found::One(id) => id,
            Found::Unclear => return Found::Unclear,
            Found::None => return Found::None,
        };
        let function = &index.functions[id];
        let on_route = function.receiver.is_some_and(|r| ROUTES.contains(&r));
        let expression = function.body.is_some_and(|b| b.kind() != "block");
        let given = args.iter().any(|a| !matches!(a.value, Value::Unknown | Value::Instance(_)));
        if !(on_route || given || (expression && function.receiver.is_none())) {
            return Found::One(Value::Unknown);
        }
        if self.inside.contains(&id) || self.inside.len() >= MAX_CALLS {
            return Found::One(Value::Unknown);
        }
        let receiver = match (function.receiver, mount) {
            (Some(_), Some((mount, _))) if on_route => Some(Value::Route(mount.clone())),
            (Some("Application"), _) => Some(Value::Application),
            _ => None,
        };
        let from = args.iter().find_map(|a| self.given(a.node, env));
        let from = from.unwrap_or(Site { file: env.place.file, node: at });
        let inner = self.env(&function.place, receiver, Some((function, from)));
        let trailing = args.last().filter(|a| a.name.is_none() && a.node.kind() == "lambda_literal");
        let mut bound: Vec<Option<Value<'a>>> = vec![None; function.params.len()];
        for (i, arg) in args.iter().enumerate() {
            let last = trailing.is_some_and(|t| std::ptr::eq(t, arg)) && !function.params.is_empty();
            let place = match arg.name {
                Some(name) => function.params.iter().position(|p| p.name == name),
                None if last => Some(function.params.len() - 1),
                None => Some(i),
            };
            if let Some(slot) = place.and_then(|i| bound.get_mut(i)) {
                *slot = Some(arg.value.clone());
            }
        }
        for (param, value) in function.params.iter().zip(bound) {
            let value = match (value, param.default) {
                _ if param.many => Value::Unknown,
                (Some(Value::Unknown), _) => param.ty.map_or(Value::Unknown, Value::Instance),
                (Some(value), _) => value,
                (None, Some(default)) => self.eval(default, &inner),
                (None, None) => Value::Unknown,
            };
            inner.names.borrow_mut().insert(param.name, value);
        }
        self.inside.push(id);
        let result = self.run(function, inner);
        self.inside.pop();
        // `fun Route.audited(build: Route.() -> Unit)` may hand it to something that isn't followed.
        if let Some((mount, _)) = mount {
            for arg in args {
                let Value::Lambda(lambda) = &arg.value else { continue };
                let takes_route = function.params.iter().any(|p| p.lambda_of.is_some_and(|t| ROUTES.contains(&t)));
                if !lambda.used.get() && takes_route {
                    let route = Value::Route(Mount { url: None, ..mount.clone() });
                    let route = if on_route && !self.adds_path(function) { Value::Route(mount.clone()) } else { route };
                    self.invoke(lambda, Some(route.clone()), &[route]);
                }
            }
        }
        Found::One(result)
    }

    /// Whether a function that takes a block of routes may put a path before them.
    fn adds_path(&self, function: &Function<'a>) -> bool {
        let file = &self.index.files[function.place.file];
        let mut nodes: Vec<Node> = function.body.into_iter().collect();
        while let Some(node) = nodes.pop() {
            let name = file.call(node).and_then(|c| c.name).map(|n| file.text(n));
            if matches!(name, Some("route" | "createRouteFromPath")) {
                return true;
            }
            nodes.extend(children(node));
        }
        false
    }

    /// Lists a route, unless a part of it isn't known. `handler` is what answers and its file.
    fn found(&mut self, mount: &Mount, at: Site<'a>, handler: Option<(Node<'a>, usize)>) {
        let Some(url) = mount.url.as_ref().map(Url::whole) else { return };
        let method = match &mount.method {
            Method::Any => "ANY".to_owned(),
            Method::Of(method) => method.clone(),
            Method::Unknown => return,
        };
        if !self.seen.insert((at.file, at.node.start_byte(), method.clone(), url.clone())) {
            return;
        }
        let file = &self.index.files[at.file];
        let (line, col) = file.position(at.node.start_byte());
        let (controller, method_name) = file.holder(at.node);
        let (mut query, mut body) = (Vec::new(), false);
        if let Some((handler, file)) = handler {
            self.asked(handler, file, &mut query, &mut body);
        }
        let framework = "Ktor".to_owned();
        let path = file.path.to_path_buf().into();
        self.found.push(Endpoint { method, framework, url, controller, method_name, path, line, col, query, body });
    }

    /// The query parameters a handler reads by name, and whether it reads the body.
    fn asked(&self, handler: Node<'a>, file: usize, query: &mut Vec<String>, body: &mut bool) {
        let source = &self.index.files[file];
        let mut nodes = vec![handler];
        while let Some(node) = nodes.pop() {
            let name = match source.call(node) {
                Some(call) => {
                    let name = call.name.map(|n| source.text(n)).unwrap_or_default();
                    *body |= call.receiver.is_some_and(|r| source.text(r) == "call") && name.starts_with("receive");
                    let asks = matches!(name, "get" | "getOrFail" | "getAll");
                    call.receiver.zip(call.args.first().map(|a| a.value)).filter(|_| asks)
                }
                None if node.kind() == "index_expression" => match children(node)[..] {
                    [of, key] => Some((of, key)),
                    _ => None,
                },
                None => None,
            };
            if let Some((of, key)) = name
                && source.text(of).ends_with("queryParameters")
            {
                let place = Place { file, owner: source.owner(node) };
                let key = self.index.text(&place, key, false, &mut |_| Local::Absent);
                query.extend(key.filter(|key| !query.contains(key)));
            }
            nodes.extend(children(node).into_iter().rev());
        }
    }
}

#[cfg(test)]
mod tests;
