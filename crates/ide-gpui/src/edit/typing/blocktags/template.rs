//! The tags of a Twig or Jinja2 template.

use super::{Kind, Tag};

/// What differs between the template languages.
pub struct Syntax {
    /// The block tags.
    blocks: &'static [&'static str],
    /// The one whose content is not parsed.
    pub raw: &'static str,
    /// Whether a block can have the middle tag.
    pub has_branch: fn(block: &str, name: &str) -> bool,
    branches: &'static [&'static str],
    /// Whether a block tag has its content in the tag, from its name and what follows: `{% set a = 1 %}`.
    is_inline: fn(name: &str, rest: &str) -> bool,
    /// What can follow `{%` directly to trim, or not to.
    marks: &'static [char],
}

/// The block tags of Twig, its extra packages and Symfony.
static TWIG: Syntax = Syntax {
    blocks: &[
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
    ],
    raw: "verbatim",
    has_branch: |block, name| match name {
        "else" => matches!(block, "for" | "guard" | "if"),
        "elseif" => block == "if",
        _ => false,
    },
    branches: &["else", "elseif"],
    is_inline: twig_inline,
    marks: &['-', '~'],
};

/// `trans` is of Jinja's i18n extension.
static JINJA: Syntax = Syntax {
    blocks: &["autoescape", "block", "call", "filter", "for", "if", "macro", "raw", "set", "trans", "with"],
    raw: "raw",
    has_branch: |block, name| match name {
        "else" => matches!(block, "for" | "if"),
        "elif" => block == "if",
        "pluralize" => block == "trans",
        _ => false,
    },
    branches: &["elif", "else", "pluralize"],
    // The `=` of a filter's argument, as in `{% set a | f(b=1) %}`, assigns nothing.
    is_inline: |name, rest| name == "set" && rest.find(['|', '=']).is_some_and(|i| rest[i..].starts_with('=')),
    marks: &['-', '+'],
};

pub fn syntax(language: &str) -> Option<&'static Syntax> {
    match language {
        "twig" => Some(&TWIG),
        "jinja" | "jinja-html" => Some(&JINJA),
        _ => None,
    }
}

fn name_len(text: &str) -> usize {
    text.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(text.len())
}

/// `{% block title "Home" %}`, `{% set a = 1 %}`.
fn twig_inline(name: &str, rest: &str) -> bool {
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

impl Syntax {
    /// The name of a tag and what follows it, from the text after its `{%`.
    fn name_of<'t>(&self, body: &'t str) -> (&'t str, &'t str) {
        let body = body.strip_prefix(self.marks).unwrap_or(body).trim_start();
        body.split_at(name_len(body))
    }

    /// The finished tags of `text`, but for those in comments and in a raw block.
    pub fn tags(&self, text: &str) -> Vec<Tag> {
        let mut tags: Vec<Tag> = Vec::new();
        let mut at = 0;
        while let Some(from) = text[at..].find('{').map(|i| at + i) {
            let raw = tags.last().is_some_and(|t| t.kind == Kind::Open && t.name == self.raw);
            let next = text.as_bytes().get(from + 1);
            let ends_raw = |name: &str| name.strip_prefix("end") == Some(self.raw);
            if raw && !(next == Some(&b'%') && ends_raw(self.name_of(&text[from + 2..]).0)) {
                at = from + 1;
                continue;
            }
            at = match next {
                Some(b'#') => text[from..].find("#}").map_or(text.len(), |i| from + i + 2),
                Some(b'{') => end(text, from, "}}").unwrap_or_else(|to| to),
                Some(b'%') => match end(text, from, "%}") {
                    Ok(to) => {
                        let (name, rest) = self.name_of(&text[from + 2..to]);
                        let ended = name.strip_prefix("end").filter(|n| self.blocks.contains(n));
                        let kind = match name {
                            _ if ended.is_some() => Kind::Close,
                            _ if self.branches.contains(&name) => Kind::Branch,
                            _ if self.blocks.contains(&name) && !(self.is_inline)(name, rest) => Kind::Open,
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

    /// Whether another raw block starts in `text`.
    pub fn has_raw(&self, text: &str) -> bool {
        text.match_indices("{%").any(|(i, _)| self.name_of(&text[i + 2..]).0 == self.raw)
    }

    /// The end tag of the block whose tag `text` starts with, written as that is: `{%if` or `{% if`, and `{%-` that
    /// trims the text before it.
    pub fn end_of(&self, text: &str, name: &str) -> String {
        let body = &text[2..];
        let mark = &body[..usize::from(body.starts_with(self.marks))];
        let spaced = body[mark.len()..].starts_with(char::is_whitespace);
        // `+` only keeps the text before the start tag, and the content of Jinja's `raw` is kept as it is.
        let trim = if mark == "+" || name == "raw" { "" } else { mark };
        if spaced { format!("{{%{trim} end{name} %}}") } else { format!("{{%{trim}end{name}%}}") }
    }
}
