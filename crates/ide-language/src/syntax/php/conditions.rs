//! PhpStorm's intentions for the conditions of PHP: merging and splitting `else if`, joining and splitting an `if` at
//! `&&`, and swapping the operands of a comparison.

use super::blocks::{eol, is_blank_between, reindented, replacing};
use crate::syntax::inspections::is_pure;
use crate::syntax::python::intentions::{indent_at, slice};
use crate::syntax::rewrites::{Intention, all_children, ancestors, sides};
use tree_sitter::{Node, Tree};

pub(crate) fn find(tree: &Tree, text: &str, at: usize, unit: &str) -> Vec<Intention> {
    let sides = sides(tree, at);
    let first = |find: &dyn Fn(Node) -> Option<Intention>| sides.iter().find_map(|side| find(*side));
    let mut out = Vec::new();
    out.extend(first(&|side| merge_else_if(side, text, at)));
    out.extend(first(&|side| split_else_if(side, text, at, unit)));
    out.extend(first(&|side| split_if(side, text, at, unit)));
    out.extend(first(&|side| join_ifs(side, text, at)));
    out.extend(first(&|side| flip_comparison(side, text, at)));
    out
}

fn ifs(node: Node) -> impl Iterator<Item = Node> {
    ancestors(node).filter(|n| n.kind() == "if_statement")
}

fn at_node(at: usize, node: Node) -> bool {
    node.start_byte() <= at && at <= node.end_byte()
}

/// `if (…): … endif;`
fn is_alternative(statement: Node) -> bool {
    all_children(statement).iter().any(|n| matches!(n.kind(), "colon_block" | "endif"))
}

/// The only statement of a `{…}` without comments beside it.
pub(crate) fn only_statement(block: Node) -> Option<Node> {
    let [open, statement, close] = all_children(block)[..] else { return None };
    (block.kind() == "compound_statement" && open.kind() == "{" && close.kind() == "}" && statement.kind() != "comment")
        .then_some(statement)
}

/// `else { if ($b) … }` with the caret on the `else` is `elseif ($b) …`.
fn merge_else_if(side: Node, text: &str, at: usize) -> Option<Intention> {
    let clause = ancestors(side).find(|n| n.kind() == "else_clause")?;
    let [keyword, block] = all_children(clause)[..] else { return None };
    let statement = clause.parent()?;
    if !at_node(at, keyword) || statement.has_error() || is_alternative(statement) {
        return None;
    }
    let inner = only_statement(block).filter(|n| n.kind() == "if_statement" && !is_alternative(*n))?;
    let (from, to) = (indent_at(text, inner.start_byte()), indent_at(text, keyword.start_byte()));
    let rest = inner.child(0)?.end_byte()..inner.end_byte();
    let insert = format!("elseif{}", reindented(inner, text, rest, from, to));
    Some(replacing("Merge 'else-if'", clause.byte_range(), insert, at))
}

/// `elseif ($b) …` or `else if ($b) …` with the caret on the keyword is `else { if ($b) … }`.
fn split_else_if(side: Node, text: &str, at: usize, unit: &str) -> Option<Intention> {
    let clause = ancestors(side).find(|n| matches!(n.kind(), "else_clause" | "else_if_clause"))?;
    let keyword = clause.child(0)?;
    let statement = clause.parent()?;
    let nested = clause.child_by_field_name("body").filter(|n| n.kind() == "if_statement");
    let nested = nested.filter(|_| clause.kind() == "else_clause");
    let on_keyword = at_node(at, keyword) || nested.and_then(|n| n.child(0)).is_some_and(|n| at_node(at, n));
    if !on_keyword || statement.has_error() || is_alternative(statement) {
        return None;
    }
    let indent = indent_at(text, keyword.start_byte());
    let inner = format!("{indent}{unit}");
    let code = match nested {
        Some(nested) if is_blank_between(text, keyword, nested) && !is_alternative(nested) => {
            reindented(statement, text, nested.start_byte()..statement.end_byte(), indent, &inner)
        }
        None if clause.kind() == "else_if_clause" => {
            let rest = keyword.end_byte()..statement.end_byte();
            format!("if{}", reindented(statement, text, rest, indent, &inner))
        }
        _ => return None,
    };
    let eol = eol(text);
    let insert = format!("else {{{eol}{inner}{code}{eol}{indent}}}");
    Some(replacing("Split 'else-if'", clause.start_byte()..statement.end_byte(), insert, at))
}

/// The parentheses and the condition of an `if` with only its own branch, and that branch; `None` with a comment
/// that would be lost.
fn single(statement: Node) -> Option<[Node; 3]> {
    let [_, parentheses, body] = all_children(statement)[..] else { return None };
    let [_, condition, _] = all_children(parentheses)[..] else { return None };
    let lone = statement.kind() == "if_statement" && !statement.has_error() && body.kind() != "colon_block";
    (lone && !crate::syntax::inspections::has_comment(condition)).then_some([parentheses, condition, body])
}

/// `if ($a && $b) …` with the caret on the `&&` is `if ($a) { if ($b) … }`.
fn split_if(side: Node, text: &str, at: usize, unit: &str) -> Option<Intention> {
    let statement = ifs(side).find(|n| n.child_by_field_name("condition").is_some_and(|c| at_node(at, c)))?;
    let [_, condition, body] = single(statement)?;
    let mut node = condition;
    let operator = loop {
        let operator = node.child_by_field_name("operator").filter(|o| o.kind() == "&&")?;
        if at_node(at, operator) {
            break operator;
        }
        node = node.child_by_field_name("left")?;
    };
    let indent = indent_at(text, statement.start_byte());
    let inner = format!("{indent}{unit}");
    let left = text[condition.start_byte()..operator.start_byte()].trim_end();
    let right = text[operator.end_byte()..condition.end_byte()].trim_start();
    let body = reindented(statement, text, body.byte_range(), indent, &inner);
    let eol = eol(text);
    let insert = format!("if ({left}) {{{eol}{inner}if ({right}) {body}{eol}{indent}}}");
    Some(replacing("Split into 2 'if' statements", statement.byte_range(), insert, at))
}

/// Whether an expression binds looser than `&&` and the comparisons.
fn is_loose(node: Node) -> bool {
    match node.kind() {
        "binary_expression" => node
            .child_by_field_name("operator")
            .is_some_and(|o| matches!(&*o.kind().to_ascii_lowercase(), "||" | "??" | "and" | "or" | "xor" | "|>")),
        kind => {
            kind.ends_with("assignment_expression")
                || kind.starts_with("include_")
                || kind.starts_with("require_")
                || matches!(
                    kind,
                    "conditional_expression"
                        | "arrow_function"
                        | "yield_expression"
                        | "print_intrinsic"
                        | "throw_expression"
                )
        }
    }
}

fn operand(node: Node, text: &str) -> String {
    if is_loose(node) { format!("({})", slice(text, node)) } else { slice(text, node).to_owned() }
}

/// `if ($a) { if ($b) … }` with the caret on either `if` is `if ($a && $b) …`.
fn join_ifs(side: Node, text: &str, at: usize) -> Option<Intention> {
    ifs(side).find_map(|outer| {
        let [_, first, block] = single(outer)?;
        let inner = if block.kind() == "compound_statement" { only_statement(block)? } else { block };
        let [_, second, body] = single(inner)?;
        if !at_node(at, outer.child(0)?) && !at_node(at, inner.child(0)?) {
            return None;
        }
        let (from, to) = (indent_at(text, inner.start_byte()), indent_at(text, outer.start_byte()));
        let body = reindented(outer, text, body.byte_range(), from, to);
        let insert = format!("if ({} && {}) {body}", operand(first, text), operand(second, text));
        Some(replacing("Join two 'if' statements", outer.byte_range(), insert, at))
    })
}

/// `null === $x` is `$x === null`.
fn flip_comparison(side: Node, text: &str, at: usize) -> Option<Intention> {
    let flipped = |operator: &str| {
        Some(match operator {
            "<" => ">",
            ">" => "<",
            "<=" => ">=",
            ">=" => "<=",
            "==" => "==",
            "!=" => "!=",
            "<>" => "<>",
            "===" => "===",
            "!==" => "!==",
            _ => return None,
        })
    };
    let (node, operator, to) = ancestors(side)
        .take_while(|n| {
            !matches!(n.kind(), "compound_statement" | "arrow_function" | "anonymous_function" | "declaration_list")
        })
        .find_map(|n| {
            let operator = n.child_by_field_name("operator").filter(|_| n.kind() == "binary_expression")?;
            Some((n, operator, flipped(slice(text, operator))?))
        })?;
    let (left, right) = (node.child_by_field_name("left")?, node.child_by_field_name("right")?);
    // Two operands with effects would run in another order.
    if node.has_error() || !(is_pure(left) || is_pure(right)) {
        return None;
    }
    let from = slice(text, operator);
    let title = if from == to { format!("Flip '{from}'") } else { format!("Flip '{from}' to '{to}'") };
    let before = &text[left.end_byte()..operator.start_byte()];
    let after = &text[operator.end_byte()..right.start_byte()];
    let insert = format!("{}{before}{to}{after}{}", operand(right, text), slice(text, left));
    Some(replacing(&title, node.byte_range(), insert, at))
}
