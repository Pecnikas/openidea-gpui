//! Django templates read as text: their tags, variables and comments, and what is wrong with them.

mod arguments;
mod edits;
mod flask;
mod library;
mod project;
mod python;
mod structure;
mod template;
#[cfg(test)]
mod tests;
mod variables;

pub use edits::{empty_block, wrap_for_translation};
pub use flask::template_folders;
pub use library::{Library, Setting, Settings, library_of, read_library, read_settings};
pub use project::{
    Completion, Completions, DjangoProject, Named, OptionKind, Place, Target, Url, UrlArgument, UrlArguments, complete,
    declaration, libraries_with, line_col, load_edit, problems,
};
pub use python::{META_OPTIONS, endpoint_at, meta_options, setting_at};
pub use structure::structure_problems;

use std::ops::Range;

/// Block tags of Django and its contrib libraries (`i18n`, `l10n`, `tz`, `cache`), with the middle tags each allows.
pub const BLOCK_TAGS: [(&str, &[&str]); 18] = [
    ("autoescape", &[]),
    ("block", &[]),
    ("blocktrans", &["plural"]),
    ("blocktranslate", &["plural"]),
    ("cache", &[]),
    ("comment", &[]),
    ("filter", &[]),
    ("for", &["empty"]),
    ("if", &["elif", "else"]),
    ("ifchanged", &["else"]),
    ("language", &[]),
    ("localize", &[]),
    ("localtime", &[]),
    ("partialdef", &[]),
    ("spaceless", &[]),
    ("timezone", &[]),
    ("verbatim", &[]),
    ("with", &[]),
];

pub(crate) fn middle_tags(block: &str) -> Option<&'static [&'static str]> {
    BLOCK_TAGS.iter().find(|(name, _)| *name == block).map(|(_, middle)| *middle)
}

/// Something an inspection reports in a template; `bytes` is where.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateProblem {
    pub producer: &'static str,
    pub bytes: Range<usize>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Token<'a> {
    Tag(Tag<'a>),
    /// `{{ … }}`: the whole of it.
    Variable(Range<usize>),
    /// The `{#` of a comment that does not end on its line.
    UnclosedComment(Range<usize>),
    /// A `#}` that ends no comment.
    StrayCommentEnd(Range<usize>),
}

/// `{% name arguments %}`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Tag<'a> {
    /// Empty when no name follows `{%`.
    pub name: &'a str,
    pub bytes: Range<usize>,
    /// What follows the name, without the closing `%}` or `-%}`.
    pub arguments: Range<usize>,
}

impl<'a> Tag<'a> {
    /// The first argument, up to a space.
    pub fn first<'t>(&self, text: &'t str) -> Option<&'t str> {
        text[self.arguments.clone()].split_whitespace().next()
    }
}

/// Just after `close` from `from` on, with quoted strings skipped.
fn after_close(text: &str, from: usize, close: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let (mut i, mut quote) = (from, None);
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(_) if c == b'\\' => i += 1,
            Some(q) if c == q || c == b'\n' => quote = None,
            Some(_) => {}
            None if c == b'\'' || c == b'"' => quote = Some(c),
            None if bytes[i..].starts_with(close.as_bytes()) => return Some(i + close.len()),
            None => {}
        }
        i += 1;
    }
    None
}

/// The tag that starts at `start`, whitespace control (`{%-`, `-%}`) included.
pub(crate) fn tag_at(text: &str, start: usize) -> Option<Tag<'_>> {
    let mut from = start + text[start..].strip_prefix("{%").map(|_| 2)?;
    if text[from..].starts_with('-') {
        from += 1;
    }
    let end = after_close(text, from, "%}")?;
    let mut to = end - 2;
    if to > from && text[..to].ends_with('-') {
        to -= 1;
    }
    let content = &text[from..to];
    let at = content.len() - content.trim_start().len();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let len = content[at..].find(|c| !word(c)).unwrap_or(content.len() - at);
    let named = content[at..].starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
    let name = if named { &content[at..at + len] } else { "" };
    let arguments = if named { from + at + len..to } else { from..to };
    Some(Tag { name, bytes: start..end, arguments })
}

/// The tags, variables and broken comments of a template. What `comment` and `verbatim` enclose is not read.
pub(crate) fn scan(text: &str) -> Vec<Token<'_>> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = text[i..].find(['{', '#']).map(|n| i + n) {
        let rest = &text[at..];
        i = at + 1;
        if rest.starts_with("{#") {
            let line = rest.find('\n').unwrap_or(rest.len());
            match rest[2..line].find("#}") {
                Some(close) => i = at + 2 + close + 2,
                None => {
                    out.push(Token::UnclosedComment(at..at + 2));
                    i = at + 2;
                }
            }
        } else if rest.starts_with("{%") {
            let Some(tag) = tag_at(text, at) else {
                i = at + 2;
                continue;
            };
            i = tag.bytes.end;
            let raw = matches!(tag.name, "comment" | "verbatim").then(|| format!("end{}", tag.name));
            out.push(Token::Tag(tag));
            if let Some(end) = raw {
                let close = raw_end(text, i, &end);
                i = close.as_ref().map_or(text.len(), |t| t.bytes.end);
                out.extend(close.map(Token::Tag));
            }
        } else if rest.starts_with("{{") {
            let end = after_close(text, at + 2, "}}").unwrap_or(text.len());
            out.push(Token::Variable(at..end));
            i = end;
        } else if rest.starts_with("#}") {
            out.push(Token::StrayCommentEnd(at..at + 2));
            i = at + 2;
        }
    }
    out
}

/// The tag `name` that ends the raw block whose content starts at `from`.
fn raw_end<'a>(text: &'a str, from: usize, name: &str) -> Option<Tag<'a>> {
    let mut i = from;
    while let Some(at) = text[i..].find("{%").map(|n| i + n) {
        match tag_at(text, at) {
            Some(tag) if tag.name == name => return Some(tag),
            Some(tag) => i = tag.bytes.end,
            None => i = at + 2,
        }
    }
    None
}

pub(crate) fn tags(text: &str) -> Vec<Tag<'_>> {
    scan(text)
        .into_iter()
        .filter_map(|t| match t {
            Token::Tag(tag) if !tag.name.is_empty() => Some(tag),
            _ => None,
        })
        .collect()
}
