//! The tags and sections that complete at the start of a line of a Python docstring.

use crate::syntax::python::intentions::is_docstring;
use crate::syntax::rewrites::ancestors;
use crate::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::Tree;

const REST: &[&str] =
    &[":param", ":type", ":return:", ":rtype:", ":raises", ":var", ":ivar", ":cvar", ":keyword", ":meta"];
const EPYTEXT: &[&str] = &["@param", "@type", "@return:", "@rtype:", "@raise", "@ivar", "@cvar", "@var", "@keyword"];
const GOOGLE: &[&str] = &[
    "Args:",
    "Arguments:",
    "Keyword Args:",
    "Attributes:",
    "Returns:",
    "Yields:",
    "Raises:",
    "Warns:",
    "Examples:",
    "Notes:",
    "See Also:",
];
const NUMPY: &[&str] = &[
    "Parameters",
    "Other Parameters",
    "Attributes",
    "Returns",
    "Yields",
    "Raises",
    "Warns",
    "Notes",
    "See Also",
    "Examples",
    "Warnings",
];

/// Whether `at` is in the text of a docstring, its last line without the closing quotes excepted.
fn in_docstring(tree: &Tree, text: &str, at: usize) -> bool {
    let Some(node) = tree.root_node().descendant_for_byte_range(at.saturating_sub(1), at) else { return false };
    let Some(string) = std::iter::once(node).chain(ancestors(node)).find(|n| n.kind() == "string") else {
        return false;
    };
    let quotes = |i| string.child(i).map(|n| n.byte_range());
    let (Some(open), Some(close)) = (quotes(0), quotes(string.child_count().saturating_sub(1) as u32)) else {
        return false;
    };
    if at < open.end || close.start <= at {
        return false;
    }
    let rest = &text[at..close.start];
    if !rest.contains('\n')
        && rest.trim().is_empty()
        && text[open.end..at].contains('\n')
        && !text[..at].ends_with(is_typed)
    {
        return false;
    }
    let statement = ancestors(string).find(|n| n.kind() == "expression_statement").filter(|s| is_docstring(*s, text));
    let Some((statement, body)) = statement.and_then(|s| Some((s, s.parent()?))) else { return false };
    let mut cursor = body.walk();
    let first = body.named_children(&mut cursor).find(|n| n.kind() != "comment");
    let owner = body.kind() == "module"
        || body.parent().is_some_and(|p| matches!(p.kind(), "function_definition" | "class_definition"));
    owner && first == Some(statement)
}

fn is_typed(c: char) -> bool {
    !c.is_whitespace()
}

/// A tag or section title, and the text it inserts.
pub type DocstringTag = (&'static str, String);

impl Syntax {
    /// What may follow at the start of the line at `at` in the docstring `format`: the bytes typed of it, and the name
    /// and text of each. `unit` is one step of indentation.
    pub fn python_docstring_tags(
        &self,
        text: &str,
        at: usize,
        format: &str,
        unit: &str,
    ) -> Option<(Range<usize>, Vec<DocstringTag>)> {
        let tags = match format {
            "rest" => REST,
            "epytext" => EPYTEXT,
            "google" => GOOGLE,
            "numpy" => NUMPY,
            _ => return None,
        };
        let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
        let typed = text[start..at].trim_start_matches([' ', '\t']);
        let indent = &text[start..at - typed.len()];
        let marked = matches!(format, "rest" | "epytext");
        if marked && typed.is_empty() {
            return None;
        }
        let lower = typed.to_lowercase();
        let found: Vec<&str> = tags.iter().copied().filter(|tag| tag.to_lowercase().starts_with(&lower)).collect();
        if found.is_empty() {
            return None;
        }
        let inside = self.analyze(&LanguageId::new("python"), text, |_, tree, text| Some(in_docstring(tree, text, at)));
        inside.filter(|inside| *inside)?;
        let insert = |tag: &str| match format {
            "google" => format!("{tag}\n{indent}{unit}"),
            "numpy" => format!("{tag}\n{indent}{}\n{indent}", "-".repeat(tag.len())),
            _ => format!("{tag} "),
        };
        Some((at - typed.len()..at, found.into_iter().map(|tag| (tag, insert(tag))).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(format: &str, marked: &str) -> Vec<&'static str> {
        let at = marked.find('¦').unwrap();
        let text = marked.replacen('¦', "", 1);
        let found = Syntax::new().python_docstring_tags(&text, at, format, "    ");
        found.map(|(_, tags)| tags.into_iter().map(|(tag, _)| tag).collect()).unwrap_or_default()
    }

    #[test]
    fn tags_complete_only_in_docstrings_of_their_format() {
        let of = |line: &str| format!("def f(a):\n    \"\"\"Does it.\n\n    {line}\n    \"\"\"\n    return a\n");
        assert_eq!(found("rest", &of(":r¦")), [":return:", ":rtype:", ":raises"]);
        assert_eq!(found("epytext", &of("@p¦")), ["@param"]);
        assert_eq!(found("google", &of("ar¦")), ["Args:", "Arguments:"]);
        assert_eq!(found("google", &of("see a¦")), ["See Also:"]);
        assert_eq!(found("numpy", &of("¦")).len(), 11);
        assert_eq!(found("rest", &of("x :r¦")), [""; 0]);
        assert_eq!(found("rest", &of("@p¦")), [""; 0]);
        assert_eq!(found("plain", &of(":r¦")), [""; 0]);
        assert_eq!(found("rest", "\"\"\"\n:p¦\n\"\"\"\n"), [":param"]);
        assert_eq!(found("rest", "class A:\n    # x\n    '''\n    :v¦\n    '''\n"), [":var"]);
        for other in [
            "x = \"\"\"\n:p¦\n\"\"\"\n",
            "import a\n\"\"\"\n:p¦\n\"\"\"\n",
            "if a:\n    \"\"\"\n    :p¦\n    \"\"\"\n",
            "f(\"\"\"\n:p¦\n\"\"\")\n",
            "# :p¦\n",
            ":p¦\n",
        ] {
            assert_eq!(found("rest", other), [""; 0], "{other}");
        }
        assert_eq!(found("google", "def f():\n    \"\"\"A.\n    ¦\"\"\"\n"), [""; 0]);
    }

    #[test]
    fn sections_bring_the_line_below_them() {
        let text = "def f():\n    \"\"\"A.\n\n    Ret\n    \"\"\"\n";
        let at = text.find("Ret").unwrap() + 3;
        let insert = |format| Syntax::new().python_docstring_tags(text, at, format, "  ").unwrap().1.remove(0).1;
        assert_eq!(insert("google"), "Returns:\n      ");
        assert_eq!(insert("numpy"), "Returns\n    -------\n    ");
    }
}
