//! Queries for what a database contains.

use super::{qualified, quote_ident, quote_literal};
use crate::source::DbDriver;

/// PostgreSQL databases one can connect to; template databases only with `templates`.
pub fn databases(templates: bool) -> &'static str {
    if templates {
        "SELECT datname FROM pg_database WHERE datallowconn ORDER BY datname"
    } else {
        "SELECT datname FROM pg_database WHERE NOT datistemplate AND datallowconn ORDER BY datname"
    }
}

/// Databases of managed services that their users cannot use (hidden unless connected to).
pub const INTERNAL_DATABASES: &[&str] = &["rdsadmin", "azure_maintenance", "azure_sys", "cloudsqladmin"];

/// Databases available to this login; offline/restoring databases cannot be selected.
pub fn sqlserver_databases() -> &'static str {
    "SELECT name FROM sys.databases WHERE state = 0 AND HAS_DBACCESS(name) = 1 ORDER BY name"
}

pub fn schemas(driver: DbDriver, system: bool) -> &'static str {
    match driver {
        DbDriver::Jdbc => unreachable!("JDBC introspection uses DatabaseMetaData"),
        DbDriver::Mongodb => unreachable!("MongoDB introspection uses commands"),
        DbDriver::Sqlite => "SELECT name FROM pragma_database_list WHERE name <> 'temp' ORDER BY seq",
        DbDriver::Clickhouse if system => "SELECT name FROM system.databases ORDER BY name",
        DbDriver::Clickhouse => {
            "SELECT name FROM system.databases WHERE lower(name) NOT IN ('system', 'information_schema') ORDER BY name"
        }
        // `information_schema.schemata` lists only owned schemas before PostgreSQL 10 (and on servers
        // built on such a core): a read-only account would see none. Any schema it may use is listed.
        DbDriver::Postgres if system => {
            "SELECT nspname FROM pg_catalog.pg_namespace \
             WHERE nspname NOT LIKE 'pg\\_toast%' AND nspname NOT LIKE 'pg\\_temp%' \
             AND has_schema_privilege(nspname, 'USAGE') ORDER BY 1"
        }
        DbDriver::Mysql if system => "SELECT schema_name FROM information_schema.schemata ORDER BY 1",
        DbDriver::SqlServer if system => "SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA ORDER BY 1",
        DbDriver::Snowflake if system => "SELECT schema_name FROM information_schema.schemata ORDER BY 1",
        DbDriver::Snowflake => {
            "SELECT schema_name FROM information_schema.schemata WHERE schema_name <> 'INFORMATION_SCHEMA' ORDER BY 1"
        }
        DbDriver::Oracle if system => "SELECT username FROM all_users ORDER BY username",
        DbDriver::Oracle => {
            "SELECT username FROM all_users WHERE username NOT IN \
             ('CTXSYS', 'DBSFWUSER', 'DVSYS', 'GSMADMIN_INTERNAL', 'LBACSYS', 'MDDATA', 'MDSYS', 'OLAPSYS', \
             'OUTLN', 'SYS', 'SYSTEM', 'XDB', 'XS$NULL') ORDER BY username"
        }
        DbDriver::Postgres => {
            "SELECT nspname FROM pg_catalog.pg_namespace \
             WHERE nspname NOT IN ('pg_catalog', 'information_schema') \
             AND nspname NOT LIKE 'pg\\_toast%' AND nspname NOT LIKE 'pg\\_temp%' \
             AND has_schema_privilege(nspname, 'USAGE') ORDER BY 1"
        }
        DbDriver::Mysql => {
            "SELECT schema_name FROM information_schema.schemata \
             WHERE schema_name NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys') ORDER BY 1"
        }
        DbDriver::SqlServer => {
            "SELECT SCHEMA_NAME FROM INFORMATION_SCHEMA.SCHEMATA \
             WHERE SCHEMA_NAME NOT IN ('sys', 'INFORMATION_SCHEMA', 'guest') ORDER BY 1"
        }
    }
}

/// Rows: `name, kind, comment` where kind is `table`, `view` or `materialized view`; PostgreSQL
/// also has `foreign table` and adds the parent partitioned table of a declarative partition as
/// `schema.name` (else `NULL`).
pub fn tables(driver: DbDriver, schema: &str) -> String {
    match driver {
        DbDriver::Jdbc => unreachable!("JDBC introspection uses DatabaseMetaData"),
        DbDriver::Mongodb => unreachable!("MongoDB introspection uses commands"),
        DbDriver::Clickhouse => format!(
            "SELECT name, CASE engine WHEN 'View' THEN 'view' WHEN 'MaterializedView' THEN 'materialized view' \
             WHEN 'WindowView' THEN 'view' ELSE 'table' END, comment FROM system.tables \
             WHERE database = {} AND is_temporary = 0 ORDER BY name",
            quote_literal(driver, schema)
        ),
        DbDriver::Sqlite => format!(
            "SELECT name, type, NULL FROM {}.sqlite_master WHERE type IN ('table', 'view') \
             AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name",
            quote_ident(driver, schema)
        ),
        DbDriver::Snowflake => format!(
            "SELECT table_name, CASE table_type WHEN 'VIEW' THEN 'view' WHEN 'MATERIALIZED VIEW' THEN 'materialized view' \
             ELSE 'table' END, comment FROM information_schema.tables WHERE table_schema = {} ORDER BY 1",
            quote_literal(driver, schema)
        ),
        DbDriver::Oracle => format!(
            "SELECT table_name, CASE WHEN table_type = 'VIEW' THEN 'view' ELSE 'table' END, comments \
             FROM all_tab_comments WHERE owner = {} ORDER BY 1",
            quote_literal(driver, schema)
        ),
        DbDriver::Postgres => format!(
            "SELECT c.relname, CASE c.relkind WHEN 'v' THEN 'view' WHEN 'm' THEN 'materialized view' \
             WHEN 'f' THEN 'foreign table' ELSE 'table' END, \
             obj_description(c.oid, 'pg_class'), \
             (SELECT np.nspname || '.' || pc.relname FROM pg_inherits i \
              JOIN pg_class pc ON pc.oid = i.inhparent JOIN pg_namespace np ON np.oid = pc.relnamespace \
              WHERE i.inhrelid = c.oid AND pc.relkind = 'p' LIMIT 1) \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = {} AND c.relkind IN ('r', 'v', 'm', 'p', 'f') ORDER BY 1",
            quote_literal(driver, schema)
        ),
        DbDriver::Mysql => format!(
            "SELECT table_name, CASE WHEN table_type LIKE '%VIEW%' THEN 'view' ELSE 'table' END, \
             CASE WHEN table_type LIKE '%VIEW%' THEN NULL ELSE NULLIF(table_comment, '') END \
             FROM information_schema.tables WHERE table_schema = {} ORDER BY 1",
            quote_literal(driver, schema)
        ),
        DbDriver::SqlServer => format!(
            "SELECT t.TABLE_NAME, CASE WHEN t.TABLE_TYPE LIKE '%VIEW%' THEN 'view' ELSE 'table' END, \
             CAST(ep.value AS nvarchar(max)) \
             FROM INFORMATION_SCHEMA.TABLES t \
             LEFT JOIN sys.extended_properties ep \
               ON ep.major_id = OBJECT_ID(QUOTENAME(t.TABLE_SCHEMA) + '.' + QUOTENAME(t.TABLE_NAME)) \
               AND ep.minor_id = 0 AND ep.name = 'MS_Description' \
             WHERE t.TABLE_SCHEMA = {} ORDER BY 1",
            quote_literal(driver, schema)
        ),
    }
}

/// A Snowflake column type with its size, from `information_schema.columns`.
const SNOWFLAKE_TYPE: &str = "CASE WHEN data_type = 'NUMBER' THEN 'NUMBER(' || numeric_precision || ',' || numeric_scale || ')' \
     WHEN data_type = 'TEXT' THEN 'VARCHAR(' || character_maximum_length || ')' \
     WHEN data_type LIKE 'TIME%' THEN data_type || '(' || datetime_precision || ')' ELSE data_type END";

/// A SQL Server column's type as `ALTER COLUMN` needs it back: without its length `varchar` means
/// `varchar(1)`, and without its collation a column gets the database's.
const SQLSERVER_TYPE: &str = "c.DATA_TYPE + CASE \
     WHEN c.DATA_TYPE IN ('char', 'varchar', 'nchar', 'nvarchar', 'binary', 'varbinary') \
       THEN CASE WHEN c.CHARACTER_MAXIMUM_LENGTH = -1 THEN '(max)' ELSE CONCAT('(', c.CHARACTER_MAXIMUM_LENGTH, ')') END \
     WHEN c.DATA_TYPE IN ('decimal', 'numeric') THEN CONCAT('(', c.NUMERIC_PRECISION, ',', c.NUMERIC_SCALE, ')') \
     WHEN c.DATA_TYPE IN ('time', 'datetime2', 'datetimeoffset') THEN CONCAT('(', c.DATETIME_PRECISION, ')') ELSE '' END \
     + CASE WHEN c.COLLATION_NAME <> CONVERT(sysname, DATABASEPROPERTYEX(DB_NAME(), 'Collation')) \
       THEN ' collate ' + c.COLLATION_NAME ELSE '' END";

/// One schema's storage figures. PostgreSQL returns total + index bytes; MySQL returns data + index bytes.
pub(crate) fn table_sizes(driver: DbDriver, schema: &str) -> Option<String> {
    match driver {
        DbDriver::Postgres => Some(format!(
            "SELECT c.relname, pg_total_relation_size(c.oid), pg_indexes_size(c.oid) \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE n.nspname = {} AND c.relkind IN ('r', 'm') ORDER BY c.relname",
            quote_literal(driver, schema)
        )),
        DbDriver::Mysql => Some(format!(
            "SELECT table_name, data_length, index_length FROM information_schema.tables \
             WHERE table_schema = {} AND table_type = 'BASE TABLE' \
             AND data_length IS NOT NULL ORDER BY table_name",
            quote_literal(driver, schema)
        )),
        _ => None,
    }
}

/// Rows: `name, type, nullable (YES/NO or 0/1), default, is_pk (0/1)`, and the column's
/// comment on the engines that keep one (PostgreSQL, MySQL, Oracle, ClickHouse). SQL Server adds,
/// after an empty comment, the name of the default's constraint.
pub fn columns(driver: DbDriver, schema: &str, table: &str) -> String {
    let (s, t) = (quote_literal(driver, schema), quote_literal(driver, table));
    match driver {
        DbDriver::Jdbc => unreachable!("JDBC introspection uses DatabaseMetaData"),
        DbDriver::Mongodb => unreachable!("MongoDB introspection uses commands"),
        DbDriver::Clickhouse => format!(
            "SELECT name, type, CASE WHEN startsWith(type, 'Nullable(') \
             OR startsWith(type, 'LowCardinality(Nullable(') THEN 'YES' ELSE 'NO' END, \
             if(default_kind = '', NULL, default_expression), is_in_primary_key, comment \
             FROM system.columns WHERE database = {s} AND table = {t} ORDER BY position"
        ),
        DbDriver::Sqlite => format!(
            "SELECT name, type, CASE WHEN \"notnull\" = 0 THEN 'YES' ELSE 'NO' END, dflt_value, \
             CASE WHEN pk > 0 THEN 1 ELSE 0 END FROM pragma_table_info({t}, {s}) ORDER BY cid"
        ),
        DbDriver::Postgres => format!(
            "SELECT c.column_name, c.data_type, c.is_nullable, c.column_default, \
             CASE WHEN EXISTS (SELECT 1 FROM information_schema.table_constraints tc \
               JOIN information_schema.key_column_usage k ON k.constraint_name = tc.constraint_name \
               AND k.table_schema = tc.table_schema AND k.table_name = tc.table_name \
               WHERE tc.constraint_type = 'PRIMARY KEY' AND tc.table_schema = c.table_schema \
               AND tc.table_name = c.table_name AND k.column_name = c.column_name) THEN 1 ELSE 0 END, \
             col_description(format('%I.%I', c.table_schema, c.table_name)::regclass, c.ordinal_position::int) \
             FROM information_schema.columns c WHERE c.table_schema = {s} AND c.table_name = {t} \
             ORDER BY c.ordinal_position"
        ),
        DbDriver::Mysql => format!(
            "SELECT column_name, column_type, is_nullable, column_default, \
             CASE WHEN column_key = 'PRI' THEN 1 ELSE 0 END, column_comment \
             FROM information_schema.columns WHERE table_schema = {s} AND table_name = {t} \
             ORDER BY ordinal_position"
        ),
        DbDriver::SqlServer => format!(
            "SELECT c.COLUMN_NAME, {SQLSERVER_TYPE}, c.IS_NULLABLE, c.COLUMN_DEFAULT, \
             CASE WHEN EXISTS (SELECT 1 FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc \
               JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE k ON k.CONSTRAINT_NAME = tc.CONSTRAINT_NAME \
               AND k.TABLE_SCHEMA = tc.TABLE_SCHEMA AND k.TABLE_NAME = tc.TABLE_NAME \
               WHERE tc.CONSTRAINT_TYPE = 'PRIMARY KEY' AND tc.TABLE_SCHEMA = {s} \
               AND tc.TABLE_NAME = {t} AND k.COLUMN_NAME = c.COLUMN_NAME) THEN 1 ELSE 0 END, NULL, \
             (SELECT dc.name FROM sys.default_constraints dc WHERE dc.parent_object_id = OBJECT_ID(N{}) \
               AND COL_NAME(dc.parent_object_id, dc.parent_column_id) = c.COLUMN_NAME) \
             FROM INFORMATION_SCHEMA.COLUMNS c WHERE c.TABLE_SCHEMA = {s} AND c.TABLE_NAME = {t} \
             ORDER BY c.ORDINAL_POSITION",
            quote_literal(driver, &qualified(driver, schema, table))
        ),
        DbDriver::Snowflake => format!(
            "SELECT column_name, {SNOWFLAKE_TYPE}, is_nullable, column_default, 0 \
             FROM information_schema.columns WHERE table_schema = {s} AND table_name = {t} ORDER BY ordinal_position"
        ),
        DbDriver::Oracle => format!(
            "SELECT c.column_name, c.data_type, DECODE(c.nullable, 'Y', 'YES', 'NO'), c.data_default, \
             CASE WHEN k.column_name IS NOT NULL THEN 1 ELSE 0 END, cc.comments \
             FROM all_tab_columns c \
             LEFT JOIN all_col_comments cc ON cc.owner = c.owner AND cc.table_name = c.table_name \
             AND cc.column_name = c.column_name \
             LEFT JOIN (SELECT kc.column_name FROM all_constraints con \
               JOIN all_cons_columns kc ON kc.owner = con.owner AND kc.table_name = con.table_name \
               AND kc.constraint_name = con.constraint_name \
               WHERE con.constraint_type = 'P' AND con.owner = {s} AND con.table_name = {t}) k \
             ON k.column_name = c.column_name \
             WHERE c.owner = {s} AND c.table_name = {t} ORDER BY c.column_id"
        ),
    }
}

/// One row, one column: the table's comment (`NULL` or empty for none). `None` for the
/// engines whose comments the IDE doesn't read here (Snowflake reads it with `SHOW`).
pub fn table_comment(driver: DbDriver, schema: &str, table: &str) -> Option<String> {
    let (s, t) = (quote_literal(driver, schema), quote_literal(driver, table));
    match driver {
        DbDriver::Postgres => Some(format!(
            "SELECT obj_description(c.oid, 'pg_class') FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = {s} AND c.relname = {t}"
        )),
        // A view's `table_comment` is the word `VIEW`.
        DbDriver::Mysql => Some(format!(
            "SELECT CASE WHEN table_type = 'VIEW' THEN NULL ELSE table_comment END \
             FROM information_schema.tables WHERE table_schema = {s} AND table_name = {t}"
        )),
        DbDriver::Oracle => {
            Some(format!("SELECT comments FROM all_tab_comments WHERE owner = {s} AND table_name = {t}"))
        }
        DbDriver::Clickhouse => Some(format!("SELECT comment FROM system.tables WHERE database = {s} AND name = {t}")),
        _ => None,
    }
}

/// One row: `owner, tablespace, access method, storage options (name=value per line),
/// partition key, persistence (p/u/t), comment, 1 for a foreign table` of a table. `None` for the
/// engines whose tables have none of these the IDE reads (all but PostgreSQL).
pub fn table_properties(driver: DbDriver, schema: &str, table: &str) -> Option<String> {
    let (s, t) = (quote_literal(driver, schema), quote_literal(driver, table));
    match driver {
        // `reltablespace` 0 is the database's default tablespace; the TOAST table's options are
        // set as `toast.name`.
        DbDriver::Postgres => Some(format!(
            "SELECT pg_get_userbyid(c.relowner), COALESCE(ts.spcname, (SELECT dt.spcname FROM pg_database d \
             JOIN pg_tablespace dt ON dt.oid = d.dattablespace WHERE d.datname = current_database())), \
             am.amname, array_to_string(array_cat(c.reloptions, \
             (SELECT array_agg('toast.' || o) FROM unnest(tc.reloptions) o)), chr(10)), \
             pg_get_partkeydef(c.oid), c.relpersistence, obj_description(c.oid, 'pg_class'), \
             CASE WHEN c.relkind = 'f' THEN 1 END \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN pg_class tc ON tc.oid = c.reltoastrelid \
             LEFT JOIN pg_tablespace ts ON ts.oid = c.reltablespace LEFT JOIN pg_am am ON am.oid = c.relam \
             WHERE n.nspname = {s} AND c.relname = {t} AND c.relkind IN ('r', 'p', 'f')"
        )),
        _ => None,
    }
}

/// Rows: `index name, unique (0/1), column, key` (one row per indexed column, in order); `key` is
/// `p` for the primary key's index, `u` for a unique constraint's, NULL otherwise (ClickHouse: absent).
// Key columns are paired from one series up to `max_index_keys` (the server's INDEX_MAX_KEYS, the
// most columns an index or key has): unlike a series per catalog row, it lets the planner find the
// table's rows through the catalog's index first.
pub fn indexes(driver: DbDriver, schema: &str, table: &str) -> String {
    let (s, t) = (quote_literal(driver, schema), quote_literal(driver, table));
    match driver {
        DbDriver::Jdbc => unreachable!("JDBC introspection uses DatabaseMetaData"),
        DbDriver::Mongodb => unreachable!("MongoDB introspection uses commands"),
        DbDriver::Clickhouse => format!(
            "SELECT * FROM (SELECT 'PRIMARY KEY' AS index_name, 0 AS is_unique, primary_key AS expression \
             FROM system.tables WHERE database = {s} AND name = {t} AND primary_key != '' \
             UNION ALL SELECT name, 0, expr FROM system.data_skipping_indices \
             WHERE database = {s} AND table = {t}) ORDER BY index_name"
        ),
        DbDriver::Sqlite => format!(
            "SELECT il.name, il.\"unique\", ii.name, CASE il.origin WHEN 'pk' THEN 'p' WHEN 'u' THEN 'u' END \
             FROM pragma_index_list({t}, {s}) il \
             JOIN pragma_index_info(il.name, {s}) ii ORDER BY il.name, ii.seqno"
        ),
        DbDriver::Postgres => format!(
            "SELECT i.relname, CASE WHEN ix.indisunique THEN 1 ELSE 0 END, a.attname, \
             CASE WHEN ix.indisprimary THEN 'p' WHEN EXISTS (SELECT 1 FROM pg_constraint con \
             WHERE con.conindid = ix.indexrelid AND con.conrelid = ix.indrelid AND con.contype = 'u') THEN 'u' END \
             FROM pg_index ix JOIN pg_class t ON t.oid = ix.indrelid JOIN pg_class i ON i.oid = ix.indexrelid \
             JOIN pg_namespace n ON n.oid = t.relnamespace \
             JOIN generate_series(0, current_setting('max_index_keys')::int - 1) AS k(ord) ON k.ord < ix.indnatts \
             JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = ix.indkey[k.ord] \
             WHERE n.nspname = {s} AND t.relname = {t} ORDER BY i.relname, k.ord"
        ),
        DbDriver::Mysql => format!(
            "SELECT index_name, CASE WHEN non_unique = 0 THEN 1 ELSE 0 END, column_name, \
             CASE WHEN index_name = 'PRIMARY' THEN 'p' WHEN non_unique = 0 THEN 'u' END \
             FROM information_schema.statistics WHERE table_schema = {s} AND table_name = {t} \
             ORDER BY index_name, seq_in_index"
        ),
        DbDriver::SqlServer => format!(
            "SELECT i.name, CASE WHEN i.is_unique = 1 THEN 1 ELSE 0 END, c.name, \
             CASE WHEN i.is_primary_key = 1 THEN 'p' WHEN i.is_unique_constraint = 1 THEN 'u' END \
             FROM sys.indexes i JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
             JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
             WHERE OBJECT_SCHEMA_NAME(i.object_id) = {s} AND OBJECT_NAME(i.object_id) = {t} AND i.name IS NOT NULL \
             ORDER BY i.name, ic.key_ordinal"
        ),
        DbDriver::Snowflake => "SELECT '', 0, '' WHERE 1 = 0".to_owned(),
        DbDriver::Oracle => format!(
            "SELECT i.index_name, CASE WHEN i.uniqueness = 'UNIQUE' THEN 1 ELSE 0 END, ic.column_name, \
             (SELECT MIN(LOWER(con.constraint_type)) FROM all_constraints con WHERE con.owner = i.table_owner \
             AND con.table_name = i.table_name AND con.index_name = i.index_name AND con.constraint_type IN ('P', 'U')) \
             FROM all_indexes i JOIN all_ind_columns ic \
             ON ic.index_owner = i.owner AND ic.index_name = i.index_name \
             WHERE i.owner = {s} AND i.table_name = {t} ORDER BY i.index_name, ic.column_position"
        ),
    }
}

/// Which schemas a [`completion_columns`] query reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionScope<'a> {
    /// Every non-system schema, capped at [`COMPLETION_ROW_CAP`] rows.
    All,
    /// One schema, in full.
    Only(&'a str),
    /// Every non-system schema but this one, capped at [`COMPLETION_ROW_CAP`] rows.
    Except(&'a str),
    /// Selected schemas other than the default, sharing the row cap.
    Selected(&'a [&'a str]),
}

/// Maximum rows for completion outside the default schema.
pub const COMPLETION_ROW_CAP: usize = 50_000;

fn schema_list(driver: DbDriver, names: &[&str]) -> String {
    names.iter().map(|name| quote_literal(driver, name)).collect::<Vec<_>>().join(", ")
}

/// Rows: `schema, table, kind (as in [`tables`]), column, type, nullable (YES/NO), is_pk (0/1), has_default (0/1)`
/// for SQL completion, grouped by table in column order.
pub fn completion_columns(driver: DbDriver, scope: CompletionScope) -> String {
    let (query, schema, order) = match driver {
        DbDriver::Jdbc => unreachable!("JDBC introspection uses DatabaseMetaData"),
        DbDriver::Mongodb => unreachable!("MongoDB introspection uses commands"),
        DbDriver::Clickhouse => (
            "SELECT c.database, c.table, CASE t.engine WHEN 'View' THEN 'view' \
             WHEN 'MaterializedView' THEN 'materialized view' WHEN 'WindowView' THEN 'view' ELSE 'table' END, \
             c.name, c.type, CASE WHEN startsWith(c.type, 'Nullable(') \
             OR startsWith(c.type, 'LowCardinality(Nullable(') THEN 'YES' ELSE 'NO' END, c.is_in_primary_key, 1, c.comment \
             FROM system.columns c JOIN system.tables t ON t.database = c.database AND t.name = c.table \
             WHERE c.database NOT IN ('system', 'information_schema', 'INFORMATION_SCHEMA') \
             AND t.database NOT IN ('system', 'information_schema', 'INFORMATION_SCHEMA') \
             AND t.is_temporary = 0",
            "c.database",
            "c.database, c.table, c.position",
        ),
        DbDriver::Sqlite => (
            "SELECT 'main', m.name, m.type, p.name, p.type, CASE WHEN p.\"notnull\" = 0 THEN 'YES' ELSE 'NO' END, \
             CASE WHEN p.pk > 0 THEN 1 ELSE 0 END, \
             CASE WHEN p.dflt_value IS NOT NULL THEN 1 \
             WHEN p.pk = 1 AND upper(p.type) = 'INTEGER' \
             AND (SELECT count(*) FROM pragma_table_info(m.name) k WHERE k.pk > 0) = 1 THEN 1 ELSE 0 END, NULL \
             FROM sqlite_master m JOIN pragma_table_info(m.name) p \
             WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite\\_%' ESCAPE '\\'",
            "'main'",
            "m.name, p.cid",
        ),
        DbDriver::Postgres => (
            "SELECT n.nspname, c.relname, CASE c.relkind WHEN 'v' THEN 'view' WHEN 'm' THEN 'materialized view' \
             WHEN 'f' THEN 'foreign table' ELSE 'table' END, a.attname, \
             format_type(a.atttypid, a.atttypmod), CASE WHEN a.attnotnull THEN 'NO' ELSE 'YES' END, \
             CASE WHEN EXISTS (SELECT 1 FROM pg_index i WHERE i.indrelid = c.oid AND i.indisprimary \
               AND a.attnum = ANY(i.indkey)) THEN 1 ELSE 0 END, \
             CASE WHEN a.atthasdef OR EXISTS (SELECT 1 FROM pg_depend d WHERE d.refclassid = 'pg_class'::regclass \
               AND d.refobjid = c.oid AND d.refobjsubid = a.attnum AND d.classid = 'pg_class'::regclass \
               AND d.deptype = 'i') THEN 1 ELSE 0 END, col_description(c.oid, a.attnum) \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace JOIN pg_attribute a ON a.attrelid = c.oid \
             WHERE c.relkind IN ('r', 'v', 'm', 'p', 'f') AND a.attnum > 0 AND NOT a.attisdropped \
             AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
             AND n.nspname NOT LIKE 'pg\\_toast%' AND n.nspname NOT LIKE 'pg\\_temp%'",
            "n.nspname",
            "n.nspname, c.relname, a.attnum",
        ),
        DbDriver::Mysql => (
            "SELECT c.table_schema, c.table_name, CASE WHEN t.table_type LIKE '%VIEW%' THEN 'view' ELSE 'table' END, \
             c.column_name, c.column_type, c.is_nullable, CASE WHEN c.column_key = 'PRI' THEN 1 ELSE 0 END, \
             CASE WHEN c.column_default IS NOT NULL OR c.extra LIKE '%auto_increment%' THEN 1 ELSE 0 END, c.column_comment \
             FROM information_schema.columns c JOIN information_schema.tables t \
             ON t.table_schema = c.table_schema AND t.table_name = c.table_name \
             WHERE c.table_schema NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys')",
            "c.table_schema",
            "c.table_schema, c.table_name, c.ordinal_position",
        ),
        DbDriver::SqlServer => (
            "SELECT c.TABLE_SCHEMA, c.TABLE_NAME, CASE WHEN t.TABLE_TYPE LIKE '%VIEW%' THEN 'view' ELSE 'table' END, \
             c.COLUMN_NAME, c.DATA_TYPE, c.IS_NULLABLE, \
             CASE WHEN EXISTS (SELECT 1 FROM INFORMATION_SCHEMA.TABLE_CONSTRAINTS tc \
               JOIN INFORMATION_SCHEMA.KEY_COLUMN_USAGE k ON k.CONSTRAINT_NAME = tc.CONSTRAINT_NAME \
               AND k.TABLE_SCHEMA = tc.TABLE_SCHEMA AND k.TABLE_NAME = tc.TABLE_NAME \
               WHERE tc.CONSTRAINT_TYPE = 'PRIMARY KEY' AND tc.TABLE_SCHEMA = c.TABLE_SCHEMA \
               AND tc.TABLE_NAME = c.TABLE_NAME AND k.COLUMN_NAME = c.COLUMN_NAME) THEN 1 ELSE 0 END, \
             CASE WHEN c.COLUMN_DEFAULT IS NOT NULL THEN 1 ELSE 0 END, NULL \
             FROM INFORMATION_SCHEMA.COLUMNS c JOIN INFORMATION_SCHEMA.TABLES t \
             ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
             WHERE c.TABLE_SCHEMA NOT IN ('sys', 'INFORMATION_SCHEMA')",
            "c.TABLE_SCHEMA",
            "c.TABLE_SCHEMA, c.TABLE_NAME, c.ORDINAL_POSITION",
        ),
        DbDriver::Snowflake => (
            "SELECT c.table_schema, c.table_name, CASE t.table_type WHEN 'VIEW' THEN 'view' \
             WHEN 'MATERIALIZED VIEW' THEN 'materialized view' ELSE 'table' END, c.column_name, c.data_type, \
             c.is_nullable, 0, CASE WHEN c.column_default IS NOT NULL THEN 1 ELSE 0 END, c.comment \
             FROM information_schema.columns c JOIN information_schema.tables t \
             ON t.table_schema = c.table_schema AND t.table_name = c.table_name \
             WHERE c.table_schema <> 'INFORMATION_SCHEMA'",
            "c.table_schema",
            "c.table_schema, c.table_name, c.ordinal_position",
        ),
        DbDriver::Oracle => (
            "SELECT c.owner, c.table_name, CASE WHEN v.view_name IS NOT NULL THEN 'view' ELSE 'table' END, \
             c.column_name, c.data_type, DECODE(c.nullable, 'Y', 'YES', 'NO'), \
             CASE WHEN k.column_name IS NOT NULL THEN 1 ELSE 0 END, \
             CASE WHEN c.data_default IS NOT NULL THEN 1 ELSE 0 END, cc.comments \
             FROM all_tab_columns c \
             LEFT JOIN all_col_comments cc ON cc.owner = c.owner AND cc.table_name = c.table_name \
             AND cc.column_name = c.column_name \
             LEFT JOIN all_views v ON v.owner = c.owner AND v.view_name = c.table_name \
             LEFT JOIN (SELECT con.owner, con.table_name, kc.column_name FROM all_constraints con \
               JOIN all_cons_columns kc ON kc.owner = con.owner AND kc.table_name = con.table_name \
               AND kc.constraint_name = con.constraint_name WHERE con.constraint_type = 'P') k \
             ON k.owner = c.owner AND k.table_name = c.table_name AND k.column_name = c.column_name \
             WHERE c.owner NOT IN ('CTXSYS', 'DBSFWUSER', 'DVSYS', 'GSMADMIN_INTERNAL', 'LBACSYS', 'MDDATA', \
             'MDSYS', 'OLAPSYS', 'OUTLN', 'SYS', 'SYSTEM', 'XDB', 'XS$NULL')",
            "c.owner",
            "c.owner, c.table_name, c.column_id",
        ),
    };
    let filter = match scope {
        CompletionScope::All => String::new(),
        CompletionScope::Only(s) => format!(" AND {schema} = {}", quote_literal(driver, s)),
        CompletionScope::Except(s) => format!(" AND {schema} <> {}", quote_literal(driver, s)),
        CompletionScope::Selected([]) => " AND 1 = 0".into(),
        CompletionScope::Selected(names) => format!(" AND {schema} IN ({})", schema_list(driver, names)),
    };
    let cap = match (scope, driver) {
        (CompletionScope::Only(_), _) | (_, DbDriver::Sqlite | DbDriver::SqlServer) => String::new(),
        (_, DbDriver::Oracle) => format!(" FETCH FIRST {COMPLETION_ROW_CAP} ROWS ONLY"),
        _ => format!(" LIMIT {COMPLETION_ROW_CAP}"),
    };
    format!("{query}{filter} ORDER BY {order}{cap}")
}

/// Rows: `schema, table, constraint, column, ref schema, ref table, ref column`
/// (one row per column pair, in key order). SQLite leaves the ref column NULL
/// when the key references the primary key implicitly.
pub fn foreign_keys(driver: DbDriver) -> &'static str {
    match driver {
        DbDriver::Jdbc => unreachable!("JDBC introspection uses DatabaseMetaData"),
        DbDriver::Mongodb => unreachable!("MongoDB introspection uses commands"),
        DbDriver::Clickhouse => "SELECT '', '', '', '', '', '', '' WHERE 0",
        DbDriver::Snowflake => "SELECT '', '', '', '', '', '', '' WHERE 1 = 0",
        DbDriver::Sqlite => {
            "SELECT 'main', m.name, f.id, f.\"from\", 'main', f.\"table\", COALESCE(f.\"to\", \
             (SELECT p.name FROM pragma_table_info(f.\"table\", 'main') p WHERE p.pk = f.seq + 1)) \
             FROM sqlite_master m JOIN pragma_foreign_key_list(m.name) f \
             WHERE m.type = 'table' ORDER BY m.name, f.id, f.seq"
        }
        DbDriver::Postgres => {
            "SELECT sn.nspname, sc.relname, con.conname, sa.attname, tn.nspname, tc.relname, ta.attname \
             FROM pg_constraint con \
             JOIN pg_class sc ON sc.oid = con.conrelid JOIN pg_namespace sn ON sn.oid = sc.relnamespace \
             JOIN pg_class tc ON tc.oid = con.confrelid JOIN pg_namespace tn ON tn.oid = tc.relnamespace \
             JOIN generate_series(1, current_setting('max_index_keys')::int) AS k(ord) ON k.ord <= array_upper(con.conkey, 1) \
             JOIN pg_attribute sa ON sa.attrelid = sc.oid AND sa.attnum = con.conkey[k.ord] \
             JOIN pg_attribute ta ON ta.attrelid = tc.oid AND ta.attnum = con.confkey[k.ord] \
             WHERE con.contype = 'f' AND sn.nspname NOT IN ('pg_catalog', 'information_schema') \
             ORDER BY 1, 2, 3, k.ord LIMIT 20000"
        }
        DbDriver::Mysql => {
            "SELECT table_schema, table_name, constraint_name, column_name, \
             referenced_table_schema, referenced_table_name, referenced_column_name \
             FROM information_schema.key_column_usage WHERE referenced_table_name IS NOT NULL \
             AND table_schema NOT IN ('information_schema', 'mysql', 'performance_schema', 'sys') \
             ORDER BY table_schema, table_name, constraint_name, ordinal_position LIMIT 20000"
        }
        DbDriver::SqlServer => {
            "SELECT OBJECT_SCHEMA_NAME(fk.parent_object_id), OBJECT_NAME(fk.parent_object_id), fk.name, pc.name, \
             OBJECT_SCHEMA_NAME(fk.referenced_object_id), OBJECT_NAME(fk.referenced_object_id), rc.name \
             FROM sys.foreign_keys fk JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
             JOIN sys.columns pc ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id \
             JOIN sys.columns rc ON rc.object_id = fkc.referenced_object_id AND rc.column_id = fkc.referenced_column_id \
             WHERE fk.is_ms_shipped = 0 ORDER BY 1, 2, 3, fkc.constraint_column_id"
        }
        DbDriver::Oracle => {
            "SELECT con.owner, con.table_name, con.constraint_name, col.column_name, \
             rcon.owner, rcon.table_name, rcol.column_name \
             FROM all_constraints con \
             JOIN all_cons_columns col ON col.owner = con.owner AND col.table_name = con.table_name \
             AND col.constraint_name = con.constraint_name \
             JOIN all_constraints rcon ON rcon.owner = con.r_owner AND rcon.constraint_name = con.r_constraint_name \
             JOIN all_cons_columns rcol ON rcol.owner = rcon.owner AND rcol.table_name = rcon.table_name \
             AND rcol.constraint_name = rcon.constraint_name \
             WHERE con.constraint_type = 'R' AND con.owner NOT IN ('CTXSYS', 'DBSFWUSER', 'DVSYS', \
             'GSMADMIN_INTERNAL', 'LBACSYS', 'MDDATA', 'MDSYS', 'OLAPSYS', 'OUTLN', 'SYS', 'SYSTEM', 'XDB', 'XS$NULL') \
             ORDER BY 1, 2, 3, col.position FETCH FIRST 20000 ROWS ONLY"
        }
    }
}

/// Restrict both ends of JOIN suggestions before the catalog row cap.
pub(crate) fn mysql_completion_foreign_keys(names: &[&str]) -> String {
    let list = schema_list(DbDriver::Mysql, names);
    format!(
        "SELECT table_schema, table_name, constraint_name, column_name, \
             referenced_table_schema, referenced_table_name, referenced_column_name \
             FROM information_schema.key_column_usage WHERE table_schema IN ({list}) \
             AND referenced_table_schema IN ({list}) AND referenced_table_name IS NOT NULL \
             ORDER BY table_schema, table_name, constraint_name, ordinal_position LIMIT 20000"
    )
}

/// [`foreign_keys`] rows of one table.
pub fn table_foreign_keys(driver: DbDriver, schema: &str, table: &str) -> String {
    let (s, t) = (quote_literal(driver, schema), quote_literal(driver, table));
    match driver {
        DbDriver::Jdbc => unreachable!("JDBC introspection uses DatabaseMetaData"),
        DbDriver::Mongodb => unreachable!("MongoDB introspection uses commands"),
        DbDriver::Clickhouse | DbDriver::Snowflake => foreign_keys(driver).to_owned(),
        DbDriver::Sqlite => format!(
            "SELECT {s}, {t}, f.id, f.\"from\", {s}, f.\"table\", COALESCE(f.\"to\", \
             (SELECT p.name FROM pragma_table_info(f.\"table\", {s}) p WHERE p.pk = f.seq + 1)) \
             FROM pragma_foreign_key_list({t}, {s}) f ORDER BY f.id, f.seq"
        ),
        DbDriver::Postgres => format!(
            "SELECT sn.nspname, sc.relname, con.conname, sa.attname, tn.nspname, tc.relname, ta.attname              FROM pg_constraint con              JOIN pg_class sc ON sc.oid = con.conrelid JOIN pg_namespace sn ON sn.oid = sc.relnamespace              JOIN pg_class tc ON tc.oid = con.confrelid JOIN pg_namespace tn ON tn.oid = tc.relnamespace              JOIN generate_series(1, current_setting('max_index_keys')::int) AS k(ord) ON k.ord <= array_upper(con.conkey, 1)              JOIN pg_attribute sa ON sa.attrelid = sc.oid AND sa.attnum = con.conkey[k.ord]              JOIN pg_attribute ta ON ta.attrelid = tc.oid AND ta.attnum = con.confkey[k.ord]              WHERE con.contype = 'f' AND sn.nspname = {s} AND sc.relname = {t} ORDER BY 3, k.ord"
        ),
        DbDriver::Mysql => format!(
            "SELECT table_schema, table_name, constraint_name, column_name,              referenced_table_schema, referenced_table_name, referenced_column_name              FROM information_schema.key_column_usage WHERE referenced_table_name IS NOT NULL              AND table_schema = {s} AND table_name = {t} ORDER BY constraint_name, ordinal_position"
        ),
        DbDriver::SqlServer => format!(
            "SELECT OBJECT_SCHEMA_NAME(fk.parent_object_id), OBJECT_NAME(fk.parent_object_id), fk.name, pc.name, \
             OBJECT_SCHEMA_NAME(fk.referenced_object_id), OBJECT_NAME(fk.referenced_object_id), rc.name \
             FROM sys.foreign_keys fk JOIN sys.foreign_key_columns fkc ON fkc.constraint_object_id = fk.object_id \
             JOIN sys.columns pc ON pc.object_id = fkc.parent_object_id AND pc.column_id = fkc.parent_column_id \
             JOIN sys.columns rc ON rc.object_id = fkc.referenced_object_id AND rc.column_id = fkc.referenced_column_id \
             WHERE fk.parent_object_id = OBJECT_ID(N{}) ORDER BY 3, fkc.constraint_column_id",
            quote_literal(driver, &qualified(driver, schema, table))
        ),
        DbDriver::Oracle => format!(
            "SELECT con.owner, con.table_name, con.constraint_name, col.column_name,              rcon.owner, rcon.table_name, rcol.column_name              FROM all_constraints con              JOIN all_cons_columns col ON col.owner = con.owner AND col.table_name = con.table_name              AND col.constraint_name = con.constraint_name              JOIN all_constraints rcon ON rcon.owner = con.r_owner AND rcon.constraint_name = con.r_constraint_name              JOIN all_cons_columns rcol ON rcol.owner = rcon.owner AND rcol.table_name = rcon.table_name              AND rcol.constraint_name = rcon.constraint_name              WHERE con.constraint_type = 'R' AND con.owner = {s} AND con.table_name = {t}              ORDER BY con.constraint_name, col.position"
        ),
    }
}

/// The schema unqualified names resolve to (`None`: always `main`).
pub fn current_schema(driver: DbDriver) -> Option<&'static str> {
    match driver {
        DbDriver::Clickhouse => Some("SELECT currentDatabase()"),
        DbDriver::Sqlite | DbDriver::Mongodb | DbDriver::Jdbc => None,
        DbDriver::Postgres => Some("SELECT current_schema()"),
        DbDriver::Mysql => Some("SELECT DATABASE()"),
        // The login's default schema; the database is the console's target (IDEA's `database.schema`).
        DbDriver::SqlServer => Some("SELECT SCHEMA_NAME()"),
        DbDriver::Oracle => Some("SELECT SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA') FROM DUAL"),
        DbDriver::Snowflake => Some("SELECT CURRENT_SCHEMA()"),
    }
}

/// The statement that makes unqualified names resolve in `schema` on the
/// connection that runs it (a query console's active schema; `None`: the driver
/// has no schema to switch — SQLite's `main`, ClickHouse's `USE` differs, and SQL Server
/// cannot change a session's default schema, so its console schema only scopes resolution).
pub fn use_schema(driver: DbDriver, schema: &str) -> Option<String> {
    match driver {
        DbDriver::Sqlite | DbDriver::Clickhouse | DbDriver::Mongodb | DbDriver::Jdbc | DbDriver::SqlServer => None,
        DbDriver::Postgres => Some(format!("SET search_path TO {}", quote_ident(driver, schema))),
        DbDriver::Mysql => Some(format!("USE {}", quote_ident(driver, schema))),
        DbDriver::Oracle => Some(format!("ALTER SESSION SET CURRENT_SCHEMA = {}", quote_ident(driver, schema))),
        DbDriver::Snowflake => Some(format!("USE SCHEMA {}", quote_ident(driver, schema))),
    }
}

/// Rows: `name, timing, events` of the triggers of a table (SQLite: `name, sql`).
pub fn triggers(driver: DbDriver, schema: &str, table: &str) -> String {
    let (s, t) = (quote_literal(driver, schema), quote_literal(driver, table));
    match driver {
        DbDriver::Jdbc => unreachable!("JDBC introspection uses DatabaseMetaData"),
        DbDriver::Mongodb => unreachable!("MongoDB introspection uses commands"),
        DbDriver::Clickhouse => "SELECT '', '', '' WHERE 0".to_owned(),
        DbDriver::Snowflake => "SELECT '', '', '' WHERE 1 = 0".to_owned(),
        DbDriver::Sqlite => format!(
            "SELECT name, sql FROM {}.sqlite_master WHERE type = 'trigger' AND tbl_name = {t} ORDER BY name",
            quote_ident(driver, schema)
        ),
        DbDriver::Postgres => format!(
            "SELECT t.tgname, CASE WHEN t.tgtype & 2 <> 0 THEN 'before' WHEN t.tgtype & 64 <> 0 THEN 'instead of' \
             ELSE 'after' END, concat_ws(' or ', CASE WHEN t.tgtype & 4 <> 0 THEN 'insert' END, \
             CASE WHEN t.tgtype & 16 <> 0 THEN 'update' END, CASE WHEN t.tgtype & 8 <> 0 THEN 'delete' END, \
             CASE WHEN t.tgtype & 32 <> 0 THEN 'truncate' END) \
             FROM pg_trigger t JOIN pg_class c ON c.oid = t.tgrelid JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE NOT t.tgisinternal AND n.nspname = {s} AND c.relname = {t} ORDER BY 1"
        ),
        DbDriver::Mysql => format!(
            "SELECT trigger_name, lower(action_timing), lower(event_manipulation) FROM information_schema.triggers \
             WHERE event_object_schema = {s} AND event_object_table = {t} ORDER BY 1"
        ),
        DbDriver::SqlServer => format!(
            "SELECT t.name, CASE t.is_instead_of_trigger WHEN 1 THEN 'instead of' ELSE 'after' END, \
             STUFF((SELECT ' or ' + lower(te.type_desc) FROM sys.trigger_events te \
             WHERE te.object_id = t.object_id ORDER BY te.type FOR XML PATH('')), 1, 4, '') FROM sys.triggers t \
             WHERE OBJECT_SCHEMA_NAME(t.parent_id) = {s} AND OBJECT_NAME(t.parent_id) = {t} ORDER BY 1"
        ),
        DbDriver::Oracle => format!(
            "SELECT trigger_name, CASE WHEN trigger_type LIKE 'BEFORE%' THEN 'before' \
             WHEN trigger_type LIKE 'INSTEAD%' THEN 'instead of' ELSE 'after' END, \
             lower(replace(triggering_event, ' OR ', ',')) \
             FROM all_triggers WHERE owner = {s} AND table_name = {t} ORDER BY 1"
        ),
    }
}

/// `grantee, grantor, privilege, grantable` rows of `table`'s object privileges, for the
/// engines whose catalog keeps them per table: PostgreSQL's ACL (its implicit owner
/// privileges when `relacl` is null) and MySQL's `TABLE_PRIVILEGES` (no grantor). `None`
/// for the other engines, which then run no query.
pub fn table_grants(driver: DbDriver, schema: &str, table: &str) -> Option<String> {
    let (s, t) = (quote_literal(driver, schema), quote_literal(driver, table));
    match driver {
        DbDriver::Postgres => Some(format!(
            "SELECT CASE WHEN a.grantee = 0 THEN 'PUBLIC' ELSE pg_get_userbyid(a.grantee) END, \
             pg_get_userbyid(a.grantor), a.privilege_type, CASE WHEN a.is_grantable THEN 'YES' ELSE 'NO' END \
             FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace \
             CROSS JOIN LATERAL aclexplode(coalesce(c.relacl, acldefault('r', c.relowner))) a \
             WHERE n.nspname = {s} AND c.relname = {t} ORDER BY 1, 2"
        )),
        DbDriver::Mysql => Some(format!(
            "SELECT grantee, NULL, privilege_type, is_grantable FROM information_schema.table_privileges \
             WHERE table_schema = {s} AND table_name = {t} ORDER BY 1"
        )),
        _ => None,
    }
}

/// Rows: `name, kind (function/procedure), arguments, result` of a schema's routines (none in SQLite).
pub fn routines(driver: DbDriver, schema: &str) -> Option<String> {
    let s = quote_literal(driver, schema);
    match driver {
        DbDriver::Sqlite | DbDriver::Clickhouse | DbDriver::Mongodb | DbDriver::Jdbc => None,
        // Functions of extensions are left out, as in IDEA.
        DbDriver::Postgres => Some(format!(
            "SELECT p.proname, CASE WHEN p.prokind = 'p' THEN 'procedure' ELSE 'function' END, \
             pg_get_function_identity_arguments(p.oid), pg_get_function_result(p.oid) \
             FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
             WHERE n.nspname = {s} AND p.prokind IN ('f', 'p') \
             AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = p.oid AND d.deptype = 'e') ORDER BY 1, 3"
        )),
        DbDriver::Mysql => Some(format!(
            "SELECT r.routine_name, lower(r.routine_type), \
             (SELECT GROUP_CONCAT(CONCAT(p.parameter_name, ' ', p.dtd_identifier) ORDER BY p.ordinal_position \
              SEPARATOR ', ') FROM information_schema.parameters p WHERE p.specific_schema = r.routine_schema \
              AND p.specific_name = r.specific_name AND p.ordinal_position > 0), r.dtd_identifier \
             FROM information_schema.routines r WHERE r.routine_schema = {s} ORDER BY 1"
        )),
        DbDriver::SqlServer => Some(format!(
            "SELECT r.ROUTINE_NAME, lower(r.ROUTINE_TYPE), '', r.DATA_TYPE \
             FROM INFORMATION_SCHEMA.ROUTINES r WHERE r.ROUTINE_SCHEMA = {s} ORDER BY 1"
        )),
        DbDriver::Snowflake => Some(format!(
            "SELECT function_name, 'function', argument_signature, data_type FROM information_schema.functions \
             WHERE function_schema = {s} UNION ALL \
             SELECT procedure_name, 'procedure', argument_signature, data_type FROM information_schema.procedures \
             WHERE procedure_schema = {s} ORDER BY 1, 3"
        )),
        DbDriver::Oracle => Some(format!(
            "SELECT object_name, CASE object_type WHEN 'PROCEDURE' THEN 'procedure' ELSE 'function' END, '', NULL \
             FROM all_objects WHERE owner = {s} AND object_type IN ('PROCEDURE', 'FUNCTION') \
             AND object_name NOT LIKE 'BIN$%' ORDER BY 1"
        )),
    }
}

/// Rows: `name` of a schema's packages (Oracle only; their procedures and functions are not
/// listed separately, as in IDEA).
pub fn packages(driver: DbDriver, schema: &str) -> Option<String> {
    match driver {
        DbDriver::Oracle => Some(format!(
            "SELECT object_name FROM all_objects WHERE owner = {} AND object_type = 'PACKAGE' \
             AND object_name NOT LIKE 'BIN$%' ORDER BY 1",
            quote_literal(driver, schema)
        )),
        _ => None,
    }
}

/// Rows: `name, data type` of a schema's sequences (PostgreSQL, Oracle).
pub fn sequences(driver: DbDriver, schema: &str) -> Option<String> {
    match driver {
        DbDriver::Postgres => Some(format!(
            "SELECT sequence_name, data_type FROM information_schema.sequences WHERE sequence_schema = {} ORDER BY 1",
            quote_literal(driver, schema)
        )),
        DbDriver::Snowflake => Some(format!(
            "SELECT sequence_name, data_type FROM information_schema.sequences WHERE sequence_schema = {} ORDER BY 1",
            quote_literal(driver, schema)
        )),
        // Every sequence is numeric; ALL_SEQUENCES has no data_type column before 18c.
        DbDriver::Oracle => Some(format!(
            "SELECT sequence_name, 'NUMBER' FROM all_sequences WHERE sequence_owner = {} ORDER BY 1",
            quote_literal(driver, schema)
        )),
        _ => None,
    }
}
