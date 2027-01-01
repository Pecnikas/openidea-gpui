//! JetBrains' inspections for YAML.

use super::{Finding, fixed};
use crate::syntax::intentions::Ask;
use crate::syntax::rewrites::{all_children, ancestors, child_of_kind};
use regex_lite::Regex;
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;

/// Goes through every node below `node` in the order of the text.
fn walk<'t>(node: Node<'t>, visit: &mut dyn FnMut(Node<'t>)) {
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        visit(node);
        stack.extend(all_children(node).into_iter().rev());
    }
}

/// `x: &a {y: *a}`: writing out the alias would never end.
pub(super) fn recursive_alias(ask: &Ask, out: &mut Vec<Finding>) {
    let Some(tree) = ask.tree else { return };
    for document in all_children(tree.root_node()) {
        // An alias is for the last anchor of its name before it in the document.
        let mut anchored: HashMap<&str, Range<usize>> = HashMap::new();
        walk(document, &mut |node| match node.kind() {
            "anchor" => {
                let value = node.parent().map_or(node.byte_range(), |p| p.byte_range());
                anchored.insert(&ask.text[node.start_byte() + 1..node.end_byte()], value);
            }
            "alias" => {
                let range = node.byte_range();
                let name = &ask.text[range.start + 1..range.end];
                // In `{*a: 1}` the grammar takes the `:` of the key for a part of the name.
                let key = || ancestors(node).nth(2).is_some_and(|p| matches!(p.kind(), "flow_mapping" | "ERROR"));
                let short = name.strip_suffix(':').filter(|short| anchored.contains_key(short) && key());
                let value = anchored.get(name).or_else(|| anchored.get(short?));
                if value.is_some_and(|v| v.start <= range.start && range.end <= v.end) {
                    out.push(Finding {
                        producer: "yaml-recursive-alias",
                        reach: range.clone(),
                        range,
                        message: "Alias can't be recursive".into(),
                        values: Vec::new(),
                        fixes: Vec::new(),
                    });
                }
            }
            _ => {}
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Type {
    Boolean,
    Number,
    String,
}

impl Type {
    fn name(self) -> &'static str {
        match self {
            Self::Boolean => "boolean",
            Self::Number => "number",
            Self::String => "string",
        }
    }

    /// What JetBrains takes the scalar `text` with `tag` in front of it for.
    fn of(text: &str, quoted: bool, tag: Option<&str>) -> Self {
        // Integers in all bases, sexagesimal and comma-grouped ones, then what Java reads as a float.
        static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
            let integer = r"[-+]?0b[0-1_]+|[-+]?0[0-7_]+|[-+]?(?:0|[1-9][0-9_]*)|[-+]?0x[0-9a-fA-F_]+|[-+]?[1-9][0-9_]*(?::[0-5]?[0-9])+|[-+]?[0-9]+(?:,[0-9]+)+";
            let decimal = r"(?:[0-9]+\.[0-9]*|\.[0-9]+|[0-9]+)(?:[eE][+-]?[0-9]+)?[fFdD]?";
            let hexadecimal = r"0[xX](?:[0-9a-fA-F]+(?:\.[0-9a-fA-F]*)?|\.[0-9a-fA-F]+)[pP][+-]?[0-9]+[fFdD]?";
            let float = format!("[+-]?(?:NaN|Infinity|{decimal}|{hexadecimal})");
            Regex::new(&format!("^(?:{integer}|{float})$")).expect("a valid pattern")
        });
        let boolean = || {
            let lower = text.to_ascii_lowercase();
            let capital = text.get(..1).is_some_and(|c| *c != lower[..1]) && text[1..] == lower[1..];
            matches!(&*lower, "true" | "false" | "on" | "off" | "yes" | "no")
                && (text == lower || capital || text == text.to_ascii_uppercase())
        };
        match tag {
            _ if quoted => Self::String,
            None if boolean() => Self::Boolean,
            None if NUMBER.is_match(text) => Self::Number,
            Some(tag) if tag.contains("bool") && boolean() => Self::Boolean,
            Some(tag) if ["int", "float", "double", "number"].iter().any(|t| tag.contains(t)) => Self::Number,
            _ => Self::String,
        }
    }
}

struct Scalar {
    /// With its tag and anchor.
    whole: Range<usize>,
    range: Range<usize>,
    type_: Type,
    quote: Option<char>,
}

fn is_scalar(node: Node) -> bool {
    matches!(node.kind(), "plain_scalar" | "double_quote_scalar" | "single_quote_scalar")
}

/// What a key written as `source` says; the quotes and the escapes in them are not part of it.
fn key_text(source: &str) -> Cow<'_, str> {
    let inner = |quote| source.strip_prefix(quote).map(|rest| rest.strip_suffix(quote).unwrap_or(rest));
    if let Some(single) = inner('\'') {
        return single.replace("''", "'").into();
    }
    match inner('"') {
        Some(double) if double.contains('\\') => unescaped(double).into(),
        Some(double) => double.into(),
        None => source.into(),
    }
}

/// The text of a double-quoted scalar; an escape YAML does not have stays as it is written.
fn unescaped(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let Some(code) = rest[1..].chars().next() else { break };
        let digits = match code {
            'x' => 2,
            'u' => 4,
            'U' => 8,
            _ => 0,
        };
        let hex = rest.get(2..2 + digits).filter(|h| digits > 0 && h.bytes().all(|b| b.is_ascii_hexdigit()));
        let value = match code {
            _ if hex.is_some() => hex.and_then(|h| char::from_u32(u32::from_str_radix(h, 16).ok()?)),
            '0' => Some('\0'),
            'a' => Some('\x07'),
            'b' => Some('\x08'),
            't' | '\t' => Some('\t'),
            'n' => Some('\n'),
            'v' => Some('\x0b'),
            'f' => Some('\x0c'),
            'r' => Some('\r'),
            'e' => Some('\x1b'),
            ' ' | '"' | '/' | '\\' => Some(code),
            'N' => Some('\u{85}'),
            '_' => Some('\u{a0}'),
            'L' => Some('\u{2028}'),
            'P' => Some('\u{2029}'),
            _ => None,
        };
        let end = 1 + code.len_utf8() + hex.map_or(0, str::len);
        match value {
            Some(value) => out.push(value),
            None => out.push_str(&rest[..end]),
        }
        rest = &rest[end..];
    }
    out + rest
}

/// The sequence the value `node` is in and the keys to it from there; `None` for a key and outside of sequences.
fn place<'a>(node: Node, text: &'a str) -> Option<(usize, Vec<Cow<'a, str>>)> {
    let mut keys = Vec::new();
    let mut from = node;
    for at in ancestors(node).skip(1) {
        match at.kind() {
            "block_sequence" | "flow_sequence" => return Some((at.id(), keys)),
            "block_mapping_pair" | "flow_pair" => {
                let key = at.child_by_field_name("key");
                if key == Some(from) || at.child_by_field_name("value") != Some(from) {
                    return None;
                }
                let scalar = key.and_then(|k| all_children(k).into_iter().find(|n| is_scalar(*n)));
                let source = scalar.or(key).map_or("", |k| &text[k.byte_range()]);
                let plain = scalar.is_none_or(|s| s.kind() == "plain_scalar");
                keys.push(if plain { source.into() } else { key_text(source) });
            }
            "flow_mapping" if matches!(from.kind(), "flow_node") => return None,
            _ => {}
        }
        from = at;
    }
    None
}

fn quoted(text: &str, quote: char) -> String {
    match quote {
        '"' => format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"")),
        _ => format!("'{}'", text.replace('\'', "''")),
    }
}

/// A scalar in a sequence that has another type than most at the same place in the other items.
pub(super) fn incompatible_types(ask: &Ask, out: &mut Vec<Finding>) {
    let Some(tree) = ask.tree else { return };
    let mut groups: Vec<Vec<Scalar>> = Vec::new();
    let mut index = HashMap::new();
    walk(tree.root_node(), &mut |node| {
        if !is_scalar(node) || node.has_error() {
            return;
        }
        let Some(owner) = node.parent().filter(|p| p.kind() == "flow_node") else { return };
        let Some(place) = place(node, ask.text) else { return };
        let source = &ask.text[node.byte_range()];
        let quote = (node.kind() != "plain_scalar").then(|| if source.starts_with('\'') { '\'' } else { '"' });
        let tag = child_of_kind(owner, "tag").map(|t| &ask.text[t.byte_range()]);
        let group = *index.entry(place).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[group].push(Scalar {
            whole: owner.start_byte()..node.end_byte(),
            range: node.byte_range(),
            type_: Type::of(source, quote.is_some(), tag),
            quote,
        });
    });
    for group in groups {
        let count = |t: Type| group.iter().filter(|s| s.type_ == t).count();
        let most = group.iter().map(|s| count(s.type_)).max().unwrap_or(0);
        // Of types that are used as often, the first.
        let Some(popular) = group.iter().map(|s| s.type_).find(|t| count(*t) == most) else { continue };
        let quote = group.iter().find_map(|s| s.quote).unwrap_or('"');
        let wrap = |s: &Scalar| (s.range.clone(), quoted(&ask.text[s.range.clone()], quote));
        for scalar in group.iter().filter(|s| s.type_ != popular) {
            let mut fixes = Vec::new();
            if popular == Type::String {
                let edit = wrap(scalar);
                let caret = edit.0.start + edit.1.len();
                fixes.extend(fixed("Wrap with quotes", vec![edit], caret));
                let edits: Vec<_> = group.iter().filter(|s| s.quote.is_none()).map(wrap).collect();
                if edits.len() > 1 {
                    let caret = crate::moved(scalar.range.start, &edits);
                    fixes.extend(fixed("Wrap all scalars in sequence with quotes", edits, caret));
                }
            }
            out.push(Finding {
                producer: "yaml-incompatible-types",
                range: scalar.whole.clone(),
                reach: scalar.whole.clone(),
                message: "The type of value is '{actual}' while other values use type '{popular}'".into(),
                values: vec![("actual", scalar.type_.name().into()), ("popular", popular.name().into())],
                fixes,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::check;
    use super::Type;

    #[test]
    fn an_alias_in_its_own_anchor_is_recursive() {
        let found = |text| check("yaml", "yaml-recursive-alias", text).into_iter().map(|f| f.1).collect::<Vec<_>>();
        assert_eq!(found("x: &an {y: *an}\n"), ["*an"]);
        assert_eq!(found("x: &an\n  y: *an\n  z:\n    - *an\n"), ["*an", "*an"]);
        assert_eq!(found("- &a\n  <<: *a\n"), ["*a"]);
        assert_eq!(found("- &a !!seq [*a]\n"), ["*a"]);
        // The `:` behind the name of an alias is the key's, unless another follows.
        assert_eq!(found("x: &a {*a: 1}\n"), ["*a:"]);
        assert_eq!(found("x: &a: [*a:]\n"), ["*a:"]);
        assert_eq!(found("x: &a: { *a: : 1 }\n"), ["*a:"]);
        for kept in [
            "x: &a 1\ny: *a\n",
            "x: *a\n",
            "x: &a\n  y: 1\n---\nx: *a\n",
            "x: &a\n  y: &a 1\n  z: *a\n",
            "x: &a {}\ny: &b {z: *a}\n",
            "x: &a: 1\ny: &a [*a:]\n",
            "x: &a [*a:]\n",
        ] {
            assert!(found(kept).is_empty(), "{kept}");
        }
    }

    #[test]
    fn scalars_have_the_types_of_jetbrains() {
        let of = |text| Type::of(text, false, None).name();
        for text in ["true", "FALSE", "On", "off", "YES", "No"] {
            assert_eq!(of(text), "boolean", "{text}");
        }
        for text in "0 -1 0b1_0 0123 0xDEAD_BEEF 1,234 3:25:45 1_000 1.0 3E12 .5 5. -1.2e-3 08 1D NaN -Infinity 0x1.8p1"
            .split(' ')
        {
            assert_eq!(of(text), "number", "{text}");
        }
        for text in
            ["", "tRuE", "oN", "null", "~", "0b2", "0x", "0o7", "3:60", "1.2.3", "1e", "1_000.0", "nan", "1 2", "é"]
        {
            assert_eq!(of(text), "string", "{text}");
        }
        let tagged = |text, tag| Type::of(text, false, Some(tag)).name();
        assert_eq!(tagged("hello", "!!int"), "number");
        assert_eq!(tagged("1", "!!str"), "string");
        assert_eq!(tagged("TRUE", "!custom_bool"), "boolean");
        assert_eq!(tagged("hello", "!!bool"), "string");
        assert_eq!(Type::of("1", true, Some("!!int")).name(), "string");
    }

    #[test]
    fn a_scalar_of_another_type_than_its_siblings_is_suspicious() {
        let found = |text: &str| -> Vec<(String, String)> {
            check("yaml", "yaml-incompatible-types", text).into_iter().map(|f| (f.1, f.0)).collect()
        };
        let types = |actual: &str, popular: &str| {
            format!("The type of value is '{actual}' while other values use type '{popular}'")
        };
        let one = |text: &str| {
            let found = found(text);
            assert_eq!(found.len(), 1, "{text}: {found:?}");
            found.into_iter().next().unwrap()
        };
        assert_eq!(one("a:\n  - abc\n  - ye2s\n  - 1\n  - '2'\n"), ("1".into(), types("number", "string")));
        assert_eq!(one("- abc: 1.0\n- abc: 3E12\n- abc: no\n"), ("no".into(), types("boolean", "number")));
        assert_eq!(one("- a: b\n- a: c\n- 'a': !!int d\n"), ("!!int d".into(), types("number", "string")));
        assert_eq!(one("items: [1, first]\n"), ("first".into(), types("string", "number")));
        assert_eq!(one("items: [{a: x}, {a: 1}]\n").0, "1");
        assert_eq!(one("- 1\n---\n- a\n- 2\n").0, "2");
        assert_eq!(found("- a: 1\n  b: x\n- a: y\n  b: 2\n").len(), 2);
        for kept in [
            "a: 1\nb: hello\n",
            "items: {a: 1, b: hello}\n",
            "items:\n  - 1: one\n  - '1': one\n",
            "items:\n  - - 1\n  - - x\n",
            "items:\n  - 1\n  - 2\n  - |\n    text\n",
            "base: &a x\nitems:\n  - 1\n  - *a\n",
            "items:\n  - true\n",
        ] {
            assert!(found(kept).is_empty(), "{kept}");
        }
    }

    #[test]
    fn keys_are_compared_by_what_they_say() {
        let found = |text: &str| -> Vec<String> {
            check("yaml", "yaml-incompatible-types", text).into_iter().map(|f| f.1).collect()
        };
        for (text, wrong) in [
            ("- user's id: alpha\n- 'user''s id': 1\n", "1"),
            ("- 'user''s id': alpha\n- \"user's id\": 1\n", "1"),
            ("- name: first\n- \"na\\u006de\": 42\n- \"n\\x61me\": last\n", "42"),
            (r#"[{'a"b': first}, {"a\"b": 1}]"#, "1"),
            (r#"[{🚀: first}, {"\U0001F680": 2}]"#, "2"),
            (r#"[{'one\ntwo': first}, {"one\\ntwo": 1}]"#, "1"),
        ] {
            assert_eq!(found(text), [wrong], "{text}");
        }
        for kept in [
            "- user''s id: alpha\n- 'user''s id': 1\n",
            "- \"user''s id\": alpha\n- 'user''s id': 1\n",
            r#"[{'one\ntwo': first}, {"one\ntwo": 1}]"#,
            r#"[{name: first}, {"\UFFFFFFFF": 1}]"#,
        ] {
            assert!(found(kept).is_empty(), "{kept}");
        }
    }

    #[test]
    fn a_scalar_among_strings_gets_quotes() {
        let fix = |text: &str| check("yaml", "yaml-incompatible-types", text).pop().unwrap().2;
        assert_eq!(fix("- abc\n- 1\n").unwrap(), "- abc\n- \"1\"|\n");
        assert_eq!(fix("- 'z'\n- abc\n- !!int 1\n").unwrap(), "- 'z'\n- abc\n- !!int '1'|\n");
        assert_eq!(fix("- 1\n- 2\n- x\n"), None);
        let all = |text: &str| {
            let language = ide_core::LanguageId::new("yaml");
            let on = |r: &super::super::Rule| r.producer == "yaml-incompatible-types";
            let found = crate::Syntax::new().inspections(&language, text, &Default::default(), on).pop().unwrap();
            found.fixes.get(1).map(|fix| {
                assert_eq!(fix.title, "Wrap all scalars in sequence with quotes");
                let mut out = text.to_owned();
                fix.edits.iter().rev().for_each(|(range, insert)| out.replace_range(range.clone(), insert));
                out
            })
        };
        assert_eq!(all("- \"s\"\n- a\"b\n- c\\d\n- 1\n").unwrap(), "- \"s\"\n- \"a\\\"b\"\n- \"c\\\\d\"\n- \"1\"\n");
        assert_eq!(all("- \"a\"\n- \"b\"\n- false\n"), None);
    }
}
