//! Type and constant parameters of Rust where they are used: `T` and `N` in the signature, the fields and the body of
//! the item that declares them. To the grammar a use is a type or a constant like any other.

use super::children;
use std::ops::Range;
use tree_sitter::Node;

/// What a parameter is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Generic {
    Type,
    Const,
}

/// The parameters of an item, and the scope around it that it sees too.
struct Scope<'a> {
    names: Vec<(&'a str, Generic)>,
    outer: Option<usize>,
}

/// The parameters that the item `node` declares.
fn declared<'a>(node: Node, text: &'a str) -> Vec<(&'a str, Generic)> {
    let Some(list) = node.child_by_field_name("type_parameters") else { return Vec::new() };
    children(list)
        .filter_map(|p| {
            let kind = match p.kind() {
                "type_parameter" => Generic::Type,
                "const_parameter" => Generic::Const,
                _ => return None,
            };
            Some((&text[p.child_by_field_name("name")?.byte_range()], kind))
        })
        .collect()
}

/// The uses of type and constant parameters in the order of the text, their declarations left out.
pub fn rust_generics(root: Node, text: &str) -> Vec<(Range<usize>, Generic)> {
    if text.len() > super::MAX_TEXT {
        return Vec::new();
    }
    let mut scopes: Vec<Scope> = Vec::new();
    let mut found = Vec::new();
    let mut open = vec![(root, None)];
    while let Some((node, scope)) = open.pop() {
        let in_macro = node.kind() == "token_tree";
        let name = node.child_by_field_name("name").map(|n| n.id());
        let path = node.child_by_field_name("path").map(|n| n.id());
        let mut before = "";
        for child in children(node) {
            let previous = std::mem::replace(&mut before, child.kind());
            match child.kind() {
                "attribute_item" | "inner_attribute_item" | "macro_definition" | "line_comment" | "block_comment" => {}
                kind @ ("identifier" | "type_identifier") => {
                    let after_path = in_macro && matches!(previous, "::" | ".");
                    if name == Some(child.id()) || after_path {
                        continue;
                    }
                    let word = &text[child.byte_range()];
                    let mut at: Option<usize> = scope;
                    let parameter = std::iter::from_fn(|| {
                        let own = scopes.get(at?)?;
                        at = own.outer;
                        Some(own.names.iter().find(|(n, _)| *n == word))
                    });
                    let Some(&(_, generic)) = parameter.flatten().next() else { continue };
                    // A type is no value: `T` alone in an expression is something else of that name.
                    if generic == Generic::Const || kind == "type_identifier" || in_macro || path == Some(child.id()) {
                        found.push((child.byte_range(), generic));
                    }
                }
                kind if child.child_count() > 0 => {
                    // An item in a function does not see the parameters of the function.
                    let inner = node.kind() == "block" && kind.ends_with("_item") || kind == "mod_item";
                    let outer = if inner { None } else { scope };
                    let names = declared(child, text);
                    let own = if names.is_empty() {
                        outer
                    } else {
                        scopes.push(Scope { names, outer });
                        Some(scopes.len() - 1)
                    };
                    open.push((child, own));
                }
                _ => {}
            }
        }
    }
    found.sort_by_key(|(range, _)| range.start);
    found
}
