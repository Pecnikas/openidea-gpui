//! The `from … import …` a Python name of another file needs, and where completion may offer such names.

use crate::syntax::python::intentions::is_docstring;
use crate::syntax::rewrites::{ancestors, children, sides};
use crate::{LanguageId, Syntax};
use tree_sitter::Node;

impl Syntax {
    /// The insertion that imports each of `names` (a name and its module) into the Python file `text`, for the name
    /// being typed from `at` on; `None` for one the file binds already. Empty where a name of another file has no place:
    /// in strings, comments, imports and after a dot.
    pub fn python_imports_for(
        &self,
        text: &str,
        at: usize,
        names: &[(String, String)],
    ) -> Vec<Option<(usize, String)>> {
        self.analyze(&LanguageId::new("python"), text, |_, tree, text| {
            let root = tree.root_node();
            // Error recovery may take what is typed for something else than an attribute.
            let after_dot = text[..at].trim_end_matches([' ', '\t']).ends_with('.');
            if after_dot || sides(tree, at).first().is_some_and(|node| is_closed(*node, at)) {
                return None;
            }
            let bound = bound(root, text);
            let edit = |(name, module): &(String, String)| {
                (!bound.contains(&name.as_str())).then(|| insertion(root, text, name, module))
            };
            Some(names.iter().map(edit).collect())
        })
        .unwrap_or_default()
    }
}

/// Whether `node`, at `at`, is in a string, a comment or an import; the code in an f-string is not.
fn is_closed(node: Node, at: usize) -> bool {
    ancestors(node).take_while(|n| n.kind() != "interpolation" || n.start_byte() == at).any(|n| {
        let kind = n.kind();
        matches!(kind, "string" | "comment" | "format_specifier") && n.start_byte() < at
            || matches!(kind, "import_statement" | "import_from_statement" | "future_import_statement")
            || n.parent().is_some_and(|p| p.kind() == "attribute" && p.child_by_field_name("attribute") == Some(n))
    })
}

/// The names the top level of the file binds.
fn bound<'a>(root: Node, text: &'a str) -> Vec<&'a str> {
    let mut out = Vec::new();
    for node in children(root) {
        let node = node.child_by_field_name("definition").unwrap_or(node);
        match node.kind() {
            "import_statement" | "import_from_statement" => {
                let mut cursor = node.walk();
                for item in node.children_by_field_name("name", &mut cursor) {
                    let name = item.child_by_field_name("alias").unwrap_or(item);
                    out.extend(text[name.byte_range()].split('.').next().map(str::trim));
                }
            }
            "class_definition" | "function_definition" => {
                out.extend(node.child_by_field_name("name").map(|n| &text[n.byte_range()]));
            }
            "expression_statement" => {
                let target = node.named_child(0).filter(|n| n.kind() == "assignment");
                let target = target.and_then(|n| n.child_by_field_name("left"));
                out.extend(target.filter(|n| n.kind() == "identifier").map(|n| &text[n.byte_range()]));
            }
            _ => {}
        }
    }
    out
}

/// Added to the line that imports from `module` already, else a line after the last import of the top, else before the
/// first statement; a docstring stays first.
fn insertion(root: Node, text: &str, name: &str, module: &str) -> (usize, String) {
    let statements = children(root);
    let is_body = |n: &Node| matches!(n.kind(), "class_definition" | "function_definition" | "decorated_definition");
    let imports: Vec<Node> = statements
        .iter()
        .copied()
        .take_while(|n| !is_body(n))
        .filter(|n| matches!(n.kind(), "import_statement" | "import_from_statement" | "future_import_statement"))
        .collect();
    let line_end = |at: usize| at + text[at..].find('\n').unwrap_or(text.len() - at);
    let line_start = |at: usize| text[..at].rfind('\n').map_or(0, |n| n + 1);
    let same = imports.iter().find(|n| {
        let from = n.child_by_field_name("module_name").is_some_and(|m| text[m.byte_range()] == *module);
        let line = &text[line_start(n.start_byte())..line_end(n.start_byte())];
        n.kind() == "import_from_statement" && from && !line.contains(['(', '#', '\\', '*', ';'])
    });
    if let Some(node) = same {
        return (node.end_byte(), format!(", {name}"));
    }
    let line = format!("from {module} import {name}");
    let after = |node: &Node| {
        let end = line_end(node.end_byte());
        if end < text.len() { (end + 1, format!("{line}\n")) } else { (end, format!("\n{line}")) }
    };
    if let Some(last) = imports.last() {
        return after(last);
    }
    let docstring = statements.first().filter(|n| is_docstring(**n, text));
    match (statements.get(usize::from(docstring.is_some())), docstring) {
        (Some(first), _) => (line_start(first.start_byte()), format!("{line}\n")),
        (None, Some(docstring)) => after(docstring),
        (None, None) => (text.len(), format!("{line}\n")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text` with the import of `Order` from `shop.models`, asked for the name being typed at `¦`.
    fn imported(marked: &str) -> Option<String> {
        let at = marked.find('¦').unwrap();
        let mut text = marked.replacen('¦', "", 1);
        let names = [("Order".to_owned(), "shop.models".to_owned())];
        let (to, insert) = Syntax::new().python_imports_for(&text, at, &names).pop()??;
        text.insert_str(to, &insert);
        Some(text)
    }

    #[test]
    fn an_import_goes_to_the_top_of_the_file() {
        let cases = [
            ("import os\n\nx = ¦Ord\n", "import os\nfrom shop.models import Order\n\nx = Ord\n"),
            ("from shop.models import Item\n\n¦Ord\n", "from shop.models import Item, Order\n\nOrd\n"),
            (
                "from shop.models import (\n    Item,\n)\n¦Ord\n",
                "from shop.models import (\n    Item,\n)\nfrom shop.models import Order\nOrd\n",
            ),
            (
                "\"\"\"Doc.\"\"\"\n\ndef f():\n    ¦Ord\n    import os\n",
                "\"\"\"Doc.\"\"\"\n\nfrom shop.models import Order\ndef f():\n    Ord\n    import os\n",
            ),
            ("# A note.\n¦Ord", "# A note.\nfrom shop.models import Order\nOrd"),
            ("f\"{¦Ord}\"\n", "from shop.models import Order\nf\"{Ord}\"\n"),
        ];
        for (before, after) in cases {
            assert_eq!(imported(before).as_deref(), Some(after), "{before}");
        }
    }

    #[test]
    fn bound_names_and_other_places_need_no_import() {
        for text in [
            "from a import Order\n¦Ord\n",
            "import b as Order\n¦Ord\n",
            "Order = 1\n¦Ord\n",
            "@deco\nclass Order: ...\n¦Ord\n",
            "x = '¦Ord'\n",
            "# ¦Ord\n",
            "x.¦Ord\n",
            "x.¦\n",
            "from a import ¦Ord\n",
        ] {
            assert_eq!(imported(text), None, "{text}");
        }
    }
}
