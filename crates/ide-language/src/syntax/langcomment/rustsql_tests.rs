use super::*;
use std::sync::LazyLock;

static SYNTAX: LazyLock<Syntax> = LazyLock::new(Syntax::new);

/// The strings with a language in a Rust file, as `grammar:part|part`.
fn found(text: &str) -> Vec<String> {
    let read = |p: crate::ParsedTree<'_>| string_injections(p.grammar, p.tree.root_node(), text);
    let found = SYNTAX.with_parsed(&LanguageId::new("rust"), text, &|| false, read).unwrap();
    let parts = |ranges: &[Range<usize>]| ranges.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>().join("|");
    found.iter().map(|(grammar, ranges)| format!("{grammar}:{}", parts(ranges))).collect()
}

fn in_function(code: &str) -> String {
    format!("fn f() {{ {code}; }}")
}

#[test]
fn what_databases_are_given_is_sql() {
    for (code, expected) in [
        ("sqlx::query(\"select 1\")", "sql:select 1"),
        ("sqlx::query_as::<_, User>(r#\"\n  select \"id\" from users\"#)", "sql:\n  select \"id\" from users"),
        ("query_scalar!(\"select a \" + \"from b\", id)", "sql:select a |from b"),
        ("sqlx::query_as!(User, \"select * from users where id = $1\", id)", "sql:select * from users where id = $1"),
        ("diesel::sql_query(\"vacuum\")", "sql:vacuum"),
        ("client.query_one(&\"SELECT 1\", &[])", "sql:SELECT 1"),
        ("QueryBuilder::<Postgres>::new(\"select a from b \")", "sql:select a from b "),
        ("format!(\"SELECT {} FROM {table} WHERE x = '{{}}'\", a)", "sql:SELECT | FROM | WHERE x = '{{}}'"),
    ] {
        assert_eq!(found(&in_function(code)), [expected], "{code}");
    }
    let consts =
        "const A: &str = \"CREATE TABLE a (id int)\";\nstatic B: &str = \"WITH x AS (SELECT 1) SELECT * FROM x\";";
    assert_eq!(found(consts).len(), 2);
}

#[test]
fn sentences_bytes_and_named_strings_are_not() {
    for code in [
        "say(\"Select a file from the list\")",
        "say(\"select one from the list\")",
        "say(\"UPDATE available\"); say(\"DELETE\"); say(\"SELECT ALL\")",
        "cmd.execute(\"open the door\")",
        "say(b\"SELECT a FROM b\")",
        "// \"SELECT a FROM b\"\n x()",
    ] {
        assert_eq!(found(&in_function(code)), [""; 0], "{code}");
    }
    assert_eq!(found("// language=text\nconst Q: &str = \"SELECT a FROM b\";"), ["text:SELECT a FROM b"]);
}

#[test]
fn a_statement_over_several_lines_is_one_text() {
    let text = in_function("conn.execute(\"SELECT id, \\\"Full Name\\\" \\\n    FROM users\", [])");
    let sql = SYNTAX.embedded_sql(&LanguageId::new("rust"), &text);
    assert_eq!(sql.len(), 1);
    assert_eq!(sql[0].text.split_whitespace().collect::<Vec<_>>().join(" "), "SELECT id, \"Full Name\" FROM users");
    assert!(!sql[0].open);
    let at = sql[0].text.find("users").unwrap();
    assert_eq!(sql[0].in_file(at..at + 5).map(|r| &text[r]), Some("users"));

    let made =
        SYNTAX.embedded_sql(&LanguageId::new("rust"), &in_function("format!(\"SELECT id FROM {t} WHERE a = 1\")"));
    assert!(made[0].text.contains(crate::SQL_VALUE));
}
