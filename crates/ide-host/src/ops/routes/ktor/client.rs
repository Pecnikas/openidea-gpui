//! The calls of Ktor's HTTP client that reach a route. A caller is certain only when nothing is left to a guess: the
//! method and the whole path are written out, one route takes them and `testApplication` runs this service.

use super::super::matching::{Called, Fit, fit, has_hole, hole, shown};
use super::super::reach::Asked;
use super::super::{Endpoint, EndpointClient, RouteSource};
use super::config::{literal_at, range};
use super::source::{Arg, Call, Found, Index, KotlinFile, Local, Part, Place, children, read};
use super::{Method, is_kotlin, on_deep_stack};
use std::collections::HashSet;
use std::path::Path;
use tree_sitter::Node;

const REQUEST: &[&str] = &["io.ktor.client.request"];
const CLIENT: &[&str] = &["io.ktor.client"];
const TESTING: &str = "io.ktor.server.testing";
const TEST_BUILDERS: &[&str] = &["ApplicationTestBuilder", "TestApplicationBuilder"];
/// How far a client is followed through properties and functions.
const MAX_DEPTH: usize = 8;

#[derive(Clone, Debug, PartialEq)]
enum HostName {
    /// That of the base.
    Unset,
    Known(String),
    Unknown,
}

/// A URL as Ktor's `URLBuilder` holds it: the segments of an absolute path start with an empty one.
#[derive(Clone, Debug)]
struct Address {
    host: HostName,
    segments: Vec<String>,
    /// Something unknown comes before the segments.
    open: bool,
    /// No statement that sets it depends on a condition.
    certain: bool,
    set: bool,
}

impl Address {
    fn new() -> Self {
        Address { host: HostName::Unset, segments: Vec::new(), open: false, certain: true, set: false }
    }

    fn unknown() -> Self {
        Address { host: HostName::Unknown, open: true, ..Address::new() }
    }

    /// Ktor's `takeFrom(url)`.
    fn take(&mut self, url: &str) {
        let url = url.trim();
        let url = url.split(['?', '#']).next().unwrap_or_default();
        if url.is_empty() {
            return;
        }
        self.set = true;
        // `"$base/orders"`, `"$host:8080/orders"`, `"$scheme://$host/orders"`.
        let mut rest = url;
        while let Some(after) = rest.strip_prefix(super::super::matching::HOLE.0) {
            rest = after.split_once(super::super::matching::HOLE.1).map_or("", |(_, rest)| rest);
        }
        let begins_open = rest.len() < url.len();
        let host = match url.split_once("://") {
            Some((_, rest)) => Some(rest),
            None if begins_open && rest.starts_with([':', '.']) => Some(rest),
            None => url.strip_prefix("//"),
        };
        if let Some(rest) = host {
            let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            let unknown = has_hole(host) || (begins_open && !url.contains("://"));
            self.host = if unknown { HostName::Unknown } else { HostName::Known(host.to_owned()) };
            self.open = false;
            self.segments = split(path);
        } else if begins_open {
            self.host = HostName::Unknown;
            self.open = true;
            self.segments = split(rest);
        } else if url.starts_with('/') {
            self.open = false;
            self.segments = split(url);
        } else {
            self.segments.pop();
            if self.segments.len() == 1 && self.segments[0].is_empty() {
                self.segments.clear();
            }
            self.segments.extend(split(url));
        }
    }

    fn append(&mut self, segments: &[String]) {
        self.set = true;
        let mut added: Vec<String> = segments.iter().flat_map(|s| s.split('/')).map(str::to_owned).collect();
        if self.segments.len() > 1 && self.segments.last().is_some_and(String::is_empty) {
            self.segments.pop();
        }
        if added.len() > 1 && added[0].is_empty() && !self.segments.is_empty() {
            added.remove(0);
        }
        self.segments.append(&mut added);
    }

    /// The URL of a request whose client has `base`: a path that starts with a slash replaces the base's, another
    /// one its last segment.
    fn on(self, base: &Address) -> Address {
        if self.host != HostName::Unset {
            return self;
        }
        let certain = self.certain && base.certain;
        let set = self.set || base.set;
        let absolute = self.segments.first().is_some_and(String::is_empty);
        let (open, segments) = if self.segments.is_empty() {
            (base.open, base.segments.clone())
        } else if absolute {
            (false, self.segments)
        } else {
            let kept = base.segments.len().saturating_sub(1);
            (base.open, base.segments[..kept].iter().cloned().chain(self.segments).collect())
        };
        Address { host: base.host.clone(), segments, open, certain, set }
    }

    fn called(&self) -> Called {
        let path = self.segments.join("/");
        let segments: Vec<String> = path.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect();
        Called { slash: !segments.is_empty() && path.ends_with('/'), segments, open: self.open }
    }
}

/// `""` has no segments, `"/"` a single empty one.
fn split(path: &str) -> Vec<String> {
    match path {
        "" => Vec::new(),
        "/" => vec![String::new()],
        _ => path.split('/').map(str::to_owned).collect(),
    }
}

/// An HTTP client: the URL its requests start from.
#[derive(Clone)]
struct Client {
    base: Address,
    test: Option<Test>,
}

/// The application a test client talks to.
#[derive(Clone, Copy, PartialEq)]
enum Test {
    /// The project's own.
    Own,
    /// One with routes or services of the test, or not in sight.
    Unclear,
}

/// What a local name stands for.
pub(super) enum Declared<'a> {
    /// Its type, when written, and the value of a `val`.
    Variable(Option<&'a str>, Option<Node<'a>>),
    /// The parameter of a lambda.
    Lambda(Node<'a>),
}

struct Request<'a> {
    file: usize,
    /// The URL, or the call when a block gives it.
    at: Node<'a>,
    method: Method,
    address: Address,
    test: Option<Test>,
}

/// The client calls in `sources` that `endpoint`, one of `all`, answers.
pub(in super::super) fn callers(sources: &[RouteSource], endpoint: &Endpoint, all: &[Endpoint]) -> Vec<EndpointClient> {
    if !sources.iter().any(|s| s.text.contains("io.ktor.client")) {
        return Vec::new();
    }
    let files = read(sources.iter().filter(is_kotlin));
    let index = Index::new(&files);
    let reader = Reader { index: &index };
    let mut out = Vec::new();
    for (i, file) in files.iter().enumerate().filter(|(_, f)| f.text.contains("io.ktor.client")) {
        let mut nodes = vec![file.root()];
        while let Some(node) = nodes.pop() {
            if let Some(request) = reader.request(i, node) {
                out.extend(answered(&index, &request, endpoint, all));
            }
            nodes.extend(children(node).into_iter().rev());
        }
    }
    out
}

/// Every request of a client in `sources`.
pub(in super::super) fn asked(sources: &[RouteSource]) -> Vec<Asked> {
    let found = on_deep_stack(|| {
        let files = read(sources.iter().filter(is_kotlin));
        let index = Index::new(&files);
        let reader = Reader { index: &index };
        let mut out = Vec::new();
        for (i, file) in files.iter().enumerate().filter(|(_, f)| f.text.contains("io.ktor.client")) {
            let mut nodes = vec![file.root()];
            while let Some(node) = nodes.pop() {
                out.extend(reader.request(i, node).map(|r| asked_by(&index, &r)));
                nodes.extend(children(node).into_iter().rev());
            }
        }
        Some(out)
    });
    found.unwrap_or_default()
}

/// The request whose URL the string at `offset` of the file `path` is a part of.
pub(in super::super) fn asked_at(sources: &[RouteSource], path: &Path, offset: usize) -> Option<Asked> {
    const URL: &[&str] = &["url", "set", "takeFrom", "path", "appendPathSegments", "appendEncodedPathSegments"];
    on_deep_stack(|| {
        let files = read(sources.iter().filter(is_kotlin));
        let i = files.iter().position(|f| f.path == path && f.text.contains("io.ktor.client"))?;
        let file = &files[i];
        let literal = literal_at(file, offset)?;
        let index = Index::new(&files);
        let reader = Reader { index: &index };
        // Whether the string is given to something that sets the URL in a request's block.
        let mut sets = false;
        let mut nearest = true;
        let mut at = literal.parent();
        while let Some(node) = at {
            at = node.parent();
            match node.kind() {
                "assignment" if nearest => {
                    let left = node.child_by_field_name("left").map(|n| file.text(n)).unwrap_or_default();
                    sets = left.ends_with("encodedPath");
                    nearest = false;
                }
                "call_expression" => {
                    if let Some(request) = reader.request(i, node) {
                        let given = request.at.byte_range();
                        let within = given.start <= literal.start_byte() && literal.end_byte() <= given.end;
                        return (within || sets).then(|| asked_by(&index, &request));
                    }
                    let name = file.call(node).and_then(|c| c.name).map(|n| file.text(n)).unwrap_or_default();
                    if nearest && name != "Url" {
                        sets = URL.contains(&name);
                        nearest = false;
                    }
                }
                _ => {}
            }
        }
        None
    })
}

fn asked_by(index: &Index, request: &Request) -> Asked {
    let file = &index.files[request.file];
    Asked {
        method: match &request.method {
            Method::Of(method) => Some(method.clone()),
            Method::Any | Method::Unknown => None,
        },
        called: request.address.called(),
        host: match &request.address.host {
            HostName::Known(host) => Some(host.split(':').next().unwrap_or_default().to_owned()),
            HostName::Unset | HostName::Unknown => None,
        },
        module: (request.test == Some(Test::Own)).then(|| file.module.clone()),
        test: request.test.is_some(),
        path: file.path.to_path_buf(),
        range: range(file, request.at),
    }
}

/// The caller of `endpoint` that a request is.
fn answered(index: &Index, request: &Request, endpoint: &Endpoint, all: &[Endpoint]) -> Option<EndpointClient> {
    let called = request.address.called();
    let takes = |e: &Endpoint| match &request.method {
        Method::Of(method) => e.method == "ANY" || e.method == *method,
        Method::Any | Method::Unknown => true,
    };
    let own = fit(&endpoint.url, &called).filter(|_| takes(endpoint))?;
    let others = all.iter().filter(|e| *e != endpoint && takes(e)).filter_map(|e| fit(&e.url, &called));
    let others: Vec<Fit> = others.collect();
    // `/orders/$id` calls `/orders/{id}` rather than `/orders/recent`.
    if own.guessed && others.iter().any(|o| !o.guessed) {
        return None;
    }
    let alone = !others.iter().any(|o| own.guessed || !o.guessed);
    let file = &index.files[request.file];
    let local =
        matches!(&request.address.host, HostName::Known(host) if matches!(host.as_str(), "localhost" | "localhost:80"));
    let module = super::source::module_of(&endpoint.path.0);
    let proven = request.test == Some(Test::Own) && local && module == file.module;
    let known = matches!(request.method, Method::Of(_)) && request.address.certain;
    let (line, col) = file.position(request.at.start_byte());
    let (owner, function) = file.holder(request.at);
    Some(EndpointClient {
        name: [owner, function].into_iter().filter(|n| !n.is_empty()).collect::<Vec<_>>().join("."),
        method: match &request.method {
            Method::Of(method) => method.clone(),
            Method::Any | Method::Unknown => "ANY".to_owned(),
        },
        url: format!("/{}{}", shown(&called.segments.join("/")), if called.slash { "/" } else { "" }),
        path: file.path.to_path_buf().into(),
        line,
        col,
        possible: !(own.exact && alone && proven && known),
    })
}

pub(super) struct Reader<'a> {
    pub index: &'a Index<'a>,
}

impl<'a> Reader<'a> {
    pub(super) fn file(&self, place: &Place) -> &'a KotlinFile<'a> {
        &self.index.files[place.file]
    }

    /// The request that a call makes.
    fn request(&self, file: usize, node: Node<'a>) -> Option<Request<'a>> {
        let source = &self.index.files[file];
        let call = source.call(node)?;
        // The inner call of `client.get("/x") { … }`.
        if call.lambda.is_none()
            && let Some(outer) = node.parent().filter(|p| children(*p).first() == Some(&node))
            && source.call(outer).is_some_and(|c| c.name == call.name)
        {
            return None;
        }
        let name = call.name?;
        let verb = source.imported(source.text(name), REQUEST)?;
        let verb = verb.strip_prefix("prepare").map_or(verb.to_owned(), str::to_ascii_lowercase);
        let verb = match verb.as_str() {
            "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "query" => Some(verb.to_uppercase()),
            "request" => None,
            _ => return None,
        };
        let place = Place { file, owner: source.owner(node) };
        let client = self.receiver(&place, node, &call)?;
        let mut address = Address::new();
        let mut method = Method::Of("GET".to_owned());
        let first = call.args.iter().find(|a| matches!(a.name, None | Some("urlString" | "url" | "block")));
        let written = first.filter(|a| a.value.kind() != "lambda_literal");
        if let Some(url) = written {
            address.take(&self.text(&place, url.value));
        }
        let block = call.lambda.or(first.map(|a| a.value).filter(|v| v.kind() == "lambda_literal"));
        if let Some(block) = block {
            self.block(&place, block, false, &mut address, &mut method);
        }
        if let Some(verb) = verb {
            method = Method::Of(verb);
        }
        let address = address.on(&client.base);
        // Without a URL there is nothing to go by.
        address.set.then_some(Request {
            file,
            at: written.map_or(name, |a| a.value),
            method,
            address,
            test: client.test,
        })
    }

    /// The client a call is made on.
    fn receiver(&self, place: &Place<'a>, node: Node<'a>, call: &Call<'a>) -> Option<Client> {
        match call.receiver {
            Some(receiver) => self.client(place, receiver, 0),
            None => self.implicit(place, node, 0),
        }
    }

    /// What `this` is around a node, when that is a client: in `with(client) { … }` and `fun HttpClient.load()`.
    fn implicit(&self, place: &Place<'a>, node: Node<'a>, depth: usize) -> Option<Client> {
        let file = self.file(place);
        let mut at = node.parent();
        while let Some(node) = at {
            match node.kind() {
                "lambda_literal" => {
                    let (outer, call) = self.taking(place, node)?;
                    let name = call.name.map(|n| file.text(n)).unwrap_or_default();
                    match (name, call.receiver, call.args.first()) {
                        ("with", None, Some(subject)) => return self.client(place, subject.value, depth + 1),
                        ("run" | "apply", Some(subject), _) => return self.client(place, subject, depth + 1),
                        ("routing" | "route", ..) => return None,
                        _ => {}
                    }
                    at = Some(outer);
                }
                "function_declaration" => {
                    let name = node.child_by_field_name("name")?;
                    let receiver = file.text.get(node.start_byte()..name.start_byte())?.trim_end();
                    return receiver.ends_with("HttpClient.").then(|| Client { base: Address::unknown(), test: None });
                }
                _ => {}
            }
            at = at.and_then(|n| n.parent());
        }
        None
    }

    /// The call that is given a lambda.
    pub(super) fn taking(&self, place: &Place<'a>, lambda: Node<'a>) -> Option<(Node<'a>, Call<'a>)> {
        let mut at = lambda.parent()?;
        while matches!(at.kind(), "annotated_lambda" | "value_argument" | "value_arguments") {
            at = at.parent()?;
        }
        Some((at, self.file(place).call(at)?))
    }

    /// The `testApplication` around a node.
    fn test(&self, place: &Place<'a>, node: Node<'a>) -> Option<Test> {
        let file = self.file(place);
        file.text.contains(TESTING).then_some(())?;
        let mut at = node.parent();
        while let Some(node) = at {
            if node.kind() == "lambda_literal"
                && let Some((_, call)) = self.taking(place, node)
                && matches!(call.name.map(|n| file.text(n)), Some("testApplication" | "runTestApplication"))
            {
                let changed = ["routing", "externalServices", "serverConfig"];
                let changed = self.calls_any(place, node, &|name| changed.contains(&name));
                return Some(if changed { Test::Unclear } else { Test::Own });
            }
            if node.kind() == "function_declaration" {
                let name = node.child_by_field_name("name")?;
                let receiver = file.text.get(node.start_byte()..name.start_byte())?.trim_end().strip_suffix('.')?;
                let known = TEST_BUILDERS.iter().any(|b| receiver.ends_with(b));
                return known.then_some(Test::Unclear);
            }
            at = node.parent();
        }
        None
    }

    fn calls_any(&self, place: &Place<'a>, node: Node<'a>, wanted: &dyn Fn(&str) -> bool) -> bool {
        let file = self.file(place);
        let mut nodes = vec![node];
        while let Some(node) = nodes.pop() {
            if file.call(node).and_then(|c| c.name).is_some_and(|n| wanted(file.text(n))) {
                return true;
            }
            nodes.extend(children(node));
        }
        false
    }

    fn client(&self, place: &Place<'a>, node: Node<'a>, depth: usize) -> Option<Client> {
        let file = self.file(place);
        let unknown = || Some(Client { base: Address::unknown(), test: None });
        if depth > MAX_DEPTH {
            return unknown();
        }
        let typed = |ty: Option<&str>| ty == Some("HttpClient");
        match node.kind() {
            "parenthesized_expression" => self.client(place, *children(node).first()?, depth + 1),
            "this_expression" => self.implicit(place, node, depth),
            "call_expression" => self.made(place, node, depth),
            "identifier" => {
                let name = file.text(node);
                match self.declared(place, node, name) {
                    Some(Declared::Variable(ty, value)) => {
                        let made = value.and_then(|value| self.client(place, value, depth + 1));
                        return made
                            .or_else(|| if typed(ty) || (ty.is_none() && named(name)) { unknown() } else { None });
                    }
                    Some(Declared::Lambda(lambda)) => {
                        let (_, call) = self.taking(place, lambda)?;
                        let scope = matches!(call.name.map(|n| file.text(n)), Some("use" | "let" | "also"));
                        return self.client(place, call.receiver.filter(|_| scope)?, depth + 1);
                    }
                    None => {}
                }
                if name == "client"
                    && let Some(test) = self.test(place, node)
                {
                    return Some(Client { base: at_localhost(), test: Some(test) });
                }
                self.property(place, name, depth)
            }
            "navigation_expression" => {
                let name = file.text(node);
                self.property(place, name.strip_prefix("this.").unwrap_or(name), depth)
            }
            _ => None,
        }
    }

    /// A client that is a property, or that at least is called one.
    fn property(&self, place: &Place<'a>, name: &str, depth: usize) -> Option<Client> {
        let unknown = Client { base: Address::unknown(), test: None };
        match self.index.property(place, name) {
            Some(property) => {
                let made = property.value.and_then(|value| self.client(&property.place, value, depth + 1));
                let typed = property.ty == Some("HttpClient");
                made.or_else(|| (typed || (property.ty.is_none() && named(name))).then_some(unknown))
            }
            None => named(name).then_some(unknown),
        }
    }

    /// `HttpClient(CIO) { … }`, `createClient { … }`, `client.config { … }` and a function that gives one of them.
    fn made(&self, place: &Place<'a>, node: Node<'a>, depth: usize) -> Option<Client> {
        let file = self.file(place);
        let call = file.call(node)?;
        let name = file.text(call.name?);
        let config = call.lambda.or(call.args.last().map(|a| a.value).filter(|v| v.kind() == "lambda_literal"));
        let (base, test) = match name {
            "HttpClient" if file.imported(name, CLIENT).is_some() => (at_localhost(), None),
            "createClient" if call.receiver.is_none() => (at_localhost(), Some(self.test(place, node)?)),
            "config" => {
                let client = self.client(place, call.receiver?, depth + 1)?;
                (client.base, client.test)
            }
            "apply" | "also" => return self.client(place, call.receiver?, depth + 1),
            _ => {
                let fits = |f: &super::Function| f.receiver.is_none();
                let Found::One(id) = self.index.function(place, name, None, false, &fits) else { return None };
                let function = &self.index.functions[id];
                let body = function.body?;
                let value = if body.kind() == "block" {
                    let last = *children(body).last()?;
                    *children(last).first().filter(|_| last.kind() == "return_expression")?
                } else {
                    body
                };
                return self.client(&function.place, value, depth + 1);
            }
        };
        let base = match config {
            Some(config) => self.configured(place, config, base),
            None => base,
        };
        Some(Client { base, test })
    }

    /// The base URL after a client's configuration.
    fn configured(&self, place: &Place<'a>, config: Node<'a>, base: Address) -> Address {
        let file = self.file(place);
        let mut out = base;
        for statement in children(config) {
            let request = file.call(statement).and_then(|call| {
                let name = file.text(call.name?);
                let plugin = call.args.first().map(|a| file.text(a.value));
                (name == "defaultRequest" || (name == "install" && plugin == Some("DefaultRequest")))
                    .then_some(call.lambda)?
            });
            if let Some(block) = request {
                let mut address = Address::new();
                self.block(place, block, true, &mut address, &mut Method::Any);
                if address.set {
                    // The base is built before a request is joined to it: `path("api/")` is an absolute one.
                    if !address.segments.is_empty() && !address.open {
                        address.segments = split(&format!("/{}", address.segments.join("/").trim_start_matches('/')));
                    }
                    if address.host == HostName::Unset {
                        address.host = out.host.clone();
                    }
                    out = address;
                }
                continue;
            }
            // `sharedSettings()`, or a default request that depends on something.
            let own = file.call(statement).filter(|c| c.receiver.is_none()).and_then(|c| c.name);
            let shared = own.is_some_and(|n| self.index.knows_function(file.text(n)));
            if shared || self.calls_any(place, statement, &|name| name == "defaultRequest") {
                return Address::unknown();
            }
        }
        out
    }

    /// Runs the statements of a request's block, or of a `url { … }` in it, on its URL and its method.
    fn block(&self, place: &Place<'a>, block: Node<'a>, base: bool, address: &mut Address, method: &mut Method) {
        let file = self.file(place);
        for statement in children(block) {
            match statement.kind() {
                "assignment" => {
                    let (Some(left), Some(right)) =
                        (statement.child_by_field_name("left"), statement.child_by_field_name("right"))
                    else {
                        continue;
                    };
                    let left = file.text(left);
                    match left.strip_prefix("this.").unwrap_or(left).trim_start_matches("url.") {
                        "method" => *method = self.method(place, right),
                        "host" => {
                            let host = self.text(place, right);
                            address.host = if has_hole(&host) { HostName::Unknown } else { HostName::Known(host) };
                            address.set |= base;
                        }
                        "port" => add_port(address, &self.text(place, right)),
                        "encodedPath" => {
                            address.segments = split(&self.text(place, right));
                            address.set = true;
                        }
                        "pathSegments" | "encodedPathSegments" => *address = Address::unknown(),
                        _ => {}
                    }
                }
                "call_expression" => {
                    let Some(call) = file.call(statement) else { continue };
                    let own = call.receiver.is_none_or(|r| matches!(file.text(r), "url" | "this" | "this.url"));
                    if let Some(name) = call.name.filter(|_| own) {
                        self.statement(place, file.text(name), &call, base, address, method);
                    }
                }
                _ => {
                    let sets = ["url", "path", "appendPathSegments", "appendEncodedPathSegments", "takeFrom"];
                    if self.calls_any(place, statement, &|name| sets.contains(&name)) {
                        address.certain = false;
                    }
                    if file.text(statement).contains("method =") {
                        *method = Method::Unknown;
                    }
                }
            }
        }
    }

    fn statement(
        &self,
        place: &Place<'a>,
        name: &str,
        call: &Call<'a>,
        base: bool,
        address: &mut Address,
        method: &mut Method,
    ) {
        let texts = || call.args.iter().filter(|a| a.name.is_none()).map(|a| self.text(place, a.value)).collect();
        match name {
            "url" | "set" => {
                match call.args[..] {
                    [Arg { name: None | Some("urlString"), value }] if value.kind() != "lambda_literal" => {
                        address.take(&self.text(place, value));
                    }
                    _ => {
                        for (i, arg) in call.args.iter().enumerate() {
                            let positions = ["scheme", "host", "port", "path"];
                            let Some(part) = arg.name.or(positions.get(i).copied()) else { continue };
                            let text = self.text(place, arg.value);
                            match part {
                                "host" if has_hole(&text) => address.host = HostName::Unknown,
                                "host" => address.host = HostName::Known(text),
                                "port" => add_port(address, &text),
                                "path" => address.segments = split(&text),
                                _ => continue,
                            }
                            address.set = true;
                        }
                    }
                }
                let inner = call.lambda.or(call.args.last().map(|a| a.value).filter(|v| v.kind() == "lambda_literal"));
                if let Some(block) = inner {
                    self.block(place, block, base, address, method);
                }
            }
            "takeFrom" => call.args.iter().take(1).for_each(|a| address.take(&self.text(place, a.value))),
            "path" => {
                address.segments = texts();
                address.open = false;
                address.set = true;
            }
            "appendPathSegments" | "appendEncodedPathSegments" => address.append(&texts()),
            _ => {}
        }
    }

    fn method(&self, place: &Place<'a>, node: Node<'a>) -> Method {
        let file = self.file(place);
        if let Some((_, name)) = file.text(node).rsplit_once("HttpMethod.").filter(|(_, n)| !n.contains('(')) {
            return Method::Of(name.to_ascii_uppercase());
        }
        let written =
            file.call(node).filter(|c| c.name.is_some_and(|n| matches!(file.text(n), "HttpMethod" | "parse")));
        match written.and_then(|c| Some(self.text(place, c.args.first()?.value))) {
            Some(text) if !has_hole(&text) => Method::Of(text),
            _ => Method::Unknown,
        }
    }

    /// A string with holes for what is only known at run time.
    pub(super) fn text(&self, place: &Place<'a>, node: Node<'a>) -> String {
        self.text_at(place, node, 0)
    }

    fn text_at(&self, place: &Place<'a>, node: Node<'a>, depth: usize) -> String {
        let file = self.file(place);
        let text = self.index.text(place, node, true, &mut |part| match part {
            Part::Name(name, at) => match self.declared(place, at, name) {
                Some(Declared::Variable(_, Some(value))) if depth < MAX_DEPTH => {
                    Local::Text(self.text_at(place, value, depth + 1))
                }
                Some(_) => Local::Unknown,
                None => Local::Absent,
            },
            // `Url("http://localhost/orders")`
            Part::Call(node) => match file.call(node) {
                Some(call) if call.name.is_some_and(|n| file.text(n) == "Url") && depth < MAX_DEPTH => {
                    call.args.first().map_or(Local::Unknown, |a| Local::Text(self.text_at(place, a.value, depth + 1)))
                }
                _ => Local::Unknown,
            },
        });
        text.unwrap_or_else(|| hole(file.text(node)))
    }

    /// The variable or parameter that `name` is at a node; none for a property of a class or a file.
    pub(super) fn declared(&self, place: &Place<'a>, node: Node<'a>, name: &str) -> Option<Declared<'a>> {
        let file = self.file(place);
        let mut inner = node;
        while let Some(at) = inner.parent() {
            match at.kind() {
                "block" | "lambda_literal" => {
                    let before = children(at).into_iter().take_while(|n| n.end_byte() <= inner.start_byte());
                    let own = before.filter(|n| n.kind() == "property_declaration").filter_map(|n| file.property(n));
                    if let Some((_, ty, value)) = own.filter(|p| p.0 == name).last() {
                        return Some(Declared::Variable(ty, value));
                    }
                    if at.kind() == "lambda_literal" {
                        let params = children(at).into_iter().find(|n| n.kind() == "lambda_parameters");
                        let named = params.map_or(name == "it", |p| {
                            children(p).iter().any(|n| children(*n).first().is_some_and(|n| file.text(*n) == name))
                        });
                        if named {
                            return Some(Declared::Lambda(at));
                        }
                    }
                }
                "function_declaration" | "class_declaration" => {
                    if let Some(param) = file.params(at).into_iter().find(|p| p.name == name) {
                        return Some(Declared::Variable(param.ty.or(Some("")), None));
                    }
                }
                "for_statement" => {
                    let names: HashSet<&str> = children(at)
                        .into_iter()
                        .filter(|n| n.kind() == "variable_declaration")
                        .map(|n| file.text(n))
                        .collect();
                    if names.contains(name) {
                        return Some(Declared::Variable(None, None));
                    }
                }
                _ => {}
            }
            inner = at;
        }
        None
    }
}

/// Where a request without a host goes.
fn at_localhost() -> Address {
    Address { host: HostName::Known("localhost".to_owned()), ..Address::new() }
}

fn add_port(address: &mut Address, port: &str) {
    if let HostName::Known(host) = &address.host {
        let host = host.split(':').next().unwrap_or_default();
        address.host = HostName::Known(format!("{host}:{port}"));
    } else {
        address.host = HostName::Unknown;
    }
}

/// `ordersClient`, `api.client`
fn named(name: &str) -> bool {
    name.rsplit('.').next().is_some_and(|n| n.to_lowercase().ends_with("client"))
}

#[cfg(test)]
mod tests;
