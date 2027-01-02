//! Kotlin's calls and names in the colours IntelliJ IDEA gives them, as far as the text says what they are: without a
//! language server, and so from the first frame on. IDEA colours what a name resolves to; here that is known for
//!
//! - functions and properties of a few libraries (`api.rs`), by the imports of the file and the blocks around a place;
//! - what the file itself declares;
//! - what other files of the project declare, when the caller has read them (`outside.rs`);
//! - what the syntax says: labels, annotations, names of arguments, tests that smart casts follow from (`casts.rs`).
//!
//! A word that may be something else is left alone: `get` of a map or of another library is an ordinary function.

mod api;
mod casts;
mod imported;
mod lexical;
mod outside;
mod routes;
mod scan;
mod services;
#[cfg(test)]
mod tests;

use api::{Api, Function};
pub(crate) use lexical::kotlin_declarations;
pub use lexical::{KotlinLexeme, kotlin_lexemes};
pub use outside::{KotlinCallable, KotlinDeclared, KotlinNames, KotlinType, kotlin_declared};
pub use routes::ktor_outline;
pub(crate) use routes::unknown_path_parameters;
use scan::{Kind, Token};
pub use services::{GrpcService, grpc_services};
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// The Ktor of a project, whose functions are marked as a DSL in some versions and not in others.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KtorVersion(pub u32, pub u32, pub u32);

impl Default for KtorVersion {
    fn default() -> Self {
        KtorVersion(3, u32::MAX, 0)
    }
}

/// What a word is, by the names of IDEA's `KotlinHighlightingColors`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum KotlinRole {
    /// A call in a DSL, in the style 1 to 4 of its marker (`KOTLIN_DSL_STYLE1`).
    Dsl(u8),
    ExtensionCall,
    /// A call of a function at the top level of a file.
    PackageCall,
    /// A call of a `suspend` function (`KOTLIN_SUSPEND_FUNCTION_CALL`): plain in IDEA, here it stands out on purpose.
    SuspendCall,
    /// `T` where it is declared and in what it is declared for.
    TypeParameter,
    InstanceProperty,
    /// At the top level of a file, or an extension.
    PackageProperty,
    /// As the two above and a local variable, of a `var`.
    MutableProperty,
    MutablePackageProperty,
    MutableVariable,
    /// A constant of an enum.
    EnumEntry,
    /// A variable or property whose use relies on a smart cast.
    SmartCast,
    SmartCastProperty,
    NamedArgument,
    Label,
    Annotation,
    /// The braces of a lambda and its arrow.
    LambdaBrace,
    /// `$` and the braces of a template in a string.
    Template,
    /// `{id}`, `{name?}`, `{path...}` and `*` in the path of a route; IDEA has no colour for it.
    PathParameter,
}

const LIBRARIES: &[&str] = &["io.ktor", "org.koin", "kotlinx.coroutines", "kotlinx.html", "kotlinx.rpc"];

/// The words of a Kotlin file whose role is known, in order and apart from each other.
pub fn kotlin_paints(text: &str, ktor: KtorVersion) -> Vec<(Range<usize>, KotlinRole)> {
    kotlin_paints_with(text, ktor, &outside::NONE)
}

/// [`kotlin_paints`], with what the file sees of others.
pub fn kotlin_paints_with(text: &str, ktor: KtorVersion, names: &KotlinNames) -> Vec<(Range<usize>, KotlinRole)> {
    let tokens = scan::tokens(text);
    let mut reader = Reader::new(text, &tokens, ktor);
    reader.outside = names;
    reader.types_of_file = reader.own_types();
    reader.read();
    casts::paint(&mut reader);
    imported::paint(text, &tokens, &mut reader.found);
    // The brace that closes a lambda is found with the one that opens it.
    reader.found.sort_unstable_by_key(|(range, _)| range.start);
    reader.found.dedup_by(|next, last| next.0.start < last.0.end);
    reader.found
}

fn of_library(name: &str, library: &str) -> bool {
    name.strip_prefix(library).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// Extensions of Kotlin itself written between two values. `and`, `or`, `xor` and `shl` are members, and so plain.
const INFIX: &[&str] = &["downTo", "intersect", "step", "subtract", "to", "union", "until", "zip"];

/// Suspending members of coroutines, which a value of them has without an import of its own.
const SUSPENDING: &[&str] = &["await", "emit", "join"];

/// Functions of Kotlin itself that need no import. At the top level of a file:
const TOP_LEVEL: &[&str] = &[
    "arrayListOf",
    "arrayOf",
    "buildList",
    "buildMap",
    "buildSet",
    "buildString",
    "check",
    "checkNotNull",
    "compareBy",
    "emptyList",
    "emptyMap",
    "emptySequence",
    "emptySet",
    "error",
    "generateSequence",
    "lazy",
    "linkedMapOf",
    "listOf",
    "listOfNotNull",
    "mapOf",
    "maxOf",
    "minOf",
    "mutableListOf",
    "mutableMapOf",
    "mutableSetOf",
    "print",
    "println",
    "repeat",
    "require",
    "requireNotNull",
    "runCatching",
    "sequence",
    "sequenceOf",
    "setOf",
    "synchronized",
    "with",
];
/// Extensions whose names no usual class has as a member:
const EXTENSIONS: &[&str] = &[
    "also",
    "apply",
    "asReversed",
    "asSequence",
    "associateBy",
    "associateByTo",
    "associateWith",
    "chunked",
    "coerceAtLeast",
    "coerceAtMost",
    "coerceIn",
    "contentToString",
    "decodeToString",
    "drop",
    "dropLast",
    "elementAtOrNull",
    "encodeToByteArray",
    "filterIndexed",
    "filterKeys",
    "filterNotNull",
    "filterNotTo",
    "filterValues",
    "first",
    "firstOrNull",
    "flatten",
    "getOrElse",
    "getOrPut",
    "groupingBy",
    "ifEmpty",
    "isNotBlank",
    "isNotEmpty",
    "isNullOrBlank",
    "isNullOrEmpty",
    "joinToString",
    "last",
    "lastOrNull",
    "let",
    "lineSequence",
    "lowercase",
    "lowercaseChar",
    "mapKeys",
    "mapValues",
    "maxOrNull",
    "maxWithOrNull",
    "minOrNull",
    "minWithOrNull",
    "minusElement",
    "onEachIndexed",
    "orEmpty",
    "padEnd",
    "padStart",
    "plusElement",
    "removePrefix",
    "removeSuffix",
    "removeSurrounding",
    "replaceAfter",
    "replaceBefore",
    "replaceFirstChar",
    "singleOrNull",
    "sortedDescending",
    "sortedWith",
    "substringAfter",
    "substringAfterLast",
    "substringBefore",
    "substringBeforeLast",
    "takeIf",
    "takeLast",
    "takeUnless",
    "toBigDecimal",
    "toBigInteger",
    "toBooleanStrict",
    "toBooleanStrictOrNull",
    "toDoubleOrNull",
    "toFloatOrNull",
    "toIntArray",
    "toIntOrNull",
    "toLongOrNull",
    "toMutableList",
    "toMutableMap",
    "toMutableSet",
    "toRegex",
    "toSet",
    "toSortedSet",
    "toTypedArray",
    "trimEnd",
    "trimIndent",
    "trimMargin",
    "trimStart",
    "uppercase",
    "uppercaseChar",
    "windowed",
    "withIndex",
    "zipWithNext",
];

/// Extensions of collections, sequences and flows, which other classes have as well: known with a block behind them.
const WITH_BLOCK: &[&str] = &[
    "all",
    "any",
    "associate",
    "associateBy",
    "associateWith",
    "distinctBy",
    "dropWhile",
    "filter",
    "filterIsInstance",
    "filterNot",
    "first",
    "firstOrNull",
    "flatMap",
    "fold",
    "forEach",
    "forEachIndexed",
    "groupBy",
    "indexOfFirst",
    "last",
    "lastOrNull",
    "map",
    "mapIndexed",
    "mapNotNull",
    "mapTo",
    "maxByOrNull",
    "minByOrNull",
    "none",
    "onEach",
    "partition",
    "run",
    "single",
    "singleOrNull",
    "sortedBy",
    "sortedByDescending",
    "sumOf",
    "takeWhile",
    "use",
];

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

/// A name a block, a class or a file declares.
#[derive(Clone, Copy, PartialEq)]
enum Declared {
    Value,
    Mutable,
    /// Declared more than once in one place, or computed: what it is can't be told.
    Unclear,
}

type Names<'t> = HashMap<&'t str, Declared>;

/// A bracket around the place.
#[derive(Clone, Default)]
struct Frame<'t> {
    bracket: u8,
    /// The class that is the receiver in a block.
    receiver: Option<&'static str>,
    /// How many arguments stand before, and the name of this one.
    argument: usize,
    named: Option<&'t str>,
    /// The first argument is a path of a route.
    path: bool,
    lambda: bool,
    /// The parameters and variables of a block.
    locals: Names<'t>,
    /// The body of a class, with its properties.
    class: Option<usize>,
}

/// A function that the file declares.
#[derive(Clone, Copy, Default)]
struct Own {
    member: bool,
    suspends: bool,
    extension: bool,
    infix: bool,
    style: u8,
}

/// What a called name is.
#[derive(Clone, Copy)]
struct Called {
    role: Option<KotlinRole>,
    /// The package, for a function of a library.
    package: &'static str,
    /// The receiver of its block.
    block: Option<&'static str>,
}

struct Reader<'t> {
    text: &'t str,
    tokens: &'t [Token],
    api: &'static Api,
    /// What is imported from the libraries, by the name the file uses: the packages and the name there.
    names: HashMap<&'t str, Vec<(&'t str, &'t str)>>,
    stars: Vec<&'t str>,
    /// Names that other imports take.
    taken: HashSet<&'t str>,
    /// The functions of the file; `None` for a name of several kinds.
    own: HashMap<&'t str, Option<Own>>,
    /// The properties at its top level, and those of classes by the place of their bodies.
    top: Names<'t>,
    classes: HashMap<usize, Names<'t>>,
    /// The bodies of its classes by name; `None` for a name of several.
    bodies: HashMap<&'t str, Option<usize>>,
    /// The types of the parameters of the function being read.
    types: HashMap<&'t str, &'t str>,
    /// Values known to be HTTP clients.
    clients: HashSet<&'t str>,
    /// The classes of the file, and what it sees of other files.
    types_of_file: HashMap<String, KotlinType>,
    outside: &'t KotlinNames,
    /// The places of the constants that its enums declare.
    entries: HashSet<usize>,
    found: Vec<(Range<usize>, KotlinRole)>,
    /// The calls of Ktor's routing DSL.
    declared: Vec<routes::Declared<'t>>,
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

fn declare<'t>(names: &mut Names<'t>, name: &'t str, mutable: bool) {
    let kind = if mutable { Declared::Mutable } else { Declared::Value };
    if !name.is_empty() {
        names.entry(name).and_modify(|known| *known = Declared::Unclear).or_insert(kind);
    }
}

/// The packages Ktor 1 had at its top are those of the server now.
fn modern(package: &str) -> std::borrow::Cow<'_, str> {
    const MOVED: &[&str] = &["application", "auth", "http.content", "request", "response", "routing", "sessions"];
    match package.strip_prefix("io.ktor.") {
        Some(rest) if MOVED.contains(&rest) => format!("io.ktor.server.{rest}").into(),
        _ => package.into(),
    }
}

impl<'t> Reader<'t> {
    fn new(text: &'t str, tokens: &'t [Token], ktor: KtorVersion) -> Self {
        let mut reader = Reader {
            text,
            tokens,
            api: Api::of(ktor),
            names: HashMap::new(),
            stars: Vec::new(),
            taken: HashSet::new(),
            own: HashMap::new(),
            top: HashMap::new(),
            classes: HashMap::new(),
            bodies: HashMap::new(),
            types: HashMap::new(),
            clients: HashSet::new(),
            types_of_file: HashMap::new(),
            outside: &outside::NONE,
            entries: HashSet::new(),
            found: Vec::new(),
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

    /// The imports, and what the file declares at its top level and in its classes.
    fn look_around(&mut self) {
        // The bodies of classes around the place, by where they end; `None` is that of a function or a block.
        let mut around: Vec<(usize, Option<usize>)> = Vec::new();
        // The body that the class being read will have, with the properties of its constructor.
        let mut bodies: HashMap<usize, Names<'t>> = HashMap::new();
        let mut at = 0;
        while at < self.tokens.len() {
            let token = &self.tokens[at];
            while around.last().is_some_and(|(end, _)| *end <= at) {
                around.pop();
            }
            if let Kind::Open(_) = token.kind {
                let class = bodies.remove(&at).map(|names| {
                    self.classes.insert(at, names);
                    at
                });
                around.push((token.pair.unwrap_or(self.tokens.len()), class));
            }
            match self.word(at) {
                "import" if token.first || self.is(at.wrapping_sub(1), ";") => at = self.import(at),
                "fun" => {
                    let member = around.last().is_some_and(|(_, class)| class.is_some());
                    if around.is_empty() || member {
                        self.declares_function(at, member);
                    }
                }
                word @ ("val" | "var") => {
                    let name = self.declared_name(at + 1);
                    let names = match around.last() {
                        None => Some(&mut self.top),
                        Some((_, Some(class))) => self.classes.get_mut(class),
                        Some((_, None)) => None,
                    };
                    if let (Some(names), Some(name)) = (names, name) {
                        declare(names, name, word == "var");
                    }
                }
                "class" | "object" | "interface" if !self.is(at.wrapping_sub(1), "::") => {
                    if let Some((body, names)) = self.body(at) {
                        bodies.insert(body, names);
                        if self.word(at.wrapping_sub(1)) == "enum"
                            && let Some(close) = self.tokens[body].pair
                        {
                            self.entries.extend(self.entries(body, close).0);
                        }
                        self.bodies.entry(self.word(at + 1)).and_modify(|known| *known = None).or_insert(Some(body));
                    }
                }
                "HttpClient" if self.is(at.wrapping_sub(1), ":") || self.is(at.wrapping_sub(1), "=") => {
                    self.clients.insert(self.word(at.wrapping_sub(2)));
                }
                _ => {}
            }
            at += 1;
        }
    }

    /// The name that `val` declares, without a receiver: those of extensions say nothing without one.
    fn declared_name(&self, mut at: usize) -> Option<&'t str> {
        if self.is(at, "<") {
            return None;
        }
        if self.opens(at, b'(') {
            return None;
        }
        let name = self.word(at);
        at += 1;
        (!name.is_empty() && !self.is(at, ".") && !self.is(at, "<") && !self.is(at, "?.")).then_some(name)
    }

    /// The body of the class whose keyword is at `at`, and the properties its constructor declares.
    fn body(&self, at: usize) -> Option<(usize, Names<'t>)> {
        let mut names = HashMap::new();
        let mut next = at + 1;
        let mut constructor = false;
        loop {
            let token = self.tokens.get(next)?;
            match token.kind {
                Kind::Open(b'{') => return Some((next, names)),
                Kind::Open(bracket) => {
                    let close = token.pair?;
                    // The first parentheses, unless they are the arguments of a supertype.
                    if bracket == b'(' && !std::mem::replace(&mut constructor, true) {
                        for own in next..close {
                            if matches!(self.word(own), "val" | "var") {
                                declare(&mut names, self.word(own + 1), self.word(own) == "var");
                            }
                        }
                    }
                    next = close;
                }
                Kind::Close(_) => return None,
                // `<T : Any>` has no supertypes.
                Kind::Symbol if self.is(next, "<") => {
                    next = self.type_arguments(next).unwrap_or(next + 1);
                    continue;
                }
                Kind::Symbol if self.is(next, ":") => constructor = true,
                Kind::Symbol if self.is(next, "=") => return None,
                Kind::Word if matches!(self.word(next), "fun" | "val" | "var" | "class" | "interface" | "import") => {
                    return None;
                }
                _ => {}
            }
            next += 1;
        }
    }

    /// Keeps what the function whose `fun` is at `at` is.
    fn declares_function(&mut self, at: usize, member: bool) {
        let (receiver, name) = self.function(at);
        let suspends = (at.saturating_sub(5)..at).any(|n| self.word(n) == "suspend" && !self.tokens[at].first)
            || self.word(at.wrapping_sub(1)) == "suspend";
        let mut style = 0;
        // `build: Route.() -> Unit`, which goes before the receiver.
        if self.opens(name + 1, b'(')
            && let Some(close) = self.tokens[name + 1].pair
        {
            for n in name + 2..close {
                if self.is(n + 1, ".") && self.opens(n + 2, b'(') && style == 0 {
                    style = self.library_class(self.word(n)).map_or(0, |class| self.api.style(class));
                }
            }
        }
        if style == 0 {
            style = receiver.and_then(|ty| self.library_class(ty)).map_or(0, |class| self.api.style(class));
        }
        let infix = (at.saturating_sub(5)..at).any(|n| self.word(n) == "infix");
        let own = Own { member, suspends, extension: receiver.is_some(), infix, style };
        let same = |known: &Own| {
            (known.member, known.suspends, known.extension, known.infix, known.style)
                == (own.member, own.suspends, own.extension, own.infix, own.style)
        };
        let name = self.word(name);
        if !name.is_empty() {
            self.own.entry(name).and_modify(|known| *known = known.filter(same)).or_insert(Some(own));
        }
    }

    /// The class of a library that the file knows as `name`.
    fn library_class(&self, name: &str) -> Option<&'static str> {
        let imported = self.names.contains_key(name) || !self.taken.contains(name) && !self.stars.is_empty();
        self.api.class(name).filter(|_| imported)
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
            if LIBRARIES.iter().any(|library| of_library(full, library)) && !self.stars.contains(&full) {
                self.stars.push(full);
            }
            return end - 1;
        }
        let used = self.word(end - 1);
        match full.rsplit_once('.') {
            Some((package, name)) if LIBRARIES.iter().any(|library| of_library(package, library)) => {
                let known = self.names.entry(used).or_default();
                if !known.contains(&(package, name)) {
                    known.push((package, name));
                }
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
                // `listOf<Int>(3)`
                Kind::Symbol if at != dot && self.is(before, ">") => {
                    let mut depth = 0;
                    let open = (before.saturating_sub(40)..=before).rev().find(|n| {
                        depth += i32::from(self.is(*n, ">")) - i32::from(self.is(*n, "<"));
                        depth == 0
                    });
                    match open {
                        Some(open) => at = open,
                        None => break,
                    }
                }
                _ => break,
            }
        }
        ""
    }

    fn read(&mut self) {
        let mut frames = vec![Frame::default()];
        // What the brackets ahead will be.
        let mut ahead: HashMap<usize, Frame<'t>> = HashMap::new();
        // The receiver and the parameters of the function being declared, and how deep its body is.
        let mut body: Option<(usize, Option<&'static str>, Names<'t>)> = None;
        let mut at = 0;
        while at < self.tokens.len() {
            let token = &self.tokens[at];
            let depth = frames.len();
            let frame = frames.last_mut().expect("the outermost one stays");
            match token.kind {
                Kind::Open(bracket) => {
                    if bracket == scan::TEMPLATE {
                        self.add(at, KotlinRole::Template);
                        if let Some(close) = token.pair {
                            self.add(close, KotlinRole::Template);
                        }
                    }
                    let mut own = ahead.remove(&at).unwrap_or_default();
                    own.bracket = bracket;
                    if bracket == b'{' {
                        if self.classes.contains_key(&at) {
                            own.class = Some(at);
                        }
                        // `= { x -> }`, `f({ })`, `listOf({ })`; a function's body does not follow `=`.
                        let value = at > 0 && ["=", ",", "?:"].iter().any(|s| self.is(at - 1, s))
                            || at > 0 && self.opens(at - 1, b'(');
                        // `class A : Base() {` opens the body of the class.
                        own.lambda = (own.lambda || value) && own.class.is_none();
                        if own.lambda {
                            self.lambda(at, &mut own);
                        }
                        if let Some((_, receiver, names)) = body.take_if(|(d, ..)| *d == depth && !own.lambda) {
                            own.receiver = own.receiver.or(receiver);
                            own.locals.extend(names);
                        }
                    }
                    frames.push(own);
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
                Kind::Symbol if frame.bracket == b'(' && self.is(at, ",") => {
                    frame.argument += 1;
                    frame.named = None;
                }
                Kind::Symbol if self.is(at, "@") => self.label(at),
                Kind::Template => {
                    let start = token.range.start;
                    let name = &self.text[start + 1..token.range.end];
                    self.found.push((start..start + 1, KotlinRole::Template));
                    // `$$name` of a string with more of them has no name here.
                    if let Some(role) = self.property(name, None, &frames) {
                        self.found.push((start + 1..token.range.end, role));
                    }
                }
                Kind::Text if frame.path => {
                    let first = match frame.named {
                        Some(name) => matches!(name, "path" | "remotePath"),
                        None => frame.argument == 0,
                    };
                    if first {
                        self.path(token.range.clone());
                    }
                }
                Kind::Word => match self.word(at) {
                    "import" | "package" if token.first => {
                        while self.tokens.get(at + 1).is_some_and(|t| !t.first) {
                            at += 1;
                        }
                    }
                    "fun" => {
                        if self.is(at + 1, "<") {
                            self.type_parameters(at + 1);
                        }
                        let (receiver, name) = self.function(at);
                        let class = receiver.and_then(|ty| self.library_class(ty));
                        // A function in another one sees the parameters of that as well.
                        if frame.bracket == 0 || frame.class.is_some() {
                            self.types.clear();
                        }
                        body = Some((depth, class, self.parameters(name + 1)));
                        self.take_types(name + 1);
                        // An anonymous function has no name to pass over.
                        at = if self.word(name).is_empty() { name - 1 } else { name };
                    }
                    word @ ("val" | "var") => {
                        body.take_if(|(d, ..)| *d == depth);
                        if self.is(at + 1, "<") {
                            self.type_parameters(at + 1);
                        }
                        at = self.declaration(at, word == "var", &mut frames);
                    }
                    "class" | "interface" | "object" | "typealias" => {
                        body.take_if(|(d, ..)| *d == depth);
                        if self.is(at + 2, "<") && !self.word(at + 1).is_empty() {
                            self.type_parameters(at + 2);
                        }
                        // Its name is no call, though parentheses and a block may follow.
                        at += usize::from(!self.word(at + 1).is_empty());
                    }
                    _ if self.entries.contains(&at) => self.add(at, KotlinRole::EnumEntry),
                    name if KEYWORDS.contains(&name) => {}
                    name => self.name(at, name, &mut frames, &mut ahead),
                },
                _ => {}
            }
            at += 1;
        }
    }

    /// The parameters of the function whose parentheses open at `open`.
    fn parameters(&self, open: usize) -> Names<'t> {
        let mut names = HashMap::new();
        let close = self.tokens.get(open).filter(|t| t.kind == Kind::Open(b'(')).and_then(|t| t.pair);
        let mut at = open + 1;
        while close.is_some_and(|close| at < close) {
            if self.is(at + 1, ":") {
                declare(&mut names, self.word(at), false);
            }
            // Past default values and function types.
            at = self.tokens[at].pair.filter(|pair| *pair > at).unwrap_or(at) + 1;
        }
        names
    }

    /// Keeps the types of the parameters in the parentheses that open at `open`.
    fn take_types(&mut self, open: usize) {
        let Some(close) = self.tokens.get(open).filter(|t| t.kind == Kind::Open(b'(')).and_then(|t| t.pair) else {
            return;
        };
        for at in open + 1..close {
            if self.is(at + 1, ":") && !self.word(at).is_empty() && !self.is(at + 3, ".") {
                self.types.insert(self.word(at), self.word(at + 2));
            }
        }
    }

    /// What `name` is in the class of the file that the parameter before the dot at `dot` has as its type.
    fn of_parameter(&self, name: &str, dot: usize) -> Option<KotlinRole> {
        let at =
            dot.checked_sub(1).filter(|at| !self.is(at.wrapping_sub(1), ".") && !self.is(at.wrapping_sub(1), "?."))?;
        let ty = self.types.get(self.word(at))?;
        if !self.bodies.contains_key(ty) {
            let mutable = *self.outside.types.get(*ty)?.properties.get(name)?;
            return Some(if mutable { KotlinRole::MutableProperty } else { KotlinRole::InstanceProperty });
        }
        let body = (*self.bodies.get(ty)?)?;
        match self.classes.get(&body)?.get(name)? {
            Declared::Value => Some(KotlinRole::InstanceProperty),
            Declared::Mutable => Some(KotlinRole::MutableProperty),
            Declared::Unclear => None,
        }
    }

    /// A class of the file or of another one it sees.
    fn type_of(&self, name: &str) -> Option<&KotlinType> {
        self.types_of_file.get(name).or_else(|| self.outside.types.get(name))
    }

    /// Whether `name` is a constant of an enum: behind the name of the enum, imported by itself or in its body.
    fn is_entry(&self, name: &str, before: usize, frames: &[Frame]) -> bool {
        if !self.is(before, ".") {
            let shadowed = frames.iter().any(|f| f.locals.contains_key(name));
            return !shadowed && self.outside.entries.contains(name) && !self.top.contains_key(name);
        }
        let ty = self.word(before.wrapping_sub(1));
        !frames.iter().any(|f| f.locals.contains_key(ty))
            && self.type_of(ty).is_some_and(|ty| ty.entries.iter().any(|entry| entry == name))
    }

    /// Reads what `val` or `var` declares; the place of the name.
    fn declaration(&mut self, at: usize, mutable: bool, frames: &mut [Frame<'t>]) -> usize {
        let Some(name) = self.declared_name(at + 1) else { return at };
        let frame = frames.last_mut().expect("the outermost one stays");
        let role = match (frame.bracket, frame.class) {
            (0, _) if mutable => KotlinRole::MutablePackageProperty,
            (0, _) => KotlinRole::PackageProperty,
            (_, Some(_)) if mutable => KotlinRole::MutableProperty,
            (_, Some(_)) => KotlinRole::InstanceProperty,
            // `when (val a = …)` declares a variable, which is plain.
            (b'(', _) if !self.is(at + 2, ":") => return at + 1,
            (b'(', _) if mutable => KotlinRole::MutableProperty,
            (b'(', _) => KotlinRole::InstanceProperty,
            _ => {
                declare(&mut frame.locals, name, mutable);
                if mutable {
                    self.add(at + 1, KotlinRole::MutableVariable);
                }
                return at + 1;
            }
        };
        self.add(at + 1, role);
        at + 1
    }

    /// The braces, the arrow and the parameters of the lambda that opens at `open`.
    fn lambda(&mut self, open: usize, own: &mut Frame<'t>) {
        self.add(open, KotlinRole::LambdaBrace);
        if let Some(close) = self.tokens[open].pair {
            self.add(close, KotlinRole::LambdaBrace);
        }
        // `a, (b, c): Pair<X, Y> ->`
        let mut arrow = None;
        let mut names = Vec::new();
        let mut ty = false;
        for at in open + 1..self.tokens.len().min(open + 60) {
            match self.tokens[at].kind {
                Kind::Word if self.tokens[at].first && at > open + 1 => break,
                Kind::Word => {
                    if !std::mem::replace(&mut ty, false) {
                        names.push(self.word(at));
                    }
                }
                Kind::Open(b'(') | Kind::Close(b')') => {}
                Kind::Symbol => match &self.text[self.tokens[at].range.clone()] {
                    "->" => {
                        arrow = Some(at);
                        break;
                    }
                    ":" | "." | "<" => ty = true,
                    "," | ">" | "?" | "*" => {}
                    _ => break,
                },
                _ => break,
            }
        }
        if let Some(arrow) = arrow {
            self.add(arrow, KotlinRole::LambdaBrace);
            names.into_iter().for_each(|name| declare(&mut own.locals, name, false));
        }
    }

    /// `return@launch`, `this@Shop` and `outer@ for`; `@Single`.
    fn label(&mut self, at: usize) {
        let touches = |a: usize, b: usize| self.tokens[a].range.end == self.tokens[b].range.start;
        let (before, after) = (at.checked_sub(1).filter(|b| touches(*b, at)), at + 1);
        let names = !self.word(after).is_empty() && touches(at, after);
        match before.map(|b| (b, self.word(b))) {
            Some((_, "return" | "this" | "super" | "break" | "continue")) if names => {
                self.found.push((self.tokens[at].range.start..self.tokens[after].range.end, KotlinRole::Label));
            }
            Some((b, word)) if !word.is_empty() && !names => {
                self.found.push((self.tokens[b].range.start..self.tokens[at].range.end, KotlinRole::Label));
            }
            _ => {}
        }
    }

    fn add(&mut self, at: usize, role: KotlinRole) {
        self.found.push((self.tokens[at].range.clone(), role));
    }

    fn name(&mut self, at: usize, name: &'t str, frames: &mut [Frame<'t>], ahead: &mut HashMap<usize, Frame<'t>>) {
        let before = at.wrapping_sub(1);
        if self.is(before, "@") || self.is(before, ":") && self.is(at.wrapping_sub(3), "@") {
            return self.annotation(at, before, name, ahead);
        }
        // `::println`, a reference to a function without a receiver.
        if self.is(before, "::") && before > 0 {
            let alone =
                !matches!(self.tokens[before - 1].kind, Kind::Word | Kind::Close(_)) && !self.is(before - 1, "?");
            let call = alone.then(|| self.call(name, None, &Use::default(), frames)).flatten();
            if let Some(role @ (KotlinRole::PackageCall | KotlinRole::ExtensionCall)) = call.and_then(|c| c.role) {
                self.add(at, role);
            }
            return;
        }
        // The name of a label, a type or a parameter that is declared.
        if self.is(at + 1, "@") && self.tokens[at].range.end == self.tokens[at + 1].range.start
            || self.is(before, ":")
            || self.is(at + 1, ":")
        {
            return;
        }
        let frame = frames.last_mut().expect("the outermost one stays");
        if frame.bracket == b'(' && self.is(at + 1, "=") && (self.is(before, ",") || self.opens(before, b'(')) {
            frame.named = Some(name);
            // With the sign, as IDEA's `KtValueArgumentName` has it.
            let range = self.tokens[at].range.start..self.tokens[at + 1].range.end;
            return self.found.push((range, KotlinRole::NamedArgument));
        }
        if self.is_entry(name, before, frames) && !self.opens(at + 1, b'(') {
            return self.add(at, KotlinRole::EnumEntry);
        }
        let after_dot = self.is(before, ".") || self.is(before, "?.");
        let receiver = after_dot.then(|| self.receiver(before));
        if !after_dot && let Some(role) = self.infix(at, name) {
            if let Some(role) = role {
                self.add(at, role);
            }
            return;
        }
        let Some(used) = self.called(at) else {
            let of_parameter = || self.of_parameter(name, before).filter(|_| after_dot);
            if let Some(role) = self.property(name, receiver, frames).or_else(of_parameter) {
                self.add(at, role);
            }
            return;
        };
        // `val size: Int get() = 1` declares an accessor.
        if matches!(name, "get" | "set") && !after_dot && self.accessor(&used) {
            return;
        }
        let call = self.call(name, receiver, &used, frames);
        if let Some(role) = call.and_then(|c| c.role) {
            self.add(at, role);
        }
        let package = call.map_or("", |c| c.package);
        if routes::declares(package, name) {
            self.declared.push(routes::Declared { at, name, arguments: used.arguments, block: used.block });
        }
        if let Some(open) = used.arguments {
            ahead.insert(open, Frame { path: routes::has_path(package, name), ..Frame::default() });
        }
        if let Some(block) = used.block {
            let mut receiver = call.and_then(|c| c.block);
            if name == "install" {
                receiver = used.arguments.and_then(|open| self.configures(open));
            }
            ahead.insert(block, Frame { lambda: true, receiver, ..Frame::default() });
        }
    }

    /// What `name` at `at` is between two values, `"a" to 1`; `None` when it does not stand there or isn't known.
    fn infix(&self, at: usize, name: &str) -> Option<Option<KotlinRole>> {
        let before = at.checked_sub(1).filter(|_| !self.tokens[at].first)?;
        let value = |token: &Token| matches!(token.kind, Kind::Word | Kind::Number | Kind::Quote);
        let left = value(&self.tokens[before]) || matches!(self.tokens[before].kind, Kind::Close(_));
        let right = self.tokens.get(at + 1).is_some_and(|t| value(t) || matches!(t.kind, Kind::Open(b'(' | b'{')));
        let word = self.word(before);
        // `if (a) zip(b)`: parentheses behind a keyword are no value.
        let condition = self.tokens[before].pair.filter(|_| self.tokens[before].kind == Kind::Close(b')'));
        let condition = condition.is_some_and(|open| matches!(self.word(open.wrapping_sub(1)), "if" | "while" | "for"));
        let keyword = KEYWORDS.contains(&word) && !matches!(word, "this" | "true" | "false" | "null");
        if !left || !right || keyword || condition {
            return None;
        }
        if let Some(Some(own)) = self.own.get(name).filter(|own| own.is_some_and(|own| own.infix)) {
            return Some(own.extension.then_some(KotlinRole::ExtensionCall));
        }
        if let Some(own) = self.outside.functions.get(name).filter(|own| own.infix) {
            return Some(own.extension.then_some(KotlinRole::ExtensionCall));
        }
        let library = self.names.get(name).into_iter().flatten().find_map(|(package, own)| {
            self.api.functions(own).iter().find(|f| f.package == modern(package) && f.extension)
        });
        if let Some(found) = library {
            return Some(Some(if found.style > 0 { KotlinRole::Dsl(found.style) } else { KotlinRole::ExtensionCall }));
        }
        (INFIX.contains(&name) && !self.taken.contains(name)).then_some(Some(KotlinRole::ExtensionCall))
    }

    /// Paints the type parameters that open at `open` there and in the declaration they belong to.
    fn type_parameters(&mut self, open: usize) {
        let Some(behind) = self.type_arguments(open) else { return };
        let mut names = Vec::new();
        // The name follows the bracket or a comma, behind modifiers and annotations.
        let (mut depth, mut expected) = (0, false);
        for at in open..behind {
            match self.word(at) {
                "" => match &self.text[self.tokens[at].range.clone()] {
                    "<" | "(" => {
                        depth += 1;
                        expected = depth == 1;
                    }
                    ">" | ")" => depth -= 1,
                    "," => expected = depth == 1,
                    _ => {}
                },
                "in" | "out" | "reified" => {}
                name if expected && !self.is(at - 1, "@") => {
                    names.push(name);
                    expected = false;
                }
                _ => {}
            }
        }
        // To the end of the body, or of a declaration without one: where the next one starts.
        let mut at = open;
        let mut end = self.tokens.len();
        while let Some(token) = self.tokens.get(at) {
            let starts = || {
                matches!(
                    self.word(at),
                    "class"
                        | "interface"
                        | "object"
                        | "fun"
                        | "val"
                        | "var"
                        | "typealias"
                        | "import"
                        | "private"
                        | "public"
                        | "internal"
                        | "protected"
                        | "override"
                        | "suspend"
                        | "inline"
                        | "open"
                        | "abstract"
                        | "data"
                        | "sealed"
                        | "operator"
                        | "companion"
                        | "init"
                ) || self.is(at, "@")
            };
            match token.kind {
                Kind::Close(_) => end = at,
                Kind::Open(bracket) => match token.pair {
                    Some(pair) if bracket == b'{' && !self.is(at.wrapping_sub(1), "=") => end = pair,
                    Some(pair) => at = pair,
                    None => {}
                },
                _ if at > behind && token.first && starts() => end = at,
                _ => {}
            }
            if end < self.tokens.len() {
                break;
            }
            at += 1;
        }
        for at in open..end {
            if names.contains(&self.word(at)) && !self.is(at.wrapping_sub(1), ".") {
                self.add(at, KotlinRole::TypeParameter);
            }
        }
    }

    /// What the block behind `install(X)` has as its receiver.
    fn configures(&self, open: usize) -> Option<&'static str> {
        let name = self.word(self.tokens[open].pair?.wrapping_sub(1));
        let imported = self.names.get(name).into_iter().flatten().map(|(package, name)| (*package, *name));
        let found = imported.chain(self.stars.iter().map(|star| (*star, name)));
        let of = |(package, name): (&str, &str)| {
            let mut all = self.api.properties(name).iter().filter(|p| p.owner.is_empty() && !p.configures.is_empty());
            all.find(|p| p.package == modern(package)).map(|p| p.configures)
        };
        found.into_iter().find_map(of)
    }

    fn annotation(&mut self, at: usize, before: usize, name: &str, ahead: &mut HashMap<usize, Frame<'t>>) {
        let label = self.is(before, "@") && before > 0 && {
            self.tokens[before - 1].range.end == self.tokens[before].range.start && !self.word(before - 1).is_empty()
        };
        if label || self.is(at + 1, ":") {
            return;
        }
        // `@a.b.Name`
        let mut last = at;
        while self.is(last + 1, ".") && !self.word(last + 2).is_empty() {
            last += 2;
        }
        // With the sign and `file:`.
        let start = if self.is(before, "@") { before } else { at - 3 };
        self.found.push((self.tokens[start].range.start..self.tokens[last].range.end, KotlinRole::Annotation));
        let of_ktor = self.names.get(name).into_iter().flatten().any(|(package, _)| *package == "io.ktor.resources")
            || self.stars.contains(&"io.ktor.resources") && !self.taken.contains(name);
        if name == "Resource" && of_ktor {
            ahead.insert(at + 1, Frame { path: true, ..Frame::default() });
        }
    }

    /// `get()` followed by what makes it the accessor of a property.
    fn accessor(&self, used: &Use) -> bool {
        let Some(open) = used.arguments else { return false };
        let Some(close) = self.tokens[open].pair else { return false };
        let body = self.is(close + 1, "=") || self.is(close + 1, ":") || self.opens(close + 1, b'{');
        close <= open + 2 && !used.typed && body
    }

    /// What the name of a call is.
    fn call(&self, name: &str, receiver: Option<&str>, used: &Use, frames: &[Frame]) -> Option<Called> {
        let plain = matches!(receiver, None | Some("this"));
        // A parameter or a variable that holds a function.
        if plain && frames.iter().any(|f| f.locals.contains_key(name)) {
            return None;
        }
        let of = |f: &Function| Called {
            role: match f {
                Function { style: 1.., .. } => Some(KotlinRole::Dsl(f.style)),
                Function { suspends: true, .. } => Some(KotlinRole::SuspendCall),
                Function { extension: true, .. } => Some(KotlinRole::ExtensionCall),
                Function { owner: "", .. } => Some(KotlinRole::PackageCall),
                _ => None,
            },
            package: f.package,
            block: self.api.class(f.block).or((!f.block.is_empty()).then_some(f.block)),
        };
        // A member of the receivers around, the closest first.
        if plain {
            for class in frames.iter().rev().filter_map(|f| f.receiver) {
                let member = |f: &&Function| !f.owner.is_empty() && self.api.is_a(class, f.owner);
                if let Some(found) = self.api.functions(name).iter().find(member) {
                    return Some(of(found));
                }
            }
        }
        let imported = self.names.get(name);
        let fits = |f: &&Function| f.owner.is_empty() && self.fits(name, f, receiver, used);
        let named = imported.into_iter().flatten().flat_map(|(package, own)| {
            let package = modern(package).into_owned();
            self.api.functions(own).iter().filter(move |f| f.package == package).filter(fits)
        });
        let mut named: Vec<&Function> = named.collect();
        // `launch { }` among scopes is the extension, not the one with a context parameter.
        named.sort_by_key(|f| !f.extension);
        // `get<Service>()` of Koin next to the `get("/") { }` of routes.
        let blocks = |f: &&&Function| !f.block.is_empty();
        let best = named.iter().find(|f| blocks(f) == used.block.is_some()).or(named.first());
        if let Some(found) = best {
            return Some(of(found));
        }
        let taken = self.taken.contains(name) || imported.is_some();
        if let Some(own) = self.own.get(name).filter(|own| plain || own.is_some_and(|o| o.extension)) {
            let own = (*own)?;
            let role = match own {
                Own { style: 1.., .. } => Some(KotlinRole::Dsl(own.style)),
                Own { suspends: true, .. } => Some(KotlinRole::SuspendCall),
                Own { extension: true, .. } => Some(KotlinRole::ExtensionCall),
                Own { member: false, .. } => Some(KotlinRole::PackageCall),
                _ => None,
            };
            return Some(Called { role, package: "", block: None });
        }
        if let Some(own) = self.outside.functions.get(name).filter(|own| plain || own.extension) {
            let role = match own.scope.as_deref().map_or(0, |class| self.api.style(class)) {
                style @ 1.. => KotlinRole::Dsl(style),
                _ if own.suspends => KotlinRole::SuspendCall,
                _ if own.extension => KotlinRole::ExtensionCall,
                _ => KotlinRole::PackageCall,
            };
            return Some(Called { role: Some(role), package: "", block: None });
        }
        if taken {
            return None;
        }
        // A function of the file's own package goes before one of a star import: a route has a path or a block.
        let routed = used.block.is_some()
            || used.arguments.is_some_and(|open| self.tokens.get(open + 1).is_some_and(|t| t.kind == Kind::Quote));
        let starred = self.stars.iter().flat_map(|star| {
            let package = modern(star).into_owned();
            self.api.functions(name).iter().filter(move |f| f.package == package).filter(fits)
        });
        let html = self.stars.contains(&"kotlinx.html");
        let in_html = frames.iter().any(|f| f.receiver.is_some_and(|class| self.api.is_a(class, "Tag")));
        let mut starred: Vec<&Function> = starred
            .filter(|_| routed || !is_verb(name) || !plain)
            // `config.property(…)` is a member, `application.property(…)` may not be.
            .filter(|f| {
                let class = f.receiver.to_lowercase();
                plain || f.style == 0 || receiver.is_some_and(|r| class.contains(&r.to_lowercase()) && !r.is_empty())
            })
            // Tags share names with the functions of routes: `head`, `header`, `form`.
            .filter(|f| !html || in_html == (f.package == "kotlinx.html") || !f.package.contains("server.routing"))
            .collect();
        starred.sort_by_key(|f| (in_html && f.package != "kotlinx.html", !f.extension));
        if let Some(found) = starred.iter().find(|f| blocks(f) == used.block.is_some()).or(starred.first()) {
            return Some(of(found));
        }
        let known = |role| Some(Called { role: Some(role), package: "", block: None });
        if receiver.is_none() && TOP_LEVEL.contains(&name) {
            return known(KotlinRole::PackageCall);
        }
        let coroutines = || {
            let of = |package: &str| of_library(package, "kotlinx.coroutines");
            self.stars.iter().any(|star| of(star)) || self.names.values().flatten().any(|(package, _)| of(package))
        };
        // Lists of strings are joined too.
        let of_job = || receiver.is_some_and(|r| name != "join" || r.to_lowercase().ends_with("job") || r == "launch");
        if SUSPENDING.contains(&name) && of_job() && used.arguments.is_some() && coroutines() {
            return known(KotlinRole::SuspendCall);
        }
        let block = used.block.is_some() && used.arguments.is_none() && WITH_BLOCK.contains(&name);
        let of_collection = matches!(name, "plus" | "minus")
            && receiver
                .is_some_and(|r| matches!(r, "listOf" | "setOf" | "mapOf" | "emptyList" | "emptySet" | "emptyMap"));
        // `getString().toInt()`: that of a number is a member.
        let of_string = matches!(name, "toInt" | "toLong" | "toDouble" | "toBoolean" | "trim" | "lowercase")
            && receiver.is_some_and(|r| r.ends_with("String") || r.ends_with("Text"));
        if receiver.is_some() && (EXTENSIONS.contains(&name) || block || of_string || of_collection) {
            return known(KotlinRole::ExtensionCall);
        }
        None
    }

    /// Whether a function of a library can be the one called on `receiver`. Names that maps, streams and files have as
    /// well say what they are by what they are called on.
    fn fits(&self, name: &str, function: &Function, receiver: Option<&str>, used: &Use) -> bool {
        let plain = matches!(receiver, None | Some("this"));
        let on = |words: &[&str]| {
            receiver.is_some_and(|r| {
                let lower = r.to_lowercase();
                words.iter().any(|word| lower.contains(word))
            })
        };
        let package = function.package;
        if !plain && !function.extension {
            return false;
        }
        if is_verb(name) || matches!(name, "getAll" | "getOrNull") {
            return match package {
                _ if package.starts_with("io.ktor.client") => {
                    plain || on(&["client", "http"]) || receiver.is_some_and(|r| self.clients.contains(r))
                }
                _ if package.starts_with("io.ktor.server.sessions") => on(&["sessions"]),
                _ if package.starts_with("io.ktor.server") => plain || on(&["route", "routing"]),
                _ => plain,
            };
        }
        match name {
            "send" | "close" => plain || on(&["session", "socket", "outgoing"]),
            // A stream of Java collects too, and not in a block.
            "collect" | "single" => plain || used.block.is_some(),
            // Strings have it too, and every other class its builder.
            "toByteArray" => on(&["channel"]),
            "join" => on(&["job", "launch", "writer", "reader"]),
            "build" => plain || function.style > 0,
            _ => true,
        }
    }

    /// What a name that is not called is.
    fn property(&self, name: &str, receiver: Option<&str>, frames: &[Frame]) -> Option<KotlinRole> {
        if receiver.is_some_and(|r| r != "this") {
            // An extension property or a top-level one has no class; a member has the colour of the grammar.
            return None;
        }
        let role = |kind: Declared, value, mutable| match kind {
            Declared::Value => Some(value),
            Declared::Mutable => Some(mutable),
            Declared::Unclear => None,
        };
        for frame in frames.iter().rev() {
            if receiver.is_none()
                && let Some(kind) = frame.locals.get(name)
            {
                return (*kind == Declared::Mutable).then_some(KotlinRole::MutableVariable);
            }
            let own = frame.class.and_then(|class| self.classes.get(&class)?.get(name));
            if let Some(kind) = own {
                return role(*kind, KotlinRole::InstanceProperty, KotlinRole::MutableProperty);
            }
            if let Some(class) = frame.receiver {
                let member = |p: &&api::Property| !p.owner.is_empty() && self.api.is_a(class, p.owner);
                if let Some(found) = self.api.properties(name).iter().find(member) {
                    let mutable = found.mutable;
                    return Some(if mutable { KotlinRole::MutableProperty } else { KotlinRole::InstanceProperty });
                }
            }
        }
        if let Some(kind) = self.top.get(name) {
            return role(*kind, KotlinRole::PackageProperty, KotlinRole::MutablePackageProperty);
        }
        if let Some(mutable) = self.outside.properties.get(name).filter(|_| receiver.is_none()) {
            let (value, var) = (KotlinRole::PackageProperty, KotlinRole::MutablePackageProperty);
            return Some(if *mutable { var } else { value });
        }
        let of = |package: &str, own: &str| {
            self.api.properties(own).iter().any(|p| p.owner.is_empty() && p.package == modern(package))
        };
        let found = match self.names.get(name) {
            Some(all) => all.iter().any(|(package, own)| of(package, own)),
            None => !self.taken.contains(name) && self.stars.iter().any(|star| of(star, name)),
        };
        found.then_some(KotlinRole::PackageProperty)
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
            self.found.push((piece.start + start..piece.start + end, KotlinRole::PathParameter));
            from = end;
        }
    }
}

/// Names that the standard library and other types also have.
fn is_verb(name: &str) -> bool {
    matches!(name, "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "request")
}
