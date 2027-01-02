//! What the Kotlin files of a project declare that a Ktor route or a client call can depend on: functions, string
//! constants and imports, read from their syntax trees. Names are looked up here the way Kotlin does it; one that
//! may mean several declarations stays unresolved.

use super::super::RouteSource;
use super::super::matching::hole;
use rayon::prelude::*;
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::{Node, Parser, Tree};

/// Constants may be defined by one another.
const MAX_DEPTH: usize = 16;
pub struct Import<'a> {
    pub path: &'a str,
    /// Its last part or its alias; none for `a.b.*`.
    pub name: Option<&'a str>,
}

pub struct KotlinFile<'a> {
    pub path: &'a Path,
    pub text: &'a str,
    tree: Tree,
    pub package: &'a str,
    pub imports: Vec<Import<'a>>,
    /// The folder above its `src/`: two modules may declare the same names.
    pub module: String,
    pub tests: bool,
    lines: Vec<usize>,
}

/// Where a name is looked up: a file and the types around it, the outermost first.
#[derive(Clone, Debug, PartialEq)]
pub struct Place<'a> {
    pub file: usize,
    pub owner: Vec<&'a str>,
}

pub struct Param<'a> {
    pub name: &'a str,
    /// The simple name of its type; none for a function type and the like.
    pub ty: Option<&'a str>,
    /// `Route` for `Route.() -> Unit` and `(Route) -> Unit`.
    pub lambda_of: Option<&'a str>,
    pub default: Option<Node<'a>>,
    pub many: bool,
}

pub struct Function<'a> {
    pub place: Place<'a>,
    pub name: &'a str,
    pub receiver: Option<&'a str>,
    pub params: Vec<Param<'a>>,
    /// A block or, after `=`, an expression.
    pub body: Option<Node<'a>>,
    private: bool,
}

/// A property outside functions.
pub struct Property<'a> {
    pub place: Place<'a>,
    /// Its simple type, when written.
    pub ty: Option<&'a str>,
    /// None for a `var`, a computed or a delegated one.
    pub value: Option<Node<'a>>,
}

pub enum Found<T> {
    One(T),
    None,
    /// Several.
    Unclear,
}

/// A part of a string that is looked up where the string is.
pub enum Part<'a> {
    /// `name`, `a.name` or `this.name`, and a node to look from.
    Name(&'a str, Node<'a>),
    Call(Node<'a>),
}

/// What a local name or a call stands for in a string.
pub enum Local {
    Text(String),
    Unknown,
    /// Not a local name.
    Absent,
}

#[derive(Default)]
pub struct Index<'a> {
    pub files: &'a [KotlinFile<'a>],
    pub functions: Vec<Function<'a>>,
    by_name: HashMap<&'a str, Vec<usize>>,
    /// By full name, without `Companion`.
    properties: HashMap<String, Vec<Property<'a>>>,
    pub objects: HashMap<&'a str, usize>,
    /// `init` blocks and the values of properties.
    pub initializers: Vec<(Place<'a>, Node<'a>)>,
}

/// A call with its lambda after the parentheses, `r.get("/x") { … }`.
pub struct Call<'a> {
    pub receiver: Option<Node<'a>>,
    pub name: Option<Node<'a>>,
    pub args: Vec<Arg<'a>>,
    pub lambda: Option<Node<'a>>,
    /// Has type arguments.
    pub typed: bool,
}

#[derive(Clone, Copy)]
pub struct Arg<'a> {
    pub name: Option<&'a str>,
    pub value: Node<'a>,
}

pub fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| !n.kind().ends_with("_comment")).collect()
}

fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

fn has_token(node: Node, token: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|n| !n.is_named() && n.kind() == token)
}

fn is_type(kind: &str) -> bool {
    matches!(kind, "user_type" | "nullable_type" | "non_nullable_type" | "parenthesized_type" | "function_type")
}

/// The text as the grammar can read it, with every byte in its place. It takes `get` after a property for its getter
/// (`val a = 1` and then `get("/x") { … }`), `set` for its setter and `post<Order> { … }` for a comparison, and it
/// misses the end of a statement before a comment and before a brace on the same line.
fn parsed_text(text: &str) -> Cow<'_, str> {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let b = text.as_bytes();
    let mut out = b.to_vec();
    blank_comments(b, &mut out);
    for (i, _) in text.match_indices(" }") {
        out[i] = b'\n';
    }
    for (end, _) in text.match_indices("et") {
        let Some(at) = end.checked_sub(1).filter(|at| *at == 0 || !word(b[at - 1])) else { continue };
        let rest = text[end + 2..].trim_start();
        let args = rest.strip_prefix('(').map(str::trim_start);
        let call = match b[at] {
            b'g' => rest.starts_with(['{', '<']) || args.is_some_and(|args| !args.starts_with(')')),
            b's' => args.is_some_and(|args| {
                let after = args.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_');
                after.len() == args.len() || !after.trim_start().starts_with([')', ':'])
            }),
            _ => false,
        };
        if call {
            out[at] = b'_';
        }
    }
    for (open, _) in text.match_indices('<').filter(|(at, _)| *at > 0 && word(b[at - 1])) {
        let mut depth = 0;
        let end = b[open..].iter().position(|c| {
            depth += i32::from(*c == b'<') - i32::from(*c == b'>');
            depth == 0 || !(word(*c) || b"<>.,?* ".contains(c))
        });
        let Some(end) = end.map(|n| open + n).filter(|end| b[*end] == b'>' && depth == 0) else { continue };
        let start = b[..open].iter().rposition(|c| !word(*c)).map_or(0, |i| i + 1);
        let verb = matches!(&text[start..open], "get" | "post" | "put" | "patch" | "delete" | "query");
        if verb && text[end + 1..].trim_start().starts_with('{') {
            out[open..=end].fill(b' ');
        }
    }
    String::from_utf8(out).map_or(Cow::Borrowed(text), Cow::Owned)
}

/// Puts spaces in the place of comments, block ones may nest; not of what looks like one in a string.
fn blank_comments(b: &[u8], out: &mut [u8]) {
    // The strings and the `${…}` around a place: the quotes, or how many braces are open.
    enum Inside {
        Text(&'static [u8]),
        Code(usize),
    }
    let mut inside = vec![Inside::Code(0)];
    let mut i = 0;
    while i < b.len() {
        let at = |s: &[u8]| b[i..].starts_with(s);
        match inside.last_mut() {
            Some(Inside::Text(quotes)) => {
                let long = quotes.len() == 3;
                if at(quotes) {
                    i += quotes.len();
                    // `""""` ends a string whose last character is a quote.
                    while long && b.get(i) == Some(&b'"') {
                        i += 1;
                    }
                    inside.pop();
                } else if at(b"${") {
                    inside.push(Inside::Code(0));
                    i += 2;
                } else if !long && b[i] == b'\n' {
                    inside.pop();
                } else {
                    i += if !long && b[i] == b'\\' { 2 } else { 1 };
                }
            }
            Some(Inside::Code(depth)) => {
                if at(b"//") {
                    let end = b[i..].iter().position(|c| *c == b'\n').map_or(b.len(), |n| i + n);
                    out[i..end].fill(b' ');
                    i = end;
                } else if at(b"/*") {
                    let (start, mut open) = (i, 0usize);
                    while i < b.len() {
                        if b[i..].starts_with(b"/*") {
                            open += 1;
                            i += 2;
                        } else if b[i..].starts_with(b"*/") {
                            open -= 1;
                            i += 2;
                            if open == 0 {
                                break;
                            }
                        } else {
                            i += 1;
                        }
                    }
                    let end = i.min(b.len());
                    out[start..end].iter_mut().filter(|c| **c != b'\n').for_each(|c| *c = b' ');
                } else if at(b"\"\"\"") {
                    inside.push(Inside::Text(b"\"\"\""));
                    i += 3;
                } else if at(b"\"") {
                    inside.push(Inside::Text(b"\""));
                    i += 1;
                } else if at(b"'") {
                    // `'"'`, `'\\''`
                    let escaped = b.get(i + 1) == Some(&b'\\');
                    let end = b[i + 1..].iter().skip(usize::from(escaped) * 2).position(|c| *c == b'\'');
                    i += end.filter(|n| *n < 8).map_or(1, |n| n + 2 + usize::from(escaped) * 2);
                } else {
                    match b[i] {
                        b'{' => *depth += 1,
                        b'}' if *depth > 0 => *depth -= 1,
                        b'}' => {
                            // The end of a `${…}`; one brace too many elsewhere.
                            if let [_, _, ..] = inside[..] {
                                inside.pop();
                            }
                        }
                        _ => {}
                    }
                    i += 1;
                }
            }
            None => return,
        }
    }
}

/// The source set of a file, `main` in `app/src/main/kotlin/a/B.kt`, and what is before its `src`.
pub fn source_set(path: &str) -> Option<(&str, &str)> {
    let at = if path.starts_with("src/") { path.rfind("/src/").map_or(0, |i| i + 1) } else { path.rfind("/src/")? + 1 };
    let mut parts = path[at..].split('/').skip(1);
    let set = parts.next()?;
    matches!(parts.next()?, "kotlin" | "java").then(|| (path[..at].trim_end_matches('/'), set))
}

/// `main` in `app/src/main/resources/application.conf`.
pub fn resource_set(path: &str) -> Option<&str> {
    let (before, _) = path.rsplit_once("/resources/")?;
    let (above, set) = before.rsplit_once('/')?;
    (above == "src" || above.ends_with("/src")).then_some(set)
}

/// The folder of the module a file belongs to.
pub fn module_of(path: &Path) -> String {
    match source_set(&path.to_string_lossy().replace('\\', "/")) {
        Some((module, _)) => module.to_owned(),
        None => super::super::module_dir(path),
    }
}

impl<'a> KotlinFile<'a> {
    fn new(source: &'a RouteSource) -> Option<Self> {
        let text = source.text.as_str();
        let mut parser = Parser::new();
        parser.set_language(&tree_sitter_kotlin_ng::LANGUAGE.into()).ok()?;
        let tree = parser.parse(parsed_text(text).as_ref(), None)?;
        let path = source.path.0.to_string_lossy().replace('\\', "/");
        let module = module_of(&source.path.0);
        let set = source_set(&path).map(|(_, set)| set.to_ascii_lowercase()).unwrap_or_default();
        let (mut package, mut imports) = ("", Vec::new());
        for node in children(tree.root_node()) {
            let Some(name) = child(node, "qualified_identifier") else { continue };
            let name = &text[name.byte_range()];
            match node.kind() {
                "package_header" => package = name,
                "import" => imports.push(Import {
                    path: name,
                    name: match child(node, "identifier") {
                        Some(alias) => Some(&text[alias.byte_range()]),
                        None if has_token(node, "*") => None,
                        None => name.rsplit('.').next(),
                    },
                }),
                _ => {}
            }
        }
        const TESTING: [&str; 4] = ["io.ktor.server.testing", "kotlin.test.", "org.junit.", "io.kotest."];
        let tests = set.starts_with("test")
            || set.ends_with("test")
            || set.ends_with("tests")
            || imports.iter().any(|i| TESTING.iter().any(|t| i.path.starts_with(t)));
        let lines = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
        Some(KotlinFile { path: &source.path.0, text, tree, package, imports, module, tests, lines })
    }

    pub fn text(&self, node: Node) -> &'a str {
        self.text.get(node.byte_range()).unwrap_or_default().trim_matches('`')
    }

    pub fn root(&self) -> Node<'_> {
        self.tree.root_node()
    }

    /// 0-based line and UTF-16 column of a byte offset.
    pub fn position(&self, at: usize) -> (u32, u32) {
        let line = self.lines.partition_point(|&s| s <= at).saturating_sub(1);
        let col = self.text.get(self.lines[line]..at).map_or(0, |s| s.encode_utf16().count());
        (line as u32, col as u32)
    }

    /// The name of what `name` is imported as from one of `packages`.
    pub fn imported(&self, name: &'a str, packages: &[&str]) -> Option<&'a str> {
        let from = |path: &'a str| {
            let (package, last) = path.rsplit_once('.')?;
            packages.contains(&package).then_some(last)
        };
        self.imported_by_name(name)
            .find_map(from)
            .or_else(|| self.imports.iter().any(|i| i.name.is_none() && packages.contains(&i.path)).then_some(name))
    }

    pub fn imported_by_name(&self, name: &str) -> impl Iterator<Item = &'a str> {
        self.imports.iter().filter(move |i| i.name == Some(name)).map(|i| i.path)
    }

    /// The call of a call expression; the one of `f(x) { … }` when it is read as `f(x)` called with a lambda.
    pub fn call<'t>(&'t self, node: Node<'t>) -> Option<Call<'t>> {
        if node.kind() != "call_expression" {
            return None;
        }
        let parts = children(node);
        let callee = *parts.first()?;
        let own = parts.iter().find(|n| n.kind() == "value_arguments");
        let lambda = parts.iter().skip(1).find(|n| n.kind() == "annotated_lambda");
        let lambda = lambda.and_then(|n| child(*n, "lambda_literal"));
        if own.is_none() && callee.kind() == "call_expression" {
            let inner = self.call(callee)?;
            if inner.lambda.is_none() {
                return Some(Call { lambda, ..inner });
            }
        }
        let args = own.map(|args| children(*args)).unwrap_or_default();
        let args = args.into_iter().filter(|a| a.kind() == "value_argument").filter_map(|arg| {
            let parts = children(arg);
            let name = has_token(arg, "=").then(|| parts.first().map(|n| self.text(*n))).flatten();
            Some(Arg { name, value: *parts.last()? })
        });
        let (receiver, name) = match callee.kind() {
            "identifier" => (None, Some(callee)),
            "navigation_expression" => {
                let parts = children(callee);
                let name = parts.last().copied().filter(|n| parts.len() > 1 && n.kind() == "identifier");
                (parts.first().copied(), name)
            }
            _ => (Some(callee), None),
        };
        let after = name.and_then(|name| self.text.get(name.end_byte()..)).unwrap_or_default();
        let typed = after.trim_start().starts_with('<');
        Some(Call { receiver, name, args: args.collect(), lambda, typed })
    }

    /// The simple name of a type; none for a function type.
    fn type_name(&self, node: Node) -> Option<&'a str> {
        match node.kind() {
            "user_type" => children(node).into_iter().rfind(|n| n.kind() == "identifier").map(|n| self.text(n)),
            "nullable_type" | "parenthesized_type" => {
                children(node).into_iter().find(|n| is_type(n.kind())).and_then(|n| self.type_name(n))
            }
            _ => None,
        }
    }

    fn lambda_of(&self, node: Node) -> Option<&'a str> {
        match node.kind() {
            "function_type" => children(node).into_iter().find_map(|n| match n.kind() {
                "function_type_parameters" => children(n).into_iter().find_map(|p| match p.kind() {
                    "parameter" => children(p).into_iter().find_map(|t| self.type_name(t)),
                    _ => self.type_name(p),
                }),
                _ => self.type_name(n),
            }),
            "nullable_type" | "parenthesized_type" => {
                children(node).into_iter().find(|n| is_type(n.kind())).and_then(|n| self.lambda_of(n))
            }
            _ => None,
        }
    }

    fn param<'t>(&self, node: Node<'t>) -> Option<Param<'t>>
    where
        'a: 't,
    {
        let parts = children(node);
        let name = parts.iter().find(|n| n.kind() == "identifier")?;
        let ty = parts.iter().find(|n| is_type(n.kind()));
        Some(Param {
            name: self.text(*name),
            ty: ty.and_then(|t| self.type_name(*t)),
            lambda_of: ty.and_then(|t| self.lambda_of(*t)),
            default: None,
            many: false,
        })
    }

    /// The parameters of a function, or of the primary constructor of a class.
    pub fn params<'t>(&self, node: Node<'t>) -> Vec<Param<'t>>
    where
        'a: 't,
    {
        if let Some(params) = child(node, "primary_constructor").and_then(|n| child(n, "class_parameters")) {
            return children(params).into_iter().filter_map(|p| self.param(p)).collect();
        }
        let mut out: Vec<Param> = Vec::new();
        let mut many = false;
        for part in child(node, "function_value_parameters").map(children).unwrap_or_default() {
            match part.kind() {
                "parameter_modifiers" => many = self.text(part).contains("vararg"),
                "parameter" => {
                    out.extend(self.param(part).map(|p| Param { many, ..p }));
                    many = false;
                }
                _ => {
                    if let Some(last) = out.last_mut() {
                        last.default = Some(part);
                    }
                }
            }
        }
        out
    }

    /// The name, the written type and the value of a property; no value for a `var` or a computed one.
    pub fn property<'t>(&self, node: Node<'t>) -> Option<(&'t str, Option<&'t str>, Option<Node<'t>>)>
    where
        'a: 't,
    {
        let parts = children(node);
        let at = parts.iter().position(|n| n.kind() == "variable_declaration")?;
        let declared = children(parts[at]);
        let name = declared.iter().find(|n| n.kind() == "identifier")?;
        let ty = declared.iter().find(|n| is_type(n.kind())).and_then(|t| self.type_name(*t));
        let fixed = has_token(node, "val") && has_token(node, "=") && !parts.iter().any(|n| n.kind() == "getter");
        let value = parts[at + 1..].iter().find(|n| n.kind() != "type_constraints").copied().filter(|_| fixed);
        Some((self.text(*name), ty, value))
    }

    /// The names of the types around a node, the outermost first.
    pub fn owner<'t>(&self, node: Node<'t>) -> Vec<&'t str>
    where
        'a: 't,
    {
        let mut out = Vec::new();
        let mut at = node.parent();
        while let Some(node) = at {
            if matches!(node.kind(), "class_declaration" | "object_declaration") {
                out.extend(node.child_by_field_name("name").map(|n| self.text(n)));
            }
            at = node.parent();
        }
        out.reverse();
        out
    }

    /// The type and the function around a node, as the tool windows name what declares a route.
    pub fn holder(&self, node: Node) -> (String, String) {
        let mut function = String::new();
        let mut at = Some(node);
        while let Some(node) = at {
            if node.kind() == "function_declaration" {
                function = node.child_by_field_name("name").map(|n| self.text(n).to_owned()).unwrap_or_default();
            }
            at = node.parent();
        }
        let owner = self.owner(node).last().map(|o| (*o).to_owned());
        let stem = || self.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        (owner.unwrap_or_else(stem), function)
    }
}

pub fn read<'a>(sources: impl Iterator<Item = &'a RouteSource>) -> Vec<KotlinFile<'a>> {
    let sources: Vec<&RouteSource> = sources.collect();
    sources.into_par_iter().filter_map(KotlinFile::new).collect()
}

fn full_name(package: &str, owner: &[&str], name: &str) -> String {
    let parts = std::iter::once(package).chain(owner.iter().copied()).chain([name]);
    parts.filter(|p| !p.is_empty()).collect::<Vec<_>>().join(".")
}

impl<'a> Index<'a> {
    pub fn new(files: &'a [KotlinFile<'a>]) -> Self {
        let mut index = Index { files, ..Index::default() };
        for (file, source) in files.iter().enumerate() {
            index.declare(&Place { file, owner: Vec::new() }, source.root());
        }
        for (i, function) in index.functions.iter().enumerate() {
            index.by_name.entry(function.name).or_default().push(i);
        }
        index
    }

    fn declare(&mut self, place: &Place<'a>, body: Node<'a>) {
        let file = &self.files[place.file];
        for node in children(body) {
            match node.kind() {
                "class_declaration" | "object_declaration" | "companion_object" => {
                    let mut inner = place.clone();
                    if let Some(name) = node.child_by_field_name("name").filter(|_| node.kind() != "companion_object") {
                        inner.owner.push(file.text(name));
                        if node.kind() == "object_declaration" {
                            *self.objects.entry(file.text(name)).or_default() += 1;
                        }
                    }
                    for body in children(node).into_iter().filter(|n| n.kind().ends_with("class_body")) {
                        self.declare(&inner, body);
                    }
                }
                "anonymous_initializer" => self.initializers.push((place.clone(), node)),
                "property_declaration" => {
                    let Some((name, ty, value)) = file.property(node) else { continue };
                    if let Some(value) = value.filter(|v| !v.kind().ends_with("_literal")) {
                        self.initializers.push((place.clone(), value));
                    }
                    let name = full_name(file.package, &place.owner, name);
                    self.properties.entry(name).or_default().push(Property { place: place.clone(), ty, value });
                }
                "function_declaration" => {
                    let Some(name) = node.child_by_field_name("name") else { continue };
                    let parts = children(node);
                    let before = parts.iter().take_while(|n| n.start_byte() < name.start_byte());
                    let receiver = before.filter(|n| is_type(n.kind())).last().and_then(|t| file.type_name(*t));
                    let body = parts.iter().find(|n| n.kind() == "function_body");
                    self.functions.push(Function {
                        place: place.clone(),
                        name: file.text(name),
                        receiver,
                        params: file.params(node),
                        body: body.and_then(|b| children(*b).into_iter().next()),
                        private: child(node, "modifiers").is_some_and(|m| file.text(m).contains("private")),
                    });
                }
                _ => {}
            }
        }
    }

    /// The full names `name` may stand for at a place, in the order Kotlin tries them. The names of one step are
    /// equals; the flag tells an explicit import, which nothing after it can replace.
    fn meanings(&self, place: &Place, name: &str) -> Vec<(bool, Vec<String>)> {
        let file = &self.files[place.file];
        let (first, rest) = name.split_once('.').map_or((name, ""), |(first, rest)| (first, rest));
        let mut out = Vec::new();
        for depth in (1..=place.owner.len()).rev() {
            out.push((false, vec![full_name(file.package, &place.owner[..depth], name)]));
        }
        let named: Vec<String> = file.imported_by_name(first).map(|path| full_name(path, &[], rest)).collect();
        if !named.is_empty() {
            out.push((true, named));
        }
        out.push((false, vec![full_name(file.package, &[], name)]));
        out.push((
            false,
            file.imports.iter().filter(|i| i.name.is_none()).map(|i| full_name(i.path, &[], name)).collect(),
        ));
        if !rest.is_empty() {
            out.push((false, vec![name.to_owned()]));
        }
        out
    }

    /// The one of `found` a file means: another module may declare the same.
    fn nearest<T>(&self, from: usize, found: Vec<T>, place: impl Fn(&T) -> usize) -> Found<T> {
        let mut found = found;
        if found.len() > 1 {
            let module = &self.files[from].module;
            found.retain(|f| self.files[place(f)].module == *module);
            if found.len() != 1 {
                return Found::Unclear;
            }
        }
        found.pop().map_or(Found::None, Found::One)
    }

    /// The property outside functions that a name, `Paths.ORDERS` too, stands for.
    pub fn property(&self, place: &Place, name: &str) -> Option<&Property<'a>> {
        let name = name.replace(".Companion.", ".");
        for (explicit, names) in self.meanings(place, &name) {
            let known = names.iter().filter_map(|n| self.properties.get(&n.replace(".Companion", "")));
            match self.nearest(place.file, known.flatten().collect(), |p| p.place.file) {
                Found::One(found) => return Some(found),
                Found::None if !explicit => {}
                _ => return None,
            }
        }
        None
    }

    pub fn knows_function(&self, name: &str) -> bool {
        self.by_name.contains_key(name)
    }

    /// The function a call at `place` reaches. `holder` is the type it is called on, `members` whether a member of
    /// a type that isn't known may be meant.
    pub fn function(
        &self,
        place: &Place,
        name: &str,
        holder: Option<&str>,
        members: bool,
        fits: &dyn Fn(&Function) -> bool,
    ) -> Found<usize> {
        let file = &self.files[place.file];
        // An import may give it another name.
        let own = file.imported_by_name(name).filter_map(|path| path.rsplit('.').next());
        let mut names: Vec<&str> = own.chain([name]).collect();
        names.dedup();
        let candidates: Vec<usize> = names
            .iter()
            .filter_map(|n| self.by_name.get(n))
            .flatten()
            .copied()
            .filter(|&f| {
                let function = &self.functions[f];
                fits(function)
                    && function.body.is_some()
                    && (!function.private || function.place.file == place.file || holder.is_some())
            })
            .collect();
        let at = |f: &usize| self.functions[*f].place.file;
        if let Some(holder) = holder {
            let own = candidates.iter().copied().filter(|&f| self.functions[f].place.owner.last() == Some(&holder));
            return self.nearest(place.file, own.collect(), at);
        }
        let full = |f: usize| {
            let Function { place, name, .. } = &self.functions[f];
            full_name(self.files[place.file].package, &place.owner, name)
        };
        for (explicit, names) in self.meanings(place, name) {
            let found: Vec<usize> = candidates.iter().copied().filter(|&f| names.contains(&full(f))).collect();
            match self.nearest(place.file, found, at) {
                Found::None if !explicit => {}
                found => return found,
            }
        }
        if !members {
            return Found::None;
        }
        let members = candidates.into_iter().filter(|&f| !self.functions[f].place.owner.is_empty()).collect();
        self.nearest(place.file, members, at)
    }

    /// The text of a string expression. A part only known at run time is a [`hole`] with `holes`, else there is none.
    pub fn text(
        &self,
        place: &Place<'a>,
        node: Node<'a>,
        holes: bool,
        local: &mut dyn FnMut(Part<'a>) -> Local,
    ) -> Option<String> {
        self.text_at(place, node, holes, 0, local)
    }

    /// [`Index::text_at`], or a hole for a part of a longer text.
    fn part(
        &self,
        place: &Place<'a>,
        node: Node<'a>,
        holes: bool,
        depth: usize,
        local: &mut dyn FnMut(Part<'a>) -> Local,
    ) -> Option<String> {
        let text = self.text_at(place, node, holes, depth + 1, local);
        text.or_else(|| holes.then(|| hole(self.files[place.file].text(node))))
    }

    fn text_at(
        &self,
        place: &Place<'a>,
        node: Node<'a>,
        holes: bool,
        depth: usize,
        local: &mut dyn FnMut(Part<'a>) -> Local,
    ) -> Option<String> {
        if depth > MAX_DEPTH {
            return None;
        }
        let file = &self.files[place.file];
        match node.kind() {
            "string_literal" | "multiline_string_literal" => {
                let mut out = String::new();
                let mut read = node.start_byte();
                for piece in children(node) {
                    match piece.kind() {
                        "interpolation" => out += &self.part(place, *children(piece).first()?, holes, depth, local)?,
                        "escape_sequence" => out.extend(unescaped(file.text(piece))),
                        _ if piece.end_byte() <= read => {}
                        // The grammar takes the `$name` of a string for the text `$` and a text that starts with the name.
                        _ => {
                            let text = file.text.get(piece.start_byte().max(read)..piece.end_byte())?;
                            let after = file.text.get(piece.end_byte()..node.end_byte())?;
                            match variable(after).filter(|_| text == "$") {
                                Some(name) => {
                                    read = piece.end_byte() + name.len();
                                    let value = self.named_text(place, name, node, holes, depth, local);
                                    out += &value.or_else(|| holes.then(|| hole(name)))?;
                                }
                                None => out += text,
                            }
                        }
                    }
                }
                Some(out)
            }
            "binary_expression" if node.child_by_field_name("operator").is_some_and(|o| o.kind() == "+") => {
                let left = self.part(place, node.child_by_field_name("left")?, holes, depth, local)?;
                Some(left + &self.part(place, node.child_by_field_name("right")?, holes, depth, local)?)
            }
            "parenthesized_expression" => self.text_at(place, *children(node).first()?, holes, depth + 1, local),
            "number_literal" => Some(file.text(node).to_owned()),
            "identifier" | "navigation_expression" => {
                self.named_text(place, file.text(node), node, holes, depth, local)
            }
            "call_expression" => match local(Part::Call(node)) {
                Local::Text(text) => Some(text),
                _ => None,
            },
            _ => None,
        }
    }

    fn named_text(
        &self,
        place: &Place<'a>,
        name: &'a str,
        node: Node<'a>,
        holes: bool,
        depth: usize,
        local: &mut dyn FnMut(Part<'a>) -> Local,
    ) -> Option<String> {
        match local(Part::Name(name, node)) {
            Local::Text(text) => Some(text),
            Local::Unknown => None,
            Local::Absent => {
                let property = self.property(place, name.strip_prefix("this.").unwrap_or(name))?;
                self.text_at(&property.place, property.value?, holes, depth + 1, &mut |_| Local::Absent)
            }
        }
    }
}

/// The variable a text starts with, after its `$`.
fn variable(text: &str) -> Option<&str> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let name = &text[..text.find(|c| !word(c)).unwrap_or(text.len())];
    name.starts_with(|c: char| word(c) && !c.is_numeric()).then_some(name)
}

fn unescaped(sequence: &str) -> Option<char> {
    let rest = sequence.strip_prefix('\\')?;
    if let Some(code) = rest.strip_prefix('u') {
        return char::from_u32(u32::from_str_radix(code, 16).ok()?);
    }
    rest.chars().next().map(|c| match c {
        't' => '\t',
        'n' => '\n',
        'r' => '\r',
        'b' => '\u{8}',
        c => c,
    })
}
