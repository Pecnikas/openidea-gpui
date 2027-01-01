use super::*;
use crate::source::DbDriver;
use crate::sql::ddl::postgres::{
    DdlColumn, DdlColumnValue, DdlExtras, DdlForeign, DdlGrant, DdlPartition, DdlTableOptions, postgres_ddl_columns,
    postgres_ddl_grants, postgres_ddl_inherits, postgres_legacy, postgres_table_ddl,
};
use crate::sql::ddl::sqlserver::{
    SqlServerDdlColumn, sqlserver_ddl_checks, sqlserver_ddl_columns, sqlserver_ddl_foreign_keys, sqlserver_ddl_indexes,
    sqlserver_ddl_keys, sqlserver_table_ddl, sqlserver_table_object,
};
use crate::sql::ddl::{object_ddl, package_ddl, sqlite_trigger_event};
use crate::sql::introspect::{
    CompletionScope, columns, completion_columns, current_schema, foreign_keys, indexes, mysql_completion_foreign_keys,
    packages, routines, schemas, sequences, sqlserver_databases, table_comment, table_foreign_keys, table_properties,
    table_sizes, tables, triggers, use_schema,
};
use crate::sql::table::{CellValue, DbRowEdit, SortKey, binary_column, edit_statement, table_page};

#[test]
fn mysql_completion_limits_columns_and_both_sides_of_foreign_keys() {
    let names = ["claim-core", "shop's"];
    let sql = completion_columns(DbDriver::Mysql, CompletionScope::Selected(&names)).unwrap();
    assert!(sql.contains("AND c.table_schema IN ('claim-core', 'shop''s') ORDER BY"));
    assert!(sql.ends_with("LIMIT 50000"));
    let keys = mysql_completion_foreign_keys(&names);
    assert!(keys.contains("WHERE table_schema IN ('claim-core', 'shop''s')"));
    assert!(keys.contains("AND referenced_table_schema IN ('claim-core', 'shop''s')"));
}

fn cv(c: &str, v: Option<&str>) -> CellValue {
    CellValue { column: c.into(), value: v.map(Into::into) }
}

#[test]
fn mysql_table_sizes_require_only_data_length() {
    let sql = table_sizes(DbDriver::Mysql, "shop").unwrap();
    assert!(sql.contains("data_length IS NOT NULL"));
    assert!(!sql.contains("index_length IS NOT NULL"));
}

#[test]
fn quoting() {
    assert_eq!(quote_ident(DbDriver::Postgres, "a\"b"), "\"a\"\"b\"");
    assert_eq!(quote_ident(DbDriver::Mysql, "a`b"), "`a``b`");
    assert_eq!(quote_literal(DbDriver::Sqlite, "it's \\"), "'it''s \\'");
    assert_eq!(quote_literal(DbDriver::Mysql, "it's \\"), "'it''s \\\\'");
}

#[test]
fn comments_are_read_where_the_engine_keeps_them() {
    assert!(columns(DbDriver::Postgres, "public", "t").unwrap().contains("col_description("));
    assert!(columns(DbDriver::Mysql, "db", "t").unwrap().contains("column_comment"));
    assert!(columns(DbDriver::Oracle, "S", "T").unwrap().contains("all_col_comments"));
    assert!(columns(DbDriver::Clickhouse, "db", "t").unwrap().contains("is_in_primary_key, comment"));
    assert!(tables(DbDriver::Postgres, "public").unwrap().contains("obj_description(c.oid, 'pg_class')"));
    assert!(tables(DbDriver::Mysql, "db").unwrap().contains("table_comment"));
    assert!(tables(DbDriver::Oracle, "S").unwrap().contains("all_tab_comments"));
    assert!(tables(DbDriver::Clickhouse, "db").unwrap().contains("END, comment FROM system.tables"));
    assert!(tables(DbDriver::SqlServer, "dbo").unwrap().contains("sys.extended_properties"));
    // Completion (the hover card of a table or column) carries them too, as the ninth field.
    let completion = |driver| completion_columns(driver, CompletionScope::All).unwrap();
    assert!(completion(DbDriver::Postgres).contains("col_description(c.oid, a.attnum)"));
    assert!(completion(DbDriver::Mysql).contains("ELSE 0 END, c.column_comment"));
    assert!(
        completion(DbDriver::Oracle).contains("cc.comments")
            && completion(DbDriver::Oracle).contains("all_col_comments")
    );
    assert!(completion(DbDriver::Clickhouse).contains("c.is_in_primary_key, 1, c.comment"));
    assert!(completion(DbDriver::Snowflake).contains("ELSE 0 END, c.comment"));
    for driver in [DbDriver::Sqlite, DbDriver::SqlServer] {
        assert!(completion(driver).contains("ELSE 0 END, NULL"), "{driver:?}");
    }
    let pg = table_comment(DbDriver::Postgres, "public", "o'rders").unwrap();
    assert!(pg.contains("obj_description(c.oid, 'pg_class')") && pg.contains("'o''rders'"), "{pg}");
    assert!(table_comment(DbDriver::Mysql, "db", "t").unwrap().contains("table_comment"));
    assert!(table_comment(DbDriver::Oracle, "S", "T").unwrap().contains("all_tab_comments"));
    assert!(table_comment(DbDriver::Clickhouse, "db", "t").unwrap().contains("system.tables"));
    for driver in [DbDriver::Sqlite, DbDriver::SqlServer, DbDriver::Snowflake] {
        assert_eq!(table_comment(driver, "s", "t"), None);
    }
}

#[test]
fn clickhouse_escapes_backslashes_and_delimiters() {
    let driver = DbDriver::Clickhouse;
    assert_eq!(quote_literal(driver, r"path\O'Brien"), r"'path\\O''Brien'");
    assert_eq!(quote_literal(driver, r"\' OR 1 = 1 --"), r"'\\'' OR 1 = 1 --'");
    assert_eq!(quote_ident(driver, r"a\`b"), r"`a\\\`b`");
    assert_eq!(qualified(driver, "data base", "event`log"), r"`data base`.`event\`log`");
}

#[test]
fn clickhouse_metadata_preserves_types_defaults_and_nonunique_keys() {
    let driver = DbDriver::Clickhouse;
    assert_eq!(schemas(driver, true).unwrap(), "SELECT name FROM system.databases ORDER BY name");
    assert!(schemas(driver, false).unwrap().contains("lower(name) NOT IN ('system', 'information_schema')"));
    assert_eq!(current_schema(driver), Some("SELECT currentDatabase()"));
    let relations = tables(driver, "event's\\db").unwrap();
    assert!(relations.contains("WHEN 'MaterializedView' THEN 'materialized view'"));
    assert!(relations.contains(r"END, comment FROM system.tables"));
    assert!(relations.contains(r"WHERE database = 'event''s\\db' AND is_temporary = 0"));
    let fields = columns(driver, "default", "events").unwrap();
    assert!(fields.starts_with("SELECT name, type, CASE WHEN startsWith(type, 'Nullable(')"));
    assert!(fields.contains("startsWith(type, 'LowCardinality(Nullable(')"));
    assert!(fields.contains("if(default_kind = '', NULL, default_expression), is_in_primary_key"));
    assert!(fields.ends_with("WHERE database = 'default' AND table = 'events' ORDER BY position"));
    let keys = indexes(driver, "default", "events").unwrap();
    assert!(keys.contains("'PRIMARY KEY' AS index_name, 0 AS is_unique, primary_key AS expression"));
    assert!(keys.contains("SELECT name, 0, expr FROM system.data_skipping_indices"));
    let completion = completion_columns(driver, CompletionScope::All).unwrap();
    assert!(completion.contains("c.is_in_primary_key, 1"));
    assert!(completion.contains("c.database NOT IN ('system', 'information_schema', 'INFORMATION_SCHEMA')"));
    assert!(completion.contains("t.database NOT IN ('system', 'information_schema', 'INFORMATION_SCHEMA')"));
    assert!(!completion.contains("lower(c.database)"));
    assert!(completion.contains("ORDER BY c.database, c.table, c.position LIMIT 50000"));
}

#[test]
fn clickhouse_has_no_foreign_key_trigger_or_schema_routine_catalogs() {
    let driver = DbDriver::Clickhouse;
    assert_eq!(foreign_keys(driver).unwrap(), "SELECT '', '', '', '', '', '', '' WHERE 0");
    assert_eq!(table_foreign_keys(driver, "default", "events").unwrap(), foreign_keys(driver).unwrap());
    assert_eq!(triggers(driver, "default", "events").unwrap(), "SELECT '', '', '' WHERE 0");
    assert!(routines(driver, "default").is_none());
    assert!(sequences(driver, "default").is_none());
    assert!(object_ddl(driver, "default", crate::model::DbObjectKind::Trigger, "t").is_none());
}

#[test]
fn clickhouse_pages_quote_keys_and_fetch_one_extra_row() {
    let sort = [SortKey { column: "event`id".into(), descending: true }];
    assert_eq!(
        table_page(DbDriver::Clickhouse, "default", "events", Some("WHERE id > 3"), &sort, 50, 25),
        r"SELECT * FROM `default`.`events` WHERE id > 3 ORDER BY `event\`id` DESC LIMIT 26 OFFSET 50"
    );
}

#[test]
fn clickhouse_keys_never_enable_transactional_table_edits() {
    let key = vec![cv("id", Some("1"))];
    for edit in [
        DbRowEdit::Update { key: key.clone(), values: vec![cv("name", Some("new"))] },
        DbRowEdit::Delete { key },
        DbRowEdit::Insert { values: vec![cv("name", Some("new"))] },
        DbRowEdit::Insert { values: vec![] },
    ] {
        let error = edit_statement(DbDriver::Clickhouse, "default", "events", &edit, &[]).unwrap_err();
        assert!(error.contains("primary keys do not uniquely identify rows"));
    }
}

#[test]
fn pages() {
    let sort = [SortKey { column: "id".into(), descending: true }];
    assert_eq!(
        table_page(DbDriver::Postgres, "public", "users", Some("WHERE age > 3"), &sort, 100, 50),
        "SELECT * FROM \"public\".\"users\" WHERE age > 3 ORDER BY \"id\" DESC LIMIT 51 OFFSET 100"
    );
    assert_eq!(table_page(DbDriver::Mysql, "", "t", Some("  "), &[], 0, 10), "SELECT * FROM `t` LIMIT 11 OFFSET 0");
    assert_eq!(
        table_page(DbDriver::SqlServer, "dbo", "users", Some("id = 1;"), &[], 0, 500),
        "SELECT * FROM [dbo].[users] WHERE id = 1 ORDER BY (SELECT 1) OFFSET 0 ROWS FETCH NEXT 501 ROWS ONLY"
    );
}

#[test]
fn edits() {
    let key = vec![cv("id", Some("1"))];
    assert_eq!(
        edit_statement(
            DbDriver::Sqlite,
            "main",
            "t",
            &DbRowEdit::Update { key: key.clone(), values: vec![cv("name", Some("O'Brien")), cv("note", None)] },
            &[]
        )
        .unwrap(),
        "UPDATE \"main\".\"t\" SET \"name\" = 'O''Brien', \"note\" = NULL WHERE \"id\" = '1'"
    );
    assert_eq!(
        edit_statement(DbDriver::Mysql, "db", "t", &DbRowEdit::Insert { values: vec![cv("a", Some("x"))] }, &[])
            .unwrap(),
        "INSERT INTO `db`.`t` (`a`) VALUES ('x')"
    );
    assert_eq!(
        edit_statement(DbDriver::Postgres, "s", "t", &DbRowEdit::Delete { key: vec![cv("k", None)] }, &[]).unwrap(),
        "DELETE FROM \"s\".\"t\" WHERE \"k\" IS NULL"
    );
    assert!(edit_statement(DbDriver::Postgres, "s", "t", &DbRowEdit::Delete { key: vec![] }, &[]).is_err());
}

#[test]
fn edits_write_the_bytes_of_the_hex_a_binary_cell_shows() {
    let binary = ["id".to_owned(), "data".to_owned()];
    let update = DbRowEdit::Update {
        key: vec![cv("id", Some("0x0102"))],
        values: vec![cv("DATA", Some("0xcaff")), cv("name", Some("0xCAFF"))],
    };
    assert_eq!(
        edit_statement(DbDriver::Sqlite, "main", "files", &update, &binary).unwrap(),
        "UPDATE \"main\".\"files\" SET \"DATA\" = X'caff', \"name\" = '0xCAFF' WHERE \"id\" = X'0102'"
    );
    assert_eq!(
        edit_statement(DbDriver::Mysql, "db", "files", &update, &binary).unwrap(),
        "UPDATE `db`.`files` SET `DATA` = X'caff', `name` = '0xCAFF' WHERE `id` = X'0102'"
    );
    assert_eq!(
        edit_statement(DbDriver::SqlServer, "dbo", "files", &update, &binary).unwrap(),
        "UPDATE [dbo].[files] SET [DATA] = 0xcaff, [name] = '0xCAFF' WHERE [id] = 0x0102"
    );
    // Empty bytes, NULL, and text that is not whole bytes of hex.
    let insert = DbRowEdit::Insert {
        values: vec![cv("id", Some("0x")), cv("data", None), cv("data", Some("0xCAF")), cv("data", Some("plain"))],
    };
    assert_eq!(
        edit_statement(DbDriver::SqlServer, "dbo", "files", &insert, &binary).unwrap(),
        "INSERT INTO [dbo].[files] ([id], [data], [data], [data]) VALUES (0x, NULL, '0xCAF', 'plain')"
    );
    let delete = DbRowEdit::Delete { key: vec![cv("id", Some("0X0A0B"))] };
    assert_eq!(
        edit_statement(DbDriver::Mysql, "db", "files", &delete, &binary).unwrap(),
        "DELETE FROM `db`.`files` WHERE `id` = X'0A0B'"
    );
}

#[test]
fn binary_columns_by_dialect() {
    for (driver, binary, text) in [
        (DbDriver::Sqlite, &["BLOB", "blob"][..], &["TEXT", "", "INTEGER"][..]),
        (DbDriver::Mysql, &["binary(16)", "varbinary(8)", "tinyblob", "longblob"], &["varchar(16)", "bit(1)"]),
        (
            DbDriver::SqlServer,
            &["binary(16)", "varbinary(max)", "image", "timestamp"],
            &["varchar(20)", "nvarchar(max)", "uniqueidentifier"],
        ),
        (DbDriver::Postgres, &[], &["bytea", "text"]),
        (DbDriver::Oracle, &[], &["RAW", "BLOB"]),
    ] {
        assert!(binary.iter().all(|t| binary_column(driver, t)), "{driver:?} {binary:?}");
        assert!(!text.iter().any(|t| binary_column(driver, t)), "{driver:?} {text:?}");
    }
}

#[test]
fn postgres_lists_the_schemas_the_user_may_use() {
    for system in [false, true] {
        let sql = schemas(DbDriver::Postgres, system).unwrap();
        assert!(sql.contains("FROM pg_catalog.pg_namespace"), "{sql}");
        assert!(sql.contains("has_schema_privilege(nspname, 'USAGE')"), "{sql}");
        assert!(sql.contains("NOT LIKE 'pg\\_toast%'"), "{sql}");
        assert_eq!(sql.contains("NOT IN ('pg_catalog', 'information_schema')"), !system, "{sql}");
    }
}

#[test]
fn sqlserver_quoting_and_schema() {
    assert_eq!(quote_ident(DbDriver::SqlServer, "a]b"), "[a]]b]");
    assert_eq!(qualified(DbDriver::SqlServer, "dbo", "t"), "[dbo].[t]");
    assert_eq!(qualified(DbDriver::SqlServer, "", "t"), "[t]");
    assert_eq!(current_schema(DbDriver::SqlServer), Some("SELECT SCHEMA_NAME()"));
    assert_eq!(crate::conn::begin_statement(DbDriver::SqlServer), "BEGIN TRAN");
    assert_eq!(
        schemas(DbDriver::SqlServer, true).unwrap(),
        "SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA ORDER BY 1"
    );
    assert!(schemas(DbDriver::SqlServer, false).unwrap().contains("NOT IN ('sys', 'INFORMATION_SCHEMA', 'guest')"));
}

#[test]
fn sqlserver_introspection_queries() {
    assert!(tables(DbDriver::SqlServer, "dbo").unwrap().contains("INFORMATION_SCHEMA.TABLES"));
    assert!(tables(DbDriver::SqlServer, "dbo").unwrap().contains("sys.extended_properties"));
    assert!(columns(DbDriver::SqlServer, "dbo", "t").unwrap().contains("INFORMATION_SCHEMA.COLUMNS"));
    assert!(indexes(DbDriver::SqlServer, "dbo", "t").unwrap().contains("sys.indexes"));
    assert!(foreign_keys(DbDriver::SqlServer).unwrap().contains("sys.foreign_key_columns"));
    assert!(table_foreign_keys(DbDriver::SqlServer, "dbo", "t").unwrap().contains("OBJECT_ID(N'[dbo].[t]')"));
    assert!(
        completion_columns(DbDriver::SqlServer, CompletionScope::All).unwrap().contains("INFORMATION_SCHEMA.COLUMNS")
    );
}

/// Under a case-sensitive or binary collation, catalog names only resolve as declared:
/// `INFORMATION_SCHEMA` views and their columns in upper case, `sys` views in lower case.
#[test]
fn sqlserver_ddl_queries_read_catalog_metadata() {
    assert!(sqlserver_table_object("dbo", "t").contains("sys.tables"));
    assert!(sqlserver_table_object("dbo", "t").contains("t.is_ms_shipped = 0"));
    let columns = sqlserver_ddl_columns(42);
    assert!(columns.contains("sys.columns"));
    assert!(columns.contains("sys.identity_columns"));
    assert!(columns.contains("sys.computed_columns"));
    assert!(columns.contains("sys.default_constraints"));
    assert!(columns.contains("WHERE c.object_id = 42"));
    assert!(sqlserver_ddl_keys(42).contains("sys.key_constraints"));
    assert!(sqlserver_ddl_foreign_keys(42).contains("sys.foreign_key_columns"));
    assert!(sqlserver_ddl_checks(42).contains("sys.check_constraints"));
    let indexes = sqlserver_ddl_indexes(42);
    assert!(indexes.contains("sys.indexes"));
    assert!(indexes.contains("i.is_primary_key = 0"));
    assert!(indexes.contains("i.is_unique_constraint = 0"));
}

#[test]
fn sqlserver_table_ddl_renders_columns_constraints_and_indexes() {
    let columns = [
        SqlServerDdlColumn {
            name: "id".into(),
            data_type: "int".into(),
            not_null: true,
            identity: Some(("1".into(), "2".into())),
            ..SqlServerDdlColumn::default()
        },
        SqlServerDdlColumn {
            name: "total".into(),
            data_type: "decimal(10,2)".into(),
            not_null: true,
            default: Some("((0))".into()),
            ..SqlServerDdlColumn::default()
        },
        SqlServerDdlColumn {
            name: "label".into(),
            data_type: "nvarchar(50)".into(),
            computed: Some("([first] + [last])".into()),
            ..SqlServerDdlColumn::default()
        },
    ];
    let constraints = [
        ("PK_orders".into(), "PRIMARY KEY ([id])".into()),
        ("FK_orders_user".into(), "FOREIGN KEY ([user_id]) REFERENCES [dbo].[users] ([id]) ON DELETE SET NULL".into()),
        ("CK_orders_total".into(), "CHECK ([total] >= (0))".into()),
    ];
    let indexes = ["CREATE NONCLUSTERED INDEX [IX_orders_total] ON [dbo].[orders] ([total])".to_owned()];
    assert_eq!(
        sqlserver_table_ddl("dbo", "orders", &columns, &constraints, &indexes),
        "CREATE TABLE [dbo].[orders]\n(\n    \
             [id] int IDENTITY(1, 2) NOT NULL,\n    \
             [total] decimal(10,2) NOT NULL DEFAULT ((0)),\n    \
             [label] AS ([first] + [last]),\n    \
             CONSTRAINT [PK_orders] PRIMARY KEY ([id]),\n    \
             CONSTRAINT [FK_orders_user] FOREIGN KEY ([user_id]) REFERENCES [dbo].[users] ([id]) ON DELETE SET NULL,\n    \
             CONSTRAINT [CK_orders_total] CHECK ([total] >= (0))\n);\n\n\
             CREATE NONCLUSTERED INDEX [IX_orders_total] ON [dbo].[orders] ([total]);\n"
    );
}

#[test]
fn sqlserver_catalog_names_keep_their_declared_case() {
    let d = DbDriver::SqlServer;
    let queries = [
        schemas(d, true).unwrap().to_owned(),
        schemas(d, false).unwrap().to_owned(),
        tables(d, "dbo").unwrap(),
        columns(d, "dbo", "t").unwrap(),
        indexes(d, "dbo", "t").unwrap(),
        completion_columns(d, CompletionScope::All).unwrap(),
        foreign_keys(d).unwrap().to_owned(),
        table_foreign_keys(d, "dbo", "t").unwrap(),
        routines(d, "dbo").unwrap(),
    ];
    const COLUMNS: [&str; 15] = [
        "information_schema",
        "schema_name",
        "table_name",
        "table_schema",
        "table_type",
        "column_name",
        "data_type",
        "is_nullable",
        "column_default",
        "constraint_name",
        "constraint_type",
        "ordinal_position",
        "routine_name",
        "routine_type",
        "routine_schema",
    ];
    for q in queries {
        let words: Vec<&str> = q.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
        for (i, word) in words.iter().enumerate() {
            let catalog = COLUMNS.contains(&word.to_lowercase().as_str())
                || i > 0 && words[i - 1] == "INFORMATION_SCHEMA" && !word.is_empty();
            if catalog {
                assert_eq!(*word, word.to_uppercase(), "{word} in {q}");
            }
        }
        assert!(!q.contains("referenced_table_name"), "SQL Server has no referenced_* columns: {q}");
    }
}

#[test]
fn oracle_quoting_pages_and_current_schema() {
    assert_eq!(quote_ident(DbDriver::Oracle, "a\"b"), "\"a\"\"b\"");
    assert_eq!(quote_literal(DbDriver::Oracle, "it's"), "'it''s'");
    assert_eq!(qualified(DbDriver::Oracle, "hr", "employees"), "\"hr\".\"employees\"");
    assert_eq!(current_schema(DbDriver::Oracle), Some("SELECT SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA') FROM DUAL"));
    assert_eq!(crate::conn::begin_statement(DbDriver::Oracle), "");
    let sort = [SortKey { column: "id".into(), descending: true }];
    assert_eq!(
        table_page(DbDriver::Oracle, "hr", "employees", Some("WHERE id > 3"), &sort, 50, 25),
        "SELECT * FROM \"hr\".\"employees\" WHERE id > 3 ORDER BY \"id\" DESC OFFSET 50 ROWS FETCH FIRST 26 ROWS ONLY"
    );
    assert_eq!(
        table_page(DbDriver::Oracle, "", "t", None, &[], 0, 10),
        "SELECT * FROM \"t\" OFFSET 0 ROWS FETCH FIRST 11 ROWS ONLY"
    );
}

#[test]
fn oracle_introspection_queries() {
    assert_eq!(DbDriver::Oracle.default_port(), Some(1521));
    assert!(schemas(DbDriver::Oracle, true).unwrap().contains("all_users"));
    assert!(schemas(DbDriver::Oracle, false).unwrap().contains("'MDSYS'"));
    let relations = tables(DbDriver::Oracle, "hr").unwrap();
    assert!(relations.contains("all_tab_comments"));
    assert!(relations.contains("table_type = 'VIEW'"));
    assert!(relations.contains("comments"));
    let cols = columns(DbDriver::Oracle, "hr", "employees").unwrap();
    assert!(cols.contains("all_tab_columns"));
    assert!(cols.contains("DECODE(c.nullable, 'Y', 'YES', 'NO')"));
    assert!(cols.contains("constraint_type = 'P'"));
    assert!(indexes(DbDriver::Oracle, "hr", "t").unwrap().contains("all_indexes"));
    assert!(foreign_keys(DbDriver::Oracle).unwrap().contains("constraint_type = 'R'"));
    assert!(table_foreign_keys(DbDriver::Oracle, "hr", "t").unwrap().contains("all_cons_columns"));
    assert!(completion_columns(DbDriver::Oracle, CompletionScope::All).unwrap().contains("all_tab_columns"));
    assert!(triggers(DbDriver::Oracle, "hr", "t").unwrap().contains("all_triggers"));
    assert!(routines(DbDriver::Oracle, "hr").unwrap().contains("all_objects"));
    assert!(packages(DbDriver::Oracle, "hr").unwrap().contains("object_type = 'PACKAGE'"));
    assert!(sequences(DbDriver::Oracle, "hr").unwrap().contains("all_sequences"));
}

#[test]
fn oracle_edits_and_object_ddl() {
    let key = vec![cv("id", Some("1"))];
    assert_eq!(
        edit_statement(
            DbDriver::Oracle,
            "hr",
            "t",
            &DbRowEdit::Update { key: key.clone(), values: vec![cv("n", Some("x"))] },
            &[]
        )
        .unwrap(),
        "UPDATE \"hr\".\"t\" SET \"n\" = 'x' WHERE \"id\" = '1'"
    );
    assert!(edit_statement(DbDriver::Oracle, "hr", "t", &DbRowEdit::Insert { values: vec![] }, &[]).is_err());
    use crate::model::DbObjectKind as K;
    let (q, col) = object_ddl(DbDriver::Oracle, "hr", K::Procedure, "p").unwrap();
    assert!(q.contains("DBMS_METADATA.GET_DDL('PROCEDURE'") && col == 0);
    assert!(object_ddl(DbDriver::Oracle, "hr", K::Sequence, "q").unwrap().0.contains("all_sequences"));
    assert!(
        package_ddl(DbDriver::Oracle, "hr", "pkg", false)
            .unwrap()
            .contains("DBMS_METADATA.GET_DDL('PACKAGE_SPEC', 'pkg', 'hr')")
    );
    assert!(
        package_ddl(DbDriver::Oracle, "hr", "pkg", true)
            .unwrap()
            .contains("DBMS_METADATA.GET_DDL('PACKAGE_BODY', 'pkg', 'hr')")
    );
    assert!(package_ddl(DbDriver::Postgres, "public", "pkg", false).is_none());
}

#[test]
fn sqlite_trigger_events() {
    let ev = sqlite_trigger_event;
    assert_eq!(ev("CREATE TRIGGER t BEFORE UPDATE OF a ON x BEGIN SELECT 1; END"), ("before".into(), "update".into()));
    assert_eq!(ev("create trigger t instead of insert on v begin end"), ("instead of".into(), "insert".into()));
    assert_eq!(ev("CREATE TRIGGER t DELETE ON x BEGIN END"), ("after".into(), "delete".into()));
}

#[test]
fn schema_objects_per_dialect() {
    use crate::model::DbObjectKind as K;
    assert!(routines(DbDriver::Sqlite, "main").is_none());
    assert!(packages(DbDriver::Sqlite, "main").is_none());
    assert!(sequences(DbDriver::Mysql, "db").is_none());
    assert!(routines(DbDriver::Postgres, "public").unwrap().contains("n.nspname = 'public'"));
    assert_eq!(
        object_ddl(DbDriver::Mysql, "db", K::Procedure, "p"),
        Some(("SHOW CREATE PROCEDURE `db`.`p`".into(), 2))
    );
    assert!(object_ddl(DbDriver::Sqlite, "main", K::Function, "f").is_none());
    assert!(object_ddl(DbDriver::Postgres, "s", K::Sequence, "q").unwrap().0.contains("sequencename = 'q'"));
}

#[test]
fn schema_switch_statement_per_dialect() {
    assert_eq!(use_schema(DbDriver::Postgres, "app data"), Some("SET search_path TO \"app data\"".into()));
    assert_eq!(use_schema(DbDriver::Mysql, "a`b"), Some("USE `a``b`".into()));
    assert_eq!(use_schema(DbDriver::SqlServer, "dbo"), None);
    assert_eq!(use_schema(DbDriver::Postgres, "a\"b"), Some("SET search_path TO \"a\"\"b\"".into()));
    assert_eq!(use_schema(DbDriver::Oracle, "a\"b"), Some("ALTER SESSION SET CURRENT_SCHEMA = \"a\"\"b\"".into()));
    assert!(sqlserver_databases().contains("state = 0 AND HAS_DBACCESS(name) = 1"));
    assert_eq!(use_schema(DbDriver::Oracle, "hr"), Some("ALTER SESSION SET CURRENT_SCHEMA = \"hr\"".into()));
    // Single-schema (SQLite) and not-yet-supported drivers: no dropdown, no switch.
    assert_eq!(use_schema(DbDriver::Sqlite, "main"), None);
    assert_eq!(use_schema(DbDriver::Clickhouse, "default"), None);
}

#[test]
fn postgres_ddl_columns_reads_pg_attribute_not_information_schema() {
    // `information_schema.columns.data_type` loses what a script needs to recreate the table:
    // `character varying` without the length, `numeric` without the precision, `ARRAY` for
    // every array and `USER-DEFINED` for an enum. It also lists only the columns the current
    // role holds privileges on. The DDL must therefore read `pg_attribute` with
    // `format_type(atttypid, atttypmod)`, which is what makes `varchar(255)`, `numeric(10,2)`,
    // `text[]` and an enum name come out as written.
    let q = postgres_ddl_columns(42, false);
    assert!(q.contains("format_type(a.atttypid, a.atttypmod)"), "{q}");
    assert!(q.contains("FROM pg_attribute a"), "{q}");
    assert!(q.contains("left join pg_attrdef") || q.contains("LEFT JOIN pg_attrdef"), "{q}");
    assert!(q.contains("attrelid = 42"), "{q}");
    assert!(!q.contains("information_schema"), "{q}");
}

#[test]
fn postgres_ddl() {
    let cols = [
        DdlColumn {
            name: "id".into(),
            data_type: "integer".into(),
            collation: None,
            not_null: true,
            value: None,
            comment: None,
        },
        DdlColumn {
            name: "name".into(),
            data_type: "character varying(40)".into(),
            collation: None,
            not_null: false,
            value: Some(DdlColumnValue::Default("'x'::character varying".into())),
            comment: None,
        },
    ];
    assert_eq!(
        postgres_table_ddl(
            "public",
            "t",
            &cols,
            &[("t_pkey".into(), "PRIMARY KEY (id)".into())],
            &["CREATE INDEX t_name ON public.t USING btree (name)".into()],
            &DdlTableOptions::default(),
            &DdlExtras::default(),
        ),
        "create table \"public\".\"t\"\n(\n    \"id\" integer not null,\n    \"name\" character varying(40) default 'x'::character varying,\n    constraint \"t_pkey\" PRIMARY KEY (id)\n);\n\nCREATE INDEX t_name ON public.t USING btree (name);\n"
    );
}

#[test]
fn postgres_ddl_renders_identity_and_stored_columns() {
    let columns = [
        ("id_default", "bigint", true, "d", "", Some("ignored()")),
        ("id_always", "bigint", true, "a", "", None),
        ("total", "integer", true, "", "s", Some("qty * price")),
    ]
    .map(|(name, data_type, not_null, identity, generated, expression)| DdlColumn {
        name: name.into(),
        data_type: data_type.into(),
        collation: None,
        not_null,
        value: DdlColumnValue::from_catalog(Some(identity), Some(generated), expression.map(Into::into)),
        comment: None,
    });
    let ddl = postgres_table_ddl("public", "t", &columns, &[], &[], &DdlTableOptions::default(), &DdlExtras::default());
    assert_eq!(
        ddl,
        concat!(
            "create table \"public\".\"t\"\n(\n",
            "    \"id_default\" bigint generated by default as identity,\n",
            "    \"id_always\" bigint generated always as identity,\n",
            "    \"total\" integer generated always as (qty * price) stored not null\n",
            ");\n",
        )
    );
}

#[test]
fn postgres_ddl_renders_virtual_generated_column() {
    let columns = [DdlColumn {
        name: "total".into(),
        data_type: "numeric".into(),
        collation: None,
        not_null: false,
        value: DdlColumnValue::from_catalog(None, Some("v"), Some("price * 2".into())),
        comment: None,
    }];
    assert_eq!(
        postgres_table_ddl("public", "orders", &columns, &[], &[], &DdlTableOptions::default(), &DdlExtras::default()),
        "create table \"public\".\"orders\"\n(\n    \"total\" numeric generated always as (price * 2) virtual\n);\n"
    );
}

#[test]
fn postgres_ddl_renders_collation_inheritance_and_column_grants() {
    let columns = [
        DdlColumn {
            name: "code".into(),
            data_type: "text".into(),
            collation: Some("\"C\"".into()),
            not_null: false,
            value: None,
            comment: None,
        },
        DdlColumn {
            name: "price".into(),
            data_type: "numeric".into(),
            collation: None,
            not_null: false,
            value: None,
            comment: None,
        },
    ];
    let options = DdlTableOptions { inherits: vec![("public".into(), "base".into())], ..Default::default() };
    let extras = DdlExtras {
        grants: vec![
            DdlGrant { grantee: "PUBLIC".into(), privileges: "select".into(), grantable: false, column: None },
            DdlGrant {
                grantee: "reader".into(),
                privileges: "insert, select".into(),
                grantable: true,
                column: Some("code".into()),
            },
        ],
        ..Default::default()
    };
    assert_eq!(
        postgres_table_ddl("public", "orders", &columns, &[], &[], &options, &extras),
        concat!(
            "create table \"public\".\"orders\"\n(\n",
            "    \"code\" text collate \"C\",\n",
            "    \"price\" numeric\n)\n",
            "    inherits (\"public\".\"base\");\n",
            "\ngrant select on \"public\".\"orders\" to public;\n",
            "grant insert (\"code\"), select (\"code\") on \"public\".\"orders\" to \"reader\" with grant option;\n",
        )
    );
}

#[test]
fn postgres_ddl_queries_read_collation_inheritance_and_column_grants() {
    let columns = postgres_ddl_columns(42, false);
    assert!(columns.contains("a.attcollation <> t.typcollation"), "{columns}");
    assert!(columns.contains("a.attislocal"), "{columns}");
    let partition = postgres_ddl_columns(42, true);
    assert!(!partition.contains("attislocal"), "{partition}");
    let grants = postgres_ddl_grants(42);
    assert!(grants.contains("aclexplode(col.attacl)") && grants.contains("col.attname"), "{grants}");
    let inherits = postgres_ddl_inherits(42);
    assert!(inherits.contains("pg_inherits") && inherits.contains("NOT c.relispartition"), "{inherits}");
    assert!(inherits.contains("ORDER BY i.inhseqno"), "{inherits}");
}

#[test]
fn postgres_ddl_renders_unlogged_partitioned_parent() {
    let columns = [DdlColumn {
        name: "Day".into(),
        data_type: "date".into(),
        collation: None,
        not_null: true,
        value: None,
        comment: None,
    }];
    let options =
        DdlTableOptions { unlogged: true, partition_key: Some("RANGE (\"Day\")".into()), ..Default::default() };
    assert_eq!(
        postgres_table_ddl("public", "events", &columns, &[], &[], &options, &DdlExtras::default()),
        "create unlogged table \"public\".\"events\"\n(\n    \"Day\" date not null\n)\n    partition by range (\"Day\");\n"
    );
}

#[test]
fn postgres_ddl_renders_partitions_and_preserves_bound_literals() {
    let columns = [DdlColumn {
        name: "region".into(),
        data_type: "text".into(),
        collation: None,
        not_null: false,
        value: None,
        comment: None,
    }];
    for (bound, rendered) in [
        ("FOR VALUES FROM (MINVALUE) TO ('A) TO (B')", "for values from (minvalue) to ('A) TO (B')"),
        ("FOR VALUES IN ('East''s', 'SOUTH', NULL)", "for values in ('East''s', 'SOUTH', null)"),
        ("FOR VALUES WITH (modulus 2, remainder 0)", "for values with (modulus 2, remainder 0)"),
        ("DEFAULT", "default"),
    ] {
        let options = DdlTableOptions {
            partition: Some(DdlPartition {
                parent_schema: "other".into(),
                parent_table: "Parent\"Table".into(),
                bound: bound.into(),
            }),
            ..Default::default()
        };
        assert_eq!(
            postgres_table_ddl("public", "child", &columns, &[], &[], &options, &DdlExtras::default()),
            format!("create table \"public\".\"child\" partition of \"other\".\"Parent\"\"Table\"\n    {rendered};\n")
        );
    }
}

#[test]
fn postgres_ddl_renders_foreign_tables_and_their_partitions() {
    let columns = [DdlColumn {
        name: "id".into(),
        data_type: "integer".into(),
        collation: None,
        not_null: true,
        value: None,
        comment: None,
    }];
    let foreign = || {
        Some(DdlForeign {
            server: "shop server".into(),
            options: Some("table_name 'orders'".into()),
            columns: vec![("id".into(), "column_name 'order_id'".into())],
        })
    };
    let ddl = |options: &DdlTableOptions, comment: Option<String>| {
        let extras = DdlExtras { comment, ..Default::default() };
        postgres_table_ddl("remote", "orders", &columns, &[], &[], options, &extras)
    };
    assert_eq!(
        ddl(&DdlTableOptions { foreign: foreign(), ..Default::default() }, Some("Orders".into())),
        concat!(
            "create foreign table \"remote\".\"orders\"\n(\n",
            "    \"id\" integer options (column_name 'order_id') not null\n)\n",
            "    server \"shop server\"\n    options (table_name 'orders');\n",
            "\ncomment on foreign table \"remote\".\"orders\" is 'Orders';\n",
        )
    );
    let partition =
        DdlPartition { parent_schema: "public".into(), parent_table: "orders".into(), bound: "DEFAULT".into() };
    assert_eq!(
        ddl(&DdlTableOptions { foreign: foreign(), partition: Some(partition), ..Default::default() }, None),
        concat!(
            "create foreign table \"remote\".\"orders\" partition of \"public\".\"orders\"\n",
            "(\n    \"id\" not null\n)\n    default\n",
            "    server \"shop server\"\n    options (table_name 'orders');\n",
            "\nalter foreign table \"remote\".\"orders\"\n",
            "    alter column \"id\" options (column_name 'order_id');\n",
        )
    );
}

#[test]
fn postgres_ddl_rebuilds_comments_owner_grants_and_triggers() {
    let cols = [
        DdlColumn {
            name: "id".into(),
            data_type: "integer".into(),
            collation: None,
            not_null: true,
            value: None,
            comment: None,
        },
        DdlColumn {
            name: "note".into(),
            data_type: "text".into(),
            collation: None,
            not_null: false,
            value: None,
            comment: Some("what's this".into()),
        },
    ];
    let extras = DdlExtras {
        comment: Some("Orders".into()),
        owner: Some("app owner".into()),
        grants: vec![
            DdlGrant { grantee: "PUBLIC".into(), privileges: "select".into(), grantable: false, column: None },
            DdlGrant { grantee: "reader".into(), privileges: "insert, select".into(), grantable: true, column: None },
        ],
        triggers: vec!["CREATE TRIGGER t_audit AFTER INSERT ON public.t FOR EACH ROW EXECUTE FUNCTION audit()".into()],
    };
    assert_eq!(
        postgres_table_ddl(
            "public",
            "t",
            &cols,
            &[],
            &["CREATE INDEX t_note ON public.t USING btree (note)".into()],
            &DdlTableOptions::default(),
            &extras
        ),
        "create table \"public\".\"t\"\n(\n    \"id\" integer not null,\n    \"note\" text\n);\n\
             \ncomment on table \"public\".\"t\" is 'Orders';\n\
             \ncomment on column \"public\".\"t\".\"note\" is 'what''s this';\n\
             \nalter table \"public\".\"t\"\n    owner to \"app owner\";\n\
             \ngrant select on \"public\".\"t\" to public;\n\
             grant insert, select on \"public\".\"t\" to \"reader\" with grant option;\n\
             \nCREATE INDEX t_note ON public.t USING btree (note);\n\
             \nCREATE TRIGGER t_audit AFTER INSERT ON public.t FOR EACH ROW EXECUTE FUNCTION audit();\n"
    );
}

#[test]
fn snowflake_quotes_names_and_reads_its_information_schema() {
    let driver = DbDriver::Snowflake;
    assert_eq!(quote_ident(driver, "My \"Table\""), "\"My \"\"Table\"\"\"");
    assert_eq!(quote_literal(driver, "it's a \\ path"), "'it''s a \\\\ path'");
    assert_eq!(qualified(driver, "PUBLIC", "ORDERS"), "\"PUBLIC\".\"ORDERS\"");
    assert_eq!(current_schema(driver), Some("SELECT CURRENT_SCHEMA()"));
    assert_eq!(use_schema(driver, "Sales"), Some("USE SCHEMA \"Sales\"".into()));
    assert!(schemas(driver, true).unwrap().contains("information_schema.schemata"));
    assert!(schemas(driver, false).unwrap().contains("<> 'INFORMATION_SCHEMA'"));
    assert!(tables(driver, "PUBLIC").unwrap().contains("table_schema = 'PUBLIC'"));
    let columns = columns(driver, "PUBLIC", "ORDERS").unwrap();
    assert!(columns.contains("'NUMBER(' || numeric_precision"), "{columns}");
    assert!(columns.contains("table_name = 'ORDERS' ORDER BY ordinal_position"), "{columns}");
    assert!(completion_columns(driver, CompletionScope::All).unwrap().contains("LIMIT 50000"));
    assert!(routines(driver, "PUBLIC").unwrap().contains("information_schema.procedures"));
    assert!(sequences(driver, "PUBLIC").unwrap().contains("information_schema.sequences"));
    assert_eq!(
        table_page(driver, "PUBLIC", "ORDERS", None, &[], 50, 25),
        "SELECT * FROM \"PUBLIC\".\"ORDERS\" LIMIT 26 OFFSET 50"
    );
    assert!(edit_statement(driver, "PUBLIC", "T", &DbRowEdit::Insert { values: vec![] }, &[]).is_err());
    assert_eq!(crate::conn::begin_statement(driver), "BEGIN");
    assert_eq!(crate::sql::plan::explain_statement(driver, "select 1;"), "EXPLAIN USING TABULAR select 1");
}

#[test]
fn completion_reads_the_default_schema_without_the_shared_cap() {
    // #6118: 5,000+ tables in one Oracle schema overflowed the shared cap, so tables
    // sorting last had no columns.
    let only = completion_columns(DbDriver::Oracle, CompletionScope::Only("APP's")).unwrap();
    assert!(only.ends_with("AND c.owner = 'APP''s' ORDER BY c.owner, c.table_name, c.column_id"), "{only}");
    let rest = completion_columns(DbDriver::Oracle, CompletionScope::Except("APP")).unwrap();
    assert!(rest.contains("AND c.owner <> 'APP' ORDER BY"), "{rest}");
    assert!(rest.ends_with(" FETCH FIRST 50000 ROWS ONLY"), "{rest}");
    let all = completion_columns(DbDriver::Oracle, CompletionScope::All).unwrap();
    assert!(all.ends_with("'XS$NULL') ORDER BY c.owner, c.table_name, c.column_id FETCH FIRST 50000 ROWS ONLY"));
    for (driver, column) in [
        (DbDriver::Postgres, "n.nspname"),
        (DbDriver::Mysql, "c.table_schema"),
        (DbDriver::Clickhouse, "c.database"),
        (DbDriver::Snowflake, "c.table_schema"),
        (DbDriver::SqlServer, "c.TABLE_SCHEMA"),
        (DbDriver::Sqlite, "'main'"),
    ] {
        let only = completion_columns(driver, CompletionScope::Only("app")).unwrap();
        assert!(only.contains(&format!(" AND {column} = 'app' ORDER BY ")), "{only}");
        assert!(!only.contains("LIMIT") && !only.contains("FETCH FIRST"), "{only}");
        let rest = completion_columns(driver, CompletionScope::Except("app")).unwrap();
        assert!(rest.contains(&format!(" AND {column} <> 'app' ORDER BY ")), "{rest}");
        let capped = !matches!(driver, DbDriver::Sqlite | DbDriver::SqlServer);
        assert_eq!(rest.ends_with(" LIMIT 50000"), capped, "{rest}");
    }
}

#[test]
fn postgres_catalog_queries_run_on_older_servers() {
    let pg = DbDriver::Postgres;
    // Neither LATERAL (9.3), WITH ORDINALITY (9.4) nor attidentity (10) in any metadata query:
    // openGauss / GaussDB parse 9.2's grammar and catalog. `prokind` (11) has its legacy rerun.
    let queries = [
        schemas(pg, false).unwrap().to_owned(),
        schemas(pg, true).unwrap().to_owned(),
        tables(pg, "s").unwrap(),
        columns(pg, "s", "t").unwrap(),
        indexes(pg, "s", "t").unwrap(),
        completion_columns(pg, CompletionScope::All).unwrap(),
        foreign_keys(pg).unwrap().to_owned(),
        table_foreign_keys(pg, "s", "t").unwrap(),
        triggers(pg, "s", "t").unwrap(),
        routines(pg, "s").unwrap(),
        sequences(pg, "s").unwrap(),
    ];
    for q in queries {
        let upper = q.to_uppercase();
        assert!(!["LATERAL", "ORDINALITY", "ATTIDENTITY"].iter().any(|w| upper.contains(w)), "{q}");
    }
    assert_eq!(postgres_legacy(&completion_columns(pg, CompletionScope::All).unwrap()), None);
    let routines = postgres_legacy(&routines(pg, "s").unwrap()).unwrap();
    assert!(!routines.contains("prokind") && routines.contains("NOT p.proisagg"));
    assert_eq!(postgres_legacy(&indexes(pg, "s", "t").unwrap()), None);
    let properties = postgres_legacy(&table_properties(pg, "s", "t").unwrap()).unwrap();
    assert!(!properties.contains("relam") && !properties.contains("partkeydef"), "{properties}");
}

/// Their callers ask the driver's metadata or a command first; one that forgets to gets an error, not a panic.
#[test]
fn drivers_without_a_sql_catalog_get_an_error() {
    for d in [DbDriver::Jdbc, DbDriver::Mongodb] {
        assert!(schemas(d, true).is_err());
        assert!(foreign_keys(d).is_err());
        assert!(completion_columns(d, CompletionScope::Only("s")).is_err());
        let queries = [
            tables(d, "s"),
            columns(d, "s", "t"),
            indexes(d, "s", "t"),
            table_foreign_keys(d, "s", "t"),
            triggers(d, "s", "t"),
        ];
        assert!(queries.iter().all(Result::is_err), "{d:?}: {queries:?}");
    }
}
