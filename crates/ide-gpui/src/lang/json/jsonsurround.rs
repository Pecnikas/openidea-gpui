//! What Surround With wraps in JSON: whole values or properties, without the commas around them, in an object, an array
//! or a string.

use crate::edit::templates::templates::{Entry, Var};
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Value,
    Values,
    Properties,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub range: Range<usize>,
    pub kind: Kind,
}

/// The surrounder that makes a string of the text.
const QUOTES: &str = "json.quotes";

/// A container being read.
struct Container {
    open: Option<u8>,
    from: usize,
    /// The complete elements, or properties of an object.
    items: Vec<Range<usize>>,
    /// An object's property name whose value hasn't been read, and whether its `:` has.
    name: Option<(usize, bool)>,
}

/// The tokens of `text`, comments aside: the names and comments of JSON5 are no JSON for the grammar.
fn tokens(text: &str) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < bytes.len() {
        let from = i;
        match bytes[i] {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                i = text[i..].find('\n').map_or(text.len(), |n| i + n);
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = text[i + 2..].find("*/").map_or(text.len(), |n| i + n + 4);
                continue;
            }
            quote @ (b'"' | b'\'') => {
                i += 1;
                while i < bytes.len() && bytes[i] != quote && bytes[i] != b'\n' {
                    i += if bytes[i] == b'\\' && bytes.get(i + 1).is_some_and(|c| *c != b'\n') { 2 } else { 1 };
                }
                i += usize::from(bytes.get(i) == Some(&quote));
            }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => i += 1,
            c if c.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            _ => {
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'"' | b'\'' | b'{' | b'}' | b'[' | b']' | b':' | b',')
                    && !(bytes[i] == b'/' && matches!(bytes.get(i + 1), Some(b'/' | b'*')))
                {
                    i += 1;
                }
            }
        }
        out.push(from..i.min(bytes.len()));
    }
    out
}

/// The values or properties that `range` covers: a token selected in part counts as a whole, and the commas at the edges
/// don't count. With `extend` (a line at the caret) the last one may go on after it. `None` for a property name or
/// anything incomplete.
pub fn target(text: &str, range: Range<usize>, extend: bool) -> Option<Target> {
    let tokens = tokens(text);
    let mut covered =
        tokens.iter().filter(|t| t.start < range.end && t.end > range.start && &text[(*t).clone()] != ",").peekable();
    let start = covered.peek()?.start;
    let end = covered.last()?.end;
    let ends = |item: &Range<usize>| item.end == end || extend && item.start < end && item.end > end;
    let in_container = |c: &Container| {
        let open = c.open?;
        let first = c.items.iter().position(|i| i.start == start)?;
        let last = c.items.iter().position(ends).filter(|last| *last >= first)?;
        let kind = if open == b'{' { Kind::Properties } else { Kind::Values };
        Some(Target { range: start..c.items[last].end, kind })
    };
    let new = |open, from| Container { open, from, items: Vec::new(), name: None };
    let mut open = vec![new(None, 0)];
    // Puts a value in the innermost container; the target if it is the one covered.
    let add = |open: &mut Vec<Container>, value: Range<usize>| {
        let parent = open.last_mut()?;
        if parent.open == Some(b'{') {
            let (name, _) = parent.name.take_if(|(_, colon)| *colon)?;
            parent.items.push(name..value.end);
        } else {
            parent.items.push(value.clone());
        }
        (value.start == start && ends(&value)).then_some(Target { range: value, kind: Kind::Value })
    };
    for token in tokens {
        let found = match text.as_bytes()[token.start] {
            c @ (b'{' | b'[') => {
                open.push(new(Some(c), token.start));
                None
            }
            b'}' | b']' => {
                let closed = open.pop().filter(|c| c.open.is_some())?;
                in_container(&closed).or_else(|| add(&mut open, closed.from..token.end))
            }
            b',' => {
                open.last_mut()?.name = None;
                None
            }
            b':' => {
                if let Some(name) = &mut open.last_mut()?.name {
                    name.1 = true;
                }
                None
            }
            _ => match open.last_mut()? {
                parent if parent.open == Some(b'{') && !parent.name.is_some_and(|(_, colon)| colon) => {
                    parent.name = Some((token.start, false));
                    None
                }
                _ => add(&mut open, token),
            },
        };
        if found.is_some() {
            return found;
        }
    }
    open.iter().find_map(in_container)
}

/// The surrounders for what is covered.
pub fn entries(kind: Kind) -> Vec<Entry> {
    let object = match kind {
        Kind::Value => Some("{\n\t\"$NAME$\": $SELECTION$\n}$END$"),
        Kind::Properties => Some("\"$NAME$\": {\n\t$SELECTION$\n}$END$"),
        Kind::Values => None,
    };
    let list = (kind != Kind::Properties).then_some([
        ("json.array", "Array Literal", "[\n\t$SELECTION$\n]$END$"),
        (QUOTES, "Quotes", "$SELECTION$$END$"),
    ]);
    let all = object.map(|body| ("json.object", "Object Literal", body)).into_iter().chain(list.into_iter().flatten());
    all.zip('1'..)
        .map(|((id, label, body), mnemonic)| Entry {
            id: id.into(),
            label: crate::app::locale::text(label).to_string(),
            description: String::new(),
            body: body.into(),
            variables: vec![Var {
                name: "NAME".into(),
                default_value: Some("\"property\"".into()),
                ..Default::default()
            }],
            mnemonic: Some((mnemonic, None)),
            template: false,
        })
        .collect()
}

/// Whether `entry` is one of [`entries`].
pub fn is_own(entry: &Entry) -> bool {
    entry.id.starts_with("json.") && !entry.template
}

/// What `entry` puts in place of `$SELECTION$`: Quotes makes a string of it.
pub fn surrounded(entry: &Entry, selection: &str) -> String {
    if entry.id == QUOTES { serde_json::Value::from(selection).to_string() } else { selection.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// What is covered between `«` and `»`, or on the line of `|`.
    fn covered(marked: &str) -> Option<(String, Kind)> {
        let text = marked.replace(['«', '»', '|'], "");
        let found = if let Some(caret) = marked.find('|') {
            let from = text[..caret].rfind('\n').map_or(0, |i| i + 1);
            let to = text[caret..].find('\n').map_or(text.len(), |i| caret + i);
            target(&text, from..to, true)
        } else {
            let from = marked.find('«').unwrap();
            target(&text, from..marked.find('»').unwrap() - '«'.len_utf8(), false)
        };
        found.map(|t| (text[t.range].to_owned(), t.kind))
    }

    #[test]
    fn whole_values_and_properties_are_covered() {
        use Kind::{Properties, Value, Values};
        for (marked, want, kind) in [
            ("[«42»]", "42", Value),
            ("{\n  «\"foo\": null»\n}", "\"foo\": null", Properties),
            ("{\n  «\"foo\": null,\n  \"bar\": fal»se\n}", "\"foo\": null,\n  \"bar\": false", Properties),
            ("{\n«  \"a\": { \"b\": 1 },\n»  \"c\": 2\n}", "\"a\": { \"b\": 1 }", Properties),
            ("{\n  \"main\": «{ \"id\": 1 }»\n}", "{ \"id\": 1 }", Value),
            ("{\n  \"a\": 1|,\n  \"b\": 2\n}", "\"a\": 1", Properties),
            ("{\n  \"a\": {|\n    \"b\": 2\n  },\n  \"c\": 3\n}", "\"a\": {\n    \"b\": 2\n  }", Properties),
            ("|[null]", "[null]", Value),
            ("{ \"q\": [2, «3, \"a\"», \"b\"] }", "3, \"a\"", Values),
            ("[\n«  1,\n  2,\n»  3\n]", "1,\n  2", Values),
            (
                "{\n  // \"x\": [\n«  \"a\": 1, /* } */\n  \"b\": 2, // last»\n}",
                "\"a\": 1, /* } */\n  \"b\": 2",
                Properties,
            ),
        ] {
            assert_eq!(covered(marked), Some((want.to_owned(), kind)), "{marked}");
        }
        for marked in [
            "{ «\"a\"»: 1 }",
            "{ «\"a\":» 1 }",
            "{ «\"a\": { \"b\": 1», \"c\": 2 } }",
            "{\n  \"a\": {\n  }|\n}",
            "[\n|\n]",
            "[1«,» 2]",
            "«{}\n{}»",
            "{\n  // \"a\": 1|\n}",
        ] {
            assert_eq!(covered(marked), None, "{marked}");
        }
    }

    #[test]
    fn the_surrounders_fit_what_is_covered() {
        let labels = |kind| entries(kind).into_iter().map(|e| e.id).collect::<Vec<_>>();
        assert_eq!(labels(Kind::Value), ["json.object", "json.array", QUOTES]);
        assert_eq!(labels(Kind::Values), ["json.array", QUOTES]);
        assert_eq!(labels(Kind::Properties), ["json.object"]);
        let quotes = &entries(Kind::Values)[1];
        assert_eq!(surrounded(quotes, "3, \"a\\b\""), "\"3, \\\"a\\\\b\\\"\"");
    }
}
