//! PhpStorm's inspections for whole statements of PHP: a value returned from a `void` function and a `switch` that can
//! be a `match`.

use super::php::walk;
use super::php_modern::{is_clean, level_allows, own_type, tokens};
use super::{Finding, fixed};
use crate::syntax::intentions::{Ask, Intention};
use crate::syntax::python::intentions::{indent_at, line_start};
use crate::syntax::rewrites::{all_children, ancestors, child_of_kind, is_blank};
use tree_sitter::Node;

/// The type of `value` when its syntax alone tells it.
fn type_of(ask: &Ask, value: Node) -> Option<String> {
    let source = |n: Node| ask.text[n.byte_range()].to_owned();
    if let Some(ty) = own_type(ask, value) {
        return Some(ty.into());
    }
    let ty = match value.kind() {
        "heredoc" | "nowdoc" => "string",
        "unary_op_expression" if source(value).starts_with('!') => "bool",
        "binary_expression" => match &*source(value.child_by_field_name("operator")?).to_ascii_lowercase() {
            "." => "string",
            "==" | "!=" | "<>" | "===" | "!==" | "<" | ">" | "<=" | ">=" | "&&" | "||" | "and" | "or" | "xor"
            | "instanceof" => "bool",
            "<=>" => "int",
            _ => return None,
        },
        "object_creation_expression" => {
            let class = all_children(value).into_iter().find(|n| matches!(n.kind(), "name" | "qualified_name"));
            return class.map(source);
        }
        "variable_name" if source(value) == "$this" => {
            // Not in a trait or an anonymous class, which have no name to write.
            let class = ancestors(value).find(|n| {
                matches!(
                    n.kind(),
                    "class_declaration" | "enum_declaration" | "trait_declaration" | "interface_declaration"
                ) || child_of_kind(*n, "declaration_list").is_some()
            })?;
            let named = matches!(class.kind(), "class_declaration" | "enum_declaration");
            return class.child_by_field_name("name").filter(|_| named).map(source);
        }
        _ => return None,
    };
    Some(ty.into())
}

/// `return $x;` in a function declared `: void`.
pub(super) fn void_return(ask: &Ask, out: &mut Vec<Finding>) {
    let found = |node: Node| {
        let [keyword, value, end] = children_of(node, "return_statement")?;
        if end.kind() != ";" || node.has_error() {
            return None;
        }
        let function = ancestors(node).find(|n| {
            matches!(
                n.kind(),
                "function_definition"
                    | "method_declaration"
                    | "anonymous_function"
                    | "arrow_function"
                    | "property_hook"
            )
        })?;
        let void = function.child_by_field_name("return_type")?;
        if !ask.text[void.byte_range()].eq_ignore_ascii_case("void") {
            return None;
        }
        let ty = type_of(ask, value);
        let mut fixes = Vec::new();
        if let Some(ty) = ty {
            let caret = void.start_byte();
            fixes.push(Intention {
                title: "Change return type from 'void' to '{type}'".into(),
                values: vec![("type", ty.clone())],
                edits: vec![(void.byte_range(), ty)],
                select: caret..caret,
                also: None,
                copy: None,
            });
        }
        let gone = keyword.end_byte()..end.start_byte();
        let caret = gone.start;
        fixes.extend(fixed("Delete return argument", vec![(gone, String::new())], caret));
        Some(Finding {
            producer: "php-void-return-value",
            range: value.byte_range(),
            reach: node.byte_range(),
            message: "A void function must not return a value".into(),
            values: Vec::new(),
            fixes,
        })
    };
    walk(ask, &mut |node| {
        out.extend(found(node));
        true
    });
}

/// The children of a node of `kind` when they are three.
fn children_of<'t>(node: Node<'t>, kind: &str) -> Option<[Node<'t>; 3]> {
    if node.kind() != kind { None } else { all_children(node).try_into().ok() }
}

#[derive(Clone, Copy)]
enum Arm<'t> {
    Assign(Node<'t>, Node<'t>),
    Return(Node<'t>),
    Throw(Node<'t>),
}

/// What the statements of a branch do, and whether nothing behind them runs.
fn arm<'t>(ask: &Ask, mut statements: Vec<Node<'t>>) -> Option<(Arm<'t>, bool)> {
    let mut ends = false;
    if let Some(stop) = statements.pop_if(|n| n.kind() == "break_statement") {
        // `break 2;`
        ends = all_children(stop).len() == 2;
        if !ends {
            return None;
        }
    }
    let [statement] = statements[..] else { return None };
    if statement.kind() == "return_statement" {
        return Some((Arm::Return(children_of(statement, "return_statement")?[1]), true));
    }
    let value = statement.child(0).filter(|_| statement.kind() == "expression_statement")?;
    if value.kind() == "throw_expression" {
        return Some((Arm::Throw(value), true));
    }
    let [target, equals, value] = children_of(value, "assignment_expression")?;
    (&ask.text[equals.byte_range()] == "=").then_some((Arm::Assign(target, value), ends))
}

fn as_match(ask: &Ask, statement: Node) -> Option<String> {
    let source = |n: Node| &ask.text[n.byte_range()];
    let subject = statement.child_by_field_name("condition")?;
    let block = statement.child_by_field_name("body")?;
    if block.child(0)?.kind() != "{" || !is_clean(statement) {
        return None;
    }
    let branches: Vec<Node> = all_children(block)
        .into_iter()
        .filter(|n| matches!(n.kind(), "case_statement" | "default_statement"))
        .collect();
    let mut arms: Vec<(Option<Vec<&str>>, Arm)> = Vec::new();
    let mut pending = Vec::new();
    let mut default = false;
    for (index, branch) in branches.iter().enumerate() {
        let last = index + 1 == branches.len();
        let parts = all_children(*branch);
        let separator = parts.iter().position(|p| matches!(p.kind(), ":" | ";"))?;
        match branch.child_by_field_name("value") {
            Some(value) => pending.push(source(value)),
            None => default = true,
        }
        // An empty branch goes on with the next one.
        if parts.len() == separator + 1 && !last {
            continue;
        }
        let (arm, ends) = arm(ask, parts[separator + 1..].to_vec())?;
        if !ends && !last {
            return None;
        }
        let conditions = std::mem::take(&mut pending);
        arms.push(((!std::mem::take(&mut default)).then_some(conditions), arm));
    }
    // `match` throws where `switch` would do nothing.
    if arms.iter().filter(|(conditions, _)| conditions.is_none()).count() != 1 {
        return None;
    }
    let mut valued = arms.iter().map(|(_, arm)| *arm).filter(|arm| !matches!(arm, Arm::Throw(_)));
    let head = match valued.next()? {
        Arm::Return(_) => valued.all(|arm| matches!(arm, Arm::Return(_))).then(|| "return ".to_owned())?,
        Arm::Assign(target, _) => {
            let same = tokens(ask, target);
            valued.all(|arm| matches!(arm, Arm::Assign(t, _) if tokens(ask, t) == same)).then_some(())?;
            format!("{} = ", source(target))
        }
        Arm::Throw(_) => return None,
    };
    let eol = if ask.text.contains("\r\n") { "\r\n" } else { "\n" };
    let indent = indent_at(ask.text, statement.start_byte());
    // The arms keep the indentation of the first `case` when that starts a line.
    let first = branches[0].start_byte();
    let own = &ask.text[line_start(ask.text, first)..first];
    let inner = if is_blank(own) && own.len() > indent.len() && own.starts_with(indent) {
        own.to_owned()
    } else {
        format!("{indent}{}", ask.style.unit)
    };
    let mut insert = format!("{head}match {} {{{eol}", source(subject));
    for (conditions, arm) in arms {
        let conditions = conditions.map_or("default".to_owned(), |c| c.join(", "));
        let (Arm::Assign(_, value) | Arm::Return(value) | Arm::Throw(value)) = arm;
        insert += &format!("{inner}{conditions} => {},{eol}", source(value));
    }
    Some(insert + indent + "};")
}

/// A `switch` whose branches all assign the same variable, or all return.
pub(super) fn switch_match(ask: &Ask, out: &mut Vec<Finding>) {
    if !level_allows(ask, 8.0) {
        return;
    }
    walk(ask, &mut |node| {
        if node.kind() == "switch_statement"
            && let Some(insert) = as_match(ask, node)
            && let (Some(keyword), Some(subject)) = (node.child(0), node.child_by_field_name("condition"))
        {
            out.push(Finding {
                producer: "php-switch-match",
                range: keyword.byte_range(),
                reach: node.start_byte()..subject.end_byte(),
                message: "'switch' can be replaced with 'match' expression".into(),
                values: Vec::new(),
                fixes: fixed("Replace 'switch' with 'match'", vec![(node.byte_range(), insert)], node.start_byte()),
            });
        }
        true
    });
}

#[cfg(test)]
mod tests {
    use crate::{IntentionStyle, LanguageId, Syntax};

    /// Of each finding, the text it is on and those after its fixes.
    fn found(producer: &str, level: Option<&str>, php: &str) -> Vec<(String, Vec<String>)> {
        thread_local!(static SYNTAX: Syntax = Syntax::new());
        let text = format!("<?php\n{php}");
        let style = IntentionStyle { unit: "    ".into(), php_level: level.map(str::to_owned), ..Default::default() };
        let found = SYNTAX.with(|s| s.inspections(&LanguageId::new("php"), &text, &style, |r| r.producer == producer));
        let after = |fix: &crate::Intention| {
            let mut out = text.clone();
            let (range, insert) = &fix.edits[0];
            out.replace_range(range.clone(), insert);
            out["<?php\n".len()..].to_owned()
        };
        found.iter().map(|f| (text[f.range.clone()].to_owned(), f.fixes.iter().map(after).collect())).collect()
    }

    #[test]
    fn a_void_function_returns_no_value() {
        let fixes = |php: &str| found("php-void-return-value", None, php);
        let setter = "final class Model\n{\n    public function set(?string $a): void\n    {\n        $this->a = $a;\n        return $this;\n    }\n}";
        assert_eq!(
            fixes(setter),
            [("$this".to_owned(), vec![setter.replace("void", "Model"), setter.replace("return $this;", "return;")])]
        );
        for (value, ty) in [
            ("new \\App\\Foo(1)", "\\App\\Foo"),
            ("'x'", "string"),
            ("1", "int"),
            ("1.5", "float"),
            ("[1]", "array"),
            ("(integer) $a", "int"),
            ("$a . 'b'", "string"),
            ("$a === 1", "bool"),
            ("$a && $b", "bool"),
            ("$a <=> $b", "int"),
            ("!$a", "bool"),
        ] {
            let php = format!("function f(): VOID {{ return {value}; }}");
            let found = fixes(&php);
            assert_eq!(found[0].0, value);
            assert_eq!(found[0].1, [php.replace("VOID", ty), "function f(): VOID { return; }".to_owned()]);
        }
        for unknown in [
            "function f(): void { return $x; }",
            "function f(): void { return null; }",
            "trait T { function f(): void { return $this; } }",
            "class A { function f() { return new class { function g(): void { return $this; } }; } }",
            "$f = function () use ($x): void { return $x; };",
        ] {
            assert_eq!(fixes(unknown).len(), 1, "{unknown}");
            assert_eq!(fixes(unknown)[0].1.len(), 1, "{unknown}");
        }
        for kept in [
            "function f(): void { $g = function (): int { return 1; }; $h = fn() => 2; return; }",
            "function f(): ?int { return 1; }",
            "function f() { return 1; }",
        ] {
            assert!(fixes(kept).is_empty(), "{kept}");
        }
        assert_eq!(fixes("function f(): int { $g = function (): void { return 1; }; return 2; }").len(), 1);
    }

    #[test]
    fn a_switch_of_values_is_a_match() {
        let switched = |php: &str| found("php-switch-match", None, php).pop().map(|f| f.1[0].clone());
        let assigned = "function f($x) {\n  switch ($x) {\n        case 1:\n            $r = 'a';\n            break;\n        case 2:\n        case 3:\n            $r = strtoupper($x);\n            break;\n        default:\n            $r = null;\n  }\n    return $r;\n}";
        let matched = "function f($x) {\n  $r = match ($x) {\n        1 => 'a',\n        2, 3 => strtoupper($x),\n        default => null,\n  };\n    return $r;\n}";
        assert_eq!(switched(assigned).as_deref(), Some(matched));
        let crlf = |t: &str| t.replace('\n', "\r\n");
        assert_eq!(switched(&crlf(assigned)), Some(crlf(matched)));
        for (before, after) in [
            (
                "switch ($t) { default: throw new \\LogicException(); case 'a': return 1; case 'b': return 2; }",
                "return match ($t) {\n    default => throw new \\LogicException(),\n    'a' => 1,\n    'b' => 2,\n};",
            ),
            (
                "switch (true) { case $a > 1: $this->v = 1; break; default: $this->v=2; }",
                "$this->v = match (true) {\n    $a > 1 => 1,\n    default => 2,\n};",
            ),
            (
                "switch ($x) { case 1: default: return 1; case 2; return 2; }",
                "return match ($x) {\n    default => 1,\n    2 => 2,\n};",
            ),
        ] {
            assert_eq!(switched(before).as_deref(), Some(after), "{before}");
        }
        for kept in [
            "switch ($x) { case 1: $r = 1; break; }",
            "switch ($x) { case 1: $r = 1; break; default: $s = 2; }",
            "switch ($x) { case 1: $r = 1; break; default: return 2; }",
            "switch ($x) { case 1: $r = 1; case 2: $r = 2; break; default: $r = 3; }",
            "switch ($x) { case 1: f(); $r = 1; break; default: $r = 3; }",
            "switch ($x) { case 1: $r = 1; break 2; default: $r = 3; }",
            "switch ($x) { case 1: $r .= 'a'; break; default: $r .= 'b'; }",
            "switch ($x) { case 1: return; default: return 2; }",
            "switch ($x) { default: throw new E(); }",
            "switch ($x) { case 1: $r = 1; break; // one\n default: $r = 3; }",
            "switch ($x): case 1: $r = 1; break; default: $r = 2; endswitch;",
            "switch ($x) { default: $r = 1; break; case 2: }",
            "switch ($x) { }",
        ] {
            assert_eq!(switched(kept), None, "{kept}");
        }
        let both = "switch ($x) { case 1: return 1; default: return 2; }";
        assert!(found("php-switch-match", Some("7.4"), both).is_empty());
        assert_eq!(found("php-switch-match", Some("8.0"), both)[0].0, "switch");
    }
}
