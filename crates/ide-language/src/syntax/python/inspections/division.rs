//! Division by a value known to be zero, from the literals and annotations of the names in the same scope.

use super::names::targets;
use super::{Found, Source};
use crate::syntax::rewrites::{children, operands};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Clone, Copy, PartialEq)]
enum Number {
    Int,
    Float,
    Complex,
}

#[derive(Clone, Copy)]
struct Known {
    number: Option<Number>,
    zero: bool,
    string: bool,
}

const TEXT: Known = Known { number: None, zero: false, string: true };

fn number(number: Number, zero: bool) -> Known {
    Known { number: Some(number), zero, string: false }
}

struct Binding {
    /// Where the name has the value from.
    effect: usize,
    value: Option<Known>,
}

#[derive(Default)]
struct Scope<'a> {
    bindings: HashMap<&'a str, Vec<Binding>>,
    /// Names another scope may set.
    external: HashSet<&'a str>,
}

fn is_comprehension(node: Node) -> bool {
    matches!(
        node.kind(),
        "generator_expression" | "list_comprehension" | "dictionary_comprehension" | "set_comprehension"
    )
}

fn literal_number(text: &str) -> Option<Known> {
    let text = text.replace('_', "").to_ascii_lowercase();
    let zero = |digits: &str| digits.chars().all(|c| c == '0');
    for prefix in ["0x", "0o", "0b"] {
        if let Some(digits) = text.strip_prefix(prefix) {
            return Some(number(Number::Int, zero(digits)));
        }
    }
    let base = text.strip_suffix('j');
    let digits = base.unwrap_or(&text);
    if digits.is_empty() || !digits.starts_with(|c: char| c.is_ascii_digit() || c == '.') || digits.ends_with('l') {
        return None;
    }
    let mantissa = digits.split('e').next().unwrap_or_default();
    let is_zero = !mantissa.contains(|c: char| c.is_ascii_digit() && c != '0');
    let kind = match base {
        Some(_) => Number::Complex,
        None if digits.contains(['.', 'e']) => Number::Float,
        None => Number::Int,
    };
    Some(number(kind, is_zero))
}

fn annotated(text: &str) -> Option<Known> {
    let mut text = text.trim();
    loop {
        let inner = [('(', ')'), ('"', '"'), ('\'', '\'')]
            .into_iter()
            .find_map(|(open, close)| text.strip_prefix(open)?.strip_suffix(close));
        match inner {
            Some(inner) => text = inner.trim(),
            None => break,
        }
    }
    let name: String = text.split_whitespace().collect();
    match name.strip_prefix("builtins.").unwrap_or(&name) {
        "int" => Some(number(Number::Int, false)),
        "float" => Some(number(Number::Float, false)),
        "complex" => Some(number(Number::Complex, false)),
        "str" | "bytes" | "bytearray" => Some(TEXT),
        _ => None,
    }
}

fn with_annotation(value: Option<Known>, annotation: Option<Known>) -> Option<Known> {
    let (Some(value), Some(annotation)) = (value, annotation) else { return value.or(annotation) };
    if value.string || annotation.string {
        return (value.string && annotation.string).then_some(value);
    }
    let kind = match (value.number, annotation.number?) {
        (Some(Number::Complex), _) | (_, Number::Complex) => Number::Complex,
        (Some(own), _) => own,
        (None, annotated) => annotated,
    };
    Some(number(kind, value.zero))
}

/// Where the outermost loop of the function that evaluates `node` again ends.
fn loop_end(node: Node) -> Option<usize> {
    let mut end = None;
    let mut child = node;
    while let Some(parent) = child.parent() {
        match parent.kind() {
            "function_definition" | "class_definition" | "lambda" => break,
            "while_statement" => end = Some(parent.end_byte()),
            // What a `for` goes over is evaluated once.
            "for_statement" if matches!(child.kind(), "block" | "else_clause") => end = Some(parent.end_byte()),
            _ => {}
        }
        child = parent;
    }
    end
}

/// What is known of the value of `node`; without a `scope` names say nothing.
fn known(source: &Source, node: Node, scope: Option<&Scope>) -> Option<Known> {
    match node.kind() {
        "integer" | "float" => literal_number(source.of(node)),
        "true" | "false" => Some(Known { number: None, zero: node.kind() == "false", string: false }),
        "string" | "concatenated_string" => Some(TEXT),
        "call" => {
            let function: String = source.of(node.child_by_field_name("function")?).split_whitespace().collect();
            let function = function.strip_prefix("builtins.").unwrap_or(&function);
            matches!(function, "str" | "bytes" | "bytearray").then_some(TEXT)
        }
        "parenthesized_expression" => match operands(node)[..] {
            [inner] => known(source, inner, scope),
            _ => None,
        },
        "unary_operator" => {
            if !matches!(source.of(node.child_by_field_name("operator")?), "+" | "-") {
                return None;
            }
            let value = known(source, node.child_by_field_name("argument")?, scope)?;
            match value.number {
                Some(_) => Some(value),
                None => (value.zero && !value.string).then_some(number(Number::Int, true)),
            }
        }
        "identifier" => {
            let (scope, name) = (scope?, source.of(node));
            let bindings = scope.bindings.get(name).filter(|_| !scope.external.contains(name))?;
            let at = node.start_byte();
            // The loop comes back here with the value it binds further down.
            if let Some(end) = loop_end(node)
                && bindings.iter().any(|b| b.effect > at && b.effect <= end)
            {
                return None;
            }
            bindings.iter().filter(|b| b.effect <= at).max_by_key(|b| b.effect)?.value
        }
        _ => None,
    }
}

/// The function, class, lambda, comprehension or module `node` is evaluated in.
fn scope_of(node: Node) -> Node {
    let mut child = node;
    while let Some(parent) = child.parent() {
        let body = parent.child_by_field_name("body").is_some_and(|b| b.id() == child.id());
        if is_comprehension(parent)
            || body && matches!(parent.kind(), "function_definition" | "class_definition" | "lambda")
        {
            return parent;
        }
        child = parent;
    }
    child
}

impl<'a> Scope<'a> {
    fn of(source: &Source<'a>, owner: Node<'a>) -> Self {
        let mut scope = Self::default();
        if is_comprehension(owner) {
            return scope;
        }
        if let Some(parameters) = owner.child_by_field_name("parameters") {
            for parameter in operands(parameters) {
                let name = match parameter.kind() {
                    "identifier" => Some(parameter),
                    "typed_parameter" => parameter.named_child(0),
                    _ => parameter.child_by_field_name("name"),
                };
                let annotation = parameter.child_by_field_name("type").and_then(|t| annotated(source.of(t)));
                if let Some(name) = name.filter(|n| n.kind() == "identifier") {
                    scope.bind(source, name, 0, annotation);
                }
            }
        }
        let body = if owner.parent().is_none() { Some(owner) } else { owner.child_by_field_name("body") };
        if let Some(body) = body {
            let statements = if owner.kind() == "lambda" { vec![body] } else { children(body) };
            statements.into_iter().for_each(|n| scope.read(source, n, body, owner));
        }
        scope
    }

    fn bind(&mut self, source: &Source<'a>, target: Node<'a>, effect: usize, value: Option<Known>) {
        let mut names = Vec::new();
        targets(target, &mut names);
        for name in names {
            let value = value.filter(|_| name.id() == target.id());
            self.bindings.entry(source.of(name)).or_default().push(Binding { effect, value });
        }
    }

    fn assignment(&mut self, source: &Source<'a>, node: Node<'a>, body: Node<'a>) {
        let top = node.parent().and_then(|s| s.parent()).is_some_and(|p| p.id() == body.id());
        let mut left = Vec::new();
        let mut at = node;
        let value = loop {
            left.extend(at.child_by_field_name("left"));
            match at.child_by_field_name("right") {
                Some(next) if next.kind() == "assignment" => at = next,
                value => break value,
            }
        };
        let annotation = at.child_by_field_name("type").and_then(|t| annotated(source.of(t)));
        let value = with_annotation(value.and_then(|v| known(source, v, None)), annotation).filter(|_| top);
        left.into_iter().for_each(|target| self.bind(source, target, node.end_byte(), value));
    }

    /// `global` and `nonlocal` of the functions inside, which set names of this scope.
    fn declared_inside(&mut self, source: &Source<'a>, node: Node<'a>, statement: &str) {
        if node.kind() == statement {
            self.external.extend(operands(node).into_iter().map(|n| source.of(n)));
        } else {
            children(node).into_iter().for_each(|n| self.declared_inside(source, n, statement));
        }
    }

    fn read(&mut self, source: &Source<'a>, node: Node<'a>, body: Node<'a>, owner: Node<'a>) {
        let end = node.end_byte();
        match node.kind() {
            "function_definition" | "class_definition" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.bind(source, name, end, None);
                }
                match owner.kind() {
                    "module" => self.declared_inside(source, node, "global_statement"),
                    "function_definition" => self.declared_inside(source, node, "nonlocal_statement"),
                    _ => {}
                }
                return;
            }
            "lambda" => return,
            _ if is_comprehension(node) => return,
            "global_statement" | "nonlocal_statement" => {
                self.external.extend(operands(node).into_iter().map(|n| source.of(n)));
                return;
            }
            "assignment" => {
                if node.parent().is_none_or(|p| p.kind() != "assignment") {
                    self.assignment(source, node, body);
                }
            }
            "augmented_assignment" => {
                if let Some(left) = node.child_by_field_name("left") {
                    self.bind(source, left, end, None);
                }
            }
            "named_expression" => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.bind(source, name, end, None);
                }
            }
            "for_statement" => {
                let effect = node.child_by_field_name("body").map_or(end, |b| b.start_byte());
                if let Some(left) = node.child_by_field_name("left") {
                    self.bind(source, left, effect, None);
                }
            }
            "as_pattern_target" => self.bind(source, node, end, None),
            "case_pattern" => {
                for name in operands(node) {
                    let name = if name.kind() == "dotted_name" { name.named_child(0).unwrap_or(name) } else { name };
                    self.bind(source, name, end, None);
                }
            }
            "delete_statement" => {
                operands(node).into_iter().for_each(|n| self.bind(source, n, end, None));
            }
            "type_alias_statement" => {
                if let Some(name) = node.child_by_field_name("left").and_then(|t| t.named_child(0)) {
                    self.bind(source, name, end, None);
                }
                return;
            }
            "import_statement" | "import_from_statement" => {
                let mut cursor = node.walk();
                for name in node.children_by_field_name("name", &mut cursor) {
                    let name = name.child_by_field_name("alias").or_else(|| name.named_child(0)).unwrap_or(name);
                    self.bind(source, name, end, None);
                }
                return;
            }
            _ => {}
        }
        children(node).into_iter().for_each(|n| self.read(source, n, body, owner));
    }
}

pub(super) fn by_zero(source: &Source, out: &mut Vec<Found>) {
    let mut scopes: HashMap<usize, Scope> = HashMap::new();
    source.each(|node| {
        let augmented = match node.kind() {
            "binary_operator" => false,
            "augmented_assignment" => true,
            _ => return,
        };
        let fields =
            (node.child_by_field_name("left"), node.child_by_field_name("operator"), node.child_by_field_name("right"));
        let (Some(dividend), Some(operator), Some(divisor)) = fields else { return };
        let operator = source.of(operator);
        let operator = if augmented { operator.trim_end_matches('=') } else { operator };
        if !matches!(operator, "/" | "//" | "%") || node.has_error() {
            return;
        }
        let owner = scope_of(node);
        let scope = scopes.entry(owner.id()).or_insert_with(|| Scope::of(source, owner));
        let Some(kind) = known(source, dividend, Some(scope)).and_then(|v| v.number) else { return };
        let divides = operator == "/" || kind != Number::Complex;
        if divides && known(source, divisor, Some(scope)).is_some_and(|v| v.zero) {
            out.push(Found::new(node.byte_range(), "Division by zero"));
        }
    });
}
