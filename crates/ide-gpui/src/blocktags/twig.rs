//! The tags of a Twig template.

use super::{Kind, Tag};

/// Block tags of Twig, its extra packages and Symfony.
const BLOCKS: [&str; 17] = [
    "apply",
    "autoescape",
    "block",
    "cache",
    "embed",
    "filter",
    "for",
    "guard",
    "if",
    "macro",
    "sandbox",
    "set",
    "spaceless",
    "stopwatch",
    "trans",
    "verbatim",
    "with",
];

pub fn has_branch(block: &str, name: &str) -> bool {
    match name {
        "else" => matches!(block, "for" | "guard" | "if"),
        "elseif" => block == "if",
        _ => false,
    }
}

fn name_len(text: &str) -> usize {
    text.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(text.len())
}

/// The name of a tag and what follows it, from the text after its `{%`.
fn name_of(body: &str) -> (&str, &str) {
    let body = body.strip_prefix(['-', '~']).unwrap_or(body).trim_start();
    body.split_at(name_len(body))
}

/// Whether the block tag has its content in the tag: `{% block title "Home" %}`, `{% set a = 1 %}`.
fn is_inline(name: &str, rest: &str) -> bool {
    let mut rest = rest.trim_start();
    match name {
        // Drupal's `{% trans "Hello" %}`.
        "trans" => rest.starts_with(['"', '\'']),
        "set" => loop {
            rest = rest[name_len(rest)..].trim_start();
            match rest.strip_prefix(',') {
                Some(next) => rest = next.trim_start(),
                None => return rest.starts_with('='),
            }
        },
        "block" => {
            let after = rest[name_len(rest)..].trim_start();
            !after.strip_prefix(['-', '~']).unwrap_or(after).starts_with('%')
        }
        _ => false,
    }
}

/// The end of the tag or the expression that starts at `from`, whose last characters are `close`; `Err` where another
/// one starts in it, or at the end of the text.
fn end(text: &str, from: usize, close: &str) -> Result<usize, usize> {
    let bytes = text.as_bytes();
    let (mut i, mut braces) = (from + 2, 0);
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'"' | b'\'') => {
                let mut at = i + 1;
                while at < bytes.len() && bytes[at] != quote {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                // Without its closing quote it is no string.
                i = if at < bytes.len() { at + 1 } else { i + 1 };
                continue;
            }
            b'{' if matches!(bytes.get(i + 1), Some(b'%' | b'#')) => return Err(i),
            _ if braces == 0 && bytes[i..].starts_with(close.as_bytes()) => return Ok(i + 2),
            b'{' => braces += 1,
            b'}' if braces > 0 => braces -= 1,
            b'%' if bytes.get(i + 1) == Some(&b'}') => return Ok(i + 2),
            _ => {}
        }
        i += 1;
    }
    Err(text.len())
}

/// The finished tags of `text`, but for those in comments and in `verbatim`.
pub fn tags(text: &str) -> Vec<Tag> {
    let mut tags: Vec<Tag> = Vec::new();
    let mut at = 0;
    while let Some(from) = text[at..].find('{').map(|i| at + i) {
        let raw = tags.last().is_some_and(|t| t.kind == Kind::Open && t.name == "verbatim");
        let next = text.as_bytes().get(from + 1);
        if raw && !(next == Some(&b'%') && name_of(&text[from + 2..]).0 == "endverbatim") {
            at = from + 1;
            continue;
        }
        at = match next {
            Some(b'#') => text[from..].find("#}").map_or(text.len(), |i| from + i + 2),
            Some(b'{') => end(text, from, "}}").unwrap_or_else(|to| to),
            Some(b'%') => match end(text, from, "%}") {
                Ok(to) => {
                    let (name, rest) = name_of(&text[from + 2..to]);
                    let ended = name.strip_prefix("end").filter(|n| BLOCKS.contains(n));
                    let kind = match name {
                        _ if ended.is_some() => Kind::Close,
                        "else" | "elseif" => Kind::Branch,
                        _ if BLOCKS.contains(&name) && !is_inline(name, rest) => Kind::Open,
                        _ => Kind::Other,
                    };
                    tags.push(Tag { from, to, kind, name: ended.unwrap_or(name).to_owned() });
                    to
                }
                Err(to) => to,
            },
            _ => from + 1,
        };
    }
    tags
}

/// Whether another `verbatim` starts in `text`.
pub fn has_verbatim(text: &str) -> bool {
    text.match_indices("{%").any(|(i, _)| name_of(&text[i + 2..]).0 == "verbatim")
}

/// The end tag of the block whose tag `text` starts with, written as that is: `{%if` or `{% if`, and `{%-` that trims
/// the text before it.
pub fn end_of(text: &str, name: &str) -> String {
    let body = &text[2..];
    let trim = &body[..usize::from(body.starts_with(['-', '~']))];
    if body[trim.len()..].starts_with(char::is_whitespace) {
        format!("{{%{trim} end{name} %}}")
    } else {
        format!("{{%{trim}end{name}%}}")
    }
}
