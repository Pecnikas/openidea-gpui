//! SQL in the calls that take it as text: jOOQ's plain SQL methods and JDBC's `prepareStatement` in Kotlin. Known by
//! the names alone, without the types: names that other libraries use too count only on what looks like jOOQ.

use super::langcomment::{Host, children, minus, parted};
use std::ops::Range;
use tree_sitter::Node;

/// Methods whose first argument is SQL whatever they are called on.
const SQL_METHODS: &[&str] = &["resultQuery", "prepareStatement"];

/// Methods of jOOQ's `DSL` and `DSLContext` that take SQL as text. Not `name`: its argument is an identifier.
const JOOQ_METHODS: &[&str] = &[
    "query",
    "fetch",
    "fetchAsync",
    "fetchLazy",
    "fetchMany",
    "fetchOne",
    "fetchOptional",
    "fetchOptionalValue",
    "fetchSingle",
    "fetchStream",
    "fetchValue",
    "fetchValues",
    "execute",
    "field",
    "condition",
    "table",
    "sql",
];

const JOOQ_IMPORT: &str = "import org.jooq";

/// The SQL that calls in a Kotlin file take as text, outside `named`, the strings that have a language already.
pub(super) fn find(root: Node, text: &str, named: &[Range<usize>]) -> Vec<Vec<Range<usize>>> {
    let mut calls: Vec<(usize, bool)> =
        SQL_METHODS.iter().flat_map(|name| called(text, name)).map(|at| (at, false)).collect();
    if text.contains(JOOQ_IMPORT) {
        calls.extend(JOOQ_METHODS.iter().flat_map(|name| called(text, name)).map(|at| (at, true)));
    }
    calls.sort_unstable();
    let mut found = Vec::new();
    for (at, jooq) in calls {
        let Some(name) = root.descendant_for_byte_range(at, at + 1).filter(|n| n.start_byte() == at) else { continue };
        let Some((call, receiver)) = call_of(name) else { continue };
        if jooq && !receiver.map_or_else(|| statically_imported(text, name), |r| is_jooq(r, text)) {
            continue;
        }
        let Some(argument) = first_argument(call) else { continue };
        let mut ranges = Vec::new();
        collect(argument, text, false, &mut ranges);
        let has_language = ranges.iter().any(|r| named.iter().any(|n| n.start < r.end && r.start < n.end));
        if !has_language && !ranges.is_empty() && !(jooq && is_identifier(&ranges, text)) {
            found.extend(parted(ranges, text));
        }
    }
    found
}

/// Where `name(` stands in `text` as a word of its own.
fn called<'a>(text: &'a str, name: &'a str) -> impl Iterator<Item = usize> + 'a {
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    text.match_indices(name).map(|(at, _)| at).filter(move |at| {
        let after = &text[at + name.len()..];
        !text[..*at].bytes().next_back().is_some_and(word) && after.trim_start_matches([' ', '\t']).starts_with('(')
    })
}

/// The call of the method `name`, and what it is called on.
pub(super) fn call_of<'t>(name: Node<'t>) -> Option<(Node<'t>, Option<Node<'t>>)> {
    let parent = name.parent().filter(|_| name.kind() == "identifier")?;
    if parent.kind() == "call_expression" {
        return (parent.child(0)? == name).then_some((parent, None));
    }
    let call = parent.parent().filter(|c| parent.kind() == "navigation_expression" && c.kind() == "call_expression")?;
    let receiver = parent.named_child(0).filter(|r| *r != name)?;
    let last = u32::try_from(parent.named_child_count()).ok()?.checked_sub(1)?;
    (parent.named_child(last)? == name && call.child(0)? == parent).then_some((call, Some(receiver)))
}

/// Whether `receiver` is named like jOOQ's `DSL` or a `DSLContext`: `DSL`, `dsl`, `this.ctx`, `config.dsl()`,
/// `DSL.using(connection)`. A query built on one is not: the `fetch("name")` of a query takes a field's name.
pub(super) fn is_jooq(receiver: Node, text: &str) -> bool {
    let name = match receiver.kind() {
        "identifier" => Some(receiver),
        "navigation_expression" => children(receiver).filter(|c| c.kind() == "identifier").last(),
        "call_expression" => {
            return receiver.child(0).is_some_and(|callee| {
                let name = children(callee).filter(|c| c.kind() == "identifier").last().unwrap_or(callee);
                let name = &text[name.byte_range()];
                name == "using" || name == "dsl"
            });
        }
        "parenthesized_expression" => return receiver.named_child(0).is_some_and(|inner| is_jooq(inner, text)),
        _ => None,
    };
    name.is_some_and(|n| {
        let name = text[n.byte_range()].trim_start_matches('_').to_ascii_lowercase();
        matches!(name.as_str(), "create" | "jooq") || name.ends_with("dsl") || name.ends_with("ctx") || {
            name.ends_with("dslcontext")
        }
    })
}

pub(super) fn statically_imported(text: &str, name: Node) -> bool {
    let name = &text[name.byte_range()];
    text.lines().filter_map(|l| l.trim().strip_prefix("import org.jooq.impl.DSL.")).any(|imported| {
        let imported = imported.split([' ', ';', '/']).next().unwrap_or_default();
        imported == "*" || imported == name
    })
}

fn first_argument(call: Node) -> Option<Node> {
    let arguments = children(call).find(|c| c.kind() == "value_arguments")?;
    let first = children(arguments).find(|c| c.kind() == "value_argument")?;
    children(first).filter(|c| c.is_named() && !c.is_extra()).last()
}

/// The text of `node` when it is one: a string, strings joined with `+`, and `trimIndent()` or `trimMargin()` of them.
/// The holes of templates and, with `margin`, what `trimMargin()` takes off the lines are left out.
fn collect(node: Node, text: &str, margin: bool, out: &mut Vec<Range<usize>>) {
    if Host::Kotlin.literal(node) {
        let own = Host::Kotlin.content(node, text);
        out.extend(if margin { minus(own, &margins(node, text)) } else { own });
    } else if node.kind() == "call_expression" {
        let Some(callee) = node.child(0).filter(|c| c.kind() == "navigation_expression") else { return };
        let called = &text[callee.start_byte()..node.end_byte()];
        let margin = margin || called.ends_with(".trimMargin()");
        if (margin || called.ends_with(".trimIndent()"))
            && let Some(inner) = callee.named_child(0)
        {
            collect(inner, text, margin, out);
        }
    } else if Host::Kotlin.join(node, text) {
        children(node).for_each(|c| collect(c, text, margin, out));
    }
}

/// The indentation and `|` at the start of the lines of `literal`.
fn margins(literal: Node, text: &str) -> Vec<Range<usize>> {
    let mut at = literal.start_byte();
    let lines = text[literal.byte_range()].split_inclusive('\n').enumerate().filter_map(|(i, line)| {
        let start = at;
        at += line.len();
        // The first line begins behind the quotes.
        let quotes = if i == 0 { line.len() - line.trim_start_matches('"').len() } else { 0 };
        let own = &line[quotes..];
        let indent = own.len() - own.trim_start().len();
        own[indent..].starts_with('|').then_some(start + quotes..start + quotes + indent + 1)
    });
    lines.collect()
}

/// Whether the text is the name of a column or table rather than SQL: `status`, `shop.orders`.
fn is_identifier(ranges: &[Range<usize>], text: &str) -> bool {
    let [range] = ranges else { return false };
    text[range.clone()].chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$'))
}

#[cfg(test)]
#[path = "sqlcalls_tests.rs"]
mod tests;
