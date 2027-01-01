//! What Generate needs of a Rust struct: its fields, the methods it has and the impl the generated ones go into.

use crate::LanguageId;
use crate::syntax::Syntax;
use crate::syntax::rewrites::{all_children, ancestors};
use std::collections::HashSet;
use std::ops::Range;
use tree_sitter::Node;

#[derive(Clone, Debug, PartialEq)]
pub struct RustField {
    pub name: String,
    pub ty: String,
    pub range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RustStruct {
    /// Where rust-analyzer offers its assists for all the fields: from the name to the closing brace.
    pub range: Range<usize>,
    pub fields: Vec<RustField>,
    /// The functions of all the struct's inherent impls, without `r#`.
    pub taken: HashSet<String>,
    /// The inherent impl Generate was invoked in.
    pub target: Option<RustImpl>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RustImpl {
    /// The blank text in front of the closing brace.
    gap: Range<usize>,
    empty: bool,
    /// The indentation of the impl.
    indent: String,
}

impl RustImpl {
    /// The edit that adds `methods` at the end of the impl.
    pub fn insertion(&self, methods: &[String], unit: &str) -> (Range<usize>, String) {
        let body: Vec<String> = methods.iter().map(|m| format!("{}{unit}{m}", self.indent)).collect();
        let lead = if self.empty { "\n" } else { "\n\n" };
        (self.gap.clone(), format!("{lead}{}\n{}", body.join("\n\n"), self.indent))
    }
}

fn is_item(node: Node) -> bool {
    matches!(node.kind(), "struct_item" | "impl_item")
}

fn closed(list: Node) -> bool {
    all_children(list).last().is_some_and(|n| n.kind() == "}" && !n.is_missing())
}

/// The name of the type of an impl without a trait.
fn impl_name(item: Node) -> Option<Node> {
    if item.kind() != "impl_item" || item.child_by_field_name("trait").is_some() {
        return None;
    }
    let ty = item.child_by_field_name("type")?;
    let name = if ty.kind() == "generic_type" { ty.child_by_field_name("type")? } else { ty };
    (name.kind() == "type_identifier").then_some(name)
}

/// The name a type parameter, a lifetime or a constant declares.
fn parameter(node: Node) -> Option<Node> {
    if matches!(node.kind(), "type_identifier" | "lifetime" | "identifier") {
        return Some(node);
    }
    let inner = node.child_by_field_name("name").or_else(|| node.child_by_field_name("left"));
    parameter(inner.or_else(|| node.named_child(0))?)
}

/// The generated signatures use the struct's parameter names, so not in a specialization or an impl that gives those
/// parameters other names.
fn same_parameters(item: Node, on: Node, text: &str) -> bool {
    let arguments = on.child_by_field_name("type").and_then(|t| t.child_by_field_name("type_arguments"));
    let (parameters, arguments) = match (item.child_by_field_name("type_parameters"), arguments) {
        (Some(parameters), Some(arguments)) => (parameters, arguments),
        (parameters, arguments) => return parameters.is_none() && arguments.is_none(),
    };
    let names: Vec<&str> = all_children(parameters)
        .into_iter()
        .filter(|n| n.is_named() && !n.kind().ends_with("comment") && n.kind() != "attribute_item")
        .filter_map(|n| Some(&text[parameter(n)?.byte_range()]))
        .collect();
    let given = &text[arguments.start_byte() + 1..arguments.end_byte() - 1];
    let given: String = given.chars().filter(|c| !c.is_whitespace()).collect();
    given.strip_suffix(',').unwrap_or(&given) == names.join(",")
}

fn read(root: Node, text: &str, selection: Range<usize>) -> Option<RustStruct> {
    let of = |n: Node| &text[n.byte_range()];
    // A selection of whole lines can start on an attribute and end after the newline.
    let from = selection.start;
    let end = from + text[selection].trim_end().len();
    let inner = if end == from {
        root.descendant_for_byte_range(end, (end + 1).min(text.len()))?
    } else {
        root.descendant_for_byte_range(end - 1, end)?
    };
    let item = ancestors(inner).find(|n| is_item(*n))?;
    let attributes = std::iter::successors(item.prev_sibling(), Node::prev_sibling);
    let outer = attributes.take_while(|n| n.kind() == "attribute_item").last().unwrap_or(item);
    if from < outer.start_byte() && !text[from..outer.start_byte()].trim().is_empty() {
        return None;
    }
    let is_struct = item.kind() == "struct_item";
    let name = of(if is_struct { item.child_by_field_name("name")? } else { impl_name(item)? });
    let siblings = all_children(item.parent()?);
    let named = |n: &Node| n.kind() == "struct_item" && n.child_by_field_name("name").is_some_and(|n| of(n) == name);
    let of_name = if is_struct { item } else { siblings.iter().copied().find(named)? };
    let id = of_name.child_by_field_name("name")?;
    let list = of_name.child_by_field_name("body").filter(|b| b.kind() == "field_declaration_list" && closed(*b))?;
    // A selection of some fields is asked about as it is.
    if is_struct && from < list.start_byte() && end > list.start_byte() && end < list.end_byte() {
        return None;
    }
    if !is_struct && !same_parameters(of_name, item, text) {
        return None;
    }
    let field = |n: Node| {
        let name = of(n.child_by_field_name("name")?).to_owned();
        let start = n.start_byte();
        Some(RustField { name, ty: of(n.child_by_field_name("type")?).to_owned(), range: start..n.end_byte() })
    };
    let fields = all_children(list).into_iter().filter(|n| n.kind() == "field_declaration");
    let fields = fields.map(field).collect::<Option<Vec<_>>>().filter(|f| !f.is_empty())?;
    let target = match is_struct {
        true => None,
        false => {
            let body = item.child_by_field_name("body").filter(|b| closed(*b))?;
            let children = all_children(body);
            let [.., last, close] = children[..] else { return None };
            let line = &text[text[..body.start_byte()].rfind('\n').map_or(0, |i| i + 1)..];
            let indent = line[..line.len() - line.trim_start_matches([' ', '\t']).len()].to_owned();
            // A line comment holds its newline.
            let last_end = last.start_byte() + of(last).trim_end().len();
            Some(RustImpl { gap: last_end..close.start_byte(), empty: last.kind() == "{", indent })
        }
    };
    let bodies = siblings.iter().filter(|n| impl_name(**n).is_some_and(|n| of(n) == name));
    let taken = bodies
        .filter_map(|n| n.child_by_field_name("body"))
        .flat_map(all_children)
        .filter(|n| n.kind() == "function_item")
        .filter_map(|n| Some(of(n.child_by_field_name("name")?).trim_start_matches("r#").to_owned()))
        .collect();
    let start = if (id.start_byte()..id.end_byte()).contains(&from) { from } else { id.start_byte() };
    Some(RustStruct { range: start..list.end_byte(), fields, taken, target })
}

impl Syntax {
    /// The struct with named fields at `selection`: on it, on one of its fields or in an inherent impl of it.
    pub fn rust_struct(&self, text: &str, selection: Range<usize>) -> Option<RustStruct> {
        self.analyze(&LanguageId::new("rust"), text, |_, tree, text| read(tree.root_node(), text, selection))
    }

    /// The functions in generated `code`, which may be in an impl.
    pub fn rust_functions(&self, code: &str) -> Vec<Range<usize>> {
        let found = self.analyze(&LanguageId::new("rust"), code, |_, tree, _| {
            let root = tree.root_node();
            let item = all_children(root).into_iter().find(|n| n.kind() == "impl_item");
            let scope = item.and_then(|n| n.child_by_field_name("body")).unwrap_or(root);
            Some(all_children(scope).iter().filter(|n| n.kind() == "function_item").map(Node::byte_range).collect())
        });
        found.unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECORD: &str = "pub struct Book { title: String, pages: u32, tags: Vec<String> }";

    /// `source` with the caret at `|`, or the selection between two.
    fn at(source: &str) -> Option<RustStruct> {
        let from = source.find('|').unwrap();
        let text = source.replacen('|', "", 1);
        let to = text.find('|').unwrap_or(from);
        Syntax::new().rust_struct(&text.replace('|', ""), from..to)
    }

    #[test]
    fn a_struct_its_fields_and_its_impls_offer_the_same() {
        for source in [
            RECORD.replace("Book", "Bo|ok"),
            RECORD.replace("pages", "pa|ges"),
            format!("|#[derive(Debug)]\n{RECORD}\n|"),
            format!("{RECORD}\nimpl Clone for Book {{}}\nimpl Book {{|}}"),
        ] {
            let found = at(&source).unwrap_or_else(|| panic!("{source}"));
            let fields: Vec<_> = found.fields.iter().map(|f| (f.name.as_str(), f.ty.as_str())).collect();
            assert_eq!(fields, [("title", "String"), ("pages", "u32"), ("tags", "Vec<String>")], "{source}");
            assert_eq!(found.target.is_some(), source.contains("impl"), "{source}");
        }
        let generic = "struct A<'a, T: Copy, const N: usize> { a: &'a [T; N] }\n";
        assert!(at(&format!("{generic}impl<'a, T: Copy, const N: usize> A<'a, T, N> {{ | }}")).is_some());
    }

    #[test]
    fn nothing_is_read_where_the_methods_would_not_fit() {
        for source in [
            "struct A(|u32);",
            "struct A {|}",
            "struct A { a: |u32",
            "enum A { |B }",
            "|fn a() {}",
            "struct A { a: u32 }\nimpl B for A {|}",
            "struct A<T> { a: T }\nimpl A<u32> {|}",
            "struct A<T, U> { a: T, b: U }\nimpl<T, U> A<U, T> {|}",
            "impl A {|}",
            "|fn b() {}\nstruct A { a: u32 }|",
            "struct |A { a: u32,| b: u32 }",
        ] {
            assert_eq!(at(source), None, "{source}");
        }
    }

    #[test]
    fn functions_go_to_the_end_of_the_impl_and_count_in_every_one() {
        let source =
            format!("{RECORD}\nimpl Book {{ fn r#title() {{}} }}\nmod m {{\n}}\nimpl Book {{\n    fn a() {{}}\n|}}");
        let found = at(&source).unwrap();
        assert!(found.taken.contains("title") && found.taken.contains("a") && found.taken.len() == 2);
        let (range, new) = found.target.unwrap().insertion(&["fn b() {}".into(), "fn c() {}".into()], "    ");
        let mut text = source.replace('|', "");
        text.replace_range(range, &new);
        assert!(text.ends_with("impl Book {\n    fn a() {}\n\n    fn b() {}\n\n    fn c() {}\n}"), "{text}");
        let commented = at(&format!("{RECORD}\n  impl Book {{ // note\n|  }}")).unwrap();
        let (range, new) = commented.target.unwrap().insertion(&["fn b() {}".into()], "  ");
        assert_eq!((range.len(), new.as_str()), (3, "\n\n    fn b() {}\n  "));
    }

    #[test]
    fn generated_functions_are_found_with_and_without_an_impl() {
        let syntax = Syntax::new();
        for code in ["\n\nimpl A {\n    fn a() {}\n\n    fn b() {}\n}", "\n    fn a() {}\n\n    fn b() {}\n"] {
            let found: Vec<_> = syntax.rust_functions(code).into_iter().map(|r| &code[r]).collect();
            assert_eq!(found, ["fn a() {}", "fn b() {}"]);
        }
    }
}
