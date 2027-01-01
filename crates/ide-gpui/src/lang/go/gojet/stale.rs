//! Whether the code go-jet generated still fits the database: the table a file is for, and its columns.

use ide_db::{CompletionModel, CompletionTable};
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

/// A table or view as a file of go-jet's `table` or `view` package has it; ranges are bytes of the file.
#[derive(Debug, PartialEq, Eq)]
pub struct Table {
    pub schema: String,
    pub name: String,
    /// The name in `newBookTable("public", "book", "")`.
    pub range: Range<usize>,
    pub columns: Vec<(String, Range<usize>)>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Problem {
    pub range: Range<usize>,
    pub message: String,
}

pub fn table(text: &str) -> Option<Table> {
    static TABLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?m)^var \w+ = new\w+\("([^"]*)", "([^"]*)", "[^"]*"\)"#).expect("a valid pattern")
    });
    static COLUMN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?m)^\s*\w+Column\s*=\s*\w+\.\w+\("([^"]*)"\)"#).expect("a valid pattern"));
    if !super::is_generated(text) {
        return None;
    }
    let found = TABLE.captures(text)?;
    let (schema, name) = (found.get(1)?, found.get(2)?);
    let columns = COLUMN.captures_iter(text).filter_map(|c| c.get(1)).map(|c| (c.as_str().to_owned(), c.range()));
    Some(Table {
        schema: schema.as_str().to_owned(),
        name: name.as_str().to_owned(),
        range: name.range(),
        columns: columns.collect(),
    })
}

/// The table that the names around the byte `caret` of `text` stand for, `table.Book.Title`, by its place in `files`,
/// and the column. Anywhere else in one of the files it is that file's table.
pub fn named_at<'a>(text: &str, caret: usize, files: impl Iterator<Item = &'a str>) -> Option<(usize, Option<String>)> {
    static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^var (\w+) = new\w+\(").expect("a valid pattern"));
    static FIELD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^\s*(\w+):\s*(\w+Column),\r?$").expect("a valid pattern"));
    let files: Vec<&str> = files.collect();
    let part = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let start = text[..caret].rfind(|c| !part(c)).map_or(0, |i| i + text[i..].chars().next().map_or(1, char::len_utf8));
    let end = text[caret..].find(|c| !part(c)).map_or(text.len(), |i| caret + i);
    let names: Vec<&str> = text[start..end].split('.').collect();
    let var = |file: &str| NAME.captures(file).map(|c| c[1].to_owned());
    for (i, name) in names.iter().enumerate().take(2) {
        let Some(at) = files.iter().position(|f| var(f).as_deref() == Some(name)) else { continue };
        // On the table's own name the field after it is not asked for.
        let before = start + names[..=i].iter().map(|n| n.len() + 1).sum::<usize>() - 1;
        let field = names.get(i + 1).filter(|_| caret > before);
        let column = field.and_then(|field| {
            let own = FIELD.captures_iter(files[at]).find(|c| c[1] == **field)?[2].to_owned();
            let named = Regex::new(&format!(r#"(?m)^\s*{own}\s*=\s*\w+\.\w+\("([^"]*)"\)"#)).ok()?;
            Some(named.captures(files[at])?[1].to_owned())
        });
        return Some((at, column));
    }
    files.iter().position(|f| *f == text).map(|at| (at, None))
}

/// What of `table` the database does not have, and what the code lacks. A schema that was not read tells nothing.
pub fn problems(table: &Table, model: &CompletionModel) -> Vec<Problem> {
    let mut schema = model.tables.iter().filter(|t| t.schema == table.schema).peekable();
    if schema.peek().is_none() || table.schema != model.default_schema && !has(model, table) {
        return Vec::new();
    }
    let Some(own) = schema.find(|t| t.name == table.name) else {
        let message = format!("The database has no table '{}': the go-jet code is out of date", table.name);
        return vec![Problem { range: table.range.clone(), message }];
    };
    let gone = table.columns.iter().filter(|(name, _)| own.columns.iter().all(|c| c.name != *name));
    let mut found: Vec<_> = gone
        .map(|(name, range)| Problem {
            range: range.clone(),
            message: format!("Table '{}' has no column '{name}': the go-jet code is out of date", table.name),
        })
        .collect();
    let new: Vec<&str> = missing(table, own);
    if !new.is_empty() {
        let (noun, verb) = if new.len() == 1 { ("Column", "is") } else { ("Columns", "are") };
        let names = new.join("', '");
        let message = format!("{noun} '{names}' of table '{}' {verb} not in the go-jet code", table.name);
        found.insert(0, Problem { range: table.range.clone(), message });
    }
    found
}

/// Other schemas than the default one may have been read in part.
fn has(model: &CompletionModel, table: &Table) -> bool {
    model.tables.iter().any(|t| t.schema == table.schema && t.name == table.name)
}

fn missing<'a>(table: &Table, own: &'a CompletionTable) -> Vec<&'a str> {
    let new = own.columns.iter().filter(|c| table.columns.iter().all(|(name, _)| *name != c.name));
    new.map(|c| c.name.as_str()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_db::{CompletionColumn, DbTableKind};

    const BOOK: &str = r#"//
// Code generated by go-jet DO NOT EDIT.
//

package table

import (
	"github.com/go-jet/jet/v2/postgres"
)

var Book = newBookTable("public", "book", "")

type bookTable struct {
	postgres.Table

	ID    postgres.ColumnInteger
	Title postgres.ColumnString
}

func newBookTableImpl(schemaName, tableName, alias string) bookTable {
	var (
		IDColumn       = postgres.IntegerColumn("id")
		TitleColumn    = postgres.StringColumn("title")
		allColumns     = postgres.ColumnList{IDColumn, TitleColumn}
	)

	return bookTable{
		ID:    IDColumn,
		Title: TitleColumn,
	}
}
"#;

    fn model(tables: &[(&str, &str, &[&str])]) -> CompletionModel {
        let column = |name: &&str| CompletionColumn {
            name: (*name).to_owned(),
            data_type: "text".into(),
            nullable: true,
            primary_key: false,
            has_default: false,
            comment: None,
        };
        let table = |(schema, name, columns): &(&str, &str, &[&str])| CompletionTable {
            schema: (*schema).into(),
            name: (*name).into(),
            kind: DbTableKind::Table,
            columns: columns.iter().map(column).collect(),
        };
        let tables = tables.iter().map(table).collect();
        CompletionModel { default_schema: "public".into(), tables, foreign_keys: Vec::new() }
    }

    fn found(tables: &[(&str, &str, &[&str])]) -> Vec<(String, String)> {
        let problems = problems(&table(BOOK).unwrap(), &model(tables));
        problems.into_iter().map(|p| (BOOK[p.range].to_owned(), p.message)).collect()
    }

    #[test]
    fn a_generated_file_tells_its_table_and_columns() {
        let table = table(BOOK).unwrap();
        assert_eq!((table.schema.as_str(), table.name.as_str(), &BOOK[table.range]), ("public", "book", "book"));
        let columns: Vec<_> = table.columns.iter().map(|(name, r)| (name.as_str(), &BOOK[r.clone()])).collect();
        assert_eq!(columns, [("id", "id"), ("title", "title")]);
        assert_eq!(super::table(&BOOK.replace("go-jet", "hand")), None);
    }

    #[test]
    fn names_in_a_query_stand_for_tables_and_columns() {
        let at = |marked: &str| {
            let caret = marked.find('|').unwrap();
            named_at(&marked.replacen('|', "", 1), caret, ["other", BOOK].into_iter())
        };
        let title = Some((1, Some("title".to_owned())));
        assert_eq!(at("SELECT(table.Book.Ti|tle)"), title);
        assert_eq!(at("SELECT(Book.Title|, x)"), title);
        assert_eq!(at("FROM(table.Bo|ok)"), Some((1, None)));
        let windows = BOOK.replace('\n', "\r\n");
        assert_eq!(named_at("Book.Title", 7, [windows.as_str()].into_iter()), Some((0, Some("title".to_owned()))));
        assert_eq!(at("SELECT(table.Book|.Title)"), Some((1, None)));
        assert_eq!(at("table.Book.AllCol|umns"), Some((1, None)));
        assert_eq!(at("é.Boo|k"), Some((1, None)));
        assert_eq!(at("table.Author|"), None);
        assert_eq!(named_at(BOOK, 3, [BOOK].into_iter()), Some((0, None)));
    }

    #[test]
    fn code_that_fits_has_no_problems() {
        assert_eq!(found(&[("public", "book", &["title", "id"])]), []);
        // Nothing is known of the schema.
        assert_eq!(found(&[]), []);
        assert_eq!(found(&[("other", "book", &[])]), []);
    }

    #[test]
    fn what_changed_in_the_database_is_found() {
        let of = |word: &str, message: &str| (word.to_owned(), message.to_owned());
        assert_eq!(
            found(&[("public", "author", &["id"])]),
            [of("book", "The database has no table 'book': the go-jet code is out of date")]
        );
        assert_eq!(
            found(&[("public", "book", &["id", "name", "year"])]),
            [
                of("book", "Columns 'name', 'year' of table 'book' are not in the go-jet code"),
                of("title", "Table 'book' has no column 'title': the go-jet code is out of date"),
            ]
        );
    }
}
