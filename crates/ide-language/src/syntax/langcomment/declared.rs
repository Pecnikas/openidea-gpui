//! What the declarations of a file tell of its names: the type parameters of Java, where they are declared and used, its
//! static fields, and the constants of Go where they are used. To the grammar these are names like any other.

use super::children;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use tree_sitter::Node;

/// What a name is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Declared {
    TypeParameter,
    /// Java's `static final` field, Go's `const`.
    Constant,
    StaticField,
}

/// The names of `language` its declarations tell more of than the grammar, in the order of the text.
pub fn declared_names(language: &str, root: Node, text: &str) -> Vec<(Range<usize>, Declared)> {
    if text.len() > super::MAX_TEXT {
        return Vec::new();
    }
    let mut found = match language {
        "java" => java(root, text),
        "go" => go(root, text),
        _ => Vec::new(),
    };
    found.sort_by_key(|(range, _)| range.start);
    found
}

fn java(root: Node, text: &str) -> Vec<(Range<usize>, Declared)> {
    /// The type parameters of a declaration, and the scope around it.
    struct Scope<'a>(Vec<&'a str>, Option<usize>);
    let mut scopes: Vec<Scope> = Vec::new();
    let mut found = Vec::new();
    let mut open = vec![(root, None)];
    while let Some((node, scope)) = open.pop() {
        let parameters = children(node).filter(|c| c.kind() == "type_parameters").flat_map(children);
        let names: Vec<&str> = parameters
            .filter_map(|p| children(p).find(|c| matches!(c.kind(), "type_identifier" | "identifier")))
            .map(|name| &text[name.byte_range()])
            .collect();
        let scope = if names.is_empty() {
            scope
        } else {
            scopes.push(Scope(names, scope));
            Some(scopes.len() - 1)
        };
        if let Some(kind) = field_kind(node) {
            let declared = children(node).filter(|c| c.kind() == "variable_declarator");
            found.extend(declared.filter_map(|d| Some((d.child_by_field_name("name")?.byte_range(), kind))));
        }
        let parameter = node.kind() == "type_parameter";
        let mut before = "";
        for child in children(node) {
            let previous = std::mem::replace(&mut before, child.kind());
            let type_name = child.kind() == "type_identifier" || parameter && child.kind() == "identifier";
            if child.child_count() > 0 {
                open.push((child, scope));
            } else if type_name && previous != "." {
                let word = &text[child.byte_range()];
                let mut at: Option<usize> = scope;
                let known = std::iter::from_fn(|| {
                    let Scope(names, outer) = scopes.get(at?)?;
                    at = *outer;
                    Some(names.contains(&word))
                });
                if known.into_iter().any(|own| own) {
                    found.push((child.byte_range(), Declared::TypeParameter));
                }
            }
        }
    }
    found
}

/// What the fields that `node` declares are; `None` when they belong to an object.
fn field_kind(node: Node) -> Option<Declared> {
    match node.kind() {
        "constant_declaration" => Some(Declared::Constant),
        "field_declaration" => {
            let modifiers = children(node).find(|c| c.kind() == "modifiers")?;
            let has = |word: &str| children(modifiers).any(|m| m.kind() == word);
            has("static").then(|| if has("final") { Declared::Constant } else { Declared::StaticField })
        }
        _ => None,
    }
}

fn go(root: Node, text: &str) -> Vec<(Range<usize>, Declared)> {
    // The constants, and where each is known: the block it is declared in, or the whole file.
    let mut constants: HashMap<&str, Vec<Range<usize>>> = HashMap::new();
    let mut others: HashSet<&str> = HashSet::new();
    let mut names = Vec::new();
    let mut open = vec![(root, root.byte_range())];
    while let Some((node, block)) = open.pop() {
        let block = if node.kind() == "block" { node.byte_range() } else { block };
        let word = |n: Node| &text[n.byte_range()];
        let declares = match node.kind() {
            "const_spec" | "var_spec" | "parameter_declaration" | "variadic_parameter_declaration" => "name",
            "short_var_declaration" | "range_clause" => "left",
            _ => "",
        };
        let mut cursor = node.walk();
        for declared in node.children_by_field_name(declares, &mut cursor).filter(|_| !declares.is_empty()) {
            let all = children(declared).filter(|c| c.kind() == "identifier").chain([declared]);
            for name in all.filter(|n| n.kind() == "identifier") {
                if node.kind() == "const_spec" {
                    constants.entry(word(name)).or_default().push(block.clone());
                } else {
                    others.insert(word(name));
                }
            }
        }
        // `Limits{max: 1}`: a field, not the constant of that name.
        let key = (node.kind() == "keyed_element").then(|| node.child(0)).flatten().map(|k| k.id());
        for child in children(node).filter(|c| key != Some(c.id())) {
            if child.kind() == "identifier" {
                names.push(child);
            } else if child.child_count() > 0 {
                open.push((child, block.clone()));
            }
        }
    }
    // A name that is also a variable somewhere may stand for either.
    constants.retain(|name, _| !others.contains(name));
    let known = |n: &Node| {
        constants.get(&text[n.byte_range()]).is_some_and(|all| all.iter().any(|block| block.contains(&n.start_byte())))
    };
    names.iter().filter(|n| known(n)).map(|n| (n.byte_range(), Declared::Constant)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Syntax;
    use ide_core::LanguageId;

    fn names(language: &str, text: &str) -> String {
        let read = |p: crate::ParsedTree<'_>| declared_names(language, p.tree.root_node(), text);
        let found = Syntax::new().with_parsed(&LanguageId::new(language), text, &|| false, read).unwrap();
        let letter = |kind| match kind {
            Declared::TypeParameter => "T",
            Declared::Constant => "C",
            Declared::StaticField => "S",
        };
        let line = |at: usize| text[..at].matches('\n').count() + 1;
        let shown =
            found.into_iter().map(|(r, kind)| format!("{}:{}{}", &text[r.clone()], letter(kind), line(r.start)));
        shown.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn java_type_parameters_and_static_fields() {
        let text = "class Cart<T extends Line> {\n  static final int MAX = 1, MIN = 0; static int count; final int own = 2;\n  List<T> all; T first; other.T no;\n  <R> R map(Function<T, R> f) { R r = f.apply(first); return r; }\n  R none;\n}\ninterface I { int SIZE = 3; T not(); }\n";
        assert_eq!(names("java", text), "T:T1 MAX:C2 MIN:C2 count:S2 T:T3 T:T3 R:T4 R:T4 T:T4 R:T4 R:T4 SIZE:C7");
    }

    #[test]
    fn go_constants_where_they_are_used() {
        let text = "package a\nconst max = 1\nconst (\n  low, high = 1, 2\n  used = 3\n)\nfunc f(used int) int {\n  const inner = max\n  x := Limits{max: low}\n  return inner + x.high + high + used\n}\nvar y = inner\n";
        assert_eq!(names("go", text), "max:C2 low:C4 high:C4 inner:C8 max:C8 low:C9 inner:C10 high:C10");
    }
}
