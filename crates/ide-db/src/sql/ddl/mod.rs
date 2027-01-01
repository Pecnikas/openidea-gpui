//! Queries and text for the DDL of database objects.

pub(super) mod postgres;
pub(super) mod sqlserver;

use super::{qualified, quote_ident, quote_literal};
use crate::source::DbDriver;

/// Rows: `sql` — the statements that created a SQLite table or view, then its indexes and triggers.
pub fn sqlite_ddl(schema: &str, name: &str) -> String {
    format!(
        "SELECT sql FROM {}.sqlite_master WHERE tbl_name = {} AND sql IS NOT NULL \
         ORDER BY CASE type WHEN 'index' THEN 1 WHEN 'trigger' THEN 2 ELSE 0 END, name",
        quote_ident(DbDriver::Sqlite, schema),
        quote_literal(DbDriver::Sqlite, name)
    )
}

/// `before`, `insert` of SQLite's `CREATE TRIGGER name BEFORE INSERT ON …` (its catalog keeps only the text).
pub fn sqlite_trigger_event(sql: &str) -> (String, String) {
    let upper = sql.to_ascii_uppercase();
    let words: Vec<&str> = upper.split_whitespace().collect();
    let timing = if words.contains(&"BEFORE") {
        "before"
    } else if words.windows(2).any(|w| w == ["INSTEAD", "OF"]) {
        "instead of"
    } else {
        "after"
    };
    let event = ["INSERT", "UPDATE", "DELETE"].into_iter().find(|e| words.contains(e)).unwrap_or_default();
    (timing.to_owned(), event.to_ascii_lowercase())
}

/// The statement reading a package's specification (`body` false) or body as DDL.
pub fn package_ddl(driver: DbDriver, schema: &str, name: &str, body: bool) -> Option<String> {
    match driver {
        DbDriver::Oracle => Some(format!(
            "SELECT DBMS_METADATA.GET_DDL('{}', {}, {}) FROM DUAL",
            if body { "PACKAGE_BODY" } else { "PACKAGE_SPEC" },
            quote_literal(driver, name),
            quote_literal(driver, schema)
        )),
        _ => None,
    }
}

/// The statement reading the definition of a routine (a row per overload), trigger
/// or sequence, and the column that holds it.
pub fn object_ddl(
    driver: DbDriver,
    schema: &str,
    kind: crate::model::DbObjectKind,
    name: &str,
) -> Option<(String, usize)> {
    use crate::model::DbObjectKind as K;
    let (s, n) = (quote_literal(driver, schema), quote_literal(driver, name));
    let target = qualified(driver, schema, name);
    Some(match (driver, kind) {
        (DbDriver::Sqlite, K::Trigger) => (
            format!(
                "SELECT sql FROM {}.sqlite_master WHERE type = 'trigger' AND name = {n}",
                quote_ident(driver, schema)
            ),
            0,
        ),
        (DbDriver::SqlServer, K::Function | K::Procedure | K::Trigger) => {
            (format!("SELECT OBJECT_DEFINITION(OBJECT_ID(N{}))", quote_literal(driver, &target)), 0)
        }
        (DbDriver::Postgres, K::Function | K::Procedure) => (
            format!(
                "SELECT pg_get_functiondef(p.oid) FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
    \
             WHERE n.nspname = {s} AND p.proname = {n} ORDER BY pg_get_function_identity_arguments(p.oid)"
            ),
            0,
        ),
        (DbDriver::Postgres, K::Trigger) => (
            format!(
                "SELECT pg_get_triggerdef(t.oid, true) FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid \
                 JOIN pg_namespace n ON n.oid = c.relnamespace \
                 WHERE NOT t.tgisinternal AND n.nspname = {s} AND t.tgname = {n}"
            ),
            0,
        ),
        (DbDriver::Postgres, K::Sequence) => (
            format!(
                "SELECT format(E'create sequence %s\\n    as %s\\n    increment by %s\\n    minvalue %s\\n    \
                 maxvalue %s\\n    start with %s%s', {}, data_type, increment_by, min_value, max_value, start_value, \
                 CASE WHEN cycle THEN E'\\n    cycle' ELSE '' END) \
                 FROM pg_sequences WHERE schemaname = {s} AND sequencename = {n}",
                quote_literal(driver, &target)
            ),
            0,
        ),
        (DbDriver::Mysql, K::Function) => (format!("SHOW CREATE FUNCTION {target}"), 2),
        (DbDriver::Mysql, K::Procedure) => (format!("SHOW CREATE PROCEDURE {target}"), 2),
        (DbDriver::Mysql, K::Trigger) => (format!("SHOW CREATE TRIGGER {target}"), 2),
        (DbDriver::Oracle, K::Function | K::Procedure | K::Trigger) => (
            format!(
                "SELECT DBMS_METADATA.GET_DDL('{}', {n}, {s}) FROM DUAL",
                match kind {
                    K::Function => "FUNCTION",
                    K::Procedure => "PROCEDURE",
                    _ => "TRIGGER",
                }
            ),
            0,
        ),
        (DbDriver::Oracle, K::Sequence) => (
            format!(
                "SELECT 'create sequence ' || {n} || E'\\n    increment by ' || increment_by || \
                 E'\\n    minvalue ' || min_value || E'\\n    maxvalue ' || max_value || \
                 E'\\n    start with ' || last_number || CASE WHEN cycle_flag = 'Y' THEN E'\\n    cycle' ELSE '' END \
                 FROM all_sequences WHERE sequence_owner = {s} AND sequence_name = {n}"
            ),
            0,
        ),
        _ => return None,
    })
}
