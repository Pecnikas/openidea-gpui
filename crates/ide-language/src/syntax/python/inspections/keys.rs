//! Dictionaries that give one key more than once.

use super::{Found, Source, has_comment, is_number, is_string_literal};
use crate::syntax::python::intentions::{line_end, line_start};
use crate::syntax::rewrites::{Edit, all_children, children, is_blank, operands};
use std::collections::BTreeMap;
use tree_sitter::Node;

/// A key as its value: what equal keys share, and what the message shows.
struct Key {
    same: String,
    shown: String,
}

struct Entry {
    key: Key,
    bytes: std::ops::Range<usize>,
    /// Removes the entry, where that leaves the rest as it is.
    removal: Option<Vec<Edit>>,
}

/// The value of one string literal and whether it is bytes; `None` when it can't be told.
fn string_value(text: &str) -> Option<(bool, String)> {
    let quote = text.find(['"', '\''])?;
    let prefix = text[..quote].to_ascii_lowercase();
    if !matches!(prefix.as_str(), "" | "r" | "u" | "b" | "f" | "rb" | "br" | "rf" | "fr") {
        return None;
    }
    let (raw, bytes, format) = (prefix.contains('r'), prefix.contains('b'), prefix.contains('f'));
    let rest = &text[quote..];
    let triple = rest.starts_with("\"\"\"") || rest.starts_with("'''");
    let mark = &rest[..if triple { 3 } else { 1 }];
    let body = rest.strip_prefix(mark)?.strip_suffix(mark)?.replace("\r\n", "\n");
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if format && matches!(c, '{' | '}') {
            if chars.next() != Some(c) {
                return None;
            }
            out.push(c);
            continue;
        }
        if bytes && !c.is_ascii() || !triple && c == '\n' {
            return None;
        }
        if c != '\\' {
            out.push(c);
            continue;
        }
        let escaped = chars.next()?;
        if raw {
            out.extend([c, escaped]);
            continue;
        }
        let mut digits = |first: Option<char>, radix: u32, least: usize, most: usize| {
            let mut code = first.map_or(0, |c| c.to_digit(radix).unwrap_or(0));
            let mut count = usize::from(first.is_some());
            while count < most
                && let Some(digit) = chars.peek().and_then(|c| c.to_digit(radix))
            {
                code = code * radix + digit;
                count += 1;
                chars.next();
            }
            (count >= least && !(bytes && code > 255)).then(|| char::from_u32(code)).flatten()
        };
        let value = match escaped {
            '\n' => continue,
            '\\' | '\'' | '"' => escaped,
            'a' => '\u{7}',
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\u{b}',
            '0'..='7' => digits(Some(escaped), 8, 1, 3)?,
            'x' => digits(None, 16, 2, 2)?,
            'u' if !bytes => digits(None, 16, 4, 4)?,
            'U' if !bytes => digits(None, 16, 8, 8)?,
            // A character by its name needs the names.
            'N' if !bytes => return None,
            _ => {
                out.push('\\');
                escaped
            }
        };
        out.push(value);
    }
    Some((bytes, out))
}

fn string_key(source: &Source, node: Node) -> Option<Key> {
    let parts = if node.kind() == "string" { vec![node] } else { operands(node) };
    let mut whole: Option<(bool, String)> = None;
    for part in parts {
        let (bytes, value) = string_value(source.of(part))?;
        let (kind, text) = whole.get_or_insert((bytes, String::new()));
        if *kind != bytes {
            return None;
        }
        text.push_str(&value);
    }
    let (bytes, shown) = whole?;
    Some(Key { same: format!("{}{shown}", if bytes { "b:" } else { "s:" }), shown })
}

/// A number by its value: a whole one in its digits, else its parts.
enum Number {
    Whole { negative: bool, digits: String },
    Real(f64),
    Complex(f64, f64),
}

impl Number {
    fn real(&self) -> Option<f64> {
        let value = match self {
            Self::Whole { negative, digits } => digits.parse::<f64>().ok()? * if *negative { -1. } else { 1. },
            Self::Real(value) => *value,
            Self::Complex(..) => return None,
        };
        value.is_finite().then_some(value)
    }

    fn negated(self) -> Self {
        match self {
            Self::Whole { negative, digits } => Self::Whole { negative: !negative, digits },
            Self::Real(value) => Self::Real(-value),
            Self::Complex(real, imaginary) => Self::Complex(-real, -imaginary),
        }
    }

    fn shown(&self) -> String {
        // A float that is a whole number equals that number.
        let float = |v: f64| {
            if v == 0. {
                "0".into()
            } else if v.fract() == 0. {
                format!("{v:.0}")
            } else {
                v.to_string()
            }
        };
        match self {
            Self::Whole { negative, digits } if *negative && digits != "0" => format!("-{digits}"),
            Self::Whole { digits, .. } => digits.clone(),
            Self::Real(value) | Self::Complex(value, 0.) => float(*value),
            Self::Complex(0., imaginary) => format!("{}j", float(*imaginary)),
            Self::Complex(real, imaginary) => {
                format!("{}{}{}j", float(*real), if *imaginary < 0. { "" } else { "+" }, float(*imaginary))
            }
        }
    }
}

fn number_literal(text: &str) -> Option<Number> {
    let text = text.replace('_', "").to_ascii_lowercase();
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = text.strip_prefix(prefix) {
            let digits = u128::from_str_radix(digits, radix).ok()?.to_string();
            return Some(Number::Whole { negative: false, digits });
        }
    }
    if let Some(imaginary) = text.strip_suffix('j') {
        return imaginary.parse().ok().filter(|v: &f64| v.is_finite()).map(|v| Number::Complex(0., v));
    }
    if text.bytes().all(|b| b.is_ascii_digit()) {
        let digits = text.trim_start_matches('0');
        return Some(Number::Whole {
            negative: false,
            digits: if digits.is_empty() { "0".into() } else { digits.into() },
        });
    }
    text.parse().ok().map(Number::Real)
}

fn number(source: &Source, node: Node) -> Option<Number> {
    if is_number(node) {
        return number_literal(source.of(node));
    }
    let sign = node.child_by_field_name("operator").map(|o| o.kind()).filter(|o| matches!(*o, "+" | "-"))?;
    match node.kind() {
        "unary_operator" => {
            let value = number(source, node.child_by_field_name("argument")?)?;
            Some(if sign == "-" { value.negated() } else { value })
        }
        "binary_operator" => {
            let real = number(source, node.child_by_field_name("left")?)?.real()?;
            let Number::Complex(0., imaginary) = number(source, node.child_by_field_name("right")?)? else {
                return None;
            };
            Some(Number::Complex(real, if sign == "-" { -imaginary } else { imaginary }))
        }
        _ => None,
    }
}

fn is_reference(node: Node) -> bool {
    node.kind() == "identifier"
        || node.kind() == "attribute" && node.child_by_field_name("object").is_some_and(is_reference)
}

/// The key `node` is, when its value can be told from the text.
fn key(source: &Source, node: Node) -> Option<Key> {
    if node.has_error() || has_comment(node) && !is_string_literal(node) {
        return None;
    }
    let text = source.of(node);
    match node.kind() {
        "true" | "false" | "none" => Some(Key { same: format!("lit:{text}"), shown: text.into() }),
        _ if is_string_literal(node) => string_key(source, node),
        _ if is_reference(node) => Some(Key { same: format!("ref:{text}"), shown: text.into() }),
        _ => number(source, node).map(|n| n.shown()).map(|shown| Key { same: format!("n:{shown}"), shown }),
    }
}

/// The edits that take `pair` out of its dictionary with one of the commas beside it.
fn removal(source: &Source, dictionary: Node, pair: Node) -> Option<Vec<Edit>> {
    let text = source.text;
    let (from, to) = (pair.start_byte(), pair.end_byte());
    let line = line_start(text, from)..line_end(text, to);
    let commented = |range: &std::ops::Range<usize>| {
        all_children(dictionary)
            .into_iter()
            .any(|c| c.kind() == "comment" && c.start_byte() < range.end && c.end_byte() > range.start)
    };
    if text[from..to].contains('\n') || pair.has_error() || has_comment(pair) || commented(&line) {
        return None;
    }
    let whole_line = line.start..(line.end + 1).min(text.len());
    let all = children(dictionary);
    let at = all.iter().position(|n| n.id() == pair.id())?;
    let comma = |n: Option<&Node>| n.filter(|n| n.kind() == ",").map(|n| n.byte_range());
    let own_line = is_blank(&text[line.start..from]);
    let edits = if let Some(comma) = comma(all.get(at + 1)) {
        if comma.end > line.end {
            return None;
        }
        let rest = &text[comma.end..line.end];
        if own_line && rest.trim().is_empty() {
            vec![whole_line]
        } else {
            let blank = rest.len() - rest.trim_start_matches([' ', '\t']).len();
            let entry = from..comma.end + blank;
            vec![entry]
        }
    } else {
        let comma = comma(at.checked_sub(1).and_then(|before| all.get(before)))?;
        if own_line && text[to..line.end].trim().is_empty() {
            vec![comma, whole_line]
        } else {
            let entry = comma.start..to;
            vec![entry]
        }
    };
    if edits.iter().any(commented) {
        return None;
    }
    Some(edits.into_iter().map(|range| (range, String::new())).collect())
}

fn literal_entries(source: &Source, dictionary: Node) -> Vec<Entry> {
    let pairs = operands(dictionary).into_iter().filter(|n| n.kind() == "pair");
    let entry = |pair: Node| {
        let node = pair.child_by_field_name("key")?;
        let removal = removal(source, dictionary, pair);
        Some(Entry { key: key(source, node)?, bytes: node.byte_range(), removal })
    };
    pairs.filter_map(entry).collect()
}

fn unwrapped(mut node: Node) -> Option<Node> {
    while node.kind() == "parenthesized_expression" {
        let [inner] = operands(node)[..] else { return None };
        node = inner;
    }
    Some(node)
}

/// The keywords and the pairs of `dict(…)`.
fn call_entries(source: &Source, call: Node) -> Vec<Entry> {
    let Some(arguments) = call.child_by_field_name("arguments").filter(|a| a.kind() == "argument_list") else {
        return Vec::new();
    };
    let (mut out, mut positional) = (Vec::new(), Vec::new());
    for argument in operands(arguments) {
        match argument.kind() {
            "keyword_argument" => {
                let Some(name) = argument.child_by_field_name("name") else { continue };
                let shown = source.of(name).to_owned();
                let key = Key { same: format!("s:{shown}"), shown };
                out.push(Entry { key, bytes: name.byte_range(), removal: None });
            }
            "dictionary_splat" => {}
            _ => positional.push(argument),
        }
    }
    let [only] = positional[..] else { return out };
    if let Some(list) = unwrapped(only).filter(|n| matches!(n.kind(), "list" | "tuple")) {
        for pair in operands(list).into_iter().filter_map(unwrapped).filter(|n| n.kind() == "tuple") {
            if let [first, _] = operands(pair)[..]
                && let Some(key) = key(source, first)
            {
                out.push(Entry { key, bytes: first.byte_range(), removal: None });
            }
        }
    }
    out
}

pub(super) fn duplicates(source: &Source, out: &mut Vec<Found>) {
    let mut calls = Vec::new();
    let mut report = |entries: Vec<Entry>| {
        let mut groups: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
        for entry in entries {
            groups.entry(entry.key.same.clone()).or_default().push(entry);
        }
        for entry in groups.into_values().filter(|g| g.len() > 1).flatten() {
            let found = Found::new(entry.bytes, format!("Dictionary contains duplicate keys '{}'", entry.key.shown));
            out.push(match entry.removal {
                Some(edits) => found.fix("Remove this key", edits),
                None => found,
            });
        }
    };
    source.each(|node| match node.kind() {
        "dictionary" => report(literal_entries(source, node)),
        "call" if !node.has_error() && node.child_by_field_name("function").is_some_and(|f| source.of(f) == "dict") => {
            calls.push(node);
        }
        _ => {}
    });
    if !calls.is_empty() && !source.names().contains("dict") {
        calls.into_iter().for_each(|call| report(call_entries(source, call)));
    }
}
