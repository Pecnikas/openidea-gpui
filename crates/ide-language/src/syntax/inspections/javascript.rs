//! WebStorm's inspections for JavaScript and TypeScript that rewrite code into a shorter form of the same.

use super::{Finding, fixed};
use crate::syntax::intentions::Ask;
use crate::syntax::intentions::javascript::{
    any, children, content, each_script, is_comment, range, without_parentheses,
};
use crate::syntax::rewrites::ancestors;
use std::ops::Range;
use tree_sitter::Node;

/// Longer chains stay as they are.
const MAX_OPERANDS: usize = 50;
const MAX_DEPTH: usize = 20;

struct Found {
    range: Range<usize>,
    fix: String,
    edit: (Range<usize>, String),
    caret: usize,
}

/// Goes through every node of the scripts in the file.
fn each(ask: &Ask, out: &mut Vec<Finding>, producer: &'static str, message: &'static str, at: At) {
    each_script(ask, &mut |root, text, base| {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            stack.extend(children(node));
            let Some(Found { range, fix, edit, caret }) = at(node, text) else { continue };
            let edits = vec![(edit.0.start + base..edit.0.end + base, edit.1)];
            let range = range.start + base..range.end + base;
            out.push(Finding {
                producer,
                reach: range.clone(),
                range,
                message: message.into(),
                values: Vec::new(),
                fixes: fixed(fix, edits, caret + base),
            });
        }
    });
}

type At = fn(Node, &str) -> Option<Found>;

fn has_comment(node: Node) -> bool {
    any(node, is_comment)
}

/// `{foo: foo}` is `{foo}`, in an object and in a destructuring pattern.
pub(super) fn shorthand_property(ask: &Ask, out: &mut Vec<Finding>) {
    each(ask, out, "js-shorthand-object-property", "Property can be replaced with shorthand", |node, text| {
        let literal = node.kind() == "pair";
        if !literal && node.kind() != "pair_pattern" {
            return None;
        }
        if node.parent()?.has_error() || has_comment(node) {
            return None;
        }
        let (key, value) = (node.child_by_field_name("key")?, node.child_by_field_name("value")?);
        let name = if value.kind() == "assignment_pattern" { value.child_by_field_name("left")? } else { value };
        let same = key.kind() == "property_identifier"
            && name.kind() == "identifier"
            && text[key.byte_range()] == text[name.byte_range()];
        // `{__proto__: value}` sets the prototype, `{__proto__}` makes a property of that name.
        if !same || (literal && &text[key.byte_range()] == "__proto__") {
            return None;
        }
        Some(Found {
            range: range(node),
            fix: "Replace with shorthand property".into(),
            edit: (key.end_byte()..name.end_byte(), String::new()),
            caret: key.end_byte(),
        })
    });
}

/// A variable or a chain of plain properties: `x`, `a.b.c`, `this.#x`.
fn is_plain_target(node: Node) -> bool {
    if node.kind() != "member_expression" {
        return node.kind() == "identifier";
    }
    let (Some(object), Some(property)) = (node.child_by_field_name("object"), node.child_by_field_name("property"))
    else {
        return false;
    };
    node.child_count() == 3
        && node.child(1).is_some_and(|dot| dot.kind() == ".")
        && matches!(property.kind(), "property_identifier" | "private_property_identifier")
        && (matches!(object.kind(), "this" | "super") || is_plain_target(object))
}

fn compact(node: Node, text: &str) -> String {
    text[node.byte_range()].split_whitespace().collect()
}

/// Whether `value` writes to `target` or to something `target` is a property of.
fn reassigns(value: Node, target: Node, text: &str) -> bool {
    let mut paths = Vec::new();
    let mut at = Some(target);
    while let Some(node) = at.filter(|n| matches!(n.kind(), "member_expression" | "identifier")) {
        paths.push(compact(node, text));
        at = node.child_by_field_name("object");
    }
    let writes = |to: Node| {
        any(to, |n| {
            matches!(n.kind(), "identifier" | "shorthand_property_identifier_pattern" | "member_expression")
                && (n == to || !matches!(to.kind(), "identifier" | "member_expression"))
                && paths.contains(&compact(n, text))
        })
    };
    any(value, |n| {
        let to = match n.kind() {
            "assignment_expression" | "augmented_assignment_expression" => n.child_by_field_name("left"),
            "update_expression" => n.child_by_field_name("argument"),
            "unary_expression" if n.child(0).is_some_and(|o| o.kind() == "delete") => n.child_by_field_name("argument"),
            _ => None,
        };
        to.is_some_and(|to| writes(without_parentheses(to)))
    })
}

/// `x = x + 1` is `x += 1`.
pub(super) fn operator_assignment(ask: &Ask, out: &mut Vec<Finding>) {
    let message = "Assignment can be replaced with operator assignment";
    each(ask, out, "js-operator-assignment", message, |node, text| {
        if node.kind() != "assignment_expression" || node.has_error() || has_comment(node) {
            return None;
        }
        let equals = children(node).into_iter().find(|n| n.kind() == "=")?;
        let (target, value) = (node.child_by_field_name("left")?, node.child_by_field_name("right")?);
        if !is_plain_target(target) || value.kind() != "binary_expression" {
            return None;
        }
        let operator = value.child_by_field_name("operator")?;
        let (first, second) = (value.child_by_field_name("left")?, value.child_by_field_name("right")?);
        let symbol = operator.kind();
        if !matches!(symbol, "+" | "-" | "*" | "/" | "%" | "**" | "<<" | ">>" | ">>>" | "&" | "|" | "^") {
            return None;
        }
        let first = without_parentheses(first);
        let same = is_plain_target(first) && compact(first, text) == compact(target, text);
        if !same || reassigns(value, target, text) {
            return None;
        }
        // A line break or alignment behind the operator stays.
        let space = &text[operator.end_byte()..second.start_byte()];
        Some(Found {
            range: range(node),
            fix: format!("Replace '=' with '{symbol}='"),
            edit: (equals.start_byte()..second.start_byte(), format!("{symbol}={space}")),
            caret: equals.start_byte() + symbol.len() + 1,
        })
    });
}

/// `(x) => { return x; }` is `(x) => x`.
pub(super) fn arrow_function_braces(ask: &Ask, out: &mut Vec<Finding>) {
    let message = "Redundant braces around arrow function body";
    each(ask, out, "js-arrow-function-braces", message, |node, text| {
        if node.kind() != "arrow_function" || node.has_error() {
            return None;
        }
        let body = node.child_by_field_name("body").filter(|b| b.kind() == "statement_block")?;
        let arrow = children(node).into_iter().rfind(|n| n.kind() == "=>")?;
        if !text[arrow.end_byte()..body.start_byte()].trim().is_empty() || has_comment(body) {
            return None;
        }
        let statements: Vec<Node> = children(body).into_iter().filter(Node::is_named).collect();
        let [statement] = statements[..] else { return None };
        if statement.kind() != "return_statement" {
            return None;
        }
        let value = content(statement)?;
        // After `}` a line break ends the statement; after an expression these would go on with it.
        let next = text[node.end_byte()..].trim_start();
        if next.starts_with(['(', '[', '`', '+', '-', '/', '*', '.', '?']) {
            return None;
        }
        let expression = &text[range(value)];
        let parentheses = matches!(value.kind(), "object" | "sequence_expression") || expression.starts_with('{');
        let insert = if parentheses { format!("({expression})") } else { expression.to_owned() };
        Some(Found {
            range: range(node),
            fix: "Remove braces around arrow function body".into(),
            edit: (body.byte_range(), insert),
            caret: body.start_byte(),
        })
    });
}

fn is_plus(node: Node) -> bool {
    node.kind() == "binary_expression" && node.child_by_field_name("operator").is_some_and(|o| o.kind() == "+")
}

fn is_deep(node: Node, left: usize) -> bool {
    left == 0 || children(node).into_iter().any(|n| is_deep(n, left - 1))
}

/// The source of the string `raw` (with its quotes) between backticks; `None` where a template can't have it.
fn template_text(raw: &str) -> Option<String> {
    let quote = raw.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let body = raw.get(1..)?.strip_suffix(quote)?;
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' => out.push_str("\\`"),
            '$' if chars.peek() == Some(&'{') => out.push_str("\\$"),
            '\\' => {
                let next = chars.next()?;
                // Octal escapes and `\8` are errors in a template.
                if matches!(next, '1'..='9') || (next == '0' && chars.peek().is_some_and(char::is_ascii_digit)) {
                    return None;
                }
                if next != quote {
                    out.push('\\');
                }
                out.push(next);
            }
            _ => out.push(c),
        }
    }
    Some(out)
}

/// `"a: " + b` is `` `a: ${b}` ``.
pub(super) fn string_concatenation(ask: &Ask, out: &mut Vec<Finding>) {
    let message = "String concatenation is used instead of template literal";
    each(ask, out, "js-string-concatenation-template", message, |node, text| {
        let inner = node.parent().is_some_and(|p| is_plus(p) && p.child_by_field_name("left") == Some(node));
        // `"a" + b +` is still being typed.
        let last = ancestors(node).take_while(|n| n.end_byte() == node.end_byte());
        let unfinished = last.filter_map(|n| n.next_sibling()).any(|n| n.is_error());
        if !is_plus(node) || inner || unfinished || node.has_error() {
            return None;
        }
        let mut operands = Vec::new();
        let mut first = node;
        while is_plus(first) {
            operands.push(first.child_by_field_name("right")?);
            first = first.child_by_field_name("left")?;
            if operands.len() >= MAX_OPERANDS {
                return None;
            }
        }
        operands.push(first);
        operands.reverse();
        let constant = |n: &Node| matches!(n.kind(), "string" | "number" | "true" | "false" | "null");
        if first.kind() != "string" || operands.iter().all(constant) || has_comment(node) {
            return None;
        }
        if operands.iter().any(|n| is_deep(*n, MAX_DEPTH)) {
            return None;
        }
        let mut insert = String::from("`");
        for operand in operands {
            let source = &text[range(operand)];
            if operand.kind() == "string" {
                let part = template_text(source)?;
                // `"$" + "{"` is no substitution.
                if insert.ends_with('$') && part.starts_with('{') {
                    insert.push('\\');
                }
                insert += &part;
            } else {
                insert += &format!("${{{source}}}");
            }
        }
        insert.push('`');
        let caret = node.start_byte() + insert.len();
        Some(Found {
            range: range(node),
            fix: "Replace with template string".into(),
            edit: (range(node), insert),
            caret,
        })
    });
}

#[cfg(test)]
mod tests {
    use super::super::testing::{check, fixes};

    fn one(producer: &str, text: &str) -> Option<String> {
        let mut found = check("typescript", producer, text);
        assert!(found.len() < 2, "{found:?}");
        found.pop().and_then(|(_, _, after)| after)
    }

    #[test]
    fn a_property_named_like_its_variable_is_shorthand() {
        let one = |text: &str| one("js-shorthand-object-property", text);
        assert_eq!(one("f({ foo: foo, b: c });").unwrap(), "f({ foo|, b: c });");
        assert_eq!(one("const { foo : foo = 1 } = o;").unwrap(), "const { foo| = 1 } = o;");
        assert_eq!(one("({ foo: foo } = o);").unwrap(), "({ foo| } = o);");
        for kept in [
            "f({ foo: bar });",
            "f({ foo });",
            "f({ 'foo': foo });",
            "f({ [foo]: foo });",
            "f({ foo: /* why */ foo });",
            "f({ foo: foo() });",
            "f({ foo: this.foo });",
            "f({ foo: foo, b: });",
            "f({ __proto__: __proto__ });",
        ] {
            assert_eq!(one(kept), None, "{kept}");
        }
        assert_eq!(one("const { __proto__: __proto__ } = o;").unwrap(), "const { __proto__| } = o;");
    }

    #[test]
    fn an_assignment_that_repeats_its_target_takes_the_operator() {
        let one = |text: &str| one("js-operator-assignment", text);
        assert_eq!(one("x = x + 1;").unwrap(), "x +=| 1;");
        assert_eq!(one("obj.count = (obj . count) * (a + 1);").unwrap(), "obj.count *=| (a + 1);");
        assert_eq!(one("this.#n = this.#n >>>\n  2;").unwrap(), "this.#n >>>=|\n  2;");
        assert_eq!(one("x = x ** y;").unwrap(), "x **=| y;");
        for kept in [
            "x = 1 + x;",
            "x = x - a - b;",
            "x = x && y;",
            "x = x ?? y;",
            "x = x > 1;",
            "a[i] = a[i] + 1;",
            "f().x = f().x + 1;",
            "a?.b.c = a?.b.c + 1;",
            "x = x + (x = 2);",
            "x = x + x++;",
            "o.x = o.x + (o = p).x;",
            "o.x = o.x + ([o] = [p]).length;",
            "x = x /* c */ + 1;",
            "x = x + ;",
        ] {
            assert_eq!(one(kept), None, "{kept}");
        }
        assert_eq!(one("x = x + (o.x = 2);").unwrap(), "x +=| (o.x = 2);");
        let title = |text| {
            let style = crate::IntentionStyle::default();
            let on = |r: &super::super::Rule| r.producer == "js-operator-assignment";
            crate::Syntax::new().inspections(&ide_core::LanguageId::new("javascript"), text, &style, on)
        };
        assert_eq!(title("x = x % 2")[0].fixes[0].title, "Replace '=' with '%='");
    }

    #[test]
    fn a_body_that_only_returns_needs_no_braces() {
        let one = |text: &str| one("js-arrow-function-braces", text);
        assert_eq!(one("const f = (x) => { return x + 1; };").unwrap(), "const f = (x) => |x + 1;");
        assert_eq!(one("f(x => {\n  return { a: x };\n});").unwrap(), "f(x => |({ a: x }));");
        assert_eq!(one("f(() => { return a, b });").unwrap(), "f(() => |(a, b));");
        for kept in [
            "f(() => { return; });",
            "f(() => { a(); return b; });",
            "f(() => { /* c */ return b; });",
            "f(() => { return b; // c\n });",
            "f(() => /* c */ { return b; });",
            "f(() => { return b });".replace("b }", "b +}").as_str(),
            "const f = () => { return a }\n(b)",
            "const f = () => { return a }\n[0].x()",
            "f(() => x);",
        ] {
            assert_eq!(one(kept), None, "{kept}");
        }
        let nested = "f(() => { return () => { return 1; }; });";
        assert_eq!(
            fixes("typescript", "js-arrow-function-braces", nested),
            ["f(() => () => { return 1; });", "f(() => { return () => 1; });"]
        );
    }

    #[test]
    fn a_string_joined_with_values_is_a_template() {
        let one = |text: &str| one("js-string-concatenation-template", text);
        assert_eq!(one("s = \"result: \" + a + '.';").unwrap(), "s = `result: ${a}.`|;");
        assert_eq!(one(r#"s = "`${" + a + "\"\n";"#).unwrap(), r#"s = `\`\${${a}"\n`|;"#);
        assert_eq!(one("s = '$' + '{' + a;").unwrap(), "s = `$\\{${a}`|;");
        assert_eq!(one("s = 'a' + (b + 1) + f({ c });").unwrap(), "s = `a${(b + 1)}${f({ c })}`|;");
        for kept in [
            "s = 'a' + 'b' + 1;",
            "s = a + 'b';",
            "s = 'a' - b;",
            "s = 'a' /* c */ + b;",
            r"s = '\1' + b;",
            "s = 'a' + b +;",
        ] {
            assert_eq!(one(kept), None, "{kept}");
        }
        assert!(one(&format!("s = 'a'{};", " + b".repeat(49))).is_some());
        assert_eq!(one(&format!("s = 'a'{};", " + b".repeat(50))), None);
    }

    #[test]
    fn scripts_of_components_are_inspected_in_place() {
        let vue = "<template><p/></template>\n<script setup lang=\"ts\">\nlet é = { a: a };\n</script>\n";
        let found = check("vue", "js-shorthand-object-property", vue);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, "a: a");
        assert_eq!(found[0].2.as_deref().unwrap(), vue.replace("a: a", "a|"));
    }
}
