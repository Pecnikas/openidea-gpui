//! Koin in Kotlin: the definitions of `module { }` blocks and annotations, the places that ask for one, and what of the
//! declarations of a file is needed to tell their types apart.

use crate::syntax::inspections::without_contexts;
use crate::syntax::rewrites::{child_of_kind, operands};
use crate::syntax::{LanguageId, Syntax};
use ide_core::Pos;
use regex::Regex;
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::sync::LazyLock;
use tree_sitter::Node;

mod wiring;
pub use wiring::{KoinScope, KoinWired, KoinWiring};

/// A type as it is written: its name with the qualifier, and the name of its first argument.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KoinType {
    pub name: String,
    pub argument: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KoinQualifier {
    /// `named("x")`
    Name(String),
    /// `named<X>()`
    Type(String),
    /// The last name of a constant or an enum entry.
    Constant(String),
    /// Known at run time only: equal to none.
    Unknown,
}

/// What the type of a request is known by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KoinWanted {
    Type(String),
    /// The type of a parameter of the constructor or function `callee`: of the one called `name`, else at `index`.
    Argument {
        callee: String,
        index: usize,
        name: Option<String>,
        wrapped: bool,
    },
}

/// `get<T>()`, `by inject()` and the like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KoinRequest {
    /// The bytes the caret is in for it.
    pub span: Range<usize>,
    pub at: Pos,
    /// The text of its line.
    pub line: String,
    /// The classes around it, outermost first.
    pub within: Vec<String>,
    pub wanted: KoinWanted,
    pub qualifier: Option<KoinQualifier>,
    /// `getAll()`: whatever the qualifier is.
    pub all: bool,
    /// The end of the name of the function that starts at `at`.
    pub end: Pos,
    /// `getOrNull()`: it may well find nothing.
    pub optional: bool,
    /// In the block of a definition, where the parameters of a request answer too.
    pub defining: bool,
    pub scope: KoinScope,
}

/// How the main type of a definition is known.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KoinCreated {
    Type(String),
    /// A constructor or a function: `Impl(get())`, `::Impl`.
    Called(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KoinDefinition {
    pub span: Range<usize>,
    pub at: Pos,
    pub line: String,
    pub within: Vec<String>,
    pub created: KoinCreated,
    pub binds: Vec<String>,
    pub qualifier: Option<KoinQualifier>,
    /// An annotated class without `binds`: it also stands for its interfaces and abstract classes.
    pub supertypes: bool,
    /// Where it is defined; not known for one of an annotation.
    pub scope: KoinScope,
    /// The constructor or function whose parameters Koin gives by itself.
    pub wired: Option<KoinWired>,
    /// It stands for more types than `binds` has.
    pub more: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KoinParameter {
    pub name: String,
    pub ty: KoinType,
    pub vararg: bool,
    /// It has a default value or may be `null`.
    pub optional: bool,
}

/// A class, interface, object or type alias.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KoinClass {
    /// With the classes around it: `Outer.Inner`.
    pub name: String,
    /// A type alias: another name of something else.
    pub alias: bool,
    pub interface: bool,
    pub is_abstract: bool,
    pub type_parameters: Vec<String>,
    pub parameters: Vec<KoinParameter>,
    /// It has constructors besides the first.
    pub constructors: bool,
    /// The supertypes, and whether each is called: a class, not an interface.
    pub supertypes: Vec<(String, bool)>,
}

/// A top-level function without a receiver.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KoinFunction {
    pub name: String,
    pub type_parameters: Vec<String>,
    pub parameters: Vec<KoinParameter>,
    pub returns: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KoinUnit {
    pub package: String,
    /// The name used in the file and the full one.
    pub imports: Vec<(String, String)>,
    pub stars: Vec<String>,
    pub classes: Vec<KoinClass>,
    pub functions: Vec<KoinFunction>,
    pub definitions: Vec<KoinDefinition>,
    pub requests: Vec<KoinRequest>,
    pub wiring: KoinWiring,
}

const DEFINITIONS: &[&str] = &["single", "factory", "scoped", "viewModel", "worker"];
const DEFINITIONS_OF: &[&str] = &["singleOf", "factoryOf", "scopedOf", "viewModelOf", "workerOf"];
const ANNOTATIONS: &[&str] = &["Single", "Singleton", "Factory", "Scoped", "KoinViewModel", "KoinWorker"];
/// Calls inside a module whose blocks may hold definitions.
const BLOCKS: &[&str] = &[
    "scope",
    "activityScope",
    "activityRetainedScope",
    "fragmentScope",
    "viewModelScope",
    "requestScope",
    "apply",
    "also",
    "run",
    "with",
    "let",
    "forEach",
    "repeat",
];
/// Members of `Scope`, `Koin` and `KoinComponent`.
const MEMBERS: &[&str] = &["get", "getOrNull", "getAll", "inject", "injectOrNull"];
/// Extensions and functions, known by their import.
const IMPORTED: &[&str] = &[
    "koinInject",
    "koinViewModel",
    "koinNavViewModel",
    "koinActivityViewModel",
    "viewModel",
    "activityViewModel",
    "getViewModel",
];
const COMPONENTS: &[&str] = &["KoinComponent", "KoinScopeComponent", "KoinTest", "AutoCloseKoinTest"];

/// Whether `path`, relative to its project, is in a source set of tests.
pub fn is_test_source(path: &Path) -> bool {
    let folders = path.parent().into_iter().flatten().filter_map(|c| c.to_str());
    let mut above = "";
    for folder in folders {
        if matches!(folder, "test" | "tests") || above == "src" && (folder.contains("Test") || folder == "testFixtures")
        {
            return true;
        }
        above = folder;
    }
    false
}

/// The package of a Kotlin file and the names it declares at its top level, without parsing it.
pub fn kotlin_top_level(text: &str) -> (String, Vec<String>) {
    static PACKAGE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([\w.`]+)").expect("a valid pattern"));
    static DECLARED: LazyLock<Regex> = LazyLock::new(|| {
        let before = r"(?:(?:@[\w.]+(?:\([^)\n]*\))?|[a-z]+)[ \t]+)*";
        Regex::new(&format!(
            r"(?m)^{before}(?:class|interface|object|typealias|fun)[ \t]+(?:<[^>\n]*>[ \t]*)?(`?\w+`?)"
        ))
        .expect("a valid pattern")
    });
    let package = PACKAGE.captures(text).map(|c| c[1].replace('`', "")).unwrap_or_default();
    let mut names: Vec<String> = DECLARED.captures_iter(text).map(|c| c[1].replace('`', "")).collect();
    names.sort();
    names.dedup();
    (package, names)
}

impl Syntax {
    /// The Koin definitions and requests of a Kotlin file and its declarations.
    pub fn koin_unit(&self, text: &str) -> Option<KoinUnit> {
        let (plain, types) = without_type_arguments(text);
        let plain = without_contexts(&plain).unwrap_or(plain);
        let read = |p: crate::ParsedTree<'_>| {
            let mut reader = Reader {
                text,
                lines: ide_text::Document::new(text),
                types,
                koin: text.contains("org.koin"),
                unit: KoinUnit::default(),
            };
            reader.read(p.tree.root_node());
            reader.unit
        };
        self.with_parsed(&LanguageId::new("kotlin"), &plain, &|| false, read).ok()
    }
}

/// `text` with blanks for the type arguments of calls, and each list by the end of the name before it: with arguments
/// behind them the grammar takes the brackets for comparisons.
fn without_type_arguments(text: &str) -> (String, HashMap<usize, Range<usize>>) {
    static CALLS: LazyLock<Regex> = LazyLock::new(|| {
        let flat = r"[\w\s.,?*]";
        let inner = format!("(?:{flat}|<(?:{flat}|<(?:{flat}|<{flat}*>)*>)*>)+");
        Regex::new(&format!(r"(\b[A-Za-z]+\s+)?\b\w+(<{inner}>)[ \t]*[({{]")).expect("a valid pattern")
    });
    let mut out = text.as_bytes().to_vec();
    let mut found = HashMap::new();
    for call in CALLS.captures_iter(text) {
        let Some(list) = call.get(2) else { continue };
        // `class Box<T>(…)` declares them.
        if call.get(1).is_some_and(|w| matches!(w.as_str().trim(), "class" | "interface" | "fun")) {
            continue;
        }
        for byte in &mut out[list.range()] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        found.insert(list.start(), list.start() + 1..list.end() - 1);
    }
    (String::from_utf8(out).unwrap_or_else(|_| text.to_owned()), found)
}

/// The type `text` writes; `None` for a projection, a function type and the like.
fn type_of(text: &str) -> Option<KoinType> {
    let text = text.trim().trim_start_matches("out ").trim_start_matches("in ").trim();
    let end = text.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '`'))).unwrap_or(text.len());
    let (name, rest) = text.split_at(end);
    let rest = rest.trim().trim_end_matches('?').trim();
    if name.is_empty() || !(rest.is_empty() || rest.starts_with('<') && rest.ends_with('>')) {
        return None;
    }
    let argument = rest.strip_prefix('<').and_then(|r| type_of(first(r.strip_suffix('>')?))).map(|t| t.name);
    Some(KoinType { name: name.replace('`', ""), argument })
}

/// The first of a list of types.
fn first(list: &str) -> &str {
    let mut depth = 0i32;
    let end = list.find(|c| {
        depth += i32::from(c == '<') - i32::from(c == '>');
        c == ',' && depth == 0
    });
    &list[..end.unwrap_or(list.len())]
}

fn upper(name: &str) -> bool {
    name.chars().next().is_some_and(char::is_uppercase)
}

/// `a.b.C` for a chain of names.
fn dotted(node: Node, text: &str) -> Option<String> {
    let name = &text[node.byte_range()];
    let plain = matches!(node.kind(), "identifier" | "navigation_expression")
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '`'));
    plain.then(|| name.replace('`', ""))
}

/// `X` of `X::class` and `X::class.java`.
fn class_literal(node: Node, text: &str) -> Option<String> {
    let (name, rest) = text[node.byte_range()].split_once("::")?;
    let name = type_of(name).map(|t| t.name)?;
    matches!(rest.trim(), "class" | "class.java").then_some(name)
}

struct Call<'t> {
    node: Node<'t>,
    word: Node<'t>,
    name: &'t str,
    receiver: Option<Node<'t>>,
    /// The text of its type arguments.
    types: Option<&'t str>,
    arguments: Vec<(Option<&'t str>, Node<'t>)>,
    lambda: Option<Node<'t>>,
}

impl Call<'_> {
    fn first_type(&self) -> Option<KoinType> {
        type_of(first(self.types?))
    }
}

/// What holds at a node.
#[derive(Clone, Default)]
struct Context {
    /// In a `module { }` or a function of `Module`, where definitions stand.
    module: bool,
    /// In the block of a definition, whose receiver is a `Scope`.
    scope: bool,
    /// In a class that is a `KoinComponent`.
    component: bool,
    /// In the block of `startKoin { }`.
    start: bool,
    /// What the definitions belong to and the requests are answered by.
    within: KoinScope,
    classes: Vec<String>,
    generics: Vec<String>,
}

struct Reader<'t> {
    text: &'t str,
    lines: ide_text::Document,
    types: HashMap<usize, Range<usize>>,
    koin: bool,
    unit: KoinUnit,
}

impl<'t> Reader<'t> {
    fn of(&self, node: Node) -> &'t str {
        &self.text[node.byte_range()]
    }

    fn read(&mut self, root: Node<'t>) {
        // The blocks whose context their call sets.
        let mut blocks: HashMap<usize, Context> = HashMap::new();
        let mut stack = vec![(root, Rc::new(Context::default()))];
        while let Some((node, context)) = stack.pop() {
            let mut inside = context.clone();
            match node.kind() {
                "package_header" => {
                    self.unit.package = self.of(node).trim_start_matches("package").trim().replace('`', "");
                    continue;
                }
                "import" => {
                    self.import(node);
                    continue;
                }
                "class_declaration" | "object_declaration" | "type_alias" | "companion_object" => {
                    let class = self.class(node, &context);
                    let mut own = (*context).clone();
                    own.module = false;
                    own.scope = false;
                    own.generics.extend(class.type_parameters.iter().cloned());
                    own.component = class.supertypes.iter().any(|(name, _)| self.is_component(name));
                    own.start = false;
                    own.within = self.scope_of_class(node, &class);
                    if self.koin {
                        self.annotated(node, &context, KoinCreated::Type(class.name.clone()), true);
                    }
                    own.classes = class.name.split('.').map(str::to_owned).collect();
                    self.unit.classes.push(class);
                    inside = Rc::new(own);
                }
                "function_declaration" => {
                    let (function, receiver) = self.function(node);
                    let mut own = (*context).clone();
                    own.generics.extend(function.type_parameters.iter().cloned());
                    own.module = receiver.is_some_and(|r| {
                        matches!(r, "Module" | "ScopeDSL") && self.in_koin(r) || r.starts_with("org.koin.")
                    });
                    own.scope |= receiver.is_some_and(|r| r == "Scope" && self.in_koin(r));
                    if let Some(receiver) = receiver {
                        own.within = if receiver == "Module" { KoinScope::Root } else { KoinScope::Unknown };
                    }
                    if self.koin {
                        self.declares(&function.name, node, own.module);
                    }
                    if self.koin {
                        let made = function.returns.clone().map(KoinCreated::Type).or_else(|| self.body(node));
                        if let Some(made) = made {
                            self.annotated(node, &context, made, false);
                        }
                    }
                    if receiver.is_none() && node.parent().is_some_and(|p| p.kind() == "source_file") {
                        self.unit.functions.push(function);
                    }
                    inside = Rc::new(own);
                }
                "property_declaration" if self.koin => {
                    let name = child_of_kind(node, "variable_declaration").and_then(|n| child_of_kind(n, "identifier"));
                    self.declares(name.map_or("", |n| self.of(n)), node, false);
                }
                "lambda_literal" => {
                    let own =
                        blocks.remove(&node.id()).unwrap_or_else(|| Context { module: false, ..(*context).clone() });
                    inside = Rc::new(own);
                }
                "ERROR" if self.koin => {
                    // Part of a module that is being written may be in it.
                    let text = self.of(node);
                    self.unit.wiring.open |= ["module", "single", "factory", "scope"].iter().any(|w| text.contains(w));
                }
                "call_expression" if self.koin => {
                    // Of `f(…) { … }` the whole.
                    let part = node.parent().is_some_and(|p| {
                        p.kind() == "call_expression"
                            && p.child(0) == Some(node)
                            && child_of_kind(p, "value_arguments").is_none()
                    });
                    if let Some(call) = (!part).then(|| self.call(node)).flatten() {
                        self.called(&call, &context, &mut blocks);
                    }
                }
                _ => {}
            }
            stack.extend(operands(node).into_iter().rev().map(|n| (n, inside.clone())));
        }
        self.unit.definitions.sort_by_key(|d| d.span.start);
        self.unit.requests.sort_by_key(|r| r.span.start);
    }

    fn called(&mut self, call: &Call<'t>, context: &Context, blocks: &mut HashMap<usize, Context>) {
        let known = self.imported(call.name).map(str::to_owned);
        let known = known.as_deref();
        let alone = call.receiver.is_none();
        let defines = alone
            && context.module
            && (DEFINITIONS.contains(&call.name) && (call.lambda.is_some() || call.types.is_some())
                || DEFINITIONS_OF.contains(&call.name));
        if let Some(lambda) = call.lambda {
            let scoped = alone && call.name == "scope";
            let own = if defines {
                // The block of `singleOf(::A) { … }` has the options.
                Some(Context { module: false, scope: DEFINITIONS.contains(&call.name), ..context.clone() })
            } else if alone && known.is_some_and(|n| matches!(n, "module" | "lazyModule")) {
                self.unit.wiring.open |= lambda.has_error();
                Some(Context { module: true, scope: false, within: KoinScope::Root, ..context.clone() })
            } else if context.module && BLOCKS.contains(&call.name) {
                let within = if scoped {
                    self.scope_named(call)
                } else if call.name.ends_with("Scope") {
                    KoinScope::Unknown
                } else {
                    context.within.clone()
                };
                Some(Context { within, ..context.clone() })
            } else if self.starts(call, known) {
                Some(Context { start: true, module: false, scope: false, ..context.clone() })
            } else if !context.module && matches!(call.name, "apply" | "run" | "with") {
                // `scope.run { get<Cart>() }`
                Some(Context { module: false, within: KoinScope::Unknown, ..context.clone() })
            } else {
                None
            };
            if let Some(own) = own {
                blocks.insert(lambda.id(), own);
            }
        }
        // `KoinApplication(application = { modules(app) }) { … }`
        if self.starts(call, known) {
            let own = Context { start: true, module: false, scope: false, ..context.clone() };
            let given = call.arguments.iter().filter(|(_, n)| n.kind() == "lambda_literal");
            blocks.extend(given.map(|(_, n)| (n.id(), own.clone())));
        }
        self.wires(call, context, known, defines);
        if defines {
            self.definition(call, context);
        } else if self.requests(call, context, known) {
            self.request(call, context, known.unwrap_or(call.name));
        }
    }

    fn import(&mut self, node: Node) {
        let line = self.of(node).lines().next().unwrap_or_default();
        let line = line.split("//").next().unwrap_or_default().trim_start_matches("import").trim();
        let line = line.trim_end_matches(';').replace('`', "");
        if let Some(package) = line.strip_suffix(".*") {
            self.unit.stars.push(package.to_owned());
        } else if let Some((full, alias)) = line.split_once(" as ") {
            self.unit.imports.push((alias.trim().to_owned(), full.trim().to_owned()));
        } else {
            let name = line.rsplit('.').next().unwrap_or(&line).to_owned();
            self.unit.imports.push((name, line));
        }
    }

    /// What `name` is called in Koin when an import brings it from there.
    fn imported<'n>(&'n self, name: &'n str) -> Option<&'n str> {
        match self.unit.imports.iter().find(|(used, _)| used == name) {
            Some((_, full)) => full.starts_with("org.koin.").then(|| full.rsplit('.').next().unwrap_or(full)),
            None => {
                // The package of the annotations has nothing else of what is looked for.
                let annotation = ANNOTATIONS.contains(&name) || matches!(name, "Named" | "Qualifier");
                let brings = |s: &String| s.starts_with("org.koin.") && s.ends_with(".annotation") == annotation;
                self.unit.stars.iter().any(brings).then_some(name)
            }
        }
    }

    fn in_koin(&self, name: &str) -> bool {
        self.imported(name).is_some()
    }

    fn is_component(&self, name: &str) -> bool {
        name.starts_with("org.koin.") || self.imported(name).is_some_and(|n| COMPONENTS.contains(&n))
    }

    fn call(&self, node: Node<'t>) -> Option<Call<'t>> {
        let callee = node.child(0)?;
        let list = child_of_kind(node, "value_arguments");
        let lambda = child_of_kind(node, "annotated_lambda").and_then(|n| child_of_kind(n, "lambda_literal"));
        if callee.kind() == "call_expression" {
            if list.is_some() {
                return None;
            }
            return Some(Call { node, lambda, ..self.call(callee)? });
        }
        let (word, receiver) = match callee.kind() {
            "identifier" => (callee, None),
            "navigation_expression" => {
                let parts = operands(callee);
                (*parts.last().filter(|_| parts.len() > 1)?, parts.first().copied())
            }
            _ => return None,
        };
        let arguments = list.map(operands).unwrap_or_default().into_iter().filter(|n| n.kind() == "value_argument");
        let arguments = arguments.filter_map(|argument| {
            let parts = operands(argument);
            let label = parts.first().filter(|_| parts.len() > 1).map(|n| self.of(*n));
            Some((label, *parts.last()?))
        });
        Some(Call {
            node,
            word,
            name: self.of(word),
            receiver,
            types: self.types.get(&word.end_byte()).map(|r| &self.text[r.clone()]),
            arguments: arguments.collect(),
            lambda,
        })
    }

    fn place(&self, node: Node) -> (Pos, String) {
        let at = self.lines.byte_to_pos(node.start_byte());
        let from = self.text[..node.start_byte()].rfind('\n').map_or(0, |i| i + 1);
        (at, self.text[from..].lines().next().unwrap_or_default().trim().to_owned())
    }

    /// `named("x")` and what else may stand for a qualifier.
    fn qualifier(&self, node: Node<'t>) -> KoinQualifier {
        let found = match node.kind() {
            "string_literal" => self.string(node).map(KoinQualifier::Name),
            "call_expression" => self.call(node).and_then(|call| {
                if !matches!(call.name, "named" | "qualifier" | "_q" | "StringQualifier" | "TypeQualifier") {
                    return None;
                }
                match call.arguments.as_slice() {
                    [] => call.first_type().map(|t| KoinQualifier::Type(t.name)),
                    [(_, value)] => Some(self.qualifier(*value)),
                    _ => None,
                }
            }),
            _ => class_literal(node, self.text).map(KoinQualifier::Type).or_else(|| {
                let name = dotted(node, self.text)?;
                let name = name.strip_suffix(".qualifier").unwrap_or(&name);
                Some(KoinQualifier::Constant(name.rsplit('.').next().unwrap_or(name).to_owned()))
            }),
        };
        found.unwrap_or(KoinQualifier::Unknown)
    }

    /// The text of a literal without substitutions and escapes.
    fn string(&self, node: Node) -> Option<String> {
        let text = self.of(node);
        let inner = text.strip_prefix("\"\"\"").and_then(|t| t.strip_suffix("\"\"\""));
        let inner = inner.or_else(|| text.strip_prefix('"')?.strip_suffix('"'))?;
        (!inner.contains(['$', '\\'])).then(|| inner.to_owned())
    }

    /// The qualifier among the arguments of a definition or request: by its name, else the first.
    fn given_qualifier(&self, call: &Call<'t>) -> Option<KoinQualifier> {
        let by_name = call.arguments.iter().find(|(label, _)| *label == Some("qualifier"));
        let given = by_name.or_else(|| call.arguments.first().filter(|(label, _)| label.is_none()))?.1;
        let nothing = given.kind() == "lambda_literal" || self.of(given) == "null";
        (!nothing).then(|| self.qualifier(given))
    }

    fn requests(&self, call: &Call<'t>, context: &Context, known: Option<&str>) -> bool {
        if known.is_some_and(|n| IMPORTED.contains(&n)) {
            return call.receiver.is_none();
        }
        let name = known.unwrap_or(call.name);
        if !MEMBERS.contains(&name) {
            return false;
        }
        // Ktor's `get<Resource> { … }` is a route.
        if name.starts_with("get") && call.lambda.is_some_and(|l| !self.of(l).contains("parametersOf")) {
            return false;
        }
        let Some(receiver) = call.receiver else {
            let explicit =
                self.unit.imports.iter().any(|(used, full)| used == call.name && full.starts_with("org.koin."));
            return context.scope || context.component || explicit;
        };
        let receiver = self.of(receiver).trim();
        let last = receiver.rsplit('.').next().unwrap_or(receiver);
        matches!(last, "koin" | "getKoin()")
            || receiver == "this" && (context.scope || context.component || known.is_some())
            || known.is_some() && matches!(receiver, "application" | "call")
            || receiver == "GlobalContext.get()"
    }

    fn request(&mut self, call: &Call<'t>, context: &Context, name: &str) {
        // `get("/orders")` and `get(key)` of something else.
        let qualifier = self.given_qualifier(call);
        if qualifier.is_some()
            && call.arguments.first().is_some_and(|(label, n)| label.is_none() && n.kind() == "string_literal")
        {
            return;
        }
        let lazy = matches!(name, "inject" | "injectOrNull" | "viewModel" | "activityViewModel");
        let wrapped = lazy || name == "getAll";
        let mut span = call.node.byte_range();
        let wanted = match call.types {
            Some(_) => {
                span.start = self.declared(call.node).map_or(span.start, |(_, start)| start);
                call.first_type().map(|t| KoinWanted::Type(t.name))
            }
            None => match self.declared(call.node) {
                Some((ty, start)) => {
                    span.start = start;
                    let delegated = call.node.parent().is_some_and(|p| p.kind() == "property_delegate");
                    let ty =
                        if lazy && delegated || !wrapped { ty.map(|t| t.name) } else { ty.and_then(|t| t.argument) };
                    ty.map(KoinWanted::Type)
                }
                None => self.argument(call.node, wrapped),
            },
        };
        let Some(wanted) = wanted else { return };
        let root = call.receiver.is_some_and(|r| {
            let receiver = self.of(r).trim();
            matches!(receiver.rsplit('.').next(), Some("koin" | "getKoin()")) || receiver == "GlobalContext.get()"
        });
        let imported = IMPORTED.contains(&name);
        if matches!(&wanted, KoinWanted::Type(name) if context.generics.contains(name)) {
            return;
        }
        let (at, line) = self.place(call.word);
        let within = context.classes.clone();
        self.unit.requests.push(KoinRequest {
            span,
            at,
            line,
            within,
            wanted,
            qualifier,
            all: name == "getAll",
            end: self.lines.byte_to_pos(call.word.end_byte()),
            optional: name.ends_with("OrNull"),
            defining: context.scope,
            scope: match (root, imported) {
                (true, _) => KoinScope::Root,
                (_, true) => KoinScope::Unknown,
                _ => context.within.clone(),
            },
        });
    }

    /// The type written out for the value `node`, when it is that of a declaration, and where that starts.
    fn declared(&self, node: Node<'t>) -> Option<(Option<KoinType>, usize)> {
        let parent = node.parent()?;
        let typed = |holder: Node| {
            let after = operands(holder).into_iter().find(|n| n.kind().ends_with("_type"));
            after.and_then(|n| type_of(self.of(n)))
        };
        match parent.kind() {
            "property_delegate" => self.declared(parent),
            "property_declaration" => {
                let variable = child_of_kind(parent, "variable_declaration")?;
                Some((typed(variable), variable.start_byte()))
            }
            "class_parameter" => {
                let name = child_of_kind(parent, "identifier")?;
                Some((typed(parent), name.start_byte()))
            }
            "function_value_parameters" => {
                let before = node.prev_named_sibling().filter(|n| n.kind() == "parameter")?;
                Some((typed(before), before.start_byte()))
            }
            "function_body" => {
                let function = parent.parent().filter(|n| n.kind() == "function_declaration")?;
                let ty = self.function(function).0.returns.map(|name| KoinType { name, argument: None });
                Some((ty, node.start_byte()))
            }
            _ => None,
        }
    }

    /// The parameter that the argument `node` of a call is for.
    fn argument(&self, node: Node<'t>, wrapped: bool) -> Option<KoinWanted> {
        let argument = node.parent().filter(|n| n.kind() == "value_argument")?;
        let list = argument.parent().filter(|n| n.kind() == "value_arguments")?;
        let index = operands(list).iter().position(|n| *n == argument)?;
        let call = self.call(list.parent().filter(|n| n.kind() == "call_expression")?)?;
        let label = operands(argument).first().filter(|n| **n != node).map(|n| self.of(*n).to_owned());
        let callee = self.callee(&call)?;
        // The place of an argument behind named ones says nothing.
        if label.is_none() && call.arguments[..index].iter().any(|(label, _)| label.is_some()) {
            return None;
        }
        Some(KoinWanted::Argument { callee, index, name: label, wrapped })
    }

    /// The constructor or top-level function a call names.
    fn callee(&self, call: &Call) -> Option<String> {
        let Some(receiver) = call.receiver else { return Some(call.name.to_owned()) };
        let receiver = dotted(receiver, self.text)?;
        let package = receiver.split('.').filter(|p| !upper(p)).count();
        let written_out = package == 0 || package > 1 && !upper(receiver.split('.').next()?);
        (upper(call.name) && written_out).then(|| format!("{receiver}.{}", call.name))
    }

    /// What the block of a definition or the body of a function creates.
    fn created(&self, node: Node<'t>) -> Option<KoinCreated> {
        match node.kind() {
            "as_expression" => {
                let ty = operands(node).into_iter().rev().find(|n| n.kind().ends_with("_type"))?;
                Some(KoinCreated::Type(type_of(self.of(ty))?.name))
            }
            "call_expression" => {
                let call = self.call(node)?;
                if let (Some(receiver), "apply" | "also") = (call.receiver, call.name) {
                    return self.created(receiver);
                }
                if let ("create" | "new", None, [(_, function)]) = (call.name, call.receiver, call.arguments.as_slice())
                    && let Some(name) = self.reference(*function)
                {
                    return Some(KoinCreated::Called(name));
                }
                self.callee(&call).map(KoinCreated::Called)
            }
            _ => None,
        }
    }

    fn body(&self, function: Node<'t>) -> Option<KoinCreated> {
        let body = child_of_kind(function, "function_body")?;
        let value = operands(body).into_iter().next().filter(|n| n.kind() != "block")?;
        match self.created(value)? {
            // A function's type is not looked up through another.
            KoinCreated::Called(name) if !upper(name.rsplit('.').next()?) => None,
            made => Some(made),
        }
    }

    /// `Impl` of `::Impl`, `Outer.Impl` of `Outer::Impl`.
    fn reference(&self, node: Node) -> Option<String> {
        let (outer, name) = self.of(node).split_once("::")?;
        let plain = |s: &str| s.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
        if name == "class" || name.is_empty() || !plain(outer) || !plain(name) {
            return None;
        }
        Some(if outer.is_empty() { name.to_owned() } else { format!("{outer}.{name}") })
    }

    /// The classes in `arrayOf(A::class, …)`, `listOf(…)` or `[…]`.
    fn classes(&self, node: Node<'t>) -> Vec<String> {
        let items: Vec<Node> = match self.call(node) {
            Some(call) => call.arguments.iter().map(|(_, n)| *n).collect(),
            None => operands(node),
        };
        items.into_iter().filter_map(|n| class_literal(n, self.text)).collect()
    }

    fn bound(&self, class: Node<'t>, found: &mut KoinDefinition) {
        let name = class_literal(class, self.text);
        found.more |= name.is_none();
        found.binds.extend(name);
    }

    fn all_bound(&self, classes: Node<'t>, found: &mut KoinDefinition) {
        found.more |= !self.names_classes(classes);
        found.binds.extend(self.classes(classes));
    }

    /// Adds what an option of a definition says: `bind<X>()`, `binds(…)`, `named("x")`.
    fn option(&self, call: &Call<'t>, found: &mut KoinDefinition) {
        match (call.name, call.arguments.as_slice()) {
            ("bind", []) => found.binds.extend(call.first_type().map(|t| t.name)),
            ("bind", [(_, class)]) => self.bound(*class, found),
            ("binds", [(_, classes)]) => self.all_bound(*classes, found),
            ("withOptions" | "onOptions", _) => self.options(call.lambda, found),
            ("named", _) => found.qualifier = Some(self.qualifier(call.node)),
            _ => {}
        }
    }

    fn options(&self, lambda: Option<Node<'t>>, found: &mut KoinDefinition) {
        for line in lambda.map(operands).unwrap_or_default() {
            if let Some(call) = Some(line).filter(|n| n.kind() == "call_expression").and_then(|n| self.call(n)) {
                self.option(&call, found);
            } else if line.kind() == "assignment"
                && let [to, value] = operands(line)[..]
                && self.of(to).trim_start_matches("this.") == "qualifier"
            {
                found.qualifier = Some(self.qualifier(value));
            }
        }
    }

    fn definition(&mut self, call: &Call<'t>, context: &Context) {
        let of = DEFINITIONS_OF.contains(&call.name);
        let created = match call.first_type() {
            Some(ty) => Some(KoinCreated::Type(ty.name)),
            None if of => call.arguments.first().and_then(|(_, n)| self.reference(*n)).map(KoinCreated::Called),
            None => call.lambda.and_then(|l| self.created(operands(l).into_iter().last()?)),
        };
        let created = created.filter(|c| !matches!(c, KoinCreated::Type(name) if context.generics.contains(name)));
        let qualifier = if of { None } else { self.given_qualifier(call) };
        let Some(created) = created else {
            self.unit.wiring.unknown.push((qualifier, context.within.clone()));
            return;
        };
        let (at, line) = self.place(call.word);
        let mut found = KoinDefinition {
            span: call.node.byte_range(),
            at,
            line,
            within: context.classes.clone(),
            created,
            binds: Vec::new(),
            qualifier,
            supertypes: false,
            scope: context.within.clone(),
            wired: self.wired(call, of),
            more: false,
        };
        if of {
            let options = call.arguments.iter().map(|(_, n)| *n).find(|n| n.kind() == "lambda_literal");
            self.options(call.lambda.or(options), &mut found);
        }
        // `… bind A::class`, `… .bind<A>()`, one behind the other.
        let mut whole = call.node;
        while let Some(parent) = whole.parent().filter(|p| p.child(0) == Some(whole)) {
            match parent.kind() {
                "infix_expression" => {
                    let [_, operator, value] = operands(parent)[..] else { break };
                    match self.of(operator) {
                        "bind" => self.bound(value, &mut found),
                        "binds" => self.all_bound(value, &mut found),
                        "withOptions" => self.options(Some(value), &mut found),
                        _ => {}
                    }
                }
                "call_expression" => {
                    if let Some(call) = self.call(parent) {
                        self.option(&call, &mut found);
                    }
                }
                "navigation_expression" => {}
                _ => break,
            }
            whole = parent;
        }
        found.span.end = whole.end_byte();
        self.unit.definitions.push(found);
    }

    /// The definition a class or function is by its annotation.
    fn annotated(&mut self, node: Node<'t>, context: &Context, created: KoinCreated, supertypes: bool) {
        let Some(modifiers) = child_of_kind(node, "modifiers") else { return };
        let mut found: Option<(usize, Option<Vec<String>>)> = None;
        let mut qualifier = None;
        for annotation in operands(modifiers).into_iter().filter(|n| n.kind() == "annotation") {
            let Some(inner) = operands(annotation).into_iter().last() else { continue };
            let arguments = child_of_kind(inner, "value_arguments").map(operands).unwrap_or_default();
            let written =
                if inner.kind() == "constructor_invocation" { operands(inner).first().copied() } else { Some(inner) };
            let Some(written) = written.map(|n| self.of(n)) else { continue };
            let short = written.rsplit('.').next().unwrap_or(written);
            let name = if written.starts_with("org.koin.") { Some(short) } else { self.imported(written) };
            let Some(name) = name else { continue };
            let argument = |label: &str| {
                let given = arguments.iter().map(|a| operands(*a)).find(|parts| match parts[..] {
                    [_] => true,
                    [name, _] => self.of(name) == label,
                    _ => false,
                });
                given.and_then(|parts| parts.last().copied())
            };
            if ANNOTATIONS.contains(&name) {
                found = Some((annotation.start_byte(), argument("binds").map(|n| self.classes(n))));
            } else if matches!(name, "Named" | "Qualifier") {
                let given = argument("value").or_else(|| argument("name")).or_else(|| argument("type"));
                qualifier = Some(given.map_or(KoinQualifier::Unknown, |n| self.qualifier(n)));
            }
        }
        let Some((start, binds)) = found else { return };
        let last = || operands(node).into_iter().rfind(|n| n.kind() == "identifier");
        let Some(name) = node.child_by_field_name("name").or_else(last) else { return };
        let (at, line) = self.place(name);
        self.unit.definitions.push(KoinDefinition {
            span: start..name.end_byte(),
            at,
            line,
            within: context.classes.clone(),
            created,
            supertypes: supertypes && binds.is_none(),
            binds: binds.unwrap_or_default(),
            qualifier,
            scope: KoinScope::Unknown,
            wired: None,
            more: false,
        });
    }

    fn type_parameters(&self, node: Node) -> Vec<String> {
        let list = child_of_kind(node, "type_parameters").map(operands).unwrap_or_default();
        list.iter().filter_map(|n| child_of_kind(*n, "identifier")).map(|n| self.of(n).to_owned()).collect()
    }

    fn class(&self, node: Node<'t>, context: &Context) -> KoinClass {
        let own = child_of_kind(node, "identifier").map_or("Companion", |n| self.of(n)).trim_matches('`');
        let name = context.classes.iter().map(String::as_str).chain([own]).collect::<Vec<_>>().join(".");
        let words = child_of_kind(node, "modifiers").map(|n| self.of(n)).unwrap_or_default();
        let mut parameters = Vec::new();
        let list = child_of_kind(node, "primary_constructor").and_then(|n| child_of_kind(n, "class_parameters"));
        for parameter in list.map(operands).unwrap_or_default().into_iter().filter(|n| n.kind() == "class_parameter") {
            let ty = operands(parameter).into_iter().find(|n| n.kind().ends_with("_type"));
            let last = operands(parameter).last().copied();
            let given = last.is_some_and(|last| ty.is_some_and(|ty| ty.end_byte() <= last.start_byte()));
            parameters.push(KoinParameter {
                name: child_of_kind(parameter, "identifier").map(|n| self.of(n).to_owned()).unwrap_or_default(),
                ty: ty.and_then(|n| type_of(self.of(n))).unwrap_or_default(),
                vararg: child_of_kind(parameter, "modifiers")
                    .is_some_and(|n| self.of(n).split_whitespace().any(|w| w == "vararg")),
                optional: given || ty.is_some_and(|n| n.kind() == "nullable_type"),
            });
        }
        let supertypes = child_of_kind(node, "delegation_specifiers").map(operands).unwrap_or_default();
        let supertypes = supertypes.into_iter().filter_map(|specifier| {
            let inner = operands(specifier).into_iter().next()?;
            let called = inner.kind() == "constructor_invocation";
            let ty = if inner.kind() == "user_type" { inner } else { child_of_kind(inner, "user_type")? };
            Some((type_of(self.of(ty))?.name, called))
        });
        let body = child_of_kind(node, "class_body");
        KoinClass {
            name,
            alias: node.kind() == "type_alias",
            interface: crate::syntax::rewrites::all_children(node).iter().any(|n| n.kind() == "interface"),
            is_abstract: words.split_whitespace().any(|w| w == "abstract"),
            type_parameters: self.type_parameters(node),
            parameters,
            constructors: body.is_some_and(|b| child_of_kind(b, "secondary_constructor").is_some()),
            supertypes: supertypes.collect(),
        }
    }

    /// The function and the text of its receiver.
    fn function(&self, node: Node<'t>) -> (KoinFunction, Option<&'t str>) {
        let parts = operands(node);
        let list = parts.iter().position(|n| n.kind() == "function_value_parameters").unwrap_or(parts.len());
        let is_type = |n: &&Node| n.kind().ends_with("_type");
        let receiver = parts[..list].iter().find(is_type).map(|n| self.of(*n));
        let returns = parts[list..].iter().find(is_type).and_then(|n| type_of(self.of(*n)));
        let mut parameters: Vec<KoinParameter> = Vec::new();
        let mut vararg = false;
        for part in parts.get(list).map(|n| operands(*n)).unwrap_or_default() {
            match part.kind() {
                "parameter_modifiers" => vararg = self.of(part).split_whitespace().any(|w| w == "vararg"),
                "parameter" => {
                    let ty = operands(part).into_iter().find(|n| n.kind().ends_with("_type"));
                    parameters.push(KoinParameter {
                        name: child_of_kind(part, "identifier").map(|n| self.of(n).to_owned()).unwrap_or_default(),
                        ty: ty.and_then(|n| type_of(self.of(n))).unwrap_or_default(),
                        vararg,
                        optional: ty.is_some_and(|n| n.kind() == "nullable_type"),
                    });
                    vararg = false;
                }
                // The value behind a parameter.
                _ if part.is_named() => {
                    if let Some(last) = parameters.last_mut() {
                        last.optional = true;
                    }
                }
                _ => {}
            }
        }
        let name = parts[..list].iter().rev().find(|n| n.kind() == "identifier");
        let function = KoinFunction {
            name: name.map(|n| self.of(*n).to_owned()).unwrap_or_default(),
            type_parameters: self.type_parameters(node),
            parameters,
            returns: returns.map(|t| t.name),
        };
        (function, receiver)
    }
}

#[cfg(test)]
mod tests;
