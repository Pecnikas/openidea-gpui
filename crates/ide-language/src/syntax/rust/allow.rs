//! Where an `#[allow(…)]` for a lint at some place of a Rust file goes: on the statement, on the item, or on the file.

use crate::LanguageId;
use crate::syntax::Syntax;
use crate::syntax::rewrites::{all_children, ancestors};
use tree_sitter::Node;

/// One place for the attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowSite {
    /// What the attribute covers: `statement`, `function`, `file`…
    pub kind: &'static str,
    /// The name of an item.
    pub name: Option<String>,
    pub offset: usize,
    /// Goes before and after the attribute.
    pub around: (String, String),
    /// `#![…]`.
    pub inner: bool,
}

/// What an attribute can stand on, and how to call it; `true` for an item.
fn owner(node: Node) -> Option<(&'static str, bool)> {
    Some(match node.kind() {
        "let_declaration" => ("statement", false),
        // rustc takes no attribute on the last expression of a block.
        "expression_statement" if node.next_named_sibling().is_some() || ends_with(node, ";") => ("statement", false),
        "match_arm" => ("match arm", false),
        "field_declaration" => ("field", false),
        "enum_variant" => ("variant", false),
        "function_item" | "function_signature_item" => ("function", true),
        "struct_item" => ("struct", true),
        "enum_item" => ("enum", true),
        "union_item" => ("union", true),
        "trait_item" => ("trait", true),
        "impl_item" => ("impl", true),
        "mod_item" => ("module", true),
        "const_item" => ("constant", true),
        "static_item" => ("static", true),
        "type_item" | "associated_type" => ("type", true),
        "use_declaration" => ("import", true),
        _ => return None,
    })
}

fn ends_with(node: Node, token: &str) -> bool {
    all_children(node).last().is_some_and(|n| n.kind() == token)
}

impl Syntax {
    /// The names of the `mod … { }` around `offset` from the outside in, and whether one of them is `#[cfg(test)]`.
    pub fn rust_modules_at(&self, text: &str, offset: usize) -> (Vec<String>, bool) {
        let found = self.analyze(&LanguageId::new("rust"), text, |_, tree, text| {
            let leaf = tree.root_node().descendant_for_byte_range(offset, offset)?;
            let (mut names, mut tests) = (Vec::new(), false);
            for module in std::iter::once(leaf).chain(ancestors(leaf)) {
                if module.kind() != "mod_item" || module.child_by_field_name("body").is_none() {
                    continue;
                }
                names.push(text[module.child_by_field_name("name")?.byte_range()].to_owned());
                let before = std::iter::successors(module.prev_named_sibling(), Node::prev_named_sibling);
                tests |= before
                    .take_while(|n| matches!(n.kind(), "attribute_item" | "line_comment" | "block_comment"))
                    .any(|n| text[n.byte_range()].split_whitespace().collect::<String>() == "#[cfg(test)]");
            }
            names.reverse();
            Some((names, tests))
        });
        found.unwrap_or_default()
    }

    /// The places for an `#[allow(…)]` that covers `offset`: the statement or field, the item, the file.
    pub fn rust_allow_sites(&self, text: &str, offset: usize) -> Vec<AllowSite> {
        let found = self.analyze(&LanguageId::new("rust"), text, |_, tree, text| {
            let root = tree.root_node();
            let leaf = root.descendant_for_byte_range(offset, (offset + 1).min(text.len()))?;
            let mut sites: Vec<AllowSite> = Vec::new();
            for node in std::iter::once(leaf).chain(ancestors(leaf)) {
                let Some((kind, item)) = owner(node) else { continue };
                if !item && !sites.is_empty() {
                    continue;
                }
                let at = node.start_byte();
                let line = &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..at];
                let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
                let name = node.child_by_field_name("name").filter(|_| item).map(|n| text[n.byte_range()].to_owned());
                let around = (String::new(), format!("\n{indent}"));
                sites.push(AllowSite { kind, name, offset: at, around, inner: false });
                if item {
                    break;
                }
            }
            sites.push(file(root, text));
            Some(sites)
        });
        found.unwrap_or_default()
    }
}

/// Below the file's own documentation and attributes.
fn file(root: Node, text: &str) -> AllowSite {
    let mut end = 0;
    for node in all_children(root) {
        let own = &text[node.byte_range()];
        match node.kind() {
            "shebang" | "inner_attribute_item" => end = node.end_byte(),
            "line_comment" | "block_comment" if own.starts_with("//!") || own.starts_with("/*!") => {
                end = node.end_byte();
            }
            "line_comment" | "block_comment" => {}
            _ => break,
        }
    }
    let end = text[..end].trim_end().len();
    let (offset, around) = match text[end..].find('\n').filter(|_| end > 0) {
        Some(line) => (end + line + 1, (String::new(), "\n".to_owned())),
        None if end > 0 => (text.len(), ("\n".to_owned(), "\n".to_owned())),
        None => (0, (String::new(), "\n".to_owned())),
    };
    AllowSite { kind: "file", name: None, offset, around, inner: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `source` with the attribute at every place for the lint at `|`.
    fn allowed(source: &str) -> Vec<(String, String)> {
        let at = source.find('|').unwrap();
        let text = source.replacen('|', "", 1);
        let sites = Syntax::new().rust_allow_sites(&text, at);
        let with = |s: AllowSite| {
            let attribute = if s.inner { "#![allow(x)]" } else { "#[allow(x)]" };
            let mut out = text.clone();
            out.insert_str(s.offset, &format!("{}{attribute}{}", s.around.0, s.around.1));
            (format!("{} {}", s.kind, s.name.unwrap_or_default()).trim().to_owned(), out)
        };
        sites.into_iter().map(with).collect()
    }

    #[test]
    fn a_lint_is_allowed_for_its_statement_item_or_file() {
        let got = allowed(
            "//! Docs.\n#![feature(a)]\n\nimpl A {\n    /// Runs.\n    pub fn run() {\n        let |a = 1;\n    }\n}\n",
        );
        let expected = [
            ("statement", "        #[allow(x)]\n        let a = 1;"),
            ("function run", "    /// Runs.\n    #[allow(x)]\n    pub fn run() {"),
            ("file", "//! Docs.\n#![feature(a)]\n#![allow(x)]\n\nimpl A"),
        ];
        assert_eq!(got.len(), expected.len());
        for ((kind, text), (name, part)) in got.iter().zip(expected) {
            assert_eq!(kind, name);
            assert!(text.contains(part), "{name}: {text}");
        }
    }

    #[test]
    fn the_last_expression_of_a_block_takes_no_attribute() {
        let kinds = |source: &str| allowed(source).into_iter().map(|(kind, _)| kind).collect::<Vec<_>>();
        assert_eq!(kinds("fn f() -> u8 {\n    |a()\n}"), ["function f", "file"]);
        assert_eq!(kinds("fn f() {\n    if |a {}\n}"), ["function f", "file"]);
        assert_eq!(kinds("fn f() {\n    if |a {}\n    b();\n}"), ["statement", "function f", "file"]);
        assert_eq!(kinds("struct S {\n    |a: u8,\n}"), ["field", "struct S", "file"]);
        assert_eq!(kinds("use |a::b;\n"), ["import", "file"]);
        assert_eq!(kinds("fn f() {\n    println!(\"{}\", |a);\n}"), ["statement", "function f", "file"]);
        assert_eq!(allowed("// licence\nfn |f() {}\n")[1].1, "#![allow(x)]\n// licence\nfn f() {}\n");
        assert_eq!(allowed("//! a\n//! b\nfn |f() {}\n")[1].1, "//! a\n//! b\n#![allow(x)]\nfn f() {}\n");
    }
}
