//! Parentheses that do not change how an expression is read. Those over several lines or with comments are left alone.

use super::super::rewrites::{ends_in_word, operands, starts_with_word};
use super::{Found, Source, has_child, has_comment, is_number, is_string_literal};
use tree_sitter::Node;

const TITLE: &str = "Remove redundant parentheses";

struct Options {
    remainder: bool,
    tuples: bool,
    bases: bool,
}

pub(super) fn redundant(source: &Source, out: &mut Vec<Found>) {
    let options = Options {
        remainder: (source.option)("myIgnorePercOperator"),
        tuples: (source.option)("myIgnoreTupleInReturn"),
        bases: (source.option)("myIgnoreEmptyBaseClasses"),
    };
    source.each(|node| {
        if !matches!(node.kind(), "parenthesized_expression" | "tuple" | "argument_list") {
            return;
        }
        let Some(parent) = node.parent().filter(|p| p.kind() != "parenthesized_expression") else { return };
        if source.of(node).contains('\n') || node.has_error() || has_comment(node) || !source.of(node).starts_with('(')
        {
            return;
        }
        match node.kind() {
            "parenthesized_expression" => parenthesized(source, node, parent, &options, out),
            "tuple" => tuple(source, node, parent, &options, out),
            _ if parent.kind() == "class_definition" && !options.bases && operands(node).is_empty() => {
                out.push(Found::new(node.byte_range(), TITLE).fix(TITLE, vec![(node.byte_range(), String::new())]));
            }
            _ => {}
        }
    });
}

fn report(source: &Source, node: Node, content: &str, out: &mut Vec<Found>) {
    let lead = ends_in_word(&source.text[..node.start_byte()]) && starts_with_word(content);
    let trail = starts_with_word(&source.text[node.end_byte()..]) && ends_in_word(content);
    let content = format!("{}{content}{}", if lead { " " } else { "" }, if trail { " " } else { "" });
    out.push(Found::new(node.byte_range(), TITLE).fix(TITLE, vec![(node.byte_range(), content)]));
}

fn content(node: Node) -> Option<Node> {
    match operands(node)[..] {
        [only] => Some(only),
        _ => None,
    }
}

fn innermost(node: Node) -> Option<Node> {
    let mut inner = content(node)?;
    while inner.kind() == "parenthesized_expression" {
        inner = content(inner)?;
    }
    Some(inner)
}

fn is_binary(node: Node) -> bool {
    matches!(node.kind(), "binary_operator" | "boolean_operator" | "comparison_operator")
}

/// `(a) and (b)`: PyCharm drops the parentheses around it only when both sides have their own.
fn is_parenthesized_and_or(node: Node) -> bool {
    node.kind() == "boolean_operator"
        && operands(node).into_iter().all(|side| {
            side.kind() == "parenthesized_expression" && content(side).is_some_and(|inner| !is_binary(inner))
        })
}

fn parenthesized(source: &Source, node: Node, parent: Node, options: &Options, out: &mut Vec<Found>) {
    let (Some(inside), Some(deepest)) = (content(node), innermost(node)) else { return };
    if deepest.kind() == "tuple" && options.tuples {
        return;
    }
    // An element of `return a, b`.
    let listed = parent.kind() == "expression_list";
    let parent = if listed { parent.parent().unwrap_or(parent) } else { parent };
    let condition = matches!(parent.kind(), "if_statement" | "elif_clause" | "while_statement");
    let returned = matches!(parent.kind(), "return_statement" | "yield");
    if parent.kind() == "yield" && has_child(parent, "from") || !condition && parent.has_error() {
        return;
    }
    let text = source.of(deepest);
    let literal = is_number(inside)
        || is_string_literal(inside)
        || matches!(inside.kind(), "true" | "false" | "none" | "ellipsis" | "identifier" | "attribute");
    if literal {
        let remainder = parent.kind() == "binary_operator" && has_child(parent, "%");
        let member = parent.kind() == "attribute" && inside.kind() == "integer";
        if !(options.remainder && remainder || member) {
            report(source, node, text, out);
        }
        return;
    }
    let doubled = inside.kind() == "parenthesized_expression";
    // `return yield 1` and `return x := 1` do not parse: one pair stays.
    let keeps_pair = deepest.kind() == "yield" || returned && deepest.kind() == "named_expression";
    if condition || returned {
        let single = inside.kind() == "tuple" && (condition || operands(inside).len() == 1);
        if listed || single || condition && matches!(inside.kind(), "lambda" | "generator_expression") {
            return;
        }
        if !keeps_pair {
            report(source, node, text, out);
        } else if doubled {
            report(source, node, &format!("({text})"), out);
        }
        return;
    }
    if is_binary(inside) {
        let binds_tighter = matches!(
            parent.kind(),
            "unary_operator"
                | "not_operator"
                | "await"
                | "attribute"
                | "subscript"
                | "call"
                | "decorator"
                | "binary_operator"
                | "comparison_operator"
        );
        if !binds_tighter && is_parenthesized_and_or(inside) {
            report(source, node, text, out);
        }
    } else if doubled {
        report(source, inside, text, out);
    }
}

fn tuple(source: &Source, node: Node, parent: Node, options: &Options, out: &mut Vec<Found>) {
    let returned = matches!(parent.kind(), "return_statement" | "yield");
    if options.tuples || !returned || has_child(parent, "from") || parent.has_error() || operands(node).len() == 1 {
        return;
    }
    let text = source.of(node);
    report(source, node, &text[1..text.len() - 1], out);
}
