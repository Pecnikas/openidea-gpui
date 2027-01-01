//! Gradle build scripts in Kotlin and Groovy: what is declared in `dependencies`, `plugins` and `repositories`.
//!
//! The Kotlin grammar colours the rest of a `.gradle.kts`, but it takes the words of Gradle's own language for any call:
//! blocks, calls and infix words get the colours of a DSL here, those that Ktor's and Koin's words have in other files. Groovy has no grammar here, so a `.gradle` is coloured
//! whole. Both look the same, at once and without a language server.

use super::{Paints, Role, versions};
use crate::value::Span;

/// An open bracket and the word before it.
struct Open<'t> {
    brace: bool,
    of: &'t str,
    /// The commas so far.
    commas: usize,
}

/// Before a bracket in Kotlin these are no calls.
const KOTLIN_KEYWORDS: &[&str] = &[
    "as",
    "by",
    "catch",
    "class",
    "constructor",
    "do",
    "else",
    "finally",
    "for",
    "fun",
    "if",
    "import",
    "in",
    "init",
    "is",
    "object",
    "return",
    "super",
    "this",
    "throw",
    "try",
    "val",
    "var",
    "when",
    "while",
];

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
fn type_arguments(rest: &str) -> usize {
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

/// The word before a bracket: a block, or a call with arguments.
fn opened(bracket: &str) -> Role {
    if bracket.starts_with('{') { Role::Block } else { Role::Call }
}

/// Whether `after` a word is the `=` that assigns to it.
fn assigns(after: &str) -> bool {
    after.starts_with('=') && !after.starts_with("==")
}

/// Whether a word is a plugin by itself, as Kotlin has them for Gradle's own ones: `application`.
fn is_plugin(name: &str, after: &str, open: &[Open<'_>]) -> bool {
    let alone = after.is_empty() || after.starts_with(['\r', '\n', ';', '}']) || after.starts_with("//");
    alone && !name.is_empty() && open.last().is_some_and(|o| o.brace && o.of == "plugins")
}

/// Whether a call or a string ends right before the word after `before`.
fn closes_call(before: &str) -> bool {
    before.len() > before.trim_end_matches([' ', '\t']).len()
        && before.trim_end_matches([' ', '\t']).ends_with([')', '"', '\''])
}

/// Whether the word after `before` is a part of `libs.ktor.client`.
fn path_of_catalog(before: &str) -> bool {
    let start = before.rfind(|c| !is_word(c) && c != '.').map_or(0, |at| at + 1);
    // The bracket before it may be wider than a byte.
    before.get(start..).is_some_and(|path| path.starts_with("libs."))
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
            // `maven-publish` in the quotes Kotlin needs for it.
            '`' if !groovy => {
                let line = rest.find('\n').unwrap_or(rest.len());
                let len = rest[1..line.max(1)].find('`').map_or(1, |end| end + 2);
                if was_first && is_plugin(&rest[..len], rest[len..].trim_start_matches([' ', '\t']), &open) {
                    out.push((at..at + len, Role::Package));
                }
                len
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
                let declares =
                    matches!(open.last(), Some(o) if o.brace && matches!(o.of, "dependencies" | "constraints"));
                // `register<Copy>("…")`
                let generic = after[type_arguments(after)..].trim_start_matches([' ', '\t']);
                let opens = generic.starts_with(['(', '{']);
                let calls = after.starts_with(['(', '"', '\''])
                    || after.len() < rest.len() - len && after.starts_with(|c: char| c.is_alphabetic());
                let keyword = groovy && !member && KEYWORDS.contains(&name);
                let role = if keyword {
                    Some(Role::Keyword)
                } else if declares && was_first && calls && !matches!(name, "val" | "var" | "for" | "if" | "else") {
                    Some(scope(name))
                } else if !member && matches!(name, "version" | "apply") && closes_call(&text[..at]) {
                    // `id("…") version "…" apply false`
                    Some(Role::Call)
                } else if was_first && is_plugin(name, after, &open) {
                    Some(Role::Package)
                } else if assigns(after) && (member || was_first) && !c.is_ascii_digit() && c != '@' {
                    Some(Role::Property)
                } else if member && path_of_catalog(&text[..at]) && groovy {
                    Some(Role::Package)
                } else if !groovy {
                    // A type with brackets is a constructor, and a name after `fun` is declared.
                    let call = opens && c.is_lowercase() && !KOTLIN_KEYWORDS.contains(&name) && word != "fun";
                    call.then_some(opened(generic))
                } else if c.is_ascii_digit() {
                    Some(Role::Version)
                } else if c == '@' {
                    Some(Role::ScopeTest)
                } else if opens {
                    Some(opened(generic))
                } else if was_first && calls && !after.starts_with("instanceof") {
                    Some(Role::Call)
                } else {
                    None
                };
                out.extend(role.map(|role| (at..at + len, role)));
                if !keyword {
                    word = name;
                }
                // The types are no words of their own: `register` is what the bracket after them belongs to.
                let types = type_arguments(after);
                if opens && types > 0 { rest.len() - after.len() + types } else { len }
            }
            _ => c.len_utf8(),
        };
        at += len;
    }
}
