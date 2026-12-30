//! Edits of a template: the line Enter opens between two tags, and text marked for translation.

use super::project::load_edit;
use super::{Tag, Token, scan, tags, template};
use std::ops::Range;

/// Whether only spaces and `{# … #}` comments are in `gap`.
fn is_blank(gap: &str) -> bool {
    let mut rest = gap.trim_start();
    while let Some(comment) = rest.strip_prefix("{#") {
        let Some(end) = comment.find("#}") else { return false };
        rest = comment[end + 2..].trim_start();
    }
    rest.is_empty() && !gap.contains('\n')
}

/// Where the tag starts whose block ends right after `at`, with nothing between the two tags.
pub fn empty_block(text: &str, at: usize) -> Option<usize> {
    let tags = tags(text);
    let next = tags.iter().position(|t| t.bytes.start >= at)?;
    let (open, close) = (tags.get(next.checked_sub(1)?)?, &tags[next]);
    let pair = open.bytes.end <= at && close.name.strip_prefix("end") == Some(open.name);
    (pair && !open.name.starts_with("end") && is_blank(&text[open.bytes.end..close.bytes.start]))
        .then_some(open.bytes.start)
}

/// The regions that are not text to translate: raw blocks and what is translated already.
fn is_taken(tags: &[Tag], selected: &Range<usize>) -> bool {
    let mut open: Option<&Tag> = None;
    for tag in tags {
        match open {
            None if matches!(tag.name, "comment" | "verbatim" | "blocktrans" | "blocktranslate") => open = Some(tag),
            Some(start) if tag.name.strip_prefix("end") == Some(start.name) => {
                if start.bytes.start < selected.end && selected.start < tag.bytes.end {
                    return true;
                }
                open = None;
            }
            _ => {}
        }
    }
    open.is_some_and(|start| start.bytes.start < selected.end)
}

/// Whether `at` is in the markup of an HTML tag: after a `<` that no `>` closes. Template tags are not read.
fn in_markup(text: &str, at: usize) -> bool {
    let mut markup = false;
    let mut end = 0;
    let spans = template::elements(text)
        .into_iter()
        .map(|e| e.bytes)
        .take_while(|s| s.end <= at)
        .chain(std::iter::once(at..at));
    for span in spans {
        for (i, c) in text[end.min(span.start)..span.start].char_indices() {
            let next = text[end + i + 1..].chars().next();
            match c {
                '<' if next.is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!') => markup = true,
                '>' => markup = false,
                _ => {}
            }
        }
        end = span.end;
    }
    markup
}

/// The edits that mark the selected text for translation: `{% trans "…" %}`, or `{% blocktrans %}` around several lines
/// or variables; and the `{% load i18n %}` it needs.
pub fn wrap_for_translation(text: &str, selected: Range<usize>) -> Option<Vec<(Range<usize>, String)>> {
    let own = &text[selected.clone()];
    let from = selected.start + own.len() - own.trim_start().len();
    let selected = from..from + own.trim().len();
    let content = &text[selected.clone()];
    if content.is_empty() || content.contains('<') || content.contains('>') {
        return None;
    }
    let tags = tags(text);
    let cut = |span: &Range<usize>| span.start < selected.end && selected.start < span.end;
    let mut variables = 0;
    for token in scan(text) {
        match token {
            Token::Variable(at) if cut(&at) => {
                if at.start < selected.start || selected.end < at.end {
                    return None;
                }
                variables += 1;
                if at == selected {
                    return None;
                }
            }
            Token::Tag(tag) if cut(&tag.bytes) => return None,
            Token::UnclosedComment(at) | Token::StrayCommentEnd(at) if cut(&at) => return None,
            _ => {}
        }
    }
    let line = &text[text[..selected.start].rfind('\n').map_or(0, |n| n + 1)..selected.start];
    let comment = line.rfind("{#").is_some_and(|at| !line[at..].contains("#}"));
    if comment || content.contains("{#") || is_taken(&tags, &selected) || in_markup(text, selected.start) {
        return None;
    }
    let quote = content.chars().next().filter(|c| matches!(c, '"' | '\''));
    let quoted = quote.is_some_and(|q| content.len() > 1 && content[1..].find(q) == Some(content.len() - 2));
    let literal = match (quoted, content.contains('"'), content.contains('\'')) {
        _ if variables > 0 || content.contains('\n') => None,
        (true, ..) => Some(content.to_owned()),
        (_, false, _) => Some(format!("\"{content}\"")),
        (_, true, false) => Some(format!("'{content}'")),
        (_, true, true) => None,
    };
    let wrapped = match literal {
        Some(literal) => format!("{{% trans {literal} %}}"),
        None => format!("{{% blocktrans %}}{content}{{% endblocktrans %}}"),
    };
    let mut depth = 0usize;
    let mut loaded = false;
    for tag in &tags {
        if super::middle_tags(tag.name).is_some() {
            depth += 1;
        } else if tag.name.starts_with("end") {
            depth = depth.saturating_sub(1);
        }
        let mut names = text[tag.arguments.clone()].split_whitespace();
        loaded |= tag.name == "load" && depth == 0 && names.any(|n| n == "i18n" || n.ends_with(".i18n"));
    }
    let mut edits = vec![(selected, wrapped)];
    if !loaded {
        let (at, load) = load_edit(text, "i18n");
        edits.push((at..at, load));
        edits.sort_by_key(|(at, _)| at.start);
    }
    Some(edits)
}
