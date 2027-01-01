//! The declaration Inline leaves behind in Go: gopls puts the value into the one use at the caret, and a variable
//! without another use does not compile ("declared and not used").

use crate::syntax::lines::{LineIndex, byte_at};
use crate::syntax::rewrites::{all_children, ancestors, is_blank, operands};
use crate::{LanguageId, Syntax};
use ide_core::{Pos, TextEdit};
use std::ops::Range;
use tree_sitter::Node;

/// The local variable an edit inlined a use of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoInlined {
    /// Where its declaration names it.
    pub declared: Pos,
    /// What takes the declaration out; right only when the inlined use was the last one.
    pub removal: Vec<TextEdit>,
}

type Edit = (Range<usize>, String);

/// The declared names of a `:=` statement or a `var` line.
fn names<'t>(declaration: Node<'t>) -> Vec<Node<'t>> {
    match declaration.kind() {
        "short_var_declaration" => declaration.child_by_field_name("left").map(operands).unwrap_or_default(),
        "var_spec" => {
            declaration.children_by_field_name("name", &mut declaration.walk()).filter(Node::is_named).collect()
        }
        _ => Vec::new(),
    }
}

/// The declarations `statement` makes in the scope it stands in.
fn declarations(statement: Node) -> Vec<Node> {
    match statement.kind() {
        "short_var_declaration" | "var_spec" => vec![statement],
        "var_declaration" | "var_spec_list" => operands(statement).into_iter().flat_map(declarations).collect(),
        _ => Vec::new(),
    }
}

/// The nearest declaration of `name` before `used`, in its scope or one around it, within the function.
fn declaration<'t>(used: Node<'t>, name: &str, text: &str) -> Option<(Node<'t>, usize)> {
    let scopes = ancestors(used).take_while(|n| !matches!(n.kind(), "function_declaration" | "method_declaration"));
    for scope in scopes {
        let mut before = scope.prev_named_sibling();
        while let Some(statement) = before {
            for found in declarations(statement).into_iter().rev() {
                let at = names(found).iter().position(|n| &text[n.byte_range()] == name);
                if let Some(at) = at {
                    return Some((found, at));
                }
            }
            before = statement.prev_named_sibling();
        }
    }
    None
}

/// Whether the value means the same without the type its declaration gives it: a constant takes the type of the
/// expression it is put into (`1 / 2` for a `float64` that is 1).
fn keeps_type(declaration: Node, value: Node, text: &str) -> bool {
    let Some(ty) = declaration.child_by_field_name("type") else { return true };
    let typed = ["call_expression", "composite_literal", "func_literal", "type_assertion_expression"];
    let other_constant = |n: Node| matches!(n.kind(), "float_literal" | "imaginary_literal" | "rune_literal");
    fn any(node: Node, is: &dyn Fn(Node) -> bool) -> bool {
        is(node) || all_children(node).into_iter().any(|n| any(n, is))
    }
    typed.contains(&value.kind())
        || (matches!(&text[ty.byte_range()], "int" | "string" | "bool") && !any(value, &other_constant))
}

/// Entry `at` of a comma-separated list with the comma that goes with it.
fn entry(list: &[Node], at: usize) -> Range<usize> {
    match list.get(at + 1) {
        Some(next) => list[at].start_byte()..next.start_byte(),
        None => list[at - 1].end_byte()..list[at].end_byte(),
    }
}

/// Whether the scope of `declaration` has `name` already, so that `:=` only assigns it.
fn redeclared(declaration: Node, name: &str, text: &str) -> bool {
    let mut before = declaration.prev_named_sibling();
    while let Some(statement) = before {
        if declarations(statement).into_iter().flat_map(names).any(|n| &text[n.byte_range()] == name) {
            return true;
        }
        before = statement.prev_named_sibling();
    }
    // The parameters and named results share the scope of the function's body.
    let block = ancestors(declaration).find(|n| n.kind() == "block");
    let Some((block, function)) = block.and_then(|b| Some((b, b.parent()?))) else { return false };
    let direct = declaration.parent().is_some_and(|p| p == block || p.parent() == Some(block));
    direct
        && ["receiver", "parameters", "result"]
            .into_iter()
            .filter_map(|field| function.child_by_field_name(field))
            .flat_map(operands)
            .flat_map(|group| {
                group.children_by_field_name("name", &mut group.walk()).map(|n| n.byte_range()).collect::<Vec<_>>()
            })
            .any(|n| &text[n] == name)
}

/// One name and its value leave a declaration of several.
fn without_entry(declaration: Node, at: usize, values: &[Node], text: &str) -> Option<Vec<Edit>> {
    let names = names(declaration);
    let mut edits = vec![(entry(&names, at), String::new()), (entry(values, at), String::new())];
    if declaration.kind() == "short_var_declaration" {
        let others = names.iter().enumerate().filter(|(i, _)| *i != at).map(|(_, n)| &text[n.byte_range()]);
        // `:=` needs a new variable on its left.
        if others.into_iter().all(|n| n == "_" || redeclared(declaration, n, text)) {
            let assign = all_children(declaration).into_iter().find(|n| n.kind() == ":=")?;
            edits.insert(1, (assign.byte_range(), "=".into()));
        }
    }
    Some(edits)
}

/// The whole statement goes; its comments stay.
fn without_statement(declaration: Node, text: &str) -> Option<Edit> {
    let mut statement = declaration;
    while let Some(parent) = statement.parent().filter(|p| matches!(p.kind(), "var_spec_list" | "var_declaration")) {
        if declarations(parent).len() > 1 {
            break;
        }
        statement = parent;
    }
    let parent = statement.parent()?;
    let (start, end) = (statement.start_byte(), statement.end_byte());
    fn comments(node: Node, out: &mut Vec<Range<usize>>) {
        for child in all_children(node) {
            if child.kind() == "comment" { out.push(child.byte_range()) } else { comments(child, out) }
        }
    }
    let mut kept = Vec::new();
    comments(statement, &mut kept);
    let kept: Vec<&str> = kept.into_iter().map(|c| &text[c]).collect();
    // Before other code on the line.
    let before_code =
        || kept.iter().all(|c| c.starts_with("/*")).then(|| kept.iter().map(|c| format!("{c} ")).collect::<String>());

    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let rest = &text[end..][..text[end..].find('\n').unwrap_or(text.len() - end)];
    let gap = rest.len() - rest.trim_start().len();
    let indent = &text[line_start..start];
    match parent.kind() {
        "for_clause" => return Some((start..end, before_code()?)),
        "if_statement" | "expression_switch_statement" | "type_switch_statement" => {
            let semicolon = statement.next_sibling().filter(|n| n.kind() == ";")?;
            return Some((start..semicolon.next_sibling()?.start_byte(), before_code()?));
        }
        "block" | "statement_list" | "expression_case" | "default_case" | "type_case" | "communication_case"
        | "var_declaration" | "var_spec_list" => {}
        _ => return None,
    }
    if let Some(after) = rest.trim_start().strip_prefix(';') {
        let next = text.len() - text[end..].len() + gap + 1 + (after.len() - after.trim_start().len());
        return Some((start..next, before_code()?));
    }
    if !kept.is_empty() {
        return is_blank(indent).then(|| (start..end, kept.join(&format!("\n{indent}"))));
    }
    if !is_blank(indent) {
        return Some((text[..start].trim_end_matches([' ', '\t']).len()..end, String::new()));
    }
    if rest.trim().is_empty() {
        return Some((line_start..(end + rest.len() + 1).min(text.len()), String::new()));
    }
    // A comment after the declaration stays on the line.
    rest.trim_start().starts_with("//").then_some((start..end + gap, String::new()))
}

impl Syntax {
    /// The variable whose use `edit` replaced with its value; `None` when its declaration is not one that can go.
    pub fn go_inlined(&self, text: &str, edit: &TextEdit) -> Option<GoInlined> {
        self.analyze(&LanguageId::new("go"), text, |_, tree, text| {
            let (from, to) = (byte_at(text, edit.range.start)?, byte_at(text, edit.range.end)?);
            let used = tree.root_node().descendant_for_byte_range(from, to)?;
            if used.kind() != "identifier" || used.byte_range() != (from..to) {
                return None;
            }
            let (declaration, at) = declaration(used, &text[from..to], text)?;
            let names = names(declaration);
            let values =
                declaration.child_by_field_name("right").or_else(|| declaration.child_by_field_name("value"))?;
            let values = operands(values);
            if declaration.has_error() || values.len() != names.len() || !keeps_type(declaration, values[at], text) {
                return None;
            }
            let edits = match names.len() {
                1 => vec![without_statement(declaration, text)?],
                _ => without_entry(declaration, at, &values, text)?,
            };
            let lines = LineIndex::new(text);
            Some(GoInlined {
                declared: lines.pos(names[at].start_byte()),
                removal: edits
                    .into_iter()
                    .map(|(range, new_text)| TextEdit { range: lines.range(range.start, range.end), new_text })
                    .collect(),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `body` in a function, with the use at `‸` inlined as `value` and its declaration taken out.
    fn inline(body: &str, value: &str) -> Option<String> {
        let source = format!("package a\n\nfunc t(a, b int) int {{\n{body}}}\n");
        let at = source.find('‸').unwrap();
        let text = source.replace('‸', "");
        let name = text[at..].find(|c: char| !c.is_alphanumeric()).unwrap();
        let lines = LineIndex::new(&text);
        let used = TextEdit { range: lines.range(at, at + name), new_text: value.into() };
        let found = Syntax::new().go_inlined(&text, &used)?;
        assert!(text[byte_at(&text, found.declared).unwrap()..].starts_with(&text[at..at + name]), "{body}");
        let mut edits = found.removal;
        edits.push(used);
        edits.sort_by_key(|e| e.range.start);
        let mut out = text.clone();
        for e in edits.iter().rev() {
            out.replace_range(
                byte_at(&text, e.range.start).unwrap()..byte_at(&text, e.range.end).unwrap(),
                &e.new_text,
            );
        }
        Some(out["package a\n\nfunc t(a, b int) int {\n".len()..out.len() - 2].to_owned())
    }

    #[test]
    fn the_declaration_goes_with_the_last_use() {
        for (body, value, expected) in [
            ("\tsum := a + b\n\treturn ‸sum * 2\n", "(a + b)", "\treturn (a + b) * 2\n"),
            ("\tvar sum = a + b\n\treturn ‸sum\n", "a + b", "\treturn a + b\n"),
            ("\tvar sum int = a + b\n\treturn ‸sum\n", "a + b", "\treturn a + b\n"),
            ("\tvar (\n\t\tsum = a\n\t)\n\treturn ‸sum\n", "a", "\treturn a\n"),
            (
                "\tvar (\n\t\tk   = 1\n\t\tsum = a\n\t)\n\treturn ‸sum + k\n",
                "a",
                "\tvar (\n\t\tk   = 1\n\t)\n\treturn a + k\n",
            ),
            ("\tsum := a +\n\t\tb\n\treturn ‸sum\n", "a + b", "\treturn a + b\n"),
            // Other statements on the line.
            ("\tsum := a; return ‸sum\n", "a", "\treturn a\n"),
            ("\tg(); sum := a\n\treturn ‸sum\n", "a", "\tg();\n\treturn a\n"),
            // Comments stay.
            ("\t// lead\n\tsum := a // é why\n\treturn ‸sum\n", "a", "\t// lead\n\t// é why\n\treturn a\n"),
            ("\tsum := a /* x */ + b\n\treturn ‸sum\n", "a + b", "\t/* x */\n\treturn a + b\n"),
            ("\tsum := a /* x */ + b; return ‸sum\n", "a + b", "\t/* x */ return a + b\n"),
            // Several names.
            ("\tsum, k := a+b, 2\n\treturn ‸sum * k\n", "(a + b)", "\tk := 2\n\treturn (a + b) * k\n"),
            ("\tk, sum := 2, a+b\n\treturn ‸sum * k\n", "(a + b)", "\tk := 2\n\treturn (a + b) * k\n"),
            ("\tvar sum, k = a, 2\n\treturn ‸sum * k\n", "a", "\tvar k = 2\n\treturn a * k\n"),
            ("\tk := 1\n\tsum, k := a, 2\n\treturn ‸sum * k\n", "a", "\tk := 1\n\tk = 2\n\treturn a * k\n"),
            ("\tsum, b := a, 2\n\treturn ‸sum * b\n", "a", "\tb = 2\n\treturn a * b\n"),
            (
                "\tif a > 1 {\n\t\tsum, b := a, 2\n\t\treturn ‸sum * b\n\t}\n",
                "a",
                "\tif a > 1 {\n\t\tb := 2\n\t\treturn a * b\n\t}\n",
            ),
            ("\tsum, _ := a, g()\n\treturn ‸sum\n", "a", "\t_ = g()\n\treturn a\n"),
            // Before the condition of a statement.
            ("\tif sum := a; ‸sum > 1 {\n\t}\n", "a", "\tif a > 1 {\n\t}\n"),
            ("\tswitch sum := a; ‸sum {\n\t}\n", "a", "\tswitch a {\n\t}\n"),
            ("\tfor sum := a; ‸sum > 1; {\n\t}\n", "a", "\tfor ; a > 1; {\n\t}\n"),
            (
                "\tswitch a {\n\tcase 1:\n\t\tsum := b\n\t\treturn ‸sum\n\t}\n",
                "b",
                "\tswitch a {\n\tcase 1:\n\t\treturn b\n\t}\n",
            ),
            // The one the use means, not another of its name.
            (
                "\tsum := a\n\t{\n\t\tsum := b\n\t\t_ = sum\n\t}\n\treturn ‸sum\n",
                "a",
                "\t{\n\t\tsum := b\n\t\t_ = sum\n\t}\n\treturn a\n",
            ),
            (
                "\tsum := a\n\t{\n\t\tsum := b\n\t\tg(‸sum)\n\t}\n\treturn sum\n",
                "b",
                "\tsum := a\n\t{\n\t\tg(b)\n\t}\n\treturn sum\n",
            ),
            (
                "\tsum := a\n\th := func() int { return ‸sum }\n\treturn h()\n",
                "a",
                "\th := func() int { return a }\n\treturn h()\n",
            ),
        ] {
            assert_eq!(inline(body, value).as_deref(), Some(expected), "{body}");
        }
    }

    #[test]
    fn a_declaration_that_may_be_needed_stays() {
        for (body, value) in [
            // One call gives both values.
            ("\tsum, k := f()\n\treturn ‸sum * k\n", "f()"),
            // `1 / 2` is 0, the float64 halved is not.
            ("\tvar sum float64 = 1\n\treturn int(‸sum / 2)\n", "1"),
            ("\tvar sum int = 'a'\n\treturn ‸sum\n", "'a'"),
            ("again:\n\tsum := a\n\tgoto again\n\treturn ‸sum\n", "a"),
            // A parameter and a package variable.
            ("\treturn ‸a\n", "1"),
        ] {
            assert_eq!(inline(body, value), None, "{body}");
        }
    }
}
