//! What stands out in Go strings besides SQL: the verbs of a format, JSON, regular expressions, the keys and options of
//! a struct's tags, and the method and parameters of a route. Go's own grammar has one colour for a whole string.

use super::{Host, children};
use crate::syntax::java::embedded::Tokens;
use crate::syntax::structure::highlight::SyntaxHighlightKind as K;
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;

const HOST: Host = Host::Go;

/// The tokens of the strings of a Go file; those in `taken` have a language, of which only the verbs are not a part.
pub(super) fn find(root: Node, text: &str, taken: &[Range<usize>]) -> Tokens {
    let mut found = Vec::new();
    let mut open = vec![root];
    while let Some(node) = open.pop() {
        match node.kind() {
            "import_declaration" | "comment" => continue,
            "field_declaration" => {
                open.extend(node.child_by_field_name("type"));
                if let Some(tag) = node.child_by_field_name("tag").filter(|t| t.kind() == "raw_string_literal") {
                    tags(text, inside(tag), &mut found);
                }
                continue;
            }
            _ => {}
        }
        if !HOST.literal(node) {
            open.extend(children(node).filter(Node::is_named));
            continue;
        }
        let range = inside(node);
        if range.is_empty() {
            continue;
        }
        let verbs = if takes_format(node, text) { verbs(text, range.clone()) } else { Vec::new() };
        if !taken.iter().any(|t| t.start < range.end && range.start < t.end) {
            let own = &text[range.clone()];
            let tokens = if is_pattern(node, text) {
                pattern(own)
            } else {
                json(own, &verbs, range.start).or_else(|| route(own)).unwrap_or_default()
            };
            let tokens = tokens.into_iter().map(|(r, kind)| (r.start + range.start..r.end + range.start, kind));
            // A verb inside a token has its own colour: the token ends before it.
            found.extend(tokens.filter(|(r, _)| !verbs.iter().any(|v| v.start < r.end && r.start < v.end)));
        }
        found.extend(verbs.into_iter().map(|v| (v, K::Escape)));
    }
    found
}

/// The text of a literal without its quotes.
fn inside(literal: Node) -> Range<usize> {
    let range = literal.byte_range();
    if range.len() < 2 { range.start..range.start } else { range.start + 1..range.end - 1 }
}

/// The function `value` is an argument of, its package or receiver, and which argument it is.
fn call<'t>(value: Node<'t>, text: &'t str) -> Option<(&'t str, &'t str, usize)> {
    let arguments = value.parent().filter(|p| p.kind() == "argument_list")?;
    let function = arguments.parent()?.child_by_field_name("function")?;
    let at = children(arguments).filter(|c| c.is_named() && !c.is_extra()).position(|c| c.id() == value.id())?;
    let of = |n: Node| &text[n.byte_range()];
    match function.kind() {
        "selector_expression" => {
            Some((of(function.child_by_field_name("operand")?), of(function.child_by_field_name("field")?), at))
        }
        "identifier" => Some(("", of(function), at)),
        _ => None,
    }
}

/// Whether the literal, or the sum it is in, is the format of a call: the first string given to `Printf` and its like.
fn takes_format(literal: Node, text: &str) -> bool {
    let mut value = literal;
    while let Some(parent) = value.parent().filter(|p| HOST.join(*p, text)) {
        value = parent;
    }
    let Some((_, name, at)) = call(value, text) else { return false };
    let first = || {
        let arguments = value.parent().expect("a call's argument");
        !children(arguments).filter(Node::is_named).take(at).any(|c| HOST.literal(c) || HOST.join(c, text))
    };
    name.len() > 1 && name.ends_with('f') && first()
}

/// `%s`, `%-10.2f`, `%[1]d` and `%%`.
fn verbs(text: &str, range: Range<usize>) -> Vec<Range<usize>> {
    static VERB: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"%(?:%|[+\-# 0]*(?:\[\d+\])?(?:\d+|\*)?(?:\.(?:\[\d+\])?(?:\d+|\*)?)?(?:\[\d+\])?[a-zA-Z])")
            .expect("a fixed pattern")
    });
    let found = VERB.find_iter(&text[range.clone()]);
    found.map(|m| range.start + m.start()..range.start + m.end()).collect()
}

/// `json:"name,omitempty"`: the key and the options.
fn tags(text: &str, range: Range<usize>, out: &mut Tokens) {
    static PAIR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"([\w.\-]+):"([^",]*)((?:,[^"]*)?)""#).expect("a fixed pattern"));
    for pair in PAIR.captures_iter(&text[range.clone()]) {
        let at = |i: usize| pair.get(i).map(|m| range.start + m.start()..range.start + m.end());
        out.extend(at(1).map(|r| (r, K::Attribute)));
        out.extend(at(3).filter(|r| r.len() > 1).map(|r| (r.start + 1..r.end, K::Keyword)));
    }
}

/// `GET /books/{id}`
fn route(text: &str) -> Option<Tokens> {
    const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];
    static PARAMETER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[^{}/]*\}").expect("a fixed pattern"));
    let (method, path) = text.split_once(' ')?;
    if !METHODS.contains(&method) || !path.starts_with('/') || path.contains([' ', '\n']) {
        return None;
    }
    let parameters = PARAMETER.find_iter(text).map(|m| (m.range(), K::Attribute));
    Some(std::iter::once((0..method.len(), K::Keyword)).chain(parameters).collect())
}

/// Whether the literal is the pattern of a function of `regexp`.
fn is_pattern(literal: Node, text: &str) -> bool {
    literal.kind() == "raw_string_literal"
        && call(literal, text).is_some_and(|(package, name, at)| {
            at == 0
                && package == "regexp"
                && matches!(
                    name,
                    "MustCompile" | "Compile" | "MustCompilePOSIX" | "CompilePOSIX" | "Match" | "MatchString"
                )
        })
}

fn pattern(text: &str) -> Tokens {
    static PART: LazyLock<Regex> = LazyLock::new(|| {
        // An escape; a class; the start of a group; what repeats, joins and anchors.
        Regex::new(r"(\\(?:[pP]\{\w+\}|x\{[0-9A-Fa-f]+\}|[\s\S]))|(\[\^?\]?(?:\\[\s\S]|\[:\^?\w+:\]|[^\]\\])*\])|(\((?:\?(?:P?<\w+>|[imsU\-]*:?))?|\))|(\{\d+(?:,\d*)?\}\??|[*+?]\??|[|^$.])")
            .expect("a fixed pattern")
    });
    let kinds = [K::Escape, K::Regexp, K::Keyword, K::Operator];
    let found = PART.captures_iter(text).filter_map(|c| {
        let (at, kind) = kinds.iter().enumerate().find(|(i, _)| c.get(i + 1).is_some())?;
        Some((c.get(at + 1)?.range(), *kind))
    });
    found.collect()
}

/// The tokens of `text` when it is a JSON object or list; `verbs`, given by the file's bytes from `base`, stand for
/// values.
fn json(text: &str, verbs: &[Range<usize>], base: usize) -> Option<Tokens> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"("(?:[^"\\]|\\.)*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+\-]?\d+)?)|(\btrue\b|\bfalse\b|\bnull\b)"#)
            .expect("a fixed pattern")
    });
    if !text.trim_start().starts_with(['{', '[']) || !text.trim_end().ends_with(['}', ']']) {
        return None;
    }
    let mut value = text.as_bytes().to_vec();
    for verb in verbs {
        // As long as before, a number between quotes and without them.
        value[verb.start - base..verb.end - base].fill(b'1');
    }
    serde_json::from_slice::<serde::de::IgnoredAny>(&value).ok()?;
    let found = TOKEN.captures_iter(text).filter_map(|c| {
        let of = |i: usize| c.get(i).map(|m| m.range());
        match (of(1), of(2)) {
            (Some(key), Some(_)) => Some((key, K::Property)),
            (Some(_), None) => None,
            _ => of(3).map(|r| (r, K::Number)).or_else(|| of(4).map(|r| (r, K::Keyword))),
        }
    });
    Some(found.collect())
}

/// The commands that goose and dbmate read from the comments of a migration: `-- +goose Up`, `-- migrate:down`.
pub(super) fn migration(text: &str) -> Tokens {
    static COMMAND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^[ \t]*--[ \t]*(\+goose[ \t]+\w+(?:[ \t]+\w+)*|migrate:(?:up|down)\b[^\r\n]*)")
            .expect("a fixed pattern")
    });
    if !text.contains("+goose") && !text.contains("migrate:") {
        return Vec::new();
    }
    COMMAND.captures_iter(text).filter_map(|c| Some((c.get(1)?.range(), K::Keyword))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_migration_has_its_commands() {
        let text = "-- +goose Up\n-- +goose StatementBegin\nSELECT 1; -- +goose Down\n-- a goose\n  -- migrate:up transaction:false\r\n--migrate:down\n";
        let found: Vec<_> = migration(text).into_iter().map(|(r, _)| &text[r]).collect();
        assert_eq!(found, ["+goose Up", "+goose StatementBegin", "migrate:up transaction:false", "migrate:down"]);
        assert!(migration("-- up\nSELECT 1;\n").is_empty());
    }
}
