//! sqlx's `FromRow` in Rust files: the structs a row is read into, and the queries that name one.

use super::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::Node;

/// A struct that derives `FromRow` and the columns a row must have for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlxStruct {
    pub name: String,
    pub columns: Vec<String>,
}

/// `query_as::<_, User>("SELECT …")`: the struct's name, where it is written, and the query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SqlxQuery {
    pub name: String,
    pub range: Range<usize>,
    pub sql: String,
}

fn each<'t>(root: Node<'t>, visit: &mut impl FnMut(Node<'t>)) {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        visit(node);
        let mut cursor = node.walk();
        let children: Vec<Node> = node.named_children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
}

/// `value` of `key = "value"` in an attribute.
fn attribute_value<'a>(attribute: &'a str, key: &str) -> Option<&'a str> {
    attribute.match_indices(key).find_map(|(i, _)| {
        if attribute[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let rest = attribute[i + key.len()..].trim_start().strip_prefix('=')?.trim_start().strip_prefix('"')?;
        rest.split('"').next()
    })
}

fn has_word(attribute: &str, word: &str) -> bool {
    attribute.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == word)
}

fn attributes<'t>(item: Node<'t>, text: &'t str) -> impl Iterator<Item = &'t str> {
    std::iter::successors(item.prev_named_sibling(), |n| n.prev_named_sibling())
        .take_while(|n| matches!(n.kind(), "attribute_item" | "line_comment" | "block_comment"))
        .filter(|n| n.kind() == "attribute_item")
        .map(|n| &text[n.byte_range()])
}

/// A field's name under sqlx's `rename_all`.
fn renamed(name: &str, case: Option<&str>) -> Option<String> {
    let capital = |w: &str| w[..1].to_uppercase() + &w[1..];
    let words = || name.split('_').filter(|w| !w.is_empty());
    Some(match case {
        None | Some("snake_case") => name.to_owned(),
        Some("lowercase") => name.to_lowercase(),
        Some("UPPERCASE") => name.to_uppercase(),
        Some("SCREAMING_SNAKE_CASE") => name.to_uppercase(),
        Some("kebab-case") => name.replace('_', "-"),
        Some("camelCase") => words().enumerate().map(|(i, w)| if i == 0 { w.to_owned() } else { capital(w) }).collect(),
        Some("PascalCase") => words().map(capital).collect(),
        Some(_) => return None,
    })
}

fn structure(item: Node, text: &str) -> Option<SqlxStruct> {
    if !attributes(item, text).any(|a| a.starts_with("#[derive(") && has_word(a, "FromRow")) {
        return None;
    }
    let is_sqlx = |a: &&str| a.starts_with("#[sqlx(");
    let all: Vec<&str> = attributes(item, text).filter(is_sqlx).collect();
    // Every field may be missing.
    if all.iter().any(|a| has_word(a, "default")) {
        return None;
    }
    let case = all.iter().find_map(|a| attribute_value(a, "rename_all"));
    let name = text[item.child_by_field_name("name")?.byte_range()].to_owned();
    let body = item.child_by_field_name("body").filter(|b| b.kind() == "field_declaration_list")?;
    let mut cursor = body.walk();
    let mut columns = Vec::new();
    for field in body.named_children(&mut cursor).filter(|f| f.kind() == "field_declaration") {
        let own: Vec<&str> = attributes(field, text).filter(is_sqlx).collect();
        // The columns of a flattened struct are its own.
        if own.iter().any(|a| ["default", "skip", "flatten"].iter().any(|w| has_word(a, w))) {
            continue;
        }
        let name = text[field.child_by_field_name("name")?.byte_range()].trim_start_matches("r#");
        let own = own.iter().find_map(|a| attribute_value(a, "rename")).map(str::to_owned);
        columns.push(own.or_else(|| renamed(name, case))?);
    }
    Some(SqlxStruct { name, columns })
}

/// The struct a call of `query_as` names and its query, when that is one string that is written out.
fn query(call: Node, text: &str) -> Option<SqlxQuery> {
    let callee = call.child_by_field_name("function").filter(|f| f.kind() == "generic_function")?;
    let function = &text[callee.child_by_field_name("function")?.byte_range()];
    if !matches!(function.rsplit("::").next(), Some("query_as" | "query_as_with")) {
        return None;
    }
    let types = callee.child_by_field_name("type_arguments")?;
    let mut cursor = types.walk();
    // `query_as::<_, User>`, or `query_as::<_, User, _>` of older versions.
    let row = types.named_children(&mut cursor).nth(1)?;
    let name = match row.kind() {
        "type_identifier" => row,
        "scoped_type_identifier" => row.child_by_field_name("name")?,
        _ => return None,
    };
    let mut query = call.child_by_field_name("arguments")?.named_child(0)?;
    if query.kind() == "reference_expression" {
        query = query.child_by_field_name("value")?;
    }
    let source = matches!(query.kind(), "string_literal" | "raw_string_literal").then(|| &text[query.byte_range()])?;
    let (open, close) = (source.find('"')?, source.rfind('"')?);
    let mut sql = source.get(open + 1..close)?.to_owned();
    if query.kind() == "string_literal" {
        sql = sql
            .replace("\\\r\n", " ")
            .replace("\\\n", " ")
            .replace("\\n", " ")
            .replace("\\t", " ")
            .replace("\\\"", "\"");
    }
    Some(SqlxQuery { name: text[name.byte_range()].to_owned(), range: name.byte_range(), sql })
}

impl Syntax {
    pub fn sqlx_structs(&self, text: &str) -> Vec<SqlxStruct> {
        if !text.contains("FromRow") {
            return Vec::new();
        }
        let read = |tree: super::ParsedTree<'_>| {
            let mut out = Vec::new();
            each(tree.tree.root_node(), &mut |node| {
                out.extend(Some(node).filter(|n| n.kind() == "struct_item").and_then(|n| structure(n, text)));
            });
            out
        };
        self.with_parsed(&LanguageId::new("rust"), text, &|| false, read).unwrap_or_default()
    }

    pub fn sqlx_queries(&self, text: &str) -> Vec<SqlxQuery> {
        if !text.contains("query_as") {
            return Vec::new();
        }
        let read = |tree: super::ParsedTree<'_>| {
            let mut out = Vec::new();
            each(tree.tree.root_node(), &mut |node| {
                out.extend(Some(node).filter(|n| n.kind() == "call_expression").and_then(|n| query(n, text)));
            });
            out
        };
        self.with_parsed(&LanguageId::new("rust"), text, &|| false, read).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_columns_a_row_must_have() {
        let text = "#[derive(Debug, sqlx::FromRow)]\nstruct User {\n    id: i64,\n    #[sqlx(rename = \"full_name\")]\n    name: String,\n    \
                    #[sqlx(default)]\n    note: Option<String>,\n    #[sqlx(flatten)]\n    address: Address,\n    r#type: String,\n}\n\
                    #[derive(FromRow)]\n#[sqlx(rename_all = \"camelCase\")]\nstruct Page { page_size: i64 }\n\
                    #[derive(FromRow)]\n#[sqlx(default)]\nstruct Loose { a: i64 }\n#[derive(FromRow)]\nstruct Pair(i64, i64);\n\
                    #[derive(Clone)]\nstruct Other { b: i64 }\n";
        let found = Syntax::new().sqlx_structs(text);
        let shown: Vec<_> = found.iter().map(|s| format!("{}: {}", s.name, s.columns.join(" "))).collect();
        assert_eq!(shown, ["User: id full_name type", "Page: pageSize"]);
    }

    #[test]
    fn queries_with_the_struct_they_are_read_into() {
        let text = "fn f() {\n    sqlx::query_as::<_, models::User>(\"SELECT id, \\\"n\\\" \\\n  FROM users\").bind(1);\n    \
                    query_as::<Postgres, Page>(&r#\"SELECT \"a\"\"#);\n    query_as::<_, (i64, String)>(\"SELECT 1\");\n    \
                    query_as::<_, User>(&sql);\n    query_as(\"SELECT 1\");\n}\n";
        let found = Syntax::new().sqlx_queries(text);
        let shown: Vec<_> = found.iter().map(|q| (q.name.as_str(), &text[q.range.clone()], q.sql.as_str())).collect();
        assert_eq!(shown, [("User", "User", "SELECT id, \"n\"    FROM users"), ("Page", "Page", "SELECT \"a\"")]);
        let windows = text.replace('\n', "\r\n");
        assert_eq!(Syntax::new().sqlx_queries(&windows)[0].sql, "SELECT id, \"n\"    FROM users");
    }
}
