//! Gradle build scripts in Groovy, as IntelliJ IDEA colours them: properties and strings stand out, calls don't. Groovy
//! has no grammar here, so a `.gradle` is coloured whole. What a string says by its place, such as the coordinates of a
//! dependency, is shared with [`super::gradle_kotlin`].

use super::gradle_words::PROJECT_PROPERTIES;
use super::{Paints, Role, versions};
use crate::value::Span;

/// An open bracket and the word before it.
pub(super) struct Open<'t> {
    pub brace: bool,
    pub of: &'t str,
    /// The commas so far.
    pub commas: usize,
}

/// What takes the name of a task, a source set or a configuration.
const NAMED: &[&str] = &[
    "register",
    "named",
    "create",
    "maybeCreate",
    "getByName",
    "dependsOn",
    "mustRunAfter",
    "shouldRunAfter",
    "finalizedBy",
];

/// Whether a value assigned to `label` is a version: `jvmTarget`, `junitVersion`, `sourceCompatibility`.
fn holds_version(label: &str) -> bool {
    let lower = label.to_ascii_lowercase();
    lower.ends_with("version") || lower.ends_with("compatibility") || lower == "jvmtarget"
}

/// The length of the type arguments `rest` starts with: `<Copy>`.
pub(super) fn type_arguments(rest: &str) -> usize {
    let named = |c: char| is_word(c) || matches!(c, '<' | '>' | '.' | ',' | ' ' | '*' | '?');
    let end = rest.find(|c| !named(c)).unwrap_or(rest.len());
    if rest.starts_with('<') && rest[..end].trim_end().ends_with('>') { end } else { 0 }
}

const KEYWORDS: &[&str] = &[
    "abstract",
    "as",
    "assert",
    "boolean",
    "break",
    "case",
    "catch",
    "class",
    "continue",
    "def",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "false",
    "final",
    "finally",
    "float",
    "for",
    "if",
    "implements",
    "import",
    "in",
    "instanceof",
    "int",
    "interface",
    "long",
    "new",
    "null",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "static",
    "super",
    "switch",
    "this",
    "throw",
    "throws",
    "trait",
    "true",
    "try",
    "void",
    "while",
];

pub(super) fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// A string with its quotes.
pub(super) struct Quoted {
    /// Of the contents.
    pub start: usize,
    pub end: usize,
    /// With the quotes that are there.
    pub len: usize,
    /// Whether `$` starts a template.
    pub templates: bool,
}

/// The string at the start of `rest`.
pub(super) fn string(rest: &str, groovy: bool) -> Quoted {
    let (quotes, end, templates) = quoted(rest, groovy);
    // A line end or the end of the text may be where the quote should be.
    let closed = rest[end..].starts_with(rest.as_bytes()[0] as char);
    let len = if closed { (end + quotes).min(rest.len()) } else { end };
    Quoted { start: quotes.min(end), end, len, templates }
}

/// How long the quotes are, where the contents end, and whether `$` is a template.
fn quoted(rest: &str, groovy: bool) -> (usize, usize, bool) {
    /// A template that is never closed is not looked for further than this.
    const MAX: usize = 1000;
    let quote = rest.as_bytes()[0];
    let triple = if quote == b'"' { "\"\"\"" } else { "'''" };
    if rest.starts_with(triple) && (groovy || quote == b'"') {
        return (3, rest[3..].find(triple).map_or(rest.len(), |end| end + 3), quote == b'"');
    }
    let mut at = 1;
    let bytes = rest.as_bytes();
    // The braces of a template can hold other strings.
    let mut depth = 0;
    while let Some(&b) = bytes.get(at) {
        match b {
            b'\n' => break,
            _ if depth > 0 && at > MAX => break,
            b'\\' if !matches!(bytes.get(at + 1), None | Some(b'\r' | b'\n')) => at += 1,
            b'$' if quote == b'"' && bytes.get(at + 1) == Some(&b'{') => {
                depth += 1;
                at += 1;
            }
            b'}' if depth > 0 => depth -= 1,
            b if b == quote && depth == 0 => return (1, at, quote == b'"'),
            _ => {}
        }
        at += 1;
    }
    // Not closed, or a template that is not: the first quote ends it then, or the line.
    let end = rest[1..].find([quote as char, '\n']).map_or(rest.len(), |end| end + 1);
    let cut = rest.as_bytes()[end - 1] == b'\r' && rest[end..].starts_with('\n');
    (1, if cut { end - 1 } else { end }.max(1), quote == b'"')
}

/// The templates of a string: `$name`, `${…}`.
pub(super) fn templates(text: &str, span: Span) -> Vec<Span> {
    let (mut out, mut at) = (Vec::new(), span.start);
    while let Some(dollar) = text[at..span.end].find('$').map(|n| at + n) {
        let rest = &text[dollar + 1..span.end];
        let len = if rest.starts_with('{') {
            rest.find('}').map_or(rest.len(), |end| end + 1)
        } else {
            rest.find(|c| !is_word(c)).unwrap_or(rest.len())
        };
        at = dollar + 1 + len;
        if len > 0 {
            out.push(dollar..at);
        }
    }
    out
}

/// Lays `parts` over `span` and fills what is between them with plain text, and with `templates`.
pub(super) fn whole_string(span: Span, parts: Paints, templates: &[Span], out: &mut Paints) {
    let mut all: Paints = templates.iter().map(|t| (t.clone(), Role::Variable)).collect();
    for (part, role) in parts {
        let mut from = part.start;
        for t in templates.iter().filter(|t| t.start < part.end && t.end > part.start) {
            if from < t.start {
                all.push((from..t.start, role));
            }
            from = t.end;
        }
        if from < part.end {
            all.push((from..part.end, role));
        }
    }
    all.sort_by_key(|(part, _)| part.start);
    let mut at = span.start;
    for (part, role) in all {
        out.push((at..part.start, Role::Text));
        at = part.end;
        out.push((part, role));
    }
    out.push((at..span.end, Role::Text));
}

/// Whether `after` a word is the `=` that assigns to it.
pub(super) fn assigns(after: &str) -> bool {
    after.starts_with('=') && !after.starts_with("==")
}

/// Whether the word after `before` is a part of `libs.ktor.client`.
fn path_of_catalog(before: &str) -> bool {
    let start = before.rfind(|c| !is_word(c) && c != '.').map_or(0, |at| at + 1);
    // The bracket before it may be wider than a byte.
    before.get(start..).is_some_and(|path| path.starts_with("libs."))
}

/// What a string says by where it is.
pub(super) fn contents(text: &str, span: Span, open: &[Open<'_>], word: &str, label: &str) -> Paints {
    let (value, start) = (&text[span.clone()], span.start);
    let mut out = Vec::new();
    let within = |names: &[&str]| open.iter().rev().take(32).any(|o| o.brace && names.contains(&o.of));
    let declares = within(&["dependencies", "constraints", "dependencyManagement", "resolutionStrategy"]);
    // `implementation("…")`, and `implementation '…'` of Groovy.
    let call = match open.last() {
        Some(o) if !o.brace && !o.of.is_empty() => o.of,
        _ => word,
    };
    let argument = open.last().map_or(0, |o| if o.brace { 0 } else { o.commas });
    let only = |role| vec![(span.clone(), role)];
    match label {
        "name" | "module" if declares => return only(Role::Package),
        "artifactId" => return only(Role::Package),
        _ if holds_version(label) && value.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '[' | '(')) => {
            versions::range(value, start, &mut out);
            return out;
        }
        "path" if call == "project" => return only(Role::Source),
        // That of a task is a word for people.
        "group" | "groupId" if declares || open.is_empty() => return only(Role::Group),
        "group" | "because" => return out,
        _ => {}
    }
    match call {
        // A catalog written in the settings: `version("ktor", "3.0")`, `library("core", "io.ktor:core:3.0")`.
        "version" | "library" | "plugin" | "bundle" if within(&["versionCatalogs"]) => match (call, argument) {
            (_, 0) => return only(Role::Package),
            ("version", _) => versions::range(value, start, &mut out),
            ("library", 1) if !value.contains(':') => {}
            ("library", 1) => _ = versions::coordinates(value, start, &mut out),
            _ => return only(Role::Package),
        },
        _ if NAMED.contains(&call) && !value.contains([' ', '/']) => return only(Role::Package),
        "version" | "strictly" | "prefer" | "require" | "reject" => versions::range(value, start, &mut out),
        "id" | "kotlin" if within(&["plugins", "dependencies"]) => versions::plugin(value, start, &mut out),
        "plugin" => versions::plugin(value, start, &mut out),
        "project" | "include" | "includeBuild" | "includeFlat" => return only(Role::Source),
        "because" => {}
        _ if value.contains("://") && within(&["repositories", "maven", "ivy"]) => return only(Role::Source),
        _ if declares => _ = versions::coordinates(value, start, &mut out),
        _ => {}
    }
    out
}

/// The script is read word by word; `open` tells which call or block a string is in.
pub(super) fn paint(text: &str, out: &mut Paints) {
    let bytes = text.as_bytes();
    let mut open: Vec<Open<'_>> = Vec::new();
    // The last word outside of inner brackets, and the one before the `:` or `=` of a named argument.
    let (mut word, mut label) = ("", "");
    // Whether nothing but spaces is before this on its line or in its block.
    let mut first = true;
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let was_first = std::mem::replace(&mut first, false);
        let len = match c {
            '\n' | ';' => {
                (first, label) = (true, "");
                // A call in brackets can go on, a word of the line before doesn't matter to the next one.
                if open.last().is_none_or(|o| o.brace) {
                    word = "";
                }
                1
            }
            _ if c.is_whitespace() => {
                first = was_first;
                c.len_utf8()
            }
            '/' if rest.starts_with("//") || rest.starts_with("/*") => {
                let len = comment(rest);
                first = was_first;
                out.push((at..at + len, Role::Comment));
                len
            }
            '"' | '\'' => {
                let found = string(rest, true);
                let span = at + found.start..at + found.end;
                let parts = contents(text, span.clone(), &open, word, label);
                let templates = if found.templates { templates(text, span) } else { Vec::new() };
                whole_string(at..at + found.len, parts, &templates, out);
                label = "";
                found.len
            }
            '(' | '[' | '{' => {
                open.push(Open { brace: c == '{', of: word, commas: 0 });
                (word, label, first) = ("", "", c == '{');
                1
            }
            ')' | ']' | '}' => {
                word = open.pop().map_or("", |o| o.of);
                label = "";
                1
            }
            ':' | '=' => {
                if !matches!(bytes.get(at + 1), Some(b'=' | b':')) {
                    label = word;
                }
                1
            }
            ',' => {
                label = "";
                if let Some(o) = open.last_mut() {
                    o.commas += 1;
                }
                1
            }
            _ if is_word(c) || c == '@' => {
                let len =
                    c.len_utf8() + rest[c.len_utf8()..].find(|c| !is_word(c)).unwrap_or(rest.len() - c.len_utf8());
                let name = &rest[..len];
                let after = rest[len..].trim_start_matches([' ', '\t']);
                let member = text[..at].ends_with('.');
                let keyword = !member && KEYWORDS.contains(&name);
                let role = if keyword {
                    Some(Role::Keyword)
                } else if c == '@' {
                    Some(Role::Annotation)
                } else if c.is_ascii_digit() {
                    Some(Role::Version)
                } else if after.starts_with(':')
                    && !after.starts_with("::")
                    && open.last().is_none_or(|o| !o.brace || !was_first)
                {
                    // The key of a map, or of a call's named arguments.
                    Some(Role::Text)
                } else if assigns(after) && (member || was_first) || member && path_of_catalog(&text[..at]) {
                    Some(Role::Field)
                } else if member && after.starts_with('(') && word.starts_with(char::is_uppercase) {
                    Some(Role::Static)
                } else if !member && after.starts_with('.') && PROJECT_PROPERTIES.binary_search(&name).is_ok() {
                    Some(Role::Field)
                } else {
                    None
                };
                out.extend(role.map(|role| (at..at + len, role)));
                if !keyword {
                    word = name;
                }
                len
            }
            _ => c.len_utf8(),
        };
        at += len;
    }
}

/// The length of the comment that `rest` starts with.
pub(super) fn comment(rest: &str) -> usize {
    if rest.starts_with("//") {
        return rest.lines().next().unwrap_or_default().len();
    }
    rest[2..].find("*/").map_or(rest.len(), |end| end + 4)
}
