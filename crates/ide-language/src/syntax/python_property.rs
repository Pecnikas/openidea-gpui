//! PyCharm's Convert method to property: where it is offered, `@property` above the method, and the calls that lose
//! their parentheses.

use super::python_intentions::{each, indent_at, line_start, slice};
use super::rewrites::{all_children, ancestors, is_blank, operands, sides};
use crate::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// A method that can be read like an attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PythonMethod {
    pub name: String,
    pub name_range: Range<usize>,
    /// Where the line with `@property` goes, and that line.
    pub decorator: (usize, String),
}

impl Syntax {
    /// The method at `caret` that takes only `self` or `cls` and returns something.
    pub fn python_property_method(&self, text: &str, caret: usize) -> Option<PythonMethod> {
        self.analyze(&LanguageId::new("python"), text, |_, tree, text| method_at(tree, text, caret))
    }

    /// What each usage, given by the range of its name, loses when the method becomes a property. `Err` with the
    /// position of the first in `usages` that is not a call without arguments on an object.
    pub fn python_property_calls(&self, text: &str, usages: &[Range<usize>]) -> Result<Vec<Range<usize>>, usize> {
        let found = self.analyze(&LanguageId::new("python"), text, |_, tree, text| {
            let calls = usages.iter().enumerate().map(|(i, usage)| parentheses(tree, text, usage).ok_or(i));
            Some(calls.collect())
        });
        found.unwrap_or(Err(0))
    }
}

fn method_at(tree: &Tree, text: &str, at: usize) -> Option<PythonMethod> {
    let is_function = |n: &Node| n.kind() == "function_definition";
    let around = sides(tree, at)
        .into_iter()
        .filter_map(|side| ancestors(side).find(is_function))
        .filter(|n| n.start_byte() <= at && at <= n.end_byte())
        .min_by_key(|n| n.byte_range().len());
    let function = around.or_else(|| {
        // The caret is in the indentation of the `def`.
        let start = line_start(text, at) + indent_at(text, at).len();
        let node = tree.root_node().descendant_for_byte_range(start, (start + 1).min(text.len()))?;
        ancestors(node).find(is_function).filter(|n| n.start_byte() == start && at <= start)
    })?;
    let body = function.parent().filter(|p| p.kind() == "block")?;
    let class = body.parent().filter(|p| p.kind() == "class_definition" && !p.has_error())?;
    let name_node = function.child_by_field_name("name")?;
    let name = slice(text, name_node);
    let start = line_start(text, function.start_byte());
    let indent = &text[start..function.start_byte()];
    let offered = !(name.starts_with("__") && name.ends_with("__"))
        && takes_only_receiver(function.child_by_field_name("parameters")?, text)
        && gives_a_value(function.child_by_field_name("body")?)
        && is_blank(indent)
        && !operands(body).into_iter().any(|member| member != function && declares(member, name, text))
        && !assigned_on_receiver(class, name, text);
    offered.then(|| PythonMethod {
        name: name.to_owned(),
        name_range: name_node.byte_range(),
        decorator: (start, format!("{indent}@property\n")),
    })
}

/// Whether the parameters are `(self)` or `(cls)`, maybe with a type or a comma.
fn takes_only_receiver(parameters: Node, text: &str) -> bool {
    let parts = all_children(parameters);
    let [open, receiver, rest @ ..] = &parts[..] else { return false };
    let name = match receiver.kind() {
        "identifier" => Some(*receiver),
        "typed_parameter" => receiver.child(0).filter(|n| n.kind() == "identifier"),
        _ => None,
    };
    open.kind() == "("
        && name.is_some_and(|n| matches!(slice(text, n), "self" | "cls"))
        && matches!(rest.iter().map(Node::kind).collect::<Vec<_>>()[..], [")"] | [",", ")"])
}

/// Whether a function with this body returns or yields a value, outside of the functions and classes in it.
fn gives_a_value(body: Node) -> bool {
    let mut found = false;
    each(body, &mut |n| {
        found |= n.kind() == "yield" || (n.kind() == "return_statement" && !operands(n).is_empty());
        !found && !matches!(n.kind(), "function_definition" | "class_definition" | "lambda")
    });
    found
}

fn declares(member: Node, name: &str, text: &str) -> bool {
    let named = |n: Option<Node>| n.is_some_and(|n| slice(text, n) == name);
    match member.kind() {
        "function_definition" | "class_definition" => named(member.child_by_field_name("name")),
        "type_alias_statement" => named(operands(member).first().copied()),
        "decorated_definition" | "expression_statement" => {
            operands(member).into_iter().any(|inner| declares(inner, name, text))
        }
        "assignment" | "augmented_assignment" => {
            let in_target = member.child_by_field_name("left").is_some_and(|target| binds(target, name, text));
            in_target || member.child_by_field_name("right").is_some_and(|value| declares(value, name, text))
        }
        _ => false,
    }
}

fn binds(target: Node, name: &str, text: &str) -> bool {
    match target.kind() {
        "identifier" => slice(text, target) == name,
        "attribute" | "subscript" => false,
        _ => operands(target).into_iter().any(|inner| binds(inner, name, text)),
    }
}

/// Whether the class assigns to `self.name`, which a property without a setter does not allow.
fn assigned_on_receiver(class: Node, name: &str, text: &str) -> bool {
    let mut found = false;
    each(class, &mut |n| {
        let target = matches!(n.kind(), "assignment" | "augmented_assignment").then(|| n.child_by_field_name("left"));
        if let Some(target) = target.flatten().filter(|t| t.kind() == "attribute") {
            let part = |field: &str| target.child_by_field_name(field).map(|n| slice(text, n));
            found |= matches!(part("object"), Some("self" | "cls")) && part("attribute") == Some(name);
        }
        !found
    });
    found
}

/// The `()` after the name at `usage` in `object.name()`.
fn parentheses(tree: &Tree, text: &str, usage: &Range<usize>) -> Option<Range<usize>> {
    if text.get(usage.clone()).is_none() {
        return None;
    }
    let name = tree.root_node().descendant_for_byte_range(usage.start, usage.end)?;
    let member =
        name.parent().filter(|p| p.kind() == "attribute" && p.child_by_field_name("attribute") == Some(name))?;
    let call = member.parent().filter(|p| p.kind() == "call" && p.child_by_field_name("function") == Some(member))?;
    let arguments = call.child_by_field_name("arguments").filter(|a| a.kind() == "argument_list")?;
    let empty = all_children(arguments).len() == 2 && !call.has_error();
    empty.then(|| member.end_byte()..call.end_byte())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method(marked: &str) -> Option<PythonMethod> {
        let at = marked.find('¦').expect("a caret");
        Syntax::new().python_property_method(&marked.replacen('¦', "", 1), at)
    }

    #[test]
    fn a_method_without_arguments_that_returns_something_can_be_a_property() {
        for marked in [
            "class C:\n    def ¦value(self):\n        return 1\n",
            "class C:\n    ¦def value(self):\n        return 1\n",
            "class C:\n  ¦  def value(self):\n        return 1\n",
            "class C:\n    def value(self):\n        if self.x:\n            return ¦1\n",
            "class C:\n    def value(self):\n        return ¦None\n",
            "class C:\n    def value(self):\n        yield ¦1\n",
            "class C:\n    def value(self):\n        yield¦\n",
            "class C:\n    def value(self):\n        yield from ¦items\n",
            "class C:\n    async def value(self):\n        return ¦1\n",
            "class C:\n    def value(self: \"C\"):\n        return ¦1\n",
            "class C:\n    def value(self,):\n        return ¦1\n",
            "class C:\n    def value(cls):\n        return ¦1\n",
            "class C:\n    def value(self): return ¦1\n",
            "class Outer:\n    class Inner:\n        def value(self):\n            return ¦1\n",
        ] {
            assert!(method(marked).is_some(), "{marked}");
        }
        for marked in [
            "class C:\n    def value(self):\n        return¦\n",
            "class C:\n    def value(self):\n        return  # none¦\n",
            "class C:\n    def value(self):\n        pass¦\n",
            "class C:\n    def value(self):\n        def inner():\n            return 1\n        ¦pass\n",
            "class C:\n    def value(self):\n        class D:\n            def inner(self):\n                return 1\n        ¦pass\n",
            "class C:\n    def value():\n        return ¦1\n",
            "class C:\n    def value(self, x):\n        return ¦1\n",
            "class C:\n    def value(self, x=1):\n        return ¦1\n",
            "class C:\n    def value(self, *, x):\n        return ¦1\n",
            "class C:\n    def value(*args):\n        return ¦1\n",
            "class C:\n    def value(self, /):\n        return ¦1\n",
            "class C:\n    def value(this):\n        return ¦1\n",
            "class C:\n    @property\n    def value(self):\n        return ¦1\n",
            "class C:\n    @staticmethod\n    def value(self):\n        return ¦1\n",
            "class C:\n    def __init__(self):\n        return ¦1\n",
            "class C:\n    def value(self):\n        return 1\n    def value(self):\n        return ¦2\n",
            "class C:\n    value = 1\n    def value(self):\n        return ¦1\n",
            "class C:\n    value: int\n    def value(self):\n        return ¦1\n",
            "class C:\n    value += 1\n    def value(self):\n        return ¦1\n",
            "class C:\n    class value:\n        pass\n    def value(self):\n        return ¦1\n",
            "class C:\n    @dec\n    def value(self): pass\n    def value(self):\n        return ¦1\n",
            "class C:\n    def value(self):\n        return ¦1 +\n",
            "class C:\n    def value(self):\n        return ¦1\n    x =\n",
            "def value(self):\n    return ¦1\n",
            "class C:\n    def outer(self):\n        def value(self):\n            return ¦1\n",
            "class C:\n    if flag:\n        def value(self):\n            return ¦1\n",
            "class C:¦\n    def value(self):\n        return 1\n",
            "class C:\n    @dec¦\n    def value(self):\n        return 1\n",
            "class C:\n    def __init__(self):\n        self.value = 2\n    def value(self):\n        return ¦1\n",
        ] {
            assert_eq!(method(marked), None, "{marked}");
        }
    }

    #[test]
    fn the_decorator_goes_above_the_method_with_its_indentation() {
        let found = method("class C:\n    def value(self):\n        return ¦1\n").unwrap();
        assert_eq!(found.decorator, (9, "    @property\n".to_owned()));
        assert_eq!((found.name.as_str(), found.name_range), ("value", 17..22));
    }

    #[test]
    fn only_calls_without_arguments_on_an_object_lose_their_parentheses() {
        let calls = |text: &str| {
            let usages: Vec<Range<usize>> = text.match_indices("value").map(|(i, v)| i..i + v.len()).collect();
            let removed = Syntax::new().python_property_calls(text, &usages)?;
            let mut out = text.to_owned();
            removed.into_iter().rev().for_each(|range| out.replace_range(range, ""));
            Ok(out)
        };
        assert_eq!(
            calls("c.value()\nC().value( )\nc.value()()\nc.value().other()\n"),
            Ok("c.value\nC().value\nc.value()\nc.value.other()\n".to_owned())
        );
        for code in [
            "print(value())",
            "x = obj.value",
            "obj.value = 1",
            "print(obj.value(1))",
            "print(obj.value(x=1))",
            "print(obj.value(*args))",
            "print(obj.value( # why\n))",
            "print((obj.value)())",
        ] {
            assert_eq!(calls(&format!("c.value()\n{code}\n")), Err(1), "{code}");
        }
    }
}
