use super::*;
use std::sync::LazyLock;

static SYNTAX: LazyLock<Syntax> = LazyLock::new(Syntax::new);

/// The strings with a language in a Go file, as `grammar:part|part`.
fn found(text: &str) -> Vec<String> {
    let read = |p: crate::ParsedTree<'_>| string_injections(p.grammar, p.tree.root_node(), text);
    let found = SYNTAX.with_parsed(&LanguageId::new("go"), text, &|| false, read).unwrap();
    let parts = |ranges: &[Range<usize>]| ranges.iter().map(|r| &text[r.clone()]).collect::<Vec<_>>().join("|");
    found.iter().map(|(grammar, ranges)| format!("{grammar}:{}", parts(ranges))).collect()
}

fn in_function(statement: &str) -> String {
    format!("package a\n\nfunc f() {{\n\t{statement}\n}}\n")
}

#[test]
fn statements_and_clauses_are_sql_without_a_comment() {
    for (statement, expected) in [
        ("q := `SELECT id FROM book`", &["sql:SELECT id FROM book"][..]),
        ("q := `\n\t-- the newest\n\tSELECT 1`", &["sql:\n\t-- the newest\n\tSELECT 1"]),
        ("q := `/* newest */ (SELECT id FROM book)`", &["sql:/* newest */ (SELECT id FROM book)"]),
        ("q := \"SELECT count(*)\"", &["sql:SELECT count(*)"]),
        ("q := `select b.id\nfrom book b`", &["sql:select b.id\nfrom book b"]),
        ("q := \"select * from book\"", &["sql:select * from book"]),
        ("q := `INSERT INTO book (id) VALUES ($1)`", &["sql:INSERT INTO book (id) VALUES ($1)"]),
        ("q := `UPDATE book SET title = $1`", &["sql:UPDATE book SET title = $1"]),
        ("q := `DELETE FROM book`", &["sql:DELETE FROM book"]),
        ("q := `WITH old AS (SELECT 1) SELECT 2`", &["sql:WITH old AS (SELECT 1) SELECT 2"]),
        ("q := `CREATE UNIQUE INDEX i ON book (id)`", &["sql:CREATE UNIQUE INDEX i ON book (id)"]),
        ("q := `CREATE OR REPLACE VIEW v AS SELECT 1`", &["sql:CREATE OR REPLACE VIEW v AS SELECT 1"]),
        ("q := `LEFT JOIN author a ON a.id = b.author_id`", &["sql:LEFT JOIN author a ON a.id = b.author_id"]),
        ("q += \" ORDER BY id DESC\"", &["sql: ORDER BY id DESC"]),
        ("q += \" AND title = $2\"", &["sql: AND title = $2"]),
        ("q += ` ON CONFLICT (id) DO NOTHING`", &["sql: ON CONFLICT (id) DO NOTHING"]),
        ("q += `recent AS (SELECT id FROM book)`", &["sql:recent AS (SELECT id FROM book)"]),
        ("q := `EXPLAIN SELECT id FROM book`", &["sql:EXPLAIN SELECT id FROM book"]),
        ("q := `GRANT SELECT ON book TO reader`", &["sql:GRANT SELECT ON book TO reader"]),
        // A call that takes a statement needs less.
        ("db.ExecContext(ctx, \"truncate book\")", &["sql:truncate book"]),
        ("tx.QueryRow(ctx, `select now()`)", &["sql:select now()"]),
        ("batch.Queue(\"delete from book\")", &["sql:delete from book"]),
    ] {
        assert_eq!(found(&in_function(statement)), expected, "{statement}");
    }
}

#[test]
fn other_text_is_not_sql() {
    for statement in [
        "s := \"select a file from the list\"",
        "s := \"update failed\"",
        "s := \"Update all fields\"",
        "s := \"delete from the cache\"",
        "s := \"with order created_at asc\"",
        "s := \"create user\"",
        "s := \"insert into the queue\"",
        "s := \"SELECT\"",
        "s := \"SELECTED = 1\"",
        "s := \"WHERE\"",
        "s := \"FROM alpine\"",
        "mux.HandleFunc(\"DELETE /books/{id}\", remove)",
        "mux.HandleFunc(\"GET /books/{id}\", book)",
        "err := fmt.Errorf(\"SELECT id FROM book: %w\", err)",
        "err := errors.Wrap(err, \"select * from book\")",
        "log.Printf(\"update book: set=%v\", x)",
        "slog.Info(\"DELETE FROM book\", \"id\", 1)",
        "t.Run(\"SELECT id FROM book\", func(t *testing.T) {})",
        "exec.Command(\"update\", \"--all\")",
        "db.Exec(ctx, name, \"some value\")",
        "db.Get(ctx, \"create\")",
        "s := ``",
        "s := \"",
    ] {
        assert_eq!(found(&in_function(statement)), [""; 0], "{statement}");
    }
    let tags = "package a\n\nimport \"SELECT 1\"\n\ntype A struct {\n\tID int `SELECT * FROM book`\n}\n";
    assert_eq!(found(tags), [""; 0]);
}

#[test]
fn what_is_joined_is_one_text() {
    for (statement, expected) in [
        ("q := `SELECT ` + columns + ` FROM book`", &["sql:SELECT | FROM book"][..]),
        ("q := \"SELECT id \" +\n\t\t\"FROM book\"", &["sql:SELECT id |FROM book"]),
        ("q := (`SELECT id ` + (`FROM ` + table))", &["sql:SELECT id |FROM "]),
        ("q := `UPDATE book ` + set", &["sql:UPDATE book "]),
        // The call inside is another text.
        ("q := `SELECT 1 ` + where(`WHERE id = $1`) + ` LIMIT 1`", &["sql:SELECT 1 | LIMIT 1", "sql:WHERE id = $1"]),
        ("s := \"plain \" + \"SELECT 1\"", &[]),
    ] {
        assert_eq!(found(&in_function(statement)), expected, "{statement}");
    }
}

#[test]
fn constants_joined_into_sql_are_sql() {
    let text = "package a\n\nconst columns = `id, title, ` + more\n\nconst (\n\tmore = \"year, \" + title\n\ttitle = \"title\"\n\tname = \"All books\"\n\tother = \"id, title\"\n)\n\n\
                var a, tail = \"x y\", ` b.id = 1`\n\nfunc f() {\n\tq := `SELECT ` + columns + ` FROM book WHERE` + tail + name\n\
                \tother := \"local\"\n}\n";
    assert_eq!(found(text), ["sql:id, title, ", "sql:year, ", "sql: b.id = 1", "sql:SELECT | FROM book WHERE"]);
}

#[test]
fn verbs_and_escapes_are_not_sql() {
    for (statement, expected) in [
        (
            "q := fmt.Sprintf(`SELECT %s FROM %[2]s WHERE a LIKE '%%x' LIMIT %d`, a, b, 1)",
            &["sql:SELECT | FROM | WHERE a LIKE '%%x' LIMIT "][..],
        ),
        ("q := `SELECT 5 % 3 FROM book`", &["sql:SELECT 5 % 3 FROM book"]),
        ("q := fmt.Sprintf(\"SELECT 5 %\")", &["sql:SELECT 5 %"]),
        // Two words with nothing but a line break between them.
        ("q := \"SELECT id\\nFROM book\\n\\tWHERE 1=1\"", &["sql:SELECT id", "sql:FROM book", "sql:WHERE 1=1"]),
        ("q := \"SELECT id,\\n title FROM book\"", &["sql:SELECT id,| title FROM book"]),
        ("q := \"\\n\\tSELECT id FROM book\"", &["sql:SELECT id FROM book"]),
    ] {
        assert_eq!(found(&in_function(statement)), expected, "{statement}");
    }
}

#[test]
fn builders_of_go_jet_and_squirrel_take_clauses() {
    let jet = |import: &str| {
        format!(
            "package a\n\nimport . \"{import}\"\n\nvar e = RawBool(\"book.year > #y\", RawArgs{{\"#y\": 1}})\n\
             var n = Raw(\"now()\")\n"
        )
    };
    assert_eq!(found(&jet("github.com/go-jet/jet/v2/postgres")), ["sql:book.year > #y", "sql:now()"]);
    assert_eq!(found(&jet("example.com/other")), [""; 0]);

    let squirrel = |import: &str| {
        format!(
            "package a\n\nimport sq \"{import}\"\n\nvar q = sq.Select(\"id\").Column(\"id\").\n\
             \tWhere(\"title = ?\", \"some title\").Suffix(\"returning id\")\n"
        )
    };
    assert_eq!(found(&squirrel("github.com/Masterminds/squirrel")), ["sql:title = ?", "sql:returning id"]);
    assert_eq!(found(&squirrel("example.com/other")), [""; 0]);
}

#[test]
fn a_comment_decides_the_language() {
    let text = "package a\n\n// language=JSON\nconst a = `SELECT * FROM book`\n\n// language=text\nconst b = `SELECT 1`\n\n\
                // language=SQL\nconst c = `SELECT 2`\n";
    assert_eq!(found(text), ["json:SELECT * FROM book", "text:SELECT 1", "sql:SELECT 2"]);
}

#[test]
fn pieces_of_a_statement_have_their_keywords() {
    use crate::SyntaxHighlightKind as K;
    let text = "package a\n\nfunc f() {\n\tq := `SELECT ` + columns + `\n\tFROM book` + \"\\nWHERE id = $1\"\n\
                \t// language=SQL\n\tr := `SELECT 2`\n}\n";
    let read = |p: crate::ParsedTree<'_>| sql_tokens(p.grammar, p.tree.root_node(), text);
    let found = SYNTAX.with_parsed(&LanguageId::new("go"), text, &|| false, read).unwrap();
    let found: Vec<_> = found.iter().map(|(r, kind)| (&text[r.clone()], *kind)).collect();
    assert_eq!(
        found,
        [
            ("SELECT", K::Keyword),
            ("FROM", K::Keyword),
            ("book", K::Variable),
            ("WHERE", K::Keyword),
            ("id", K::Variable),
            ("=", K::Operator),
            ("$1", K::Attribute),
        ]
    );
}

/// The tokens of a file in `language` that have the colour of no string.
fn coloured(language: &str, text: &str) -> Vec<(String, crate::SyntaxHighlightKind)> {
    let read = |p: crate::ParsedTree<'_>| string_tokens(p.grammar, p.tree.root_node(), text);
    let found = SYNTAX.with_parsed(&LanguageId::new(language), text, &|| false, read).unwrap();
    assert!(found.windows(2).all(|w| w[0].0.end <= w[1].0.start), "{text}: {found:?}");
    found.into_iter().map(|(range, kind)| (text[range].to_owned(), kind)).collect()
}

#[test]
fn parts_of_go_strings_have_colours_of_their_own() {
    use crate::SyntaxHighlightKind as K;
    for (statement, expected) in [
        (
            "fmt.Printf(\"%-5s: %[1]d %% of %v\\n\", a)",
            &[("%-5s", K::Escape), ("%[1]d", K::Escape), ("%%", K::Escape), ("%v", K::Escape)][..],
        ),
        ("return fmt.Errorf(\"read: \"+\"%w\", err)", &[("%w", K::Escape)]),
        ("t.Logf(name, \"100%s\")", &[("%s", K::Escape)]),
        ("fmt.Println(\"100%s\")", &[]),
        ("fmt.Printf(\"a\", \"%s\")", &[]),
        ("buf(\"%s\")", &[("%s", K::Escape)]),
        (
            "s := `{\"id\": 1, \"ok\": true, \"tags\": [\"a\", null]}`",
            &[
                ("\"id\"", K::Property),
                ("1", K::Number),
                ("\"ok\"", K::Property),
                ("true", K::Keyword),
                ("\"tags\"", K::Property),
                ("null", K::Keyword),
            ],
        ),
        (
            "s := fmt.Sprintf(`{\"id\": %d, \"name\": \"%s\"}`, 1, n)",
            &[("\"id\"", K::Property), ("%d", K::Escape), ("\"name\"", K::Property), ("%s", K::Escape)],
        ),
        ("s := `{{ .Name }}`", &[]),
        ("s := `[section]`", &[]),
        ("s := `{\"id\": }`", &[]),
        (
            "re := regexp.MustCompile(`^(?P<id>\\d+)[a-z\\]]*$`)",
            &[
                ("^", K::Operator),
                ("(?P<id>", K::Keyword),
                ("\\d", K::Escape),
                ("+", K::Operator),
                (")", K::Keyword),
                ("[a-z\\]]", K::Regexp),
                ("*", K::Operator),
                ("$", K::Operator),
            ],
        ),
        ("re := other.MustCompile(`^a$`)", &[]),
        (
            "mux.Handle(\"GET /books/{id}/{$}\", h)",
            &[("GET", K::Keyword), ("{id}", K::Attribute), ("{$}", K::Attribute)],
        ),
        ("s := \"GET a book\"", &[]),
        (
            "q := fmt.Sprintf(`SELECT %s FROM a`, b)",
            &[("SELECT", K::Keyword), ("%s", K::Escape), ("FROM", K::Keyword), ("a", K::Variable)],
        ),
        ("s := \"\"", &[]),
    ] {
        let expected: Vec<_> = expected.iter().map(|(word, kind)| ((*word).to_owned(), *kind)).collect();
        assert_eq!(coloured("go", &in_function(statement)), expected, "{statement}");
    }
}

#[test]
fn tags_have_keys_and_options() {
    use crate::SyntaxHighlightKind as K;
    let text = "package a\n\ntype A struct {\n\tID int `json:\"id,omitempty\" db:\"id\"`\n\tB  int \"plain\"\n}\n";
    let expected = [("json", K::Attribute), ("omitempty", K::Keyword), ("db", K::Attribute)];
    assert_eq!(coloured("go", text), expected.map(|(word, kind)| (word.to_owned(), kind)));
}
