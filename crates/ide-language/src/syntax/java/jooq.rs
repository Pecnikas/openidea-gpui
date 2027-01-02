//! jOOQ's generated names in Kotlin (`ORDERS`, `Tables.ORDERS.STATUS`, `DSL.name("orders")`) and what the classes the
//! code generator writes, in Kotlin or Java, call them in the database.

use crate::syntax::langcomment::{Host, children};
use crate::syntax::sql::calls::{call_of, is_jooq, statically_imported};
use crate::syntax::{LanguageId, Syntax};
use regex::Regex;
use std::sync::LazyLock;
use tree_sitter::Node;

/// What the caret is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JooqReference {
    /// A generated name: the packages it can come from, one by its import, several by star imports.
    Generated { packages: Vec<String>, table: String, column: Option<String> },
    /// A name written out, outermost part first.
    Named { parts: Vec<String>, kind: JooqName },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JooqName {
    Table,
    Column,
    /// `DSL.name("a")` alone.
    Unknown,
}

/// The database's names in a generated table class.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JooqTable {
    pub name: String,
    /// The constant of its schema: `PUBLIC`.
    pub schema: Option<String>,
    /// The members and the columns they stand for.
    pub columns: Vec<(String, String)>,
}

impl Syntax {
    /// The jOOQ table or column at the byte `caret` of a Kotlin file.
    pub fn jooq_reference(&self, text: &str, caret: usize) -> Option<JooqReference> {
        let read = |p: crate::ParsedTree<'_>| {
            let root = p.tree.root_node();
            [Some(caret), caret.checked_sub(1)].into_iter().flatten().find_map(|at| {
                let node = root.descendant_for_byte_range(at, at + 1).filter(|_| at < text.len())?;
                match node.kind() {
                    "identifier" => generated(node, text),
                    _ => named(node, text),
                }
            })
        };
        self.with_parsed(&LanguageId::new("kotlin"), text, &|| false, read).ok()?
    }
}

fn plain<'a>(node: Node, text: &'a str) -> &'a str {
    text[node.byte_range()].trim_matches('`')
}

/// The dotted name that ends with `node`: `Tables.ORDERS` on the second part of `Tables.ORDERS.STATUS`.
fn chain<'a>(node: Node, text: &'a str) -> Option<Vec<&'a str>> {
    let whole = node.parent().filter(|p| {
        p.kind() == "navigation_expression" && children(*p).filter(Node::is_named).last().is_some_and(|l| l == node)
    });
    let mut names = Vec::new();
    let mut at = whole.unwrap_or(node);
    while at.kind() == "navigation_expression" {
        let last = children(at).filter(|c| c.kind() == "identifier").last()?;
        names.push(plain(last, text));
        at = at.named_child(0).filter(|first| *first != last)?;
    }
    names.push((at.kind() == "identifier").then(|| plain(at, text))?);
    names.reverse();
    Some(names)
}

fn generated(node: Node, text: &str) -> Option<JooqReference> {
    let import = std::iter::successors(node.parent(), Node::parent).find(|n| n.kind() == "import");
    if let Some(import) = import {
        let written = &text[import.start_byte()..node.end_byte()];
        let path: Vec<&str> = written.strip_prefix("import")?.trim().split('.').collect();
        let (package, table, column) = located(&path)?;
        return Some(JooqReference::Generated { packages: vec![package], table, column });
    }
    let names = chain(node, text)?;
    let mut stars = Vec::new();
    for line in text.lines() {
        let Some(import) = line.trim_start().strip_prefix("import ") else { continue };
        let import = import.split("//").next().unwrap_or_default().trim().trim_end_matches(';');
        let (path, alias) = import.split_once(" as ").map_or((import, None), |(p, a)| (p.trim(), Some(a.trim())));
        let mut path: Vec<&str> = path.split('.').collect();
        if path.last() == Some(&"*") {
            path.pop();
            path.extend(&names);
            stars.extend(located(&path));
        } else if alias.or(path.last().copied()) == names.first().copied() {
            path.extend(&names[1..]);
            let (package, table, column) = located(&path)?;
            return Some(JooqReference::Generated { packages: vec![package], table, column });
        }
    }
    if names.len() > 2 {
        stars.extend(located(&names));
    }
    let (_, table, column) = stars.first()?.clone();
    stars.retain(|(_, t, c)| *t == table && *c == column);
    Some(JooqReference::Generated { packages: stars.into_iter().map(|(p, ..)| p).collect(), table, column })
}

/// The base package, table and column of a name the generator wrote: `….Tables.ORDERS`, `….tables.references.ORDERS`,
/// `….tables.Orders.ORDERS`, each with a column.
fn located(path: &[&str]) -> Option<(String, String, Option<String>)> {
    let at = path.iter().position(|p| matches!(*p, "tables" | "Tables"))?;
    let mut rest = &path[at + 1..];
    if path[at] == "tables" {
        match *rest.first()? {
            "references" => rest = &rest[1..],
            "records" | "daos" | "pojos" | "interfaces" => return None,
            class if rest.get(1).is_some_and(|c| *c != class && same_word(c, class)) => rest = &rest[1..],
            _ => {}
        }
    }
    let (table, column) = match rest {
        [table] => (table, None),
        [table, column] => (table, Some((*column).to_owned())),
        _ => return None,
    };
    Some((path[..at].join("."), (*table).to_owned(), column))
}

/// Whether two names are the same but for their case and underscores: `ORDER_LINES` and `OrderLines`.
fn same_word(a: &str, b: &str) -> bool {
    let bare = |s: &str| s.chars().filter(|c| *c != '_').flat_map(char::to_lowercase).collect::<String>();
    bare(a) == bare(b)
}

/// The names in the string of a `DSL.table("…")` or `DSL.name("…", "…")` call, up to the one at the caret.
fn named(node: Node, text: &str) -> Option<JooqReference> {
    let literal = std::iter::successors(Some(node), Node::parent).find(|n| Host::Kotlin.literal(*n))?;
    let (call, method) = jooq_call(literal, text)?;
    let whole = |literal: Node| {
        let body = &text[literal.byte_range()];
        let body = body.trim_start_matches('"').trim_end_matches('"');
        (!body.contains(['$', '\\', '\n'])).then(|| body.to_owned())
    };
    if method == "table" {
        // Behind the name there may be an alias.
        let own = whole(literal)?;
        let parts = own.split_whitespace().next()?.split('.');
        let parts = parts.map(|p| p.trim_matches(['"', '`']).to_owned()).collect();
        return Some(JooqReference::Named { parts, kind: JooqName::Table });
    }
    if method != "name" {
        return None;
    }
    let arguments = children(call).find(|c| c.kind() == "value_arguments")?;
    let mut parts = Vec::new();
    let mut later = false;
    for argument in children(arguments).filter(|c| c.kind() == "value_argument") {
        let own = argument.named_child(0).filter(|a| Host::Kotlin.literal(*a))?;
        if !later {
            parts.push(whole(own)?);
        }
        later |= own == literal;
    }
    // A part before the last one: the table of a column, the schema of a table.
    let cut = children(arguments).filter(|c| c.kind() == "value_argument").count() - parts.len();
    let kind = match jooq_call(call, text).map(|(_, method)| method) {
        Some("table") if cut == 0 => JooqName::Table,
        Some("table") => return None,
        Some("field") if cut == 0 => JooqName::Column,
        Some("field") if cut == 1 => JooqName::Table,
        Some("field") => return None,
        _ if cut > 0 => JooqName::Table,
        _ => JooqName::Unknown,
    };
    Some(JooqReference::Named { parts, kind })
}

/// The jOOQ call that `argument` is an argument of, and its method.
fn jooq_call<'t, 'a>(argument: Node<'t>, text: &'a str) -> Option<(Node<'t>, &'a str)> {
    let call = argument.parent().filter(|p| p.kind() == "value_argument")?.parent()?.parent()?;
    let callee = call.child(0).filter(|_| call.kind() == "call_expression")?;
    let name = match callee.kind() {
        "navigation_expression" => children(callee).filter(|c| c.kind() == "identifier").last()?,
        _ => callee,
    };
    let (_, receiver) = call_of(name)?;
    receiver.map_or_else(|| statically_imported(text, name), |r| is_jooq(r, text)).then(|| (call, plain(name, text)))
}

/// Reads a table class of jOOQ's code generator; `None` for any other source.
pub fn jooq_table(source: &str) -> Option<JooqTable> {
    static TABLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\bthis\(\s*DSL\.name\(\s*"([^"\\]+)""#).expect("a valid pattern"));
    static COLUMN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"=\s*createField\(\s*DSL\.name\(\s*"([^"\\]+)""#).expect("a valid pattern"));
    static SCHEMA: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\bgetSchema\(\)[^}]*?\b[A-Z]\w*\.([A-Z][A-Z0-9_]*)\b").expect("a valid pattern"));
    let name = TABLE.captures(source)?[1].to_owned();
    let columns = COLUMN.captures_iter(source).filter_map(|c| {
        let before = &source[..c.get(0)?.start()];
        let declared = &before[before.rfind(['\n', ';', '{']).map_or(0, |i| i + 1)..];
        let member = match declared.split_once("val ") {
            Some((_, kotlin)) => kotlin.split(':').next(),
            None => declared.split_whitespace().last(),
        };
        Some((member?.trim().trim_matches('`').to_owned(), c[1].to_owned()))
    });
    // Written for tables generated without a schema.
    let schema = SCHEMA.captures(source).map(|c| c[1].to_owned()).filter(|s| s != "DEFAULT_SCHEMA");
    Some(JooqTable { name, schema, columns: columns.collect() })
}

/// Whether the class file `class` (`OrderLines`) is the one of the generated name `table`.
pub fn is_jooq_table_class(class: &str, table: &str) -> bool {
    same_word(class, table)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `source` has at its `|`: `package table.column` or `table: a.b`.
    fn at(source: &str) -> Option<String> {
        let caret = source.find('|').unwrap();
        let text = source.replacen('|', "", 1);
        Some(match Syntax::new().jooq_reference(&text, caret)? {
            JooqReference::Generated { packages, table, column } => {
                let column = column.map_or(String::new(), |c| format!(".{c}"));
                format!("{} {table}{column}", packages.join(","))
            }
            JooqReference::Named { parts, kind } => format!("{kind:?}: {}", parts.join(".")),
        })
    }

    fn in_file(imports: &str, expression: &str) -> Option<String> {
        at(&format!("package com.example\n\n{imports}\n\nfun find() {{\n    val x = {expression}\n}}\n"))
    }

    #[test]
    fn generated_names_are_followed_through_their_imports() {
        let references = "import com.example.db.tables.references.ORDERS";
        for (imports, expression, expected) in [
            (references, "dsl.selectFrom(ORD|ERS)", "com.example.db ORDERS"),
            (references, "ORDERS|.STATUS.eq(1)", "com.example.db ORDERS"),
            (references, "ORDERS.STA|TUS.eq(1)", "com.example.db ORDERS.STATUS"),
            (references, "ORDERS.STATUS|", "com.example.db ORDERS.STATUS"),
            ("import com.example.db.Tables", "Tables.ORD|ERS.STATUS", "com.example.db ORDERS"),
            ("import com.example.db.Tables", "Tables.ORDERS.STA|TUS", "com.example.db ORDERS.STATUS"),
            ("import com.example.db.Tables.ORDERS", "ORDERS.|STATUS", "com.example.db ORDERS.STATUS"),
            ("import com.example.db.tables.Orders", "Orders.ORD|ERS", "com.example.db ORDERS"),
            ("import com.example.db.tables.Orders", "Orders.ORDERS.STA|TUS", "com.example.db ORDERS.STATUS"),
            ("import com.example.db.tables.OrderLines", "OrderLines.ORDER_LINES.I|D", "com.example.db ORDER_LINES.ID"),
            ("import com.example.db.tables.references.ORDERS as O", "O.STA|TUS", "com.example.db ORDERS.STATUS"),
            ("import com.example.db.tables.references.*", "ORD|ERS", "com.example.db ORDERS"),
            (
                "import com.example.db.tables.references.*\nimport com.other.Tables.*",
                "ORD|ERS",
                "com.example.db,com.other ORDERS",
            ),
            ("", "com.example.db.Tables.ORD|ERS", "com.example.db ORDERS"),
        ] {
            assert_eq!(in_file(imports, expression).as_deref(), Some(expected), "{imports}: {expression}");
        }
        assert_eq!(at("import com.example.db.tables.references.ORD|ERS\n").as_deref(), Some("com.example.db ORDERS"));
    }

    #[test]
    fn other_names_are_not_generated_ones() {
        let references = "import com.example.db.tables.references.ORDERS";
        for (imports, expression) in [
            (references, "ORDERS.STATUS.e|q(1)"),
            (references, "STAT|US"),
            (references, "find().STAT|US"),
            ("import com.example.Status", "Status.OP|EN"),
            ("import com.example.db.tables.records.OrdersRecord", "Orders|Record()"),
            ("import com.example.db.Tables", "Tab|les.ORDERS"),
            ("import com.example.*", "ORD|ERS"),
            (references, "1 +| 2"),
        ] {
            assert_eq!(in_file(imports, expression), None, "{imports}: {expression}");
        }
    }

    #[test]
    fn names_in_strings_are_tables_or_columns() {
        let dsl = "import org.jooq.impl.DSL";
        for (expression, expected) in [
            (r#"DSL.table("ord|ers")"#, "Table: orders"),
            (r#"DSL.table("shop.ord|ers as o")"#, "Table: shop.orders"),
            (r#"DSL.table(DSL.name("ord|ers"))"#, "Table: orders"),
            (r#"DSL.table(DSL.name("shop", "ord|ers"))"#, "Table: shop.orders"),
            (r#"DSL.field(DSL.name("orders", "sta|tus"))"#, "Column: orders.status"),
            (r#"DSL.field(DSL.name("ord|ers", "status"))"#, "Table: orders"),
            (r#"DSL.name("ord|ers")"#, "Unknown: orders"),
            (r#"DSL.name("ord|ers", "status")"#, "Table: orders"),
        ] {
            assert_eq!(in_file(dsl, expression).as_deref(), Some(expected), "{expression}");
        }
        assert_eq!(in_file("import org.jooq.impl.DSL.name", r#"name("ord|ers")"#).as_deref(), Some("Unknown: orders"));
        for expression in [
            r#"json.name("ord|ers")"#,
            r#"name("ord|ers")"#,
            r#"DSL.field("ord|ers")"#,
            r#"DSL.table("${prefix}ord|ers")"#,
            r#"DSL.table(DSL.name("sh|op", "orders"))"#,
            r#""ord|ers""#,
        ] {
            assert_eq!(in_file(dsl, expression), None, "{expression}");
        }
    }

    #[test]
    fn a_generated_class_tells_the_names_of_the_database() {
        let kotlin = r#"
open class Orders(alias: Name, path: Table<out Record>?) : TableImpl<OrdersRecord>(alias, Public.PUBLIC, path) {
    companion object {
        val ORDERS: Orders = Orders()
    }
    val ID: TableField<OrdersRecord, Long?> = createField(DSL.name("id"), SQLDataType.BIGINT.nullable(false), this, "")
    val STATE: TableField<OrdersRecord, String?> = createField(DSL.name("status"), SQLDataType.VARCHAR(20), this, "")
    constructor(alias: String): this(DSL.name(alias))
    constructor(): this(DSL.name("orders"), null)
    override fun getSchema(): Schema? = if (aliased()) null else Public.PUBLIC
}
"#;
        let table = JooqTable {
            name: "orders".into(),
            schema: Some("PUBLIC".into()),
            columns: vec![("ID".into(), "id".into()), ("STATE".into(), "status".into())],
        };
        assert_eq!(jooq_table(kotlin), Some(table.clone()));
        let java = r#"
public class Orders extends TableImpl<OrdersRecord> {
    public static final Orders ORDERS = new Orders();
    public final TableField<OrdersRecord, Long> ID = createField(DSL.name("id"), SQLDataType.BIGINT, this, "");
    public final TableField<OrdersRecord, String> STATE = createField(DSL.name("status"), SQLDataType.CLOB, this, "");
    public Orders(String alias) {
        this(DSL.name(alias), ORDERS);
    }
    public Orders() {
        this(DSL.name("orders"), null);
    }
    @Override
    public Schema getSchema() {
        return aliased() ? null : Public.PUBLIC;
    }
}
"#;
        assert_eq!(jooq_table(java), Some(table));
        let unnamed = kotlin.replace("Public.PUBLIC", "DefaultSchema.DEFAULT_SCHEMA");
        assert_eq!(jooq_table(&unnamed).unwrap().schema, None);
        assert_eq!(jooq_table("class Orders(val status: String)"), None);
        assert!(is_jooq_table_class("OrderLines", "ORDER_LINES"));
        assert!(!is_jooq_table_class("Orders", "ORDER_LINES"));
    }
}
