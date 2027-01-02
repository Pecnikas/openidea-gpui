//! Diesel in a Rust file: the tables its `table!` macros describe, and the structs that stand for their rows.

use crate::syntax::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::Node;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DieselColumn {
    /// As the program names it.
    pub name: String,
    /// As the database does.
    pub sql_name: String,
    pub range: Range<usize>,
}

/// `table! { schema.name (id) { id -> Int4, … } }`, or a `view!`, which has no key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DieselTable {
    pub schema: Option<String>,
    pub name: String,
    pub sql_name: String,
    pub range: Range<usize>,
    pub columns: Vec<DieselColumn>,
}

/// A struct with `#[diesel(table_name = …)]` whose derives go by the names of its fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DieselModel {
    /// The last name of the table's path.
    pub table: String,
    pub fields: Vec<DieselColumn>,
}

/// Those that look a column up by its field's name; `Queryable` alone goes by the order.
const BY_NAME: &[&str] = &["Selectable", "Insertable", "AsChangeset", "Identifiable"];

impl Syntax {
    pub fn diesel_tables(&self, text: &str) -> Vec<DieselTable> {
        if !text.contains("table!") && !text.contains("view!") {
            return Vec::new();
        }
        let read = |tree: crate::syntax::ParsedTree<'_>| {
            let mut out = Vec::new();
            each(tree.tree.root_node(), &mut |node| {
                let name = node.child_by_field_name("macro").filter(|_| node.kind() == "macro_invocation");
                let name = name.and_then(|n| text[n.byte_range()].rsplit("::").next());
                if matches!(name, Some("table" | "view")) {
                    let mut cursor = node.walk();
                    let tokens = node.named_children(&mut cursor).find(|n| n.kind() == "token_tree");
                    out.extend(tokens.and_then(|tokens| table(tokens, text)));
                }
            });
            out
        };
        self.with_parsed(&LanguageId::new("rust"), text, &|| false, read).unwrap_or_default()
    }

    pub fn diesel_models(&self, text: &str) -> Vec<DieselModel> {
        if !text.contains("table_name") {
            return Vec::new();
        }
        let read = |tree: crate::syntax::ParsedTree<'_>| {
            let mut out = Vec::new();
            each(tree.tree.root_node(), &mut |node| {
                out.extend(Some(node).filter(|n| n.kind() == "struct_item").and_then(|n| model(n, text)));
            });
            out
        };
        self.with_parsed(&LanguageId::new("rust"), text, &|| false, read).unwrap_or_default()
    }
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

/// `value` of `key = "value"`, or of `key = value`, in an attribute.
fn attribute_value<'a>(attribute: &'a str, key: &str) -> Option<&'a str> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    attribute.match_indices(key).find_map(|(i, _)| {
        if attribute[..i].ends_with(word) {
            return None;
        }
        let rest = attribute[i + key.len()..].trim_start().strip_prefix('=')?.trim_start();
        match rest.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next(),
            None => Some(rest[..rest.find([',', ')', ']']).unwrap_or(rest.len())].trim()),
        }
    })
}

fn plain(name: &str) -> String {
    name.trim_start_matches("r#").to_owned()
}

fn table(tokens: Node, text: &str) -> Option<DieselTable> {
    let of = |n: &Node| &text[n.byte_range()];
    let mut cursor = tokens.walk();
    let parts: Vec<Node> = tokens.children(&mut cursor).collect();
    let trees: Vec<usize> = (0..parts.len()).filter(|&i| parts[i].kind() == "token_tree").collect();
    let body = *trees.iter().rev().find(|&&i| of(&parts[i]).starts_with('{'))?;
    // The name is the last one before the primary key or the columns; its schema stands before a dot.
    let names: Vec<&Node> = parts[..body].iter().filter(|n| n.kind() == "identifier").collect();
    let before = trees.iter().rev().find(|&&i| i < body && of(&parts[i]).starts_with('('));
    let end = parts[*before.unwrap_or(&body)].start_byte();
    // `use diesel::sql_types::*;` comes first, and attributes are token trees of their own.
    let from = parts[..body].iter().rev().find(|n| n.end_byte() <= end && of(n) == ";").map_or(0, |n| n.end_byte());
    let own: Vec<&Node> = names.into_iter().filter(|n| n.start_byte() >= from && n.end_byte() <= end).collect();
    let name = own.last()?;
    let attributes = parts[..body].iter().filter(|n| n.kind() == "token_tree" && of(n).starts_with('['));
    let sql_name = attributes.filter_map(|n| attribute_value(of(n), "sql_name")).next_back();
    let schema =
        own.len().checked_sub(2).map(|i| own[i]).filter(|s| text[s.end_byte()..name.start_byte()].trim() == ".");
    Some(DieselTable {
        schema: schema.map(|s| plain(of(s))),
        name: plain(of(name)),
        sql_name: sql_name.map_or_else(|| plain(of(name)), str::to_owned),
        range: name.byte_range(),
        columns: columns(parts[body], text),
    })
}

/// `id -> Int4, #[sql_name = "type"] kind -> Text,`
fn columns(body: Node, text: &str) -> Vec<DieselColumn> {
    let of = |n: &Node| &text[n.byte_range()];
    let mut cursor = body.walk();
    let parts: Vec<Node> = body.children(&mut cursor).collect();
    let mut out = Vec::new();
    let mut sql_name = None;
    for (i, part) in parts.iter().enumerate() {
        if part.kind() == "token_tree" && of(part).starts_with('[') {
            sql_name = attribute_value(of(part), "sql_name").or(sql_name);
        } else if parts.get(i + 1).is_some_and(|next| of(next) == "->") {
            let name = plain(of(part));
            let sql_name = sql_name.take().map_or_else(|| name.clone(), str::to_owned);
            out.push(DieselColumn { name, sql_name, range: part.byte_range() });
        }
    }
    out
}

/// The attributes above an item or a field, and those that a `cfg_attr` adds: `#[cfg_attr(feature = "db", derive(Row))]`
/// counts as `#[derive(Row)]`.
pub(crate) fn attributes(item: Node, text: &str) -> Vec<String> {
    let above = std::iter::successors(item.prev_named_sibling(), |n| n.prev_named_sibling())
        .take_while(|n| matches!(n.kind(), "attribute_item" | "line_comment" | "block_comment"))
        .filter(|n| n.kind() == "attribute_item");
    let mut out = Vec::new();
    for attribute in above.map(|n| &text[n.byte_range()]) {
        let conditional = attribute.strip_prefix("#[cfg_attr(").and_then(|a| a.trim_end().strip_suffix(")]"));
        let Some(inner) = conditional else {
            out.push(attribute.to_owned());
            continue;
        };
        let (mut depth, mut quoted, mut from, mut parts) = (0i32, false, 0, Vec::new());
        for (at, c) in inner.char_indices() {
            match c {
                '"' => quoted = !quoted,
                _ if quoted => {}
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ',' if depth == 0 => {
                    parts.push(&inner[from..at]);
                    from = at + 1;
                }
                _ => {}
            }
        }
        parts.push(&inner[from..]);
        // The first one is the condition.
        out.extend(parts.iter().skip(1).map(|p| p.trim()).filter(|p| !p.is_empty()).map(|p| format!("#[{p}]")));
    }
    out
}

fn model(item: Node, text: &str) -> Option<DieselModel> {
    let all = attributes(item, text);
    let is_diesel = |a: &&String| a.starts_with("#[diesel(");
    let table = all.iter().filter(is_diesel).find_map(|a| attribute_value(a, "table_name"))?;
    let words = |a: &str| a.split(|c: char| !c.is_alphanumeric()).any(|w| BY_NAME.contains(&w));
    if !all.iter().any(|a| a.starts_with("#[derive(") && words(a)) {
        return None;
    }
    let body = item.child_by_field_name("body").filter(|b| b.kind() == "field_declaration_list")?;
    let mut cursor = body.walk();
    let fields = body.named_children(&mut cursor).filter(|f| f.kind() == "field_declaration");
    let field = |f: Node| {
        let own = attributes(f, text);
        let own: Vec<&String> = own.iter().filter(is_diesel).collect();
        // An embedded struct, an expression or a skipped field is no column.
        if own.iter().any(|a| ["embed", "select_expression", "skip"].iter().any(|word| a.contains(word))) {
            return None;
        }
        let name = f.child_by_field_name("name")?;
        let column = own.iter().find_map(|a| attribute_value(a, "column_name")).unwrap_or(&text[name.byte_range()]);
        let column = plain(column);
        Some(DieselColumn { name: column.clone(), sql_name: column, range: name.byte_range() })
    };
    let table = plain(table.rsplit("::").next().unwrap_or(table).trim());
    Some(DieselModel { table, fields: fields.filter_map(field).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_of_a_cfg_attr_count_too() {
        let text = "#[derive(Debug)]\n#[cfg_attr(\n  feature = \"full, db\",\n  derive(Queryable, Selectable), diesel(table_name = crate::schema::users),\n)]\n\
                    struct User {\n  id: i32,\n  #[cfg_attr(feature = \"full\", diesel(column_name = kind))]\n  sort: i32,\n  #[cfg_attr(feature = \"full\", diesel(embed))]\n  more: More,\n}\n";
        let models = Syntax::new().diesel_models(text);
        assert_eq!(models.len(), 1);
        let fields: Vec<_> = models[0].fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!((models[0].table.as_str(), fields), ("users", vec!["id", "kind"]));
        let text = "#[cfg_attr(feature = \"db\", derive(sqlx::FromRow), sqlx(rename_all = \"camelCase\"))]\nstruct Row { first_name: String }\n";
        assert_eq!(Syntax::new().sqlx_structs(text)[0].columns, ["firstName"]);
    }

    #[test]
    fn tables_have_their_columns_schema_and_names_in_the_database() {
        let text = "// @generated\ndiesel::table! {\n    use diesel::sql_types::*;\n    use crate::types::Mood;\n\n    /// People.\n    users (id) {\n        id -> Int4,\n        #[max_length = 20]\n        name -> Varchar,\n        /// What it is.\n        #[sql_name = \"type\"]\n        kind -> Nullable<Text>,\n    }\n}\n\ntable! {\n    #[sql_name = \"log-lines\"]\n    audit.lines (at, who) {\n        at -> Timestamp,\n        who -> Array<Nullable<Text>>,\n    }\n}\ndiesel::joinable!(lines -> users (who));\n";
        let found = Syntax::new().diesel_tables(text);
        let shown = |t: &DieselTable| {
            assert_eq!(&text[t.range.clone()], t.name);
            let columns: Vec<_> = t.columns.iter().map(|c| format!("{}={}", c.name, c.sql_name)).collect();
            format!("{:?} {} {} {}", t.schema.as_deref(), t.name, t.sql_name, columns.join(" "))
        };
        assert_eq!(
            found.iter().map(shown).collect::<Vec<_>>(),
            ["None users users id=id name=name kind=type", "Some(\"audit\") lines log-lines at=at who=who",]
        );
    }

    /// What `diesel print-schema --include-views` writes since Diesel 2.3.
    #[test]
    fn a_view_is_a_table_without_a_key() {
        let text = "diesel::view! {\n    big_orders {\n        id -> Nullable<Int8>,\n    }\n}\ndiesel::view! {\n    audit.totals {\n        n -> Int8,\n    }\n}\n";
        let found = Syntax::new().diesel_tables(text);
        let shown: Vec<_> = found.iter().map(|t| (t.schema.as_deref(), t.name.as_str(), t.columns.len())).collect();
        assert_eq!(shown, [(None, "big_orders", 1), (Some("audit"), "totals", 1)]);
    }

    #[test]
    fn models_have_the_columns_their_fields_stand_for() {
        let text = "#[derive(Queryable, Selectable)]\n#[diesel(table_name = crate::schema::users)]\n#[diesel(check_for_backend(diesel::pg::Pg))]\npub struct User {\n    pub id: i32,\n    /// Its name.\n    #[diesel(column_name = name)]\n    pub title: String,\n    #[diesel(embed)]\n    pub address: Address,\n    pub r#type: String,\n}\n#[derive(Queryable)]\n#[diesel(table_name = users)]\nstruct ByOrder { a: i32 }\n#[derive(Insertable)]\n#[diesel(table_name = users)]\nstruct Pair(i32, i32);\n";
        let found = Syntax::new().diesel_models(text);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].table, "users");
        let fields: Vec<_> = found[0].fields.iter().map(|f| (f.name.as_str(), &text[f.range.clone()])).collect();
        assert_eq!(fields, [("id", "id"), ("name", "title"), ("type", "r#type")]);
    }
}
