//! The PHP keywords that continue a statement or an expression: Phoxite lists only those that start one.

use crate::syntax::rewrites::ancestors;
use crate::{LanguageId, Syntax};
use tree_sitter::Node;

/// What a value `instanceof` can test ends with.
const VALUES: &[&str] = &[
    "variable_name",
    "member_access_expression",
    "nullsafe_member_access_expression",
    "scoped_property_access_expression",
    "class_constant_access_expression",
    "function_call_expression",
    "member_call_expression",
    "nullsafe_member_call_expression",
    "scoped_call_expression",
    "subscript_expression",
    "parenthesized_expression",
];

fn before(node: Node) -> Option<Node> {
    std::iter::successors(node.prev_sibling(), Node::prev_sibling).find(|n| n.kind() != "comment")
}

/// The token in front of `node`.
fn last_before(node: Node) -> Option<Node> {
    let mut last = ancestors(node).find_map(before)?;
    while let Some(end) = last.child_count().checked_sub(1) {
        let child = last.child(end as u32)?;
        last = if child.kind() == "comment" { before(child)? } else { child };
    }
    Some(last)
}

fn ends_statement(token: Node) -> bool {
    matches!(token.kind(), ";" | "{" | "}" | ":") && !token.is_missing()
}

impl Syntax {
    /// The keywords of a `switch`, of a `try` and of a comparison that fit where the word at `caret` starts.
    pub fn php_continuing_keywords(&self, text: &str, caret: usize) -> Vec<&'static str> {
        let part = |c: char| c == '_' || c.is_alphanumeric();
        let start = text[..caret].trim_end_matches(part).len();
        // The name of a variable, a class or a member.
        if ["$", "\\", "->", "::"].iter().any(|s| text[..start].ends_with(s)) {
            return Vec::new();
        }
        let rest = text[caret..].trim_start_matches(part);
        // Whether the code would have a `kind` there, that `fits`.
        let continues = |insert: &str, kind: &str, fits: fn(Node) -> bool| {
            let code = format!("{} {insert} {rest}", &text[..start]);
            let at = start + 1;
            let found = self.analyze(&LanguageId::new("php"), &code, |_, tree, _| {
                let token = tree.root_node().descendant_for_byte_range(at, at + 1)?;
                if !ends_statement(last_before(token)?) {
                    return None;
                }
                let mut around = ancestors(token).take_while(|n| n.start_byte() == at || n.kind() == kind);
                around.find(|n| n.kind() == kind).filter(|n| fits(*n)).map(|_| ())
            });
            found.is_some()
        };
        let mut out = Vec::new();
        if continues("case 0:", "case_statement", |n| n.parent().is_some_and(|p| p.kind() == "switch_block")) {
            out.extend(["case", "default"]);
        }
        let follows_try = |n: Node| {
            let previous = before(n).map(|p| p.kind());
            matches!(previous, Some("compound_statement" | "catch_clause"))
                && n.parent().is_some_and(|p| p.kind() == "try_statement")
        };
        if continues("finally {}", "finally_clause", follows_try) {
            out.extend(["catch", "finally"]);
        }
        let tests_value = |n: Node| {
            let left = n.child_by_field_name("left");
            left.is_some_and(|l| VALUES.contains(&l.kind()) && !l.has_error())
        };
        let code = format!("{} instanceof X {rest}", &text[..start]);
        let compares = self.analyze(&LanguageId::new("php"), &code, |_, tree, _| {
            let token = tree.root_node().descendant_for_byte_range(start + 1, start + 11)?;
            (token.kind() == "instanceof").then(|| token.parent().filter(|n| tests_value(*n))).flatten().map(|_| ())
        });
        if compares.is_some() {
            out.push("instanceof");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The keywords for the word being typed before `|`, in a function's body.
    fn offered(body: &str) -> String {
        let text = format!("<?php\nfunction run($a) {{\n{body}\n}}\n");
        Syntax::new().php_continuing_keywords(&text.replacen('|', "", 1), text.find('|').unwrap()).join(" ")
    }

    #[test]
    fn keywords_that_continue_a_statement_or_an_expression() {
        for (expected, bodies) in [
            (
                "case default",
                &[
                    "switch ($a) { | }",
                    "switch ($a) { ca| }",
                    "switch ($a) {\n  case 1:\n    break;\n  cas|\n}",
                    "switch ($a) { case 1: if ($b) { x(); } def| }",
                    "switch ($a) { case 1: /* fall through */ def| }",
                    "switch ($a) { case 1: // first\n  def| }",
                    "switch ($a): case 1: break; def| endswitch;",
                ][..],
            ),
            (
                "catch finally",
                &["try { a(); } |", "try { } ca|", "try { } catch (E $e) { } fin|", "try { } ca| $z = 1;"],
            ),
            (
                "instanceof",
                &[
                    "$x = $a inst|;",
                    "if ($a inst|) { }",
                    "return f($a) inst|;",
                    "$x = $a[0] inst|;",
                    "$x = $a->b inst|;",
                ],
            ),
            (
                "",
                &[
                    "ca|",
                    "foo(); ca|",
                    "$x = ca|",
                    "switch ($a) { case ca|: }",
                    "switch ($a) { case 1: if ($b) { ca| } }",
                    "switch ($a) { case 1: $f = function () { ca| }; }",
                    "switch ($a) { } ca|",
                    "try { ca| }",
                    "try { } finally { } ca|",
                    "if ($a) { } ca|",
                    "if ($a) inst|",
                    "$a->inst|",
                    "echo \"in $a inst|\";",
                    "// try { } ca|",
                    "/* try { } ca| */",
                    "$x = <<<T\n  $a inst|\n  T;",
                    "class A ex|",
                    "new A inst|",
                    "function f() inst|",
                    "function f($a inst|",
                    "global $a inst|",
                    "try { } catch (E $e inst|",
                    "enum A { ca| }",
                ],
            ),
        ] {
            for body in bodies {
                assert_eq!(offered(body), expected, "{body}");
            }
        }
    }
}
