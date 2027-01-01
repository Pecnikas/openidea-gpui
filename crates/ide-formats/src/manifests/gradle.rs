//! Gradle build scripts in Kotlin and Groovy: what is declared in `dependencies`, `plugins` and `repositories`.
//!
//! The Kotlin grammar colours the rest of a `.gradle.kts`. Groovy has no grammar here, so a `.gradle` is coloured whole.

use super::{Paints, Role, versions};
use crate::value::Span;

/// An open bracket and the word before it.
struct Open<'t> {
    brace: bool,
    of: &'t str,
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

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// What a configuration is for, by the endings Gradle's plugins give them: `debugImplementation`, `testFixturesApi`.
fn scope(name: &str) -> Role {
    let lower = name.to_ascii_lowercase();
    if lower.contains("test") {
        Role::ScopeTest
    } else if lower.ends_with("api") {
        Role::ScopeApi
    } else {
        Role::Scope
    }
}

/// The string at the start of `rest`: how long its quotes are, where its contents end, and whether `$` is a template.
fn string(rest: &str, groovy: bool) -> (usize, usize, bool) {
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
fn templates(text: &str, span: Span) -> Vec<Span> {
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
fn whole_string(span: Span, parts: Paints, templates: &[Span], out: &mut Paints) {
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

/// What a string says by where it is.
fn contents(text: &str, span: Span, open: &[Open<'_>], word: &str, label: &str) -> Paints {
    let (value, start) = (&text[span.clone()], span.start);
    let mut out = Vec::new();
    let within = |names: &[&str]| open.iter().rev().take(32).any(|o| o.brace && names.contains(&o.of));
    let declares = within(&["dependencies", "constraints", "dependencyManagement", "resolutionStrategy"]);
    // `implementation("…")`, and `implementation '…'` of Groovy.
    let call = match open.last() {
        Some(o) if !o.brace && !o.of.is_empty() => o.of,
        _ => word,
    };
    let only = |role| vec![(span.clone(), role)];
    match label {
        "name" | "module" if declares => return only(Role::Package),
        "version" => {
            versions::range(value, start, &mut out);
            return out;
        }
        "path" if call == "project" => return only(Role::Source),
        "group" | "because" => return out,
        _ => {}
    }
    match call {
        "version" | "strictly" | "prefer" | "require" | "reject" => versions::range(value, start, &mut out),
        "id" | "kotlin" if within(&["plugins", "dependencies"]) => return only(Role::Package),
        "plugin" => return only(Role::Package),
        "project" | "include" | "includeBuild" | "includeFlat" => return only(Role::Source),
        "because" => {}
        _ if value.contains("://") && within(&["repositories", "maven", "ivy"]) => return only(Role::Source),
        _ if declares => _ = versions::coordinates(value, start, &mut out),
        _ => {}
    }
    out
}

pub(super) fn paint(text: &str, groovy: bool, out: &mut Paints) {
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
                // `implementation(…)` can go on, `version` and `id` of a line before don't matter to the next one.
                if open.last().is_none_or(|o| o.brace) {
                    word = "";
                }
                1
            }
            _ if c.is_whitespace() => {
                first = was_first;
                c.len_utf8()
            }
            '/' if rest.starts_with("//") => {
                let len = rest.lines().next().unwrap_or_default().len();
                if groovy {
                    out.push((at..at + len, Role::Comment));
                }
                len
            }
            '/' if rest.starts_with("/*") => {
                let len = rest[2..].find("*/").map_or(rest.len(), |end| end + 4);
                if groovy {
                    out.push((at..at + len, Role::Comment));
                }
                first = was_first;
                len
            }
            '"' | '\'' => {
                let (quotes, end, has_templates) = string(rest, groovy);
                let span = at + quotes.min(end)..at + end;
                let len = (end + quotes).min(rest.len());
                // A line end or the end of the text may be where the quote should be.
                let len = if rest[end..].starts_with(c) { len } else { end };
                let parts = contents(text, span.clone(), &open, word, label);
                let templates = if has_templates { templates(text, span.clone()) } else { Vec::new() };
                if groovy {
                    whole_string(at..at + len, parts, &templates, out);
                } else {
                    // Templates are the grammar's.
                    let mut own = Vec::new();
                    whole_string(span, parts.clone(), &templates, &mut own);
                    own.retain(|(s, role)| *role != Role::Variable && parts.iter().any(|(p, _)| p.contains(&s.start)));
                    out.append(&mut own);
                }
                label = "";
                len
            }
            '(' | '[' | '{' => {
                open.push(Open { brace: c == '{', of: word });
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
                1
            }
            _ if is_word(c) || c == '@' => {
                let len =
                    c.len_utf8() + rest[c.len_utf8()..].find(|c| !is_word(c)).unwrap_or(rest.len() - c.len_utf8());
                let name = &rest[..len];
                let after = rest[len..].trim_start_matches([' ', '\t']);
                let member = text[..at].ends_with('.');
                let declares =
                    matches!(open.last(), Some(o) if o.brace && matches!(o.of, "dependencies" | "constraints"));
                let calls = after.starts_with(['(', '"', '\''])
                    || after.len() < rest.len() - len && after.starts_with(|c: char| c.is_alphabetic());
                let keyword = groovy && !member && KEYWORDS.contains(&name);
                let role = if keyword {
                    Some(Role::Keyword)
                } else if declares && was_first && calls && !matches!(name, "val" | "var" | "for" | "if" | "else") {
                    Some(scope(name))
                } else if !groovy {
                    None
                } else if c.is_ascii_digit() {
                    Some(Role::Version)
                } else if c == '@' {
                    Some(Role::ScopeTest)
                } else if after.starts_with(['(', '{']) || was_first && calls && !after.starts_with("instanceof") {
                    Some(Role::Scope)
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
