//! Replace 'if' statement with conditional expression: both branches assign one target or return a value.

use super::python_intentions::{PythonIntention, each, indent_at, line_end, line_start, slice};
use super::python_rewrites::{operand_text, starts_its_line};
use super::rewrites::{ancestors, child_of_kind, children, is_blank, operands};
use tree_sitter::Node;

/// What a branch does: the text before its value, the target and annotation of an assignment, and the value.
struct Branch<'a, 't> {
    head: &'a str,
    target: Option<&'a str>,
    annotation: Option<&'a str>,
    value: Node<'t>,
}

fn branch<'a, 't>(text: &'a str, statement: Node<'t>) -> Option<Branch<'a, 't>> {
    let [inner] = operands(statement)[..] else { return None };
    let single = |v: &Node| !matches!(v.kind(), "yield" | "expression_list" | "pattern_list" | "assignment");
    match statement.kind() {
        "return_statement" => {
            Some(Branch { head: "return", target: None, annotation: None, value: Some(inner).filter(single)? })
        }
        "expression_statement" if inner.kind() == "assignment" => {
            let target = inner.child_by_field_name("left")?;
            if !matches!(target.kind(), "identifier" | "attribute" | "subscript") {
                return None;
            }
            let value = inner.child_by_field_name("right").filter(single)?;
            let sign = child_of_kind(inner, "=")?;
            Some(Branch {
                head: text[inner.start_byte()..sign.start_byte()].trim_end(),
                target: Some(slice(text, target)),
                annotation: inner.child_by_field_name("type").map(|n| slice(text, n)),
                value,
            })
        }
        _ => None,
    }
}

/// The one statement of a block below its header, whose line ends with the colon.
fn only_statement<'t>(text: &str, header: usize, block: Node<'t>) -> Option<Node<'t>> {
    let [statement] = operands(block)[..] else { return None };
    let end = line_end(text, header);
    (text[header..end].trim_end().ends_with(':') && statement.start_byte() > end).then_some(statement)
}

/// `node` as an operand of a conditional expression.
fn operand(text: &str, node: Node) -> String {
    let own = operand_text(text, node, node.byte_range());
    let loose = matches!(node.kind(), "conditional_expression" | "lambda" | "named_expression");
    if loose && own == slice(text, node) { format!("({own})") } else { own }
}

pub(super) fn to_expression(sides: &[Node], text: &str) -> Option<PythonIntention> {
    let statement = sides
        .iter()
        .filter_map(|side| ancestors(*side).find(|n| n.is_named() && n.kind() == "if_statement"))
        .max_by_key(|n| n.start_byte())?;
    let parts: Vec<Node> = children(statement);
    let [_, condition, colon, then, otherwise] = parts[..] else { return None };
    // Another `else` after the statement is an error beside it.
    if statement.has_error()
        || statement.next_sibling().is_some_and(|n| n.is_error())
        || !starts_its_line(text, statement)
        || otherwise.kind() != "else_clause"
        || !text[colon.end_byte()..line_end(text, colon.end_byte())].trim().is_empty()
    {
        return None;
    }
    let indent = indent_at(text, statement.start_byte());
    let line = line_start(text, otherwise.start_byte());
    if &text[line..otherwise.start_byte()] != indent {
        return None;
    }
    let then = only_statement(text, colon.start_byte(), then)?;
    let last = only_statement(text, otherwise.start_byte(), otherwise.child_by_field_name("body")?)?;
    let end = line_end(text, last.end_byte());
    let note = text[last.end_byte()..end].trim();
    if !is_blank(text[then.end_byte()..line_end(text, then.end_byte())].trim_end_matches('\r'))
        || !(note.is_empty() || note.starts_with('#'))
    {
        return None;
    }
    // Any other comment would have no place to go, also one below the last statement and indented like it.
    let mut lost = false;
    each(statement, &mut |n| {
        lost |= n.kind() == "comment" && !(last.end_byte()..end).contains(&n.start_byte());
        !lost
    });
    let below = text[end..].lines().map(|l| (l.len() - l.trim_start_matches([' ', '\t']).len(), l.trim()));
    let below = below.filter(|(_, l)| !l.is_empty()).map(|(depth, l)| l.starts_with('#') && depth > indent.len());
    if lost || below.into_iter().next().unwrap_or(false) {
        return None;
    }
    let (first, second) = (branch(text, then)?, branch(text, last)?);
    let annotated = first.annotation.zip(second.annotation);
    if first.target != second.target || annotated.is_some_and(|(a, b)| a != b) {
        return None;
    }
    let head = if first.annotation.is_none() && second.annotation.is_some() { second.head } else { first.head };
    let head = if first.target.is_some() { format!("{head} = ") } else { format!("{head} ") };
    let note = if note.is_empty() { String::new() } else { format!("  {note}") };
    let insert = format!(
        "{head}{} if {} else {}{note}",
        operand(text, first.value),
        operand(text, condition),
        operand(text, second.value)
    );
    let caret = statement.start_byte() + head.len();
    Some(PythonIntention {
        title: "Replace 'if' statement with conditional expression".into(),
        edits: vec![(statement.start_byte()..end, insert)],
        select: caret..caret,
        also: None,
    })
}
