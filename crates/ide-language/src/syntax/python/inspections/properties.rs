//! Properties whose accessors have the wrong parameters, names or results, and `property(...)` calls whose arguments
//! can't be accessors.

use super::{Found, Source, has_comment, is_number, is_string_literal};
use crate::syntax::python::intentions::each;
use crate::syntax::rewrites::{all_children, children, operands};
use tree_sitter::Node;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Getter,
    Setter,
    Deleter,
}

const ABSTRACT: &[&str] = &["abstractmethod", "abstractproperty"];

/// What `@property`, `@name.setter` and `@name.deleter` make of a function, with the property's name.
fn role<'a>(source: &Source<'a>, expression: Node<'a>) -> Option<(Role, Option<&'a str>)> {
    if source.of(expression) == "property" {
        return Some((Role::Getter, None));
    }
    let object = expression.child_by_field_name("object").filter(|o| o.kind() == "identifier")?;
    let role = match source.of(expression.child_by_field_name("attribute")?) {
        "setter" => Role::Setter,
        "deleter" => Role::Deleter,
        _ => return None,
    };
    (expression.kind() == "attribute").then(|| (role, Some(source.of(object))))
}

/// The name a decorator ends in: `abstractmethod` of `@abc.abstractmethod`.
fn final_name<'a>(source: &Source<'a>, expression: Node<'a>) -> Option<&'a str> {
    match expression.kind() {
        "identifier" => Some(source.of(expression)),
        "attribute" => expression.child_by_field_name("attribute").map(|n| source.of(n)),
        "call" => final_name(source, expression.child_by_field_name("function")?),
        _ => None,
    }
}

fn is_protocol(source: &Source, class: Node) -> bool {
    let Some(bases) = class.child_by_field_name("superclasses") else { return false };
    operands(bases).into_iter().any(|base| match base.kind() {
        "identifier" => source.of(base) == "Protocol",
        "attribute" => source.of(base).split_whitespace().collect::<String>() == "typing.Protocol",
        _ => false,
    })
}

/// The plain parameters of a function; `None` with `*`, `/` or an error among them.
fn parameters<'t>(list: Node<'t>) -> Option<Vec<Node<'t>>> {
    if list.has_error() {
        return None;
    }
    let plain = |p: &Node<'t>| match p.kind() {
        "identifier" => true,
        "typed_parameter" => p.named_child(0).is_some_and(|n| n.kind() == "identifier"),
        "default_parameter" | "typed_default_parameter" => {
            p.child_by_field_name("name").is_some_and(|n| n.kind() == "identifier")
        }
        _ => false,
    };
    let all = operands(list);
    all.iter().all(plain).then_some(all)
}

/// Whether the body returns a value or yields, and whether it raises, nested functions and classes aside.
fn effects(body: Node) -> (bool, bool) {
    let (mut gives, mut raises) = (false, false);
    each(body, &mut |node| {
        match node.kind() {
            "function_definition" | "class_definition" | "lambda" => return false,
            "return_statement" => gives |= !operands(node).is_empty(),
            "yield" => gives = true,
            "raise_statement" => raises = true,
            _ => {}
        }
        true
    });
    (gives, raises)
}

fn accessor(source: &Source, function: Node, name: Node, role: Role, only_signature: bool, out: &mut Vec<Found>) {
    let list = function.child_by_field_name("parameters");
    // Only their number counts: the first may have another name, as `cls` in a metaclass.
    if let Some((list, all)) = list.and_then(|l| Some((l, parameters(l)?)))
        && all.len() != if role == Role::Setter { 2 } else { 1 }
    {
        let text = |i: usize, other| all.get(i).map_or(other, |p| source.of(*p));
        let (message, wanted) = match role {
            Role::Getter => ("Getter signature should be (self)", format!("({})", text(0, "self"))),
            Role::Setter => {
                ("Setter signature should be (self, value)", format!("({}, {})", text(0, "self"), text(1, "value")))
            }
            Role::Deleter => ("Deleter signature should be (self)", format!("({})", text(0, "self"))),
        };
        let found = Found::new(name.byte_range(), message);
        out.push(if source.of(list).contains('\n') || has_comment(list) {
            found
        } else {
            found.fix("Update parameters", vec![(list.byte_range(), wanted)])
        });
    }
    let Some(body) = function.child_by_field_name("body").filter(|_| !only_signature) else { return };
    let message = match (role, effects(body)) {
        (Role::Getter, (false, false)) => "Getter should return or yield something",
        (Role::Setter, (true, _)) => "Setter should not return a value",
        (Role::Deleter, (true, _)) => "Deleter should not return a value",
        _ => return,
    };
    out.push(Found::new(name.byte_range(), message));
}

fn method<'a>(source: &Source<'a>, decorated: Node<'a>, class: Node, out: &mut Vec<Found>) {
    let Some(function) = decorated.child_by_field_name("definition").filter(|d| d.kind() == "function_definition")
    else {
        return;
    };
    let Some(name) = function.child_by_field_name("name") else { return };
    let decorators: Vec<Node> = children(decorated)
        .into_iter()
        .filter(|c| c.kind() == "decorator" && !c.has_error())
        .filter_map(|d| operands(d).into_iter().next())
        .collect();
    let only_signature = is_protocol(source, class)
        || decorators.iter().any(|d| final_name(source, *d).is_some_and(|n| ABSTRACT.contains(&n)));
    let mut checked: Vec<Role> = Vec::new();
    for expression in decorators {
        let Some((role, property)) = role(source, expression) else { continue };
        if property.is_some_and(|p| p != source.of(name)) {
            let at = expression.parent().map_or(expression.start_byte(), |d| d.start_byte());
            out.push(Found::new(
                at..expression.end_byte(),
                "Names of function and decorator don't match; property accessor is not created",
            ));
        } else if !checked.contains(&role) {
            checked.push(role);
            accessor(source, function, name, role, only_signature, out);
        }
    }
}

#[derive(PartialEq, Eq)]
enum Literal {
    String,
    None,
    Other,
}

fn literal(node: Node) -> Option<Literal> {
    match node.kind() {
        "none" => Some(Literal::None),
        "true" | "false" | "list" | "dictionary" | "set" | "tuple" => Some(Literal::Other),
        _ if is_string_literal(node) => Some(Literal::String),
        _ if is_number(node) => Some(Literal::Other),
        "parenthesized_expression" => match operands(node)[..] {
            [inner] => literal(inner),
            _ => None,
        },
        "unary_operator" => {
            let sign = node.child_by_field_name("operator").is_some_and(|o| matches!(o.kind(), "+" | "-"));
            node.child_by_field_name("argument").filter(|a| sign && is_number(*a)).map(|_| Literal::Other)
        }
        _ => None,
    }
}

/// `name = property(...)` in a class body.
fn call(source: &Source, statement: Node, out: &mut Vec<Found>) {
    let [assignment] = operands(statement)[..] else { return };
    if assignment.kind() != "assignment" || statement.has_error() || assignment.child_by_field_name("type").is_some() {
        return;
    }
    if assignment.child_by_field_name("left").is_none_or(|left| left.kind() != "identifier") {
        return;
    }
    let Some(call) = assignment.child_by_field_name("right").filter(|c| c.kind() == "call") else { return };
    let named = call.child_by_field_name("function").is_some_and(|f| source.of(f) == "property");
    let Some(arguments) = call.child_by_field_name("arguments").filter(|a| named && a.kind() == "argument_list") else {
        return;
    };
    for argument in operands(arguments).into_iter().filter(|a| a.kind() == "keyword_argument") {
        let (Some(name), Some(value)) = (argument.child_by_field_name("name"), argument.child_by_field_name("value"))
        else {
            continue;
        };
        let message = match (source.of(name), literal(value)) {
            ("doc", Some(kind)) if kind != Literal::String => "The doc parameter should be a string",
            ("fget" | "fset" | "fdel", Some(kind)) if kind != Literal::None => {
                "Strange argument; a callable is expected"
            }
            _ => continue,
        };
        out.push(Found::new(value.byte_range(), message));
    }
}

pub(super) fn definitions(source: &Source, out: &mut Vec<Found>) {
    source.each(|class| {
        let body = class.child_by_field_name("body").filter(|_| class.kind() == "class_definition");
        for statement in body.map(all_children).unwrap_or_default() {
            match statement.kind() {
                "decorated_definition" => method(source, statement, class, out),
                "expression_statement" => call(source, statement, out),
                _ => {}
            }
        }
    });
}
