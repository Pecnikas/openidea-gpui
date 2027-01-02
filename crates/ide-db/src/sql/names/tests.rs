use super::*;
use crate::model::CompletionColumn;

fn table(schema: &str, name: &str, columns: &[&str]) -> CompletionTable {
    let column = |name: &&str| CompletionColumn {
        name: (*name).to_owned(),
        data_type: "text".into(),
        nullable: true,
        primary_key: false,
        has_default: false,
        comment: None,
    };
    CompletionTable {
        schema: schema.into(),
        name: name.into(),
        kind: DbTableKind::Table,
        columns: columns.iter().map(column).collect(),
    }
}

fn model() -> CompletionModel {
    CompletionModel {
        default_schema: "public".into(),
        tables: vec![
            table("public", "book", &["id", "title", "author_id", "Mixed"]),
            table("public", "author", &["id", "name"]),
            table("audit", "event", &["at"]),
        ],
        foreign_keys: Vec::new(),
    }
}

/// The names at `|`, and what they replace.
fn names(sql: &str) -> Option<(String, Vec<String>)> {
    let at = sql.find('|').unwrap();
    let text = sql.replacen('|', "", 1);
    let (range, names) = complete(&text, at, DbDriver::Postgres, &model())?;
    Some((text[range].to_owned(), names.into_iter().map(|n| n.name).collect()))
}

#[test]
fn tables_complete_after_from_and_join() {
    let all = ["book", "author", "audit.event", "audit", "public"];
    for sql in ["SELECT * FROM |", "SELECT * FROM book b JOIN |", "INSERT INTO |", "UPDATE |", "SELECT 1 FROM book, |"]
    {
        assert_eq!(names(sql).unwrap(), (String::new(), all.map(String::from).to_vec()), "{sql}");
    }
    assert_eq!(names("SELECT * FROM bo|ok WHERE id = 1").unwrap().0, "book");
    assert_eq!(names("SELECT * FROM audit.|").unwrap().1, ["event"]);
    assert_eq!(names("WITH recent AS (SELECT 1) SELECT * FROM |").unwrap().1[0], "recent");
}

#[test]
fn columns_complete_from_the_tables_in_reach() {
    let book = ["id", "title", "author_id", "\"Mixed\""];
    for sql in [
        "SELECT b.| FROM book b",
        "SELECT b.ti|t FROM public.book AS b",
        "SELECT book.| FROM book",
        "SELECT | FROM book",
        "SELECT \u{FFFC}, | FROM book",
        "SELECT id FROM book WHERE |",
        "INSERT INTO book (|",
        "INSERT INTO book (id, |) VALUES (1)",
        "UPDATE book SET |",
        "SELECT 1 FROM author a WHERE EXISTS (SELECT 1 FROM book b WHERE b.|)",
        "SELECT 1; SELECT | FROM book; SELECT 1 FROM author",
    ] {
        assert_eq!(names(sql).unwrap().1, book, "{sql}");
    }
    assert_eq!(names("SELECT | FROM author a").unwrap().1, ["id", "name", "a"]);
    // A subquery sees the tables around it, not the other way round.
    let inner = "SELECT 1 FROM author a WHERE a.id IN (SELECT a.| FROM book b)";
    assert_eq!(names(inner).unwrap().1, ["id", "name"]);
    assert_eq!(names("SELECT b.| FROM author WHERE id IN (SELECT 1 FROM book b)").unwrap().1, [""; 0]);
}

#[test]
fn nothing_completes_in_values_and_comments() {
    for sql in ["SELECT 'a|' FROM book", "SELECT 1 -- a|\nFROM book", "SELECT 1 -- |", "SELECT $1| FROM book"] {
        assert_eq!(names(sql), None, "{sql}");
    }
    assert!(names("SELECT 1 -- a\n| FROM book").is_some());
}

fn problems(sql: &str, open: bool) -> Vec<String> {
    let model = model();
    let found = unresolved(sql, open, &[(DbDriver::Postgres, &model)], &["scratch".into()]);
    found.into_iter().map(|u| format!("{}@{}", u.message, &sql[u.range])).collect()
}

#[test]
fn names_the_database_does_not_have_are_found() {
    for (sql, expected) in [
        ("SELECT id FROM bok", &["Unresolved table 'bok'@bok"][..]),
        ("SELECT id FROM public.bok", &["Unresolved table 'bok'@bok"]),
        ("SELECT b.id, b.titel FROM book b", &["Unresolved column 'titel' of table 'book'@titel"]),
        (
            "SELECT a.title FROM book b JOIN author a ON a.id = b.author",
            &["Unresolved column 'title' of table 'author'@title", "Unresolved column 'author' of table 'book'@author"],
        ),
        ("INSERT INTO book (id, titel) VALUES ($1, $2)", &["Unresolved column 'titel' of table 'book'@titel"]),
        ("UPDATE book SET titel = $1, title = lower(x, y = 1)", &["Unresolved column 'titel' of table 'book'@titel"]),
        ("DELETE FROM bok; SELECT 1 FROM athor", &["Unresolved table 'bok'@bok", "Unresolved table 'athor'@athor"]),
    ] {
        assert_eq!(problems(sql, false), expected, "{sql}");
    }
}

#[test]
fn what_cannot_be_told_is_left_alone() {
    for sql in [
        "SELECT b.id, b.\"Mixed\", b.ctid, b.* FROM book b",
        "SELECT ID, B.Title FROM BOOK b",
        "SELECT unknown_column FROM book",
        "SELECT x.id FROM (SELECT 1 AS id) x",
        "SELECT x.y FROM generate_series(1, 2) x",
        "WITH bok AS (SELECT 1 AS y) SELECT bok.y FROM bok",
        "WITH book AS (SELECT 1 AS y) SELECT book.y FROM book",
        "SELECT extract(year FROM at), trim(both FROM t) FROM book",
        "SELECT 1 FROM book WHERE title IS DISTINCT FROM other",
        "SELECT id FROM book FOR UPDATE",
        "SELECT id FROM scratch",
        "CREATE TEMP TABLE IF NOT EXISTS mine (id int); SELECT mine.x FROM mine",
        "SELECT 1 FROM pg_class",
        "SELECT 1 FROM information_schema.tables",
        "SELECT 1 FROM audit.unknown",
        "SELECT 1 FROM event",
        "SELECT id FROM \u{FFFC}",
        "SELECT id FROM book_\u{FFFC}",
        "SELECT b.title\u{FFFC} FROM book b",
        "SELECT b.\u{FFFC}x FROM book b",
        "\u{FFFC} SELECT id FROM bok",
        "SELECT id FROM $1",
        "INSERT INTO book (id) VALUES (1) ON CONFLICT (id) DO UPDATE SET title = excluded.titel",
        "UPDATE book b SET title = a.name FROM author a WHERE a.id = b.author_id",
        "SELECT 'x FROM bok'",
        "SELECT b.x FROM bok b JOIN \u{FFFC} b",
    ] {
        assert_eq!(problems(sql, false), [""; 0], "{sql}");
    }
    assert_eq!(problems("SELECT id FROM bok", true), [""; 0]);
    // A column of a table that is there is wrong whatever is joined.
    assert_eq!(problems("SELECT b.x FROM book b", true).len(), 1);
}

/// The table that is none, in both spellings.
#[test]
fn dual_is_no_table_of_mysql() {
    for (driver, expected) in [(DbDriver::Mysql, 0), (DbDriver::Oracle, 0), (DbDriver::Postgres, 1)] {
        assert_eq!(unresolved("SELECT 1 FROM DUAL", false, &[(driver, &model())], &[]).len(), expected, "{driver:?}");
    }
}

#[test]
fn one_of_several_databases_is_enough() {
    let (own, other) = (model(), CompletionModel { tables: vec![table("public", "bok", &["id"])], ..model() });
    let both = [(DbDriver::Postgres, &own), (DbDriver::Postgres, &other)];
    assert_eq!(unresolved("SELECT id FROM bok", false, &both, &[]), []);
    assert_eq!(unresolved("SELECT id FROM neither", false, &both, &[]).len(), 1);
    assert_eq!(unresolved("SELECT id FROM neither", false, &[], &[]), []);
    let empty = CompletionModel { tables: Vec::new(), ..model() };
    assert_eq!(unresolved("SELECT id FROM bok", false, &[(DbDriver::Postgres, &empty)], &[]), []);
}

#[test]
fn the_columns_a_statement_returns() {
    for (text, expected) in [
        ("SELECT id, u.name, \"Full Name\" FROM users u", Some(vec!["id", "name", "Full Name"])),
        ("SELECT DISTINCT count(*) AS n, sum(a.x) total, id::text FROM a", Some(vec!["n", "total", "id"])),
        ("WITH a AS (SELECT x FROM b) SELECT y AS z FROM a UNION SELECT 1", Some(vec!["z"])),
        ("INSERT INTO a (x) VALUES ($1) RETURNING id, x AS type", Some(vec!["id", "type"])),
        ("SELECT * FROM a", None),
        ("SELECT id, a.* FROM a", None),
        ("SELECT count(*) FROM a", None),
        ("SELECT id, {} FROM a", None),
        ("SELECT $1, true", None),
        ("SELECT id + 1 FROM a", None),
        ("DELETE FROM a", None),
        ("SELECT", None),
        ("", None),
    ] {
        let expected = expected.map(|names| names.into_iter().map(str::to_owned).collect::<Vec<_>>());
        assert_eq!(super::returned(text, DbDriver::Postgres), expected, "{text}");
    }
}
