//! IDEA's Expand collection, Expand all collections inside and Inline collection: a flow collection (`[a, b]`,
//! `{k: v}`) as a block one and back. Not offered where the other style has no place for a comment, a block scalar or
//! a scalar of several lines.

use super::{Ask, Intention};
use crate::syntax::rewrites::{all_children, ancestors};
use std::ops::Range;
use tree_sitter::Node;

struct Entry<'t> {
    /// None for an item of a sequence.
    key: Option<&'t str>,
    value: Value<'t>,
}

struct Value<'t> {
    /// The anchor and the tag in front of it, with a space behind each.
    props: String,
    /// The text of a scalar or an alias.
    text: &'t str,
    collection: Option<Collection<'t>>,
}

struct Collection<'t> {
    node: Node<'t>,
    sequence: bool,
    entries: Vec<Entry<'t>>,
}

/// Which collections go on lines of their own.
type Expands<'a> = &'a dyn Fn(Node) -> bool;

fn is_flow(node: Node) -> bool {
    matches!(node.kind(), "flow_mapping" | "flow_sequence")
}

fn is_block(node: Node) -> bool {
    matches!(node.kind(), "block_mapping" | "block_sequence")
}

fn is_key(node: Node) -> bool {
    let alone = |p: Node| p.kind() == "flow_mapping" && node.kind() == "flow_node";
    node.parent().is_some_and(|p| p.child_by_field_name("key") == Some(node) || alone(p))
}

fn has_entries(node: Node) -> bool {
    all_children(node)
        .iter()
        .any(|n| matches!(n.kind(), "flow_pair" | "flow_node" | "block_mapping_pair" | "block_sequence_item"))
}

/// Whether `node` has something in it that would not come through.
fn has_unsupported(node: Node) -> bool {
    node.is_error()
        || node.is_missing()
        || matches!(node.kind(), "comment" | "?" | "block_scalar")
        || all_children(node).into_iter().any(has_unsupported)
}

fn entry<'t>(pair: Node<'t>, text: &'t str) -> Option<Entry<'t>> {
    let key = read(pair.child_by_field_name("key")?, text)?;
    // `[a: b]: c` and `*a : b` stay as they are.
    if !key.props.is_empty() || key.collection.is_some() || key.text.starts_with('*') {
        return None;
    }
    Some(Entry { key: Some(key.text), value: value_of(pair, text)? })
}

fn value_of<'t>(holder: Node<'t>, text: &'t str) -> Option<Value<'t>> {
    match holder.child_by_field_name("value") {
        Some(value) => read(value, text),
        None => Some(Value { props: String::new(), text: "", collection: None }),
    }
}

fn read<'t>(node: Node<'t>, text: &'t str) -> Option<Value<'t>> {
    // `[a: b]`: a mapping without braces.
    if node.kind() == "flow_pair" {
        let collection = Collection { node, sequence: false, entries: vec![entry(node, text)?] };
        return Some(Value { props: String::new(), text: "", collection: Some(collection) });
    }
    let mut value = Value { props: String::new(), text: "", collection: None };
    for part in all_children(node) {
        let source = &text[part.byte_range()];
        match part.kind() {
            "anchor" | "tag" => value.props += &format!("{source} "),
            "alias" | "plain_scalar" | "double_quote_scalar" | "single_quote_scalar" if !source.contains('\n') => {
                value.text = source.trim_end();
            }
            "flow_mapping" | "flow_sequence" | "block_mapping" | "block_sequence" => {
                value.collection = Some(collection(part, text)?);
            }
            _ => return None,
        }
    }
    Some(value)
}

fn collection<'t>(node: Node<'t>, text: &'t str) -> Option<Collection<'t>> {
    let sequence = node.kind().ends_with("sequence");
    let mut entries = Vec::new();
    for child in all_children(node).into_iter().filter(Node::is_named) {
        entries.push(match child.kind() {
            "flow_pair" | "block_mapping_pair" if !sequence => entry(child, text)?,
            // A key alone.
            "flow_node" if !sequence => {
                let key = read(child, text).filter(|k| k.props.is_empty() && k.collection.is_none())?;
                let value = Value { props: String::new(), text: "", collection: None };
                Entry { key: Some(key.text), value }
            }
            "flow_node" | "flow_pair" => Entry { key: None, value: read(child, text)? },
            "block_sequence_item" => {
                let value = match all_children(child).into_iter().find(Node::is_named) {
                    Some(value) => read(value, text)?,
                    None => Value { props: String::new(), text: "", collection: None },
                };
                Entry { key: None, value }
            }
            _ => return None,
        });
    }
    Some(Collection { node, sequence, entries })
}

/// A scalar outside quotes ends at these characters in a flow collection.
fn in_flow(text: &str) -> String {
    if text.contains([',', '[', ']', '{', '}']) && !text.starts_with(['"', '\'']) {
        return format!("'{}'", text.replace('\'', "''"));
    }
    text.to_owned()
}

fn flow_text(value: &Value) -> Option<String> {
    let Value { props, text, collection } = value;
    let Some(collection) = collection else {
        if text.starts_with('*') && text.contains([',', '[', ']', '{', '}']) {
            return None;
        }
        return Some(format!("{props}{}", if text.is_empty() { "null".into() } else { in_flow(text) }));
    };
    let part = |e: &Entry| {
        let key = e.key.map(|k| format!("{}: ", in_flow(k))).unwrap_or_default();
        Some(key + &flow_text(&e.value)?)
    };
    let inside = collection.entries.iter().map(part).collect::<Option<Vec<_>>>()?.join(", ");
    let (open, close) = if collection.sequence { ('[', ']') } else { ('{', '}') };
    Some(format!("{props}{open}{inside}{close}"))
}

/// A value that stays on the line of its key or dash.
fn kept_text(value: &Value) -> Option<String> {
    if value.collection.is_some() { flow_text(value) } else { Some(format!("{}{}", value.props, value.text)) }
}

/// The lines of a block collection whose first line starts at column `indent`.
fn block_text(collection: &Collection, indent: usize, unit: usize, expands: Expands) -> Option<String> {
    let line = |Entry { key, value }: &Entry| {
        let nested = value.collection.as_ref().filter(|c| expands(c.node));
        let Some(key) = key else {
            let (own, text) = match nested {
                Some(nested) => {
                    let text = block_text(nested, indent + 2, unit, expands)?;
                    let own = format!("{}\n{}", value.props.trim_end(), " ".repeat(indent + 2));
                    (if value.props.is_empty() { String::new() } else { own }, text)
                }
                None => (String::new(), kept_text(value)?),
            };
            return Some(format!("- {own}{text}").trim_end().to_owned());
        };
        // In column zero a plain key can start or end a document.
        let marker = |m| key.strip_prefix(m).is_some_and(|rest: &str| rest.starts_with([' ', '\t']));
        let key = match indent == 0 && (marker("---") || marker("...")) {
            true => &*format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\"")),
            false => *key,
        };
        let Some(nested) = nested else {
            return Some(format!("{key}: {}", kept_text(value)?).trim_end().to_owned());
        };
        let at = indent + unit;
        let head = format!("{key}: {}", value.props);
        Some(format!("{}\n{}{}", head.trim_end(), " ".repeat(at), block_text(nested, at, unit, expands)?))
    };
    let lines = collection.entries.iter().map(line).collect::<Option<Vec<_>>>()?;
    Some(lines.join(&format!("\n{}", " ".repeat(indent))))
}

/// The collection the caret is on: the value of the key at the caret, else the innermost one around it.
fn collection_at<'t>(ask: &Ask<'t>, at: usize) -> Option<Node<'t>> {
    let root = ask.tree?.root_node();
    let after = (at < ask.text.len()).then_some((at, at + 1));
    let before = at.checked_sub(1).map(|before| (before, at));
    let rest = ask.text[at..].lines().next().unwrap_or_default().trim_start();
    // At the end of a line the caret is on what it follows, not on the collection that goes on below.
    let sides = if rest.is_empty() || rest.starts_with('#') { [before, after] } else { [after, before] };
    sides.into_iter().flatten().find_map(|(from, to)| {
        let node = root.descendant_for_byte_range(from, to)?;
        if matches!(node.kind(), "stream" | "document" | "comment") {
            return None;
        }
        ancestors(node).find_map(|node| {
            if (is_flow(node) || is_block(node)) && has_entries(node) {
                return Some(node);
            }
            let value = node.child_by_field_name("value").filter(|_| node.kind().ends_with("_pair"))?;
            let value = all_children(value).into_iter().find(|n| is_flow(*n) || is_block(*n))?;
            (has_entries(value) && at < value.start_byte()).then_some(value)
        })
    })
}

/// The node of `collection` with its anchor and tag, what holds it, and the `:` or `-` in front.
fn place_of<'t>(collection: Node<'t>) -> Option<(Node<'t>, Node<'t>, Option<Node<'t>>)> {
    let whole = collection.parent()?;
    let holder = whole.parent()?;
    let marker = match holder.kind() {
        "block_mapping_pair" => ":",
        "block_sequence_item" => "-",
        _ => return Some((whole, holder, None)),
    };
    Some((whole, holder, all_children(holder).into_iter().find(|n| n.kind() == marker)))
}

fn column(text: &str, at: usize) -> usize {
    at - text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(text: &str, at: usize) -> usize {
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    if text[..end].ends_with('\r') && end > at { end - 1 } else { end }
}

fn expand(text: &str, target: Node, all: bool, unit: usize) -> Option<(Range<usize>, String)> {
    if !is_flow(target) {
        return None;
    }
    // A block collection can't stand inside a flow one: everything around the target expands too.
    let mut around = vec![target.id()];
    let mut root = target;
    for node in ancestors(target).take_while(|n| !is_block(*n)) {
        if is_key(node) {
            return None;
        }
        if is_flow(node) {
            around.push(node.id());
            root = node;
        }
    }
    let (whole, holder, marker) = place_of(root)?;
    if has_unsupported(whole) || marker.is_some_and(|m| !text[m.end_byte()..whole.start_byte()].trim().is_empty()) {
        return None;
    }
    let value = read(whole, text)?;
    let in_target = |n: Node| all && target.start_byte() <= n.start_byte() && n.end_byte() <= target.end_byte();
    let expands = |n: Node| n.kind() == "flow_pair" || has_entries(n) && (around.contains(&n.id()) || in_target(n));
    let end = line_end(text, whole.end_byte());
    let rest = &text[whole.end_byte()..end];
    if !rest.trim().is_empty() && !(rest.starts_with([' ', '\t']) && rest.trim_start().starts_with('#')) {
        return None;
    }
    let head = format!("{}{}", value.props, rest.trim());
    let head = head.trim_end();
    let spaced = if head.is_empty() { String::new() } else { format!(" {head}") };
    let lines = |indent: usize| block_text(value.collection.as_ref()?, indent, unit, &expands);
    match (holder.kind(), marker) {
        ("block_mapping_pair", Some(marker)) => {
            let indent = column(text, holder.start_byte()) + unit;
            Some((marker.end_byte()..end, format!("{spaced}\n{}{}", " ".repeat(indent), lines(indent)?)))
        }
        ("block_sequence_item", Some(marker)) => {
            let indent = column(text, marker.start_byte()) + 2;
            let own = if head.is_empty() { String::new() } else { format!("{head}\n{}", " ".repeat(indent)) };
            Some((marker.end_byte()..end, format!(" {own}{}", lines(indent)?)))
        }
        ("document", _) => {
            // `--- [a, b]`: the entries go below the line.
            let start = whole.start_byte();
            let above = &text[start - column(text, start)..start];
            let from = start - (above.len() - above.trim_end().len());
            let alone = above.trim().is_empty();
            let lead = if alone { head } else { &spaced };
            let line = if alone && head.is_empty() { "" } else { "\n" };
            Some((from..end, format!("{lead}{line}{}", lines(0)?)))
        }
        _ => None,
    }
}

fn inline(text: &str, target: Node) -> Option<(Range<usize>, String)> {
    if !is_block(target) {
        return None;
    }
    // The collection a document consists of stays.
    let (whole, _, Some(marker)) = place_of(target)? else { return None };
    let parts = all_children(whole);
    let first = parts.iter().find(|n| n.kind() != "comment")?.start_byte();
    let kept = parts.iter().filter(|n| n.start_byte() >= first);
    let end = first + text[first..target.end_byte()].trim_end().len();
    // A comment beside the last entry is about that entry.
    if kept.clone().copied().any(has_unsupported) || !text[end..line_end(text, end)].trim().is_empty() {
        return None;
    }
    let comment = text[marker.end_byte()..first].trim();
    if comment.contains('\n') {
        return None;
    }
    let props: String = kept.filter(|n| **n != target).map(|n| format!("{} ", &text[n.byte_range()])).collect();
    let value = Value { props, text: "", collection: Some(collection(target, text)?) };
    let comment = if comment.is_empty() { String::new() } else { format!(" {comment}") };
    Some((marker.end_byte()..end, format!(" {}{comment}", flow_text(&value)?)))
}

pub(super) fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let Some(at) = ask.caret().filter(|_| ask.text.len() <= 100_000) else { return };
    let Some(target) = collection_at(ask, at) else { return };
    let unit = if ask.style.unit.contains('\t') { 2 } else { ask.style.unit.len().max(1) };
    let mut offer = |title: &'static str, (range, insert): (Range<usize>, String)| {
        let caret = if at <= range.start { at } else { range.start + insert.len() - insert.trim_start().len() };
        out.push(Intention { select: caret..caret, ..ask.offer(title, vec![(range, insert)]) });
    };
    if let Some(one) = expand(ask.text, target, false, unit) {
        let all = expand(ask.text, target, true, unit).filter(|all| *all != one);
        offer("Expand collection", one);
        if let Some(all) = all {
            offer("Expand all collections inside", all);
        }
    }
    if let Some(edit) = inline(ask.text, target) {
        offer("Inline collection", edit);
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::{text, titles};

    const EXPAND: &str = "Expand collection";
    const ALL: &str = "Expand all collections inside";
    const INLINE: &str = "Inline collection";

    fn changes(title: &str, cases: &[(&str, &str)]) {
        for (before, after) in cases {
            assert_eq!(text("yaml", before, title).as_deref(), Some(*after), "{before}");
        }
    }

    #[test]
    fn a_flow_collection_becomes_a_block_one() {
        changes(
            EXPAND,
            &[
                ("ports: [80, |443]\nx: 1\n", "ports:\n  - 80\n  - 443\nx: 1\n"),
                ("env: {A: 1, |B: two}\n", "env:\n  A: 1\n  B: two\n"),
                ("po|rts: [80]\n", "ports:\n  - 80\n"),
                ("a: [1]|\nb: 2\n", "a:\n  - 1\nb: 2\n"),
                ("x:\n  - [1, 2]|\n  - 3\n", "x:\n  - - 1\n    - 2\n  - 3\n"),
                ("a: {b: [1, 2], c: [3|, 4], d: {e: 5}}\n", "a:\n  b: [1, 2]\n  c:\n    - 3\n    - 4\n  d: {e: 5}\n"),
                ("a:\n  - {x: 1, |y: 2}\n  - z\n", "a:\n  - x: 1\n    y: 2\n  - z\n"),
                ("-   [1|, 2]\n", "- - 1\n  - 2\n"),
                ("[1|, 2]\n", "- 1\n- 2\n"),
                ("--- {a: 1|}\n--- 2\n", "---\na: 1\n--- 2\n"),
                ("a: [|b: 1, c,]\n", "a:\n  - b: 1\n  - c\n"),
                ("a: {|b, c: , \"d\":1}\n", "a:\n  b:\n  c:\n  \"d\": 1\n"),
                ("a: [|[], {}]\n", "a:\n  - []\n  - {}\n"),
                ("a: {\n  b: |1,\n  c: [\n    2,\n    3\n  ]\n}\n", "a:\n  b: 1\n  c: [2, 3]\n"),
                ("a: &x [1|, &y {b: 2}] # note\nc: *x\n", "a: &x # note\n  - 1\n  - &y {b: 2}\nc: *x\n"),
                ("--- &x [1|] # note\n", "--- &x # note\n- 1\n"),
                ("- &x [1|] # note\n- *x\n", "- &x # note\n  - 1\n- *x\n"),
            ],
        );
        changes(
            ALL,
            &[
                ("a: |{b: [1, [2]], c: {d: {e: 5}}}\n", "a:\n  b:\n    - 1\n    - - 2\n  c:\n    d:\n      e: 5\n"),
                ("a: |[&y {b: 2}]\nc: *y\n", "a:\n  - &y\n    b: 2\nc: *y\n"),
            ],
        );
        // Keys that would start or end a document in column zero.
        changes(
            EXPAND,
            &[(
                "{--- title: |one, ... summary: two, ---plain: three}\n",
                "\"--- title\": one\n\"... summary\": two\n---plain: three\n",
            )],
        );
        changes(ALL, &[("|{... section: {--- note: ok}}\n", "\"... section\":\n  --- note: ok\n")]);
        assert_eq!(titles("yaml", "a: [|1, 2]\n"), [EXPAND]);
        assert_eq!(titles("yaml", "x:\n  a: [1]| # one\n  b: 2\n"), [EXPAND]);
    }

    #[test]
    fn a_block_collection_becomes_a_flow_one() {
        changes(
            INLINE,
            &[
                ("ports:\n  - 80\n  - |443\nx: 1\n", "ports: [80, 443]\nx: 1\n"),
                ("x:\n  a:\n    - 1\n    - 2|\n  b: 2\n", "x:\n  a: [1, 2]\n  b: 2\n"),
                (
                    "|a:\n  b:\n  - 1\n  - c: 2\n    d: [3]\n  e:\nf: 1\n",
                    "a: {b: [1, {c: 2, d: [3]}], e: null}\nf: 1\n",
                ),
                ("a:\n  - x: |1\n    y: 2\n  - z\n", "a:\n  - {x: 1, y: 2}\n  - z\n"),
                (
                    "a:\n  - |b, c\n  - it's {d}\n  - \"e, f\"\n  - http://g:1\n",
                    "a: ['b, c', 'it''s {d}', \"e, f\", http://g:1]\n",
                ),
                ("a: &x\n  - |1\n  - &y\n    b: 2\nc: *x\n", "a: &x [1, &y {b: 2}]\nc: *x\n"),
                ("a: # note\n  - |1\n", "a: [1] # note\n"),
            ],
        );
    }

    #[test]
    fn nothing_is_offered_where_it_would_lose_something() {
        for kept in [
            "a: [|1, # one\n  2]\n",
            "a: # one\n  [|1]\n",
            "a: [|]\n",
            "? [a|, b]\n: c\n",
            "a: [|{b: c}: d]\n",
            "a: ['x|\n  y']\n",
            "a: {{ .Values|.b }}\n",
            "a: [|1, 2\n",
            "a:\n  - |1 # one\n  - 2\n",
            "a:\n  - |1\n  - 2 # two\n",
            "a:\n  |b: |\n    text\n",
            "a:\n  |b: x\n    y\n",
            "a:\n  ? |b\n  : c\n",
            "|a: 1\nb: 2\n",
            "a:\n  - |1\n  - [2\n",
        ] {
            assert_eq!(titles("yaml", kept), Vec::<String>::new(), "{kept}");
        }
    }

    /// What the text says, with every value on a line of its own.
    fn data(yaml: &str) -> Vec<String> {
        fn walk(node: tree_sitter::Node, text: &str, path: &str, out: &mut Vec<String>) {
            let kind = node.kind();
            assert!(!node.is_error() && !node.is_missing(), "{text}");
            let children = super::all_children(node);
            if kind.ends_with("_scalar") {
                out.push(format!("{path}={}", text[node.byte_range()].trim()));
            } else if kind.ends_with("_pair") {
                let key = node.child_by_field_name("key").unwrap();
                let path = format!("{path}/{}", text[key.byte_range()].trim());
                match node.child_by_field_name("value") {
                    Some(value) => walk(value, text, &path, out),
                    None => out.push(format!("{path}=null")),
                }
            } else if kind.ends_with("_sequence") {
                let items = children.into_iter().filter(|n| n.is_named());
                items.enumerate().for_each(|(i, n)| walk(n, text, &format!("{path}/{i}"), out));
                out.push(format!("{path}=[]"));
            } else {
                children.into_iter().for_each(|n| walk(n, text, path, out));
                if kind.ends_with("_mapping") {
                    out.push(format!("{path}={{}}"));
                }
            }
        }
        let mut out = Vec::new();
        let read = crate::Syntax::new().analyze(&crate::LanguageId::new("yaml"), yaml, |_, tree, text| {
            walk(tree.root_node(), text, "", &mut out);
            Some(())
        });
        read.unwrap();
        out
    }

    #[test]
    fn random_documents_keep_their_data() {
        struct Random(u64);
        impl Random {
            fn next(&mut self, n: usize) -> usize {
                self.0 = self.0 * 48271 % 2147483647;
                self.0 as usize % n
            }
            fn flow(&mut self, depth: usize) -> String {
                let scalars =
                    ["1", "x", "a b", "'q, r'", "\"s: t\"", "~", "true", "-1", "u#v", "http://w:8", "2020-01-02", ".5"];
                let kind = if depth > 3 { 0 } else { self.next(4) };
                if kind < 2 {
                    return scalars[self.next(scalars.len())].into();
                }
                let len = self.next(4);
                let part = |i: usize, s: &mut Self| {
                    let key = if kind == 2 { String::new() } else { format!("k{i}: ") };
                    key + &s.flow(depth + 1)
                };
                let parts: Vec<String> = (0..len).map(|i| part(i, self)).collect();
                if kind == 2 {
                    return format!("[{}]", parts.join(", "));
                }
                format!("{{{}}}", parts.join(if self.next(2) == 1 { ", " } else { ",\n      " }))
            }
        }
        let mut random = Random(7);
        let mut applied = 0;
        for _ in 0..400 {
            let (a, b, c) = (random.flow(0), random.flow(0), random.flow(1));
            let source = format!("a: {a}\nb:\n  - {b}\n  - c: {c}\n    d: 1\n");
            let expected = data(&source);
            let caret = random.next(source.len());
            let marked = format!("{}|{}", &source[..caret], &source[caret..]);
            for title in titles("yaml", &marked) {
                let mut now = text("yaml", &marked, &title).unwrap();
                applied += 1;
                assert_eq!(data(&now), expected, "{title} on {marked}\n{now}");
                for key in ["a:", "b:"] {
                    let at = if key == "a:" { 0 } else { now.find("\nb:").unwrap() + 1 };
                    let marked = format!("{}|{}", &now[..at], &now[at..]);
                    if let Some(inlined) = text("yaml", &marked, INLINE) {
                        assert_eq!(data(&inlined), expected, "inlined {marked}\n{inlined}");
                        now = inlined;
                    }
                }
            }
        }
        assert!(applied > 200, "{applied}");
    }
}
