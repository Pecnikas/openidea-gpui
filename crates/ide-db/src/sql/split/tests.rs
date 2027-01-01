use super::*;
use crate::source::DbDriver;
use crate::sql::split::guard::mysql_guard;
use ide_core::CancellationToken;

#[test]
fn mysql_executable_comments_are_refused_outside_literals() {
    for sql in [
        "SELECT 1 /*!50000 , 2 */",
        "/*! START TRANSACTION READ WRITE; DELETE FROM t; */ SELECT 1",
        "SELECT 1 /*M!100000 , 2 */",
        "select 1 /*m! , 2 */",
        // Also inside a genuine comment: the conservative refusal cannot be bypassed by a
        // future difference between the guard's comment rules and the server's.
        "SELECT 1 -- /*! hidden in a comment */",
        "SELECT 1 # /*! hidden in a comment */",
        "SELECT 1 /* /*! inside a block comment */",
    ] {
        let error = mysql_guard(sql).unwrap_err();
        assert!(error.message.contains("executable comments"), "{sql}: {}", error.message);
    }
    // The same text inside a literal or a quoted identifier is data, not code.
    for sql in [
        "SELECT '/*! DELETE FROM t */'",
        "SELECT \"/*M! x */\", `/*! y */` FROM t",
        "SELECT 'it''s /*! fine */'",
        "SELECT 'a\\' /*! still text */'",
    ] {
        mysql_guard(sql).unwrap_or_else(|e| panic!("{sql}: {}", e.message));
    }
}

#[test]
fn mysql_dash_comment_uses_mysqls_ascii_rule_like_the_splitter() {
    // U+00A0 (NO-BREAK SPACE) and other Unicode spaces do not start a `--` comment on the
    // server: `--` is two minus signs and the executable comment that follows is code.
    for sql in [
        "SELECT 1 --\u{00a0}/*! x */",
        "SELECT 1 --\u{00a0}/*! FROM (SELECT 1 AS \u{00a0}) d; START TRANSACTION READ WRITE; DELETE FROM users; */",
        "SELECT 1 --\u{00a0}/*! FROM (SELECT 1 AS \u{00a0}) d INTO OUTFILE '/tmp/x' */",
        "SELECT 1 --\u{2003}/*M! DELETE FROM users */",
    ] {
        let error = mysql_guard(sql).unwrap_err();
        assert!(error.message.contains("executable comments"), "{sql}: {}", error.message);
    }
    // An ASCII space, tab or control character after `--` is a comment, as before.
    for sql in ["SELECT 1 -- ordinary comment\n+ 1", "SELECT 1 --\tcomment\n+ 1", "SELECT 1 --\n+ 1"] {
        mysql_guard(sql).unwrap_or_else(|e| panic!("{sql}: {}", e.message));
    }
    // `split` applies the same rule: the text after `--` is code (and the `;` there splits),
    // so the guard is the layer that refuses the executable comment.
    assert_eq!(texts("SELECT 5 --\u{00a0} 1; SELECT 2", DbDriver::Mysql), vec!["SELECT 5 --\u{00a0} 1", "SELECT 2"]);
    assert_eq!(texts("SELECT 5 -- 1; SELECT 2", DbDriver::Mysql), vec!["SELECT 5 -- 1; SELECT 2"]);
}

#[test]
fn mysql_into_outfile_is_refused_outside_literals_and_comments() {
    for sql in [
        "SELECT * FROM t INTO OUTFILE '/tmp/x'",
        "SELECT * FROM t INTO DUMPFILE '/tmp/x'",
        "SELECT * FROM t INTO/**/OUTFILE '/tmp/x'",
        "SELECT * FROM t INTO /* c */\n OUTFILE '/tmp/x'",
        "select * from t into outfile '/tmp/x'",
    ] {
        let error = mysql_guard(sql).unwrap_err();
        assert!(error.message.contains("INTO OUTFILE"), "{sql}: {}", error.message);
    }
    for sql in [
        "SELECT 'INTO OUTFILE /tmp/x'",
        "SELECT 1 AS outfile, 2 AS dumpfile FROM t",
        "SELECT 1 /* INTO OUTFILE '/tmp/x' */",
        "SELECT 1 -- INTO OUTFILE '/tmp/x'",
        "SELECT @outfile FROM t",
    ] {
        mysql_guard(sql).unwrap_or_else(|e| panic!("{sql}: {}", e.message));
    }
}

#[test]
fn clickhouse_session_settings_split_after_comments_and_quoted_values() {
    let set = "# leading ;\n/* outer /* nested ; */ tail ; */ SET log_comment='a;b', max_threads=1";
    let query = "SELECT getSetting('log_comment')";
    let script = format!("{set}; {query};");
    let statements: Vec<_> = split(&script, DbDriver::Clickhouse).into_iter().map(|item| item.text).collect();
    assert_eq!(statements, [set, query]);
}

fn texts(sql: &str, d: DbDriver) -> Vec<String> {
    split(sql, d).into_iter().map(|s| s.text).collect()
}

fn texts_for(sql: &str, d: DbDriver, duckdb: bool) -> Vec<String> {
    split_for(sql, d, duckdb).into_iter().map(|s| s.text).collect()
}

#[test]
fn splits_on_semicolons_outside_literals_and_comments() {
    let sql = "select 'a;b' as x; -- c;d\nselect \"x;y\" from t /* ; */;\n\n-- only a comment;\n";
    assert_eq!(texts(sql, DbDriver::Sqlite), vec!["select 'a;b' as x", "-- c;d\nselect \"x;y\" from t /* ; */"]);
}

#[test]
fn mysql_backticks_hashes_and_backslashes() {
    let sql = "select `a;b`, 'it\\'s;' from t # x;y\n; select 2";
    assert_eq!(texts(sql, DbDriver::Mysql), vec!["select `a;b`, 'it\\'s;' from t # x;y", "select 2"]);
}

#[test]
fn clickhouse_backticks_and_escaped_quotes_keep_statements_intact() {
    let query = r#"SELECT `a\`;b`, "c\";d", 'it\'s;safe'; SELECT 2"#;
    assert_eq!(texts(query, DbDriver::Clickhouse), vec![r#"SELECT `a\`;b`, "c\";d", 'it\'s;safe'"#, "SELECT 2"]);
}

#[test]
fn postgres_dollar_quotes() {
    let sql = "create function f() returns int as $$ select 1; $$ language sql; select $1::int; do $x$ begin; end $x$";
    assert_eq!(
        texts(sql, DbDriver::Postgres),
        vec![
            "create function f() returns int as $$ select 1; $$ language sql",
            "select $1::int",
            "do $x$ begin; end $x$"
        ]
    );
}

#[test]
fn duckdb_dollar_bodies_and_escape_strings_over_jdbc() {
    // A DuckDB console is a Jdbc source whose vendor is `duckdb`: its `$$ … $$` bodies and
    // `E'…'` escape strings are literals, and a `;` inside them ends no statement.
    let sql = "create or replace macro m(x) as $$ if x > 0 then x; else 0 end $$; select m(1);";
    assert_eq!(
        texts_for(sql, DbDriver::Jdbc, true),
        vec!["create or replace macro m(x) as $$ if x > 0 then x; else 0 end $$", "select m(1)",]
    );
    assert_eq!(
        texts_for("select $$;delete from t$$ as x;", DbDriver::Jdbc, true),
        vec!["select $$;delete from t$$ as x"],
    );
    assert_eq!(
        texts_for("select $b$;select 2$b$ as x; select 3", DbDriver::Jdbc, true),
        vec!["select $b$;select 2$b$ as x", "select 3"],
    );
    assert_eq!(
        texts_for("select E'it\\'s a ; test' as x;", DbDriver::Jdbc, true),
        vec!["select E'it\\'s a ; test' as x"],
    );
    // `$1` parameters and an unterminated $name open no dollar quote.
    assert_eq!(
        texts_for("select $1, $name from t; select 2", DbDriver::Jdbc, true),
        vec!["select $1, $name from t", "select 2"],
    );
    // Plain `split` keeps its behavior, and postgres reads the same text alike either way.
    assert_eq!(texts_for("select $$;$$ as x;", DbDriver::Jdbc, false).len(), 2);
    assert_eq!(texts_for("select $$;$$ as x;", DbDriver::Postgres, true).len(), 1);
    assert_eq!(texts_for("select $$;$$ as x;", DbDriver::Postgres, false).len(), 1);
}
#[test]
fn postgres_and_sql_server_nest_block_comments() {
    let sql = "/* outer /* inner */ ; DELETE FROM b; */ SELECT 1";
    for driver in [DbDriver::Postgres, DbDriver::SqlServer] {
        assert_eq!(texts(&format!("{sql}; SELECT 2"), driver), vec![sql, "SELECT 2"]);
        assert_eq!(statement_at(sql, 25, driver).map(|s| s.text).as_deref(), Some(sql));
        assert_eq!(texts("/* open /* ; */ ; DELETE FROM b", driver), Vec::<String>::new());
    }
    for driver in [DbDriver::Mysql, DbDriver::Sqlite, DbDriver::Oracle, DbDriver::Snowflake] {
        assert_eq!(texts("/* a /* b */ SELECT 1; SELECT 2", driver), vec!["/* a /* b */ SELECT 1", "SELECT 2"]);
    }
}

#[test]
fn postgres_escape_strings_and_dollars_in_names() {
    for sql in [r"SELECT E'it\'s; DELETE FROM b; --'", r"SELECT e'a\\', E'it''s; \';'"] {
        assert_eq!(texts(&format!("{sql}; SELECT 2"), DbDriver::Postgres), vec![sql, "SELECT 2"]);
        assert_eq!(statement_at(sql, 22, DbDriver::Postgres).map(|s| s.text).as_deref(), Some(sql));
    }
    // A backslash is plain in other strings, also after a word that ends in `e`.
    for sql in [r"SELECT 'a\'", r"SELECT date'\'", r"SELECT U&'\'", r#"SELECT "a\""#] {
        assert_eq!(texts(&format!("{sql}; SELECT 2"), DbDriver::Postgres), vec![sql, "SELECT 2"]);
    }
    // A `$` inside a name opens no dollar quote.
    assert_eq!(
        texts("SELECT a$b$ FROM t; SELECT b$b$ FROM t", DbDriver::Postgres),
        vec!["SELECT a$b$ FROM t", "SELECT b$b$ FROM t"]
    );
}

#[test]
fn postgres_line_comments_end_at_a_carriage_return_like_the_server() {
    // `scan.l` reads `\r` as a newline, so the `;` after it ends the statement; MySQL and
    // SQLite keep a bare `\r` inside the comment.
    let sql = "SELECT 1 --\r; SELECT 2";
    assert_eq!(texts(sql, DbDriver::Postgres), vec!["SELECT 1 --", "SELECT 2"]);
    assert_eq!(texts(sql, DbDriver::Mysql), vec![sql]);
    assert_eq!(texts(sql, DbDriver::Sqlite), vec![sql]);
    assert_eq!(texts("SELECT 1 --\r\n; SELECT 2", DbDriver::Postgres), vec!["SELECT 1 --", "SELECT 2"]);
}

#[test]
fn mysql_double_quoted_strings_and_dashes() {
    let sql = r#"SELECT "say \"hi; DELETE FROM b; \"", 'a''b;', "c"";", `d``;`"#;
    assert_eq!(texts(&format!("{sql}; SELECT 2"), DbDriver::Mysql), vec![sql, "SELECT 2"]);
    assert_eq!(statement_at(sql, 24, DbDriver::Mysql).map(|s| s.text).as_deref(), Some(sql));
    // `--` starts a comment only before whitespace, a control character or the end.
    assert_eq!(texts("SELECT 5--1; SELECT 2", DbDriver::Mysql), vec!["SELECT 5--1", "SELECT 2"]);
    for comment in ["-- a;", "--\ta;", "--"] {
        assert_eq!(texts(&format!("SELECT 5 {comment}\n+ 1; SELECT 2"), DbDriver::Mysql).len(), 2);
        assert_eq!(texts(&format!("SELECT 1; {comment}"), DbDriver::Mysql), vec!["SELECT 1"]);
    }
    for driver in [DbDriver::Postgres, DbDriver::Sqlite, DbDriver::SqlServer, DbDriver::Oracle] {
        assert_eq!(texts("SELECT 5--1; SELECT 2", driver), vec!["SELECT 5--1; SELECT 2"]);
    }
}

#[test]
fn bracketed_and_backtick_names() {
    for (sql, driver) in [
        ("SELECT * FROM [a;b]", DbDriver::SqlServer),
        ("SELECT * FROM [a]];'b]", DbDriver::SqlServer),
        ("SELECT * FROM `a;b`, `c``;'d`", DbDriver::Sqlite),
        ("SELECT * FROM [c;d], [it's]", DbDriver::Sqlite),
        ("SELECT * FROM [e[;]", DbDriver::Sqlite),
    ] {
        assert_eq!(texts(&format!("{sql}; SELECT 2"), driver), vec![sql, "SELECT 2"]);
        assert_eq!(statement_at(sql, 16, driver).map(|s| s.text).as_deref(), Some(sql));
    }
    // Array subscripts and literals elsewhere.
    assert_eq!(texts("SELECT a[1; SELECT 2", DbDriver::Postgres), vec!["SELECT a[1", "SELECT 2"]);
    assert_eq!(texts("SELECT [1; SELECT 2", DbDriver::Clickhouse), vec!["SELECT [1", "SELECT 2"]);
}

#[test]
fn a_selection_keeps_literals_whole() {
    let sql = "SELECT 0; SELECT E'\\';'; SELECT 2";
    let s = statements_in(sql, 10, sql.len() as u32, DbDriver::Postgres);
    assert_eq!(s.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), vec!["SELECT E'\\';'", "SELECT 2"]);
}

#[test]
fn utf16_offsets() {
    let sql = "select '😀';\nselect 2;";
    let s = split(sql, DbDriver::Sqlite);
    assert_eq!((s[0].from, s[0].to), (0, 11));
    assert_eq!((s[1].from, s[1].to), (13, 21));
}

fn utf16_len(text: &str) -> u32 {
    text.chars().map(|c| c.len_utf16() as u32).sum()
}

fn assert_statement_offsets(sql: &str, statements: &[SqlStatement]) {
    let mut search_from = 0usize;
    for statement in statements {
        let at = sql[search_from..]
            .find(&statement.text)
            .unwrap_or_else(|| panic!("missing statement {:?}", statement.text))
            + search_from;
        assert_eq!(statement.from, utf16_len(&sql[..at]), "{:?}", statement.text);
        assert_eq!(statement.to, statement.from + utf16_len(&statement.text), "{:?}", statement.text);
        search_from = at + statement.text.len();
    }
}

#[test]
fn a_large_script_keeps_statement_text_and_utf16_offsets() {
    let mut sql = String::new();
    let mut expected = Vec::new();
    for n in 0..2500 {
        let statement = format!("select '{n}😀' as \"имя\"");
        sql.push_str(&statement);
        sql.push_str(";\n");
        expected.push(statement);
    }
    sql.push_str("/* 😀 /* nested ; */ tail */\nselect 2;\n");
    expected.push("/* 😀 /* nested ; */ tail */\nselect 2".into());
    let statements = split(&sql, DbDriver::Postgres);
    assert_eq!(statements.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), expected);
    assert_statement_offsets(&sql, &statements);

    let procedure = "CREATE PROCEDURE p()\nBEGIN\n  SELECT '😀';\n  SELECT 2;\nEND";
    let mysql = format!("DELIMITER //\n{procedure} //\nDELIMITER ;\nCALL p();\n");
    let mysql_statements = split(&mysql, DbDriver::Mysql);
    assert_eq!(mysql_statements.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), vec![procedure, "CALL p()"]);
    assert_statement_offsets(&mysql, &mysql_statements);

    let whole = statements_in(&sql, 0, utf16_len(&sql), DbDriver::Postgres);
    assert_eq!(whole, statements);
}

#[test]
fn statement_at_caret() {
    let sql = "select 1;\nselect 2;\n\n\nselect 3";
    let at = |o| statement_at(sql, o, DbDriver::Sqlite).map(|s| s.text);
    assert_eq!(at(0).as_deref(), Some("select 1"));
    assert_eq!(at(9).as_deref(), Some("select 1"), "right after ;");
    assert_eq!(at(12).as_deref(), Some("select 2"));
    assert_eq!(at(20).as_deref(), Some("select 2"), "end of line after ;");
    assert_eq!(at(21).as_deref(), Some("select 3"), "after blank lines, the next one");
    assert_eq!(at(30).as_deref(), Some("select 3"));
    assert_eq!(statement_at("  ", 1, DbDriver::Sqlite), None);
}

#[test]
fn selection() {
    let sql = "x; select 1; select 2; y";
    let s = statements_in(sql, 3, 21, DbDriver::Sqlite);
    assert_eq!(s.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(), vec!["select 1", "select 2"]);
    assert_eq!((s[1].from, s[1].to), (13, 21));
}

#[test]
fn oracle_keeps_plsql_blocks_as_one_statement() {
    let block = "begin\n  for r in (select 1 from dual) loop\n    null; -- ;\n  end loop;\nend";
    assert_eq!(texts(&format!("{block};\nselect 2;"), DbDriver::Oracle), vec![format!("{block};"), "select 2".into()]);
    let nested = "declare\n  x number;\nbegin\n  if x = 1 then\n    case when x = 2 then\n      null;\n    end case;\n    begin\n      null;\n    end;\n  end if;\nend";
    assert_eq!(
        texts(&format!("{nested};\nselect 3;"), DbDriver::Oracle),
        vec![format!("{nested};"), "select 3".into()]
    );
    // Plain SQL with CASE is unaffected; END IF does not close a block twice.
    assert_eq!(
        texts("select case when a = 1 then 2 end from t; select 2", DbDriver::Oracle),
        vec!["select case when a = 1 then 2 end from t", "select 2"]
    );
}

#[test]
fn oracle_slash_terminator_and_other_drivers_unaffected() {
    // `END;` ends the block; a following `/` (SQL*Plus's own terminator) adds nothing.
    assert_eq!(texts("begin\n  null;\nend;\n/\nselect 2", DbDriver::Oracle), vec!["begin\n  null;\nend;", "select 2"]);
    // A division is not a terminator.
    assert_eq!(texts("select 1 /\n 2 from dual", DbDriver::Oracle), vec!["select 1 /\n 2 from dual"]);
    assert_eq!(texts("select 'a;b' from t; select 2", DbDriver::Oracle), vec!["select 'a;b' from t", "select 2"]);
}

#[test]
fn oracle_create_units_keep_their_declarations_and_end() {
    let proc = "create or replace procedure p(a number) is\n  x number := 1;\nbegin\n  null;\nend p;";
    assert_eq!(texts(&format!("{proc}\nselect 1 from dual;"), DbDriver::Oracle), vec![proc, "select 1 from dual"]);
    let trigger = "CREATE TRIGGER t BEFORE INSERT ON x FOR EACH ROW\nDECLARE n NUMBER;\nBEGIN\n  :new.id := 1;\nEND;";
    assert_eq!(texts(&format!("{trigger}\nselect 2 from dual"), DbDriver::Oracle), vec![trigger, "select 2 from dual"]);
    // Packages end at `/` (or the end of the script), like in SQL*Plus.
    let spec = "create package k as\n  procedure a;\n  function f return number;\nend k;";
    let body = "create package body k as\n  procedure a is begin null; end;\n  function f return number is begin return 1; end;\nbegin\n  null;\nend k;";
    assert_eq!(
        texts(&format!("{spec}\n/\n{body}\n/\nselect 3 from dual;"), DbDriver::Oracle),
        vec![spec, body, "select 3 from dual"]
    );
    // Other CREATE statements and object types stay plain SQL.
    assert_eq!(
        texts("create view v as select 1 x from dual; create type t as object (a number); select 4", DbDriver::Oracle),
        vec!["create view v as select 1 x from dual", "create type t as object (a number)", "select 4"]
    );
}

#[test]
fn oracle_alternative_quoting_keeps_quotes_and_semicolons_inside() {
    assert_eq!(
        texts("INSERT INTO t VALUES (q'[it's]');\nINSERT INTO t VALUES ('x');\nSELECT 1 FROM dual;", DbDriver::Oracle),
        vec!["INSERT INTO t VALUES (q'[it's]')", "INSERT INTO t VALUES ('x')", "SELECT 1 FROM dual"]
    );
    // `[`, `{`, `(` and `<` close with their pair, any other delimiter with itself.
    for literal in [
        "q'[a';b]'",
        "q'{a';b}'",
        "q'(a';b)'",
        "q'<a';b>'",
        "q'!a';b!'",
        "Q'#a';b#'",
        "nq'[a';b]'",
        "NQ'|a';b|'",
        "q'[a]b';c]'",
        "q'!!'",
    ] {
        assert_eq!(
            texts(&format!("SELECT {literal} FROM dual; SELECT 2 FROM dual"), DbDriver::Oracle),
            vec![format!("SELECT {literal} FROM dual"), "SELECT 2 FROM dual".into()],
            "{literal}"
        );
    }
    let block = "begin\n  x := q'{it's; done}';\nend;";
    assert_eq!(texts(&format!("{block}\nselect 1 from dual"), DbDriver::Oracle), vec![block, "select 1 from dual"]);
    // A `q` that ends a longer word, or stands alone, quotes nothing.
    assert_eq!(
        texts("select xq'[a;' from t; select q, 'b;' q from t; select 3", DbDriver::Oracle),
        vec!["select xq'[a;' from t", "select q, 'b;' q from t", "select 3"]
    );
    // Unclosed, it swallows the rest like any other quote.
    assert_eq!(texts("select q'[a; select 2", DbDriver::Oracle), vec!["select q'[a; select 2"]);
    // Execute at caret and Execute selection read it alike.
    let sql = "SELECT q'[a;b]' FROM dual; SELECT 2 FROM dual";
    assert_eq!(statement_at(sql, 12, DbDriver::Oracle).map(|s| s.text).as_deref(), Some("SELECT q'[a;b]' FROM dual"));
    let s = statements_in(sql, 0, sql.len() as u32, DbDriver::Oracle);
    assert_eq!(
        s.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        vec!["SELECT q'[a;b]' FROM dual", "SELECT 2 FROM dual"]
    );
    // Other dialects have no alternative quoting.
    assert_eq!(texts("select q'[a';b]'; select 2", DbDriver::Sqlite), vec!["select q'[a'", "b]'; select 2"]);
}

#[test]
fn snowflake_bodies_comments_and_escapes_keep_statements_intact() {
    let procedure = "create procedure p() returns string language javascript as $$ var a = 1; return 'x;y'; $$";
    assert_eq!(
        texts(
            &format!("{procedure};\nselect 2; // done; really\nselect $1, 'it\\'s;here' from @stage;"),
            DbDriver::Snowflake
        ),
        vec![procedure, "select 2", "// done; really\nselect $1, 'it\\'s;here' from @stage"]
    );
    assert_eq!(texts("select 1 / 2; select 3", DbDriver::Snowflake), vec!["select 1 / 2", "select 3"]);
}

#[test]
fn snowflake_unquoted_bodies_and_urls_keep_statements_intact() {
    let task = "create task t warehouse = w as\nbegin\n  insert into a values (1);\n  delete from b;\nend";
    assert_eq!(texts(&format!("{task};\nselect 2;"), DbDriver::Snowflake), vec![task, "select 2"]);
    let procedure =
        "create procedure p() returns number language sql as\ndeclare\n  n number default 1;\nbegin\n  return n;\nend";
    assert_eq!(texts(&format!("{procedure};\nselect 2"), DbDriver::Snowflake), vec![procedure, "select 2"]);
    let alert = "create alert a schedule = '1 minute' if (exists (select 1)) then begin insert into h values (1); end";
    assert_eq!(texts(&format!("{alert}; select 2"), DbDriver::Snowflake), vec![alert, "select 2"]);
    // A column or alias named `begin` opens nothing.
    for plain in [
        "create view v as select 1 as begin, 2 as n",
        "create view v as select a as begin from t",
        "with x as (select 1 as begin) select * from x",
    ] {
        assert_eq!(texts(&format!("{plain}; select 2"), DbDriver::Snowflake), vec![plain, "select 2"]);
    }
    assert_eq!(
        texts(
            "put file:///tmp/a.csv @s; get @s/a.csv file:///tmp/; select 1 // note; here\n; select 2",
            DbDriver::Snowflake
        ),
        vec!["put file:///tmp/a.csv @s", "get @s/a.csv file:///tmp/", "select 1 // note; here", "select 2"]
    );
}

#[test]
fn snowflake_scripting_blocks_are_one_statement_and_transactions_are_not() {
    let block = "DECLARE\n  total NUMBER DEFAULT 0;\n  c CURSOR FOR SELECT n FROM t;\nBEGIN\n  FOR r IN c DO\n    \
                     IF (r.n > 1) THEN total := total + r.n; END IF;\n  END FOR;\n  \
                     LET label := CASE WHEN total > 9 THEN 'big' ELSE 'small' END;\n  \
                     BEGIN\n    INSERT INTO log VALUES (:label);\n  EXCEPTION WHEN OTHER THEN RETURN 'failed';\n  END;\n  \
                     RETURN total;\nEND;";
    assert_eq!(texts(&format!("{block}\nselect 2;"), DbDriver::Snowflake), vec![block, "select 2"]);
    let plain = "BEGIN\n  LET x := 1;\n  WHILE (x < 3) DO x := x + 1; END WHILE;\n  RETURN x;\nEND;";
    assert_eq!(
        texts(&format!("select 1;\n{plain}\nselect 3"), DbDriver::Snowflake),
        vec!["select 1", plain, "select 3"]
    );
    for begin in ["begin", "BEGIN TRANSACTION", "begin work", "BEGIN NAME t1"] {
        assert_eq!(
            texts(&format!("{begin};\ninsert into t values (1);\ncommit;"), DbDriver::Snowflake),
            vec![begin, "insert into t values (1)", "commit"]
        );
    }
    assert_eq!(
        texts("select case when a then 1 end, b from t; select 2", DbDriver::Snowflake),
        vec!["select case when a then 1 end, b from t", "select 2"]
    );
}

#[test]
fn sqlite_triggers_end_at_end_semicolon_like_sqlite3() {
    let trigger = "CREATE TRIGGER a_ins AFTER INSERT ON a BEGIN\n  INSERT INTO log VALUES ('inserted ' || NEW.id);\n  \
                       UPDATE a SET n = n + 1 WHERE id = NEW.id;\nEND";
    assert_eq!(
        texts(&format!("CREATE TABLE log (msg TEXT);\n{trigger};\nINSERT INTO a VALUES (1, 0);"), DbDriver::Sqlite),
        vec!["CREATE TABLE log (msg TEXT)", trigger, "INSERT INTO a VALUES (1, 0)"]
    );
    // Only `;` END `;` ends one, whatever CASE … END and comments it holds.
    let temp = "create temp trigger t after insert on a begin\n  select case when new.id > 0 then 1 end;\n  \
                    select 2; -- ; END ;\n  /* END; */ select 3;\nend\n";
    assert_eq!(texts(&format!("{temp};select 4"), DbDriver::Sqlite), vec![temp.trim_end(), "select 4"]);
    // Execute with the caret in the body runs the whole trigger.
    let console = "CREATE TRIGGER users_gone AFTER DELETE ON users BEGIN\n  INSERT INTO audit VALUES ('gone');\n  \
                       DELETE FROM sessions WHERE expires < datetime('now');\nEND;";
    let caret = console.find("FROM sessions").unwrap() as u32;
    let whole = console.trim_end_matches(';');
    assert_eq!(statement_at(console, caret, DbDriver::Sqlite).map(|s| s.text).as_deref(), Some(whole));
    // A transaction's BEGIN … END is no body.
    assert_eq!(texts("BEGIN; DELETE FROM a; END;", DbDriver::Sqlite), vec!["BEGIN", "DELETE FROM a", "END"]);
}

#[test]
fn postgres_begin_atomic_bodies_like_psql() {
    let procedure = "CREATE PROCEDURE insert_data(a integer, b integer)\nLANGUAGE SQL\nBEGIN ATOMIC\n  \
                         INSERT INTO tbl VALUES (a);\n  INSERT INTO tbl VALUES (b);\nEND";
    let function = "create or replace function classify(x integer) returns text language sql\nbegin atomic\n  \
                        select case when x > 0 then 'pos' else 'neg' end;\nend";
    assert_eq!(
        texts(
            &format!("CREATE TABLE tbl (n integer);\n{procedure};\n{function};\nCALL insert_data(1, 2);"),
            DbDriver::Postgres
        ),
        vec!["CREATE TABLE tbl (n integer)", procedure, function, "CALL insert_data(1, 2)"]
    );
    // Words in parentheses count for nothing, and other statements have no body.
    let named = "CREATE FUNCTION f(begin int) RETURNS int LANGUAGE sql RETURN 1";
    assert_eq!(texts(&format!("{named}; SELECT 2"), DbDriver::Postgres), vec![named, "SELECT 2"]);
    assert_eq!(
        texts("BEGIN; CALL insert_data(1, 2); END; SELECT case when true then 1 end", DbDriver::Postgres),
        vec!["BEGIN", "CALL insert_data(1, 2)", "END", "SELECT case when true then 1 end"]
    );
}

#[test]
fn mysql_delimiter_lines_set_the_terminator_like_the_mysql_client() {
    let procedure = "CREATE PROCEDURE p()\nBEGIN\n  SELECT 1;\n  SELECT 2;\nEND";
    assert_eq!(
        texts(&format!("DELIMITER //\n{procedure} //\nDELIMITER ;\nCALL p();"), DbDriver::Mysql),
        vec![procedure, "CALL p()"]
    );
    // mysqldump's `;;`, a quoted delimiter, a lower-case command and what follows the argument.
    for (command, delimiter) in
        [("DELIMITER ;;", ";;"), ("delimiter '$$'", "$$"), ("  DELIMITER $$ -- the rest is ignored", "$$")]
    {
        assert_eq!(
            texts(&format!("{command}\n{procedure}{delimiter}\nSELECT 3{delimiter}"), DbDriver::Mysql),
            vec![procedure, "SELECT 3"],
            "{command}"
        );
    }
    // Only at the start of a statement; an empty or backslashed argument is no command.
    for sql in ["SELECT 1\nDELIMITER //\n", "DELIMITER\n", "DELIMITER \\\\\n"] {
        assert_eq!(texts(&format!("{sql}SELECT 2"), DbDriver::Mysql), vec![format!("{sql}SELECT 2")]);
    }
    // A selection between the DELIMITER lines runs with the delimiter set above it.
    let script = format!("DELIMITER //\n{procedure} //\nSELECT 3 //\nDELIMITER ;");
    let from = script.find("CREATE").unwrap() as u32;
    let to = script.find("\nDELIMITER ;").unwrap() as u32;
    let selected: Vec<_> = statements_in(&script, from, to, DbDriver::Mysql).into_iter().map(|s| s.text).collect();
    assert_eq!(selected, vec![procedure, "SELECT 3"]);
}

#[test]
fn mysql_routine_bodies_keep_their_statements() {
    let trigger = "CREATE TRIGGER t_bi BEFORE INSERT ON t FOR EACH ROW BEGIN\n  SET NEW.a = 1;\n  SET NEW.b = 2;\nEND";
    let procedure = "CREATE DEFINER=`root`@`%` PROCEDURE p(IN n INT)\nBEGIN\n  DECLARE i INT DEFAULT 0;\n  \
                         lbl: LOOP\n    SET i = i + 1;\n    IF i >= n THEN LEAVE lbl; END IF;\n  END LOOP lbl;\n  \
                         CASE WHEN i > 1 THEN SELECT 'many'; ELSE SELECT 'one'; END CASE;\n  \
                         SELECT CASE WHEN i = 3 THEN 'three' END AS c;\nEND";
    let event = "CREATE EVENT e ON SCHEDULE EVERY 1 HOUR ENDS NOW() + INTERVAL 1 DAY DO BEGIN DELETE FROM t; END";
    let function = "CREATE DEFINER = CURRENT_USER() FUNCTION f() RETURNS INT DETERMINISTIC BEGIN\n  \
                        SET @begin = 1;\n  RETURN (SELECT t.end FROM t LIMIT 1);\nEND";
    assert_eq!(
        texts(
            &format!("{trigger};\n{procedure};\n{event};\n{function};\nINSERT INTO t (id) VALUES (1);"),
            DbDriver::Mysql
        ),
        vec![trigger, procedure, event, function, "INSERT INTO t (id) VALUES (1)"]
    );
    // Outside a routine BEGIN starts a transaction.
    assert_eq!(texts("BEGIN; DELETE FROM t; COMMIT", DbDriver::Mysql), vec!["BEGIN", "DELETE FROM t", "COMMIT"]);
}

#[test]
fn mysql_executable_comments_are_statements() {
    // Lines of a mysqldump 8.4 dump: its SETs and triggers are code the server runs.
    let trigger = "/*!50003 CREATE*/ /*!50017 DEFINER=`root`@`localhost`*/ /*!50003 TRIGGER `orders_ai` AFTER INSERT \
                       ON `orders` FOR EACH ROW BEGIN\n  UPDATE customers SET orders_count = orders_count + 1 WHERE id = \
                       NEW.customer_id;\nEND */";
    let procedure = "CREATE DEFINER=`root`@`localhost` PROCEDURE `add_order`(IN p_id INT)\nBEGIN\n  \
                         INSERT INTO orders (id) VALUES (p_id);\nEND";
    let dump = format!(
        "/*!40101 SET @OLD_CHARACTER_SET_CLIENT=@@CHARACTER_SET_CLIENT */;\n\
             INSERT INTO `orders` VALUES (10,1,'first; with a semicolon');\n\
             /*!50003 SET character_set_client  = latin1 */ ;\nDELIMITER ;;\n{trigger};;\nDELIMITER ;\n\
             /*!50003 DROP PROCEDURE IF EXISTS `add_order` */;\nDELIMITER ;;\n{procedure} ;;\nDELIMITER ;\n\
             /*!40014 SET FOREIGN_KEY_CHECKS=@OLD_FOREIGN_KEY_CHECKS */;\n/*M!100100 SET @x = 1 */;\n\
             /* a note */;\n-- Dump completed\n"
    );
    assert_eq!(
        texts(&dump, DbDriver::Mysql),
        vec![
            "/*!40101 SET @OLD_CHARACTER_SET_CLIENT=@@CHARACTER_SET_CLIENT */",
            "INSERT INTO `orders` VALUES (10,1,'first; with a semicolon')",
            "/*!50003 SET character_set_client  = latin1 */",
            trigger,
            "/*!50003 DROP PROCEDURE IF EXISTS `add_order` */",
            procedure,
            "/*!40014 SET FOREIGN_KEY_CHECKS=@OLD_FOREIGN_KEY_CHECKS */",
            "/*M!100100 SET @x = 1 */",
        ]
    );
    // The `;` inside one stays in it, also without DELIMITER.
    let inline = "/*!50003 TRIGGER t BEFORE INSERT ON a FOR EACH ROW BEGIN SET NEW.n = 1; END */";
    assert_eq!(texts(&format!("{inline};\nSELECT 2"), DbDriver::Mysql), vec![inline, "SELECT 2"]);
    // Elsewhere they are comments.
    for driver in [DbDriver::Postgres, DbDriver::Sqlite, DbDriver::SqlServer] {
        assert_eq!(texts("/*!40101 SET NAMES utf8 */;\nSELECT 2", driver), vec!["SELECT 2"]);
    }
}

#[test]
fn sql_server_go_lines_end_batches_like_sqlcmd() {
    let procedure = "CREATE PROCEDURE p AS\nBEGIN\n  SET NOCOUNT ON;\n  SELECT a FROM t;\nEND";
    assert_eq!(
        texts(&format!("CREATE TABLE t (a int)\nGO\n{procedure}\n  go  -- done\nEXEC p\nGo"), DbDriver::SqlServer),
        vec!["CREATE TABLE t (a int)", procedure, "EXEC p"]
    );
    // GO in a string or comment, `GOTO`, `GO 2` (a repeat count) and `GO;` are not batch terminators:
    // each stays intact (never split at `GO`), while a complete statement before `\nSELECT 2` still splits.
    for sql in ["SELECT 'a\nGO\n'", "/* a\nGO\n*/ SELECT 1", "SELECT 1\nGOTO x", "SELECT 1\nGO 2"] {
        assert_eq!(texts(sql, DbDriver::SqlServer), vec![sql]);
        assert_eq!(texts(&format!("{sql}\nSELECT 2"), DbDriver::SqlServer), vec![sql, "SELECT 2"]);
    }
    assert_eq!(texts("SELECT 1\nGO;\nSELECT 2", DbDriver::SqlServer), vec!["SELECT 1\nGO", "SELECT 2"]);
    let script = format!("SELECT 0\nGO\n{procedure}\nGO\nSELECT 3");
    let caret = script.find("SELECT a").unwrap() as u32;
    assert_eq!(statement_at(&script, caret, DbDriver::SqlServer).map(|s| s.text).as_deref(), Some(procedure));
}

#[test]
fn sql_server_routines_run_to_the_end_of_their_batch() {
    for routine in [
        "CREATE PROCEDURE p AS SELECT 1 AS one; SELECT 2 AS two;",
        "create or alter function f() returns int as begin declare @n int = 1; return @n; end;",
        "ALTER PROC p AS SET NOCOUNT ON; SELECT 1",
        "CREATE TRIGGER tr ON t AFTER INSERT AS INSERT INTO log VALUES (1); INSERT INTO log VALUES (2)",
    ] {
        assert_eq!(texts(routine, DbDriver::SqlServer), vec![routine]);
        assert_eq!(texts(&format!("{routine}\nGO\nEXEC p"), DbDriver::SqlServer), vec![routine, "EXEC p"]);
    }
}

#[test]
fn sql_server_blocks_keep_their_statements() {
    let block = "IF OBJECT_ID('t') IS NOT NULL\nBEGIN\n  INSERT INTO t VALUES (2);\n  INSERT INTO t VALUES (3);\nEND";
    let tried = "BEGIN TRY\n  SELECT 1/0 AS boom;\nEND TRY\nBEGIN CATCH\n  \
                     SELECT CASE WHEN ERROR_NUMBER() > 0 THEN 1 END;\n  DECLARE @begin int = 1;\nEND CATCH";
    assert_eq!(
        texts(&format!("{block};\n{tried};\nBEGIN TRAN;\nINSERT INTO t VALUES (4);\nCOMMIT;"), DbDriver::SqlServer),
        vec![block, tried, "BEGIN TRAN", "INSERT INTO t VALUES (4)", "COMMIT"]
    );
}

#[test]
fn client_commands_and_bodies_of_other_dialects_are_sql() {
    for driver in [DbDriver::Postgres, DbDriver::Sqlite, DbDriver::Clickhouse, DbDriver::Jdbc] {
        // `GO` is SQL (kept in statement 1), not a SQL Server batch terminator that would discard `GO`.
        assert_eq!(texts("SELECT 1\nGO\nSELECT 2", driver), vec!["SELECT 1\nGO", "SELECT 2"]);
        assert_eq!(texts("DELIMITER //\nSELECT 1 //", driver), vec!["DELIMITER //\nSELECT 1 //"]);
        assert_eq!(texts("CREATE PROCEDURE p AS SELECT 1; SELECT 2", driver).len(), 2);
    }
}

#[test]
fn splits_complete_statements_across_newlines_without_semicolons() {
    let all_drivers = [
        DbDriver::Sqlite,
        DbDriver::Postgres,
        DbDriver::Mysql,
        DbDriver::SqlServer,
        DbDriver::Clickhouse,
        DbDriver::Oracle,
        DbDriver::Snowflake,
        DbDriver::Jdbc,
    ];
    let sql = "SELECT * FROM users WHERE id = 1\nSELECT * FROM orders WHERE total > 10\n\nDELETE FROM sessions WHERE expired = 1";
    for driver in all_drivers {
        let statements = split(sql, driver);
        assert_eq!(
            statements.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
            vec![
                "SELECT * FROM users WHERE id = 1",
                "SELECT * FROM orders WHERE total > 10",
                "DELETE FROM sessions WHERE expired = 1",
            ],
            "{driver:?}"
        );
        assert_statement_offsets(sql, &statements);
    }

    // Same-line keywords do not split without a semicolon.
    assert_eq!(texts("SELECT 1 SELECT 2", DbDriver::Mysql), vec!["SELECT 1 SELECT 2"]);

    // CRLF, mixed semicolons, UTF-16 offsets (emoji/CJK), and bind placeholders (`?`).
    let mixed =
        "SELECT '你好😀' FROM users WHERE id = ?\r\nUPDATE users SET name = 'a'\r\nSHOW TABLES;\r\nUSE app\r\nSELECT 2";
    let statements = split(mixed, DbDriver::Mysql);
    assert_eq!(
        statements.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        vec![
            "SELECT '你好😀' FROM users WHERE id = ?",
            "UPDATE users SET name = 'a'",
            "SHOW TABLES",
            "USE app",
            "SELECT 2",
        ]
    );
    assert_statement_offsets(mixed, &statements);
}

#[test]
fn keeps_compound_and_multiline_single_statements_whole_without_semicolons() {
    let cases: &[(&str, DbDriver)] = &[
        // INSERT / REPLACE ... SELECT and INSERT ... WITH ... SELECT
        ("INSERT INTO archive (id, name)\nSELECT id, name FROM users WHERE active = 0", DbDriver::Mysql),
        ("INSERT INTO archive\nSELECT * FROM users", DbDriver::Postgres),
        ("REPLACE INTO archive (id)\nSELECT id FROM users", DbDriver::Mysql),
        ("INSERT INTO archive (id)\nWITH src AS (SELECT id FROM users)\nSELECT id FROM src", DbDriver::Postgres),
        ("INSERT INTO t\nSET a = 1, b = 2", DbDriver::Mysql),
        ("INSERT INTO t\nEXEC sp_rows", DbDriver::SqlServer),
        // CTE WITH ... SELECT / INSERT / UPDATE / DELETE / MERGE
        (
            "WITH a AS (\n  SELECT 1 AS id\n),\nb(id) AS NOT MATERIALIZED (\n  SELECT 2\n)\nSELECT * FROM a JOIN b USING (id)",
            DbDriver::Postgres,
        ),
        ("WITH cte AS (SELECT 1 AS id)\nINSERT INTO t (id)\nSELECT id FROM cte", DbDriver::Postgres),
        ("WITH cte AS (SELECT 1 AS id)\nUPDATE t\nSET x = 1 FROM cte WHERE t.id = cte.id", DbDriver::Postgres),
        ("WITH cte AS (SELECT 1 AS id)\nDELETE FROM t USING cte WHERE t.id = cte.id", DbDriver::Postgres),
        // Set operations (UNION / INTERSECT / EXCEPT / MINUS / DuckDB UNION BY NAME)
        ("SELECT 1\nUNION\nSELECT 2\nUNION ALL\nSELECT 3", DbDriver::Postgres),
        ("SELECT 1\nINTERSECT\nSELECT 2\nEXCEPT\nSELECT 3", DbDriver::Postgres),
        ("SELECT 1 FROM dual\nMINUS\nSELECT 2 FROM dual", DbDriver::Oracle),
        ("SELECT 1\nUNION ALL BY NAME\nSELECT 2", DbDriver::Jdbc),
        ("SELECT 1\nUNION\nWITH cte AS (SELECT 2 AS n)\nSELECT n FROM cte", DbDriver::Postgres),
        // CREATE VIEW / TABLE AS SELECT, WITH CHECK OPTION, WITH NO DATA, MySQL COMMENT
        ("CREATE VIEW v AS\nSELECT * FROM users", DbDriver::Postgres),
        ("CREATE MATERIALIZED VIEW mv AS\nSELECT * FROM users\nWITH NO DATA", DbDriver::Postgres),
        ("CREATE VIEW v AS\nSELECT * FROM users\nWITH LOCAL CHECK OPTION", DbDriver::Postgres),
        ("CREATE TABLE t (id INT)\nWITH (fillfactor = 70)", DbDriver::Postgres),
        ("CREATE TABLE t (id INT)\nCOMMENT 'users table'", DbDriver::Mysql),
        ("CREATE TABLE t AS\nSELECT 1", DbDriver::Mysql),
        ("CREATE SEQUENCE seq\nSTART WITH 1\nINCREMENT BY 1", DbDriver::Postgres),
        // EXPLAIN / PREPARE / DECLARE CURSOR
        ("EXPLAIN\nSELECT * FROM users", DbDriver::Mysql),
        ("EXPLAIN ANALYZE\nSELECT * FROM users", DbDriver::Postgres),
        ("EXPLAIN (ANALYZE, BUFFERS)\nWITH c AS (SELECT 1)\nSELECT * FROM c", DbDriver::Postgres),
        ("EXPLAIN QUERY PLAN\nSELECT * FROM users", DbDriver::Sqlite),
        ("EXPLAIN PLAN FOR\nSELECT 1 FROM dual", DbDriver::Oracle),
        ("PREPARE p (int) AS\nSELECT $1", DbDriver::Postgres),
        ("DECLARE c CURSOR FOR\nSELECT * FROM users", DbDriver::Postgres),
        // UPDATE ... SET and UPSERT (PostgreSQL ON CONFLICT, MySQL ON DUPLICATE KEY)
        ("UPDATE users\nSET name = 'alice'\nWHERE id = 1", DbDriver::Postgres),
        (
            "INSERT INTO users (id, name) VALUES (1, 'a')\nON CONFLICT (id)\nDO\nUPDATE\nSET name = 'b'",
            DbDriver::Postgres,
        ),
        ("INSERT INTO users (id, name) VALUES (1, 'a')\nON DUPLICATE KEY\nUPDATE name = 'b'", DbDriver::Mysql),
        // MERGE ... WHEN MATCHED THEN UPDATE / DELETE / INSERT
        (
            "MERGE INTO target t USING source s ON t.id = s.id\nWHEN MATCHED THEN\nUPDATE\nSET t.v = s.v\nWHEN NOT MATCHED THEN\nINSERT (id, v)\nVALUES (s.id, s.v)",
            DbDriver::Postgres,
        ),
        // ALTER TABLE sub-clauses (ALTER COLUMN, DROP COLUMN/INDEX/CONSTRAINT, RENAME, SET, RESET, ATTACH/DETACH)
        ("ALTER TABLE users\nALTER COLUMN name SET NOT NULL", DbDriver::Postgres),
        ("ALTER TABLE users\nDROP COLUMN legacy_id", DbDriver::Postgres),
        ("ALTER TABLE users\nDROP INDEX idx_email", DbDriver::Mysql),
        ("ALTER TABLE users ADD COLUMN a INT,\nDROP COLUMN b", DbDriver::Postgres),
        ("ALTER TABLE users ADD COLUMN a INT\nDROP COLUMN b", DbDriver::Postgres),
        ("ALTER TABLE users\nRENAME COLUMN a TO b", DbDriver::Postgres),
        ("ALTER TABLE users\nSET SCHEMA archive", DbDriver::Postgres),
        ("ALTER SYSTEM\nRESET work_mem", DbDriver::Postgres),
        ("ALTER TABLE parent\nATTACH PARTITION child FOR VALUES IN (1)", DbDriver::Postgres),
        ("ALTER TABLE parent\nDETACH PARTITION child", DbDriver::Postgres),
        ("ALTER TABLE u ADD CONSTRAINT fk FOREIGN KEY (t_id) REFERENCES t(id) ON DELETE\nSET NULL", DbDriver::Postgres),
        // ORDER BY ... DESC, MySQL USE INDEX, WITH ROLLUP, SQL Server WITH (NOLOCK), FOR UPDATE, CASE ... END
        ("SELECT * FROM users\nORDER BY id\nDESC", DbDriver::Mysql),
        ("SELECT * FROM users ORDER BY id\nDESC LIMIT 10", DbDriver::Mysql),
        ("SELECT * FROM users\nUSE INDEX (idx_name)\nWHERE name = 'alice'", DbDriver::Mysql),
        ("SELECT dept, count(*) FROM emp GROUP BY dept\nWITH ROLLUP", DbDriver::Mysql),
        ("SELECT * FROM users\nWITH (NOLOCK)\nWHERE id = 1", DbDriver::SqlServer),
        ("SELECT * FROM users\nFOR\nUPDATE", DbDriver::Postgres),
        ("SELECT * FROM users\nOFFSET 10 ROWS\nFETCH NEXT 5 ROWS ONLY", DbDriver::Postgres),
        ("SELECT\n  CASE\n    WHEN a = 1 THEN 'x'\n    ELSE 'y'\n  END\nFROM t", DbDriver::Postgres),
        // GRANT multiline privilege list & WITH GRANT OPTION
        ("GRANT\nSELECT,\nINSERT,\nUPDATE,\nDELETE\nON users\nTO app_user\nWITH GRANT OPTION", DbDriver::Postgres),
        // Single-statement triggers / rules / DuckDB FROM-first / SQL Server IF & DECLARE batch / ClickHouse FORMAT
        ("CREATE TRIGGER t AFTER INSERT ON x FOR EACH ROW\nINSERT INTO log VALUES (NEW.id)", DbDriver::Mysql),
        ("CREATE TRIGGER t AFTER INSERT ON x FOR EACH ROW\nEXECUTE FUNCTION audit_fn()", DbDriver::Postgres),
        ("CREATE RULE r AS ON INSERT TO x DO\nINSERT INTO log VALUES (NEW.id)", DbDriver::Postgres),
        ("FROM users\nSELECT id, name", DbDriver::Jdbc),
        ("IF @x > 0\nSELECT 1\nELSE\nSELECT 2", DbDriver::SqlServer),
        ("DECLARE @id INT = 42\nSELECT * FROM users WHERE id = @id", DbDriver::SqlServer),
        ("INSERT INTO logs FORMAT CSV\nSELECT,1\nSHOW,2", DbDriver::Clickhouse),
        // Keyword-named columns / trailing operators / literals & parens
        ("SELECT\n  id,\n  update,\n  delete\nFROM events", DbDriver::Postgres),
        ("SELECT * FROM\nupdate\nWHERE\ndelete = 1", DbDriver::Postgres),
        ("SELECT (\nSELECT 1\n)", DbDriver::Postgres),
        ("SELECT 'line1\nSELECT 2'", DbDriver::Mysql),
        ("CREATE PROCEDURE p() WITH EXECUTE AS OWNER AS SELECT 1", DbDriver::SqlServer),
    ];

    for &(sql, driver) in cases {
        assert_eq!(texts(sql, driver), vec![sql], "must not split ({driver:?}):\n{sql}");
    }
}

#[test]
fn splits_after_completed_compound_ddl_dml_and_comments_without_semicolons() {
    // Compound statements followed by another statement split only at the true boundary.
    let pg = "\
CREATE TABLE users (
  id INT PRIMARY KEY,
  name TEXT
)
INSERT INTO users (id, name)
SELECT id, name FROM staging
ON CONFLICT (id) DO
UPDATE
SET name = EXCLUDED.name
WITH active AS (
  SELECT * FROM users WHERE name IS NOT NULL
)
SELECT * FROM active
ORDER BY id
DESC
ALTER TABLE users ADD COLUMN age INT
DROP TABLE staging
BEGIN
UPDATE users SET age = 1 WHERE id = 1
COMMIT
GRANT SELECT ON users TO reader
WITH GRANT OPTION
COMMENT ON TABLE users IS 'accounts'
DO $$ BEGIN PERFORM 1; END $$
SELECT * FROM users FOR UPDATE
SELECT 1";
    let got = split(pg, DbDriver::Postgres);
    assert_eq!(
        got.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        vec![
            "CREATE TABLE users (\n  id INT PRIMARY KEY,\n  name TEXT\n)",
            "INSERT INTO users (id, name)\nSELECT id, name FROM staging\nON CONFLICT (id) DO\nUPDATE\nSET name = EXCLUDED.name",
            "WITH active AS (\n  SELECT * FROM users WHERE name IS NOT NULL\n)\nSELECT * FROM active\nORDER BY id\nDESC",
            "ALTER TABLE users ADD COLUMN age INT",
            "DROP TABLE staging",
            "BEGIN",
            "UPDATE users SET age = 1 WHERE id = 1",
            "COMMIT",
            "GRANT SELECT ON users TO reader\nWITH GRANT OPTION",
            "COMMENT ON TABLE users IS 'accounts'",
            "DO $$ BEGIN PERFORM 1; END $$",
            "SELECT * FROM users FOR UPDATE",
            "SELECT 1",
        ]
    );
    assert_statement_offsets(pg, &got);

    // MySQL upsert + DESC table + SHOW + SET + RENAME TABLE.
    let mysql = "\
INSERT INTO users (id, name) VALUES (1, 'a')
ON DUPLICATE KEY
UPDATE name = 'b'
DESC users
SET @x = 1
RENAME TABLE old_u TO new_u
SELECT @x";
    assert_eq!(
        texts(mysql, DbDriver::Mysql),
        vec![
            "INSERT INTO users (id, name) VALUES (1, 'a')\nON DUPLICATE KEY\nUPDATE name = 'b'",
            "DESC users",
            "SET @x = 1",
            "RENAME TABLE old_u TO new_u",
            "SELECT @x",
        ]
    );

    // Comments: inline comments stay with statement 1; full-line comments attach to statement 2.
    let commented =
        "SELECT * FROM a -- inline for a\n\n-- leading for b\nSELECT * FROM b\n/* block for c */\nSELECT * FROM c";
    let stmts = split(commented, DbDriver::Postgres);
    assert_eq!(
        stmts.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        vec![
            "SELECT * FROM a -- inline for a",
            "-- leading for b\nSELECT * FROM b",
            "/* block for c */\nSELECT * FROM c",
        ]
    );
    assert_statement_offsets(commented, &stmts);

    // Caret-based statement_at and selection statements_in without semicolons.
    let console = "SELECT * FROM users\nSELECT * FROM orders\n\n\nSELECT * FROM items";
    let at =
        |needle: &str| statement_at(console, console.find(needle).unwrap() as u32, DbDriver::Mysql).map(|s| s.text);
    assert_eq!(at("users").as_deref(), Some("SELECT * FROM users"));
    assert_eq!(at("orders").as_deref(), Some("SELECT * FROM orders"));
    assert_eq!(at("items").as_deref(), Some("SELECT * FROM items"));
    let sel = statements_in(console, 0, console.find("\n\n").unwrap() as u32, DbDriver::Mysql);
    assert_eq!(
        sel.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        vec!["SELECT * FROM users", "SELECT * FROM orders"]
    );

    // SQL Server BEGIN TRY … END TRY BEGIN CATCH … END CATCH stays whole, then splits before SELECT.
    let try_catch = "BEGIN TRY\n  SELECT 1\nEND TRY\nBEGIN CATCH\n  SELECT 2\nEND CATCH\nSELECT 3";
    assert_eq!(
        texts(try_catch, DbDriver::SqlServer),
        vec!["BEGIN TRY\n  SELECT 1\nEND TRY\nBEGIN CATCH\n  SELECT 2\nEND CATCH", "SELECT 3"]
    );
    // CREATE VIEW AS (SELECT ...) completes on closing paren.
    let view_paren = "CREATE VIEW v AS\n(SELECT 1)\nSELECT * FROM v";
    assert_eq!(texts(view_paren, DbDriver::Postgres), vec!["CREATE VIEW v AS\n(SELECT 1)", "SELECT * FROM v"]);
}

#[test]
fn r1_regression_tests_for_compound_statements_edge_cases_and_bounds() {
    // P0-1: T-SQL IF / WHILE after a preceding statement splits BEFORE IF/WHILE, never ripping the guard off its body.
    assert_eq!(
        texts("SET @flag = 0\nIF @flag = 1\nBEGIN\n  DELETE FROM users\nEND", DbDriver::SqlServer),
        vec!["SET @flag = 0", "IF @flag = 1\nBEGIN\n  DELETE FROM users\nEND"]
    );
    assert_eq!(
        texts("SELECT @cnt = COUNT(*) FROM users\nIF @cnt > 0\n  DELETE FROM temp_users", DbDriver::SqlServer),
        vec!["SELECT @cnt = COUNT(*) FROM users", "IF @cnt > 0\n  DELETE FROM temp_users"]
    );
    assert_eq!(
        texts("SET @i = 0\nWHILE @i < 10\n  SET @i = @i + 1", DbDriver::SqlServer),
        vec!["SET @i = 0", "WHILE @i < 10\n  SET @i = @i + 1"]
    );

    // P0-2: Valid multi-line DDL/DML statements that must NOT be falsely split.
    let whole_cases: &[(&str, DbDriver)] = &[
        // MySQL CREATE TABLE (cols) SELECT without AS
        ("CREATE TABLE archive (id INT, name VARCHAR(50))\nSELECT id, name FROM users", DbDriver::Mysql),
        // Oracle MERGE ... UPDATE SET ... DELETE WHERE ...
        (
            "MERGE INTO target t USING source s ON (t.id = s.id)\nWHEN MATCHED THEN\n  UPDATE SET t.v = s.v\n  DELETE WHERE t.v = 0",
            DbDriver::Oracle,
        ),
        // Snowflake GRANT OWNERSHIP ... REVOKE/COPY CURRENT GRANTS and CREATE ... COPY GRANTS
        ("GRANT OWNERSHIP ON TABLE my_table\nTO ROLE analyst\nREVOKE CURRENT GRANTS", DbDriver::Snowflake),
        ("GRANT OWNERSHIP ON TABLE my_table\nTO ROLE analyst\nCOPY CURRENT GRANTS", DbDriver::Snowflake),
        ("CREATE OR REPLACE TABLE mytable (id INT)\nCOPY GRANTS", DbDriver::Snowflake),
        // PostgreSQL CREATE SCHEMA with nested CREATE TABLE / VIEW / GRANT
        (
            "CREATE SCHEMA myschema\n  CREATE TABLE t (id INT)\n  CREATE VIEW v AS SELECT * FROM t\n  GRANT SELECT ON v TO reader",
            DbDriver::Postgres,
        ),
        // MySQL LOAD DATA ... SET and LOAD DATA ... REPLACE INTO TABLE
        ("LOAD DATA INFILE '/tmp/data.csv'\nINTO TABLE users\n(a, @b)\nSET b = @b * 2", DbDriver::Mysql),
        ("LOAD DATA INFILE '/tmp/f.csv'\nREPLACE\nINTO TABLE users", DbDriver::Mysql),
        // PostgreSQL VACUUM FULL \n ANALYZE users
        ("VACUUM FULL\nANALYZE users", DbDriver::Postgres),
        // P1-2: CTE named `data` inside UNION and CREATE VIEW
        ("SELECT 1\nUNION\nWITH data AS (SELECT 2 AS n)\nSELECT n FROM data", DbDriver::Postgres),
        ("CREATE VIEW v AS\nWITH data AS (SELECT 1 AS id)\nSELECT id FROM data", DbDriver::Postgres),
        // P1-3: ALTER COLUMN DROP DEFAULT, INSERT ALL/FIRST, ClickHouse ON CLUSTER, PREPARE AS DML, ON COMMIT DELETE ROWS, ALTER DEFAULT PRIVILEGES
        ("ALTER TABLE users\n  ALTER COLUMN status\n  DROP DEFAULT", DbDriver::Postgres),
        ("ALTER PUBLICATION p ADD TABLE t1\nDROP TABLE t2", DbDriver::Postgres),
        ("INSERT ALL\n  INTO t1 (a) VALUES (x)\n  INTO t2 (b) VALUES (y)\nSELECT x, y FROM src", DbDriver::Oracle),
        ("INSERT FIRST\n  WHEN x > 0 THEN INTO t1 (a) VALUES (x)\nSELECT x FROM src", DbDriver::Snowflake),
        ("ALTER TABLE events ON CLUSTER prod\nDELETE WHERE old = 1", DbDriver::Clickhouse),
        ("ALTER TABLE events ON CLUSTER prod\nUPDATE status = 'done' WHERE id = 1", DbDriver::Clickhouse),
        ("PREPARE upd (int, text) AS\nUPDATE users\nSET name = $2\nWHERE id = $1", DbDriver::Postgres),
        ("PREPARE ins (int, text) AS\nINSERT INTO users (id, name)\nSELECT $1, $2", DbDriver::Postgres),
        ("CREATE TEMP TABLE t (id INT)\nON COMMIT\nDELETE ROWS", DbDriver::Postgres),
        (
            "ALTER DEFAULT PRIVILEGES FOR ROLE owner IN SCHEMA public\nGRANT SELECT ON TABLES TO reader",
            DbDriver::Postgres,
        ),
        ("SELECT a, count() FROM t GROUP BY a\nWITH TOTALS", DbDriver::Clickhouse),
    ];
    for &(sql, driver) in whole_cases {
        assert_eq!(texts(sql, driver), vec![sql], "must not split ({driver:?}):\n{sql}");
    }

    // P1-2: CTE named `data` after another statement splits before WITH, not after CTE.
    assert_eq!(
        texts("SELECT * FROM users\nWITH data AS (SELECT id FROM orders)\nSELECT * FROM data", DbDriver::Postgres),
        vec!["SELECT * FROM users", "WITH data AS (SELECT id FROM orders)\nSELECT * FROM data"]
    );

    // P2-1: `= ON`, `SET NOCOUNT ON`, and unreserved table names (`user`, `event`, `comment`, `level`).
    assert_eq!(
        texts("PRAGMA foreign_keys = ON\nSELECT * FROM users", DbDriver::Sqlite),
        vec!["PRAGMA foreign_keys = ON", "SELECT * FROM users"]
    );
    assert_eq!(
        texts("SET enable_seqscan = on\nSELECT * FROM users", DbDriver::Postgres),
        vec!["SET enable_seqscan = on", "SELECT * FROM users"]
    );
    assert_eq!(
        texts("SET NOCOUNT ON\nSELECT * FROM users", DbDriver::SqlServer),
        vec!["SET NOCOUNT ON", "SELECT * FROM users"]
    );
    assert_eq!(
        texts("SELECT * FROM user\nSELECT * FROM event\nSELECT * FROM comment", DbDriver::Postgres),
        vec!["SELECT * FROM user", "SELECT * FROM event", "SELECT * FROM comment"]
    );
    assert_eq!(
        texts("SHOW TRANSACTION ISOLATION LEVEL\nSELECT 1", DbDriver::Postgres),
        vec!["SHOW TRANSACTION ISOLATION LEVEL", "SELECT 1"]
    );

    // P2-2: `RETURNING *`, `UNLISTEN *`, and trailing `]` (arrays / JSON indexing).
    assert_eq!(
        texts("INSERT INTO users (name) VALUES ('alice') RETURNING *\nSELECT * FROM users", DbDriver::Postgres),
        vec!["INSERT INTO users (name) VALUES ('alice') RETURNING *", "SELECT * FROM users"]
    );
    assert_eq!(
        texts("SELECT ARRAY[1, 2, 3]\nSELECT arr[1]\nSELECT '{}'::text[]\nSELECT 2", DbDriver::Postgres),
        vec!["SELECT ARRAY[1, 2, 3]", "SELECT arr[1]", "SELECT '{}'::text[]", "SELECT 2"]
    );
    assert_eq!(
        texts("SELECT [1, 2, 3]\nSELECT v:items[0]\nSELECT 2", DbDriver::Snowflake),
        vec!["SELECT [1, 2, 3]", "SELECT v:items[0]", "SELECT 2"]
    );

    // P2-3: Top-level parenthesized queries.
    assert_eq!(texts("(SELECT 1)\nSELECT 2", DbDriver::Postgres), vec!["(SELECT 1)", "SELECT 2"]);
    assert_eq!(
        texts("(SELECT * FROM a LIMIT 5)\nUNION ALL\n(SELECT * FROM b LIMIT 5)\nSELECT * FROM c", DbDriver::Postgres),
        vec!["(SELECT * FROM a LIMIT 5)\nUNION ALL\n(SELECT * FROM b LIMIT 5)", "SELECT * FROM c"]
    );

    // P2-4: `ORDER BY ...` followed by `\nDESC <table>` splits while `\nDESC` / `\nDESC LIMIT 10` stays whole.
    assert_eq!(
        texts("SELECT * FROM users ORDER BY id\nDESC orders", DbDriver::Mysql),
        vec!["SELECT * FROM users ORDER BY id", "DESC orders"]
    );
    assert_eq!(
        texts("SELECT * FROM users ORDER BY id DESC\nDESC orders", DbDriver::Mysql),
        vec!["SELECT * FROM users ORDER BY id DESC", "DESC orders"]
    );
    assert_eq!(
        texts("SELECT * FROM users ORDER BY id\nDESC WITH FILL", DbDriver::Clickhouse),
        vec!["SELECT * FROM users ORDER BY id\nDESC WITH FILL"]
    );

    // P2-5: ClickHouse expression-style `WITH <expr> AS <alias>`.
    assert_eq!(
        texts("SELECT 1\nWITH 10 AS x\nSELECT x + 1", DbDriver::Clickhouse),
        vec!["SELECT 1", "WITH 10 AS x\nSELECT x + 1"]
    );

    // P2-6: `INSERT ... WITH ... SELECT ... ON DUPLICATE KEY UPDATE` and `INSERT ... SELECT ... FOR UPDATE`.
    assert_eq!(
        texts(
            "INSERT INTO t (id)\nWITH src AS (SELECT 1 AS id)\nSELECT id FROM src\nON DUPLICATE KEY UPDATE id = 1\nSELECT 2",
            DbDriver::Mysql
        ),
        vec![
            "INSERT INTO t (id)\nWITH src AS (SELECT 1 AS id)\nSELECT id FROM src\nON DUPLICATE KEY UPDATE id = 1",
            "SELECT 2",
        ]
    );
    assert_eq!(
        texts("INSERT INTO archive (id)\nSELECT id FROM users FOR UPDATE\nSELECT 1", DbDriver::Postgres),
        vec!["INSERT INTO archive (id)\nSELECT id FROM users FOR UPDATE", "SELECT 1"]
    );

    // Additional transitions after completed compound statements.
    assert_eq!(
        texts("CREATE TABLE archive (id INT)\nSELECT id FROM users\nSELECT 1", DbDriver::Mysql),
        vec!["CREATE TABLE archive (id INT)\nSELECT id FROM users", "SELECT 1"]
    );
    assert_eq!(
        texts("VACUUM FULL\nANALYZE users\nSELECT 1", DbDriver::Postgres),
        vec!["VACUUM FULL\nANALYZE users", "SELECT 1"]
    );
    assert_eq!(
        texts("LOAD DATA INFILE '/tmp/d.csv'\nINTO TABLE users\n(a, @b)\nSET b = @b * 2\nSELECT 1", DbDriver::Mysql),
        vec!["LOAD DATA INFILE '/tmp/d.csv'\nINTO TABLE users\n(a, @b)\nSET b = @b * 2", "SELECT 1"]
    );

    // P1-1: Pathological unclosed `[` and repeated `WITH a (\n` must finish linearly (no O(N^2) hang).
    let brackets = format!("SELECT 1\nWITH a ({}", "[".repeat(50_000));
    assert_eq!(split(&brackets, DbDriver::Sqlite).len(), 1);
    assert_eq!(split(&brackets, DbDriver::SqlServer).len(), 1);
    let repeated_with = format!("SELECT 1\n{}", "WITH a (\n".repeat(10_000));
    assert_eq!(split(&repeated_with, DbDriver::Postgres).len(), 1);
}

#[test]
fn r2_regression_tests_for_alter_identifiers_cte_names_and_dialects() {
    let whole_cases: &[(&str, DbDriver)] = &[
        // P0-1: Oracle ALTER TABLE … UPDATE [GLOBAL] INDEXES
        ("ALTER TABLE sales\n  DROP PARTITION p_2020\n  UPDATE GLOBAL INDEXES", DbDriver::Oracle),
        ("ALTER TABLE sales\n  MOVE TABLESPACE users\n  UPDATE INDEXES", DbDriver::Oracle),
        // P0-2: Snowflake ALTER ALERT … MODIFY ACTION and ALTER TASK … MODIFY AS BEGIN … END
        ("ALTER ALERT my_alert\n  MODIFY ACTION\n  DELETE FROM stale_cache", DbDriver::Snowflake),
        ("ALTER TABLE v\n  MODIFY QUERY\n  SELECT 1", DbDriver::Clickhouse),
        ("ALTER TASK my_task\n  MODIFY AS\n  BEGIN\n    DELETE FROM old_rows;\n  END", DbDriver::Snowflake),
        // P1-1: MySQL LOAD DATA with CHARACTER SET before SET clause
        (
            "LOAD DATA INFILE '/tmp/data.csv'\nINTO TABLE users\nCHARACTER SET utf8mb4\nFIELDS TERMINATED BY ','\n(a, @b)\nSET b = @b * 2",
            DbDriver::Mysql,
        ),
        // P1-2: ClickHouse comment containing `as <word>` after trailing WITH clause
        ("GRANT SELECT ON db.t TO alice\nWITH GRANT OPTION -- as requested", DbDriver::Clickhouse),
        // P1-3: `INSERT INTO value`, qualified `schema.set`, `app.login`
        ("INSERT INTO value (id, v)\nSELECT 1, 2", DbDriver::Sqlite),
        ("INSERT INTO value (id, v)\nSELECT 1, 2", DbDriver::Postgres),
        ("UPDATE public.set s\nSET s.v = 2", DbDriver::Postgres),
        ("INSERT INTO public.set (id, v)\nSELECT 1, 2", DbDriver::Postgres),
        ("ALTER TABLE app.login\nUPDATE status = 'done' WHERE id = 1", DbDriver::Clickhouse),
        // P1-4: PostgreSQL unreserved DML keyword as CTE name (`WITH delete AS ...`)
        ("WITH delete AS MATERIALIZED (\n  SELECT 1 AS id\n)\nSELECT * FROM delete", DbDriver::Postgres),
        (
            "WITH delete AS (\n  SELECT 1 AS id\n),\nother AS (\n  SELECT 2 AS id\n)\nSELECT * FROM delete JOIN other USING (id)",
            DbDriver::Postgres,
        ),
        // P1-5: Snowflake INSERT OVERWRITE ALL / FIRST
        (
            "INSERT OVERWRITE ALL\n  INTO t1 (a) VALUES (x)\n  INTO t2 (b) VALUES (y)\nSELECT x, y FROM src",
            DbDriver::Snowflake,
        ),
        // P2-1: Snowflake ALTER TABLE … DROP MASKING POLICY / DROP ROW ACCESS POLICY
        ("ALTER TABLE my_table\n  ALTER COLUMN ssn\n  DROP MASKING POLICY", DbDriver::Snowflake),
        ("ALTER TABLE my_table\n  DROP ROW ACCESS POLICY rap", DbDriver::Snowflake),
        // P2-2: MySQL DEFINER with spaces around @ and PostgreSQL CREATE CONSTRAINT TRIGGER
        (
            "CREATE DEFINER = 'root' @ 'localhost' TRIGGER t_ai\nAFTER INSERT ON orders FOR EACH ROW\nINSERT INTO audit VALUES (NEW.id)",
            DbDriver::Mysql,
        ),
        (
            "CREATE CONSTRAINT TRIGGER tr\nAFTER\nINSERT ON accounts\nFOR EACH ROW EXECUTE FUNCTION f()",
            DbDriver::Postgres,
        ),
        // P2-3: SQL Server ALTER TABLE … DROP COLUMN IF EXISTS
        ("ALTER TABLE dbo.users\n  DROP COLUMN\n  IF EXISTS old_col", DbDriver::SqlServer),
        ("ALTER TABLE dbo.users\n  DROP CONSTRAINT\n  IF EXISTS fk_1", DbDriver::SqlServer),
        // PostgreSQL CREATE POLICY … FOR SELECT
        ("CREATE POLICY p ON t\nFOR\nSELECT\nTO public\nUSING (true)", DbDriver::Postgres),
    ];
    for &(sql, driver) in whole_cases {
        assert_eq!(texts(sql, driver), vec![sql], "must not split ({driver:?}):\n{sql}");
    }

    // Qualified `a.minus` and `t.end` must not corrupt set-op or CASE state.
    assert_eq!(
        texts("SELECT a.minus FROM diffs a WHERE a.id = a.minus\nSELECT 2", DbDriver::Postgres),
        vec!["SELECT a.minus FROM diffs a WHERE a.id = a.minus", "SELECT 2"]
    );
    assert_eq!(
        texts("SELECT CASE WHEN x = 1 THEN t.end ELSE t.start END FROM t\nSELECT 2", DbDriver::Postgres),
        vec!["SELECT CASE WHEN x = 1 THEN t.end ELSE t.start END FROM t", "SELECT 2"]
    );

    // `WITH merge AS (...)` stays With until main SELECT, then splits before next SELECT.
    assert_eq!(
        texts("WITH merge AS (SELECT 1 AS id)\nSELECT * FROM merge\nSELECT 2", DbDriver::Sqlite),
        vec!["WITH merge AS (SELECT 1 AS id)\nSELECT * FROM merge", "SELECT 2"]
    );

    // P2-5: Nameless ALTER targets (`SYSTEM`, `SESSION`, `ACCOUNT`) split before following statements.
    assert_eq!(
        texts("ALTER SYSTEM SET work_mem = '64MB'\nSELECT 1", DbDriver::Postgres),
        vec!["ALTER SYSTEM SET work_mem = '64MB'", "SELECT 1"]
    );
    assert_eq!(
        texts("ALTER SYSTEM RESET ALL\nSELECT 1", DbDriver::Postgres),
        vec!["ALTER SYSTEM RESET ALL", "SELECT 1"]
    );
    assert_eq!(
        texts("ALTER SESSION SET NLS_DATE_FORMAT = 'YYYY-MM-DD'\nSELECT SYSDATE FROM dual", DbDriver::Oracle),
        vec!["ALTER SESSION SET NLS_DATE_FORMAT = 'YYYY-MM-DD'", "SELECT SYSDATE FROM dual"]
    );
    assert_eq!(
        texts("ALTER SESSION SET TIMEZONE = 'UTC'\nALTER SESSION SET QUERY_TAG = 'dev'", DbDriver::Snowflake),
        vec!["ALTER SESSION SET TIMEZONE = 'UTC'", "ALTER SESSION SET QUERY_TAG = 'dev'"]
    );
    assert_eq!(
        texts("ALTER ACCOUNT SET TIMEZONE = 'UTC'\nSELECT CURRENT_TIMESTAMP()", DbDriver::Snowflake),
        vec!["ALTER ACCOUNT SET TIMEZONE = 'UTC'", "SELECT CURRENT_TIMESTAMP()"]
    );

    // P3 fixes: non-PG CREATE SCHEMA, DROP/SHOW/TABLE with keyword names, ClickHouse `(SELECT 2) AS x`, Snowflake CLONE, SQL Server XMLNAMESPACES.
    assert_eq!(
        texts("CREATE SCHEMA app\nCREATE TABLE app.users (id INT)", DbDriver::Mysql),
        vec!["CREATE SCHEMA app", "CREATE TABLE app.users (id INT)"]
    );
    assert_eq!(
        texts("DROP TABLE IF EXISTS update\nSELECT 1", DbDriver::Postgres),
        vec!["DROP TABLE IF EXISTS update", "SELECT 1"]
    );
    assert_eq!(
        texts("SHOW CREATE TABLE update\nSELECT 1", DbDriver::Mysql),
        vec!["SHOW CREATE TABLE update", "SELECT 1"]
    );
    assert_eq!(
        texts("SELECT 1\nWITH (SELECT 2) AS x\nSELECT x", DbDriver::Clickhouse),
        vec!["SELECT 1", "WITH (SELECT 2) AS x\nSELECT x"]
    );
    assert_eq!(
        texts("CREATE TABLE t2 CLONE t1\nSELECT 1", DbDriver::Snowflake),
        vec!["CREATE TABLE t2 CLONE t1", "SELECT 1"]
    );
    assert_eq!(
        texts("SELECT 1\nWITH XMLNAMESPACES ('http://example.com' AS ns)\nSELECT * FROM t", DbDriver::SqlServer),
        vec!["SELECT 1", "WITH XMLNAMESPACES ('http://example.com' AS ns)\nSELECT * FROM t"]
    );

    // P1-2: Pathological 50k `WITH`s on one ClickHouse line finishes linearly (no O(N^2) hang).
    let ch_withs = format!("INSERT INTO t {}", "WITH ".repeat(50_000));
    assert_eq!(split(&ch_withs, DbDriver::Clickhouse).len(), 1);

    // R3 fixes: bare unquoted aliases (`EXPLAIN`, `SHOW`), `VALUES (…)` starters, `END TRANSACTION`.
    assert_eq!(
        texts("CREATE TABLE result AS SELECT 1\nEXPLAIN", DbDriver::Sqlite),
        vec!["CREATE TABLE result AS SELECT 1\nEXPLAIN"]
    );
    assert_eq!(texts("SELECT 1\nSHOW", DbDriver::Postgres), vec!["SELECT 1\nSHOW"]);
    assert_eq!(texts("SELECT 1\nSHOW\nFROM t", DbDriver::Postgres), vec!["SELECT 1\nSHOW\nFROM t"]);
    assert_eq!(texts("VALUES (1)\nVALUES (2)", DbDriver::Postgres), vec!["VALUES (1)", "VALUES (2)"]);
    assert_eq!(
        texts("BEGIN\nUPDATE t SET x = 2\nEND TRANSACTION", DbDriver::Sqlite),
        vec!["BEGIN", "UPDATE t SET x = 2", "END TRANSACTION"]
    );
}

#[test]
fn a_cancelled_split_stops_before_returning_statements() {
    let cancel = CancellationToken::new();
    cancel.cancel();
    let sql = "SELECT 1; SELECT 2;";
    let error = split_until(sql, DbDriver::Sqlite, Some(&cancel)).unwrap_err();
    assert_eq!(error.kind, ide_core::error::ErrorKind::Cancelled);
    let error = statement_at_until(sql, 0, DbDriver::Sqlite, Some(&cancel)).unwrap_err();
    assert_eq!(error.kind, ide_core::error::ErrorKind::Cancelled);
    let error = statements_in_until(sql, 0, 8, DbDriver::Sqlite, Some(&cancel)).unwrap_err();
    assert_eq!(error.kind, ide_core::error::ErrorKind::Cancelled);
    assert_eq!(split(sql, DbDriver::Sqlite).len(), 2);
}
