//! The tables and columns a SQL text names, against the catalog: what completes at a place, and which names the
//! database does not have. The text may come from a string of a program, with [`VALUE`] where a value is joined in at
//! run time, so what cannot be told is left alone. Offsets are UTF-8 bytes.

use crate::DbDriver;
use crate::model::{CompletionModel, CompletionTable, DbTableKind};
use crate::sql::assist::{Kind, Token, ctes, lex, name_of, same, statement, written};
use std::ops::Range;

/// Stands for text known only at run time.
pub const VALUE: char = '\u{FFFC}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameKind {
    Schema,
    Table,
    View,
    Column,
    /// The name a query gives a table.
    Alias,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name {
    /// As it is written in a statement.
    pub name: String,
    /// The type of a column, the schema of a table, the table of an alias.
    pub detail: String,
    pub kind: NameKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unresolved {
    pub range: Range<usize>,
    pub message: String,
}

/// A table a statement reads or writes.
struct Ref<'a> {
    schema: Option<Token<'a>>,
    table: Token<'a>,
    alias: Option<Token<'a>>,
    /// The parenthesis it is in.
    level: Option<usize>,
    /// The index of the token after the table's name.
    next: usize,
    /// `INSERT INTO` or `UPDATE`.
    written: bool,
}

/// Whether `token` can be a name: not a parameter (`$1`, `:id`, `@id`).
fn named(token: Option<&Token>) -> bool {
    token.is_some_and(|t| t.is_name() && !t.text.starts_with(['$', '@', '#', ':']))
}

/// The tables of the statement `start..end`; a function, a subquery and a value in place of one are left out.
fn refs<'a>(tokens: &[Token<'a>], start: usize, end: usize) -> Vec<Ref<'a>> {
    let mut found = Vec::new();
    for i in start..end {
        let t = &tokens[i];
        let before = (i > start).then(|| &tokens[i - 1]);
        let after = |words: &[&str]| before.is_some_and(|b| b.is(words));
        let written = t.is(&["into"]) && after(&["insert", "replace", "merge", "ignore"])
            || t.is(&["update"]) && before.is_none_or(|b| b.punct("(") || b.punct(")"));
        let read = t.is(&["join"])
            // `extract(year FROM at)`, `a IS DISTINCT FROM b`
            || t.is(&["from"])
                && !after(&["distinct"])
                && (i == start
                    || tokens[start..i].iter().any(|s| s.parent == t.parent && s.is(&["select", "delete", "update"])));
        if !written && !read {
            continue;
        }
        let mut at = i + 1;
        loop {
            while at < end && tokens[at].is(&["only", "lateral"]) {
                at += 1;
            }
            let Some(one) = table_at(tokens, at, end, written) else { break };
            at = one.next;
            // Its alias, and the comma before another table.
            let next = tokens[..end].get(at).filter(|t| t.is(&["as"])).map_or(at, |_| at + 1);
            at = if one.alias.is_some() { next + 1 } else { next };
            if tokens[..end].get(one.next).is_none_or(|t| !t.punct("(") || written) {
                found.push(one);
            }
            if !t.is(&["from"]) || tokens[..end].get(at).is_none_or(|t| !t.punct(",")) {
                break;
            }
            at += 1;
        }
    }
    found
}

fn table_at<'a>(tokens: &[Token<'a>], at: usize, end: usize, written: bool) -> Option<Ref<'a>> {
    let get = |i: usize| tokens[..end].get(i);
    let first = *get(at).filter(|t| named(Some(t)))?;
    let (schema, table, next) = if get(at + 1).is_some_and(|t| t.punct(".")) {
        (Some(first), *get(at + 2).filter(|t| named(Some(t)))?, at + 3)
    } else {
        (None, first, at + 1)
    };
    // `database.schema.table`
    if get(next).is_some_and(|t| t.punct(".")) {
        return None;
    }
    let explicit = get(next).is_some_and(|t| t.is(&["as"]));
    let alias = get(next + usize::from(explicit)).filter(|t| named(Some(t))).copied();
    Some(Ref { schema, table, alias, level: first.parent, next, written })
}

/// Whether a table in the parenthesis `level` is in reach of a name in `from`.
fn in_reach(tokens: &[Token], level: Option<usize>, mut from: Option<usize>) -> bool {
    loop {
        if level == from {
            return true;
        }
        let Some(open) = from else { return false };
        from = tokens[open].parent;
    }
}

impl CompletionModel {
    /// The tables `one` can be: in its schema, else in the default one, else in any that has it.
    fn tables_of(&self, one: &Ref, driver: DbDriver) -> Vec<&CompletionTable> {
        let name = name_of(&one.table, driver);
        let of = |schema: Option<&str>| -> Vec<&CompletionTable> {
            let named = self.tables.iter().filter(|t| same(&t.name, &name, driver));
            named.filter(|t| schema.is_none_or(|s| same(&t.schema, s, driver))).collect()
        };
        match &one.schema {
            Some(schema) => of(Some(&name_of(schema, driver))),
            None => {
                let own = of(Some(&self.default_schema));
                if own.is_empty() { of(None) } else { own }
            }
        }
    }

    /// Whether the tables of the schema `one` names were all read; other schemas may be cut short.
    fn knows_schema(&self, one: &Ref, driver: DbDriver) -> bool {
        !self.tables.is_empty()
            && !self.default_schema.is_empty()
            && one.schema.as_ref().is_none_or(|s| same(&name_of(s, driver), &self.default_schema, driver))
    }
}

/// The bytes of the name being written at `at`; none in a literal and a comment.
fn word_at(text: &str, tokens: &[Token], at: usize) -> Option<Range<usize>> {
    if let Some(t) = tokens.iter().find(|t| t.from < at && at <= t.to) {
        match t.kind {
            Kind::Word if !t.text.starts_with(['$', '@', '#', ':']) => return Some(t.from..t.to),
            Kind::Punct => {}
            _ => return None,
        }
    }
    let from = tokens.iter().rfind(|t| t.to <= at).map_or(0, |t| t.to);
    let gap = &text[from..at];
    let comment = gap.rfind("--").is_some_and(|i| !gap[i..].contains('\n'))
        || gap.rfind("/*").is_some_and(|i| !gap[i..].contains("*/"));
    (!comment).then_some(at..at)
}

fn table_name(table: &CompletionTable, model: &CompletionModel, driver: DbDriver) -> Name {
    let own = same(&table.schema, &model.default_schema, driver);
    let name = written(&table.name, driver);
    Name {
        name: if own { name } else { format!("{}.{name}", written(&table.schema, driver)) },
        detail: table.schema.clone(),
        kind: match table.kind {
            DbTableKind::Table | DbTableKind::ForeignTable => NameKind::Table,
            DbTableKind::View | DbTableKind::MaterializedView => NameKind::View,
        },
    }
}

/// What completes at the byte `at`, and the bytes it replaces; `None` where a name of the catalog has no place.
pub fn complete(text: &str, at: usize, driver: DbDriver, model: &CompletionModel) -> Option<(Range<usize>, Vec<Name>)> {
    let tokens = lex(text, driver);
    let word = word_at(text, &tokens, at)?;
    // The tokens before the word, and the statement around it.
    let before = tokens.partition_point(|t| t.to <= word.start && t.from < word.start.max(1));
    let (start, end) = if tokens.is_empty() { (0, 0) } else { statement(&tokens, before.min(tokens.len() - 1)) };
    let start = start.min(before);
    let previous = |n: usize| before.checked_sub(n).filter(|i| *i >= start).map(|i| &tokens[i]);
    let level = previous(1).and_then(|t| if t.punct("(") { Some(before - 1) } else { t.parent });
    let mut tables = refs(&tokens, start, end.max(before));
    // The name being written is no table yet.
    tables.retain(|r| r.table.from != word.start || word.is_empty());
    let column = |c: &crate::model::CompletionColumn| Name {
        name: written(&c.name, driver),
        detail: c.data_type.clone(),
        kind: NameKind::Column,
    };
    let mut names: Vec<Name> = Vec::new();

    if previous(1).is_some_and(|t| t.punct(".")) {
        let owner = previous(2).filter(|t| named(Some(t)))?;
        let owner = name_of(owner, driver);
        let of = tables.iter().filter(|r| in_reach(&tokens, r.level, level));
        let of = of.filter(|r| same(&name_of(r.alias.as_ref().unwrap_or(&r.table), driver), &owner, driver));
        let found = of.flat_map(|r| model.tables_of(r, driver).into_iter().take(1));
        names.extend(found.flat_map(|t| &t.columns).map(column));
        if names.is_empty() {
            let own = model.tables.iter().filter(|t| same(&t.schema, &owner, driver));
            names.extend(own.map(|t| Name { name: written(&t.name, driver), ..table_name(t, model, driver) }));
        }
    } else if takes_table(&tokens[start..before]) {
        let defined = ctes(&tokens[start..end.max(before)], driver);
        let alias = |name: String| Name { name: written(&name, driver), detail: "WITH".into(), kind: NameKind::Alias };
        names.extend(defined.into_iter().map(alias));
        names.extend(model.tables.iter().map(|t| table_name(t, model, driver)));
        let mut schemas: Vec<&str> = model.tables.iter().map(|t| t.schema.as_str()).collect();
        schemas.sort_unstable();
        schemas.dedup();
        let schemas = schemas.into_iter().filter(|s| !s.is_empty());
        names.extend(schemas.map(|s| Name { name: written(s, driver), detail: String::new(), kind: NameKind::Schema }));
    } else {
        // `INSERT INTO book (` takes the columns of that table alone.
        let list = tables.iter().find(|r| r.written && Some(r.next) == level && tokens[r.next].punct("("));
        let near: Vec<&Ref> = match list {
            Some(own) => vec![own],
            None => tables.iter().filter(|r| in_reach(&tokens, r.level, level)).collect(),
        };
        for one in near {
            let Some(table) = model.tables_of(one, driver).into_iter().next() else { continue };
            names.extend(table.columns.iter().map(column));
            if let Some(alias) = one.alias.as_ref().filter(|_| list.is_none()) {
                names.push(Name { name: alias.text.to_owned(), detail: table.name.clone(), kind: NameKind::Alias });
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    names.retain(|n| seen.insert((n.name.clone(), n.kind as u8)));
    Some((word, names))
}

/// Whether a table comes after `tokens`.
fn takes_table(tokens: &[Token]) -> bool {
    let Some(last) = tokens.last() else { return false };
    if last.is(&["only"]) {
        return takes_table(&tokens[..tokens.len() - 1]);
    }
    if last.is(&["from", "join", "into", "table", "update"]) {
        return true;
    }
    // Another one of `FROM a, b`.
    let clause = tokens.iter().rfind(|t| {
        t.parent == last.parent
            && t.is(&[
                "select",
                "from",
                "where",
                "on",
                "using",
                "set",
                "group",
                "order",
                "having",
                "values",
                "returning",
            ])
    });
    last.punct(",") && clause.is_some_and(|t| t.is(&["from"]))
}

/// Columns every PostgreSQL table has.
const SYSTEM_COLUMNS: &[&str] = &["ctid", "oid", "tableoid", "xmin", "xmax", "cmin", "cmax"];

/// The tables `text` creates, which the statements next to it may name.
pub fn created(text: &str, driver: DbDriver) -> Vec<String> {
    let tokens = lex(text, driver);
    let mut found = Vec::new();
    for (i, _) in tokens.iter().enumerate().filter(|(_, t)| t.is(&["table", "view", "to", "into"])) {
        let mut at = i + 1;
        while tokens.get(at).is_some_and(|t| t.is(&["if", "not", "exists"])) {
            at += 1;
        }
        // `INSERT INTO` makes nothing, `SELECT … INTO` does.
        let insert = i > 0 && tokens[i - 1].is(&["insert", "ignore", "replace", "merge"]);
        let made = tokens[i].is(&["into"]) && !insert
            || tokens[i].is(&["to"]) && i > 0 && tokens[i - 1].is(&["rename"])
            || tokens[i].is(&["table", "view"]) && tokens[..i].iter().rev().take(5).any(|t| t.is(&["create"]));
        let last = if tokens.get(at + 1).is_some_and(|t| t.punct(".")) { at + 2 } else { at };
        if let Some(name) = tokens.get(last).filter(|t| made && named(Some(t))) {
            found.push(name_of(name, driver));
        }
    }
    found
}

/// The names of the columns that the statement `text` returns; `None` when one cannot be told, as of `*`, an expression
/// without a name or a value joined in at run time.
pub fn returned(text: &str, driver: DbDriver) -> Option<Vec<String>> {
    if text.contains([VALUE, '{']) {
        return None;
    }
    let tokens = lex(text, driver);
    let (_, end) = statement(&tokens, 0);
    let top: Vec<&Token> = tokens[..end].iter().filter(|t| t.parent.is_none()).collect();
    let from = top.iter().position(|t| t.is(&["select", "returning"]))? + 1;
    let ends = [
        "from",
        "where",
        "group",
        "having",
        "order",
        "limit",
        "offset",
        "union",
        "intersect",
        "except",
        "into",
        "fetch",
    ];
    let list = &top[from..from + top[from..].iter().position(|t| t.is(&ends)).unwrap_or(top.len() - from)];
    let list = if list.first().is_some_and(|t| t.is(&["distinct", "all"])) { &list[1..] } else { list };
    if list.first().is_none_or(|t| t.is(&["on", "top"])) {
        return None;
    }
    let name = |item: &[&Token]| {
        // `id::text` keeps the name of the column.
        let cast = item.iter().position(|t| t.punct(":")).filter(|at| *at + 3 == item.len() && item[at + 1].punct(":"));
        let item = &item[..cast.unwrap_or(item.len())];
        let (last, before) = item.split_last()?;
        let own = match before.last() {
            None => named(Some(last)) && !last.is(UNNAMED),
            Some(t) if t.is(&["as"]) => matches!(last.kind, Kind::Word | Kind::Quoted),
            Some(t) if t.punct(".") => named(Some(last)) && before.len() < 4,
            // `sum(a) total`
            Some(t) => cast.is_none() && named(Some(last)) && (t.punct(")") || t.is_name()),
        };
        own.then(|| name_of(last, driver))
    };
    list.split(|t| t.punct(",")).map(name).collect()
}

/// Words that stand alone in a list of columns and are none.
const UNNAMED: &[&str] = &["true", "false", "current_date", "current_time", "current_timestamp", "current_user"];

/// The tables and columns that `text` names and no `model` has. `open`: something is joined to the text at run time, so
/// a table it does not know may be a name defined there. `defined`: tables other statements of the program create.
pub fn unresolved(
    text: &str,
    open: bool,
    models: &[(DbDriver, &CompletionModel)],
    defined: &[String],
) -> Vec<Unresolved> {
    let mut answers = models.iter().map(|(driver, model)| check(text, open, *driver, model, defined));
    let Some(mut found) = answers.next() else { return Vec::new() };
    for other in answers {
        found.retain(|u| other.contains(u));
    }
    found
}

fn check(text: &str, open: bool, driver: DbDriver, model: &CompletionModel, defined: &[String]) -> Vec<Unresolved> {
    let tokens = lex(text, driver);
    // A name that a value goes on with is not the whole name.
    let whole = |t: &Token| !text[t.to..].starts_with(VALUE) && !text[..t.from].ends_with(VALUE);
    let made = created(text, driver);
    let mut found = Vec::new();
    let mut start = 0;
    while start < tokens.len() {
        let (_, end) = statement(&tokens, start);
        let own = &tokens[start..end];
        let names = ctes(own, driver);
        let known = |name: &str| [&names[..], &made, defined].iter().any(|n| n.iter().any(|n| same(n, name, driver)));
        let partial = open || text[..own.last().map_or(0, |t| t.to)].contains(VALUE);
        let tables = refs(&tokens, start, end);

        for one in &tables {
            let name = name_of(&one.table, driver);
            let system = one.schema.is_none()
                && (name.starts_with("pg_")
                    || name.starts_with("sqlite_")
                    || (matches!(driver, DbDriver::Mysql | DbDriver::Oracle) && name.eq_ignore_ascii_case("dual")));
            if !partial
                && whole(&one.table)
                && !system
                && !known(&name)
                && model.knows_schema(one, driver)
                && model.tables_of(one, driver).is_empty()
            {
                let range = one.table.from..one.table.to;
                found.push(Unresolved { range, message: format!("Unresolved table '{name}'") });
            }
        }

        // The columns of the tables a name can stand for; none when one of them is not known.
        let columns = |of: &[&Ref]| -> Option<Vec<&crate::model::CompletionColumn>> {
            let mut all = Vec::new();
            for one in of {
                if one.schema.is_none() && known(&name_of(&one.table, driver)) || !whole(&one.table) {
                    return None;
                }
                let tables = model.tables_of(one, driver);
                if tables.is_empty() || tables.iter().any(|t| t.columns.is_empty()) {
                    return None;
                }
                all.extend(tables.iter().flat_map(|t| &t.columns));
            }
            (!all.is_empty()).then_some(all)
        };
        let mut column = |token: &Token, of: &[&Ref]| {
            let name = name_of(token, driver);
            if !named(Some(token)) || !whole(token) || SYSTEM_COLUMNS.contains(&name.as_str()) {
                return;
            }
            let Some(all) = columns(of) else { return };
            // Column names differ by case in no engine but ClickHouse, Oracle's quoted ones aside.
            if !all.iter().any(|c| same(&c.name, &name, driver) || c.name.eq_ignore_ascii_case(&name)) {
                let table = name_of(&of[0].table, driver);
                let message = format!("Unresolved column '{name}' of table '{table}'");
                found.push(Unresolved { range: token.from..token.to, message });
            }
        };

        for i in start..end {
            // `b.title`, which is no function and no part of a longer name.
            let get = |i: usize| tokens[start..end].get(i - start);
            let dot = get(i).is_some_and(|t| t.punct(".")) && i > start;
            let Some(name) = get(i + 1).filter(|_| dot) else { continue };
            let longer = i >= start + 2 && tokens[i - 2].punct(".") || get(i + 2).is_some_and(|t| t.punct("("));
            let owner = &tokens[i - 1];
            if longer || !named(Some(owner)) || !whole(owner) || tables.iter().any(|r| r.table.from == name.from) {
                continue;
            }
            let owner = name_of(owner, driver);
            let of: Vec<&Ref> = tables
                .iter()
                .filter(|r| in_reach(&tokens, r.level, name.parent))
                .filter(|r| same(&name_of(r.alias.as_ref().unwrap_or(&r.table), driver), &owner, driver))
                .collect();
            if !of.is_empty() {
                column(name, &of);
            }
        }

        for one in tables.iter().filter(|r| r.written) {
            let list = one.next;
            if tokens[..end].get(list).is_some_and(|t| t.punct("(")) {
                // INSERT INTO book (id, title)
                for i in list + 1..end {
                    let t = &tokens[i];
                    if t.parent != Some(list) {
                        continue;
                    }
                    let first = tokens[i - 1].punct("(") || tokens[i - 1].punct(",");
                    let last = tokens[..end].get(i + 1).is_some_and(|t| t.punct(")") || t.punct(","));
                    if first && last {
                        column(t, &[one]);
                    }
                }
            } else if let Some(set) = (list..end).find(|i| tokens[*i].parent == one.level && tokens[*i].is(&["set"]))
                && !tokens[list..set].iter().any(|t| t.is(&["into", "values", "select", "conflict"]))
            {
                // UPDATE book SET title = …, year = …
                let stop = (set + 1..end)
                    .find(|i| tokens[*i].parent == one.level && tokens[*i].is(&["where", "from", "returning"]))
                    .unwrap_or(end);
                for i in set + 1..stop {
                    let begins = i == set + 1 || tokens[i - 1].punct(",") && tokens[i - 1].parent == one.level;
                    if begins && tokens[..stop].get(i + 1).is_some_and(|t| t.punct("=")) {
                        column(&tokens[i], &[one]);
                    }
                }
            }
        }
        start = end + 1;
    }
    found.sort_by_key(|u| u.range.start);
    found.dedup();
    found
}

#[cfg(test)]
mod tests;
