//! The checks that need only the template itself: tags that do not match, broken comments, block names, the place of
//! `{% extends %}` and spaces around comparison operators. Unknown tags of a project are left alone.

use super::{Tag, TemplateProblem, Token, middle_tags, scan};
use std::collections::HashSet;
use std::ops::Range;

struct Open<'a> {
    name: &'a str,
    /// The plain name it is given (a block's, for example).
    given: Option<&'a str>,
    /// A project's own block tag: known only by its end tag, so never reported itself.
    custom: bool,
    bytes: Range<usize>,
}

fn problem(producer: &'static str, bytes: &Range<usize>, message: impl Into<String>) -> TemplateProblem {
    TemplateProblem { producer, bytes: bytes.clone(), message: message.into() }
}

fn given<'a>(tag: &Tag, text: &'a str) -> Option<&'a str> {
    tag.first(text).filter(|name| name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
}

pub fn structure_problems(text: &str) -> Vec<TemplateProblem> {
    let tokens = scan(text);
    let mut out = Vec::new();
    let mut tags = Vec::new();
    for token in &tokens {
        match token {
            Token::UnclosedComment(at) => {
                out.push(problem("django-broken-line-comment", at, "Start comment {# without ending #}"));
            }
            Token::StrayCommentEnd(at) => {
                out.push(problem("django-broken-line-comment", at, "End comment #} without starting {#"));
            }
            Token::Tag(tag) if !tag.name.is_empty() => tags.push(tag),
            _ => {}
        }
    }
    nesting(text, &tags, &mut out);
    let mut blocks = HashSet::new();
    for (i, tag) in tags.iter().enumerate() {
        if tag.name == "extends" && i > 0 {
            let message = "Extends tag must be first tag in template";
            out.push(problem("django-extends-tag-position", &tag.bytes, message));
        }
        if tag.name == "block"
            && let Some(name) = given(tag, text)
            && !blocks.insert(name)
        {
            let message = format!("Block name '{name}' is duplicated");
            out.push(problem("django-duplicated-block-names", &tag.bytes, message));
        }
        comparisons(text, tag, &mut out);
    }
    out.sort_by_key(|p| p.bytes.start);
    out
}

fn unclosed(open: &Open) -> Option<TemplateProblem> {
    let message = format!("No closing tag for '{}' opening tag", open.name);
    (!open.custom).then(|| problem("django-close-tag", &open.bytes, message))
}

fn nesting(text: &str, tags: &[&Tag], out: &mut Vec<TemplateProblem>) {
    let names: HashSet<&str> = tags.iter().map(|t| t.name).collect();
    let mut stack: Vec<Open> = Vec::new();
    for tag in tags {
        let name = tag.name;
        if super::BLOCK_TAGS.iter().any(|(_, middle)| middle.contains(&name)) {
            // A project's own block tag may take any middle tag (`{% flag %}…{% else %}…{% endflag %}`).
            if stack.last().is_some_and(|open| open.custom) {
                continue;
            }
            let takes = |open: &Open| open.custom || middle_tags(open.name).is_some_and(|m| m.contains(&name));
            match stack.iter().rposition(takes) {
                Some(at) => out.extend(stack.drain(at + 1..).filter_map(|open| unclosed(&open))),
                None => out.push(problem("django-close-tag", &tag.bytes, format!("No opening tag for '{name}'"))),
            }
            continue;
        }
        let ended = name.strip_prefix("end");
        if let Some(ended) = ended.filter(|ended| middle_tags(ended).is_some()) {
            if stack.is_empty() {
                out.push(problem("django-close-tag", &tag.bytes, "Closing tag without an opening tag"));
            }
            while let Some(open) = stack.pop() {
                if open.name != ended {
                    // A closing tag of another block leaves this one unclosed and may close an outer one.
                    out.extend(unclosed(&open));
                    continue;
                }
                let message = match ended {
                    "block" => "End block name doesn't match",
                    "partialdef" => "End partialdef name doesn't match",
                    _ => break,
                };
                if let (Some(opened), Some(closed)) = (open.given, given(tag, text))
                    && opened != closed
                {
                    out.push(problem("django-end-block-names", &tag.bytes, message));
                }
                break;
            }
            continue;
        }
        let custom = middle_tags(name).is_none();
        if !custom || names.contains(format!("end{name}").as_str()) {
            stack.push(Open { name, given: given(tag, text), custom, bytes: tag.bytes.clone() });
        } else if let Some(at) = ended.and_then(|e| stack.iter().rposition(|open| open.custom && open.name == e)) {
            stack.remove(at);
        }
    }
    out.extend(stack.iter().filter_map(unclosed));
}

/// Comparison operators of a tag without a space on a side.
fn comparisons(text: &str, tag: &Tag, out: &mut Vec<TemplateProblem>) {
    let bytes = text.as_bytes();
    let (mut i, mut quote) = (tag.arguments.start, None);
    while i < tag.arguments.end {
        let c = bytes[i];
        if let Some(q) = quote {
            i += if c == b'\\' { 2 } else { 1 };
            quote = (c != q).then_some(q);
            continue;
        }
        let two = bytes.get(i + 1) == Some(&b'=');
        let len = match c {
            b'=' | b'!' if two => 2,
            b'<' | b'>' => 1 + usize::from(two),
            _ => {
                quote = matches!(c, b'\'' | b'"').then_some(c);
                i += 1;
                continue;
            }
        };
        let spaced = |at: Option<char>| at.is_none_or(char::is_whitespace);
        let sides = match (spaced(text[..i].chars().next_back()), spaced(text[i + len..].chars().next())) {
            (false, false) => Some("before and after"),
            (false, true) => Some("before"),
            (true, false) => Some("after"),
            (true, true) => None,
        };
        if let Some(sides) = sides {
            let message = format!("Whitespace expected {sides} comparison operator");
            out.push(problem("django-comparison-whitespace", &(i..i + len), message));
        }
        i += len;
    }
}
