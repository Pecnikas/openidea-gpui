//! JSON to Kotlin Data Class, the Kotlin half: kotlinx.serialization classes with camelCase properties,
//! `@SerialName` where a property is not named as its key, `null` as the default of what the sample does not always
//! have, and where in the file they go together with the imports they need.

use crate::lang::json::jsontypes::{self, Choice, Lang, Tree, Ty, order};
use crate::lang::jvm::jvmtargets::{blank, literals};
use regex::Regex;
use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

gpui_kit::actions!(kotlin, [JsonToKotlinDataClass]);

/// The hard keywords: a name only between backticks.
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
    "typeof",
    "val",
    "var",
    "when",
    "while",
];

/// The names of kotlinx.serialization the generated code uses, with what they are imported from.
const LIBRARY: &[(&str, &str)] = &[
    ("SerialName", "kotlinx.serialization"),
    ("Serializable", "kotlinx.serialization"),
    ("JsonElement", "kotlinx.serialization.json"),
    ("JsonObject", "kotlinx.serialization.json"),
    ("JsonPrimitive", "kotlinx.serialization.json"),
];

const BUILTIN: &[&str] = &["Boolean", "Double", "Int", "List", "Long", "String", "ULong"];

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}

static WORD: LazyLock<Regex> = LazyLock::new(|| re(r"[\p{L}\p{Nd}]+"));
static PLAIN: LazyLock<Regex> = LazyLock::new(|| re(r"^[a-z][A-Za-z0-9]*$"));
static TYPE_NAME: LazyLock<Regex> = LazyLock::new(|| re(r"^[\p{L}_][\p{L}\p{Nd}_]*$"));
static IMPORT: LazyLock<Regex> =
    LazyLock::new(|| re(r"^\s*import\s+([\w.`]+?)(?:\.(\*)|\s+as\s+(`[^`]+`|\w+))?\s*;?\s*$"));
static PACKAGE: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*package\b"));
static FILE_ANNOTATION: LazyLock<Regex> = LazyLock::new(|| re(r"^\s*@file\s*:"));
const MODIFIERS: &str = "public|private|internal|protected|open|abstract|sealed|final|data|enum|annotation|value|inline\
    |expect|actual|external|suspend|operator|infix|tailrec|const|lateinit|fun";
static TYPE: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(
        r"^\s*(?:@[\w.:]+(?:\([^()]*\))?\s*|(?:{MODIFIERS})\s+)*(?:class|interface|object|typealias)\s+(`[^`]+`|[\p{{L}}\p{{Nd}}_]+)"
    ))
});
/// What a line that starts a top-level declaration starts with.
static ITEM: LazyLock<Regex> = LazyLock::new(|| {
    re(&format!(r"^\s*(?:@|(?:{MODIFIERS})\s+[\w@`<]|context\s*\(|(?:class|interface|object|fun|val|var|typealias)\b)"))
});
static DECLARES: LazyLock<Regex> = LazyLock::new(|| re(r"\b(?:class|interface|object|fun|val|var|typealias)\b"));

/// The property name of a key: the key when it is one in camelCase, else its words (split at anything that is not a
/// letter or digit and at camelCase boundaries) joined so.
fn property(key: &str) -> String {
    if PLAIN.is_match(key) {
        return key.to_owned();
    }
    let mut words: Vec<String> = Vec::new();
    for token in WORD.find_iter(key) {
        let chars: Vec<char> = token.as_str().chars().collect();
        words.push(String::new());
        for (i, &c) in chars.iter().enumerate() {
            let prev = i.checked_sub(1).map(|p| chars[p]);
            let boundary = c.is_uppercase()
                && prev.is_some_and(|p| !p.is_uppercase() || chars.get(i + 1).is_some_and(|n| n.is_lowercase()));
            if boundary {
                words.push(String::new());
            }
            words.last_mut().expect("a word was just added").push(c);
        }
    }
    let mut out = String::new();
    for word in &words {
        if out.is_empty() {
            out.push_str(&word.to_lowercase());
        } else {
            let mut chars = word.chars();
            // `HTTP_STATUS` is `httpStatus`, `userID` stays as it is.
            let shouts = word.chars().count() > 1 && key.to_uppercase() == key;
            out.extend(chars.next().map(|c| c.to_uppercase().next().unwrap_or(c)));
            out.push_str(&if shouts { chars.as_str().to_lowercase() } else { chars.as_str().to_owned() });
        }
    }
    if out.is_empty() {
        out.push_str("field");
    } else if out.starts_with(char::is_numeric) {
        out.insert(0, '_');
    }
    out
}

/// The property name of each key, in order. A key that is a property name keeps it; where two keys give the same name
/// the later gets the next number.
fn properties<'a>(keys: impl Iterator<Item = &'a str> + Clone) -> Vec<String> {
    let mut taken: HashSet<String> = keys.clone().filter(|k| property(k) == **k).map(str::to_owned).collect();
    keys.map(|key| {
        let base = property(key);
        if base == key {
            return base;
        }
        let mut n = 1;
        loop {
            let name = if n == 1 { base.clone() } else { format!("{base}{n}") };
            if taken.insert(name.clone()) {
                return name;
            }
            n += 1;
        }
    })
    .collect()
}

/// `text` as a Kotlin string literal.
fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' | '$' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                out.push_str(&format!("\\u{:04x}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Import {
    line: Range<usize>,
    path: String,
    star: bool,
    alias: Option<String>,
}

struct Line {
    start: usize,
    end: usize,
    /// Starts at the top level, outside brackets, comments and strings.
    top: bool,
    /// Has more than blanks and comments.
    code: bool,
    blank: bool,
}

/// What of a Kotlin file decides where declarations and imports go.
struct File {
    code: String,
    lines: Vec<Line>,
    imports: Vec<Import>,
    /// The offset after the package clause and the file annotations.
    head: usize,
    package: bool,
}

impl File {
    fn of(text: &str) -> Self {
        let code = blank(text, true);
        let skipped = literals(text, true);
        let (mut lines, mut depth, mut start) = (Vec::new(), 0i32, 0);
        for l in code.split_inclusive('\n') {
            let end = start + l.trim_end_matches(['\n', '\r']).len();
            let inside = skipped.iter().any(|r| r.start < start && r.end > start);
            // A string is code too, though it is blank here.
            let string = skipped.iter().any(|r| r.start < end && r.end > start && !text[r.clone()].starts_with('/'));
            lines.push(Line {
                start,
                end,
                top: depth == 0 && !inside,
                code: string || !l.trim().is_empty(),
                blank: text[start..end].trim().is_empty(),
            });
            for c in l.chars() {
                match c {
                    '{' | '(' | '[' => depth += 1,
                    '}' | ')' | ']' => depth = (depth - 1).max(0),
                    _ => {}
                }
            }
            start += l.len();
        }
        if code.is_empty() || code.ends_with('\n') {
            lines.push(Line { start, end: start, top: depth == 0, code: false, blank: true });
        }
        let (mut imports, mut head, mut package) = (Vec::new(), 0, false);
        for (i, l) in lines.iter().enumerate().filter(|(_, l)| l.top) {
            let line = &code[l.start..l.end];
            let next = lines.get(i + 1).map_or(code.len(), |n| n.start);
            if let Some(c) = IMPORT.captures(line) {
                imports.push(Import {
                    line: l.start..next,
                    path: c[1].replace('`', ""),
                    star: c.get(2).is_some(),
                    alias: c.get(3).map(|a| a.as_str().trim_matches('`').to_owned()),
                });
            } else if PACKAGE.is_match(line) {
                (head, package) = (next, true);
            } else if FILE_ANNOTATION.is_match(line) {
                head = next;
            }
        }
        File { code, lines, imports, head, package }
    }

    /// The types the file declares at the top level, and the names it imports.
    fn defined(&self) -> HashSet<String> {
        let imported = self.imports.iter().filter(|i| !i.star).map(|i| match &i.alias {
            Some(alias) => alias.clone(),
            None => i.path.rsplit('.').next().unwrap_or_default().to_owned(),
        });
        let declared = self.lines.iter().filter(|l| l.top).filter_map(|l| TYPE.captures(&self.code[l.start..l.end]));
        let declared = declared.map(|c| c[1].trim_matches('`').to_owned());
        imported.chain(declared).collect()
    }

    /// Whether `name` of `package` is imported, or cannot be because the file has another `name`.
    fn has(&self, name: &str, package: &str) -> Reach {
        let path = format!("{package}.{name}");
        if self.imports.iter().any(|i| i.alias.is_none() && !i.star && i.path == path) {
            Reach::Imported
        } else if self.defined().contains(name) {
            Reach::Taken
        } else if self.imports.iter().any(|i| i.star && i.path == package) {
            Reach::Imported
        } else {
            Reach::Free
        }
    }

    /// Nothing may be declared before this offset.
    fn floor(&self) -> usize {
        self.imports.last().map_or(0, |i| i.line.end).max(self.head)
    }

    /// Where a declaration goes for a caret at `caret`: its line when that is blank and at the top level, else after
    /// the declaration it is in.
    fn place(&self, caret: usize) -> usize {
        let at = self.lines.iter().rposition(|l| l.start <= caret).unwrap_or(0);
        let l = &self.lines[at];
        if l.top && l.blank || l.start < self.floor() {
            return l.start.max(self.floor());
        }
        let starts = |l: &Line| l.top && l.code && ITEM.is_match(&self.code[l.start..l.end]);
        let next = |from: usize| (from..self.lines.len()).find(|&i| starts(&self.lines[i])).unwrap_or(self.lines.len());
        let first = (0..=at).rev().find(|&i| starts(&self.lines[i])).unwrap_or(at);
        let mut end = next(at + 1);
        // A comment or an annotation on a line of its own belongs to the declaration below it.
        while end < self.lines.len() {
            let item = &self.code[self.lines[first].start..self.lines[end].start];
            if DECLARES.is_match(item) {
                break;
            }
            end = next(end + 1);
        }
        let last = (0..end).rev().find(|&i| self.lines[i].code);
        let after = last.map_or(0, |i| self.lines.get(i + 1).map_or(self.code.len(), |l| l.start));
        after.max(self.floor())
    }

    /// The edits that import `paths`: each at its place among sorted imports, else after the last one.
    fn import(&self, paths: &[String]) -> Vec<(usize, String)> {
        if paths.is_empty() {
            return Vec::new();
        }
        let lines = |paths: &[String]| paths.iter().map(|p| format!("import {p}\n")).collect::<String>();
        let Some(last) = self.imports.last() else {
            let head = &self.code[..self.head];
            let start = if head.is_empty() || head.ends_with('\n') { "" } else { "\n" };
            let gap = if self.package { "\n" } else { "" };
            let end = if self.code[self.head..].starts_with('\n') || self.head == self.code.len() { "" } else { "\n" };
            return vec![(self.head, format!("{start}{gap}{}{end}", lines(paths)))];
        };
        let sorted = self.imports.is_sorted_by(|a, b| a.path <= b.path);
        let mut out: Vec<(usize, String)> = Vec::new();
        for path in paths {
            let before = self.imports.iter().find(|i| sorted && i.path > *path);
            let at = before.map_or(last.line.end, |i| i.line.start);
            let start = if at > 0 && !self.code[..at].ends_with('\n') { "\n" } else { "" };
            match out.last_mut().filter(|(a, _)| *a == at) {
                Some((_, add)) => add.push_str(&lines(std::slice::from_ref(path))),
                None => out.push((at, format!("{start}import {path}\n"))),
            }
        }
        out
    }
}

#[derive(PartialEq)]
enum Reach {
    Imported,
    Free,
    Taken,
}

/// The Kotlin half of the dialog.
pub struct Kotlin {
    /// The names of [`LIBRARY`] the file has for something else: written with their package.
    taken: HashSet<&'static str>,
}

impl Kotlin {
    /// For a file with the text `existing`.
    pub fn new(existing: &str) -> Self {
        let file = File::of(existing);
        let taken = LIBRARY.iter().filter(|(name, package)| file.has(name, package) == Reach::Taken);
        Kotlin { taken: taken.map(|(name, _)| *name).collect() }
    }

    fn library(&self, name: &str) -> String {
        match LIBRARY.iter().find(|(n, _)| *n == name) {
            Some((n, package)) if self.taken.contains(n) => format!("{package}.{n}"),
            _ => name.to_owned(),
        }
    }

    fn ty(&self, tree: &Tree, ty: &Ty, wide: bool, names: &[String]) -> String {
        match ty {
            Ty::Bool => "Boolean".into(),
            Ty::Int if wide => "Long".into(),
            Ty::Int => "Int".into(),
            Ty::Uint(_) => "ULong".into(),
            Ty::Float => "Double".into(),
            Ty::Str => "String".into(),
            // `content` has every digit of the number; `Double` would round it.
            Ty::Big(_) => self.library("JsonPrimitive"),
            Ty::Unknown(_) => self.library("JsonElement"),
            Ty::Object(i) if tree.objects[*i].fields.is_empty() => self.library("JsonObject"),
            Ty::Object(i) => names[*i].clone(),
            Ty::List(item) => {
                let inner = self.ty(tree, &item.ty, wide, names);
                format!("List<{inner}{}>", if item.nullable { "?" } else { "" })
            }
        }
    }
}

impl Lang for Kotlin {
    fn syntax(&self) -> &'static str {
        "kotlin"
    }

    fn option(&self) -> Option<Choice> {
        None
    }

    fn title(&self) -> &'static str {
        "JSON to Kotlin Data Class"
    }

    fn reads_clipboard(&self) -> bool {
        false
    }

    fn defined(&self, existing: &str) -> HashSet<String> {
        File::of(existing).defined()
    }

    fn name_error(&self, name: &str, defined: &HashSet<String>) -> Option<&'static str> {
        if !TYPE_NAME.is_match(name) || name.chars().all(|c| c == '_') || KEYWORDS.contains(&name) {
            return Some("Not a valid Kotlin class name");
        }
        if BUILTIN.contains(&name) || LIBRARY.iter().any(|(n, _)| *n == name) {
            return Some("Clashes with a type the generated code uses");
        }
        defined.contains(name).then_some("Already defined in this file")
    }

    fn notes(&self, tree: &Tree, names: &[String]) -> Vec<(String, &'static str)> {
        let mut out = Vec::new();
        for i in order(tree) {
            let fields = &tree.objects[i].fields;
            let idents = properties(fields.iter().map(|f| f.key.as_str()));
            for (f, ident) in fields.iter().zip(&idents) {
                let base = property(&f.key);
                if *ident != base
                    && let Some(m) = idents.iter().position(|id| *id == base)
                {
                    out.push((
                        format!("{}: {} = {base}, {} = {ident}", names[i], fields[m].key, f.key),
                        "Keys with the same field name: the later one is numbered",
                    ));
                }
            }
        }
        out
    }

    /// An empty object is a `JsonObject`.
    fn declares(&self, tree: &Tree, _picks: &jsontypes::Picks, object: usize) -> bool {
        object == tree.root || !tree.objects[object].fields.is_empty()
    }

    fn render(&self, tree: &Tree, names: &[String], _option: bool) -> String {
        if tree.objects[tree.root].fields.is_empty() {
            return String::new();
        }
        let classes = order(tree).into_iter().filter(|i| !tree.objects[*i].fields.is_empty()).map(|i| {
            let fields = &tree.objects[i].fields;
            let idents = properties(fields.iter().map(|f| f.key.as_str()));
            let mut out = format!("@{}\ndata class {}(\n", self.library("Serializable"), names[i]);
            for (f, ident) in fields.iter().zip(idents) {
                out.push_str("    ");
                if ident != f.key {
                    out.push_str(&format!("@{}({}) ", self.library("SerialName"), quoted(&f.key)));
                }
                let ident = if KEYWORDS.contains(&ident.as_str()) { format!("`{ident}`") } else { ident };
                let null = f.optional || f.node.nullable;
                let ty = self.ty(tree, &f.node.ty, f.wide, names);
                out.push_str(&format!("val {ident}: {ty}{},\n", if null { "? = null" } else { "" }));
            }
            out.push_str(")\n");
            out
        });
        classes.collect::<Vec<_>>().join("\n")
    }

    fn edit(&self, text: &str, caret: usize, block: &str) -> Vec<(Range<usize>, String)> {
        let mut caret = caret.min(text.len());
        while !text.is_char_boundary(caret) {
            caret -= 1;
        }
        let file = File::of(text);
        let at = file.place(caret);
        let code = blank(block, true);
        let used = |name: &str| {
            code.match_indices(name).any(|(i, _)| {
                let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
                !code[..i].ends_with(word) && !code[i + name.len()..].starts_with(word)
            })
        };
        let mut paths: Vec<String> = LIBRARY
            .iter()
            .filter(|(name, package)| used(name) && file.has(name, package) == Reach::Free)
            .map(|(name, package)| format!("{package}.{name}"))
            .collect();
        paths.sort();
        let imports = file.import(&paths);
        // The text with the imports in it decides the blank lines around the block.
        let (mut joined, mut shift) = (text.to_owned(), 0);
        for (i, add) in &imports {
            joined.insert_str(i + shift, add);
            shift += add.len();
        }
        let add = jsontypes::spaced(&joined, at + shift, block);
        let mut edits: Vec<(Range<usize>, String)> = imports.into_iter().map(|(i, add)| (i..i, add)).collect();
        match edits.last_mut().filter(|(r, _)| r.start == at) {
            Some((_, import)) => import.push_str(&add),
            None => edits.push((at..at, add)),
        }
        edits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn render_in(existing: &str, json: &str) -> String {
        let tree = jsontypes::parse(json).unwrap();
        let lang = Kotlin::new(existing);
        let names = jsontypes::fit_names(&lang, &lang.defined(existing), tree.objects.iter().map(|o| &o.name));
        lang.render(&tree, &names, false)
    }

    fn render(json: &str) -> String {
        render_in("", json)
    }

    /// `text` (with the caret at `|`) after Insert of the classes of `json`.
    fn inserted(text: &str, json: &str) -> String {
        let caret = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        let block = render_in(&text, json);
        let mut out = text.clone();
        for (r, add) in Kotlin::new(&text).edit(&text, caret, &block).into_iter().rev() {
            out.replace_range(r, &add);
        }
        out
    }

    #[test]
    fn a_sample_gives_serializable_classes_the_root_first() {
        let json = r#"{"id": 7, "user_name": "Ann", "profile": {"age": 30.5, "active": true},
            "items": [{"sku": "a", "price": 1.5}, {"sku": "b", "note": null}, {"sku": "c", "note": "x", "price": 2}]}"#;
        assert_eq!(
            render(json),
            r#"@Serializable
data class Root(
    val id: Int,
    @SerialName("user_name") val userName: String,
    val profile: Profile,
    val items: List<Item>,
)

@Serializable
data class Profile(
    val age: Double,
    val active: Boolean,
)

@Serializable
data class Item(
    val sku: String,
    val price: Double? = null,
    val note: String? = null,
)
"#
        );
    }

    #[test]
    fn an_integer_is_a_long_only_when_one_of_its_values_needs_it() {
        let code = render(
            r#"{"a": 2147483647, "b": 2147483648, "c": -2147483649, "d": [1, 9999999999], "e": 9223372036854775808,
            "f": 99999999999999999999999, "g": 1e3, "rows": [{"n": 1}, {"n": 4294967296}],
            "x": {"at": {"t": 1}}, "y": {"at": {"t": 1735689600000}}}"#,
        );
        for line in [
            "val a: Int,",
            "val b: Long,",
            "val c: Long,",
            "val d: List<Long>,",
            "val e: ULong,",
            "val f: JsonPrimitive,",
            "val g: Double,",
            "val n: Long,",
            "val t: Long,",
        ] {
            assert!(code.contains(line), "{line}\n{code}");
        }
        assert_eq!(
            code.matches("data class At").count(),
            1,
            "one shape is one class, whatever the size of its numbers"
        );
    }

    #[test]
    fn what_the_sample_leaves_open_is_a_json_element() {
        let code = render(r#"{"a": null, "b": [], "c": [1, "x"], "d": {}, "e": [1, null], "f": [{}]}"#);
        for line in [
            "val a: JsonElement? = null,",
            "val b: List<JsonElement>,",
            "val c: List<JsonElement>,",
            "val d: JsonObject,",
            "val e: List<Int?>,",
            "val f: List<JsonObject>,",
        ] {
            assert!(code.contains(line), "{line}\n{code}");
        }
        assert_eq!(code.matches("class").count(), 1);
        assert_eq!(render("{}"), "");
    }

    #[test]
    fn properties_are_camel_case_and_keywords_stay_in_backticks() {
        for (key, name) in [
            ("userId", "userId"),
            ("userID", "userID"),
            ("user_id", "userId"),
            ("user-id", "userId"),
            ("UserId", "userId"),
            ("URL", "url"),
            ("HTTPServer", "httpServer"),
            ("HTTP_STATUS", "httpStatus"),
            ("_id", "id"),
            ("$ref", "ref"),
            ("2fa", "_2fa"),
            ("", "field"),
            ("--", "field"),
            ("имя", "имя"),
        ] {
            assert_eq!(property(key), name, "{key}");
        }
        let code = render(r#"{"class": 1, "Object": 2, "data": 3, "a\"$b\\": 4, "tab\t": 5}"#);
        for line in [
            "    val `class`: Int,",
            r#"    @SerialName("Object") val `object`: Int,"#,
            "    val data: Int,",
            r#"    @SerialName("a\"\$b\\") val aB: Int,"#,
            r#"    @SerialName("tab\t") val tab: Int,"#,
        ] {
            assert!(code.contains(line), "{line}\n{code}");
        }
    }

    #[test]
    fn a_key_that_is_a_property_name_keeps_it_and_the_other_is_numbered() {
        let json = r#"{"user_id": 1, "userId": 2, "user-id": 3}"#;
        let code = render(json);
        assert!(code.contains(r#"@SerialName("user_id") val userId2: Int"#), "{code}");
        assert!(code.contains("    val userId: Int"), "{code}");
        assert!(code.contains(r#"@SerialName("user-id") val userId3: Int"#), "{code}");
        let tree = jsontypes::parse(json).unwrap();
        assert_eq!(Kotlin::new("").notes(&tree, &["Root".into()]).len(), 2);
    }

    #[test]
    fn a_class_name_must_be_one_and_free_in_the_file() {
        let text = "package a\n\nimport b.Order\nimport c.Item as Line\n\n@Serializable data class Cart(val n: Int)\nobject Shop {\n    class Inner\n}\nfun build(): Any = object : Runnable { }\n";
        let lang = Kotlin::new(text);
        let defined = lang.defined(text);
        let error = |name: &str| lang.name_error(name, &defined).is_some();
        for name in ["", "a b", "1A", "class", "_", "String", "Serializable", "Order", "Line", "Cart", "Shop"] {
            assert!(error(name), "{name}");
        }
        for name in ["Item", "Inner", "Runnable", "Root", "Имя"] {
            assert!(!error(name), "{name}");
        }
        assert!(render_in(text, r#"{"cart": {"n": 1}}"#).contains("data class CartType("));
    }

    const ONE: &str = r#"{"a_b": 1}"#;
    const CLASS: &str = "@Serializable\ndata class Root(\n    @SerialName(\"a_b\") val aB: Int,\n)\n";

    #[test]
    fn insert_adds_the_imports_the_code_needs_once_and_in_their_place() {
        let both = "import kotlinx.serialization.SerialName\nimport kotlinx.serialization.Serializable\n";
        assert_eq!(inserted("|", ONE), format!("{both}\n{CLASS}"));
        assert_eq!(inserted("package a\n|", ONE), format!("package a\n\n{both}\n{CLASS}"));
        assert_eq!(inserted("package a|", ONE), format!("package a\n\n{both}\n{CLASS}"));
        assert_eq!(
            inserted("@file:JvmName(\"A\")\n\npackage a\n\nclass B|\n", ONE),
            format!("@file:JvmName(\"A\")\n\npackage a\n\n{both}\nclass B\n\n{CLASS}")
        );
        assert_eq!(
            inserted("package a\n\nimport java.io.File\nimport org.a.B\n\n|\n", ONE),
            format!("package a\n\nimport java.io.File\n{both}import org.a.B\n\n{CLASS}\n")
        );
        assert_eq!(
            inserted("import z.Z\nimport a.A\n|\n", ONE),
            format!("import z.Z\nimport a.A\n{both}\n{CLASS}\n"),
            "imports that are not sorted stay so"
        );
        let star = "import kotlinx.serialization.*\n\n|";
        assert_eq!(inserted(star, ONE), format!("import kotlinx.serialization.*\n\n{CLASS}"));
        let one = "import kotlinx.serialization.Serializable\n\n|";
        assert_eq!(inserted(one, ONE), format!("{both}\n{CLASS}"));
        assert!(!inserted("|", r#"{"a": 1}"#).contains("SerialName"));
        let json = inserted("|", r#"{"a": null, "b": {}}"#);
        assert!(
            json.contains(
                "import kotlinx.serialization.json.JsonElement\nimport kotlinx.serialization.json.JsonObject\n"
            )
        );
    }

    #[test]
    fn a_name_the_file_has_for_something_else_is_written_with_its_package() {
        let text = "import java.io.Serializable\n\n|";
        let out = inserted(text, r#"{"a": 1}"#);
        assert_eq!(
            out,
            "import java.io.Serializable\n\n@kotlinx.serialization.Serializable\ndata class Root(\n    val a: Int,\n)\n"
        );
    }

    #[test]
    fn insert_goes_after_the_declaration_at_the_caret() {
        let ready = "import kotlinx.serialization.*\n\n";
        let after = |text: &str| inserted(&format!("{ready}{text}"), ONE).replace(ready, "").replace(CLASS, "<>\n");
        assert_eq!(after("val a = 1|\nval b = 2\n"), "val a = 1\n\n<>\n\nval b = 2\n");
        assert_eq!(
            after("fun a() {\n    x|()\n}\n\n/** About b. */\nfun b() {}\n"),
            "fun a() {\n    x()\n}\n\n<>\n\n/** About b. */\nfun b() {}\n"
        );
        assert_eq!(after("class A {\n|\n}\n"), "class A {\n\n}\n\n<>\n", "a blank line of a body is not a place");
        assert_eq!(after("/*\n|\n*/\nclass A\n"), "/*\n\n*/\nclass A\n\n<>\n", "nor one of a comment");
        assert_eq!(after("val s = \"\"\"\n|{\n\"\"\"\nclass A\n").matches("\"\"\"\n\n<>").count(), 1);
        assert_eq!(after("val a = b()\n    .c|()\nclass A\n"), "val a = b()\n    .c()\n\n<>\n\nclass A\n");
        assert_eq!(after("@A class X|\nclass Y\n"), "@A class X\n\n<>\n\nclass Y\n");
        assert_eq!(after("val a =|\n    data.b\nval c = 1\n"), "val a =\n    data.b\n\n<>\n\nval c = 1\n");
        assert_eq!(after("@A|\nclass B {\n}\nclass C\n"), "@A\nclass B {\n}\n\n<>\n\nclass C\n");
    }
}
