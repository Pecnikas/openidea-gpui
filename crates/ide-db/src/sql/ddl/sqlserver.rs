//! SQL Server DDL.

use crate::source::DbDriver;
use crate::sql::{qualified, quote_ident, quote_literal};

/// A column of [`sqlserver_table_ddl`].
#[derive(Debug, Clone, Default)]
pub struct SqlServerDdlColumn {
    pub name: String,
    pub data_type: String,
    pub not_null: bool,
    /// `(seed, increment)` of an `IDENTITY` column.
    pub identity: Option<(String, String)>,
    /// Computed column expression (`([a] + [b])`).
    pub computed: Option<String>,
    /// Default expression (`((0))`).
    pub default: Option<String>,
}

/// The object id of a SQL Server table, or no row for a view, routine or unknown object.
pub fn sqlserver_table_object(schema: &str, table: &str) -> String {
    format!(
        "SELECT t.object_id FROM sys.tables t JOIN sys.schemas s ON s.schema_id = t.schema_id \
         WHERE s.name = {} AND t.name = {} AND t.is_ms_shipped = 0",
        quote_literal(DbDriver::SqlServer, schema),
        quote_literal(DbDriver::SqlServer, table),
    )
}

/// Rows: `name, type, nullable (0/1), identity (0/1), seed, increment, computed expression,
/// default expression` of a SQL Server table.
pub fn sqlserver_ddl_columns(object_id: i64) -> String {
    format!(
        "SELECT c.name, ty.name + CASE \
         WHEN ty.name IN ('char', 'varchar', 'nchar', 'nvarchar', 'binary', 'varbinary') THEN \
           CASE WHEN c.max_length = -1 THEN '(max)' \
                WHEN ty.name IN ('nchar', 'nvarchar') THEN '(' + CAST(c.max_length / 2 AS varchar(10)) + ')' \
                ELSE '(' + CAST(c.max_length AS varchar(10)) + ')' END \
         WHEN ty.name IN ('decimal', 'numeric') THEN \
           '(' + CAST(c.precision AS varchar(10)) + ',' + CAST(c.scale AS varchar(10)) + ')' \
         WHEN ty.name IN ('time', 'datetime2', 'datetimeoffset') THEN '(' + CAST(c.scale AS varchar(10)) + ')' \
         ELSE '' END, CAST(c.is_nullable AS int), CAST(c.is_identity AS int), \
         CONVERT(nvarchar(50), ic.seed_value), CONVERT(nvarchar(50), ic.increment_value), \
         cc.definition, dc.definition \
         FROM sys.columns c JOIN sys.types ty ON ty.user_type_id = c.user_type_id \
         LEFT JOIN sys.identity_columns ic ON ic.object_id = c.object_id AND ic.column_id = c.column_id \
         LEFT JOIN sys.computed_columns cc ON cc.object_id = c.object_id AND cc.column_id = c.column_id \
         LEFT JOIN sys.default_constraints dc ON dc.parent_object_id = c.object_id \
           AND dc.parent_column_id = c.column_id \
         WHERE c.object_id = {object_id} ORDER BY c.column_id"
    )
}

/// Rows: `constraint name, kind (PRIMARY KEY or UNIQUE), column` of a SQL Server table.
pub fn sqlserver_ddl_keys(object_id: i64) -> String {
    format!(
        "SELECT kc.name, CASE kc.type WHEN 'PK' THEN 'PRIMARY KEY' ELSE 'UNIQUE' END, c.name \
         FROM sys.key_constraints kc \
         JOIN sys.index_columns ic ON ic.object_id = kc.parent_object_id AND ic.index_id = kc.unique_index_id \
         JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
         WHERE kc.parent_object_id = {object_id} AND ic.is_included_column = 0 \
         ORDER BY kc.name, ic.key_ordinal"
    )
}

/// Rows: `constraint name, column, referenced schema, referenced table, referenced column,
/// ON DELETE action, ON UPDATE action` of a SQL Server table.
pub fn sqlserver_ddl_foreign_keys(object_id: i64) -> String {
    format!(
        "SELECT fk.name, pc.name, rs.name, rt.name, rc.name, \
         fk.delete_referential_action_desc, fk.update_referential_action_desc \
         FROM sys.foreign_keys fk \
         JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
         JOIN sys.columns pc ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id \
         JOIN sys.tables rt ON rt.object_id = fkc.referenced_object_id \
         JOIN sys.schemas rs ON rs.schema_id = rt.schema_id \
         JOIN sys.columns rc ON rc.object_id = fkc.referenced_object_id AND rc.column_id = fkc.referenced_column_id \
         WHERE fk.parent_object_id = {object_id} \
         ORDER BY fk.name, fkc.constraint_column_id"
    )
}

/// Rows: `name, definition` of the CHECK constraints of a SQL Server table.
pub fn sqlserver_ddl_checks(object_id: i64) -> String {
    format!("SELECT name, definition FROM sys.check_constraints WHERE parent_object_id = {object_id} ORDER BY name")
}

/// Rows: `index name, unique (0/1), type, filter, column, included (0/1), descending (0/1)` of
/// the rowstore indexes of a SQL Server table, except the indexes behind key constraints.
pub fn sqlserver_ddl_indexes(object_id: i64) -> String {
    format!(
        "SELECT i.name, CAST(i.is_unique AS int), i.type_desc, i.filter_definition, c.name, \
         CAST(ic.is_included_column AS int), CAST(ic.is_descending_key AS int) \
         FROM sys.indexes i \
         JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
         JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
         WHERE i.object_id = {object_id} AND i.index_id > 0 AND i.type IN (1, 2) \
           AND i.is_hypothetical = 0 AND i.is_primary_key = 0 AND i.is_unique_constraint = 0 \
         ORDER BY i.name, ic.is_included_column, ic.key_ordinal, ic.index_column_id"
    )
}

/// `CREATE TABLE` of a SQL Server table from its catalog rows, followed by its indexes.
pub fn sqlserver_table_ddl(
    schema: &str,
    table: &str,
    columns: &[SqlServerDdlColumn],
    constraints: &[(String, String)],
    indexes: &[String],
) -> String {
    let d = DbDriver::SqlServer;
    let mut items: Vec<String> = columns
        .iter()
        .map(|column| {
            let name = quote_ident(d, &column.name);
            if let Some(expression) = &column.computed {
                return format!("    {name} AS {expression}");
            }
            let mut sql = format!("    {name} {}", column.data_type);
            if let Some((seed, increment)) = &column.identity {
                sql.push_str(&format!(" IDENTITY({seed}, {increment})"));
            }
            if column.not_null {
                sql.push_str(" NOT NULL");
            }
            if let Some(default) = &column.default {
                sql.push_str(&format!(" DEFAULT {default}"));
            }
            sql
        })
        .collect();
    items.extend(
        constraints.iter().map(|(name, definition)| format!("    CONSTRAINT {} {definition}", quote_ident(d, name))),
    );
    let mut out = format!("CREATE TABLE {}\n(\n{}\n);\n", qualified(d, schema, table), items.join(",\n"));
    for statement in indexes {
        out.push_str(&format!("\n{};\n", statement.trim_end().trim_end_matches(';')));
    }
    out
}
