//! `except` clauses that catch everything and tell nobody.

use super::names::targets;
use super::{Found, Source, has_child};
use crate::syntax::rewrites::{all_children, ancestors, operands};
use tree_sitter::Node;

/// Whether the clause itself raises: a `raise` right in its body.
fn raises(body: Node) -> bool {
    all_children(body).into_iter().any(|s| s.kind() == "raise_statement")
}

/// Whether `name` stands for its value and isn't bound there.
fn is_read(name: Node) -> bool {
    let Some(mut parent) = name.parent() else { return true };
    let mut child = name;
    // The names of a target with brackets are bound by the statement around it.
    while matches!(
        parent.kind(),
        "tuple" | "list" | "parenthesized_expression" | "pattern_list" | "tuple_pattern" | "list_pattern"
    ) && let Some(outer) = parent.parent()
    {
        (child, parent) = (parent, outer);
    }
    let is = |field: &str| parent.child_by_field_name(field).is_some_and(|n| n.id() == child.id());
    match parent.kind() {
        "assignment" | "augmented_assignment" | "for_statement" | "for_in_clause" => !is("left"),
        "named_expression"
        | "keyword_argument"
        | "default_parameter"
        | "typed_default_parameter"
        | "function_definition"
        | "class_definition" => !is("name"),
        "attribute" => !is("attribute"),
        "parameters" | "lambda_parameters" | "typed_parameter" | "as_pattern_target" => false,
        _ => {
            !ancestors(name).any(|n| matches!(n.kind(), "import_statement" | "import_from_statement" | "case_pattern"))
        }
    }
}

fn is_used(source: &Source, node: Node, name: &str) -> bool {
    match node.kind() {
        "identifier" => source.of(node) == name && is_read(node),
        _ => all_children(node).into_iter().any(|c| is_used(source, c, name)),
    }
}

pub(super) fn broad(source: &Source, out: &mut Vec<Found>) {
    source.each(|clause| {
        if clause.kind() != "except_clause" || has_child(clause, "*") {
            return;
        }
        let parts = operands(clause);
        let Some((body, caught)) = parts.split_last().filter(|(body, _)| body.kind() == "block") else { return };
        if raises(*body) {
            return;
        }
        let message = "Too broad exception clause";
        let mut alias = clause.child_by_field_name("alias");
        let exception = match caught {
            [] => {
                let keyword = clause.start_byte()..clause.start_byte() + "except".len();
                return out.push(Found::new(keyword, message));
            }
            [pattern, ..] if pattern.kind() == "as_pattern" => {
                alias = pattern.child_by_field_name("alias");
                pattern.named_child(0)
            }
            [exception, ..] => Some(*exception),
        };
        let Some(exception) = exception.filter(|e| e.kind() == "identifier") else { return };
        let name = source.of(exception);
        if !matches!(name, "Exception" | "BaseException") || source.names().contains(name) {
            return;
        }
        let mut target = Vec::new();
        if let Some(alias) = alias {
            targets(alias, &mut target);
        }
        if !target.iter().any(|t| is_used(source, *body, source.of(*t))) {
            out.push(Found::new(exception.byte_range(), message));
        }
    });
}
