//! The PHP expressions before a postfix key. In `$a && $b.if` PHP reads the dot as a concatenation that goes on into
//! the next line, so the text is parsed only up to the dot, with what is still open closed.

use crate::edit::templates::postfixscan::Target;
use tree_sitter::Node;

const EXPRESSIONS: [&str; 41] = [
    "variable_name",
    "dynamic_variable_name",
    "name",
    "qualified_name",
    "relative_name",
    "member_access_expression",
    "nullsafe_member_access_expression",
    "subscript_expression",
    "class_constant_access_expression",
    "scoped_property_access_expression",
    "function_call_expression",
    "member_call_expression",
    "nullsafe_member_call_expression",
    "scoped_call_expression",
    "object_creation_expression",
    "string",
    "encapsed_string",
    "heredoc",
    "nowdoc",
    "shell_command_expression",
    "integer",
    "float",
    "boolean",
    "null",
    "array_creation_expression",
    "anonymous_function",
    "arrow_function",
    "parenthesized_expression",
    "match_expression",
    "conditional_expression",
    "assignment_expression",
    "reference_assignment_expression",
    "augmented_assignment_expression",
    "binary_expression",
    "unary_op_expression",
    "error_suppression_expression",
    "update_expression",
    "cast_expression",
    "clone_expression",
    "throw_expression",
    "print_intrinsic",
];

/// Their last part is no expression of its own: `b` in `$a->b`, `$b` in `A::$b`, `B` in `new B`.
fn whole(kind: &str) -> bool {
    kind.ends_with("_access_expression")
        || kind.ends_with("_call_expression")
        || matches!(
            kind,
            "variable_name"
                | "dynamic_variable_name"
                | "qualified_name"
                | "relative_name"
                | "subscript_expression"
                | "object_creation_expression"
                | "match_expression"
                | "anonymous_function"
                | "arrow_function"
                | "update_expression"
        )
}

/// `f` on the tree of `text`, whose open brackets are closed, and on the parsed text; it begins with a PHP tag also
/// when `text` was cut from a longer file.
fn completed<R>(text: &str, f: impl FnOnce(Node, &str, usize) -> Option<R>) -> Option<R> {
    let cut = !text.contains("<?") && text.len() > 19_000;
    let mut code = if cut { format!("<?php {text}") } else { text.to_owned() };
    let end = code.len();
    let open = crate::edit::typing::smartkeys::parsed("php", &code, |root| {
        let (mut open, mut cursor) = (Vec::new(), root.walk());
        loop {
            if cursor.goto_first_child() {
                continue;
            }
            match cursor.node().kind() {
                "(" => open.push(")"),
                "[" | "#[" => open.push("]"),
                "{" | "${" => open.push(";}"),
                ")" | "]" | "}" => {
                    open.pop();
                }
                _ => {}
            }
            while !cursor.goto_next_sibling() {
                if !cursor.goto_parent() {
                    return Some(open);
                }
            }
        }
    })?;
    code.extend(open.into_iter().rev());
    code.push(';');
    crate::edit::typing::smartkeys::parsed("php", &code, |root| f(root, &code, end))
}

/// The key after the last dot of `before` and where the dot is.
fn key_of(before: &str) -> Option<(&str, usize)> {
    let key = &before[before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_').len()..];
    let upto = before[..before.len() - key.len()].strip_suffix('.')?;
    let cut = key.starts_with(|c: char| c.is_ascii_digit()) || upto.ends_with(|c: char| c == '.' || c.is_whitespace());
    (!cut).then_some((key, upto.len()))
}

/// The expressions that end at the dot before the key, innermost first.
pub fn targets(before: &str) -> Vec<Target> {
    let Some((key, dot)) = key_of(before) else { return Vec::new() };
    let found = completed(&before[..dot], |root, code, end| {
        let added = end - dot;
        let mut out: Vec<Target> = Vec::new();
        let mut inner: Option<Node> = None;
        let mut next = root.descendant_for_byte_range(end.checked_sub(1)?, end);
        while let Some(node) = next.filter(|n| n.end_byte() == end && !n.has_error() && n.start_byte() >= added) {
            next = node.parent();
            if !EXPRESSIONS.contains(&node.kind()) || !node.is_named() {
                if inner.is_some() {
                    break;
                }
                continue;
            }
            // A class name after `instanceof` is no expression.
            let class = inner.is_some_and(|n| matches!(n.kind(), "name" | "qualified_name"))
                && node.child_by_field_name("operator").is_some_and(|o| o.kind().eq_ignore_ascii_case("instanceof"));
            if class || whole(node.kind()) {
                out.clear();
            }
            inner = Some(node);
            let echoed = code[..node.start_byte()].trim_end().ends_with("<?=");
            let text = &code[node.start_byte()..end];
            // The same text in two nodes.
            out.retain(|t| t.expr != text);
            out.push(Target {
                key: key.to_owned(),
                whole: text.len() + 1 + key.len(),
                expr: text.to_owned(),
                statement: !echoed && node.parent().is_some_and(|p| p.kind() == "expression_statement"),
            });
        }
        Some(out)
    });
    found.unwrap_or_default()
}

/// `f` on the node of the expression `text`.
fn of_expression<R>(text: &str, f: impl FnOnce(Node, &str) -> Option<R>) -> Option<R> {
    let code = format!("<?php {text};");
    crate::edit::typing::smartkeys::parsed("php", &code, |root| {
        let mut cursor = root.walk();
        let statement = root.named_children(&mut cursor).find(|n| n.kind() == "expression_statement")?;
        f(statement.named_child(0)?, &code)
    })
}

/// The kind of the value of `text` ([`crate::edit::templates::postfixtypes::KINDS`]), where it can be told.
pub fn kind(text: &str) -> Option<&'static str> {
    of_expression(text, |mut node, code| {
        while node.kind() == "parenthesized_expression" {
            node = node.named_child(0)?;
        }
        match node.kind() {
            "variable_name" | "dynamic_variable_name" => Some("identifier"),
            "member_access_expression"
            | "nullsafe_member_access_expression"
            | "subscript_expression"
            | "scoped_property_access_expression" => Some("member"),
            "object_creation_expression" => Some("call"),
            k if k.ends_with("_call_expression") => Some("call"),
            "string" | "encapsed_string" | "heredoc" | "nowdoc" | "shell_command_expression" => Some("string"),
            "integer" | "float" => Some("number"),
            "boolean" => Some("boolean"),
            "null" => Some("null"),
            "array_creation_expression" => Some("array"),
            "anonymous_function" | "arrow_function" => Some("function"),
            "unary_op_expression" if code[node.byte_range()].starts_with('!') => Some("boolean"),
            "binary_expression" => {
                let operator = node.child_by_field_name("operator")?;
                let logic = ["&&", "||", "and", "or", "xor", "==", "===", "!=", "!==", "<>", "<", "<=", ">", ">="];
                let operator = code[operator.byte_range()].to_ascii_lowercase();
                (logic.contains(&operator.as_str()) || operator == "instanceof").then_some("boolean")
            }
            _ => None,
        }
    })
}

/// Whether an operator joins `text`, a dot without spaces too.
pub fn joined(text: &str) -> bool {
    of_expression(text, |node, _| Some(node.kind() == "binary_expression")).unwrap_or(false)
}

/// Whether `$name` is in `text`.
pub fn uses(text: &str, name: &str) -> bool {
    text.match_indices(&format!("${name}"))
        .any(|(i, found)| !text[i + found.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

/// The first of `names` that neither `expression` nor the loops and the function around the end of `before` use: they
/// share their variables with a new loop.
pub fn unused_variable(before: &str, expression: &str, names: &[String]) -> String {
    let at = before.rfind(expression).unwrap_or(before.len());
    let around = completed(&before[..at], |root, code, end| {
        let (mut used, mut next) = (String::new(), root.descendant_for_byte_range(end, end));
        while let Some(node) = next {
            next = node.parent();
            let head = match node.kind() {
                "for_statement" | "foreach_statement" | "while_statement" => node.child_by_field_name("body"),
                _ => node.child_by_field_name("parameters"),
            };
            let Some(head) = head.filter(|h| h.start_byte() < end) else { continue };
            let range = if head.kind() == "formal_parameters" {
                head.byte_range()
            } else {
                node.start_byte()..head.start_byte()
            };
            used.push_str(&code[range]);
            used.push(' ');
        }
        Some(used)
    });
    let used = format!("{expression} {}", around.unwrap_or_default());
    let last = names.last().cloned().unwrap_or_default();
    let free = names.iter().find(|n| !uses(&used, n)).cloned();
    free.unwrap_or_else(|| (2..).map(|i| format!("{last}{i}")).find(|n| !uses(&used, n)).unwrap_or(last))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_expressions_before_the_dot_are_found() {
        let of = |code: &str| -> Vec<(String, bool)> {
            targets(&format!("<?php\n{code}")).into_iter().map(|t| (t.expr, t.statement)).collect()
        };
        let want =
            |all: &[(&str, bool)]| -> Vec<(String, bool)> { all.iter().map(|(e, s)| ((*e).to_owned(), *s)).collect() };
        assert_eq!(of("$a && $b.if"), want(&[("$b", false), ("$a && $b", true)]));
        assert_eq!(of("$user->getName().var"), want(&[("$user->getName()", true)]));
        assert_eq!(of("function f() {\n  $a['x'].isset"), want(&[("$a['x']", true)]));
        assert_eq!(of("foo($a.isset"), want(&[("$a", false)]));
        assert_eq!(of("A::$b.nn"), want(&[("A::$b", true)]));
        assert_eq!(of("new B.var"), want(&[("new B", true)]));
        assert_eq!(of("$a instanceof B.if"), want(&[("$a instanceof B", true)]));
        assert_eq!(of("$a = $b.not"), want(&[("$b", false), ("$a = $b", true)]));
        for code in ["$a . $b", "$a .foo", "$x = 1.5", "// $a.if", "$a..if"] {
            assert_eq!(of(code), [], "{code}");
        }
        assert_eq!(targets("<b>a.if"), []);
        assert!(!targets("<?= $a.if")[0].statement);
    }

    #[test]
    fn the_kind_and_operators_of_an_expression_are_told() {
        let kinds = ["$a", "$a->b", "$a['b']", "A::$b", "A::B", "f()", "($a && $b)", "!$a", "[1]", "FOO"].map(kind);
        let member = Some("member");
        let want = [Some("identifier"), member, member, member, None, Some("call"), Some("boolean"), Some("boolean")];
        assert_eq!(kinds[..8], want);
        assert_eq!(kinds[8..], [Some("array"), None]);
        assert!(joined("$a.$b") && !joined("$a->b"));
    }

    #[test]
    fn a_nested_loop_gets_its_own_variables() {
        let names = ["item", "child"].map(str::to_owned);
        let of = |before: &str| unused_variable(&format!("<?php\n{before}"), "$item->x", &names);
        assert_eq!(of("$item->x.foreach"), "child");
        assert_eq!(of("foreach ($a as $child) {\n  $item->x.foreach"), "child2");
        assert_eq!(unused_variable("<?php\nfunction f($item) {\n  $b.foreach", "$b", &names), "child");
        assert_eq!(unused_variable("<?php\nforeach ($a as $item) { }\n$b.foreach", "$b", &names), "item");
    }
}
