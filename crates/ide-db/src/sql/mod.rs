//! SQL text generation per dialect: quoting, introspection queries, table
//! pages and row edits. Pure functions, so they are unit-tested without a server.

pub mod assist;
mod ddl;
pub mod format;
mod introspect;
pub mod names;
pub mod params;
pub mod plan;
pub mod split;
mod table;
#[cfg(test)]
mod tests;
pub mod unsafe_sql;

use crate::source::DbDriver;
pub use ddl::postgres::{
    DdlColumn, DdlColumnValue, DdlExtras, DdlForeign, DdlGrant, DdlPartition, DdlTableOptions, postgres_ddl_columns,
    postgres_ddl_constraints, postgres_ddl_grants, postgres_ddl_indexes, postgres_ddl_inherits, postgres_ddl_triggers,
    postgres_foreign_options, postgres_legacy, postgres_relation, postgres_table_ddl,
};
pub use ddl::sqlserver::{
    SqlServerDdlColumn, sqlserver_ddl_checks, sqlserver_ddl_columns, sqlserver_ddl_foreign_keys, sqlserver_ddl_indexes,
    sqlserver_ddl_keys, sqlserver_table_ddl, sqlserver_table_object,
};
pub use ddl::{object_ddl, package_ddl, sqlite_ddl, sqlite_trigger_event};
pub use introspect::{
    COMPLETION_ROW_CAP, CompletionScope, INTERNAL_DATABASES, columns, completion_columns, current_schema, databases,
    foreign_keys, indexes, packages, routines, schemas, sequences, sqlserver_databases, table_comment,
    table_foreign_keys, table_grants, table_properties, tables, triggers, use_schema,
};
pub(crate) use introspect::{mysql_completion_foreign_keys, table_sizes};
pub(crate) use table::table_select;
pub use table::{CellValue, DbRowEdit, SortKey, binary_column, edit_statement, table_page};

pub fn quote_ident(driver: DbDriver, name: &str) -> String {
    match driver {
        DbDriver::Clickhouse => format!("`{}`", name.replace('\\', "\\\\").replace('`', "\\`")),
        DbDriver::Mysql => format!("`{}`", name.replace('`', "``")),
        DbDriver::SqlServer => format!("[{}]", name.replace(']', "]]")),
        _ => format!("\"{}\"", name.replace('"', "\"\"")),
    }
}

pub fn quote_literal(driver: DbDriver, value: &str) -> String {
    let mut s = value.replace('\'', "''");
    if matches!(driver, DbDriver::Mysql | DbDriver::Clickhouse | DbDriver::Snowflake) {
        s = s.replace('\\', "\\\\");
    }
    format!("'{s}'")
}

pub fn qualified(driver: DbDriver, schema: &str, table: &str) -> String {
    if schema.is_empty() {
        quote_ident(driver, table)
    } else {
        format!("{}.{}", quote_ident(driver, schema), quote_ident(driver, table))
    }
}
