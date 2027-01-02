//! What an SQL statement does to tables and their columns: CREATE, ALTER, RENAME and DROP, in PostgreSQL's and MySQL's
//! spelling. For finding the migrations of a table: a statement the grammar can't read has no changes.

mod whole;

pub use whole::{Reading, names_what_it_changes, reading};

use std::cell::RefCell;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::{Node, Parser};

/// A table's name without its quotes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableName {
    pub schema: Option<String>,
    pub name: String,
}

/// The changes of one statement to the table `table`, whose name starts at the byte `at`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableDdl {
    pub table: TableName,
    pub at: usize,
    pub change: TableChange,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TableChange {
    /// A table with its columns; a view without them.
    Create(Vec<Column>),
    Drop,
    Rename(TableName),
    /// The columns ALTER TABLE changes; none for its other uses (constraints, owners).
    Alter(Vec<(Column, ColumnChange)>),
}

/// A column's name without its quotes, and the byte it starts at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub at: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ColumnChange {
    Add,
    Alter,
    Drop,
    Rename(String),
}

/// PostgreSQL's identity columns, which the grammar does not know.
static IDENTITY: LazyLock<regex_lite::Regex> = LazyLock::new(|| {
    regex_lite::Regex::new(r"(?i)\bgenerated\s+(?:always|by\s+default)\s+as\s+identity\b(?:\s*\([^()]*\))?")
        .expect("a valid pattern")
});
/// Flyway's placeholders.
static PLACEHOLDER: LazyLock<regex_lite::Regex> =
    LazyLock::new(|| regex_lite::Regex::new(r"\$\{[^{}\n]*\}").expect("a valid pattern"));

/// The changes one statement of a script makes to tables; offsets are bytes of `statement`.
pub fn table_changes(statement: &str) -> Vec<TableDdl> {
    let start = after_comments(statement);
    let word: String = statement[start..].chars().take_while(char::is_ascii_alphabetic).collect();
    if !["create", "alter", "rename", "drop"].iter().any(|known| word.eq_ignore_ascii_case(known)) {
        return Vec::new();
    }
    thread_local! {
        static PARSER: RefCell<Option<Parser>> = RefCell::new({
            let mut parser = Parser::new();
            parser.set_language(&tree_sitter_sequel::LANGUAGE.into()).is_ok().then_some(parser)
        });
    }
    let readable = readable(statement);
    let tree = PARSER.with_borrow_mut(|p| p.as_mut().and_then(|p| p.parse(&readable, None)));
    let Some(tree) = tree else { return Vec::new() };
    let reader = Reader { statement };
    find(tree.root_node(), 0).map_or_else(Vec::new, |node| reader.read(node))
}

/// Where the statement begins behind its comments.
fn after_comments(text: &str) -> usize {
    let mut at = 0;
    loop {
        let rest = &text[at..];
        at += rest.len() - rest.trim_start().len();
        let rest = &text[at..];
        let end = if rest.starts_with("--") || rest.starts_with('#') {
            rest.find('\n')
        } else if rest.starts_with("/*") {
            rest.find("*/").map(|i| i + 2)
        } else {
            return at;
        };
        match end {
            Some(end) => at += end,
            None => return text.len(),
        }
    }
}

/// `statement` in words the grammar knows, every byte in its place.
fn readable(statement: &str) -> String {
    let mut bytes = statement.as_bytes().to_vec();
    for found in IDENTITY.find_iter(statement) {
        for b in &mut bytes[found.range()] {
            if !b.is_ascii_whitespace() {
                *b = b' ';
            }
        }
    }
    for found in PLACEHOLDER.find_iter(statement) {
        for b in &mut bytes[found.range()] {
            if !b.is_ascii_alphanumeric() {
                *b = b'_';
            }
        }
    }
    String::from_utf8(bytes).unwrap_or_else(|_| statement.to_owned())
}

/// The statement in the tree that changes a table.
fn find(node: Node, depth: usize) -> Option<Node> {
    if matches!(
        node.kind(),
        "create_table"
            | "create_view"
            | "create_materialized_view"
            | "alter_table"
            | "alter_view"
            | "alter_materialized_view"
            | "drop_table"
            | "drop_view"
            | "drop_materialized_view"
    ) || node.kind() == "statement" && node.child(0).is_some_and(|c| c.kind() == "keyword_rename")
    {
        return Some(node);
    }
    if depth > 3 {
        return None;
    }
    children(node).into_iter().find_map(|c| find(c, depth + 1))
}

fn children(node: Node) -> Vec<Node> {
    node.named_children(&mut node.walk()).collect()
}

fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|c| c.kind() == kind)
}

struct Reader<'a> {
    statement: &'a str,
}

impl Reader<'_> {
    fn read(&self, node: Node) -> Vec<TableDdl> {
        let kind = node.kind();
        let tables = || children(node).into_iter().filter(|c| c.kind() == "object_reference");
        if kind == "statement" {
            let names: Vec<_> = tables().filter_map(|n| self.table(n)).collect();
            let (pairs, _) = names.as_chunks::<2>();
            return pairs
                .iter()
                .map(|[(table, at), (to, _)]| TableDdl {
                    table: table.clone(),
                    at: *at,
                    change: TableChange::Rename(to.clone()),
                })
                .collect();
        }
        let Some((table, at)) = tables().next().and_then(|n| self.table(n)) else { return Vec::new() };
        let change = match kind {
            "create_table" => {
                let columns = child(node, "column_definitions").map(children).unwrap_or_default();
                TableChange::Create(columns.into_iter().filter_map(|c| self.defined(c)).collect())
            }
            "create_view" | "create_materialized_view" => TableChange::Create(Vec::new()),
            "drop_table" | "drop_view" | "drop_materialized_view" => TableChange::Drop,
            _ => {
                let renamed = child(node, "rename_object").and_then(|r| child(r, "object_reference"));
                match renamed.and_then(|n| self.table(n)) {
                    Some((to, _)) => TableChange::Rename(to),
                    None => TableChange::Alter(children(node).into_iter().filter_map(|c| self.altered(c)).collect()),
                }
            }
        };
        vec![TableDdl { table, at, change }]
    }

    fn altered(&self, node: Node) -> Option<(Column, ColumnChange)> {
        let named = |field: &str| self.column(node.child_by_field_name(field)?);
        Some(match node.kind() {
            "add_column" => (self.defined(child(node, "column_definition")?)?, ColumnChange::Add),
            "alter_column" => (named("name")?, ColumnChange::Alter),
            "modify_column" => (self.defined(child(node, "column_definition")?)?, ColumnChange::Alter),
            "drop_column" => (named("name")?, ColumnChange::Drop),
            "rename_column" => (named("old_name")?, ColumnChange::Rename(named("new_name")?.name)),
            "change_column" => {
                let (old, new) = (named("old_name")?, self.defined(child(node, "column_definition")?)?);
                let same = old.name == new.name;
                (old, if same { ColumnChange::Alter } else { ColumnChange::Rename(new.name) })
            }
            _ => return None,
        })
    }

    fn defined(&self, node: Node) -> Option<Column> {
        let name = node.child_by_field_name("name").filter(|_| node.kind() == "column_definition")?;
        self.column(name)
    }

    fn column(&self, node: Node) -> Option<Column> {
        Some(Column { name: self.name(node)?, at: node.start_byte() })
    }

    fn table(&self, node: Node) -> Option<(TableName, usize)> {
        let name = node.child_by_field_name("name")?;
        // A placeholder stands for a schema unknown here.
        let schema = node.child_by_field_name("schema").and_then(|s| self.name(s));
        Some((TableName { schema, name: self.name(name)? }, name.start_byte()))
    }

    /// The identifier without its quotes; `None` for one with a placeholder.
    fn name(&self, node: Node) -> Option<String> {
        let range: Range<usize> = node.byte_range();
        let source = self.statement.get(range).filter(|_| !node.is_missing())?;
        if source.contains("${") {
            return None;
        }
        let unquoted = |quote: char| {
            let inner = source.strip_prefix(quote)?.strip_suffix(quote)?;
            Some(inner.replace(&quote.to_string().repeat(2), &quote.to_string()))
        };
        let name = unquoted('"').or_else(|| unquoted('`')).unwrap_or_else(|| source.to_owned());
        (!name.is_empty()).then_some(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The changes of a statement as `table: change`, checking that every position is that of its name.
    fn changes(statement: &str) -> Vec<String> {
        let at = |at: usize, name: &str| {
            let there = statement[at..].trim_start_matches(['"', '`']);
            assert!(there.starts_with(name), "{name} at {there}");
        };
        let shown = |t: &TableName| t.schema.iter().chain([&t.name]).cloned().collect::<Vec<_>>().join(".");
        let changes = table_changes(statement).into_iter().map(|d| {
            at(d.at, &d.table.name);
            let change = match &d.change {
                TableChange::Create(columns) => {
                    columns.iter().for_each(|c| at(c.at, &c.name));
                    format!("create {}", columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(" "))
                }
                TableChange::Drop => "drop".to_owned(),
                TableChange::Rename(to) => format!("rename {}", shown(to)),
                TableChange::Alter(columns) => {
                    let one = |(c, change): &(Column, ColumnChange)| {
                        at(c.at, &c.name);
                        match change {
                            ColumnChange::Add => format!(" +{}", c.name),
                            ColumnChange::Alter => format!(" ~{}", c.name),
                            ColumnChange::Drop => format!(" -{}", c.name),
                            ColumnChange::Rename(to) => format!(" {}>{to}", c.name),
                        }
                    };
                    format!("alter{}", columns.iter().map(one).collect::<String>())
                }
            };
            format!("{}: {}", shown(&d.table), change.trim_end())
        });
        changes.collect()
    }

    #[test]
    fn create_table_has_its_columns() {
        for (sql, expected) in [
            ("create table orders (id bigint primary key, total numeric(10, 2) not null)", "orders: create id total"),
            (
                "CREATE TABLE IF NOT EXISTS shop.orders (id serial, note text default 'a, b')",
                "shop.orders: create id note",
            ),
            ("create table \"Order Lines\" (\"line no\" int, `x` int)", "Order Lines: create line no x"),
            ("-- orders\n/* all */ create table orders (\n  id uuid, -- key\n  type text\n)", "orders: create id type"),
            (
                "create table orders (id bigint generated by default as identity (start 5) primary key, name text)",
                "orders: create id name",
            ),
            ("create table orders (id bigint generated always as identity, name text)", "orders: create id name"),
            (
                "create table lines (id int, order_id bigint not null references orders (id) on delete cascade, qty int, primary key (id), constraint positive check (qty > 0))",
                "lines: create id order_id qty",
            ),
            (
                "create table lines (id int, order_id bigint, constraint fk foreign key (order_id) references orders (id))",
                "lines: create id order_id",
            ),
            (
                "create table orders (id int, placed timestamp with time zone default now(), tags text[], data jsonb not null default '{}'::jsonb, unique (id, placed))",
                "orders: create id placed tags data",
            ),
            (
                "CREATE TABLE `orders` (`id` int unsigned NOT NULL AUTO_INCREMENT, `name` varchar(20) COLLATE utf8mb4_bin, `state` enum('a','b') NOT NULL, PRIMARY KEY (`id`), KEY `by_name` (`name`)) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4",
                "orders: create id name state",
            ),
            ("create table ${schema}.orders (id int)", "orders: create id"),
            ("create or replace view order_totals as select id from orders", "order_totals: create"),
        ] {
            assert_eq!(changes(sql), [expected], "{sql}");
        }
    }

    #[test]
    fn alter_table_names_the_columns_it_changes() {
        for (sql, expected) in [
            ("alter table orders add column status varchar(20) not null default 'new'", "orders: alter +status"),
            ("alter table only shop.orders add a int, add column if not exists b int", "shop.orders: alter +a +b"),
            ("alter table orders rename column status to state", "orders: alter status>state"),
            ("alter table orders rename status to state", "orders: alter status>state"),
            ("alter table orders alter column total type bigint", "orders: alter ~total"),
            ("alter table orders alter column total set not null", "orders: alter ~total"),
            ("alter table orders drop column if exists note", "orders: alter -note"),
            ("ALTER TABLE orders MODIFY COLUMN total bigint NOT NULL", "orders: alter ~total"),
            ("ALTER TABLE `orders` CHANGE `status` `state` varchar(9)", "orders: alter status>state"),
            ("ALTER TABLE orders CHANGE total total bigint", "orders: alter ~total"),
            ("alter table orders add constraint positive check (total > 0)", "orders: alter"),
        ] {
            assert_eq!(changes(sql), [expected], "{sql}");
        }
    }

    #[test]
    fn tables_are_renamed_and_dropped() {
        assert_eq!(changes("alter table purchase rename to orders"), ["purchase: rename orders"]);
        assert_eq!(changes("RENAME TABLE a TO b, `c` TO d"), ["a: rename b", "c: rename d"]);
        assert_eq!(changes("drop table if exists shop.orders cascade"), ["shop.orders: drop"]);
        assert_eq!(changes("drop view order_totals"), ["order_totals: drop"]);
    }

    #[test]
    fn other_statements_change_no_table() {
        for sql in [
            "",
            "-- create table orders (id int)",
            "insert into orders values (1)",
            "select 'create table orders (id int)'",
            "create index by_status on orders (status)",
            "create table ${prefix}orders (id int)",
            "create table",
            "create nonsense orders (id int)",
            "drop index by_status",
            "alter type mood add value 'ok'",
        ] {
            assert_eq!(changes(sql), Vec::<String>::new(), "{sql}");
        }
    }
}
