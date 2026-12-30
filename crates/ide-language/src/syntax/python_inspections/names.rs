//! Names bound where another binding is meant to last: loop and `with` targets, a method's first parameter, names of
//! outer scopes and built-ins.

use super::super::python_facts;
use super::super::python_intentions::each;
use super::super::rewrites::{ancestors, children, operands};
use super::{Found, Source};
use std::collections::HashSet;
use tree_sitter::Node;

/// The names the target expression `node` binds; attributes and subscripts bind none.
pub(super) fn targets<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    match node.kind() {
        "identifier" => out.push(node),
        "pattern_list"
        | "tuple_pattern"
        | "list_pattern"
        | "list_splat_pattern"
        | "expression_list"
        | "tuple"
        | "list"
        | "list_splat"
        | "parenthesized_expression"
        | "as_pattern_target" => {
            operands(node).into_iter().for_each(|n| targets(n, out));
        }
        _ => {}
    }
}

/// The names after `as` in the items of a `with` statement or an `except` clause.
fn as_targets<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    match node.kind() {
        "as_pattern" => {
            if let Some(alias) = node.child_by_field_name("alias") {
                targets(alias, out);
            }
        }
        "with_clause" | "with_item" | "tuple" | "parenthesized_expression" => {
            operands(node).into_iter().for_each(|n| as_targets(n, out));
        }
        _ => {}
    }
}

fn statement_targets(statement: Node) -> Vec<Node> {
    let mut out = Vec::new();
    match statement.kind() {
        "for_statement" => {
            if let Some(left) = statement.child_by_field_name("left") {
                targets(left, &mut out);
            }
        }
        "with_statement" => {
            children(statement).into_iter().filter(|n| n.kind() == "with_clause").for_each(|n| as_targets(n, &mut out))
        }
        _ => {}
    }
    out
}

/// An inner `for` or `with` target that repeats a name an enclosing one binds in the same scope.
pub(super) fn loop_targets(source: &Source, out: &mut Vec<Found>) {
    source.each(|statement| {
        if !matches!(statement.kind(), "for_statement" | "with_statement") || statement.has_error() {
            return;
        }
        for target in statement_targets(statement) {
            let name = source.of(target);
            if name == "_" {
                continue;
            }
            let outer = ancestors(statement)
                .skip(1)
                .take_while(|n| !matches!(n.kind(), "function_definition" | "class_definition" | "lambda"))
                .find(|n| statement_targets(*n).into_iter().any(|t| source.of(t) == name));
            let Some(outer) = outer else { continue };
            // The `else` branch of a loop runs after it and may use its names again.
            let after = outer.kind() == "for_statement"
                && outer
                    .child_by_field_name("alternative")
                    .is_some_and(|e| e.start_byte() <= statement.start_byte() && statement.end_byte() <= e.end_byte());
            if !after {
                let message = format!("Variable '{name}' is already declared in 'for' loop or 'with' statement above");
                out.push(Found::new(target.byte_range(), message));
            }
        }
    });
}

/// The method around `node`, out of nested functions but not out of a class; `None` in a static one.
fn wrapping_method<'t>(source: &Source, node: Node<'t>) -> Option<Node<'t>> {
    for function in ancestors(node).skip(1) {
        if function.kind() == "class_definition" {
            return None;
        }
        if function.kind() != "function_definition" {
            continue;
        }
        let decorated = function.parent().filter(|p| p.kind() == "decorated_definition");
        let body = decorated.unwrap_or(function).parent()?;
        if body.kind() != "block" || body.parent().is_none_or(|c| c.kind() != "class_definition") {
            continue;
        }
        let is_static = decorated.is_some_and(|d| {
            children(d)
                .into_iter()
                .filter(|c| c.kind() == "decorator")
                .any(|c| matches!(operands(c).as_slice(), [name] if source.of(*name) == "staticmethod"))
        });
        return (!is_static).then_some(function);
    }
    None
}

/// The first parameter as a plain name; none for `*args` and the like.
fn first_parameter(function: Node) -> Option<Node> {
    let first = children(function.child_by_field_name("parameters")?).into_iter().nth(1)?;
    match first.kind() {
        "identifier" => Some(first),
        "typed_parameter" => first.named_child(0).filter(|n| n.kind() == "identifier"),
        "default_parameter" | "typed_default_parameter" => first.child_by_field_name("name"),
        _ => None,
    }
}

/// A method's first parameter (`self`, `cls`) bound to something else.
pub(super) fn first_arguments(source: &Source, out: &mut Vec<Found>) {
    source.each(|node| {
        let mut bound = Vec::new();
        match node.kind() {
            "assignment" | "augmented_assignment" | "for_statement" if !node.has_error() => {
                if let Some(left) = node.child_by_field_name("left") {
                    targets(left, &mut bound);
                }
            }
            "function_definition" | "class_definition" => bound.extend(node.child_by_field_name("name")),
            _ => {}
        }
        if bound.is_empty() {
            return;
        }
        let Some(first) = wrapping_method(source, node).and_then(first_parameter) else { return };
        let first = source.of(first);
        for name in bound.into_iter().filter(|n| source.of(*n) == first) {
            out.push(Found::new(name.byte_range(), format!("Method parameter '{first}' reassigned")));
        }
    });
}

pub(super) fn shadowing(source: &Source, out: &mut Vec<Found>) {
    for (name, bytes) in python_facts::shadowed_names(source.tree, source.text) {
        out.push(Found::new(bytes, format!("Shadows name '{name}' from outer scope")).rename());
    }
}

/// A name the file binds, imports aside, and whether it is one of a class body.
pub(super) struct Binding<'t> {
    pub node: Node<'t>,
    pub in_class: bool,
}

pub(super) fn bindings<'a>(source: &Source<'a>) -> Vec<Binding<'a>> {
    let mut out = Vec::new();
    source.each(|node| {
        let mut bound = Vec::new();
        let mut own_scope = false;
        match node.kind() {
            "function_definition" | "class_definition" | "named_expression" => {
                bound.extend(node.child_by_field_name("name").filter(|n| n.kind() == "identifier"));
            }
            "parameters" | "lambda_parameters" => {
                own_scope = true;
                for parameter in operands(node) {
                    match parameter.kind() {
                        "identifier" => bound.push(parameter),
                        "typed_parameter" => {
                            bound.extend(parameter.named_child(0).filter(|n| n.kind() == "identifier"));
                        }
                        "default_parameter" | "typed_default_parameter" => {
                            bound.extend(parameter.child_by_field_name("name"));
                        }
                        _ => {}
                    }
                }
            }
            "assignment" | "augmented_assignment" | "for_statement" | "for_in_clause" => {
                own_scope = node.kind() == "for_in_clause";
                if let Some(left) = node.child_by_field_name("left") {
                    targets(left, &mut bound);
                }
            }
            "with_clause" => as_targets(node, &mut bound),
            "except_clause" => {
                operands(node).into_iter().for_each(|n| as_targets(n, &mut bound));
                if let Some(alias) = node.child_by_field_name("alias") {
                    targets(alias, &mut bound);
                }
            }
            _ => {}
        }
        if bound.is_empty() {
            return;
        }
        let in_class = !own_scope && {
            let scope = std::iter::successors(Some(node), |n| {
                let parent = n.parent()?;
                let inside = match parent.kind() {
                    "function_definition" | "class_definition" => n.kind() != "block",
                    "lambda"
                    | "list_comprehension"
                    | "set_comprehension"
                    | "dictionary_comprehension"
                    | "generator_expression" => false,
                    _ => true,
                };
                inside.then_some(parent)
            });
            let top = scope.last().and_then(|n| n.parent());
            top.is_some_and(|p| p.kind() == "class_definition")
        };
        out.extend(bound.into_iter().map(|node| Binding { node, in_class }));
    });
    out
}

/// Every name the file binds, imports included: a call of one of them is not a built-in.
pub(super) fn file_names<'a>(source: &Source<'a>) -> HashSet<&'a str> {
    let mut out: HashSet<&str> = bindings(source).into_iter().map(|b| source.of(b.node)).collect();
    source.each(|node| match node.kind() {
        "import_statement" | "import_from_statement" => {
            let mut cursor = node.walk();
            for name in node.children_by_field_name("name", &mut cursor) {
                let name = name.child_by_field_name("alias").or_else(|| name.named_child(0)).unwrap_or(name);
                out.insert(source.of(name));
            }
        }
        "case_pattern" | "type_parameter" | "type_alias_statement" => {
            each(node, &mut |n| {
                if n.kind() == "identifier" {
                    out.insert(source.of(n));
                }
                true
            });
        }
        _ => {}
    });
    out
}

/// The built-in names the highlighting knows.
const BUILTINS: &str = "abs aiter all anext any ascii bin bool breakpoint bytearray bytes callable chr classmethod \
    compile complex delattr dict dir divmod enumerate eval exec filter float format frozenset getattr globals hasattr \
    hash help hex id input int isinstance issubclass iter len list locals map max memoryview min next object oct open \
    ord pow print property range repr reversed round set setattr slice sorted staticmethod str sum super tuple type \
    vars zip __import__ BaseException Exception ArithmeticError AssertionError AttributeError EOFError ImportError \
    IndexError KeyError LookupError NameError NotImplementedError OSError OverflowError RuntimeError StopIteration \
    SyntaxError TypeError UnboundLocalError ValueError ZeroDivisionError";

/// A name, parameter or target called like a built-in; class members are reached through their class.
pub(super) fn shadowing_builtins(source: &Source, out: &mut Vec<Found>) {
    for binding in bindings(source).into_iter().filter(|b| !b.in_class) {
        let name = source.of(binding.node);
        if BUILTINS.split_ascii_whitespace().any(|b| b == name) {
            out.push(Found::new(binding.node.byte_range(), format!("Shadows built-in name '{name}'")).rename());
        }
    }
}
