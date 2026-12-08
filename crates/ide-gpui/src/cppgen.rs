//! C / C++ code the editor writes from the text alone (web `editor/lsp/semantic/cpp/generate.ts`,
//! `unimplemented.ts`, `scan.ts`): Generate in a class or struct (a constructor, getters, setters, equality
//! and stream output operators, written at the end of its body in a `public:` section), and the functions
//! declared without a body, whose missing definitions Create Definition and Implement Inline write.
//!
//! Offsets are byte offsets in the text; comments, literals and preprocessor lines are masked first so
//! braces and semicolons can be counted.

use regex::Regex;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

macro_rules! pattern {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| re($re));
    };
}

/// `text` with comments, string and character literals replaced by spaces (same offsets), and preprocessor
/// lines blanked.
pub fn mask_code(text: &str) -> String {
    let b = text.as_bytes();
    let mut out = b.to_vec();
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for byte in &mut out[from.min(b.len())..to.min(b.len())] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    let find = |what: &[u8], from: usize| -> Option<usize> {
        (from <= b.len()).then(|| b[from..].windows(what.len()).position(|w| w == what).map(|i| from + i)).flatten()
    };
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let (mut i, mut line_start) = (0, true);
    while i < b.len() {
        let c = b[i];
        if line_start && c == b'#' {
            let mut j = i;
            while j < b.len() && !(b[j] == b'\n' && b[j - 1] != b'\\') {
                j += 1;
            }
            blank(&mut out, i, j);
            i = j;
            continue;
        }
        if c == b'\n' {
            line_start = true;
        } else if c != b' ' && c != b'\t' {
            line_start = false;
        }
        let (next, prev) = (b.get(i + 1).copied(), i.checked_sub(1).map(|p| b[p]));
        if c == b'/' && next == Some(b'/') {
            let end = find(b"\n", i).unwrap_or(b.len());
            blank(&mut out, i, end);
            i = end;
        } else if c == b'/' && next == Some(b'*') {
            let end = find(b"*/", i + 2).map_or(b.len(), |j| j + 2);
            blank(&mut out, i, end);
            i = end;
        } else if c == b'R' && next == Some(b'"') && !prev.is_some_and(word) {
            let delim_len = b[i + 2..].iter().position(|&d| d == b'(' || d.is_ascii_whitespace());
            let delim = delim_len.filter(|&n| b.get(i + 2 + n) == Some(&b'(')).map(|n| &b[i + 2..i + 2 + n]);
            let end = delim
                .and_then(|d| {
                    let close = [b")".as_slice(), d, b"\""].concat();
                    find(&close, i).map(|at| at + d.len() + 2)
                })
                .unwrap_or(b.len());
            blank(&mut out, i + 1, end);
            i = end;
        } else if c == b'"' || (c == b'\'' && !prev.is_some_and(|p| p.is_ascii_hexdigit())) {
            let mut j = i + 1;
            while j < b.len() && b[j] != c && b[j] != b'\n' {
                j += if b[j] == b'\\' { 2 } else { 1 };
            }
            blank(&mut out, i + 1, j.min(b.len()));
            i = j + 1;
        } else {
            i += 1;
        }
    }
    // Only whole characters were blanked: their ends are ASCII.
    String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Index of the first `ch` at bracket depth 0 of `s`.
fn top_level(s: &str, ch: u8) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s.bytes().enumerate() {
        if c == ch && depth == 0 {
            return Some(i);
        }
        if b"(<[{".contains(&c) {
            depth += 1;
        } else if b")>]}".contains(&c) {
            depth = depth.saturating_sub(1);
        }
    }
    None
}

fn split_top_level(s: &str, ch: u8) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = s;
    while let Some(i) = top_level(rest, ch) {
        parts.push(&rest[..i]);
        rest = &rest[i + 1..];
    }
    parts.push(rest);
    parts
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_of(text: &str, at: usize) -> &str {
    let start = line_start(text, at);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    &text[start..end]
}

fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

// ------------------------------------------------------------------ Generate

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub class: bool,
    pub name: String,
    /// Offsets of the body's `{` and `}`.
    pub open: usize,
    pub close: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Field {
    pub name: String,
    /// The declared type with its qualifiers, `*` and `&` (`const std::string &`).
    pub ty: String,
    /// `const` or a reference: no setter.
    pub read_only: bool,
}

const ID: &str = "[A-Za-z_][A-Za-z0-9_]*";

static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"\b(class|struct)\s+(?:(?:alignas\s*\([^)]*\)|\[\[[^\]]*\]\])\s*)*(?:{ID}::)*({ID})(?:\s*<[^{{;]*>)?(?:\s+final)?\s*(?::[^{{;]*)?$"
    ))
});
pattern!(ENUM_RECORD, r"\benum\s+(class|struct)\b");
pattern!(
    SKIP_DECL,
    r"^(using|typedef|friend|static|template|static_assert|enum|class|struct|union|namespace|public|private|protected|virtual|explicit|operator|inline\s+static|constexpr\s+static)\b"
);
pattern!(
    SCALAR,
    r"^(const\s+)?(unsigned\s+|signed\s+)?(bool|char|char8_t|char16_t|char32_t|wchar_t|short|int|long|long\s+long|long\s+int|float|double|long\s+double|size_t|std::size_t|ptrdiff_t|std::ptrdiff_t|u?int(8|16|32|64|ptr|max)?_t|std::u?int(8|16|32|64|ptr|max)?_t|auto)$"
);
pattern!(ATTRIBUTE, r"\[\[[^\]]*\]\]");
pattern!(STATIC, r"\bstatic\b");
pattern!(LEADING_MUTABLE, r"^(mutable|inline)\s+");
pattern!(BIT_FIELD, r":\s*\d+\s*$");
pattern!(ACCESS_LABEL, r"(?:^|\s)(public|private|protected)\s*:$");
static DECLARATOR: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"^(.*?)([*&\s]*)({ID})$")));
static CALLED: LazyLock<Regex> = LazyLock::new(|| re(&format!(r"({ID})\s*\(")));

/// The class or struct whose body contains `pos` (the innermost one).
pub fn enclosing_record(masked: &str, pos: usize) -> Option<Record> {
    let b = masked.as_bytes();
    let mut stack = Vec::new();
    for (i, &c) in b.iter().enumerate().take(pos.min(b.len())) {
        if c == b'{' {
            stack.push(i);
        } else if c == b'}' {
            stack.pop();
        }
    }
    for &open in stack.iter().rev() {
        let start = b[..open].iter().rposition(|c| b";{}".contains(c)).map_or(0, |s| s + 1);
        let header = collapse(&masked[start..open]);
        let Some(m) = HEADER.captures(&header) else { continue };
        // `enum class` / `enum struct` bodies hold enumerators, not members.
        if ENUM_RECORD.is_match(&header) {
            return None;
        }
        let close = matching_brace(b, open)?;
        return Some(Record { class: &m[1] == "class", name: m[2].to_owned(), open, close });
    }
    None
}

fn matching_brace(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &c) in b.iter().enumerate().skip(open) {
        if c == b'{' {
            depth += 1;
        } else if c == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// The statements directly in the body of `rec` (nested bodies left out) with the access each one has, and
/// the access in effect at the end of the body.
fn body_statements(masked: &str, rec: &Record) -> (Vec<(String, &'static str)>, &'static str) {
    let b = masked.as_bytes();
    let mut statements = Vec::new();
    let mut access = if rec.class { "private" } else { "public" };
    let mut depth = 0i32;
    let mut current: Vec<u8> = Vec::new();
    let text = |v: &[u8]| String::from_utf8_lossy(v).into_owned();
    for i in rec.open + 1..rec.close {
        let c = b[i];
        if c == b'{' {
            if depth == 0 {
                current.extend_from_slice(b" {}");
            }
            depth += 1;
            continue;
        }
        if c == b'}' {
            depth -= 1;
            // A function body ends its declaration without `;`; a brace initializer of a constructor's member
            // list (`: x_{x}, y_{y} {}`) is followed by `,` or the body.
            if depth == 0 && top_level(&text(&current), b'(').is_some() {
                let next = (i + 1..rec.close).find(|&n| !b[n].is_ascii_whitespace()).map(|n| b[n]);
                if !next.is_some_and(|n| b"{,;".contains(&n)) {
                    current.clear();
                }
            }
            continue;
        }
        if depth > 0 {
            continue;
        }
        if c == b';' {
            statements.push((text(&current).trim().to_owned(), access));
            current.clear();
            continue;
        }
        current.push(c);
        if c == b':' && b.get(i + 1) != Some(&b':') {
            let now = text(&current);
            if let Some(label) = ACCESS_LABEL.captures(&now) {
                access = match &label[1] {
                    "public" => "public",
                    "private" => "private",
                    _ => "protected",
                };
                current.clear();
            }
        }
    }
    (statements, access)
}

/// The non-static data members of `rec`, in declaration order.
pub fn record_fields(masked: &str, rec: &Record) -> Vec<Field> {
    let mut fields = Vec::new();
    for (text, _) in body_statements(masked, rec).0 {
        let decl = ATTRIBUTE.replace_all(&text, "").trim().to_owned();
        if decl.is_empty() || SKIP_DECL.is_match(&decl) || STATIC.is_match(&decl) {
            continue;
        }
        let decl = LEADING_MUTABLE.replace(&decl, "").into_owned();
        let mut base: Option<String> = None;
        for (k, part) in split_top_level(&decl, b',').into_iter().enumerate() {
            // Leave out the initializer (`= 0`, `{}`) and a bit-field width.
            let mut d = part;
            if let Some(eq) = top_level(d, b'=') {
                d = &d[..eq];
            }
            if let Some(brace) = d.find('{') {
                d = &d[..brace];
            }
            let d = BIT_FIELD.replace(d, "");
            let d = d.trim();
            // Functions and arrays are not fields these generators handle.
            if d.contains('(') || d.contains('[') {
                if k == 0 {
                    break;
                }
                continue;
            }
            let Some(m) = DECLARATOR.captures(d) else { break };
            let ty = if k == 0 { Some(m[1].trim().to_owned()) } else { base.clone() };
            let Some(ty) = ty.filter(|t| !t.is_empty() && !matches!(t.as_str(), "return" | "delete" | "default"))
            else {
                break;
            };
            if k == 0 {
                base = Some(ty.clone());
            }
            let ptr: String = m[2].chars().filter(|c| !c.is_whitespace()).collect();
            let full = if ptr.is_empty() { ty.clone() } else { format!("{ty} {ptr}") };
            let read_only = if is_const(&ty) && !ptr.contains('*') { true } else { ptr.contains('&') };
            fields.push(Field { name: m[3].to_owned(), ty: full, read_only });
        }
    }
    fields
}

fn is_const(ty: &str) -> bool {
    ty.strip_prefix("const").is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// The names of the functions `rec` declares, outside nested bodies (calls made in them don't count).
fn existing_members(masked: &str, rec: &Record) -> HashSet<String> {
    let b = masked.as_bytes();
    let mut top = Vec::new();
    let mut depth = 0i32;
    for &c in &b[rec.open + 1..rec.close] {
        match c {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ if depth == 0 => top.push(c),
            _ => {}
        }
    }
    let top = String::from_utf8_lossy(&top);
    CALLED.captures_iter(&top).map(|m| m[1].to_owned()).collect()
}

/// `m_value`, `mValue`, `_value`, `value_` → `value`.
pub fn base_name(field: &str) -> String {
    let mut s = field;
    if let Some(rest) = s.strip_prefix("m_").filter(|r| r.starts_with(|c: char| c.is_ascii_alphabetic())) {
        s = rest;
    }
    if let Some(rest) = s.strip_prefix('m').filter(|r| r.starts_with(|c: char| c.is_ascii_uppercase())) {
        s = rest;
    }
    let trimmed = s.trim_start_matches('_');
    if trimmed.len() < s.len() && trimmed.starts_with(|c: char| c.is_ascii_alphabetic()) {
        s = trimmed;
    }
    let s = s.trim_end_matches('_');
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => field.to_owned(),
    }
}

fn cap(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map_or_else(String::new, |f| f.to_uppercase().chain(chars).collect())
}

fn is_scalar(ty: &str) -> bool {
    SCALAR.is_match(&collapse(ty)) || ty.ends_with('*')
}

fn is_bool(ty: &str) -> bool {
    matches!(collapse(ty).as_str(), "bool" | "const bool")
}

fn strip_const(ty: &str) -> &str {
    if is_const(ty) { ty["const".len()..].trim_start() } else { ty }
}

/// How a field is passed or returned: by value for scalars and pointers, else by const reference.
fn param_type(f: &Field) -> String {
    let bare = f.ty.strip_suffix('&').map_or(f.ty.as_str(), str::trim_end).trim();
    if bare.ends_with('*') {
        return bare.to_owned();
    }
    if is_scalar(bare) {
        return strip_const(bare).to_owned();
    }
    format!("const {} &", strip_const(bare))
}

fn join(ty: &str, name: &str) -> String {
    if ty.ends_with(['*', '&']) { format!("{ty}{name}") } else { format!("{ty} {name}") }
}

pub fn getter_name(f: &Field) -> String {
    format!("{}{}", if is_bool(&f.ty) { "is" } else { "get" }, cap(&base_name(&f.name)))
}

pub fn setter_name(f: &Field) -> String {
    format!("set{}", cap(&base_name(&f.name)))
}

pub fn constructor_text(rec: &Record, fields: &[Field], indent: &str) -> String {
    let params: Vec<String> = fields.iter().map(|f| join(&param_type(f), &base_name(&f.name))).collect();
    let init: Vec<String> = fields.iter().map(|f| format!("{}({})", f.name, base_name(&f.name))).collect();
    let explicit = if fields.len() == 1 { "explicit " } else { "" };
    let init = if init.is_empty() { String::new() } else { format!(" : {}", init.join(", ")) };
    format!("{indent}{explicit}{}({}){init} {{}}", rec.name, params.join(", "))
}

pub fn getter_text(f: &Field, indent: &str, unit: &str) -> String {
    let ret = param_type(f);
    format!("{indent}{}() const {{\n{indent}{unit}return {};\n{indent}}}", join(&ret, &getter_name(f)), f.name)
}

pub fn setter_text(f: &Field, indent: &str, unit: &str) -> String {
    let p = base_name(&f.name);
    let target = if p == f.name { format!("this->{}", f.name) } else { f.name.clone() };
    format!(
        "{indent}void {}({}) {{\n{indent}{unit}{target} = {p};\n{indent}}}",
        setter_name(f),
        join(&param_type(f), &p)
    )
}

pub fn equality_text(rec: &Record, fields: &[Field], indent: &str, unit: &str) -> String {
    let body = if fields.is_empty() {
        "true".to_owned()
    } else {
        let parts: Vec<String> = fields.iter().map(|f| format!("{0} == other.{0}", f.name)).collect();
        parts.join(&format!(" &&\n{indent}{unit}{unit}"))
    };
    let name = &rec.name;
    format!(
        "{indent}bool operator==(const {name} &other) const {{\n{indent}{unit}return {body};\n{indent}}}\n\n\
         {indent}bool operator!=(const {name} &other) const {{\n{indent}{unit}return !(*this == other);\n{indent}}}"
    )
}

pub fn stream_text(rec: &Record, fields: &[Field], indent: &str, unit: &str) -> String {
    let parts: Vec<String> = fields
        .iter()
        .enumerate()
        .map(|(i, f)| format!("\"{}{}: \" << obj.{}", if i > 0 { " " } else { "" }, f.name, f.name))
        .collect();
    let parts = if parts.is_empty() { String::new() } else { format!(" << {}", parts.join(" << ")) };
    format!(
        "{indent}friend std::ostream &operator<<(std::ostream &os, const {} &obj) {{\n{indent}{unit}return os{parts};\n{indent}}}",
        rec.name
    )
}

pattern!(BLANK_LINE_AT_END, r"\n[ \t]*\n[ \t]*$");

/// The insertion of `members` (indented by the callback) at the end of the body of `rec`, in a public section,
/// and where the first member starts in the inserted text.
fn insert_into_record(
    text: &str,
    masked: &str,
    rec: &Record,
    unit: &str,
    members: impl FnOnce(&str, &str) -> String,
) -> (usize, String, usize) {
    let close_line = line_start(text, rec.close);
    // `};` alone on its line is indented like the class; otherwise use the line opening the body.
    let close_alone = text[close_line..rec.close].trim().is_empty();
    let class_indent = indent_of(line_of(text, if close_alone { rec.close } else { rec.open })).to_owned();
    let label =
        if body_statements(masked, rec).1 == "public" { String::new() } else { format!("{class_indent}public:\n") };
    let body = members(&format!("{class_indent}{unit}"), unit);
    // A blank line separates the members from what precedes them (unless one is there already).
    let before = &text[rec.open + 1..if close_alone { close_line } else { rec.close }];
    let separated = before.trim().is_empty() || BLANK_LINE_AT_END.is_match(before);
    let block = format!("{}{label}{body}\n", if separated { "" } else { "\n" });
    let first = (if separated { 0 } else { 1 }) + label.len() + class_indent.len() + unit.len();
    if close_alone { (close_line, block, first) } else { (rec.close, format!("\n{block}{class_indent}"), first + 1) }
}

pattern!(INCLUDE_LINE, r"(?m)^#\s*include\b.*$");
pattern!(PRAGMA_ONCE, r"(?m)^#\s*pragma\s+once\b.*$");
pattern!(GUARD, r"(?m)^#\s*ifndef\s+(\w+)\s*\n#\s*define\s+(\w+)\b.*$");
pattern!(OSTREAM, r"(?m)^#\s*include\s*<(ostream|iostream|sstream|fstream)>");

/// `#include <header>` after the last include (else after `#pragma once` or the include guard), unless an
/// include gives `std::ostream` already.
fn ensure_ostream(text: &str) -> Option<(usize, String)> {
    if OSTREAM.is_match(text) {
        return None;
    }
    let last = INCLUDE_LINE
        .find_iter(text)
        .last()
        .or_else(|| PRAGMA_ONCE.find(text))
        .or_else(|| GUARD.captures_iter(text).find(|c| c[1] == c[2]).and_then(|c| c.get(0)));
    Some(match last {
        Some(m) => (m.end(), "\n#include <ostream>".to_owned()),
        None => (0, "#include <ostream>\n\n".to_owned()),
    })
}

/// The class at the caret, as Generate reads it.
pub struct Site {
    masked: String,
    pub record: Record,
    pub fields: Vec<Field>,
    taken: HashSet<String>,
}

pattern!(CPP_ONLY, r"\b(namespace|template\s*<|public\s*:|private\s*:|std::)");

/// The class or struct at `caret`; in a C file only when it holds C++ (`.h` files may open as C).
pub fn site(text: &str, caret: usize, c_language: bool) -> Option<Site> {
    let masked = mask_code(text);
    let record = enclosing_record(&masked, caret)?;
    if c_language && !record.class && !CPP_ONLY.is_match(&masked) {
        return None;
    }
    let fields = record_fields(&masked, &record);
    let taken = existing_members(&masked, &record);
    Some(Site { masked, record, fields, taken })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generator {
    Constructor,
    Getter,
    Setter,
    GetterAndSetter,
    Equality,
    StreamOutput,
}

impl Generator {
    pub const ALL: [Generator; 6] = [
        Generator::Constructor,
        Generator::Getter,
        Generator::Setter,
        Generator::GetterAndSetter,
        Generator::Equality,
        Generator::StreamOutput,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Generator::Constructor => "Constructor\u{2026}",
            Generator::Getter => "Getter\u{2026}",
            Generator::Setter => "Setter\u{2026}",
            Generator::GetterAndSetter => "Getter and Setter\u{2026}",
            Generator::Equality => "Equality Operators\u{2026}",
            Generator::StreamOutput => "Stream Output Operator\u{2026}",
        }
    }

    /// The title of the field chooser.
    pub fn title(self) -> &'static str {
        match self {
            Generator::Constructor => "Choose Fields to Initialize by Constructor",
            Generator::Getter => "Choose Fields to Generate Getters For",
            Generator::Setter => "Choose Fields to Generate Setters For",
            Generator::GetterAndSetter => "Choose Fields to Generate Getters and Setters For",
            Generator::Equality => "Choose Fields to Include in operator==",
            Generator::StreamOutput => "Choose Fields to Include in operator<<",
        }
    }

    /// Why it cannot run with no field to write for; `None` when it writes something all the same.
    pub fn none(self) -> Option<&'static str> {
        match self {
            Generator::Getter => Some("No fields to generate getters for"),
            Generator::Setter => Some("No fields to generate setters for"),
            Generator::GetterAndSetter => Some("No fields to generate getters and setters for"),
            _ => None,
        }
    }

    fn wants(self, f: &Field, taken: &HashSet<String>) -> bool {
        let getter = !taken.contains(&getter_name(f));
        let setter = !f.read_only && !taken.contains(&setter_name(f));
        match self {
            Generator::Getter => getter,
            Generator::Setter => setter,
            Generator::GetterAndSetter => getter || setter,
            _ => true,
        }
    }

    /// The fields the chooser offers.
    pub fn candidates(self, site: &Site) -> Vec<Field> {
        site.fields.iter().filter(|f| self.wants(f, &site.taken)).cloned().collect()
    }

    /// Why it is greyed out in the Generate list.
    pub fn disabled(self, site: &Site) -> Option<&'static str> {
        self.none().filter(|_| self.candidates(site).is_empty())
    }

    /// The edits writing the members for `chosen` (offsets in `text`, sorted), and the caret after them.
    pub fn edits(self, text: &str, site: &Site, chosen: &[Field], unit: &str) -> (Vec<(Range<usize>, String)>, usize) {
        let rec = &site.record;
        let members = |indent: &str, unit: &str| match self {
            Generator::Constructor => constructor_text(rec, chosen, indent),
            Generator::Getter => chosen.iter().map(|f| getter_text(f, indent, unit)).collect::<Vec<_>>().join("\n\n"),
            Generator::Setter => chosen.iter().map(|f| setter_text(f, indent, unit)).collect::<Vec<_>>().join("\n\n"),
            Generator::GetterAndSetter => chosen
                .iter()
                .flat_map(|f| {
                    let getter = (!site.taken.contains(&getter_name(f))).then(|| getter_text(f, indent, unit));
                    let setter =
                        (!f.read_only && !site.taken.contains(&setter_name(f))).then(|| setter_text(f, indent, unit));
                    getter.into_iter().chain(setter)
                })
                .collect::<Vec<_>>()
                .join("\n\n"),
            Generator::Equality => equality_text(rec, chosen, indent, unit),
            Generator::StreamOutput => stream_text(rec, chosen, indent, unit),
        };
        let (at, block, first) = insert_into_record(text, &site.masked, rec, unit, members);
        let include = (self == Generator::StreamOutput).then(|| ensure_ostream(text)).flatten();
        let shift = include.as_ref().map_or(0, |(_, t)| t.len());
        let mut edits: Vec<(Range<usize>, String)> = include.into_iter().map(|(i, t)| (i..i, t)).collect();
        edits.push((at..at, block));
        (edits, at + shift + first)
    }
}

/// The Generate rows of a C++ class or struct at `caret`, with the reason a row is greyed out.
pub fn entries(text: &str, caret: usize, c_language: bool) -> Vec<(Generator, Option<&'static str>)> {
    let Some(site) = site(text, caret, c_language) else { return Vec::new() };
    Generator::ALL.iter().map(|&g| (g, g.disabled(&site))).collect()
}

// ------------------------------------------------------------------ functions declared but never defined

/// A function declaration without a body. Offsets are in the text it was read from.
#[derive(Clone, Debug, PartialEq)]
pub struct Prototype {
    pub name: String,
    /// The name.
    pub from: usize,
    pub to: usize,
    /// The declaration, from its first word to its `;` (`decl_to` is the `;`).
    pub decl_from: usize,
    pub decl_to: usize,
    /// Its parameter list's `(` and `)`.
    pub open: usize,
    pub close: usize,
    /// Names of the namespaces and classes around it, outermost first.
    pub scopes: Vec<String>,
    /// Declared in a class.
    pub member: bool,
    /// A template, or in a class template: its definition cannot simply be written elsewhere.
    pub templated: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum ScopeKind {
    Namespace,
    Record,
    Other,
}

struct Scope {
    kind: ScopeKind,
    name: String,
    signals: bool,
    templated: bool,
}

pattern!(
    SKIP_START,
    r"^(typedef|using|friend|return|static_assert|namespace|extern\s+template|template\s+(class|struct)\b)"
);
pattern!(
    SPECIFIERS,
    r"\b(explicit|virtual|static|inline|constexpr|consteval|extern|friend|Q_INVOKABLE|Q_SCRIPTABLE|Q_SLOT)\b|\[\[[^\]]*\]\]|template\s*<[^>]*>"
);
pattern!(
    TAIL,
    r"^(?:\s+|const\b|volatile\b|&&|&|noexcept\b(?:\s*\([^)]*\))?|override\b|final\b|throw\s*\([^)]*\)|->[^=]+|\[\[[^\]]*\]\]|[A-Z_][A-Z0-9_]*\b(?:\s*\([^)]*\))?)*$"
);
pattern!(
    BUILTIN,
    r"^(void|bool|char\w*|wchar_t|short|int|long|float|double|signed|unsigned|auto|size_t|ssize_t|ptrdiff_t|u?int\d+_t|uint|ulong|ushort|uchar|qu?int\d*|qreal|qsizetype)$"
);
pattern!(LITERAL_OR_CALL, r#"^(-?\d|"|'|true\b|false\b|nullptr\b)|^[\w:]+\("#);
pattern!(LONE_NAME, r"^[A-Za-z_][\w:]*$");
pattern!(STD_NAME, r"^std::\w+$");
pattern!(TYPE_NAME, r"^(?:\w+::)*[A-Z]\w*[a-z]\w*$");
pattern!(EXTERN_C, r#"^extern\s*""#);
pattern!(NAMESPACE, r"(^|\s)namespace\b");
pattern!(NAMESPACE_NAME, r"namespace\s+([\w:]+)");
pattern!(RECORD, r"^.*\b(class|struct|union)\b\s*(?:\[\[[^\]]*\]\]\s*)*(?:[A-Z_][A-Z0-9_]*\s+)?(\w*)[^(){};=]*$");
pattern!(ENUM, r"\benum\b");
pattern!(TEMPLATE, r"\btemplate\s*<");
pattern!(NAME_AT_END, r"(~?[A-Za-z_]\w*)\s*$");
pattern!(QUALIFIED_END, r"::\s*$");
pattern!(OPERATOR_END, r"\boperator\s*$");
pattern!(MACRO_NAME, r"^[A-Z][A-Z0-9_]+$");
pattern!(Q_SIGNAL, r"\bQ_SIGNAL\b");
pattern!(
    SECTION,
    r"(?:^|\s)((?:public|private|protected)(?:\s+(?:slots|Q_SLOTS))?|signals|Q_SIGNALS|slots|Q_SLOTS)\s*$"
);

/// Whether `p` reads as a parameter (`int x`, `const QString &`, `QString`, `int x = 0`) and not as an argument
/// of a variable's initializer (`Logger logger(kName);`).
fn is_parameter(p: &str) -> bool {
    let decl = p.find('=').map_or(p, |i| &p[..i]).trim();
    if decl.is_empty() {
        return p.trim().is_empty();
    }
    if LITERAL_OR_CALL.is_match(decl) {
        return false;
    }
    if LONE_NAME.is_match(decl) {
        return BUILTIN.is_match(decl) || STD_NAME.is_match(decl) || TYPE_NAME.is_match(decl);
    }
    true
}

fn scope_of(header: &str, parent: Option<&Scope>) -> Scope {
    let other = Scope { kind: ScopeKind::Other, name: String::new(), signals: false, templated: false };
    if parent.is_some_and(|p| p.kind == ScopeKind::Other) {
        return other;
    }
    let h = collapse(header);
    if EXTERN_C.is_match(&h) {
        return Scope { kind: ScopeKind::Namespace, ..other };
    }
    if NAMESPACE.is_match(&h) {
        let name = NAMESPACE_NAME.captures(&h).map_or(String::new(), |c| c[1].to_owned());
        return Scope { kind: ScopeKind::Namespace, name, ..other };
    }
    if let Some(record) = RECORD.captures(&h)
        && !ENUM.is_match(&h)
    {
        let name = record.get(2).map_or(String::new(), |m| m.as_str().to_owned());
        return Scope { kind: ScopeKind::Record, name, signals: false, templated: TEMPLATE.is_match(&h) };
    }
    other
}

/// `[from, to)` of each top-level comma-separated part of `masked[from, to)`.
fn top_level_parts(masked: &[u8], from: usize, to: usize) -> Vec<(usize, usize)> {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0usize, from);
    for (i, &c) in masked.iter().enumerate().take(to).skip(from) {
        if b"(<[{".contains(&c) {
            depth += 1;
        } else if b")>]}".contains(&c) {
            depth = depth.saturating_sub(1);
        } else if c == b',' && depth == 0 {
            parts.push((start, i));
            start = i + 1;
        }
    }
    parts.push((start, to));
    parts
}

/// The first top-level `=` of `masked[from, to)` (a default value), or `to`.
fn default_at(masked: &[u8], from: usize, to: usize) -> usize {
    let mut depth = 0usize;
    for (i, &c) in masked.iter().enumerate().take(to).skip(from) {
        if b"(<[{".contains(&c) {
            depth += 1;
        } else if b")>]}".contains(&c) {
            depth = depth.saturating_sub(1);
        } else if c == b'=' && depth == 0 {
            return i;
        }
    }
    to
}

fn closing(s: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, &c) in s.iter().enumerate().skip(open) {
        if c == b'(' {
            depth += 1;
        } else if c == b')' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// The first `(` of `s` outside template arguments.
fn first_paren(s: &[u8]) -> Option<usize> {
    let mut angle = 0usize;
    for (i, &c) in s.iter().enumerate() {
        match c {
            b'<' => angle += 1,
            b'>' if angle > 0 => angle -= 1,
            b'(' if angle == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

/// The prototype the statement `masked[start..end]` (`end` its `;`) declares, if it is one.
fn prototype(masked: &str, start: usize, end: usize, stack: &[Scope]) -> Option<Prototype> {
    let scope = stack.last();
    let stmt = &masked[start..end];
    let lead = stmt.len() - stmt.trim_start().len();
    let body = stmt.trim();
    if body.is_empty() || SKIP_START.is_match(body) || scope.is_some_and(|s| s.kind == ScopeKind::Record && s.signals) {
        return None;
    }
    let open = first_paren(body.as_bytes())?;
    let close = closing(body.as_bytes(), open)?;
    let tail = &body[close + 1..];
    // Pure virtual, defaulted, deleted, or a variable initialized with a call.
    if tail.contains('=') || !TAIL.is_match(tail) {
        return None;
    }
    let head = &body[..open];
    let name = NAME_AT_END.captures(head)?.get(1)?;
    let before = &head[..name.start()];
    let name_text = name.as_str();
    if QUALIFIED_END.is_match(before) || OPERATOR_END.is_match(before) || MACRO_NAME.is_match(name_text) {
        return None;
    }
    let ty = SPECIFIERS.replace_all(before, " ");
    let ty = ty.trim();
    let ctor = scope.is_some_and(|s| s.kind == ScopeKind::Record && name_text.trim_start_matches('~') == s.name);
    if ty.is_empty() && !ctor {
        return None;
    }
    if ty.contains(['=', '(', ')', '{', '}']) || matches!(ty, "else" | "case" | "goto" | "delete" | "new" | "throw") {
        return None;
    }
    // A Qt signal declared on its own: moc writes its body.
    if Q_SIGNAL.is_match(before) {
        return None;
    }
    if !split_top_level(&body[open + 1..close], b',').into_iter().all(is_parameter) {
        return None;
    }
    let decl_from = start + lead;
    let from = decl_from + name.start();
    Some(Prototype {
        name: name_text.to_owned(),
        from,
        to: from + name_text.len(),
        decl_from,
        decl_to: end,
        open: decl_from + open,
        close: decl_from + close,
        scopes: stack
            .iter()
            .filter(|s| s.kind != ScopeKind::Other && !s.name.is_empty())
            .map(|s| s.name.clone())
            .collect(),
        member: scope.is_some_and(|s| s.kind == ScopeKind::Record),
        templated: stack.iter().any(|s| s.templated) || TEMPLATE.is_match(before),
    })
}

/// The function declarations without a body in `text`: at file scope, in namespaces, `extern "C"` blocks and
/// classes (not in a class's Qt `signals:` section).
pub fn function_prototypes(text: &str) -> Vec<Prototype> {
    let masked = mask_code(text);
    let b = masked.as_bytes();
    let mut stack: Vec<Scope> = Vec::new();
    let mut out = Vec::new();
    let mut start = 0;
    // Parentheses open in the current statement, and braces opened inside them (`int r = {1, 2}` as a
    // default argument): those are part of the statement, not a body.
    let (mut parens, mut inner) = (0usize, 0i32);
    for i in 0..b.len() {
        let c = b[i];
        let in_code = stack.last().is_none_or(|s| s.kind != ScopeKind::Other);
        if in_code && parens > 0 && (c == b'{' || (c == b'}' && inner > 0)) {
            inner += if c == b'{' { 1 } else { -1 };
            continue;
        }
        if in_code && (c == b'(' || c == b')') {
            parens = if c == b'(' { parens + 1 } else { parens.saturating_sub(1) };
        }
        if matches!(c, b'{' | b'}' | b';') {
            parens = 0;
        }
        if c == b'{' {
            let scope = scope_of(&masked[start..i], stack.last());
            stack.push(scope);
            start = i + 1;
        } else if c == b'}' {
            stack.pop();
            start = i + 1;
        } else if !in_code {
            continue;
        } else if c == b';' {
            out.extend(prototype(&masked, start, i, &stack));
            start = i + 1;
        } else if c == b':'
            && b.get(i + 1) != Some(&b':')
            && (i == 0 || b[i - 1] != b':')
            && stack.last().is_some_and(|s| s.kind == ScopeKind::Record)
            && let Some(label) = SECTION.captures(&masked[start..i])
        {
            let signals = matches!(&label[1], "signals" | "Q_SIGNALS");
            if let Some(s) = stack.last_mut() {
                s.signals = signals;
            }
            start = i + 1;
        }
    }
    out
}

/// Whether go to definition on a prototype at `line` of `path` found nothing but the prototype itself.
pub fn only_itself(locations: &[ide_core::Location], path: &std::path::Path, line: u32) -> bool {
    !locations.is_empty() && locations.iter().all(|l| l.path.to_path_buf() == path && l.range.start.line == line)
}

pub fn is_header(path: &std::path::Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    matches!(ext.as_str(), "h" | "hh" | "hpp" | "hxx" | "h++" | "inl" | "ipp" | "tpp")
}

pub fn is_source(path: &std::path::Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    matches!(ext.as_str(), "c" | "cc" | "cpp" | "cxx" | "c++" | "m" | "mm")
}

pattern!(
    MEMBER_ONLY,
    r"\b(explicit|virtual|static|inline|extern|friend|Q_INVOKABLE|Q_SCRIPTABLE|Q_SLOT)\b|\[\[[^\]]*\]\]"
);
pattern!(FREE_ONLY, r"\b(inline|extern|Q_INVOKABLE)\b|\[\[[^\]]*\]\]");
pattern!(OVERRIDE, r"\b(override|final)\b");
pattern!(INLINE_ALREADY, r"\b(inline|constexpr|consteval|template)\b");

/// The out-of-class definition of `p`, qualified with its namespaces and classes, with an empty body: without
/// default arguments and the specifiers only a declaration takes.
pub fn definition_text(text: &str, p: &Prototype) -> String {
    let masked = mask_code(text);
    let drop = if p.member { &*MEMBER_ONLY } else { &*FREE_ONLY };
    let head = collapse(&drop.replace_all(&text[p.decl_from..p.from], " "));
    let params: Vec<String> = top_level_parts(masked.as_bytes(), p.open + 1, p.close)
        .into_iter()
        .map(|(from, to)| collapse(&text[from..default_at(masked.as_bytes(), from, to)]))
        .filter(|s| !s.is_empty())
        .collect();
    let tail = collapse(&OVERRIDE.replace_all(&text[p.close + 1..p.decl_to], " "));
    let mut name = p.scopes.clone();
    name.push(p.name.clone());
    let space = if !head.is_empty() && !head.ends_with(['*', '&']) { " " } else { "" };
    let tail = if tail.is_empty() { tail } else { format!(" {tail}") };
    format!("{head}{space}{}({}){tail} {{\n}}\n", name.join("::"), params.join(", "))
}

/// Implement Inline: the declaration gets an empty body (and `inline`, for a free function in a header). The
/// edits and the caret in the text after them.
pub fn implement_inline(text: &str, p: &Prototype, unit: &str, header: bool) -> (Vec<(Range<usize>, String)>, usize) {
    let indent = indent_of(line_of(text, p.decl_from));
    let inline = !p.member && header && !INLINE_ALREADY.is_match(&text[p.decl_from..p.from]);
    let open = format!(" {{\n{indent}{unit}");
    let body = format!("{open}\n{indent}}}");
    let mut edits = Vec::new();
    if inline {
        edits.push((p.decl_from..p.decl_from, "inline ".to_owned()));
    }
    let shift = if inline { "inline ".len() } else { 0 };
    edits.push((p.decl_to..p.decl_to + 1, body));
    (edits, p.decl_to + shift + open.len())
}

/// Create Definition in a file holding `target`: the text added at its end, and where the caret goes in the
/// file after it (the body).
pub fn append_definition(target: &str, definition: &str) -> (String, usize) {
    let end = target.len();
    let newline = if target.ends_with('\n') || end == 0 { "" } else { "\n" };
    let blank = if end > 0 { "\n" } else { "" };
    let insert = format!("{newline}{blank}{definition}");
    let caret = end + insert.find(" {\n").map_or(insert.len(), |i| i + 3);
    (insert, caret)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn fields_of(src: &str) -> Option<(Record, Vec<Field>)> {
        let at = src.find('@').unwrap();
        let text = src.replace('@', " ");
        let masked = mask_code(&text);
        let rec = enclosing_record(&masked, at)?;
        let fields = record_fields(&masked, &rec);
        Some((rec, fields))
    }

    /// Runs `g` with every offered field chosen, as the chooser does by default.
    fn run(doc: &str, g: Generator) -> String {
        let at = doc.find('@').unwrap();
        let text = doc.replace('@', "");
        let site = site(&text, at, false).expect("a class");
        let chosen = g.candidates(&site);
        let (edits, _) = g.edits(&text, &site, &chosen, "    ");
        let mut out = text.clone();
        for (r, t) in edits.into_iter().rev() {
            out.replace_range(r, &t);
        }
        out
    }

    fn field(name: &str, ty: &str, read_only: bool) -> Field {
        Field { name: name.into(), ty: ty.into(), read_only }
    }

    #[test]
    fn masking_keeps_offsets_and_hides_comments_literals_and_preprocessor_lines() {
        let src = "int a; // {\n#define X {\nconst char *s = \"}\";\n/* { */ char c = '{';";
        let masked = mask_code(src);
        assert_eq!(masked.len(), src.len());
        assert!(!masked.contains(['{', '}']), "{masked}");
        assert!(masked.contains("int a;"));
        let raw = "auto s = R\"x(})x\"; int b;";
        assert_eq!(mask_code(raw), "auto s = R       ; int b;");
    }

    #[test]
    fn the_class_around_the_caret_is_found_not_a_function_or_namespace() {
        let src = "namespace ns {\nclass Outer : public Base {\n  struct Inner { int x; };\n  void f() { @ }\n};\n}";
        let rec = fields_of(src).unwrap().0;
        assert!(rec.class);
        assert_eq!(rec.name, "Outer");
        assert!(fields_of("namespace ns { @ }").is_none());
        assert!(fields_of("void f() { @ }").is_none());
        assert_eq!(fields_of("template <typename T>\nstruct Box final { T value; @ };").unwrap().0.name, "Box");
        assert!(fields_of("enum class Color {\n    Red, @Green\n};").is_none());
    }

    #[test]
    fn the_fields_are_the_non_static_data_members() {
        let src = "class Person {
public:
    Person() : age_(0), tags_{} {}
    explicit Person(int a) : age_(a) { if (a) {} }
    std::string name() const;
    using Id = int;
    enum class Kind { A, B };
    static int count;
    static constexpr int max = 3;
private:
    std::string name_; // the name
    int age_ = 0;
    const int id_{1};
    double x, *y;
    std::vector<std::pair<int, int>> pairs_;
    std::function<void(int)> callback_;
    int &ref_;
    unsigned flags : 3;
    int arr_[4];
    mutable bool cached_ = false;
    @
};";
        assert_eq!(
            fields_of(src).unwrap().1,
            vec![
                field("name_", "std::string", false),
                field("age_", "int", false),
                field("id_", "const int", true),
                field("x", "double", false),
                field("y", "double *", false),
                field("pairs_", "std::vector<std::pair<int, int>>", false),
                field("ref_", "int &", true),
                field("flags", "unsigned", false),
                field("cached_", "bool", false),
            ]
        );
        let braces = "class P {\n    P(int a, int b) : a_{a}, b_{b} {}\n    int a_;\n    int b_;\n@\n};";
        assert_eq!(fields_of(braces).unwrap().1.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["a_", "b_"]);
    }

    #[test]
    fn accessor_names_drop_member_prefixes_and_suffixes() {
        let names: Vec<String> = ["m_value", "mValue", "_value", "value_", "value", "m", "_"].map(base_name).into();
        assert_eq!(names, ["value", "value", "value", "value", "value", "m", "_"]);
    }

    #[test]
    fn a_constructor_initializes_the_fields_in_a_public_section() {
        let out = run("class Point {\n    int x_;\n    std::string name_;\n@\n};", Generator::Constructor);
        assert_eq!(
            out,
            "class Point {\n    int x_;\n    std::string name_;\n\npublic:\n    Point(int x, const std::string &name) : x_(x), name_(name) {}\n};"
        );
        let one = run("struct Id {\n    long value;@\n};", Generator::Constructor);
        assert!(one.contains("    explicit Id(long value) : value(value) {}\n};"), "{one}");
        assert!(!one.contains("public:"));
    }

    #[test]
    fn getters_return_scalars_by_value_and_the_rest_by_const_reference() {
        let out = run(
            "class C {\npublic:\n    int count_;\n    bool enabled;\n    std::string name_;\n    const char *label;@\n};",
            Generator::Getter,
        );
        assert!(out.contains("    int getCount() const {\n        return count_;\n    }"), "{out}");
        assert!(out.contains("    bool isEnabled() const {\n        return enabled;\n    }"));
        assert!(out.contains("    const std::string &getName() const {\n        return name_;\n    }"));
        assert!(out.contains("    const char *getLabel() const {\n        return label;\n    }"));
        assert!(!out.contains("public:\n    int getCount"));
    }

    #[test]
    fn setters_use_this_when_the_parameter_has_the_fields_name_and_skip_const_fields() {
        let out =
            run("struct S {\n    int value;\n    std::string name_;\n    const int id = 1;@\n};", Generator::Setter);
        assert!(out.contains("    void setValue(int value) {\n        this->value = value;\n    }"), "{out}");
        assert!(out.contains("    void setName(const std::string &name) {\n        name_ = name;\n    }"));
        assert!(!out.contains("setId"));
        let both = run(
            "struct S {\n    int a;\n    int b;\n    int getA() const { return a; }@\n};",
            Generator::GetterAndSetter,
        );
        assert!(!both.contains("getA() const {\n"), "{both}");
        assert!(
            both.contains("void setA(int a)") && both.contains("int getB() const") && both.contains("void setB(int b)")
        );
    }

    #[test]
    fn equality_and_stream_output_operators() {
        let eq = run("struct P {\n    int x;\n    int y;@\n};", Generator::Equality);
        assert!(
            eq.contains("    bool operator==(const P &other) const {\n        return x == other.x &&\n            y == other.y;\n    }"),
            "{eq}"
        );
        assert!(eq.contains("    bool operator!=(const P &other) const {\n        return !(*this == other);\n    }"));
        let out = run("#include \"p.h\"\n\nstruct P {\n    int x;\n    int y;@\n};", Generator::StreamOutput);
        assert!(out.starts_with("#include \"p.h\"\n#include <ostream>\n"), "{out}");
        assert!(out.contains(
            "    friend std::ostream &operator<<(std::ostream &os, const P &obj) {\n        return os << \"x: \" << obj.x << \" y: \" << obj.y;\n    }"
        ));
        let kept = run("#include <iostream>\nstruct P {\n    int x;@\n};", Generator::StreamOutput);
        assert_eq!(kept.matches("#include").count(), 1);
        let pragma = run("#pragma once\n\nstruct P {\n    int x;@\n};", Generator::StreamOutput);
        assert!(pragma.starts_with("#pragma once\n#include <ostream>\n\nstruct P {"), "{pragma}");
        let guard = run("#ifndef P_H\n#define P_H\nstruct P {\n    int x;@\n};\n#endif", Generator::StreamOutput);
        assert!(guard.starts_with("#ifndef P_H\n#define P_H\n#include <ostream>\nstruct P {"), "{guard}");
    }

    #[test]
    fn members_of_a_one_line_struct_go_on_lines_of_their_own() {
        assert_eq!(
            run("struct P { int x;@ };", Generator::Getter),
            "struct P { int x; \n\n    int getX() const {\n        return x;\n    }\n};"
        );
    }

    #[test]
    fn the_entries_are_offered_in_classes_and_grey_out_accessors_no_field_needs() {
        let ids = |doc: &str, c: bool| -> Vec<(Generator, Option<&str>)> {
            let at = doc.find('@').unwrap();
            entries(&doc.replace('@', ""), at, c)
        };
        assert!(ids("class A {\n    int x;@\n};", false).iter().any(|(g, d)| *g == Generator::Getter && d.is_none()));
        assert!(ids("int main() {@}", false).is_empty());
        assert!(ids("enum struct E { A,@ B };", false).is_empty());
        assert!(ids("struct A {\n    int x;@\n};", true).is_empty(), "a C struct");
        assert!(!ids("class A {\n    int x;@\n};", true).is_empty(), "a C++ class in a .h opened as C");
        let disabled =
            |doc: &str| -> Vec<Option<&'static str>> { ids(doc, false).into_iter().map(|(_, d)| d).collect() };
        assert_eq!(
            disabled("class A {\npublic:\n    void run();@\n};"),
            [
                None,
                Some("No fields to generate getters for"),
                Some("No fields to generate setters for"),
                Some("No fields to generate getters and setters for"),
                None,
                None
            ]
        );
        let called =
            "class P {\n    int name_;\n    bool same(const P &o) const { return o.getName() == getName(); }@\n};";
        assert_eq!(disabled(called)[1], None, "a call in a body is no member");
        let getter = disabled("struct A {\n    int x;\n    int getX() const { return x; }@\n};");
        assert_eq!(getter[1..4], [Some("No fields to generate getters for"), None, None]);
    }

    fn names(src: &str) -> Vec<String> {
        function_prototypes(src).into_iter().map(|p| p.name).collect()
    }

    #[test]
    fn prototypes_are_declarations_without_a_body() {
        let src = r#"#pragma once
#include <optional>

int add(int a, int b);
extern "C" void c_api(const char *name);

namespace net {
[[nodiscard]] std::optional<QString> addressIn(QStringView text);
template <typename T> std::vector<T> collect(const T &value);

class Bluetooth : public QObject {
    Q_OBJECT
public:
    explicit Bluetooth(QObject *parent = nullptr);
    ~Bluetooth() override;
    [[nodiscard]] quint8 getCapacity(QStringView& uid) const noexcept;
    virtual void scan() = 0;
    Bluetooth(const Bluetooth &) = delete;
    Bluetooth &operator=(const Bluetooth &) = default;
    auto level() const -> int;
    void inline_defined() { scan(); }
    static int count;
    int value_{0};
    std::function<void(int)> callback_;
public slots:
    void onFound(int id);
signals:
    void found(int id);
    void lost();
private:
    void helper() const;
    friend void swap(Bluetooth &, Bluetooth &);
};
} // namespace net
"#;
        assert_eq!(
            names(src),
            [
                "add",
                "c_api",
                "addressIn",
                "collect",
                "Bluetooth",
                "~Bluetooth",
                "getCapacity",
                "level",
                "onFound",
                "helper"
            ]
        );
        let none = "Q_DECLARE_METATYPE(Foo);\nstatic Foo foo(1, \"x\");\nint (*handler)(int);\nusing Callback = void (*)(int);\ntypedef int (*Fn)(int);\nvoid defined(int x) {\n  helper(x);\n  int local(int);\n}\nvoid Foo::bar();\nenum class E { A, B };\nauto lambda = [](int) { return 0; };\n";
        assert!(names(none).is_empty(), "{:?}", names(none));
        let vars = "static Logger logger(kName);\nLogger channel(LOG_CHANNEL);\nstd::vector<int> table(size);\nconst QFont font(QStringLiteral(\"x\"));\nQString title(QString);\nvoid open(std::string, int flags = 0);\nquint8 capacity(qint64 id, const char *name = \"x\");\n";
        assert_eq!(names(vars), ["title", "open", "capacity"]);
        let qt = "class W : public QObject {\n    Q_OBJECT\npublic:\n    Q_SIGNAL void changed();\n    void apply();\n};\ntemplate <class T> class Box {\npublic:\n    Box(T v);\n    ~Box();\n};\n";
        assert_eq!(names(qt), ["apply", "Box", "~Box"]);
        let src = "// void commented();\nconst char *s = \"void inString();\";\n  void real(int);";
        let p = &function_prototypes(src)[0];
        assert_eq!(&src[p.from..p.to], "real");
    }

    #[test]
    fn a_prototype_is_defined_nowhere_only_when_it_is_its_own_answer() {
        let at = |path: &str, line: u32| ide_core::Location {
            path: std::path::PathBuf::from(path).into(),
            range: ide_core::Range::new(ide_core::Pos::new(line, 0), ide_core::Pos::new(line, 4)),
            uri: None,
        };
        let path = std::path::Path::new("/p/a.h");
        assert!(only_itself(&[at("/p/a.h", 3)], path, 3));
        assert!(!only_itself(&[at("/p/A.h", 3)], path, 3));
        assert!(!only_itself(&[at("/p/a.cpp", 10)], path, 3));
        assert!(!only_itself(&[at("/p/a.h", 3), at("/p/a.h", 20)], path, 3));
        assert!(!only_itself(&[], path, 3), "no answer claims nothing");
    }

    #[test]
    fn a_definition_is_qualified_without_defaults_or_declaration_only_specifiers() {
        let header = r#"#pragma once
namespace net {
class Bluetooth {
public:
    explicit Bluetooth(QObject *parent = nullptr);
    [[nodiscard]] static std::optional<QString> addressIn(QStringView text, int from = 0) noexcept;
    virtual quint8 capacity(const QString &uid = QStringLiteral("x"), std::pair<int, int> r = {1, 2}) const override;
    const char *label() const &;
};
template <class T> class Box { public: void put(T v); };
}
int add(int a, int b = 1);
static int helper(int);
"#;
        let protos = function_prototypes(header);
        let def = |name: &str| {
            let p = protos.iter().find(|p| p.name == name).unwrap();
            (definition_text(header, p), p.templated)
        };
        assert_eq!(def("Bluetooth").0, "net::Bluetooth::Bluetooth(QObject *parent) {\n}\n");
        assert_eq!(
            def("addressIn").0,
            "std::optional<QString> net::Bluetooth::addressIn(QStringView text, int from) noexcept {\n}\n"
        );
        assert_eq!(
            def("capacity").0,
            "quint8 net::Bluetooth::capacity(const QString &uid, std::pair<int, int> r) const {\n}\n"
        );
        assert_eq!(def("label").0, "const char *net::Bluetooth::label() const & {\n}\n");
        assert_eq!(def("add").0, "int add(int a, int b) {\n}\n");
        assert_eq!(def("helper").0, "static int helper(int) {\n}\n", "a free function keeps its linkage");
        assert!(def("put").1 && !def("add").1);
        assert_eq!(append_definition("int x;", "void f() {\n}\n"), ("\n\nvoid f() {\n}\n".to_owned(), 19));
        assert_eq!(append_definition("", "void f() {\n}\n"), ("void f() {\n}\n".to_owned(), 11));
    }

    #[test]
    fn implement_inline_gives_the_declaration_an_empty_body() {
        let inline = |src: &str, name: &str, header: bool| {
            let p = function_prototypes(src).into_iter().find(|p| p.name == name).unwrap();
            let (edits, caret) = implement_inline(src, &p, "    ", header);
            let mut out = src.to_owned();
            for (r, t) in edits.into_iter().rev() {
                out.replace_range(r, &t);
            }
            (out, caret)
        };
        let (member, caret) = inline("struct S {\n    void run() const;\n};\n", "run", true);
        assert_eq!(member, "struct S {\n    void run() const {\n        \n    }\n};\n");
        assert_eq!(&member[..caret], "struct S {\n    void run() const {\n        ");
        assert_eq!(inline("int add(int a);\n", "add", true).0, "inline int add(int a) {\n    \n}\n");
        assert_eq!(inline("int add(int a);\n", "add", false).0, "int add(int a) {\n    \n}\n");
        assert_eq!(inline("constexpr int one();\n", "one", true).0, "constexpr int one() {\n    \n}\n");
        let (free, caret) = inline("int add(int a);\n", "add", true);
        assert_eq!(&free[..caret], "inline int add(int a) {\n    ");
    }
}
