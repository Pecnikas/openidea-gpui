//! Convert to raw string literal, where every escape is `\\`, and to regular string literal.

use super::conversions::Literal;
use crate::syntax::python::intentions::PythonIntention;
use crate::syntax::rewrites::{ancestors, ends_in_word};
use tree_sitter::Node;

/// `text` with every `\\` as one backslash; `None` with any other escape.
fn single(text: &str) -> Option<String> {
    let halves = text.replace("\\\\", "\0");
    (!halves.contains('\\') && !text.contains('\0')).then(|| halves.replace('\0', "\\"))
}

/// `text` of a raw string with its backslashes escaped; those before the quote stay with it.
fn doubled(text: &str, quote: char) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '\\' {
            out.push('\\');
            if let Some(quote) = chars.next_if_eq(&quote) {
                out.extend(['\\', quote]);
            }
        }
    }
    out
}

fn converted(literal: &Literal, text: &str) -> Option<(&'static str, String)> {
    let raw = literal.has(text, 'r');
    let content = &text[literal.content.clone()];
    if literal.has(text, 'u') || literal.has(text, 't') {
        return None;
    }
    // Before Python 3.12 the fields of an f-string hold no backslash.
    if literal.fields().iter().any(|f| text[f.byte_range()].contains('\\')) {
        return None;
    }
    if !raw && (!content.contains('\\') || ends_in_word(&text[..literal.node.start_byte()])) {
        return None;
    }
    let mut body = String::new();
    let mut at = literal.content.start;
    for part in literal.literals() {
        body.push_str(&text[at..part.start]);
        let own = &text[part.clone()];
        body.push_str(&if raw { doubled(own, literal.quote(text)) } else { single(own)? });
        at = part.end;
    }
    let (prefix, quotes) = (&text[literal.prefix.clone()], &text[literal.quotes.clone()]);
    if raw {
        let prefix: String = prefix.chars().filter(|c| !c.eq_ignore_ascii_case(&'r')).collect();
        return Some(("Convert to regular string literal", format!("{prefix}{quotes}{body}{quotes}")));
    }
    let backslashes = body.len() - body.trim_end_matches('\\').len();
    (backslashes.is_multiple_of(2))
        .then(|| ("Convert to raw string literal", format!("r{prefix}{quotes}{body}{quotes}")))
}

pub(crate) fn convert(sides: &[Node], text: &str, at: usize) -> Option<PythonIntention> {
    let string = sides
        .iter()
        .filter_map(|side| ancestors(*side).find(|n| n.kind() == "string" && n.is_named()))
        .filter(|n| n.start_byte() <= at && at <= n.end_byte())
        .min_by_key(|n| n.byte_range().len())?;
    if string.parent().is_some_and(|p| p.kind() == "concatenated_string") {
        return None;
    }
    let (title, insert) = converted(&Literal::read(string, text)?, text)?;
    let mut caret = (at - string.start_byte()).min(insert.len());
    while !insert.is_char_boundary(caret) {
        caret -= 1;
    }
    let caret = string.start_byte() + caret;
    Some(PythonIntention {
        title: title.into(),
        edits: vec![(string.byte_range(), insert)],
        select: caret..caret,
        also: None,
    })
}
