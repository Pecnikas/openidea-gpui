//! PhpStorm's intentions for the shape of PHP statements: braces around a branch, separate declarations and
//! assignments, and `declare(strict_types=1)`.

use super::conditions::only_statement;
use super::rewrites::continuation_lines;
use crate::syntax::inspections::{has_comment, is_pure};
use crate::syntax::python::intentions::{indent_at, slice};
use crate::syntax::rewrites::{Intention, all_children, ancestors, child_of_kind, sides};
use std::ops::Range;
use tree_sitter::{Node, Tree};

pub(crate) fn find(tree: &Tree, text: &str, at: usize, unit: &str) -> Vec<Intention> {
    let sides = sides(tree, at);
    let mut out = Vec::new();
    out.extend(sides.iter().find_map(|side| add_braces(*side, text, at, unit)));
    out.extend(sides.iter().find_map(|side| remove_braces(*side, text, at, unit)));
    out.extend(sides.iter().find_map(|side| split_declaration(*side, text, at)));
    out.extend(sides.iter().find_map(|side| split_assignment(*side, text, at)));
    out.extend(add_strict_types(tree, text, at));
    out
}

pub(crate) fn eol(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

pub(super) fn is_blank_between(text: &str, before: Node, after: Node) -> bool {
    text[before.end_byte()..after.start_byte()].trim().is_empty()
}

/// `text[range]`, a part of `node`, with the lines after the first moved from the indentation `from` to `to`; those in
/// strings and HTML stay.
pub(crate) fn reindented(node: Node, text: &str, range: Range<usize>, from: &str, to: &str) -> String {
    let mut out = String::new();
    let mut at = range.start;
    for line in continuation_lines(node, text).into_iter().filter(|l| range.contains(l)) {
        out += &text[at..line];
        at = line;
        if text[line..].starts_with(from) {
            out += to;
            at += from.len();
        }
    }
    out + &text[at..range.end]
}

/// One edit that leaves the caret where it was, as far as the new text goes.
pub(super) fn replacing(title: &str, range: Range<usize>, insert: String, at: usize) -> Intention {
    let caret = match at.checked_sub(range.start) {
        Some(inside) => range.start + insert.floor_char_boundary(inside.min(insert.len())),
        None => at,
    };
    Intention { title: title.to_owned(), edits: vec![(range, insert)], select: caret..caret, also: None }
}

/// A part of a control statement: `if (…) body`, `else body`, `do body while`.
struct Branch<'t> {
    keyword: Node<'t>,
    /// The last node in front of the body.
    header: Node<'t>,
    body: Node<'t>,
    /// The `elseif`, `else` or `while` behind the body.
    next: Option<Node<'t>>,
}

fn branch(node: Node) -> Option<Branch> {
    let parts = all_children(node);
    let keyword = *parts.first()?;
    let header = match node.kind() {
        "if_statement" | "else_if_clause" | "while_statement" => {
            parts.iter().position(|n| n.kind() == "parenthesized_expression")?
        }
        "for_statement" | "foreach_statement" => parts.iter().rposition(|n| n.kind() == ")")?,
        "else_clause" | "do_statement" => 0,
        _ => return None,
    };
    let body = *parts.get(header + 1)?;
    let clause = node.parent().filter(|_| matches!(node.kind(), "else_if_clause" | "else_clause"));
    let next = parts.get(header + 2).copied().or_else(|| clause.and_then(|_| node.next_sibling()));
    let next = next.filter(|n| matches!(n.kind(), "else_if_clause" | "else_clause" | "while" | "comment"));
    Some(Branch { keyword, header: parts[header], body, next })
}

/// The innermost branch with the caret in its header that `accept` says yes to.
fn branch_at<'t>(side: Node<'t>, at: usize, accept: impl Fn(&Branch) -> bool) -> Option<(Node<'t>, Branch<'t>)> {
    ancestors(side).find_map(|n| {
        let branch = branch(n).filter(|b| b.keyword.start_byte() <= at && at <= b.header.end_byte() && accept(b))?;
        Some((n, branch))
    })
}

fn is_plain_statement(node: Node) -> bool {
    node.kind().ends_with("_statement") && !matches!(node.kind(), "empty_statement" | "declare_statement")
}

/// `if ($a) f();` is `if ($a) { f(); }`.
fn add_braces(side: Node, text: &str, at: usize, unit: &str) -> Option<Intention> {
    let braced = |n: Node| n.kind() == "compound_statement";
    let (_, Branch { keyword, header, body, .. }) = branch_at(side, at, |b| !braced(b.body))?;
    // `else if` is one.
    let one = keyword.kind() == "else" && body.kind() == "if_statement";
    if one || !is_plain_statement(body) || body.has_error() || !is_blank_between(text, header, body) {
        return None;
    }
    let indent = indent_at(text, keyword.start_byte());
    let inner = format!("{indent}{unit}");
    let code = reindented(body, text, body.byte_range(), indent_at(text, body.start_byte()), &inner);
    let eol = eol(text);
    let insert = format!(" {{{eol}{inner}{code}{eol}{indent}}}");
    let title = format!("Add braces to '{}' statement", keyword.kind());
    let range = header.end_byte()..body.end_byte();
    Some(Intention { select: at..at, ..replacing(&title, range, insert, at) })
}

/// Whether an `else` behind `statement` would become a part of it.
fn takes_else(statement: Node) -> bool {
    let parts = all_children(statement);
    match (statement.kind(), parts.last()) {
        ("if_statement", Some(last)) if last.kind() == "else_clause" => last.named_child(0).is_some_and(takes_else),
        ("if_statement", Some(last)) => last.kind() != "endif" && !parts.iter().any(|n| n.kind() == "endif"),
        ("while_statement" | "for_statement" | "foreach_statement", Some(last)) => takes_else(*last),
        _ => false,
    }
}

/// `if ($a) { f(); }` is `if ($a) f();`.
fn remove_braces(side: Node, text: &str, at: usize, unit: &str) -> Option<Intention> {
    let (owner, Branch { keyword, header, body, next }) =
        branch_at(side, at, |b| b.body.kind() == "compound_statement")?;
    let statement = only_statement(body).filter(|n| is_plain_statement(*n))?;
    if body.has_error() || !is_blank_between(text, header, body) {
        return None;
    }
    // The `else` of this statement, or of one around it that has no braces, would go to an `if` in the block.
    let followed = ancestors(owner)
        .take_while(|n| !matches!(n.kind(), "compound_statement" | "colon_block"))
        .filter_map(branch)
        .any(|b| b.next.is_some_and(|n| n.kind() != "while"));
    if takes_else(statement) && followed {
        return None;
    }
    let indent = indent_at(text, keyword.start_byte());
    let inner = format!("{indent}{unit}");
    let from = indent_at(text, statement.start_byte());
    let eol = eol(text);
    let mut insert = format!("{eol}{inner}{}", reindented(statement, text, statement.byte_range(), from, &inner));
    let mut range = header.end_byte()..body.end_byte();
    if let Some(next) = next.filter(|n| n.kind() != "comment") {
        if !is_blank_between(text, body, next) {
            return None;
        }
        insert += &format!("{eol}{indent}");
        range.end = next.start_byte();
    }
    let title = format!("Remove braces from '{}' statement", keyword.kind());
    Some(Intention { select: at..at, ..replacing(&title, range, insert, at) })
}

/// Whether several statements can stand where `node` does.
fn in_list(node: Node) -> bool {
    node.parent().is_some_and(|p| {
        matches!(
            p.kind(),
            "program"
                | "compound_statement"
                | "colon_block"
                | "case_statement"
                | "default_statement"
                | "declaration_list"
                | "enum_declaration_list"
        )
    })
}

/// `public $a, $b = 1;` is `public $a;` and `public $b = 1;`.
fn split_declaration(side: Node, text: &str, at: usize) -> Option<Intention> {
    let inside = |n: &Node| !matches!(n.kind(), "compound_statement" | "arrow_function" | "anonymous_function");
    let (declaration, item) = ancestors(side).take_while(inside).find_map(|n| {
        let item = match n.kind() {
            "property_declaration" => "property_element",
            "const_declaration" => "const_element",
            "function_static_declaration" => "static_variable_declaration",
            "global_declaration" => "variable_name",
            _ => return None,
        };
        Some((n, item))
    })?;
    if declaration.has_error() || has_comment(declaration) || !in_list(declaration) {
        return None;
    }
    let items: Vec<Node> = all_children(declaration).into_iter().filter(|n| n.kind() == item).collect();
    let [first, .., last] = items[..] else { return None };
    let prefix = &text[declaration.start_byte()..first.start_byte()];
    let end = text[last.end_byte()..declaration.end_byte()].trim();
    if end != ";" {
        return None;
    }
    let lines: Vec<String> = items.iter().map(|n| format!("{prefix}{};", slice(text, *n))).collect();
    let insert = lines.join(&format!("{}{}", eol(text), indent_at(text, declaration.start_byte())));
    Some(replacing("Split into separate declarations", declaration.byte_range(), insert, at))
}

/// `$a = $b = 0;` is `$b = 0;` and `$a = $b;`.
fn split_assignment(side: Node, text: &str, at: usize) -> Option<Intention> {
    let inside = |n: &Node| !matches!(n.kind(), "compound_statement" | "arrow_function" | "anonymous_function");
    let statement = ancestors(side).take_while(inside).find(|n| n.kind() == "expression_statement")?;
    let [mut value, end] = all_children(statement)[..] else { return None };
    if end.kind() != ";" || statement.has_error() || has_comment(statement) || !in_list(statement) {
        return None;
    }
    let mut targets = Vec::new();
    while value.kind() == "assignment_expression" {
        targets.push(value.child_by_field_name("left")?);
        value = value.child_by_field_name("right")?;
    }
    let [first, rest @ ..] = &targets[..] else { return None };
    // What the first target calls would run after the value instead of before it.
    let plain = !rest.is_empty() && rest.iter().all(|n| n.kind() == "variable_name") && is_pure(*first);
    if !plain || value.kind().ends_with("assignment_expression") {
        return None;
    }
    let sources: Vec<&str> = targets.iter().chain([&value]).map(|n| slice(text, *n)).collect();
    let lines: Vec<String> = sources.windows(2).rev().map(|pair| format!("{} = {};", pair[0], pair[1])).collect();
    let insert = lines.join(&format!("{}{}", eol(text), indent_at(text, statement.start_byte())));
    Some(replacing("Split into separate assignments", statement.byte_range(), insert, at))
}

/// `declare(strict_types=1);` below the `<?php` that opens the file, with the caret on that tag.
fn add_strict_types(tree: &Tree, text: &str, at: usize) -> Option<Intention> {
    const TAG: usize = "<?php".len();
    if at > TAG || !text.get(..TAG)?.eq_ignore_ascii_case("<?php") {
        return None;
    }
    for node in all_children(tree.root_node()) {
        let directive = child_of_kind(node, "declare_directive").filter(|_| node.kind() == "declare_statement");
        let strict = directive.is_some_and(|d| slice(text, d).to_ascii_lowercase().contains("strict_types"));
        if strict || node.is_error() {
            return None;
        }
    }
    let eol = eol(text);
    let alone = text[TAG..].starts_with(['\r', '\n']);
    let insert = format!("{eol}{eol}declare(strict_types=1);{}", if alone { "" } else { eol });
    Some(Intention { select: at..at, ..replacing("Add 'declare(strict_types=1)'", TAG..TAG, insert, at) })
}
