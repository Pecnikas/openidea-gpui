//! Pages of a table, and edits to them.

use super::{DbManager, cancellable};
use crate::conn::{Held, Pool, ResultColumn};
use crate::engine::mongo;
use crate::manager::schema::MAX_META_ROWS;
use crate::model::{TableDetails, TablePage};
use crate::source::DbDriver;
use crate::sql::{CellValue, DbRowEdit, SortKey};
use crate::{conn, sql};
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult};

impl DbManager {
    #[allow(clippy::too_many_arguments)]
    pub async fn table_page(
        &self,
        id: &str,
        schema: &str,
        table: &str,
        filter: Option<&str>,
        sort: &[SortKey],
        offset: u64,
        limit: u64,
        cancel: &CancellationToken,
    ) -> IdeResult<TablePage> {
        let pool = self.pool(id).await?;
        Box::pin(Self::table_page_on(&pool, None, schema, table, filter, sort, offset, limit, cancel)).await
    }

    /// Reads one chunk of an All-rows table view from one cursor snapshot. Later
    /// chunks continue the same stream instead of re-running LIMIT/OFFSET.
    #[allow(clippy::too_many_arguments)]
    pub async fn table_cursor_page(
        &self,
        id: &str,
        schema: &str,
        table: &str,
        filter: Option<&str>,
        sort: &[SortKey],
        offset: u64,
        limit: u64,
        cancel: &CancellationToken,
        load: Option<&str>,
    ) -> IdeResult<TablePage> {
        let connection = self.connection_cancellable(id, cancel).await?;
        let pool = connection.pool;
        if !pool.keeps_cursors() {
            return Err(IdeError::invalid("All rows is only available for SQLite, PostgreSQL and MySQL tables."));
        }
        // Metadata belongs to the first chunk; later chunks reuse the page already shown.
        let details = if offset == 0 {
            Box::pin(Self::table_details_on(&pool, None, schema, table)).await?
        } else {
            TableDetails::default()
        };
        let qualified = sql::qualified(pool.driver(), schema, table);
        let sql = sql::table_select(&qualified, filter, sort, |name| sql::quote_ident(pool.driver(), name));
        if pool.driver() == DbDriver::Mysql {
            crate::sql::split::mysql_guard(&sql)?;
        }
        let key = crate::conn::cursor::Key::new(id, &sql, Some(schema)).with_load(load);
        let started = std::time::Instant::now();
        let offset = offset as usize;
        let limit = limit as usize;
        let page = match self.cursors.resume(&key, offset, limit, cancel, false).await {
            Some(page) => page,
            None => {
                if offset > 0 {
                    return Err(IdeError::invalid(
                        "This All-rows table view is no longer open. Reload the page to start again.",
                    ));
                }
                let mut held = cancellable(cancel, Held::acquire(&pool)).await?;
                held.apply_context(Some(schema)).await?;
                self.cursors.start(held, pool.clone(), key, offset, limit, cancel).await
            }
        };
        let mut result = page.map(|fetched| conn::query_result(&sql, fetched, started))?;
        if result.columns.is_empty() {
            result.columns = details
                .columns
                .iter()
                .map(|c| ResultColumn { name: c.name.clone(), type_name: c.data_type.clone() })
                .collect();
        }
        Ok(TablePage { result, details, offset: offset as f64 })
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn catalog_table_page(
        &self,
        id: &str,
        catalog: &str,
        schema: &str,
        table: &str,
        filter: Option<&str>,
        sort: &[SortKey],
        offset: u64,
        limit: u64,
        cancel: &CancellationToken,
    ) -> IdeResult<TablePage> {
        let pool = self.duckdb_catalog_pool(id).await?;
        Box::pin(Self::table_page_on(&pool, Some(catalog), schema, table, filter, sort, offset, limit, cancel)).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn table_page_on(
        pool: &Pool,
        catalog: Option<&str>,
        schema: &str,
        table: &str,
        filter: Option<&str>,
        sort: &[SortKey],
        offset: u64,
        limit: u64,
        cancel: &CancellationToken,
    ) -> IdeResult<TablePage> {
        if let Pool::Mongo(_) = pool {
            return Err(mongo::unsupported());
        }
        let details = Box::pin(Self::table_details_on(pool, catalog, schema, table)).await?;
        let mut result = if let Pool::Jdbc(p) = pool {
            let q = &p.identifier_quote;
            let names =
                catalog.into_iter().chain((catalog.is_some() || !schema.is_empty()).then_some(schema)).chain([table]);
            if q.is_empty()
                && names
                    .clone()
                    .chain(sort.iter().map(|k| k.column.as_str()))
                    .any(|name| !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'))
            {
                return Err(IdeError::invalid("This JDBC driver cannot quote the selected identifier"));
            }
            let quote = |s: &str| format!("{q}{}{q}", s.replace(q, &format!("{q}{q}")));
            let name = names.map(quote).collect::<Vec<_>>().join(".");
            let sql = sql::table_select(&name, filter, sort, quote);
            p.page(&sql, offset, limit, cancel).await?
        } else {
            let sql = sql::table_page(pool.driver(), schema, table, filter, sort, offset, limit);
            pool.execute(&sql, limit as usize, cancel).await?
        };
        if result.columns.is_empty() {
            result.columns = details
                .columns
                .iter()
                .map(|c| ResultColumn { name: c.name.clone(), type_name: c.data_type.clone() })
                .collect();
        }
        Ok(TablePage { result, details, offset: offset as f64 })
    }

    /// Applies the table editor's pending changes in one transaction.
    pub async fn apply_edits(&self, id: &str, schema: &str, table: &str, edits: &[DbRowEdit]) -> IdeResult<u64> {
        let source = self.source(id)?;
        if source.read_only {
            return Err(IdeError::new(ErrorKind::PermissionDenied, "the data source is read-only"));
        }
        if source.driver == DbDriver::Clickhouse {
            return Err(IdeError::invalid("ClickHouse table editing is unsupported"));
        }
        if source.driver == DbDriver::Mongodb {
            return Err(mongo::unsupported());
        }
        let pool = self.pool(id).await?;
        let driver = pool.driver();
        let binary = binary_columns(&pool, driver, schema, table, edits).await?;
        let statements = edits
            .iter()
            .map(|e| {
                let sql = sql::edit_statement(driver, schema, table, e, &binary).map_err(IdeError::invalid)?;
                Ok((sql, !matches!(e, DbRowEdit::Insert { .. })))
            })
            .collect::<IdeResult<Vec<_>>>()?;
        pool.transaction(&statements).await
    }
}

/// The columns of `table` whose bytes the grid shows as `0x…` hex, looked up only when an edit
/// carries such a value.
async fn binary_columns(
    pool: &Pool,
    driver: DbDriver,
    schema: &str,
    table: &str,
    edits: &[DbRowEdit],
) -> IdeResult<Vec<String>> {
    let hex =
        |c: &CellValue| c.value.as_deref().is_some_and(|v| v.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("0x")));
    let carries_hex = edits.iter().any(|edit| match edit {
        DbRowEdit::Update { key, values } => key.iter().chain(values).any(hex),
        DbRowEdit::Insert { values: cells } | DbRowEdit::Delete { key: cells } => cells.iter().any(hex),
    });
    // The dialects `sql::binary_column` knows binary types of.
    if !carries_hex || !matches!(driver, DbDriver::Sqlite | DbDriver::Mysql | DbDriver::SqlServer) {
        return Ok(Vec::new());
    }
    let rows = pool.rows(&sql::columns(driver, schema, table)?, MAX_META_ROWS).await?;
    Ok(rows
        .into_iter()
        .filter_map(|r| {
            let mut it = r.into_iter();
            let name = it.next().flatten()?;
            it.next().flatten().is_some_and(|t| sql::binary_column(driver, &t)).then_some(name)
        })
        .collect())
}
