//! Protocol Buffers. protox compiles the file with what it imports and says what protoc would refuse; a small tolerant
//! reader here knows where every name stands, also in a file that does not compile.

use crate::names::Names;
use crate::value::Span;
use crate::{Context, Item, ItemKind, Problem, Severity, Target};
use miette::Diagnostic;
use protox::Compiler;
use protox::file::{ChainFileResolver, File, FileResolver, GoogleFileResolver};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

const SCALARS: [(&str, &str); 15] = [
    ("double", "64-bit floating point."),
    ("float", "32-bit floating point."),
    ("int32", "Variable length; inefficient for negative numbers: use `sint32` for them."),
    ("int64", "Variable length; inefficient for negative numbers: use `sint64` for them."),
    ("uint32", "Variable length, unsigned."),
    ("uint64", "Variable length, unsigned."),
    ("sint32", "Variable length, efficient for negative numbers."),
    ("sint64", "Variable length, efficient for negative numbers."),
    ("fixed32", "Always four bytes; better than `uint32` for numbers over 2²⁸."),
    ("fixed64", "Always eight bytes; better than `uint64` for numbers over 2⁵⁶."),
    ("sfixed32", "Always four bytes, signed."),
    ("sfixed64", "Always eight bytes, signed."),
    ("bool", "`true` or `false`."),
    ("string", "UTF-8 text."),
    ("bytes", "Any bytes."),
];

/// Imports followed for one file.
const MAX_FILES: usize = 400;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Word,
    Number,
    Text,
    Sign,
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    span: Span,
}

fn tokens(text: &str) -> Vec<Token> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let start = at;
        let rest = &text[at..];
        let c = rest.chars().next().unwrap_or(' ');
        if c.is_whitespace() {
            at += c.len_utf8();
        } else if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with("/*") {
            at += rest.find("*/").map_or(rest.len(), |i| i + 2);
        } else if c == '"' || c == '\'' {
            at += 1;
            while at < bytes.len() && bytes[at] != c as u8 && bytes[at] != b'\n' {
                at += if bytes[at] == b'\\' { 2 } else { 1 };
            }
            at = (at + 1).min(text.len());
            while !text.is_char_boundary(at) {
                at += 1;
            }
            out.push(Token { kind: TokenKind::Text, span: start..at });
        } else if c.is_ascii_alphanumeric()
            || c == '_'
            || c == '.' && rest[1..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            // A dotted name is one word.
            at += rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')).unwrap_or(rest.len());
            let kind = if c.is_ascii_digit() { TokenKind::Number } else { TokenKind::Word };
            out.push(Token { kind, span: start..at });
        } else {
            at += c.len_utf8();
            out.push(Token { kind: TokenKind::Sign, span: start..at });
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Message,
    Enum,
    Service,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Self::Message => "message",
            Self::Enum => "enum",
            Self::Service => "service",
        }
    }
}

#[derive(Clone, Debug)]
struct Declaration {
    kind: Kind,
    /// With the package and the messages around it, without a leading dot.
    full: String,
    name: Span,
    whole: Span,
}

/// A type written in a field, an rpc or an `extend`.
#[derive(Clone, Debug)]
struct Use {
    span: Span,
    scope: String,
}

#[derive(Clone, Debug)]
struct Numbered {
    owner: usize,
    name: Span,
    number: Span,
    value: i64,
    in_enum: bool,
}

#[derive(Default)]
struct Outline {
    package: String,
    imports: Vec<(Span, String, bool)>,
    declarations: Vec<Declaration>,
    uses: Vec<Use>,
    numbered: Vec<Numbered>,
    /// `reserved "a", b;` with the body it is in.
    reserved: Vec<(usize, String)>,
    /// `option allow_alias = true;` in these bodies.
    aliases: HashSet<usize>,
}

fn joined(scope: &str, name: &str) -> String {
    if scope.is_empty() { name.to_owned() } else { format!("{scope}.{name}") }
}

fn number(text: &str) -> Option<i64> {
    match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => i64::from_str_radix(hex, 16).ok(),
        None => text.parse().ok(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Body {
    Message,
    Enum,
    Service,
    /// Its fields belong to the message around it.
    Fields,
    Other,
}

struct Reader<'t> {
    text: &'t str,
    tokens: Vec<Token>,
    at: usize,
    out: Outline,
    bodies: usize,
}

impl<'t> Reader<'t> {
    fn word(&self, ahead: usize) -> &'t str {
        self.tokens.get(self.at + ahead).map_or("", |t| &self.text[t.span.clone()])
    }

    fn kind(&self, ahead: usize) -> Option<TokenKind> {
        self.tokens.get(self.at + ahead).map(|t| t.kind)
    }

    fn span(&self, ahead: usize) -> Span {
        self.tokens.get(self.at + ahead).map_or(self.text.len()..self.text.len(), |t| t.span.clone())
    }

    fn body(&mut self, body: Body, scope: &str, owner: usize) {
        while self.at < self.tokens.len() {
            let before = self.at;
            if self.word(0) == "}" {
                self.at += 1;
                return;
            }
            self.statement(body, scope, owner);
            if self.at == before {
                self.at += 1;
            }
        }
    }

    /// Past the `;` of the statement, or up to the `}` of the body.
    fn finish(&mut self) {
        let mut depth = 0;
        while self.at < self.tokens.len() {
            match self.word(0) {
                ";" if depth == 0 => {
                    self.at += 1;
                    return;
                }
                "{" | "[" | "(" => depth += 1,
                "}" if depth == 0 => return,
                "}" | "]" | ")" => depth -= 1,
                _ => {}
            }
            self.at += 1;
        }
    }

    fn declared(&mut self, kind: Kind, scope: &str) {
        let start = self.span(0).start;
        let (name, span) = (self.word(1), self.span(1));
        if self.kind(1) != Some(TokenKind::Word) || self.word(2) != "{" {
            self.at += 1;
            return self.finish();
        }
        let full = joined(scope, name);
        let index = self.out.declarations.len();
        self.out.declarations.push(Declaration { kind, full: full.clone(), name: span, whole: start..start });
        self.at += 3;
        self.bodies += 1;
        let owner = self.bodies;
        let body = match kind {
            Kind::Message => Body::Message,
            Kind::Enum => Body::Enum,
            Kind::Service => Body::Service,
        };
        self.body(body, &full, owner);
        let end = self.tokens[..self.at].last().map_or(start, |t| t.span.end);
        self.out.declarations[index].whole = start..end;
    }

    fn used(&mut self, ahead: usize, scope: &str) {
        let span = self.span(ahead);
        if self.kind(ahead) == Some(TokenKind::Word) && !SCALARS.iter().any(|(n, _)| *n == self.word(ahead)) {
            self.out.uses.push(Use { span, scope: scope.to_owned() });
        }
    }

    fn statement(&mut self, body: Body, scope: &str, owner: usize) {
        let first = self.word(0);
        let nests = matches!(body, Body::Other | Body::Message);
        match first {
            "message" if nests && self.word(2) == "{" => return self.declared(Kind::Message, scope),
            "enum" if nests && self.word(2) == "{" => return self.declared(Kind::Enum, scope),
            "service" if body == Body::Other => return self.declared(Kind::Service, scope),
            "package" if body == Body::Other => {
                self.out.package = self.word(1).to_owned();
                return self.finish();
            }
            "import" if body == Body::Other => {
                let public = self.word(1) == "public";
                let ahead = if self.kind(1) == Some(TokenKind::Text) { 1 } else { 2 };
                if self.kind(ahead) == Some(TokenKind::Text) {
                    let name = self.word(ahead).trim_matches(['"', '\'']).to_owned();
                    self.out.imports.push((self.span(ahead), name, public));
                }
                return self.finish();
            }
            "option" if self.word(1) != "=" => {
                if self.word(1) == "allow_alias" && self.word(3) == "true" {
                    self.out.aliases.insert(owner);
                }
                return self.finish();
            }
            "oneof" if body == Body::Message && self.word(2) == "{" => {
                self.at += 3;
                return self.body(Body::Fields, scope, owner);
            }
            "extend" if nests && self.word(2) == "{" => {
                self.used(1, scope);
                self.at += 3;
                // Numbers of extensions belong to the extended message.
                self.bodies += 1;
                return self.body(Body::Fields, scope, self.bodies);
            }
            "reserved" | "extensions" if matches!(body, Body::Message | Body::Enum) && self.word(1) != "=" => {
                let mut ahead = 1;
                while first == "reserved" && !matches!(self.word(ahead), "" | ";" | "}") {
                    if matches!(self.kind(ahead), Some(TokenKind::Text | TokenKind::Word)) {
                        let name = self.word(ahead).trim_matches(['"', '\'']).to_owned();
                        self.out.reserved.push((owner, name));
                    }
                    ahead += 1;
                }
                return self.finish();
            }
            "rpc" if body == Body::Service => {
                let mut ahead = 2;
                while !matches!(self.word(ahead), "" | ";" | "{" | "}") {
                    if self.word(ahead) == "(" {
                        let stream = self.word(ahead + 1) == "stream" && self.word(ahead + 2) != ")";
                        self.used(ahead + if stream { 2 } else { 1 }, scope);
                    }
                    ahead += 1;
                }
                // The file may end in the middle of it.
                self.at = (self.at + ahead).min(self.tokens.len());
                if self.word(0) == "{" {
                    self.at += 1;
                    self.body(Body::Service, scope, owner);
                }
                return;
            }
            _ => {}
        }
        match body {
            Body::Enum => {
                let minus = usize::from(self.word(2) == "-");
                if self.word(1) == "="
                    && self.kind(2 + minus) == Some(TokenKind::Number)
                    && let Some(value) = number(self.word(2 + minus))
                {
                    let (name, end) = (self.span(0), self.span(2 + minus).end);
                    let value = if minus == 1 { -value } else { value };
                    self.out.numbered.push(Numbered {
                        owner,
                        name,
                        number: self.span(2).start..end,
                        value,
                        in_enum: true,
                    });
                }
            }
            Body::Message | Body::Fields => {
                let before = self.at;
                self.field(scope, owner);
                // A group was read with its body.
                if self.at > before + 1 {
                    return;
                }
            }
            _ => {}
        }
        self.finish();
    }

    fn field(&mut self, scope: &str, owner: usize) {
        if matches!(self.word(0), "optional" | "required" | "repeated")
            && self.word(1) != "="
            && self.kind(1) == Some(TokenKind::Word)
        {
            self.at += 1;
        }
        // A group is a field and a message at once.
        if self.word(0) == "group" && self.word(2) == "=" && self.word(4) == "{" {
            let (name, span) = (self.word(1), self.span(1));
            let whole = self.span(0).start..self.span(4).end;
            let full = joined(scope, name);
            self.out.declarations.push(Declaration { kind: Kind::Message, full: full.clone(), name: span, whole });
            self.at += 5;
            self.bodies += 1;
            return self.body(Body::Message, &full, self.bodies);
        }
        let name = if self.word(0) == "map" && self.word(1) == "<" {
            self.used(4, scope);
            6
        } else {
            self.used(0, scope);
            1
        };
        if self.word(name + 1) == "="
            && self.kind(name + 2) == Some(TokenKind::Number)
            && let Some(value) = number(self.word(name + 2))
        {
            let entry = Numbered { owner, name: self.span(name), number: self.span(name + 2), value, in_enum: false };
            self.out.numbered.push(entry);
        }
    }
}

fn outline(text: &str) -> Outline {
    if crate::too_deep(text).is_some() {
        return Outline::default();
    }
    let mut reader = Reader { text, tokens: tokens(text), at: 0, out: Outline::default(), bodies: 0 };
    // The package may come after a declaration; it counts for the whole file.
    let at = reader.tokens.iter().position(|t| &text[t.span.clone()] == "package");
    let package =
        at.and_then(|i| reader.tokens.get(i + 1)).map(|t| text[t.span.clone()].to_owned()).unwrap_or_default();
    while reader.at < reader.tokens.len() {
        reader.body(Body::Other, &package, 0);
    }
    reader.out.package = package;
    reader.out
}

/// A file a proto imports, directly or through another one.
struct Imported {
    name: String,
    /// Empty for the files that come with the compiler.
    path: PathBuf,
    text: String,
    outline: Outline,
}

/// The files `outline` sees: its imports, and what those import publicly.
fn imported(outline: &Outline, context: &Context<'_>) -> Vec<Imported> {
    let mut out: Vec<Imported> = Vec::new();
    let mut seen = HashSet::new();
    let mut queue: VecDeque<String> = outline.imports.iter().map(|(_, name, _)| name.clone()).collect();
    while let Some(name) = queue.pop_front() {
        if out.len() >= MAX_FILES || !seen.insert(name.clone()) {
            continue;
        }
        let Some(file) = load(&name, context) else { continue };
        queue.extend(file.outline.imports.iter().filter(|(.., public)| *public).map(|(_, name, _)| name.clone()));
        out.push(file);
    }
    out
}

fn load(name: &str, context: &Context<'_>) -> Option<Imported> {
    if let Some((path, text)) = (context.import)(name) {
        return Some(Imported { name: name.to_owned(), path, outline: outline(&text), text });
    }
    // `google/protobuf/*.proto` are part of the compiler, as descriptors.
    let file = GoogleFileResolver::new().open_file(name).ok()?;
    let file = file.file_descriptor_proto();
    let mut outline = Outline { package: file.package().to_owned(), ..Outline::default() };
    let mut add = |kind, name: &str| {
        outline.declarations.push(Declaration { kind, full: joined(file.package(), name), name: 0..0, whole: 0..0 });
    };
    file.message_type.iter().for_each(|m| add(Kind::Message, m.name()));
    file.enum_type.iter().for_each(|e| add(Kind::Enum, e.name()));
    Some(Imported { name: name.to_owned(), path: PathBuf::new(), text: String::new(), outline })
}

/// The name a type written in `scope` stands for, by the rules of the language: the innermost scope first.
fn resolve<'d>(written: &str, scope: &str, known: &HashMap<&'d str, usize>) -> Option<(&'d str, usize)> {
    if let Some(full) = written.strip_prefix('.') {
        return known.get_key_value(full).map(|(k, v)| (*k, *v));
    }
    let mut scope = Some(scope);
    while let Some(at) = scope {
        if let Some((name, index)) = known.get_key_value(joined(at, written).as_str()) {
            return Some((name, *index));
        }
        scope = if at.is_empty() { None } else { Some(at.rsplit_once('.').map_or("", |(outer, _)| outer)) };
    }
    None
}

/// What protox says, with the places in this file.
fn compile(text: &str, context: &Context<'_>) -> Vec<Problem> {
    // The name only has to differ from every import.
    let name = "\u{1}this.proto";
    let mut chain = ChainFileResolver::new();
    // The compiler keeps its resolver, so the files are read ahead.
    let mut files: HashMap<String, String> = HashMap::from([(name.to_owned(), text.to_owned())]);
    let mut queue: Vec<String> = outline(text).imports.into_iter().map(|(_, n, _)| n).collect();
    while let Some(next) = queue.pop() {
        if files.contains_key(&next) || files.len() > MAX_FILES {
            continue;
        }
        if let Some((_, text)) = (context.import)(&next) {
            if crate::too_deep(&text).is_some() {
                return Vec::new();
            }
            queue.extend(outline(&text).imports.into_iter().map(|(_, n, _)| n));
            files.insert(next, text);
        }
    }
    chain.add(Loaded(files));
    chain.add(GoogleFileResolver::new());
    let mut compiler = Compiler::with_file_resolver(chain);
    let Err(error) = compiler.open_file(name) else { return Vec::new() };
    let mut out = Vec::new();
    let own = error.file().is_none_or(|f| f == name);
    if !own {
        return out;
    }
    let mut add = |d: &dyn Diagnostic| {
        let message = capital(&d.to_string());
        let mut labels = d.labels().into_iter().flatten();
        let span = labels.next().map(|l| l.offset()..l.offset() + l.len()).filter(|s| text.get(s.clone()).is_some());
        out.push(Problem::error(widened(text, span.unwrap_or(0..0)), message, "protobuf"));
    };
    let related: Vec<&dyn Diagnostic> = error.related().into_iter().flatten().collect();
    if related.is_empty() {
        add(&error);
    }
    related.into_iter().for_each(add);
    out
}

struct Loaded(HashMap<String, String>);

impl FileResolver for Loaded {
    fn open_file(&self, name: &str) -> Result<File, protox::Error> {
        match self.0.get(name) {
            Some(text) => File::from_source(name, text),
            None => Err(protox::Error::file_not_found(name)),
        }
    }
}

/// A place nothing is at (the end of the file) marks the last word before it.
fn widened(text: &str, span: Span) -> Span {
    if !span.is_empty() {
        return span;
    }
    let end = text[..span.start].trim_end().len();
    let start = text[..end].char_indices().next_back().map_or(0, |(i, _)| i);
    if start < end { start..end } else { 0..text.chars().next().map_or(0, char::len_utf8) }
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

pub fn check(text: &str, context: &Context<'_>) -> Vec<Problem> {
    if let Some(at) = crate::too_deep(text) {
        return vec![crate::depth_problem(at)];
    }
    let outline = outline(text);
    let mut out = Vec::new();
    // All of them, where the compiler stops at the first.
    let mut numbers: HashMap<(usize, i64), &Numbered> = HashMap::new();
    let mut names: HashMap<(usize, &str), ()> = HashMap::new();
    for entry in &outline.numbered {
        let what = if entry.in_enum { "Value" } else { "Field number" };
        if !outline.aliases.contains(&entry.owner)
            && let Some(first) = numbers.insert((entry.owner, entry.value), entry)
        {
            let by = &text[first.name.clone()];
            out.push(Problem::error(
                entry.number.clone(),
                format!("{what} {} is already used by `{by}`.", entry.value),
                "duplicate-number",
            ));
        }
        let name = &text[entry.name.clone()];
        if names.insert((entry.owner, name), ()).is_some() {
            out.push(Problem::error(entry.name.clone(), format!("`{name}` is already declared."), "duplicate-name"));
        }
        if outline.reserved.iter().any(|(owner, reserved)| *owner == entry.owner && reserved == name) {
            out.push(Problem::error(entry.name.clone(), format!("The name `{name}` is reserved."), "reserved-name"));
        }
        if !entry.in_enum && !(1..=536_870_911).contains(&entry.value) {
            out.push(Problem::error(
                entry.number.clone(),
                "A field number is between 1 and 536870911.",
                "field-number",
            ));
        } else if !entry.in_enum && (19_000..20_000).contains(&entry.value) {
            out.push(Problem::error(
                entry.number.clone(),
                "Numbers 19000 to 19999 are reserved for Protocol Buffers itself.",
                "field-number",
            ));
        }
    }
    let mut missing = false;
    for (span, name, _) in &outline.imports {
        if load(name, context).is_none() {
            missing = true;
            out.push(Problem::error(span.clone(), format!("Import not found: {name}."), "import"));
        }
    }
    let files = imported(&outline, context);
    let known = known(&outline, &files);
    for used in &outline.uses {
        let name = &text[used.span.clone()];
        // A type of an import that is not there would be reported once per use.
        if !missing && resolve(name, &used.scope, &known).is_none() {
            out.push(Problem::error(used.span.clone(), format!("Unknown type `{name}`."), "unknown-type"));
        }
    }
    for problem in compile(text, context) {
        let known = |p: &Problem| p.span.start <= problem.span.end && problem.span.start <= p.span.end;
        let import = problem.message.contains("not found") && missing;
        if !import && !out.iter().any(known) && !(missing && out.iter().any(|p| p.severity == Severity::Error)) {
            out.push(problem);
        }
    }
    for (span, name, public) in &outline.imports {
        let Some(file) = files
            .iter()
            .find(|f| f.name == *name)
            .filter(|_| !public && out.iter().all(|p| p.severity != Severity::Error))
        else {
            continue;
        };
        // What it brings: its own names and those of its public imports.
        let mut brings: HashSet<&str> = file.outline.declarations.iter().map(|d| d.full.as_str()).collect();
        for inner in imported(&file.outline, context) {
            let shared = files.iter().find(|f| f.name == inner.name);
            brings.extend(shared.into_iter().flat_map(|f| f.outline.declarations.iter().map(|d| d.full.as_str())));
        }
        let used = outline
            .uses
            .iter()
            .any(|u| resolve(&text[u.span.clone()], &u.scope, &known).is_some_and(|(full, _)| brings.contains(full)));
        // Options are declared in files too, and used by names in brackets.
        let options = text.contains("(") && file.text.contains("extend ");
        if !used && !options {
            out.push(Problem::warning(span.clone(), format!("Unused import: {name}."), "unused-import"));
        }
    }
    out.sort_by_key(|p| p.span.start);
    out
}

/// Every type by its full name; the index of its file, 0 for this one.
fn known<'d>(own: &'d Outline, files: &'d [Imported]) -> HashMap<&'d str, usize> {
    let mut known = HashMap::new();
    let all = files.iter().enumerate().map(|(i, f)| (i + 1, &f.outline)).chain([(0, own)]);
    for (index, outline) in all {
        for d in outline.declarations.iter().filter(|d| d.kind != Kind::Service) {
            known.insert(d.full.as_str(), index);
        }
    }
    known
}

pub fn definition(text: &str, offset: usize, context: &Context<'_>) -> Option<Target> {
    let outline = outline(text);
    let on = |s: &Span| s.start <= offset && offset <= s.end;
    if let Some((_, name, _)) = outline.imports.iter().find(|(span, ..)| on(span)) {
        let (path, text) = (context.import)(name)?;
        return Some(Target { file: Some((path, text.into())), span: 0..0 });
    }
    let files = imported(&outline, context);
    let (full, file) = resolved(text, offset, &outline, &files)?;
    let find = |o: &Outline| o.declarations.iter().find(|d| d.full == full).map(|d| d.name.clone());
    if file == 0 {
        return Some(Target { file: None, span: find(&outline)? });
    }
    let file = &files[file - 1];
    let span = find(&file.outline)?;
    (!file.path.as_os_str().is_empty())
        .then(|| Target { file: Some((file.path.clone(), file.text.as_str().into())), span })
}

/// The full name of the type written or declared at `offset`, with its file.
fn resolved(text: &str, offset: usize, own: &Outline, files: &[Imported]) -> Option<(String, usize)> {
    let on = |s: &Span| s.start <= offset && offset <= s.end;
    if let Some(d) = own.declarations.iter().find(|d| on(&d.name)) {
        return Some((d.full.clone(), 0));
    }
    let used = own.uses.iter().find(|u| on(&u.span))?;
    let known = known(own, files);
    resolve(&text[used.span.clone()], &used.scope, &known).map(|(name, file)| (name.to_owned(), file))
}

/// The comment right above `at`.
fn comment(text: &str, at: usize) -> String {
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let mut lines: Vec<&str> = Vec::new();
    let mut block = false;
    for l in text[..line].lines().rev() {
        let l = l.trim();
        block |= l.ends_with("*/");
        if !block && !l.starts_with("//") {
            break;
        }
        lines.push(l.trim_start_matches(['/', '*']).trim_end_matches("*/").trim());
        if l.starts_with("/*") {
            break;
        }
    }
    lines.reverse();
    lines.join("\n").trim().to_owned()
}

pub fn hover(text: &str, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
    let outline = outline(text);
    let token = tokens(text)
        .into_iter()
        .find(|t| t.span.start <= offset && offset <= t.span.end && t.kind == TokenKind::Word)?;
    if let Some((name, about)) = SCALARS.iter().find(|(name, _)| *name == &text[token.span.clone()]) {
        return Some((token.span, format!("**{name}**\n\n{about}")));
    }
    let files = imported(&outline, context);
    let (full, file) = resolved(text, offset, &outline, &files)?;
    let (source, outline) =
        if file == 0 { (text, &outline) } else { (files[file - 1].text.as_str(), &files[file - 1].outline) };
    let d = outline.declarations.iter().find(|d| d.full == full)?;
    if source.is_empty() {
        return Some((token.span, format!("`{full}`")));
    }
    // The declaration as written, unless it is long.
    let body = &source[d.whole.clone()];
    let shown = match body.lines().count() {
        0..=25 => body.to_owned(),
        _ => format!("{}\n  …\n}}", body.lines().take(24).collect::<Vec<_>>().join("\n")),
    };
    let note = comment(source, d.whole.start);
    let head = format!("`{full}`");
    Some((
        token.span,
        format!("```protobuf\n{shown}\n```\n\n{head}{}", if note.is_empty() { note } else { format!("\n\n{note}") }),
    ))
}

pub fn names(text: &str) -> Vec<Names> {
    let outline = outline(text);
    let known = known(&outline, &[]);
    let mut out: Vec<Names> = outline
        .declarations
        .iter()
        .map(|d| Names { name: d.full.clone(), kind: d.kind.word(), declared: vec![d.name.clone()], used: Vec::new() })
        .collect();
    for used in &outline.uses {
        let Some((full, _)) = resolve(&text[used.span.clone()], &used.scope, &known) else { continue };
        if let Some(names) = out.iter_mut().find(|n| n.name == full) {
            // Only the last part of a qualified name is the type's own.
            let last = text[used.span.clone()].rfind('.').map_or(0, |i| i + 1);
            names.used.push(used.span.start + last..used.span.end);
        }
    }
    out
}

pub fn complete(text: &str, offset: usize, context: &Context<'_>) -> Vec<Item> {
    let all = tokens(text);
    if all.iter().any(|t| {
        t.kind != TokenKind::Text && t.span.contains(&offset) && t.span.start < offset && t.kind == TokenKind::Number
    }) {
        return Vec::new();
    }
    let line = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    if text[line..offset].contains("//") {
        return Vec::new();
    }
    let item = |label: &str, kind, about: Option<String>, insert: String, replace: &Span| Item {
        label: label.into(),
        kind,
        detail: None,
        documentation: about.filter(|a| !a.is_empty()),
        insert,
        replace: replace.clone(),
        deprecated: false,
        required: false,
    };
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.';
    let start = offset - text[line..offset].chars().rev().take_while(|c| word(*c)).count();
    let end = offset + text[offset..].find(|c| !word(c)).unwrap_or(text.len() - offset);
    let replace = start..end;
    let before: Vec<&Token> = all.iter().filter(|t| t.span.end <= start).collect();
    let last = before.last().map_or("", |t| &text[t.span.clone()]);
    let statement = text[line..start].trim();
    if statement.starts_with("import") {
        let Some(quote) = text[line..offset].find(['"', '\'']).map(|i| line + i) else {
            return ["public", "weak"].map(|w| item(w, ItemKind::Keyword, None, format!("{w} "), &replace)).into();
        };
        let stop = offset + text[offset..].find(['"', '\'', '\n', ';']).unwrap_or(text.len() - offset);
        let mut files = (context.imports)();
        files.extend(
            ["any", "duration", "empty", "field_mask", "struct", "timestamp", "wrappers"]
                .map(|n| format!("google/protobuf/{n}.proto")),
        );
        files.dedup();
        let has: Vec<String> = outline(text).imports.into_iter().map(|(_, n, _)| n).collect();
        return files
            .into_iter()
            .filter(|f| !has.contains(f))
            .map(|f| item(&f, ItemKind::File, None, f.clone(), &(quote + 1..stop)))
            .collect();
    }
    if text[line..offset].matches('"').count() % 2 == 1 {
        return Vec::new();
    }
    // The braces around the caret, by the word that opened each.
    let mut open: Vec<&str> = Vec::new();
    let mut scope: Vec<&str> = Vec::new();
    let mut head: Vec<&str> = Vec::new();
    for t in &before {
        match &text[t.span.clone()] {
            "{" => {
                open.push(head.first().copied().unwrap_or(""));
                scope.push(head.get(1).copied().unwrap_or(""));
                head.clear();
            }
            "}" => {
                open.pop();
                scope.pop();
                head.clear();
            }
            ";" => head.clear(),
            word => head.push(word),
        }
    }
    let keywords = |words: &[(&str, &str)]| -> Vec<Item> {
        words.iter().map(|(w, insert)| item(w, ItemKind::Keyword, None, (*insert).to_owned(), &replace)).collect()
    };
    let types = |scalars: bool| {
        let outline = outline(text);
        let files = imported(&outline, context);
        let known = known(&outline, &files);
        let inner: Vec<&str> = open.iter().zip(&scope).filter(|(o, _)| **o == "message").map(|(_, s)| *s).collect();
        let around = inner.iter().fold(outline.package.clone(), |at, name| joined(&at, name));
        let mut out: Vec<Item> = Vec::new();
        let mut all: Vec<(&str, usize)> = known.iter().map(|(n, f)| (*n, *f)).collect();
        all.sort_by_key(|(name, file)| (*file, *name));
        for (full, file) in all {
            // The shortest way to write it here.
            let parts: Vec<&str> = full.split('.').collect();
            let short = (0..parts.len())
                .rev()
                .map(|i| parts[i..].join("."))
                .find(|s| resolve(s, &around, &known).is_some_and(|(found, _)| found == full));
            let name = short.unwrap_or_else(|| format!(".{full}"));
            let (source, of) =
                if file == 0 { (text, &outline) } else { (files[file - 1].text.as_str(), &files[file - 1].outline) };
            let about = of.declarations.iter().find(|d| d.full == full).map(|d| comment(source, d.whole.start));
            out.push(Item {
                detail: Some(full.to_owned()),
                ..item(&name, ItemKind::Type, about, name.clone(), &replace)
            });
        }
        if scalars {
            out.extend(
                SCALARS
                    .iter()
                    .map(|(n, about)| item(n, ItemKind::Keyword, Some((*about).to_owned()), (*n).to_owned(), &replace)),
            );
        }
        out
    };
    let place = open.last().copied().unwrap_or("");
    match place {
        "" if head.is_empty() => keywords(&[
            ("syntax", "syntax = \"proto3\";"),
            ("edition", "edition = \"2023\";"),
            ("package", "package $1;"),
            ("import", "import \"$1\";"),
            ("option", "option $1 = $2;"),
            ("message", "message ${1:Name} {\n  $2\n}"),
            ("enum", "enum ${1:Name} {\n  ${2:NAME}_UNSPECIFIED = 0;\n}"),
            ("service", "service ${1:Name} {\n  $2\n}"),
            ("extend", "extend ${1:Type} {\n  $2\n}"),
        ]),
        "message" | "oneof" | "extend" => {
            let label = matches!(head.first().copied(), Some("optional" | "required" | "repeated"));
            let in_map = head.first() == Some(&"map");
            if head.is_empty() || label && head.len() == 1 || in_map && last == "," {
                let mut out = types(true);
                if head.is_empty() && place == "message" {
                    out.extend(keywords(&[
                        ("optional", "optional "),
                        ("repeated", "repeated "),
                        ("map", "map<${1:string}, ${2:string}> ${3:name} = $4;"),
                        ("oneof", "oneof ${1:name} {\n  $2\n}"),
                        ("message", "message ${1:Name} {\n  $2\n}"),
                        ("enum", "enum ${1:Name} {\n  ${2:NAME}_UNSPECIFIED = 0;\n}"),
                        ("reserved", "reserved $1;"),
                        ("option", "option $1 = $2;"),
                    ]));
                }
                return out;
            }
            if last == "=" {
                // The next free number of the message.
                let outline = outline(text);
                let owner = outline.numbered.iter().rev().find(|n| n.name.end <= start).map(|n| n.owner);
                let max =
                    outline.numbered.iter().filter(|n| Some(n.owner) == owner && !n.in_enum).map(|n| n.value).max();
                let next = max.unwrap_or(0) + 1;
                return vec![item(
                    &next.to_string(),
                    ItemKind::Value,
                    Some("The next free number".into()),
                    format!("{next};"),
                    &replace,
                )];
            }
            Vec::new()
        }
        "service" => {
            if head.is_empty() {
                return keywords(&[
                    ("rpc", "rpc ${1:Method}(${2:Request}) returns (${3:Response});"),
                    ("option", "option $1 = $2;"),
                ]);
            }
            if last == "(" {
                let mut out = types(false);
                out.retain(|i| i.kind == ItemKind::Type);
                out.extend(keywords(&[("stream", "stream ")]));
                return out;
            }
            if last == "stream" { types(false) } else { Vec::new() }
        }
        _ => Vec::new(),
    }
}
