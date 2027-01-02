//! Databases, schemas and the objects in them.

use super::DbManager;
use crate::catalog::{CatalogSchema, SourceCatalog};
use crate::conn::{Pool, QueryResult};
use crate::engine::{mongo, snowflake};
use crate::manager::sources::{is_duckdb, split_target};
use crate::model::{
    ColumnInfo, CompletionTable, ConnectedSourceInfo, Databases, DbKeyKind, DbObjectKind, DbPersistence, DbTableKind,
    ForeignKey, IndexInfo, PackageInfo, RoutineInfo, SchemaObjects, SequenceInfo, SessionContext, TableDetails,
    TableGrant, TableInfo, TableSize, TriggerInfo,
};
use crate::source::{DataSource, DbDriver};
use crate::{conn, sql};
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) const MAX_META_ROWS: usize = 100_000;

/// Completion columns of the default schema, which are read without the shared cap.
pub(super) const MAX_SCHEMA_COMPLETION_ROWS: usize = 1_000_000;

/// Rows of catalog query `q`, run again as [`sql::postgres_legacy`] when a PostgreSQL server's
/// catalog lacks a column it reads (openGauss, PostgreSQL 9).
pub(super) async fn catalog_rows(pool: &Pool, q: &str) -> IdeResult<Vec<Vec<Option<String>>>> {
    match pool.rows(q, MAX_META_ROWS).await {
        Err(e) if pool.driver() == DbDriver::Postgres => match sql::postgres_legacy(q) {
            Some(legacy) => pool.rows(&legacy, MAX_META_ROWS).await.map_err(|_| e),
            None => Err(e),
        },
        rows => rows,
    }
}

/// One [`sql::table_properties`] row into `details`.
fn read_table_properties(details: &mut TableDetails, row: Vec<Option<String>>) {
    let mut it = row.into_iter().map(|v| v.filter(|v| !v.is_empty()));
    let mut next = || it.next().flatten();
    details.owner = next();
    details.tablespace = next();
    details.access_method = next();
    details.storage_options = Some(
        next()
            .unwrap_or_default()
            .lines()
            .filter_map(|o| o.split_once('='))
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .collect(),
    );
    details.partitioning = next();
    details.persistence = next().as_deref().and_then(DbPersistence::from_catalog);
    // PostgreSQL's `table_properties` carries the comment as its last column, so reading it here
    // saves the separate query `table_comment` would make on the same `pg_class` row.
    if let Some(comment) = next() {
        // `table_comment` this replaces yielded `NULL` or empty for no comment, so an empty
        // comment must not become `Some("")` — the DDL would emit an empty `COMMENT ON`.
        if !comment.is_empty() {
            details.comment = Some(comment);
        }
    }
    // The rows of a foreign table are stored elsewhere, so PostgreSQL refuses to set these.
    details.foreign_table = next().is_some();
    if details.foreign_table {
        (details.tablespace, details.storage_options, details.persistence) = (None, None, None);
    }
}

pub(super) fn flag(v: &Option<String>) -> bool {
    matches!(v.as_deref(), Some("1" | "t" | "true" | "YES"))
}

/// Groups [`sql::foreign_keys`] rows into keys; a missing ref column (SQLite's
/// implicit primary key reference) takes the referenced table's primary key.
pub(super) fn group_foreign_keys(rows: Vec<Vec<Option<String>>>, tables: &[CompletionTable]) -> Vec<ForeignKey> {
    let mut out: Vec<(String, ForeignKey)> = Vec::new();
    for r in rows {
        let mut it = r.into_iter();
        let mut next = || it.next().flatten();
        let (Some(schema), Some(table), Some(constraint), Some(column), ref_schema, Some(ref_table), ref_column) =
            (next(), next(), next(), next(), next(), next(), next())
        else {
            continue;
        };
        let ref_schema = ref_schema.unwrap_or_else(|| schema.clone());
        let same = |(c, k): &(String, ForeignKey)| *c == constraint && k.schema == schema && k.table == table;
        if !out.last().is_some_and(same) {
            out.push((
                constraint.clone(),
                ForeignKey { schema, table, columns: Vec::new(), ref_schema, ref_table, ref_columns: Vec::new() },
            ));
        }
        let key = &mut out.last_mut().expect("pushed above").1;
        key.columns.push(column);
        key.ref_columns.extend(ref_column);
    }
    out.into_iter()
        .filter_map(|(_, mut k)| {
            if k.ref_columns.is_empty() {
                let Some(target) = tables.iter().find(|t| t.schema == k.ref_schema && t.name == k.ref_table) else {
                    // Resolved by the caller (or dropped) when there is no table list.
                    return tables.is_empty().then_some(k);
                };
                k.ref_columns = target.columns.iter().filter(|c| c.primary_key).map(|c| c.name.clone()).collect();
            }
            (k.ref_columns.len() == k.columns.len()).then_some(k)
        })
        .collect()
}

async fn duckdb_catalog(pool: &Pool, database: &str) -> IdeResult<Vec<CatalogSchema>> {
    // List empty schemas too and put all schema names before the bounded table rows.
    const MAX_CATALOG_ROWS: usize = 20_000;
    let name = sql::quote_literal(DbDriver::Jdbc, database);
    let query = format!(
        "SELECT schema_name AS schema, NULL::VARCHAR AS name, NULL::VARCHAR AS kind, NULL::VARCHAR AS comment \
         FROM system.main.duckdb_schemas() WHERE database_name = {name} \
         UNION ALL \
         SELECT table_schema, table_name, lower(table_type), table_comment \
         FROM system.information_schema.tables WHERE table_catalog = {name} \
         ORDER BY name NULLS FIRST, schema LIMIT {MAX_CATALOG_ROWS}"
    );
    let mut schemas = BTreeMap::<String, Vec<TableInfo>>::new();
    for row in pool.rows(&query, MAX_CATALOG_ROWS).await? {
        let mut values = row.into_iter();
        let Some(Some(schema)) = values.next() else { continue };
        let tables = schemas.entry(schema).or_default();
        if let Some(Some(name)) = values.next() {
            tables.push(TableInfo {
                name,
                kind: DbTableKind::from_catalog(values.next().flatten().as_deref()),
                comment: values.next().flatten().filter(|comment| !comment.is_empty()),
                parent: None,
            });
        }
    }
    Ok(schemas.into_iter().map(|(name, tables)| CatalogSchema { name, tables }).collect())
}

impl DbManager {
    /// Creates a database on the server of data source `id` by running `statement` on the data
    /// source's own database, after closing the IDE's connections to `template`, the database
    /// the server copies (PostgreSQL and SQL Server refuse to copy one that has sessions).
    pub async fn create_database(&self, id: &str, template: &str, statement: &str) -> IdeResult<()> {
        let id = split_target(id).0;
        if self.source(id)?.read_only {
            return Err(IdeError::new(ErrorKind::PermissionDenied, "the data source is read-only"));
        }
        self.disconnect(&format!("{id}:{template}")).await;
        self.pool(id).await?.execute(statement, 0, &CancellationToken::new()).await?;
        self.remember_statement(id, statement);
        Ok(())
    }

    /// Drops `database` of the server of data source `id` by running `statement` on the data
    /// source's own database, after closing the IDE's connections to `database`.
    /// Refuses the database the data source connects to and read-only data sources.
    pub async fn drop_database(&self, id: &str, database: &str, statement: &str) -> IdeResult<()> {
        let id = split_target(id).0;
        if self.source(id)?.read_only {
            return Err(IdeError::new(ErrorKind::PermissionDenied, "the data source is read-only"));
        }
        if self.databases(id).await?.current == database {
            return Err(IdeError::invalid(format!("the data source connects to {database}; it cannot drop it")));
        }
        self.disconnect(&format!("{id}:{database}")).await;
        self.pool(id).await?.execute(statement, 0, &CancellationToken::new()).await?;
        self.remember_statement(id, statement);
        Ok(())
    }

    /// What databases this data source can see, including DuckDB's live attachments.
    pub async fn databases(&self, id: &str) -> IdeResult<Databases> {
        let id = split_target(id).0;
        let source = self.source(id)?;
        let introspection = &source.introspection;
        let system = introspection.show_system;
        let pool = self.pool(id).await?;
        if let Pool::Jdbc(p) = &*pool
            && is_duckdb(&source)
        {
            let mut current = String::new();
            let mut names = Vec::new();
            for mut row in p.metadata(&["catalogs"]).await? {
                if let [Some(name), active] = row.as_mut_slice() {
                    if active.as_deref() == Some("1") {
                        current = name.clone();
                        names.insert(0, std::mem::take(name));
                    } else if system || name != "system" {
                        names.push(std::mem::take(name));
                    }
                }
            }
            return Ok(Databases { current, names });
        }
        if pool.driver() == DbDriver::SqlServer {
            let first =
                |rows: Vec<Vec<Option<String>>>| rows.into_iter().filter_map(|r| r.into_iter().next().flatten());
            let current = first(pool.rows("SELECT DB_NAME()", 1).await?).next().unwrap_or_default();
            let names = first(pool.rows(sql::sqlserver_databases(), MAX_META_ROWS).await?).collect();
            return Ok(Databases { current, names });
        }
        if pool.driver() == DbDriver::Snowflake {
            let current = pool
                .rows("SELECT CURRENT_DATABASE()", 1)
                .await?
                .into_iter()
                .next()
                .and_then(|r| r.into_iter().next().flatten())
                .unwrap_or_default();
            // `SHOW` needs no running warehouse and lists what the role may see. Columns: created_on, name…
            let names = pool
                .rows("SHOW TERSE DATABASES", MAX_META_ROWS)
                .await?
                .into_iter()
                .filter_map(|r| r.into_iter().nth(1).flatten())
                .collect();
            return Ok(Databases { current, names });
        }
        if pool.driver() != DbDriver::Postgres {
            return Err(IdeError::invalid("this data source does not list databases"));
        }
        let first = |rows: Vec<Vec<Option<String>>>| rows.into_iter().filter_map(|r| r.into_iter().next().flatten());
        let current = first(pool.rows("SELECT current_database()", 1).await?).next().unwrap_or_default();
        let rows = pool.rows(sql::databases(introspection.show_templates), MAX_META_ROWS).await?;
        let mut names: Vec<String> =
            first(rows).filter(|n| system || *n == current || !sql::INTERNAL_DATABASES.contains(&n.as_str())).collect();
        if !names.contains(&current) {
            names.insert(0, current.clone());
        }
        Ok(Databases { current, names })
    }

    /// The schemas of `database` with their tables and views for qualified SQL completion.
    /// Snowflake's result is also saved ([`DbManager::saved_catalog`]) for the next run.
    pub async fn database_catalog(&self, id: &str, database: &str) -> IdeResult<Vec<CatalogSchema>> {
        let id = split_target(id).0;
        let pool = self.pool(id).await?;
        let schemas = match &*pool {
            Pool::Jdbc(_) if is_duckdb(&self.source(id)?) => return duckdb_catalog(&pool, database).await,
            Pool::Snowflake(p) => snowflake::meta::catalog(p, database).await?,
            _ => return Err(IdeError::invalid("this data source does not list other databases")),
        };
        if let Err(e) = self.catalogs.put(id, database, schemas.clone()).await {
            // Completion still has it for this run.
            tracing::warn!("could not save the catalog of {database}: {}", e.message);
        }
        Ok(schemas)
    }

    /// What earlier introspection of data source `id` saved (`None`: never introspected).
    /// Read from disk: the data source is not connected to.
    pub async fn saved_catalog(&self, id: &str) -> IdeResult<Option<SourceCatalog>> {
        self.catalogs.load(split_target(id).0).await
    }

    /// Drops the saved databases of data source `id` that are not in `databases` any more.
    pub async fn retain_catalog(&self, id: &str, databases: Vec<String>) -> IdeResult<()> {
        self.catalogs.retain(split_target(id).0, databases).await
    }

    /// The warehouse and role of the session of data source `id` (Snowflake), and its choices.
    pub async fn session_context(&self, id: &str) -> IdeResult<SessionContext> {
        match &*self.pool(id).await? {
            Pool::Snowflake(p) => snowflake::meta::session(p).await,
            _ => Err(IdeError::invalid("this data source has no warehouse or role")),
        }
    }

    /// Lists non-secret metadata for every currently connected source target on this project/window.
    /// Never allocates a pool, connects a source, or reads credentials.
    pub fn connected_sources(&self) -> Vec<ConnectedSourceInfo> {
        let connected = self.connected();
        if connected.is_empty() {
            return Vec::new();
        }
        let sources: std::collections::HashMap<String, DataSource> =
            self.sources().unwrap_or_default().into_iter().map(|s| (s.id.clone(), s)).collect();
        let mut out: Vec<ConnectedSourceInfo> = connected
            .into_iter()
            .filter_map(|source_id| {
                let (base_id, db_suffix) = split_target(&source_id);
                let source = sources.get(base_id)?.resolved().ok()?;
                let database =
                    db_suffix.map(str::to_owned).or_else(|| (!source.database.is_empty()).then_some(source.database));
                Some(ConnectedSourceInfo { source_id, name: source.name, driver: source.driver, database })
            })
            .collect();
        out.sort_by(|a, b| a.source_id.cmp(&b.source_id));
        out
    }

    /// Every schema (the Schemas tab picks the ones the tree shows); system schemas
    /// only with [`DbIntrospection::show_system`].
    pub async fn schemas(&self, id: &str) -> IdeResult<Vec<String>> {
        let system = self.source(id)?.introspection.show_system;
        let pool = self.pool(id).await?;
        Self::schemas_on(&pool, system).await
    }

    /// Read schemas using an existing connection only. Never opens a connection or prompts for credentials.
    pub async fn connected_schemas(&self, id: &str) -> IdeResult<Vec<String>> {
        let system = self.source(id)?.introspection.show_system;
        let pool = self.connected_pool(id)?;
        Self::schemas_on(&pool, system).await
    }

    pub(super) async fn schemas_on(pool: &Pool, system: bool) -> IdeResult<Vec<String>> {
        if let Pool::Snowflake(p) = pool {
            return snowflake::meta::schemas(p, system).await;
        }
        if let Pool::Mongo(p) = pool {
            return Box::pin(mongo::meta::databases(p, system)).await;
        }
        let rows = match pool {
            Pool::Jdbc(p) => p.metadata(&["schemas"]).await?,
            _ => pool.rows(sql::schemas(pool.driver(), system)?, MAX_META_ROWS).await?,
        };
        Ok(rows.into_iter().filter_map(|r| r.into_iter().next().flatten()).collect())
    }

    /// Reads size statistics only on an already-connected source.
    pub async fn connected_table_sizes(&self, id: &str, schema: &str) -> IdeResult<Vec<TableSize>> {
        let pool = self.connected_pool(id)?;
        let driver = pool.driver();
        let Some(query) = sql::table_sizes(driver, schema) else { return Ok(Vec::new()) };
        Ok(pool
            .rows(&query, MAX_META_ROWS)
            .await?
            .into_iter()
            .filter_map(|row| TableSize::from_row(driver, row))
            .collect())
    }

    pub async fn tables(&self, id: &str, schema: &str) -> IdeResult<Vec<TableInfo>> {
        let pool = self.pool(id).await?;
        Self::tables_on(&pool, schema).await
    }

    /// Read tables using an existing connection only. Never opens a connection or prompts for credentials.
    pub async fn connected_tables(&self, id: &str, schema: &str) -> IdeResult<Vec<TableInfo>> {
        let pool = self.connected_pool(id)?;
        Self::tables_on(&pool, schema).await
    }

    async fn tables_on(pool: &Pool, schema: &str) -> IdeResult<Vec<TableInfo>> {
        if let Pool::Snowflake(p) = pool {
            return snowflake::meta::tables(p, schema).await;
        }
        if let Pool::Mongo(p) = pool {
            return Box::pin(mongo::meta::collections(p, schema)).await;
        }
        let rows = match pool {
            Pool::Jdbc(p) => p.metadata(&["tables", schema]).await?,
            _ => pool.rows(&sql::tables(pool.driver(), schema)?, MAX_META_ROWS).await?,
        };
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let mut it = r.into_iter();
                let name = it.next().flatten()?;
                Some(TableInfo {
                    name,
                    kind: DbTableKind::from_catalog(it.next().flatten().as_deref()),
                    comment: it.next().flatten().filter(|comment| !comment.is_empty()),
                    parent: it.next().flatten().filter(|parent| !parent.is_empty()),
                })
            })
            .collect())
    }

    /// Executes a SQL statement using an existing connection only (used by extension hosts).
    /// Respects read-only connections and never opens a disconnected source or prompts for credentials.
    pub async fn connected_execute(
        &self,
        id: &str,
        statement: &str,
        max_rows: usize,
        cancel: &CancellationToken,
    ) -> IdeResult<QueryResult> {
        let pool = self.connected_pool(id)?;
        if pool.transaction_read_only() {
            conn::validate_pg_read_only(statement).map_err(IdeError::invalid)?;
        }
        if !conn::cursor_statement(statement) {
            self.cursors.release_target(id);
        }
        pool.execute_from(statement, 0, max_rows, cancel).await
    }

    pub(super) async fn duckdb_catalog_pool(&self, id: &str) -> IdeResult<Arc<Pool>> {
        let source = self.source(id)?;
        if id != source.id || source.driver != DbDriver::Jdbc || source.vendor != "duckdb" {
            return Err(IdeError::invalid("Catalog browsing requires a DuckDB data source"));
        }
        self.pool(id).await
    }

    pub async fn catalog_table_details(
        &self,
        id: &str,
        catalog: &str,
        schema: &str,
        table: &str,
    ) -> IdeResult<TableDetails> {
        let pool = self.duckdb_catalog_pool(id).await?;
        Box::pin(Self::table_details_on(&pool, Some(catalog), schema, table)).await
    }

    /// Read metadata using an existing connection only. A concurrent disconnect must not
    /// cause a read-only extension request to reopen a source or prompt for credentials.
    pub async fn connected_table_details(
        &self,
        id: &str,
        catalog: Option<&str>,
        schema: &str,
        table: &str,
    ) -> IdeResult<TableDetails> {
        if catalog.is_some() {
            let source = self.source(id)?;
            if id != source.id || source.driver != DbDriver::Jdbc || source.vendor != "duckdb" {
                return Err(IdeError::invalid("Catalog browsing requires a DuckDB data source"));
            }
        }
        let pool = self.connected_pool(id)?;
        Box::pin(Self::table_details_on(&pool, catalog, schema, table)).await
    }

    pub async fn table_details(&self, id: &str, schema: &str, table: &str) -> IdeResult<TableDetails> {
        let pool = self.pool(id).await?;
        Box::pin(Self::table_details_on(&pool, None, schema, table)).await
    }

    pub(crate) async fn table_details_on(
        pool: &Pool,
        catalog: Option<&str>,
        schema: &str,
        table: &str,
    ) -> IdeResult<TableDetails> {
        if let Pool::Snowflake(p) = pool {
            return snowflake::meta::table_details(p, schema, table).await;
        }
        if let Pool::Mongo(p) = pool {
            return Box::pin(mongo::meta::details(p, schema, table)).await;
        }
        let driver = pool.driver();
        let rows = match pool {
            Pool::Jdbc(p) => match catalog {
                Some(catalog) => p.metadata(&["columns", schema, table, catalog]).await?,
                None => p.metadata(&["columns", schema, table]).await?,
            },
            _ => pool.rows(&sql::columns(driver, schema, table)?, MAX_META_ROWS).await?,
        };
        let columns = rows
            .into_iter()
            .filter_map(|r| {
                let mut it = r.into_iter();
                let name = it.next().flatten()?;
                let data_type = it.next().flatten().unwrap_or_default();
                let nullable = flag(&it.next().flatten());
                let default = it.next().flatten();
                let primary_key = flag(&it.next().flatten());
                let comment = it.next().flatten().filter(|c| !c.is_empty());
                let default_constraint = it.next().flatten();
                Some(ColumnInfo { name, data_type, nullable, default, primary_key, comment, default_constraint })
            })
            .collect();
        if driver == DbDriver::Jdbc {
            return Ok(TableDetails { columns, ..Default::default() });
        }
        // Everything below describes the same table and none of it feeds the next, so it goes
        // out together. Serialised, this is four round trips on the path that opens a table
        // (`table_page_on` calls this for the primary key), which is what makes opening a table
        // feel slow on a remote server. Five queries against a pool of four (`conn.rs`'s `MAX`),
        // so one waits — still one round trip rather than five.
        type Rows = Vec<Vec<Option<String>>>;
        let keys = !matches!(driver, DbDriver::Clickhouse | DbDriver::Snowflake);
        let (index_q, fk_q, trigger_q) = (
            sql::indexes(driver, schema, table)?,
            sql::table_foreign_keys(driver, schema, table)?,
            sql::triggers(driver, schema, table)?,
        );
        let (index_rows, fk_rows, trigger_rows, comment_rows, property_rows) = futures::join!(
            pool.rows(&index_q, MAX_META_ROWS),
            async {
                if !keys {
                    return Ok::<Rows, IdeError>(Vec::new());
                }
                match pool.rows(&fk_q, MAX_META_ROWS).await {
                    Ok(rows) => Ok(rows),
                    Err(e) => {
                        tracing::warn!("foreign keys: {}", e.message);
                        Ok(Vec::new())
                    }
                }
            },
            async {
                if !keys {
                    return Ok::<Rows, IdeError>(Vec::new());
                }
                match pool.rows(&trigger_q, MAX_META_ROWS).await {
                    Ok(rows) => Ok(rows),
                    Err(e) => {
                        tracing::warn!("triggers: {}", e.message);
                        Ok(Vec::new())
                    }
                }
            },
            async {
                // PostgreSQL reads it with the properties above; the engines without a
                // `table_properties` query ask for it here.
                match sql::table_comment(driver, schema, table) {
                    Some(q) if sql::table_properties(driver, schema, table).is_none() => pool.rows(&q, 1).await,
                    _ => Ok::<Rows, IdeError>(Vec::new()),
                }
            },
            async {
                match sql::table_properties(driver, schema, table) {
                    Some(q) => catalog_rows(pool, &q).await,
                    None => Ok::<Rows, IdeError>(Vec::new()),
                }
            },
        );
        let mut indexes: Vec<IndexInfo> = Vec::new();
        for r in index_rows? {
            let mut it = r.into_iter();
            let (Some(name), unique, Some(col)) = (it.next().flatten(), it.next().flatten(), it.next().flatten())
            else {
                continue;
            };
            match indexes.last_mut() {
                Some(last) if last.name == name => last.columns.push(col),
                _ => indexes.push(IndexInfo {
                    name,
                    unique: flag(&unique),
                    columns: vec![col],
                    key: DbKeyKind::from_catalog(it.next().flatten().as_deref()),
                }),
            }
        }
        let fk_rows = fk_rows?;
        let mut foreign_keys = group_foreign_keys(fk_rows, &[]);
        // SQLite keys that reference the primary key implicitly: look it up.
        for k in foreign_keys.iter_mut().filter(|k| k.ref_columns.is_empty()) {
            k.ref_columns = pool
                .rows(&sql::columns(driver, &k.ref_schema, &k.ref_table)?, MAX_META_ROWS)
                .await?
                .into_iter()
                .filter(|r| flag(&r.get(4).cloned().flatten()))
                .filter_map(|r| r.into_iter().next().flatten())
                .collect();
        }
        foreign_keys.retain(|k| k.columns.len() == k.ref_columns.len());
        let triggers = trigger_rows?
            .into_iter()
            .filter_map(|r| {
                let mut it = r.into_iter();
                let name = it.next().flatten()?;
                let (timing, events) = if driver == DbDriver::Sqlite {
                    sql::sqlite_trigger_event(&it.next().flatten().unwrap_or_default())
                } else {
                    (it.next().flatten().unwrap_or_default(), it.next().flatten().unwrap_or_default())
                };
                Some(TriggerInfo { name, timing, events })
            })
            .collect();
        let comment = comment_rows.map_or_else(
            |e| {
                tracing::warn!("table comment: {}", e.message);
                None
            },
            |rows| rows.into_iter().next().and_then(|r| r.into_iter().next().flatten()).filter(|c| !c.is_empty()),
        );
        let mut details = TableDetails { comment, columns, indexes, foreign_keys, triggers, ..Default::default() };
        match property_rows {
            Ok(rows) => {
                if let Some(row) = rows.into_iter().next() {
                    read_table_properties(&mut details, row);
                }
            }
            Err(e) => tracing::warn!("table properties: {}", e.message),
        }
        Ok(details)
    }

    /// The object privileges granted on `table`; empty, without a query, on the engines
    /// [`sql::table_grants`] doesn't cover.
    pub async fn table_grants(&self, id: &str, schema: &str, table: &str) -> IdeResult<Vec<TableGrant>> {
        let pool = self.pool(id).await?;
        let Some(q) = sql::table_grants(pool.driver(), schema, table) else {
            return Ok(Vec::new());
        };
        Ok(pool
            .rows(&q, MAX_META_ROWS)
            .await?
            .into_iter()
            .filter_map(|r| {
                let mut it = r.into_iter();
                let grantee = it.next().flatten()?;
                let grantor = it.next().flatten().filter(|g| !g.is_empty());
                let privilege = it.next().flatten()?.to_ascii_uppercase();
                let grantable = flag(&it.next().flatten());
                Some(TableGrant { grantee, grantor, privilege, grantable })
            })
            .collect())
    }

    /// The routines and sequences of `schema`.
    pub async fn schema_objects(&self, id: &str, schema: &str) -> IdeResult<SchemaObjects> {
        let pool = self.pool(id).await?;
        if let Pool::Snowflake(p) = &*pool {
            return snowflake::meta::schema_objects(p, schema).await;
        }
        if let Pool::Mongo(_) = &*pool {
            return Ok(SchemaObjects::default());
        }
        let driver = pool.driver();
        let mut out = SchemaObjects::default();
        if let Some(q) = sql::routines(driver, schema) {
            out.routines = catalog_rows(&pool, &q)
                .await?
                .into_iter()
                .filter_map(|r| {
                    let mut it = r.into_iter();
                    let name = it.next().flatten()?;
                    let kind = if it.next().flatten().as_deref() == Some("procedure") {
                        DbObjectKind::Procedure
                    } else {
                        DbObjectKind::Function
                    };
                    let arguments = it.next().flatten().unwrap_or_default();
                    let returns = it.next().flatten().filter(|r| !r.is_empty() && kind == DbObjectKind::Function);
                    Some(RoutineInfo { name, kind, arguments, returns })
                })
                .collect();
        }
        if let Some(q) = sql::packages(driver, schema) {
            out.packages = pool
                .rows(&q, MAX_META_ROWS)
                .await?
                .into_iter()
                .filter_map(|r| Some(PackageInfo { name: r.into_iter().next().flatten()? }))
                .collect();
        }
        if let Some(q) = sql::sequences(driver, schema) {
            out.sequences = pool
                .rows(&q, MAX_META_ROWS)
                .await?
                .into_iter()
                .filter_map(|r| {
                    let mut it = r.into_iter();
                    Some(SequenceInfo {
                        name: it.next().flatten()?,
                        data_type: it.next().flatten().unwrap_or_default(),
                    })
                })
                .collect();
        }
        Ok(out)
    }

    /// The definition of a routine (every overload), package (spec and body), trigger or sequence.
    pub async fn object_ddl(&self, id: &str, schema: &str, kind: DbObjectKind, name: &str) -> IdeResult<String> {
        let pool = self.pool(id).await?;
        if let Pool::Snowflake(p) = &*pool {
            let defs = snowflake::meta::object_ddl(p, schema, kind, name).await?;
            if defs.is_empty() {
                return Err(IdeError::not_found(format!("{schema}.{name}")));
            }
            let defs: Vec<String> = defs.iter().map(|d| format!("{};\n", d.trim_end().trim_end_matches(';'))).collect();
            return Ok(defs.join("\n"));
        }
        if kind == DbObjectKind::Package {
            let mut defs: Vec<String> = Vec::new();
            for body in [false, true] {
                let Some(q) = sql::package_ddl(pool.driver(), schema, name, body) else { continue };
                match pool.rows(&q, MAX_META_ROWS).await {
                    Ok(rows) => defs.extend(rows.into_iter().filter_map(|r| r.into_iter().next().flatten())),
                    // A spec-only package has no body: the spec alone still opens.
                    Err(e) if body => tracing::warn!("package body {schema}.{name}: {}", e.message),
                    Err(e) => return Err(e),
                }
            }
            if defs.is_empty() {
                return Err(IdeError::not_found(format!("{schema}.{name}")));
            }
            return Ok(defs
                .iter()
                .map(|d| format!("{};\n", d.trim_end().trim_end_matches(';')))
                .collect::<Vec<_>>()
                .join("\n"));
        }
        let (q, column) = sql::object_ddl(pool.driver(), schema, kind, name)
            .ok_or_else(|| IdeError::invalid(format!("no {kind:?} objects in this database")))?;
        let defs: Vec<String> = pool
            .rows(&q, MAX_META_ROWS)
            .await?
            .into_iter()
            .filter_map(|r| r.into_iter().nth(column).flatten())
            .map(|d| format!("{};\n", d.trim_end().trim_end_matches(';')))
            .collect();
        if defs.is_empty() {
            return Err(IdeError::not_found(format!("{schema}.{name}")));
        }
        Ok(defs.join("\n"))
    }
}
