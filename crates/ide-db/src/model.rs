//! What the database tools show: sources, schemas, tables and pages.

use crate::source::{DataSource, DbDriver};
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DbTableKind {
    Table,
    ForeignTable,
    View,
    MaterializedView,
}

impl DbTableKind {
    pub(crate) fn from_catalog(kind: Option<&str>) -> Self {
        match kind {
            Some("foreign table") => Self::ForeignTable,
            Some("view") => Self::View,
            Some("materialized view") => Self::MaterializedView,
            _ => Self::Table,
        }
    }
}

/// Schema objects other than tables and columns (Go to DDL, Drop).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DbObjectKind {
    Function,
    Procedure,
    Package,
    Trigger,
    Sequence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbTriggerInfo")]
pub struct TriggerInfo {
    pub name: String,
    /// `before`, `after`, `instead of`.
    pub timing: String,
    /// `insert`, `update or delete`…
    pub events: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbRoutineInfo")]
pub struct RoutineInfo {
    pub name: String,
    /// `Function` or `Procedure`.
    pub kind: DbObjectKind,
    pub arguments: String,
    /// Result type of a function.
    pub returns: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbSequenceInfo")]
pub struct SequenceInfo {
    pub name: String,
    pub data_type: String,
}

/// An Oracle package (its procedures and functions are not listed separately).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbPackageInfo")]
pub struct PackageInfo {
    pub name: String,
}

/// A schema's routines (procedures and functions), packages and sequences.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbSchemaObjects")]
pub struct SchemaObjects {
    pub routines: Vec<RoutineInfo>,
    pub packages: Vec<PackageInfo>,
    pub sequences: Vec<SequenceInfo>,
    /// Objects of kinds only some databases have (Snowflake stages, streams, tasks…).
    #[serde(default)]
    pub others: Vec<SchemaObject>,
}

/// A schema object the tree lists by name under a folder of its kind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbSchemaObject")]
pub struct SchemaObject {
    /// `stage`, `stream`, `task`, `pipe`, `fileFormat`.
    pub kind: String,
    pub name: String,
    /// What the list says about it (a stage's type, a stream's table, a task's schedule).
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbTableInfo")]
pub struct TableInfo {
    pub name: String,
    pub kind: DbTableKind,
    /// The table's or view's comment; `None` when it has none, or the engine keeps no comments.
    #[serde(default)]
    #[specta(optional)]
    pub comment: Option<String>,
    /// For a PostgreSQL declarative partition, its parent partitioned table as `schema.name`.
    /// `None` for plain tables and views; the parent may live in another schema.
    #[serde(default)]
    #[specta(optional)]
    pub parent: Option<String>,
}

/// Non-secret identity of an already-connected data source target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedSourceInfo {
    pub source_id: String,
    pub name: String,
    pub driver: DbDriver,
    pub database: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbTableSize")]
pub struct TableSize {
    pub name: String,
    pub data_bytes: u64,
    /// Some MySQL-compatible engines report NULL for INDEX_LENGTH.
    pub index_bytes: Option<u64>,
    pub total_bytes: u64,
}

impl TableSize {
    pub(crate) fn from_row(driver: DbDriver, row: Vec<Option<String>>) -> Option<Self> {
        let mut items = row.into_iter();
        let name = items.next().flatten()?;
        let bytes: u64 = items.next().flatten()?.parse().ok()?;
        let index_bytes = items.next()?.map(|value| value.parse::<u64>()).transpose().ok()?;
        let (data_bytes, index_bytes, total_bytes) = match driver {
            DbDriver::Postgres => {
                // The server computes the figures separately while the relation may be changing.
                let indexes = index_bytes?.min(bytes);
                (bytes - indexes, Some(indexes), bytes)
            }
            _ => (bytes, index_bytes, bytes.checked_add(index_bytes.unwrap_or_default())?),
        };
        Some(Self { name, data_bytes, index_bytes, total_bytes })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbColumnInfo")]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub default: Option<String>,
    pub primary_key: bool,
    /// `None` when it has none, or the engine keeps no comments.
    #[serde(default)]
    #[specta(optional)]
    pub comment: Option<String>,
    /// The constraint that holds the default, which SQL Server drops by name. `None` on the other engines.
    #[serde(default)]
    #[specta(optional)]
    pub default_constraint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbIndexInfo")]
pub struct IndexInfo {
    pub name: String,
    pub unique: bool,
    pub columns: Vec<String>,
    /// The key this index enforces; such an index is dropped with its constraint, not `drop index`.
    /// `None` for a plain index, and on engines that don't tell.
    #[serde(default)]
    #[specta(optional)]
    pub key: Option<DbKeyKind>,
}

/// A table key backed by an index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DbKeyKind {
    Primary,
    Unique,
}

impl DbKeyKind {
    /// The [`sql::indexes`] key column: `p` (primary key), `u` (unique constraint).
    pub(crate) fn from_catalog(v: Option<&str>) -> Option<Self> {
        match v {
            Some("p") => Some(Self::Primary),
            Some("u") => Some(Self::Unique),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbTableDetails")]
pub struct TableDetails {
    /// Whether it is a [`DbTableKind::ForeignTable`], for a caller that has no table list.
    #[serde(default)]
    #[specta(optional)]
    pub foreign_table: bool,
    /// The table's comment; `None` when it has none, or the engine keeps no comments.
    #[serde(default)]
    #[specta(optional)]
    pub comment: Option<String>,
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub foreign_keys: Vec<ForeignKey>,
    pub triggers: Vec<TriggerInfo>,
    /// The role owning the table (PostgreSQL); `None` where the schema owns its tables.
    #[serde(default)]
    #[specta(optional)]
    pub owner: Option<String>,
    /// The table's tablespace, the database's default one when it names none (PostgreSQL).
    #[serde(default)]
    #[specta(optional)]
    pub tablespace: Option<String>,
    /// The table access method (PostgreSQL's `heap`, …); `None` for a partitioned table, and on
    /// the engines without one.
    #[serde(default)]
    #[specta(optional)]
    pub access_method: Option<String>,
    /// The storage parameters set on the table, as `(name, value)`: PostgreSQL's reloptions,
    /// its TOAST table's prefixed `toast.`. `None` on the engines without any.
    #[serde(default)]
    #[specta(optional)]
    pub storage_options: Option<Vec<(String, String)>>,
    /// The partition key (`RANGE (created)`); `None` when the table isn't partitioned.
    #[serde(default)]
    #[specta(optional)]
    pub partitioning: Option<String>,
    /// Whether the table is logged, unlogged or temporary (PostgreSQL).
    #[serde(default)]
    #[specta(optional)]
    pub persistence: Option<DbPersistence>,
}

/// Whether a table's changes are written to the write-ahead log, and whether it outlives the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DbPersistence {
    Permanent,
    Unlogged,
    Temporary,
}

impl DbPersistence {
    /// PostgreSQL's `pg_class.relpersistence`.
    pub(crate) fn from_catalog(v: &str) -> Option<Self> {
        match v {
            "p" => Some(Self::Permanent),
            "u" => Some(Self::Unlogged),
            "t" => Some(Self::Temporary),
            _ => None,
        }
    }
}

/// One object privilege on a table: `grantee` may run `privilege` (`SELECT`, …), granted
/// by `grantor` (unknown on MySQL), and may grant it on when `grantable`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbTableGrant")]
pub struct TableGrant {
    pub grantee: String,
    pub grantor: Option<String>,
    pub privilege: String,
    pub grantable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbCompletionColumn")]
pub struct CompletionColumn {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    /// Has a default (or is generated): optional in INSERT.
    pub has_default: bool,
    /// The column's comment; `None` when it has none, or the engine keeps no comments.
    #[serde(default)]
    #[specta(optional)]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbCompletionTable")]
pub struct CompletionTable {
    pub schema: String,
    pub name: String,
    pub kind: DbTableKind,
    pub columns: Vec<CompletionColumn>,
}

/// `schema.table (columns) REFERENCES ref_schema.ref_table (ref_columns)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbForeignKey")]
pub struct ForeignKey {
    pub schema: String,
    pub table: String,
    pub columns: Vec<String>,
    pub ref_schema: String,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
}

/// The schema model SQL completion and resolution work from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbCompletion")]
pub struct CompletionModel {
    /// Schema unqualified names resolve to.
    pub default_schema: String,
    pub tables: Vec<CompletionTable>,
    pub foreign_keys: Vec<ForeignKey>,
}

impl CompletionModel {
    /// Adds the virtual foreign keys of `source` after the ones the database declares. A key that repeats another,
    /// or whose tables or columns no longer exist, is left out.
    pub fn add_virtual_keys(&mut self, source: &DataSource) {
        fn relation(k: &ForeignKey) -> (&str, &str, &str, &str, Vec<(&String, &String)>) {
            let mut columns: Vec<_> = k.columns.iter().zip(&k.ref_columns).collect();
            columns.sort();
            (&k.schema, &k.table, &k.ref_schema, &k.ref_table, columns)
        }
        for v in &source.virtual_foreign_keys {
            let has = |schema: &str, table: &str, columns: &[String]| {
                let found = self.tables.iter().find(|t| t.schema == schema && t.name == table);
                found.is_some_and(|t| columns.iter().all(|c| t.columns.iter().any(|x| x.name == *c)))
            };
            let key = ForeignKey {
                schema: v.schema.clone(),
                table: v.table.clone(),
                columns: v.columns.clone(),
                ref_schema: v.ref_schema.clone(),
                ref_table: v.ref_table.clone(),
                ref_columns: v.ref_columns.clone(),
            };
            if (v.database.is_empty() || v.database == source.database)
                && !v.columns.is_empty()
                && v.columns.len() == v.ref_columns.len()
                && has(&v.schema, &v.table, &v.columns)
                && has(&v.ref_schema, &v.ref_table, &v.ref_columns)
                && !self.foreign_keys.iter().any(|k| relation(k) == relation(&key))
            {
                self.foreign_keys.push(key);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbTablePage")]
pub struct TablePage {
    pub result: QueryResult,
    pub details: TableDetails,
    pub offset: f64,
}

/// What a Snowflake session computes with and acts as, and what it may switch to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbSessionContext")]
pub struct SessionContext {
    /// Empty: no warehouse is in use.
    pub warehouse: String,
    pub role: String,
    pub warehouses: Vec<String>,
    pub roles: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbDatabases")]
pub struct Databases {
    /// The database the data source connects to (its setting, or the server default).
    pub current: String,
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbResultColumn")]
pub struct ResultColumn {
    pub name: String,
    pub type_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbQueryResult")]
pub struct QueryResult {
    pub statement: String,
    pub columns: Vec<ResultColumn>,
    /// Cell text; `None` is SQL NULL. Binary values are `0x…` hex.
    pub rows: Vec<Vec<Option<String>>>,
    /// Rows changed by a DML statement (`None` for queries).
    pub affected: Option<f64>,
    /// More rows exist beyond the limit.
    pub has_more: bool,
    pub elapsed_ms: f64,
    /// Until the server's first answer; the rest of `elapsed_ms` is fetching.
    pub execution_ms: f64,
    /// Cells of `rows` cut short by [`QueryResult::cap_cells`], in row order.
    pub truncated: Vec<TruncatedCell>,
}

/// A cell of a [`QueryResult`] whose text was cut to a prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbTruncatedCell")]
pub struct TruncatedCell {
    pub row: u32,
    pub column: u32,
    /// Length of the whole value in UTF-16 code units (what a JavaScript string counts).
    pub length: u32,
    /// FNV-1a (32 bits) of the whole value's UTF-16 code units, each taken as one 16-bit step,
    /// so a client that reads the value again can tell whether it is the one that was cut.
    pub hash: u32,
}
