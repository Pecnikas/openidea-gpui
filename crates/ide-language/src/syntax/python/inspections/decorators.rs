//! `@classmethod` and `@staticmethod` where they do not work: under decorators that expect a function, and outside a class.

use super::{Found, Source};
use crate::syntax::python::intentions::{line_end, line_start};
use crate::syntax::rewrites::{all_children, ancestors, children};
use std::ops::Range;
use tree_sitter::Node;

/// Decorators known to accept what `classmethod` and `staticmethod` return.
const UNAFFECTED: &[&str] = &[
    "final",
    "no_type_check",
    "overload",
    "override",
    "type_check_only",
    "singledispatchmethod",
    "field_validator",
    "model_validator",
    "validator",
    "cache_page",
    "retry",
];
const REMOVE: &str = "Remove decorator";

/// The expression after `@`.
pub(super) fn expression(decorator: Node) -> Option<Node> {
    children(decorator).into_iter().find(Node::is_named)
}

/// The last component of a decorator's name.
fn last_name<'t>(expression: Node<'t>) -> Option<Node<'t>> {
    match expression.kind() {
        "identifier" => Some(expression),
        "attribute" => expression.child_by_field_name("attribute"),
        "call" => last_name(expression.child_by_field_name("function")?),
        _ => None,
    }
}

fn signature_has_error(definition: Node) -> bool {
    all_children(definition).into_iter().any(|c| c.kind() != "block" && c.has_error())
}

/// The whole lines from the decorator's to the one its expression ends on.
fn lines(source: &Source, decorator: Node, expression: Node) -> Range<usize> {
    let end = line_end(source.text, expression.end_byte());
    line_start(source.text, decorator.start_byte())..(end + 1).min(source.text.len())
}

pub(super) fn nested(source: &Source, out: &mut Vec<Found>) {
    source.each(|node| {
        if node.kind() != "decorated_definition" {
            return;
        }
        let parts = children(node);
        let decorators: Vec<Node> = parts.iter().copied().filter(|c| c.kind() == "decorator").collect();
        let Some(definition) = node.child_by_field_name("definition") else { return };
        if signature_has_error(definition) || decorators.iter().any(|d| d.has_error()) {
            return;
        }
        let Some((inner, outer)) = decorators.split_last() else { return };
        let Some(inner) = expression(*inner).map(|e| source.of(e)) else { return };
        if !matches!(inner, "classmethod" | "staticmethod" | "builtins.classmethod" | "builtins.staticmethod") {
            return;
        }
        // Decorators run from the last to the first: the outermost one that is not known to take a descriptor.
        let affected = outer.iter().find_map(|d| {
            let e = expression(*d)?;
            let known = last_name(e).is_some_and(|n| UNAFFECTED.contains(&source.of(n)));
            (!known).then_some((*d, e))
        });
        let Some((decorator, e)) = affected else { return };
        let message = format!(
            "This decorator will not receive the callable it may expect; the previously called decorator '{inner}' \
             returns a special object"
        );
        let gone = vec![(lines(source, decorator, e), String::new())];
        out.push(Found::new(e.byte_range(), message).fix(REMOVE, gone));
    });
}

pub(super) fn outside_class(source: &Source, out: &mut Vec<Found>) {
    source.each(|function| {
        if function.kind() != "function_definition" || signature_has_error(function) {
            return;
        }
        let Some(decorated) = function.parent().filter(|p| p.kind() == "decorated_definition") else { return };
        let owner =
            ancestors(function).skip(1).find(|n| matches!(n.kind(), "class_definition" | "function_definition"));
        if owner.is_some_and(|o| o.kind() == "class_definition") {
            return;
        }
        for decorator in children(decorated).into_iter().filter(|c| c.kind() == "decorator" && !c.has_error()) {
            let Some(e) = expression(decorator) else { continue };
            let bytes = decorator.start_byte()..e.end_byte();
            let text = &source.text[bytes.clone()];
            let rest = &source.text[e.end_byte()..line_end(source.text, e.end_byte())];
            if !matches!(text, "@classmethod" | "@staticmethod") || !rest.trim().is_empty() {
                continue;
            }
            let found = Found::new(bytes, format!("Decorator '{text}' on a method outside the class"));
            let before = &source.text[line_start(source.text, decorator.start_byte())..decorator.start_byte()];
            out.push(if before.trim().is_empty() {
                found.fix(REMOVE, vec![(lines(source, decorator, e), String::new())])
            } else {
                found
            });
        }
    });
}
