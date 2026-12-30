//! PhpStorm's inspections for PHP that need no types.

use super::{Finding, fixed};
use crate::syntax::intentions::Ask;
use crate::syntax::python_intentions::{indent_at, line_end, line_start};
use crate::syntax::rewrites::{all_children, ancestors, child_of_kind, children, is_blank};
use crate::syntax::{php_quotes, php_rewrites};
use std::ops::Range;
use tree_sitter::Node;

/// Goes through every node of the file; what is in one `visit` returns false for is skipped.
pub(super) fn walk<'t>(ask: &Ask<'t>, visit: &mut dyn FnMut(Node<'t>) -> bool) {
    let mut stack: Vec<Node> = ask.tree.map(|t| t.root_node()).into_iter().collect();
    while let Some(node) = stack.pop() {
        if visit(node) {
            stack.extend(all_children(node));
        }
    }
}

pub(in crate::syntax) fn has_comment(node: Node) -> bool {
    node.kind() == "comment" || all_children(node).into_iter().any(has_comment)
}

fn is_keyword(node: Node, word: &str) -> bool {
    !node.is_named() && node.kind().eq_ignore_ascii_case(word)
}

/// The statements right in a `{…}`.
fn statements(block: Node) -> Vec<Node> {
    children(block).into_iter().filter(Node::is_named).collect()
}

/// `return;` at the end of a function and `continue;` at the end of a loop.
pub(super) fn unnecessary_stop(ask: &Ask, out: &mut Vec<Finding>) {
    walk(ask, &mut |node| {
        let bare = matches!(node.kind(), "return_statement" | "continue_statement") && {
            let parts = all_children(node);
            parts.len() == 2 && parts[1].kind() == ";"
        };
        if bare && let Some(message) = ends_scope(node) {
            let gone = without_line(ask.text, node.byte_range());
            let caret = gone.start;
            let fixes = fixed("Remove", vec![(gone, String::new())], caret);
            out.push(Finding {
                producer: "php-unnecessary-stop-statement",
                range: node.byte_range(),
                reach: node.byte_range(),
                message: message.into(),
                values: Vec::new(),
                fixes,
            });
        }
        true
    });
}

/// What `stop` ends anyway, as the message about it; `None` when it does something there.
fn ends_scope(stop: Node) -> Option<&'static str> {
    let body = stop.parent()?;
    let returns = stop.kind() == "return_statement";
    let (owner, last) = match body.kind() {
        "compound_statement" => (body.parent()?, statements(body).pop()?),
        "colon_block" if !returns => (body.parent()?, statements(body).pop()?),
        // `for (…): … endfor;` has its statements itself.
        "for_statement" if !returns && child_of_kind(body, "endfor").is_some() => {
            (body, children(body).into_iter().take_while(|n| n.kind() != "endfor").last()?)
        }
        _ => return None,
    };
    if last != stop || owner.has_error() {
        return None;
    }
    match (returns, owner.kind()) {
        (true, "function_definition") => {
            Some("'return' is unnecessary because it is the last statement in the function")
        }
        (true, "method_declaration") => Some("'return' is unnecessary because it is the last statement in the method"),
        (false, "while_statement" | "for_statement" | "foreach_statement" | "do_statement") => {
            Some("'continue' is unnecessary because it is the last statement in the loop")
        }
        _ => None,
    }
}

/// The bytes that go with a statement: its lines when nothing else is on them, else the blanks to what stays.
fn without_line(text: &str, statement: Range<usize>) -> Range<usize> {
    let (start, end) = (line_start(text, statement.start), line_end(text, statement.end));
    let (before, after) = (&text[start..statement.start], text[statement.end..end].trim_end_matches('\r'));
    match (is_blank(before), is_blank(after)) {
        (true, true) => start..(end + 1).min(text.len()),
        (false, true) => start + before.trim_end_matches([' ', '\t']).len()..statement.end,
        _ => statement.start..statement.end + after.len() - after.trim_start_matches([' ', '\t']).len(),
    }
}

/// `array(1, 2)` for `[1, 2]`; only the outermost, whose fix converts those in it.
pub(super) fn traditional_array(ask: &Ask, out: &mut Vec<Finding>) {
    walk(ask, &mut |node| {
        if php_rewrites::traditional_array(node).is_none() {
            return true;
        }
        let edits = php_rewrites::short_array_edits(node, ask.text);
        out.push(Finding {
            producer: "php-traditional-array-literal",
            range: node.byte_range(),
            reach: node.byte_range(),
            message: "Traditional syntax array literal detected".into(),
            values: Vec::new(),
            fixes: fixed("Convert to short array syntax", edits, node.start_byte()),
        });
        false
    });
}

/// `"text"` without variables, escapes or a `'` in it.
pub(super) fn unnecessary_double_quotes(ask: &Ask, out: &mut Vec<Finding>) {
    walk(ask, &mut |node| {
        if node.kind() != "encapsed_string" || node.has_error() {
            return true;
        }
        let source = &ask.text[node.byte_range()];
        if source.contains(['\\', '\'']) {
            return true;
        }
        if let Some(edits) = php_quotes::swap(node, ask.text) {
            out.push(Finding {
                producer: "php-unnecessary-double-quotes",
                range: node.byte_range(),
                reach: node.byte_range(),
                message: "Double quotes are unnecessary".into(),
                values: Vec::new(),
                fixes: fixed("Replace unnecessary double quotes", edits, node.start_byte()),
            });
        }
        true
    });
}

/// The variable and the properties and constant indexes behind it, from the outside in.
fn access_chain<'a>(mut node: Node, text: &'a str) -> Option<Vec<(bool, &'a str)>> {
    let mut steps = Vec::new();
    loop {
        let parts = children(node);
        let key = |n: Node| &text[n.byte_range()];
        match (node.kind(), &parts[..]) {
            ("variable_name", _) => {
                steps.push((false, key(node)));
                steps.reverse();
                return Some(steps);
            }
            ("member_access_expression", [base, arrow, name]) if arrow.kind() == "->" && name.kind() == "name" => {
                steps.push((false, key(*name)));
                node = *base;
            }
            ("subscript_expression", [base, open, index, _]) if open.kind() == "[" => {
                let constant = match index.kind() {
                    "string" | "integer" | "float" | "variable_name" => true,
                    "encapsed_string" => children(*index)
                        .iter()
                        .all(|n| !n.is_named() || matches!(n.kind(), "string_content" | "escape_sequence")),
                    _ => false,
                };
                if !constant {
                    return None;
                }
                steps.push((true, key(*index)));
                node = *base;
            }
            _ => return None,
        }
    }
}

/// What the only argument of an `isset(…)` reads.
fn isset_chain<'a>(call: Node, text: &'a str) -> Option<Vec<(bool, &'a str)>> {
    let name = call.child_by_field_name("function").filter(|_| call.kind() == "function_call_expression")?;
    if !text[name.byte_range()].eq_ignore_ascii_case("isset") {
        return None;
    }
    let [argument] = statements(call.child_by_field_name("arguments")?)[..] else { return None };
    let [value] = children(argument)[..] else { return None };
    access_chain(value, text)
}

fn is_and(node: Node) -> bool {
    node.kind() == "binary_expression" && node.child_by_field_name("operator").is_some_and(|o| o.kind() == "&&")
}

/// `isset($a['b']) && isset($a['b']['c'])`: the second asks the first as well.
pub(super) fn nested_isset(ask: &Ask, out: &mut Vec<Finding>) {
    walk(ask, &mut |node| {
        let inner = node.parent().is_some_and(|p| is_and(p) && p.child_by_field_name("left") == Some(node));
        if !is_and(node) || inner {
            return true;
        }
        let statement = ancestors(node).find(|n| n.kind().ends_with("_statement"));
        if statement.unwrap_or_else(|| ancestors(node).last().unwrap_or(node)).has_error() {
            return true;
        }
        let mut operands = Vec::new();
        let mut first = node;
        while is_and(first) {
            operands.extend(first.child_by_field_name("right"));
            let Some(left) = first.child_by_field_name("left") else { return true };
            first = left;
        }
        operands.push(first);
        operands.reverse();
        let chains: Vec<_> = operands.iter().map(|o| isset_chain(*o, ask.text)).collect();
        let mut seen = Vec::new();
        for (pair, nodes) in chains.windows(2).zip(operands.windows(2)) {
            let [Some(a), Some(b)] = pair else { continue };
            let (call, gone) = if a.len() < b.len() && b.starts_with(a) {
                (nodes[0], nodes[0].start_byte()..nodes[1].start_byte())
            } else if b.len() < a.len() && a.starts_with(b) {
                (nodes[1], nodes[0].end_byte()..nodes[1].end_byte())
            } else {
                continue;
            };
            if seen.contains(&call.id()) {
                continue;
            }
            seen.push(call.id());
            let caret = gone.start;
            out.push(Finding {
                producer: "php-isset-nested-access",
                range: call.byte_range(),
                reach: call.byte_range(),
                message: "'isset' can check nested access directly".into(),
                values: Vec::new(),
                fixes: fixed("Delete redundant isset calls", vec![(gone, String::new())], caret),
            });
        }
        true
    });
}

/// Whether `$target[] = …` appends to `node`.
fn takes_append(node: Node) -> bool {
    let parts = children(node);
    match (node.kind(), &parts[..]) {
        ("variable_name", _) => true,
        ("subscript_expression", [base, open, _, _]) => open.kind() == "[" && takes_append(*base),
        ("member_access_expression", [base, arrow, ..]) => arrow.kind() == "->" && takes_append(*base),
        ("scoped_property_access_expression", [scope, _, name]) => {
            matches!(scope.kind(), "name" | "qualified_name" | "relative_scope" | "variable_name")
                && name.kind() == "variable_name"
        }
        _ => false,
    }
}

/// `array_push($a, $b);` is `$a[] = $b;`.
pub(super) fn array_push(ask: &Ask, out: &mut Vec<Finding>) {
    let found = |call: Node| {
        let text = |n: Node| &ask.text[n.byte_range()];
        let name = call.child_by_field_name("function").filter(|_| call.kind() == "function_call_expression")?;
        if !text(name).trim_start_matches('\\').eq_ignore_ascii_case("array_push") || call.has_error() {
            return None;
        }
        // Only a statement of its own: the call's value is the new length.
        let statement = call.parent().filter(|p| p.kind() == "expression_statement")?;
        if children(statement).len() != 2 || has_comment(call) {
            return None;
        }
        let [array, value] = statements(call.child_by_field_name("arguments")?)[..] else { return None };
        let only = |argument: Node<'_>| {
            let [value] = all_children(argument)[..] else { return None };
            (!matches!(value.kind(), "variadic_unpacking" | "argument_placeholder")).then(|| value.byte_range())
        };
        let (target, added) = (only(array)?, only(value)?);
        if !takes_append(array.child(0)?) {
            return None;
        }
        // `and`, `or` and `xor` bind looser than `=`.
        let value = value.child(0)?;
        let operator = value.child_by_field_name("operator").filter(|_| value.kind() == "binary_expression");
        if operator.is_some_and(|o| ["and", "or", "xor"].iter().any(|w| is_keyword(o, w))) {
            return None;
        }
        Some(format!("{}[] = {}", &ask.text[target], &ask.text[added]))
    };
    walk(ask, &mut |node| {
        if let Some(insert) = found(node) {
            let caret = node.start_byte() + insert.len();
            out.push(Finding {
                producer: "php-array-push-single-element",
                range: node.byte_range(),
                reach: node.byte_range(),
                message: "Only one element in 'array_push'".into(),
                values: Vec::new(),
                fixes: fixed("Replace with array append", vec![(node.byte_range(), insert)], caret),
            });
        }
        true
    });
}

/// Whether control never gets behind `body`, by a `return` with a value or a `throw` right at its end.
fn always_leaves(body: Node) -> bool {
    let last = if body.kind() == "compound_statement" { statements(body).pop() } else { Some(body) };
    last.is_some_and(|last| {
        let parts = statements(last);
        let closed = children(last).last().is_some_and(|n| n.kind() == ";");
        closed
            && match last.kind() {
                "return_statement" => !parts.is_empty(),
                "expression_statement" => parts.first().is_some_and(|n| n.kind() == "throw_expression"),
                _ => false,
            }
    })
}

/// The edit that puts the body of the `else` behind what ends at `end`, and where the caret goes.
fn without_else(text: &str, end: usize, keyword: Node, body: Node) -> ((Range<usize>, String), usize) {
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let base = indent_at(text, keyword.start_byte());
    let gap = &text[end..keyword.start_byte()];
    let block = body.kind() == "compound_statement";
    let whole = if block { body.start_byte() + 1..body.end_byte() - 1 } else { body.byte_range() };
    let source = &text[whole.clone()];
    if source.trim().is_empty() {
        return ((end..body.end_byte(), String::new()), end);
    }
    let first = whole.start + source.len() - source.trim_start().len();
    let last = whole.start + source.trim_end().len();
    // The lines of the body whose indentation is not text; the first one gets its place from `separator`.
    let lines: Vec<usize> =
        php_rewrites::continuation_lines(body, text).into_iter().filter(|at| first < *at && *at < last).collect();
    let indent = |at: usize| indent_at(text, at).len();
    let opened = !block || !text[whole.start..first].contains('\n');
    let old = if block {
        lines.iter().map(|at| indent(*at)).chain((!opened).then(|| indent(first))).min().unwrap_or(0)
    } else {
        indent(first)
    };
    let mut moved = String::new();
    let mut at = first;
    for line in lines {
        moved += &text[at..line];
        let old = old.min(indent(line));
        moved += base;
        at = line + old;
    }
    moved += &text[at..last];
    let split = if block { source.contains('\n') } else { text[keyword.end_byte()..first].contains('\n') };
    let separator = match () {
        _ if gap.contains('\n') => gap.to_owned(),
        _ if split => format!("{eol}{base}"),
        _ => " ".to_owned(),
    };
    let caret = end + separator.len();
    ((end..body.end_byte(), separator + &moved), caret)
}

/// An `else` behind branches that all return or throw.
pub(super) fn unnecessary_else(ask: &Ask, out: &mut Vec<Finding>) {
    let found = |node: Node| {
        // In `while ($a) if ($b) return 1; else f();` the body would leave the loop.
        let list = node.parent().is_some_and(|p| {
            matches!(
                p.kind(),
                "program" | "compound_statement" | "colon_block" | "case_statement" | "default_statement"
            )
        });
        if node.kind() != "if_statement" || !list || node.has_error() {
            return None;
        }
        let parts = all_children(node);
        let otherwise = *parts.last().filter(|n| n.kind() == "else_clause")?;
        // A comment in front of the `else` or behind it is about the `else`.
        let previous = parts[parts.len() - 2];
        let [keyword, body] = all_children(otherwise)[..] else { return None };
        if previous.kind() == "comment" || body.kind() == "colon_block" {
            return None;
        }
        let mut branches = vec![node.child_by_field_name("body")?];
        for clause in parts.iter().filter(|n| n.kind() == "else_if_clause") {
            branches.push(clause.child_by_field_name("body")?);
        }
        if !branches.into_iter().all(always_leaves) {
            return None;
        }
        let fixes = if has_comment(body) {
            Vec::new()
        } else {
            let (edit, caret) = without_else(ask.text, previous.end_byte(), keyword, body);
            fixed("Remove else", vec![edit], caret)
        };
        Some(Finding {
            producer: "php-unnecessary-else-branch",
            range: keyword.byte_range(),
            reach: keyword.byte_range(),
            message: "Unnecessary 'else'".into(),
            values: Vec::new(),
            fixes,
        })
    };
    walk(ask, &mut |node| {
        out.extend(found(node));
        true
    });
}

#[cfg(test)]
mod tests {
    use super::super::testing::check;

    /// The texts after each fix, with the caret; `php` is the code behind `<?php `.
    fn fixed(producer: &str, php: &str) -> Vec<String> {
        let found = check("php", producer, &format!("<?php {php}"));
        found.into_iter().map(|(_, _, after)| after.map_or("no fix".into(), |a| a["<?php ".len()..].into())).collect()
    }

    fn rewrites(producer: &str, cases: &[(&str, &str)]) {
        for (before, after) in cases {
            assert_eq!(fixed(producer, before), [*after], "{before}");
            let crlf = |t: &str| t.replace('\n', "\r\n");
            assert_eq!(fixed(producer, &crlf(before)), [crlf(after)], "with CRLF: {before}");
        }
    }

    fn keeps(producer: &str, cases: &[&str]) {
        for php in cases {
            assert_eq!(fixed(producer, php), [""; 0], "{php}");
        }
    }

    #[test]
    fn a_stop_at_the_end_is_unnecessary() {
        let producer = "php-unnecessary-stop-statement";
        rewrites(
            producer,
            &[
                ("function f() {\n  return;\n}\n", "function f() {\n|}\n"),
                ("class A { function m(): void { return; } }", "class A { function m(): void { |} }"),
                ("function f() {return;}", "function f() {|}"),
                ("function f() { x(); return; }", "function f() { x(); |}"),
                ("function f() {\n  x(); return;\n}\n", "function f() {\n  x();|\n}\n"),
                ("function f() {\n  return; // done\n}\n", "function f() {\n  |// done\n}\n"),
                ("function f() {\n  return;\n  // done\n}\n", "function f() {\n|  // done\n}\n"),
                ("function f() {\n  return\n  ;\n}\n", "function f() {\n|}\n"),
                ("while ($a) { CONTINUE; }", "while ($a) { |}"),
                ("do {\n  continue;\n} while ($a);\n", "do {\n|} while ($a);\n"),
                ("while ($a):\n  continue;\nendwhile;\n", "while ($a):\n|endwhile;\n"),
                ("foreach ($a as $b): x(); continue; endforeach;", "foreach ($a as $b): x(); |endforeach;"),
                ("for (;;): x(); continue; endfor;", "for (;;): x(); |endfor;"),
            ],
        );
        keeps(
            producer,
            &[
                "function f() { return null; }",
                "function f() { return; echo 1; }",
                "function f() { return; ; }",
                "function f() { if ($a) { return; } }",
                "function f() { switch ($x) { case 1: return; } }",
                "function f() { try { return; } finally { } }",
                "function f() { while ($a) { return; } }",
                "$f = function () { return; };",
                "while ($a) continue;",
                "while ($a) { switch ($b) { case 1: continue; } }",
                "while ($a) { continue 2; }",
                "while ($a) { if ($b) { continue; } }",
                "function f() { continue; }",
                "function f() { return /* done */; }",
                "function f() { return;",
                "function f() { $a = ; return; }",
            ],
        );
        let message = |php: &str| check("php", producer, php).pop().unwrap().0;
        let end = "is unnecessary because it is the last statement in the";
        assert_eq!(message("<?php function f() { return; }"), format!("'return' {end} function"));
        assert_eq!(message("<?php class A { function f() { return; } }"), format!("'return' {end} method"));
        assert_eq!(message("<?php while ($a) { continue; }"), format!("'continue' {end} loop"));
    }

    #[test]
    fn array_literals_get_brackets() {
        let producer = "php-traditional-array-literal";
        rewrites(producer, &[("$a = array(1, array(2), f(ARRAY()));", "$a = |[1, [2], f([])];")]);
        keeps(producer, &["$a = [1];", "Foo::array(1);", "function f(array $a) {}", "$a = array(1"]);
        assert_eq!(fixed(producer, "Foo::array(array(1));"), ["Foo::array(|[1]);"]);
    }

    #[test]
    fn plain_text_needs_no_double_quotes() {
        let producer = "php-unnecessary-double-quotes";
        rewrites(producer, &[(r#"$a = "it costs $5";"#, "$a = |'it costs $5';"), (r#"$a = "";"#, "$a = |'';")]);
        keeps(
            producer,
            &[
                r#"$a = "it's";"#,
                r#"$a = "a\n";"#,
                r#"$a = "a\\";"#,
                r#"$a = "$b";"#,
                r#"$a = "{$b->c}";"#,
                r#"$a = "${b}";"#,
                "$a = 'a';",
                "$a = <<<E\na\nE;",
            ],
        );
    }

    #[test]
    fn isset_asks_the_whole_chain() {
        let producer = "php-isset-nested-access";
        rewrites(
            producer,
            &[
                ("if (isset($a['a']) && isset($a['a']['b'])) {}", "if (|isset($a['a']['b'])) {}"),
                ("$x = isset($a->b[0]) && isset($a->b);", "$x = isset($a->b[0])|;"),
                ("$x = $c && isset($a) && isset($a[$i]) && $d;", "$x = $c && |isset($a[$i]) && $d;"),
            ],
        );
        assert_eq!(fixed(producer, "$x = isset($a) && isset($a[0]) && isset($a[0][1]);").len(), 2);
        keeps(
            producer,
            &[
                "$x = isset($a['a']) && isset($a['b']['c']);",
                "$x = isset($a) || isset($a[0]);",
                "$x = isset($a) and isset($a[0]);",
                "$x = isset($a) && $b && isset($a[0]);",
                "$x = isset($a, $b) && isset($a[0]);",
                "$x = isset($a) && isset($a[f()]);",
                "$x = isset($a) && isset($a?->b);",
                "$x = isset($a) && isset($a::$b);",
                "$x = isset($a) && !isset($a[0]);",
                "$x = isset($a[\"$i\"]) && isset($a[\"$i\"][0]);",
                "$x = isset($a->b) && isset($a['b'][0]);",
            ],
        );
    }

    #[test]
    fn one_pushed_element_is_an_append() {
        let producer = "php-array-push-single-element";
        rewrites(
            producer,
            &[
                ("array_push($a, $b);", "$a[] = $b|;"),
                ("\\Array_Push($this->a['b'], f(1, 2),);", "$this->a['b'][] = f(1, 2)|;"),
                ("array_push(self::$a, [1]);", "self::$a[] = [1]|;"),
            ],
        );
        keeps(
            producer,
            &[
                "$n = array_push($a, $b);",
                "array_push($a, $b, $c);",
                "array_push($a);",
                "array_push($a, ...$b);",
                "array_push(array: $a, values: $b);",
                "array_push(f(), $b);",
                "array_push($a?->b, $c);",
                "array_push($a[], $c);",
                "Foo\\array_push($a, $b);",
                "$x->array_push($a, $b);",
                "array_push($a, /* b */ $b);",
                "array_push($a, $x and $y);",
                "array_push($a, );",
            ],
        );
    }

    #[test]
    fn an_else_behind_a_return_goes() {
        let producer = "php-unnecessary-else-branch";
        rewrites(
            producer,
            &[
                ("if ($a) { return 1; } else { return 2; }", "if ($a) { return 1; } |return 2;"),
                ("if ($a) throw new E(); else return 1;", "if ($a) throw new E(); |return 1;"),
                ("if ($a) { return 1; } else {}", "if ($a) { return 1; }|"),
                ("if ($a) { return 1; } else if ($b) { f(); }", "if ($a) { return 1; } |if ($b) { f(); }"),
                (
                    "if ($a) { return 1; } elseif ($b) { return 2; } else { return 3; }",
                    "if ($a) { return 1; } elseif ($b) { return 2; } |return 3;",
                ),
                (
                    "function f() {\n  if ($a) {\n    return 1;\n  } else {\n    g();\n\n    if ($b) {\n      h();\n    }\n  }\n}\n",
                    "function f() {\n  if ($a) {\n    return 1;\n  }\n  |g();\n\n  if ($b) {\n    h();\n  }\n}\n",
                ),
                ("if ($a) {\n  return 1;\n}\nelse {\n  return 2;\n}\n", "if ($a) {\n  return 1;\n}\n|return 2;\n"),
                (
                    "if ($a)\n  return 1;\nelse\n  throw new E(\n    1,\n  );\n",
                    "if ($a)\n  return 1;\n|throw new E(\n  1,\n);\n",
                ),
                (
                    "  if ($a) {\n    return 1;\n  } else { f();\n    g();\n  }\n",
                    "  if ($a) {\n    return 1;\n  }\n  |f();\n  g();\n",
                ),
                (
                    "if ($a) {\n  return 1;\n} else {\n  $b = '\n    text';\n  f();\n}\n",
                    "if ($a) {\n  return 1;\n}\n|$b = '\n    text';\nf();\n",
                ),
                (
                    "switch ($a) { case 1: if ($b) { return 1; } else { f(); } }",
                    "switch ($a) { case 1: if ($b) { return 1; } |f(); }",
                ),
            ],
        );
        for commented in
            ["if ($a) { return 1; } else { /* note */ return 2; }", "if ($a) return 1; else return /* n */ 2;"]
        {
            assert_eq!(fixed(producer, commented), ["no fix"], "{commented}");
        }
        keeps(
            producer,
            &[
                "if ($a) { f(); } else { return 1; }",
                "if ($a) { return 1; } elseif ($b) { f(); } else { return 3; }",
                "if ($a): return 1; else: return 2; endif;",
                "if ($a) { return 1; } // note\nelse { return 2; }",
                "if ($a) { return 1; } else /* note */ { return 2; }",
                "if ($a) { return; } else { return 2; }",
                "if ($a) { exit; } else { return 2; }",
                "if ($a) { if ($b) { return 1; } } else { return 2; }",
                "if ($a) { f(); } else if ($b) { return 1; } else { g(); }",
                "while ($a) if ($b) return 1; else f();",
                "if ($a) if ($b) return 1; else f();",
                "if ($a) { return 1; } else { return 2;",
                "if ($a) { return 1 } else { return 2; }",
            ],
        );
    }
}
