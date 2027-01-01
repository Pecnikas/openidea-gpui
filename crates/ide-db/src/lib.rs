//! Database tools: data sources ([`source`]), connections and statement
//! execution ([`conn`]), introspection, table data paging / editing ([`sql`])
//! and statement splitting ([`split`]), for SQLite, PostgreSQL and MySQL/MariaDB.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod catalog;
pub mod conn;
mod console;
mod engine;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzz;
mod manager;
mod model;
pub mod source;
pub mod sql;
pub mod tools;
pub mod workspace;

pub use catalog::{CatalogDatabase, CatalogSchema, SourceCatalog};
pub use conn::{Held, Pool, QueryResult, ResultColumn, TruncatedCell};
pub use console::history;
pub use console::history::HistoryEntry;
pub use engine::jdbc::{DbJdbcDriver, jdbc_driver_classes};
pub use manager::sources::{is_duckdb, split_target};
pub use manager::{ConsoleId, DbManager};
pub use model::{
    ColumnInfo, CompletionColumn, CompletionModel, CompletionTable, ConnectedSourceInfo, Databases, DbKeyKind,
    DbObjectKind, DbPersistence, DbTableKind, ForeignKey, IndexInfo, PackageInfo, RoutineInfo, SchemaObject,
    SchemaObjects, SequenceInfo, SessionContext, TableDetails, TableGrant, TableInfo, TablePage, TableSize,
    TriggerInfo,
};
pub use source::external_tunnel::stop_external_tunnels_on_exit;
pub use source::{
    DataSource, DbAuth, DbColor, DbDriver, DbDuckLake, DbDuckLakeKind, DbExternalTunnel, DbIntrospection, DbOptions,
    DbProperty, DbSchemaSelection, DbSnowflake, DbSnowflakeAuth, DbSourceFolder, DbSsh, DbSshAuth, DbSslMode, DbTxMode,
    DbVirtualForeignKey, DbVisibilityChange, plugin, secrets, tool_connection,
};
pub use sql::plan::{PlanNode, PlanProperty};
pub use sql::{CellValue, DbRowEdit, SortKey, assist, format, names, params, plan, split, unsafe_sql};
pub use workspace::workspace_input;
