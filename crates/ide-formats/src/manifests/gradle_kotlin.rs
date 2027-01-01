//! Gradle build scripts in Kotlin, as IntelliJ IDEA colours them, without a language server: a call by what declares it,
//! a property in the colour of a field. The grammar colours the rest. IDEA resolves every name; here the names are
//! looked up in [`super::gradle_words`], which a script takes from Gradle itself, by the block they stand in.

use super::gradle::{Open, assigns, comment, contents, is_word, string, templates, type_arguments, whole_string};
use super::gradle_words::*;
use super::{Paints, Role};

const KEYWORDS: &[&str] = &[
    "as",
    "break",
    "by",
    "catch",
    "class",
    "constructor",
    "continue",
    "do",
    "else",
    "false",
    "finally",
    "for",
    "fun",
    "if",
    "import",
    "in",
    "init",
    "interface",
    "is",
    "it",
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

/// Blocks whose receiver is a project, as that of the script.
const OF_PROJECT: &[&str] =
    &["allprojects", "subprojects", "afterEvaluate", "beforeEvaluate", "project", "buildscript"];

fn has(words: &[&str], name: &str) -> bool {
    words.binary_search(&name).is_ok()
}

/// A property, which IDEA underlines when it can be set.
fn property(name: &str, member: bool, open: &[Open<'_>]) -> Role {
    let set = if !member && of_project(open) { PROJECT_VARIABLES } else { VARIABLES };
    // The values of a publication's description are objects of their own.
    let described = open.iter().rev().take(32).any(|o| o.brace && matches!(o.of, "pom" | "descriptor"));
    if !described && has(set, name) { Role::Mutable } else { Role::Property }
}

/// Whether an unqualified name belongs to the project or the settings.
fn of_project(open: &[Open<'_>]) -> bool {
    open.iter().rev().take(32).filter(|o| o.brace).all(|o| OF_PROJECT.contains(&o.of))
}

/// How a call is written.
struct Call<'t> {
    name: &'t str,
    /// The word before it: `tasks` of `tasks.test`.
    receiver: &'t str,
    /// After a `.`
    member: bool,
    /// With types: `register<Copy>("…")`.
    types: bool,
    /// With a block and nothing else.
    block: bool,
}

fn call(of: &Call<'_>, open: &[Open<'_>]) -> Option<Role> {
    let Call { name, receiver, member, types, block } = *of;
    let mut blocks = open.iter().rev().take(32).filter(|o| o.brace);
    let within = blocks.next().map_or("", |o| o.of);
    let in_project = !member && of_project(open);
    let marked = in_project && block && has(SCRIPT, name)
        || !member && within == "plugins" && has(PLUGINS, name)
        || !member && within == "kotlin" && has(KOTLIN, name);
    if marked {
        return Some(Role::Marked);
    }
    if within == "dependencies" && !member {
        // `project(":core")` is a method for a map only. Any word that is not Gradle's is a configuration.
        let own = has(DEPENDENCIES, name) || has(PROJECT_WITH_VALUE, name) || has(LIBRARY, name);
        if name == "project" || !own && !block {
            return Some(Role::Extension);
        }
    }
    // `tasks.test { … }`
    if member && block && matches!(receiver, "tasks" | "sourceSets" | "configurations") && !has(CONTAINER, name) {
        return Some(Role::Property);
    }
    if has(EXTENSIONS, name) {
        // A method goes before an extension of its name, unless it can't be called so.
        let method = match (in_project, block) {
            (true, true) => PROJECT_WITH_BLOCK,
            (true, false) => PROJECT_WITH_VALUE,
            (false, true) => MEMBERS_WITH_BLOCK,
            (false, false) => MEMBERS_WITH_VALUE,
        };
        return (types || !has(method, name)).then_some(Role::Extension);
    }
    if has(LIBRARY, name) {
        return Some(Role::Extension);
    }
    if in_project && block && !has(PROJECT_WITH_BLOCK, name) {
        // `tasks { … }` calls a property. What Gradle doesn't know at all comes with a plugin: `application { … }`.
        return Some(if has(PROJECT_PROPERTIES, name) { Role::Property } else { Role::Extension });
    }
    None
}

/// The names a script declares, innermost last, with the depth of the block they are in: they are plain text.
#[derive(Default)]
struct Declared<'t>(Vec<(usize, &'t str)>);

impl<'t> Declared<'t> {
    fn has(&self, name: &str) -> bool {
        self.0.iter().rev().take(256).any(|(_, own)| *own == name)
    }

    /// The parameters of the lambda whose `{` is before `rest`.
    fn lambda(&mut self, rest: &'t str, depth: usize) {
        // They are right there, or there are none.
        let named = |c: char| is_word(c) || " \t,:.<>?()".contains(c);
        let names = &rest[..rest.find(|c| !named(c)).unwrap_or(rest.len())];
        if rest[names.len()..].starts_with("->") {
            let names =
                names.split(',').map(|name| name.split(':').next().unwrap_or_default().trim_matches([' ', '(', ')']));
            self.0.extend(names.filter(|name| !name.is_empty()).map(|name| (depth, name)));
        }
    }
}

pub(super) fn paint(text: &str, out: &mut Paints) {
    let bytes = text.as_bytes();
    let mut open: Vec<Open<'_>> = Vec::new();
    let mut declared = Declared::default();
    let mut depth = 0usize;
    // The last word outside of inner brackets, the one before the `=` of an argument, and the last one of all.
    let (mut word, mut label, mut last) = ("", "", "");
    // The last character that is no space.
    let mut before = '\n';
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        let len = match c {
            '\n' | ';' => {
                label = "";
                if open.last().is_none_or(|o| o.brace) {
                    (word, last) = ("", "");
                }
                1
            }
            _ if c.is_whitespace() => {
                at += c.len_utf8();
                continue;
            }
            '/' if rest.starts_with("//") || rest.starts_with("/*") => {
                at += comment(rest);
                continue;
            }
            '"' | '\'' => {
                let found = string(rest, false);
                let span = at + found.start..at + found.end;
                let parts = contents(text, span.clone(), &open, word, label);
                let templates = if found.templates { templates(text, span.clone()) } else { Vec::new() };
                // The grammar colours the quotes, the plain text and what is in `${…}`.
                let mut own = Vec::new();
                whole_string(span, parts.clone(), &templates, &mut own);
                for (part, role) in own {
                    let named = text[part.clone()].strip_prefix('$').filter(|name| name.chars().all(is_word));
                    if role == Role::Variable {
                        let own = named.filter(|name| !declared.has(name));
                        out.extend(own.map(|name| (part, property(name, false, &open))));
                    } else if parts.iter().any(|(p, _)| p.contains(&part.start)) {
                        out.push((part, role));
                    }
                }
                label = "";
                found.len
            }
            'i' | 'p' if last.is_empty() && (rest.starts_with("import ") || rest.starts_with("package ")) => {
                rest.find('\n').unwrap_or(rest.len())
            }
            '(' | '[' | '{' => {
                if c == '{' {
                    depth += 1;
                    declared.lambda(&rest[1..], depth);
                }
                open.push(Open { brace: c == '{', of: word, commas: 0 });
                (word, label, last) = ("", "", "");
                1
            }
            ')' | ']' | '}' => {
                if c == '}' {
                    depth = depth.saturating_sub(1);
                    while declared.0.last().is_some_and(|(of, _)| *of > depth) {
                        declared.0.pop();
                    }
                }
                word = open.pop().map_or("", |o| o.of);
                (label, last) = ("", "");
                1
            }
            '=' => {
                if !matches!(bytes.get(at + 1), Some(b'=')) {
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
            // An annotation, or the label of a `return`.
            '@' => 1 + rest[1..].find(|c| !is_word(c)).unwrap_or(rest.len() - 1),
            _ if is_word(c) || c == '`' => {
                let quoted =
                    (c == '`').then(|| rest[1..].find(['`', '\n']).filter(|end| rest[1 + end..].starts_with('`')));
                let len = match quoted {
                    Some(end) => end.map_or(1, |end| end + 2),
                    None => rest.find(|c| !is_word(c)).unwrap_or(rest.len()),
                };
                let name = rest[..len].trim_matches('`');
                let after = rest[len..].trim_start_matches([' ', '\t']);
                let types = type_arguments(after);
                let bracket = after[types..].trim_start_matches([' ', '\t']);
                let member = before == '.';
                let role = match last {
                    // The grammar has a number's colour for them.
                    _ if !member && quoted.is_none() && matches!(name, "true" | "false" | "null") => {
                        Some(Role::Keyword)
                    }
                    _ if !member && quoted.is_none() && KEYWORDS.contains(&name) => None,
                    "fun" | "class" | "interface" | "object" | "typealias" => None,
                    "val" | "var" => {
                        declared.0.push((depth, name));
                        None
                    }
                    // A parameter and its type, and the type of anything else.
                    _ if c.is_ascii_digit() || c.is_uppercase() || before == ':' => None,
                    _ if after.starts_with(':') && !after.starts_with("::") => {
                        declared.0.push((depth + 1, name));
                        None
                    }
                    _ if after.starts_with("in ") && open.last().is_some_and(|o| o.of == "for") => {
                        declared.0.push((depth + 1, name));
                        None
                    }
                    _ if !member
                        && matches!(name, "version" | "apply" | "to")
                        && !bracket.starts_with(['(', '{', '.'])
                        && !assigns(after)
                        && matches!(before, ')' | '"' | '\'') =>
                    {
                        // `id("…") version "…" apply false`
                        Some(Role::Extension)
                    }
                    _ if bracket.starts_with(['(', '{']) => {
                        let of =
                            Call { name, receiver: word, member, types: types > 0, block: bracket.starts_with('{') };
                        call(&of, &open)
                    }
                    _ if assigns(after) && open.last().is_some_and(|o| !o.brace) => Some(Role::Argument),
                    _ if member => Some(property(name, true, &open)),
                    _ => (!declared.has(name)).then(|| property(name, false, &open)),
                };
                out.extend(role.map(|role| (at..at + len, role)));
                if quoted.is_some() || !KEYWORDS.contains(&name) {
                    word = name;
                }
                last = name;
                // The types are no words of their own: `register` is what the bracket after them belongs to.
                if types > 0 && bracket.starts_with(['(', '{']) { rest.len() - after.len() + types } else { len }
            }
            _ => c.len_utf8(),
        };
        before = text[at..at + len].chars().next_back().unwrap_or(c);
        at += len;
    }
}
