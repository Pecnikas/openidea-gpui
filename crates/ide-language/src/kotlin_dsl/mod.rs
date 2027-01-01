//! The words of Kotlin DSLs, told apart without a language server: Ktor's server and client, gRPC and kotlinx-rpc, Koin
//! and coroutines.
//!
//! A word counts only when the file imports it from the library, or when it is a member of a block that does: `get` of
//! a map or of another library's DSL stays an ordinary function.

mod routes;
mod scan;
#[cfg(test)]
mod tests;
mod words;

pub use routes::ktor_outline;
pub(crate) use routes::unknown_path_parameters;
use scan::{Kind, Token};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use words::{Meaning, inside};

/// What a word of a DSL is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DslRole {
    /// Builds what other things stand in: `routing`, `authenticate`, `install`, `module`, `launch`.
    Structure,
    /// One entry of it: an HTTP method, a web socket, a Koin definition.
    Entry,
    /// Answers, requests and values handed over: `respondText`, `receive`, `setBody`, `inject`, `collect`.
    Call,
    /// The name of a plugin, an engine or a qualifier.
    Name,
    /// `{id}`, `{name?}`, `{path...}` and `*` in the path of a route.
    Parameter,
    /// `call`, `incoming` and `outgoing`.
    Property,
    Annotation,
}

const LIBRARIES: &[&str] = &["io.ktor", "org.koin", "kotlinx.coroutines", "io.grpc", "kotlinx.rpc"];
/// The names `protoc-gen-grpc-kotlin` gives its classes: a file may import nothing else of gRPC.
const GENERATED: &[&str] = &["CoroutineImplBase", "CoroutineStub", "GrpcKt"];

fn generated(name: &str) -> Option<&'static str> {
    GENERATED.iter().copied().find(|end| name.len() > end.len() && name.ends_with(end))
}

/// The words of the DSLs in a Kotlin file, in order and apart from each other.
pub fn kotlin_dsl(text: &str) -> Vec<(Range<usize>, DslRole)> {
    if !LIBRARIES.iter().chain(GENERATED).any(|word| text.contains(word)) {
        return Vec::new();
    }
    let tokens = scan::tokens(text);
    let mut reader = Reader::new(text, &tokens);
    if reader.names.is_empty() && reader.stars.is_empty() && !GENERATED.iter().any(|word| text.contains(word)) {
        return Vec::new();
    }
    reader.read();
    // A chain such as `a.b { }.c` is read in order; only the names of plugins are found out of it.
    reader.found.sort_unstable_by_key(|(range, _)| range.start);
    reader.found.dedup_by(|next, last| next.0.start < last.0.end);
    reader.found
}

fn of_library(name: &str, library: &str) -> bool {
    name.strip_prefix(library).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// The package that the name `of` is imported from, without the classes around it.
fn package_of(text: &str, of: &str) -> Option<String> {
    let path = text.lines().filter_map(|l| l.trim().strip_prefix("import ")).map(str::trim);
    let path = path.into_iter().find(|p| p.strip_suffix(of).is_some_and(|rest| rest.ends_with('.')))?;
    let packages = path.split('.').take_while(|part| !part.starts_with(char::is_uppercase));
    Some(packages.collect::<Vec<_>>().join("."))
}

fn of_koin(imported: &[(&str, &str)]) -> bool {
    imported.iter().any(|(package, _)| of_library(package, "org.koin"))
}

/// A bracket around the place.
#[derive(Clone, Copy)]
struct Frame<'t> {
    bracket: u8,
    /// Its place.
    opened: Option<usize>,
    around: u32,
    /// How many arguments stand before, and the name of this one.
    argument: usize,
    named: Option<&'t str>,
    /// The first argument is a path of a route.
    path: bool,
    /// The first argument names a plugin, an engine or a hook.
    names: bool,
}

struct Reader<'t> {
    text: &'t str,
    tokens: &'t [Token],
    /// What is imported from the libraries, by the name the file uses: the packages and the name there.
    names: HashMap<&'t str, Vec<(&'t str, &'t str)>>,
    stars: Vec<&'t str>,
    /// Names other imports and the file's own functions take.
    taken: HashSet<&'t str>,
    /// The file writes HTML, whose tags share names with Ktor's functions: `head`, `form`, `header`.
    html: bool,
    /// Values known to be HTTP clients.
    clients: HashSet<&'t str>,
    /// Values known to be stubs of services.
    stubs: HashSet<&'t str>,
    /// What the block that opens at a token adds to those around it.
    blocks: HashMap<usize, u32>,
    found: Vec<(Range<usize>, DslRole)>,
    /// The classes that serve gRPC, by the place of their body.
    services: HashMap<usize, GrpcService>,
    /// The calls of Ktor's routing DSL.
    declared: Vec<routes::Declared<'t>>,
}

/// A class that serves a gRPC service, with what it overrides.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrpcService {
    /// The name of its class.
    pub class: Range<usize>,
    /// `Greeter` of `GreeterCoroutineImplBase`.
    pub service: String,
    /// The package of the generated code, when it is imported.
    pub package: Option<String>,
    pub methods: Vec<Range<usize>>,
}

/// The gRPC services that the classes of a Kotlin file serve.
pub fn grpc_services(text: &str) -> Vec<GrpcService> {
    if !text.contains("ImplBase") {
        return Vec::new();
    }
    let tokens = scan::tokens(text);
    let mut reader = Reader::new(text, &tokens);
    reader.read();
    let mut found: Vec<GrpcService> = reader.services.into_values().collect();
    found.sort_by_key(|s| s.class.start);
    found
}

/// How a name is used.
#[derive(Clone, Copy, Default)]
struct Use {
    /// The places of the brackets after it.
    arguments: Option<usize>,
    block: Option<usize>,
    /// It has type arguments.
    typed: bool,
}

const KEYWORDS: &[&str] = &[
    "as",
    "break",
    "class",
    "continue",
    "do",
    "else",
    "false",
    "for",
    "fun",
    "if",
    "in",
    "interface",
    "is",
    "null",
    "object",
    "package",
    "return",
    "super",
    "this",
    "throw",
    "true",
    "try",
    "typealias",
    "val",
    "var",
    "when",
    "while",
];

impl<'t> Reader<'t> {
    fn new(text: &'t str, tokens: &'t [Token]) -> Self {
        let mut reader = Reader {
            text,
            tokens,
            names: HashMap::new(),
            stars: Vec::new(),
            taken: HashSet::new(),
            html: false,
            clients: HashSet::new(),
            stubs: HashSet::new(),
            blocks: HashMap::new(),
            found: Vec::new(),
            services: HashMap::new(),
            declared: Vec::new(),
        };
        reader.look_around();
        reader
    }

    fn word(&self, at: usize) -> &'t str {
        self.tokens.get(at).filter(|t| t.kind == Kind::Word).map_or("", |t| &self.text[t.range.clone()])
    }

    fn is(&self, at: usize, symbol: &str) -> bool {
        self.tokens.get(at).is_some_and(|t| t.kind == Kind::Symbol && &self.text[t.range.clone()] == symbol)
    }

    fn opens(&self, at: usize, bracket: u8) -> bool {
        self.tokens.get(at).is_some_and(|t| t.kind == Kind::Open(bracket))
    }

    /// The imports, and the names the file gives to its own functions and clients.
    fn look_around(&mut self) {
        let mut at = 0;
        while at < self.tokens.len() {
            let token = &self.tokens[at];
            match self.word(at) {
                "import" if token.first => at = self.import(at),
                "fun" => {
                    let (receiver, name) = self.function(at);
                    if receiver.is_none() {
                        self.taken.insert(self.word(name));
                    }
                }
                "HttpClient" if self.is(at.wrapping_sub(1), ":") || self.is(at.wrapping_sub(1), "=") => {
                    self.clients.insert(self.word(at.wrapping_sub(2)));
                }
                word if word.ends_with("Stub") && word.starts_with(char::is_uppercase) || word == "withService" => {
                    self.stubs.extend(self.value_of(at));
                }
                "class" | "object" | "interface" => self.service(at),
                _ => {}
            }
            at += 1;
        }
    }

    /// The value that is declared with the type or the expression whose name is at `at`: `stub` of
    /// `val stub = GreeterGrpcKt.GreeterCoroutineStub(channel)`.
    fn value_of(&self, at: usize) -> Option<&'t str> {
        let mut first = at;
        while first > 0 && (self.is(first - 1, ".") || self.is(first - 1, "?.")) {
            let mut before = first.checked_sub(2)?;
            // `client().withService<A>()`
            while let Some(open) = self.tokens[before].pair.filter(|open| *open < before) {
                before = open.checked_sub(1)?;
            }
            first = before;
        }
        // `AStub(channel).many()` is an answer, `AStub(channel).withDeadline()` a stub.
        let after = self.called(at).and_then(|used| self.tokens[used.arguments?].pair).unwrap_or(at);
        if self.is(after + 1, ".") && !self.word(after + 2).starts_with("with") {
            return None;
        }
        let assigned = first > 1 && (self.is(first - 1, ":") || self.is(first - 1, "="));
        Some(self.word(first.checked_sub(2)?)).filter(|name| assigned && !name.is_empty())
    }

    /// What the body of the class whose keyword is at `at` is for, by what it extends.
    fn service(&mut self, at: usize) {
        let mut next = at + 1;
        let mut around = 0;
        let mut service = None;
        // `@Rpc` before the keyword and its modifiers.
        let annotated = (at.saturating_sub(6)..at).any(|n| {
            self.is(n, "@") && matches!(self.word(n + 1), "Rpc" | "Grpc") && self.names.contains_key(self.word(n + 1))
        });
        if annotated && self.word(at) == "interface" {
            around |= inside::CALLS;
        }
        while let Some(token) = self.tokens.get(next) {
            match token.kind {
                Kind::Open(b'{') => break,
                // The parameters of the class and the arguments of its parent.
                Kind::Open(_) => match token.pair {
                    Some(close) => next = close,
                    None => return,
                },
                Kind::Close(_) => return,
                Kind::Word => {
                    let name = self.word(next);
                    if matches!(name, "class" | "interface" | "object" | "fun" | "val" | "var") {
                        return;
                    }
                    let of_grpc = |name| {
                        self.names
                            .get(name)
                            .is_some_and(|all: &Vec<_>| all.iter().any(|(p, _)| of_library(p, "io.grpc")))
                    };
                    // `GreeterGrpcKt.GreeterCoroutineImplBase`, and `GreeterGrpc.GreeterImplBase` of the Java stubs.
                    let base = name.strip_suffix("CoroutineImplBase").or_else(|| {
                        let of = self.is(next - 1, ".").then(|| self.word(next - 2).strip_suffix("Grpc")).flatten();
                        name.strip_suffix("ImplBase").filter(|base| of == Some(base))
                    });
                    if let Some(base) = base.filter(|base| !base.is_empty() && service.is_none()) {
                        around |= inside::SERVICE;
                        // The generated class around it, or the base itself, by an import.
                        let outer = if self.is(next - 1, ".") { self.word(next - 2) } else { name };
                        service = Some((base, outer));
                    }
                    if name.ends_with("Interceptor") && of_grpc(name) {
                        around |= inside::SERVICE;
                    }
                }
                _ => {}
            }
            next += 1;
        }
        if around != 0 && next < self.tokens.len() {
            self.blocks.insert(next, around);
        }
        if let Some((service, outer)) = service.filter(|_| !self.word(at + 1).is_empty()) {
            let import = package_of(self.text, outer);
            let class = self.tokens[at + 1].range.clone();
            let found = GrpcService { class, service: service.to_owned(), package: import, methods: Vec::new() };
            self.services.insert(next, found);
        }
    }

    /// Reads the import at `at`; the place of its last token.
    fn import(&mut self, at: usize) -> usize {
        let mut end = at + 1;
        while self.tokens.get(end).is_some_and(|t| !t.first) && !self.is(end, ";") {
            end += 1;
        }
        let star = self.is(end - 1, "*");
        let alias = end >= 3 && self.word(end - 2) == "as";
        // `*` and the dot before it, or ` as name`.
        let last = end.saturating_sub(if star || alias { 3 } else { 1 });
        if last <= at {
            return end - 1;
        }
        let full = &self.text[self.tokens[at + 1].range.start..self.tokens[last].range.end];
        if star {
            if LIBRARIES.iter().any(|library| of_library(full, library)) {
                self.stars.push(full);
            }
            self.html |= full == "kotlinx.html";
            return end - 1;
        }
        let used = self.word(end - 1);
        match full.rsplit_once('.') {
            Some((package, name)) if LIBRARIES.iter().any(|library| of_library(package, library)) => {
                self.names.entry(used).or_default().push((package, name));
            }
            _ => _ = self.taken.insert(used),
        }
        end - 1
    }

    /// The last name of the receiver type and the place of the name of the function whose `fun` is at `at`.
    fn function(&self, at: usize) -> (Option<&'t str>, usize) {
        let mut next = at + 1;
        if self.is(next, "<") {
            next = self.type_arguments(next).unwrap_or(next + 1);
        }
        let mut receiver = None;
        // `fun A.B<*>.name(`
        while !self.word(next).is_empty() {
            let name = self.word(next);
            let mut after = next + 1;
            if self.is(after, "<") {
                after = self.type_arguments(after).unwrap_or(after);
            }
            if self.is(after, "?.") || self.is(after, ".") {
                receiver = Some(name);
                next = after + 1;
            } else {
                break;
            }
        }
        (receiver, next)
    }

    /// The place behind the type arguments that open at `at`; `None` for a comparison.
    fn type_arguments(&self, at: usize) -> Option<usize> {
        let mut depth = 0;
        for next in at..self.tokens.len().min(at + 80) {
            let token = &self.tokens[next];
            match token.kind {
                Kind::Word | Kind::Open(b'(') | Kind::Close(b')') => {}
                Kind::Symbol => match &self.text[token.range.clone()] {
                    "<" => depth += 1,
                    ">" => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(next + 1);
                        }
                    }
                    "," | "." | "?" | "*" | "->" | ":" | "@" | "?." => {}
                    _ => return None,
                },
                _ => return None,
            }
        }
        None
    }

    /// Whether the name at `at` is called, and with what.
    fn called(&self, at: usize) -> Option<Use> {
        let mut used = Use::default();
        let mut next = at + 1;
        if self.is(next, "<") && !self.tokens[next].first {
            next = self.type_arguments(next)?;
            used.typed = true;
        }
        let same_line = |at: usize| self.tokens.get(at).is_some_and(|t| !t.first);
        if self.opens(next, b'(') && same_line(next) {
            used.arguments = Some(next);
            // Not closed yet: no block either.
            next = self.tokens[next].pair.map_or(self.tokens.len(), |close| close + 1);
        }
        if self.opens(next, b'{') && same_line(next) {
            used.block = Some(next);
        }
        (used.arguments.is_some() || used.block.is_some()).then_some(used)
    }

    /// The name before the dot at `dot`, past the brackets of a call: `client` of `client.get` and `make` of
    /// `make(1) { }.get`.
    fn receiver(&self, dot: usize) -> &'t str {
        let mut at = dot;
        while let Some(before) = at.checked_sub(1) {
            match self.tokens[before].kind {
                Kind::Word => return self.word(before),
                Kind::Close(_) => match self.tokens[before].pair {
                    Some(open) => at = open,
                    None => break,
                },
                Kind::Symbol if self.is(before, "!!") => at = before,
                _ => break,
            }
        }
        ""
    }

    fn read(&mut self) {
        let outside =
            Frame { bracket: 0, opened: None, around: 0, argument: 0, named: None, path: false, names: false };
        let mut frames = vec![outside];
        // The blocks of the function being declared, and how deep its body is.
        let mut body: Option<(usize, u32)> = None;
        let mut openings: HashMap<usize, Frame<'t>> = HashMap::new();
        let mut at = 0;
        while at < self.tokens.len() {
            let frame = *frames.last().expect("the outermost one stays");
            let token = &self.tokens[at];
            match token.kind {
                Kind::Open(bracket) => {
                    // What a service overrides stands in its own body, not in an object inside it.
                    let outer = if bracket == b'{' { inside::SERVICE | inside::CALLS } else { 0 };
                    let mut around = frame.around & !outer | self.blocks.remove(&at).unwrap_or(0);
                    if bracket == b'{'
                        && let Some((_, more)) = body.take_if(|(depth, _)| *depth == frames.len())
                    {
                        around |= more;
                    }
                    let own = openings.remove(&at).unwrap_or(outside);
                    frames.push(Frame { bracket, opened: Some(at), around, ..own });
                }
                Kind::Close(_) => {
                    // As the scanner paired them: a bracket that closes none is no end.
                    if let Some(open) = token.pair {
                        let opened = self.tokens[open].kind;
                        while let Some(last) = frames.pop_if(|f| f.bracket != 0) {
                            if opened == Kind::Open(last.bracket) {
                                break;
                            }
                        }
                    }
                }
                Kind::Symbol if frame.bracket == b'(' => {
                    let frame = frames.last_mut().expect("the outermost one stays");
                    if self.is(at, ",") {
                        frame.argument += 1;
                        frame.named = None;
                    } else if self.is(at, "=") && frame.named.is_none() {
                        frame.named = Some(self.word(at - 1));
                    }
                }
                Kind::Text if frame.path && self.in_path(&frame) => self.path(token.range.clone()),
                Kind::Word => match self.word(at) {
                    "import" | "package" if token.first => {
                        while self.tokens.get(at + 1).is_some_and(|t| !t.first) {
                            at += 1;
                        }
                    }
                    "fun" => {
                        let (receiver, name) = self.function(at);
                        let more = receiver.and_then(|ty| self.receives(ty)).unwrap_or(0);
                        body = Some((frames.len(), more));
                        let overrides = at > 0 && (at.saturating_sub(4)..at).any(|n| self.word(n) == "override");
                        let serves =
                            frame.around & inside::SERVICE != 0 && overrides || frame.around & inside::CALLS != 0;
                        if serves && frame.bracket == b'{' && receiver.is_none() && !self.word(name).is_empty() {
                            self.add(name, DslRole::Entry);
                            let range = self.tokens[name].range.clone();
                            if let Some(service) = frame.opened.and_then(|open| self.services.get_mut(&open)) {
                                service.methods.push(range);
                            }
                        }
                        // An anonymous function has no name to pass over.
                        at = if self.word(name).is_empty() { name - 1 } else { name };
                    }
                    "val" | "var" | "class" | "interface" | "object" => {
                        body.take_if(|(depth, _)| *depth == frames.len());
                    }
                    name if KEYWORDS.contains(&name) => {}
                    name => self.name(at, name, &frame, &mut openings),
                },
                _ => {}
            }
            at += 1;
        }
    }

    /// Whether the place in the brackets of a call is its path.
    fn in_path(&self, frame: &Frame) -> bool {
        match frame.named {
            Some(name) => matches!(name, "path" | "remotePath"),
            None => frame.argument == 0,
        }
    }

    /// What a function with the receiver `ty` has in its body.
    fn receives(&self, ty: &str) -> Option<u32> {
        let (library, around) = words::receiver(ty)?;
        let named = self.names.get(ty).is_some_and(|all| all.iter().any(|(package, _)| of_library(package, library)));
        let star = !self.taken.contains(ty) && self.stars.iter().any(|star| of_library(star, library));
        (named || star).then_some(around)
    }

    /// Whether the file imports something of the library or package.
    fn uses(&self, library: &str) -> bool {
        self.names.values().flatten().any(|(package, _)| of_library(package, library))
            || self.stars.iter().any(|star| of_library(star, library))
    }

    fn add(&mut self, at: usize, role: DslRole) {
        self.found.push((self.tokens[at].range.clone(), role));
    }

    fn name(&mut self, at: usize, name: &'t str, frame: &Frame<'t>, openings: &mut HashMap<usize, Frame<'t>>) {
        let before = at.wrapping_sub(1);
        // `return@launch`
        if self.is(before, "@") && at > 1 && self.tokens[at - 2].range.end == self.tokens[before].range.start {
            return;
        }
        if self.is(before, "@") || self.is(before, ":") && self.is(at.wrapping_sub(3), "@") {
            return self.annotation(at, name, openings);
        }
        // Also as the type a class extends.
        match generated(name) {
            Some("GrpcKt") => return self.add(at, DslRole::Name),
            Some(_) => return self.add(at, DslRole::Structure),
            None => {}
        }
        if self.is(before, "::") || self.is(before, ":") {
            return;
        }
        let after_dot = self.is(before, ".") || self.is(before, "?.");
        if frame.names && frame.argument == 0 && name.starts_with(char::is_uppercase) {
            let ends = self.is(at + 1, ",") || self.tokens.get(at + 1).is_some_and(|t| t.kind == Kind::Close(b')'));
            if ends || self.is(at + 1, "(") {
                return self.add(at, DslRole::Name);
            }
        }
        let receiver = after_dot.then(|| self.receiver(before));
        let Some(used) = self.called(at) else {
            return self.uncalled(at, name, receiver, frame);
        };
        // `val size: Int get() = 1` declares an accessor.
        if name == "get" && !after_dot && self.accessor(&used) {
            return;
        }
        let Some((role, opens)) = self.meaning(name, receiver, &used, frame) else { return };
        self.add(at, role);
        if routes::declares(role, name, opens) {
            self.declared.push(routes::Declared { at, name, arguments: used.arguments, block: used.block });
        }
        let mut opens = opens;
        let installs = matches!(name, "install");
        if let Some(open) = used.arguments {
            let path = role == DslRole::Entry && opens & inside::CLIENT == 0 && opens & inside::REQUEST == 0
                || role == DslRole::Structure && opens == inside::ROUTE;
            let path = path && opens & (inside::DEFINITION | inside::OPTIONS) == 0;
            let names = installs
                || role == DslRole::Structure && matches!(name, "HttpClient" | "embeddedServer" | "createClient")
                || matches!((role, name), (DslRole::Entry, "on") | (DslRole::Call, "plugin" | "pluginOrNull"));
            if installs {
                let plugin = self.tokens[open].pair.map_or("", |close| self.word(close.wrapping_sub(1)));
                opens = words::plugin_block(plugin);
            }
            openings.insert(open, Frame { path, names, ..*frame }.fresh());
        }
        if let Some(block) = used.block {
            self.blocks.insert(block, opens);
        }
    }

    fn annotation(&mut self, at: usize, name: &str, openings: &mut HashMap<usize, Frame<'t>>) {
        if !name.starts_with(char::is_uppercase) {
            return;
        }
        let named = self.names.get(name).into_iter().flatten().map(|(package, _)| *package).next();
        let star = self.stars.iter().copied().find(|star| {
            let koin = ["Single", "Singleton", "Factory", "Scoped", "Scope", "KoinViewModel", "KoinWorker", "Module"];
            let more =
                ["ComponentScan", "Configuration", "InjectedParam", "Named", "Property", "Provided", "Qualifier"];
            *star == "kotlinx.rpc.annotations" && matches!(name, "Rpc" | "Grpc")
                || *star == "org.koin.core.annotation" && (koin.contains(&name) || more.contains(&name))
                || *star == "io.ktor.resources" && name == "Resource"
        });
        let star = star.filter(|_| !self.taken.contains(name));
        let Some(package) = named.or(star) else { return };
        self.add(at, DslRole::Annotation);
        if self.opens(at + 1, b'(') && of_library(package, "io.ktor") {
            let frame =
                Frame { bracket: 0, opened: None, around: 0, argument: 0, named: None, path: true, names: false };
            openings.insert(at + 1, frame);
        }
    }

    /// `get()` followed by what makes it the accessor of a property.
    fn accessor(&self, used: &Use) -> bool {
        let Some(open) = used.arguments else { return false };
        let Some(close) = self.tokens[open].pair else { return false };
        let body = self.is(close + 1, "=") || self.is(close + 1, ":") || self.opens(close + 1, b'{');
        close == open + 1 && !used.typed && body
    }

    /// The meaning of a name that is called.
    fn meaning(&self, name: &str, receiver: Option<&str>, used: &Use, frame: &Frame) -> Option<Meaning> {
        let verb = words::VERBS.contains(&name);
        let plain = matches!(receiver, None | Some("this"));
        let mut koin = None;
        let mut server = None;
        let mut client = None;
        let mut other = None;
        let mut sort = |package: &str, name: &str, by_name: bool| {
            if package.starts_with("org.koin") {
                koin = koin.or_else(|| words::koin(package, name, by_name));
            } else if package.starts_with("kotlinx.rpc") {
                other = other.or_else(|| words::rpc(package, name));
            } else if package.starts_with("kotlinx.") {
                other = other.or_else(|| words::coroutines(package, name));
            } else {
                let found = words::ktor(package, name, by_name).filter(|(role, _)| {
                    let builds = *role == DslRole::Structure && words::takes_block(name);
                    !builds || plain && used.block.is_some() && (by_name || !self.html)
                });
                let of_client = package.starts_with("io.ktor.client");
                if verb && of_client {
                    client = client.or(found);
                } else if verb {
                    server = server.or(found);
                } else {
                    other = other.or(found);
                }
            }
        };
        let imported = self.names.get(name);
        for (package, own) in imported.into_iter().flatten() {
            sort(package, own, true);
        }
        // A test may be called `delete` and call `client.delete` of a star import.
        if imported.is_none() && (!plain || !self.taken.contains(name)) {
            for star in &self.stars {
                sort(star, name, false);
            }
        }
        // Members of flows and of what `async` gives: the file need not import them.
        if other.is_none() && !plain && self.uses("kotlinx.coroutines") {
            other = match name {
                "collect" | "collectLatest" => Some((DslRole::Call, 0)),
                "await" if self.names.contains_key("async") || self.names.contains_key("Deferred") => {
                    Some((DslRole::Call, 0))
                }
                _ => None,
            };
        }
        if let Some(receiver) = receiver.filter(|_| other.is_none()) {
            if self.stubs.contains(receiver) && !name.starts_with("with") && used.arguments.is_some() {
                return Some((DslRole::Entry, inside::REQUEST));
            }
            if self.uses("io.grpc") || !self.stubs.is_empty() {
                other = words::grpc_member(name).map(|role| (role, 0));
            }
        }
        // `GlobalContext.startKoin { }`
        if imported.is_none() && receiver.is_some_and(|r| self.names.get(r).is_some_and(|all| of_koin(all))) {
            koin = words::koin("org.koin", name, false);
        }
        let member = match receiver {
            Some(_) if name == "createClient" && used.block.is_some() && self.uses("io.ktor.server.testing") => {
                Some((DslRole::Structure, inside::CLIENT))
            }
            None | Some("this") => words::member(frame.around, name, used.block.is_some()),
            Some("incoming" | "outgoing") if matches!(name, "send" | "trySend" | "receive" | "tryReceive") => {
                (frame.around & inside::SOCKET != 0).then_some((DslRole::Call, 0))
            }
            _ => None,
        };
        // The names other types have too say what they are by what they are called on.
        let asks_koin = |r: &str| matches!(r, "getKoin" | "koin" | "KoinPlatform" | "GlobalContext");
        if matches!(name, "get" | "getOrNull" | "getAll") && !receiver.is_none_or(asks_koin) {
            koin = None;
        }
        if verb {
            // `get<Service>()` of Koin among routes, which have a block.
            if plain && koin.is_some() && (server.is_none() || used.block.is_none()) {
                return koin;
            }
            // Of a star import: a function of the file's own package goes before it.
            let route = used.block.is_some() && !(self.html && name == "head")
                || used.arguments.is_some_and(|open| self.tokens.get(open + 1).is_some_and(|t| t.kind == Kind::Quote));
            if plain && server.is_some() && (imported.is_some() || route) {
                return server;
            }
            if receiver.is_some_and(|r| matches!(r, "route" | "routing" | "routes")) && server.is_some() {
                return server;
            }
            let on_client = receiver.is_none_or(|r| {
                let lower = r.to_lowercase();
                r == "this" || self.clients.contains(r) || lower.contains("client") || lower.contains("http")
            });
            return client.filter(|_| on_client).or(member).or(koin.filter(|_| !plain));
        }
        if matches!(name, "send" | "close" | "receive") && !plain && member.is_none() {
            let session = receiver.is_some_and(|r| {
                let lower = r.to_lowercase();
                r == "call" || ["session", "socket", "outgoing"].iter().any(|word| lower.contains(word))
            });
            return other.filter(|_| session);
        }
        let other = other.filter(|_| match name {
            // A stream of Java collects too, and not in a block.
            "collect" | "collectLatest" => !plain && used.block.is_some(),
            "await" => !plain && used.block.is_none(),
            "flow" | "channelFlow" | "callbackFlow" | "launch" | "async" | "withContext" | "coroutineScope"
            | "supervisorScope" | "select" | "produce" | "actor" => used.block.is_some(),
            _ => true,
        });
        if receiver.is_some_and(|r| !asks_koin(r)) && matches!(name, "module" | "modules" | "single" | "factory") {
            return other;
        }
        // A star import is less than the block around: `status(…) { }` of StatusPages.
        if imported.is_none() { member.or(koin).or(other) } else { koin.or(other).or(member) }
    }

    /// Names that are not called: `call`, the channels of a socket, `HttpMethod.Get`, `X() bind Y::class`.
    fn uncalled(&mut self, at: usize, name: &str, receiver: Option<&str>, frame: &Frame) {
        let of_grpc = || self.names.get(name).is_some_and(|all| all.iter().any(|(p, _)| of_library(p, "io.grpc")));
        match (name, receiver) {
            _ if receiver.is_none() && self.is(at + 1, ".") && words::grpc_builder(name) && of_grpc() => {
                self.add(at, DslRole::Structure);
            }
            ("Status", None) if self.is(at + 1, ".") && of_grpc() => self.add(at, DslRole::Name),
            ("call", None | Some("this")) if self.is(at + 1, ".") || self.is(at + 1, "?.") => {
                let next = self.word(at + 2);
                let answers = ["respond", "receive"].iter().any(|word| next.starts_with(word));
                if (answers || words::OF_CALL.contains(&next)) && self.uses("io.ktor") {
                    self.add(at, DslRole::Property);
                }
            }
            ("incoming" | "outgoing", _) if frame.around & inside::SOCKET != 0 => self.add(at, DslRole::Property),
            ("pluginConfig", None) if frame.around & inside::PLUGIN != 0 => self.add(at, DslRole::Property),
            ("Get" | "Post" | "Put" | "Patch" | "Delete" | "Head" | "Options", Some("HttpMethod"))
                if self.uses("io.ktor") =>
            {
                self.add(at, DslRole::Entry);
            }
            ("bind" | "binds", None) if at > 0 && !self.tokens[at].first => {
                let infix = matches!(self.tokens[at - 1].kind, Kind::Close(_)) && !self.word(at + 1).is_empty();
                let known =
                    self.names.get(name).is_some_and(|all| of_koin(all)) || self.stars.contains(&"org.koin.dsl");
                if infix && known {
                    self.add(at, DslRole::Structure);
                }
            }
            _ => {}
        }
    }

    /// The parameters and wildcards in a piece of the path of a route.
    fn path(&mut self, piece: Range<usize>) {
        let text = &self.text[piece.clone()];
        let mut from = 0;
        while let Some(start) = text[from..].find(['{', '*']).map(|n| from + n) {
            let end = if text[start..].starts_with('{') {
                match text[start..].find('}') {
                    Some(n) if !text[start..start + n].contains('\n') => start + n + 1,
                    _ => break,
                }
            } else {
                start + 1
            };
            self.found.push((piece.start + start..piece.start + end, DslRole::Parameter));
            from = end;
        }
    }
}

impl Frame<'_> {
    /// At the first argument.
    fn fresh(self) -> Self {
        Frame { argument: 0, named: None, ..self }
    }
}
