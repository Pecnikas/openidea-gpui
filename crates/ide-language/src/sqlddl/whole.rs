//! Whether [`table_changes`] tells everything a statement does to tables. A second, simpler reading of the words has to
//! agree with the grammar's, and a statement that may do more (a procedure, a cascade) is not told whole.

use super::{ColumnChange, TableChange, table_changes};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    /// The changes are all there are; often none.
    Whole,
    /// The statement makes a temporary table: nothing that stays.
    Temporary,
    /// It does something to tables that is not told, or may.
    Partial,
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    /// Lower case.
    Word(String),
    Quoted(String),
    /// A literal of any kind.
    Value,
    Sign(char),
}

/// Statements that leave the definitions of tables alone.
const HARMLESS: &[&str] = &[
    "insert",
    "update",
    "delete",
    "merge",
    "replace",
    "truncate",
    "comment",
    "grant",
    "revoke",
    "analyze",
    "vacuum",
    "reindex",
    "cluster",
    "begin",
    "start",
    "commit",
    "rollback",
    "savepoint",
    "release",
    "set",
    "reset",
    "show",
    "lock",
    "unlock",
    "notify",
    "refresh",
    "explain",
    "use",
    "values",
];
/// What else is created, altered and dropped.
const OTHERS: &[&str] = &[
    "index",
    "unique",
    "fulltext",
    "spatial",
    "sequence",
    "type",
    "domain",
    "extension",
    "function",
    "procedure",
    "trigger",
    "role",
    "user",
    "policy",
    "rule",
    "publication",
    "subscription",
    "aggregate",
    "cast",
    "collation",
    "operator",
    "statistics",
    "event",
    "view",
    "materialized",
    "recursive",
    "default",
    "constraint",
    "algorithm",
    "definer",
    "sql",
    "force",
    "text",
    "language",
];

pub fn reading(statement: &str) -> Reading {
    match read(&tokens(statement)) {
        Some(Told::Nothing) => Reading::Whole,
        Some(Told::Temporary) => Reading::Temporary,
        Some(Told::Changes(mut words)) => {
            let mut grammar: Vec<String> = table_changes(statement).iter().flat_map(written).collect();
            words.sort();
            grammar.sort();
            if words == grammar { Reading::Whole } else { Reading::Partial }
        }
        None => Reading::Partial,
    }
}

/// Whether a statement that is told in part changes no tables but those it names. Not with the SQL or the procedure that
/// it runs, a type whose columns go with it, or a name that is only known when it is applied.
pub fn names_what_it_changes(statement: &str) -> bool {
    let words = tokens(statement);
    let Some((Token::Word(verb), rest)) = words.split_first() else { return false };
    let text = statement.to_ascii_lowercase();
    if text.contains("${") {
        return false;
    }
    match verb.to_ascii_lowercase().as_str() {
        "create" | "alter" | "rename" => true,
        "drop" => is(rest.first(), &["table"]),
        "do" => {
            let runs = |word: &str| matches!(word, "execute" | "perform" | "call" | "cascade");
            !text.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(runs)
        }
        _ => false,
    }
}

enum Told {
    Nothing,
    Temporary,
    /// One line per change, as [`written`] has them.
    Changes(Vec<String>),
}

fn written(ddl: &super::TableDdl) -> Vec<String> {
    let table = &ddl.table.name;
    match &ddl.change {
        TableChange::Create(columns) => {
            let columns = columns.iter().map(|c| format!("{table}+{}", c.name));
            columns.chain([format!("create {table}")]).collect()
        }
        TableChange::Drop => vec![format!("drop {table}")],
        TableChange::Rename(to) => vec![format!("{table}>{}", to.name)],
        TableChange::Alter(columns) => columns
            .iter()
            .filter_map(|(column, change)| match change {
                ColumnChange::Add => Some(format!("{table}+{}", column.name)),
                ColumnChange::Alter => None,
                ColumnChange::Drop => Some(format!("{table}-{}", column.name)),
                ColumnChange::Rename(to) => Some(format!("{table}.{}>{to}", column.name)),
            })
            .collect(),
    }
}

fn is(token: Option<&Token>, words: &[&str]) -> bool {
    matches!(token, Some(Token::Word(w)) if words.contains(&w.to_ascii_lowercase().as_str()))
}

/// Drops the words of `skip` at the start.
fn skip<'t>(mut tokens: &'t [Token], words: &[&str]) -> &'t [Token] {
    while is(tokens.first(), words) {
        tokens = &tokens[1..];
    }
    tokens
}

/// The last part of the dotted name at the start, and what follows.
fn name(tokens: &[Token]) -> Option<(String, &[Token])> {
    let (first, mut rest) = tokens.split_first()?;
    let mut last = first;
    while let [Token::Sign('.'), next, after @ ..] = rest {
        (last, rest) = (next, after);
    }
    match last {
        Token::Word(w) | Token::Quoted(w) if !w.contains("${") => Some((w.clone(), rest)),
        _ => None,
    }
}

/// `tokens` at the commas outside parentheses.
fn items(tokens: &[Token]) -> Vec<&[Token]> {
    let mut depth = 0;
    let split = tokens.split(|t| {
        match t {
            Token::Sign('(') => depth += 1,
            Token::Sign(')') => depth -= 1,
            _ => {}
        }
        depth == 0 && *t == Token::Sign(',')
    });
    split.collect()
}

/// Whether an item of CREATE TABLE, or what ALTER TABLE adds or drops, is no column.
fn is_constraint(item: &[Token]) -> bool {
    if is(item.first(), &["key", "index"]) {
        // Also names a column in PostgreSQL.
        return item.iter().take(3).skip(1).any(|t| *t == Token::Sign('(') || is(Some(t), &["using"]));
    }
    is(item.first(), &["constraint", "primary", "foreign", "unique", "check", "exclude", "fulltext", "spatial"])
}

fn read(all: &[Token]) -> Option<Told> {
    let Some((Token::Word(verb), rest)) = all.split_first() else { return all.is_empty().then_some(Told::Nothing) };
    let verb = verb.to_ascii_lowercase();
    match verb.as_str() {
        verb if HARMLESS.contains(&verb) => Some(Told::Nothing),
        // `select … into made from …`
        "select" | "with" => {
            let makes = |w: &[Token]| is(Some(&w[1]), &["into"]) && !is(Some(&w[0]), &["insert", "merge"]);
            (!all.windows(2).any(makes)).then_some(Told::Nothing)
        }
        "create" => create(rest),
        "alter" => alter(rest),
        "drop" => dropped(rest),
        "rename" => {
            let rest = is(rest.first(), &["table"]).then(|| &rest[1..])?;
            let pair = |item: &&[Token]| {
                let (from, rest) = name(item)?;
                let (to, rest) = name(is(rest.first(), &["to"]).then(|| &rest[1..])?)?;
                rest.is_empty().then(|| format!("{from}>{to}"))
            };
            items(rest).iter().map(pair).collect::<Option<_>>().map(Told::Changes)
        }
        _ => None,
    }
}

fn create(rest: &[Token]) -> Option<Told> {
    let rest = skip(rest, &["or", "replace", "unlogged", "global", "local"]);
    if is(rest.first(), &["temp", "temporary"]) {
        return Some(Told::Temporary);
    }
    if is(rest.first(), OTHERS) {
        return Some(Told::Nothing);
    }
    if is(rest.first(), &["schema"]) {
        return (!rest.iter().any(|t| is(Some(t), &["table"]))).then_some(Told::Nothing);
    }
    let rest = is(rest.first(), &["table"]).then(|| skip(&rest[1..], &["if", "not", "exists"]))?;
    let (table, rest) = name(rest)?;
    let rest = rest.strip_prefix(&[Token::Sign('(')])?;
    let mut depth = 1;
    let end = rest.iter().position(|t| {
        match t {
            Token::Sign('(') => depth += 1,
            Token::Sign(')') => depth -= 1,
            _ => {}
        }
        depth == 0
    })?;
    // Columns from elsewhere.
    if rest[end..].iter().any(|t| is(Some(t), &["inherits", "as", "select", "like"])) {
        return None;
    }
    let mut told = vec![format!("create {table}")];
    for item in items(&rest[..end]) {
        if is(item.first(), &["like"]) {
            return None;
        }
        if !is_constraint(item) {
            told.push(format!("{table}+{}", column(item)?.0));
        }
    }
    Some(Told::Changes(told))
}

/// The column at the start of `item`, and what follows.
fn column(item: &[Token]) -> Option<(String, &[Token])> {
    let (name, rest) = name(item)?;
    // A dotted name is none.
    (item.get(1) != Some(&Token::Sign('.'))).then_some((name, rest))
}

fn alter(rest: &[Token]) -> Option<Told> {
    if is(rest.first(), OTHERS) || is(rest.first(), &["schema", "database", "system"]) {
        return Some(Told::Nothing);
    }
    let rest = is(rest.first(), &["table"]).then(|| skip(&rest[1..], &["if", "exists", "only"]))?;
    let (table, mut rest) = name(rest)?;
    if rest.first() == Some(&Token::Sign('*')) {
        rest = &rest[1..];
    }
    let mut told = Vec::new();
    for item in items(rest) {
        let Some((Token::Word(verb), item)) = item.split_first() else { return None };
        let named = skip(item, &["column", "if", "not", "exists"]);
        match verb.to_ascii_lowercase().as_str() {
            "add" if is_constraint(item) || is(item.first(), &["partition"]) => {}
            "add" => told.push(format!("{table}+{}", column(named)?.0)),
            "drop" if is_constraint(item) || is(item.first(), &["partition", "key", "index"]) => {}
            "drop" => told.push(format!("{table}-{}", column(named)?.0)),
            "rename" if is(item.first(), &["constraint", "index", "key"]) => {}
            "rename" if is(item.first(), &["to", "as"]) => told.push(format!("{table}>{}", name(&item[1..])?.0)),
            "rename" => {
                let (from, rest) = column(named)?;
                let (to, _) = column(is(rest.first(), &["to"]).then(|| &rest[1..])?)?;
                told.push(format!("{table}.{from}>{to}"));
            }
            "change" => {
                let (from, rest) = column(named)?;
                let (to, _) = column(rest)?;
                if from != to {
                    told.push(format!("{table}.{from}>{to}"));
                }
            }
            // Columns of a parent table.
            "inherit" | "no" | "of" | "attach" | "detach" | "exchange" => return None,
            _ => {}
        }
    }
    Some(Told::Changes(told))
}

fn dropped(rest: &[Token]) -> Option<Told> {
    if is(rest.first(), &["temporary"]) {
        return Some(Told::Temporary);
    }
    if is(rest.first(), OTHERS) {
        // The columns of a dropped type go with it.
        let columns =
            is(rest.first(), &["type", "domain", "extension"]) && rest.iter().any(|t| is(Some(t), &["cascade"]));
        return (!columns).then_some(Told::Nothing);
    }
    let rest = is(rest.first(), &["table"]).then(|| skip(&rest[1..], &["if", "exists"]))?;
    items(rest)
        .into_iter()
        .map(|item| Some(format!("drop {}", name(item)?.0)))
        .collect::<Option<_>>()
        .map(Told::Changes)
}

/// The words, names and signs of `text`; one that does not end makes the rest a literal.
fn tokens(text: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let until = |from: usize, end: &str| rest[from..].find(end).map_or(rest.len(), |i| from + i + end.len());
        let word = |c: char| c.is_alphanumeric() || c == '_';
        let len = match c {
            c if c.is_whitespace() => c.len_utf8(),
            '-' if rest.starts_with("--") => until(0, "\n"),
            '#' => until(0, "\n"),
            '/' if rest.starts_with("/*") => until(2, "*/"),
            '\'' => {
                found.push(Token::Value);
                until(1, "'")
            }
            '"' | '`' => {
                let mut end = 1;
                let quote = c.to_string();
                loop {
                    end = until(end, &quote);
                    if !rest[end..].starts_with(c) {
                        break;
                    }
                    end += 1;
                }
                let inner = rest[1..end].strip_suffix(c).unwrap_or(&rest[1..end]);
                found.push(Token::Quoted(inner.replace(&quote.repeat(2), &quote)));
                end
            }
            // Flyway's placeholder, with what is written against it.
            _ if word(c) || rest.starts_with("${") => {
                let mut end = 0;
                while let Some(c) = rest[end..].chars().next() {
                    if rest[end..].starts_with("${") {
                        end = until(end, "}");
                    } else if word(c) || c == '$' {
                        end += c.len_utf8();
                    } else {
                        break;
                    }
                }
                found.push(Token::Word(rest[..end].to_owned()));
                end
            }
            '$' => match rest[1..].find('$') {
                Some(tag) if rest[1..=tag].chars().all(word) => {
                    found.push(Token::Value);
                    until(tag + 2, &rest[..tag + 2])
                }
                _ => {
                    found.push(Token::Sign('$'));
                    1
                }
            },
            ';' => 1,
            _ => {
                found.push(Token::Sign(c));
                c.len_utf8()
            }
        };
        rest = &rest[len..];
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statements_about_tables_are_told_whole() {
        for sql in [
            "create table orders (id bigint generated by default as identity primary key, total numeric(10, 2) not null);",
            "create table if not exists shop.orders (id int, note text default 'a, (b', constraint c check (id > 0), primary key (id))",
            "create table lines (id int, order_id bigint not null references orders (id) on delete cascade, unique (id, order_id))",
            "CREATE TABLE `orders` (`id` int NOT NULL AUTO_INCREMENT, PRIMARY KEY (`id`), KEY `by_id` (`id`)) ENGINE=InnoDB",
            "alter table only orders add a int, add column if not exists b int, add constraint c unique (a)",
            "alter table orders rename column status to state",
            "alter table orders rename to purchase",
            "alter table orders drop column if exists note, drop constraint c",
            "alter table orders alter column total type bigint, alter column total set not null",
            "alter table orders owner to app",
            "ALTER TABLE `orders` CHANGE `status` `state` varchar(9)",
            "drop table if exists shop.orders cascade",
            "RENAME TABLE a TO b, `c` TO d",
        ] {
            assert_eq!(reading(sql), Reading::Whole, "{sql}");
        }
    }

    #[test]
    fn statements_about_other_things_change_no_table() {
        for sql in [
            "",
            "-- drop everything\n/* now */",
            "insert into orders select * from old",
            "with recent as (select 1) insert into orders select * from recent",
            "select setval('orders_id_seq', 5)",
            "create index by_status on orders (status)",
            "create unique index concurrently by_status on orders (status)",
            "create or replace view order_totals as select status from orders",
            "create or replace function f() returns int as $body$ begin; drop table x; end $body$ language plpgsql",
            "create schema shop",
            "create type mood as enum ('ok')",
            "comment on column orders.id is 'a'",
            "drop index by_status",
            "drop view order_totals cascade",
            "alter sequence orders_id_seq restart",
        ] {
            assert_eq!(reading(sql), Reading::Whole, "{sql}");
        }
        for sql in ["create temporary table t as select 1", "create temp table t (id int)", "drop temporary table t"] {
            assert_eq!(reading(sql), Reading::Temporary, "{sql}");
        }
    }

    #[test]
    fn a_statement_told_in_part_may_name_all_it_changes() {
        for named in [
            "create table copy as select * from orders",
            "alter table child inherit parent",
            "do $$ begin if not exists (select 1) then alter table orders add column a int; end if; end $$",
        ] {
            assert_eq!(reading(named), Reading::Partial, "{named}");
            assert!(names_what_it_changes(named), "{named}");
        }
        for open in [
            "do $$ begin perform f(); end $$",
            "do $$ begin execute 'alter table ' || name; end $$",
            "drop type kind cascade",
            "call fill()",
            "alter table ${name} inherit parent",
            "",
        ] {
            assert!(!names_what_it_changes(open), "{open}");
        }
    }

    #[test]
    fn names_need_not_be_ascii() {
        for sql in [
            "create table \"заказы\" (\"номер\" int, `имя` text default 'ё')",
            "-- ключ\nalter table \"заказы\" rename column \"имя\" to \"название\"",
            "create function f() returns int as $тело$ select 'ё' $тело$",
        ] {
            assert_eq!(reading(sql), Reading::Whole, "{sql}");
        }
        // Cut anywhere, a statement is still read.
        let sql = "alter table заказы add column \"имя\" text default 'ё', add ${ключ}_б int; /* ё */ $тег$ ё";
        for (at, _) in sql.char_indices() {
            reading(&sql[at..]);
            reading(&sql[..at]);
        }
    }

    #[test]
    fn what_may_do_more_is_told_in_part() {
        for sql in [
            "do $$ begin execute 'alter table orders add x int'; end $$",
            "call add_columns()",
            "select * into copy from orders",
            "create table copy as select * from orders",
            "create table copy (like orders including all)",
            "create table child (id int) inherits (orders)",
            "create table part partition of orders for values in (1)",
            "create table ${prefix}orders (id int)",
            "create table orders (id int, ${columns})",
            "create table orders (id int",
            "create foreign table orders (id int) server s",
            "alter table orders add (a int, b int)",
            "alter table part inherit orders",
            "drop table a, b",
            "drop schema shop cascade",
            "drop type mood cascade",
            "create nonsense orders (id int)",
            "copy orders from stdin",
            "1\t2\t3",
        ] {
            assert_eq!(reading(sql), Reading::Partial, "{sql}");
        }
    }
}
