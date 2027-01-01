//! A connection held for one statement or one console.

use super::{Context, Pool};
use crate::conn::cells::Cells;
use crate::conn::errors::db_err;
use crate::conn::fetch::{Fetched, backend_id, fetch};
use crate::conn::mssql::{MssqlConnectionManager, mssql_command, mssql_err, mssql_fetch, mssql_pool_err};
use crate::conn::postgres::PgReadOnly;
use crate::conn::result::{QueryResult, ResultColumn, query_result};
use crate::conn::server_pool::{MysqlManager, PgManager};
use crate::source::DbDriver;
use bb8::ManageConnection;

use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult};
use sqlx::pool::PoolConnection;
use sqlx::{Column, Connection, Executor, SqlSafeStr, Sqlite, TypeInfo};
use std::time::{Duration, Instant};

// Session control, scripts and PostgreSQL set_config can invalidate the tracked context.
pub(super) fn context_may_change(sql: &str) -> bool {
    let text = sql.trim().trim_end_matches(';');
    text.contains(';')
        || text.to_ascii_lowercase().contains("set_config")
        || !text.split_whitespace().next().is_some_and(|s| {
            matches!(
                s.to_ascii_uppercase().as_str(),
                "SELECT" | "INSERT" | "UPDATE" | "DELETE" | "CREATE" | "DROP" | "TRUNCATE" | "SHOW" | "EXPLAIN"
            )
        })
}

pub(super) fn looks_like_query(sql: &str) -> bool {
    let first = sql
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("--"))
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or("")
        .to_ascii_uppercase();
    matches!(
        first.as_str(),
        "SELECT" | "WITH" | "VALUES" | "TABLE" | "SHOW" | "PRAGMA" | "EXPLAIN" | "DESCRIBE" | "DESC"
    )
}

/// PostgreSQL, MySQL and SQL Server keep unread result bytes on the connection. Returning that
/// connection to the pool makes the next borrower drain or flush the previous stream.
pub(super) fn discards_undrained(driver: DbDriver) -> bool {
    matches!(driver, DbDriver::Postgres | DbDriver::Mysql | DbDriver::SqlServer)
}

/// A connection of a pool, or one opened beside it that closes when dropped.
pub enum Lease<M: ManageConnection> {
    Pooled(bb8::PooledConnection<'static, M>),
    Own(M::Connection),
}

impl<M: ManageConnection> std::ops::Deref for Lease<M> {
    type Target = M::Connection;
    fn deref(&self) -> &Self::Target {
        match self {
            Lease::Pooled(c) => c,
            Lease::Own(c) => c,
        }
    }
}

impl<M: ManageConnection> std::ops::DerefMut for Lease<M> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match self {
            Lease::Pooled(c) => c,
            Lease::Own(c) => c,
        }
    }
}

/// A connection taken out of a pool: for one statement, or held by a console
/// across statements (its manual transaction or its session).
pub enum Held {
    Sqlite(PoolConnection<Sqlite>),
    Postgres(Box<Lease<PgManager>>),
    Mysql(Box<Lease<MysqlManager>>),
    SqlServer(Box<Lease<MssqlConnectionManager>>),
    Clickhouse(crate::engine::clickhouse::ClickhousePool),
    Oracle(Box<crate::engine::oracle::OracleConnection>),
    /// The shared session, and the schema this holder's statements run in.
    Snowflake(crate::engine::snowflake::SnowflakePool, Option<String>),
}

impl Held {
    pub async fn acquire(pool: &Pool) -> IdeResult<Self> {
        Ok(match pool {
            Pool::Jdbc(_) => return Err(IdeError::invalid("Custom JDBC manual transactions are unsupported")),
            Pool::Mongo(_) => return Err(crate::engine::mongo::unsupported()),
            Pool::Sqlite(p) => Held::Sqlite(p.acquire().await.map_err(db_err)?),
            Pool::Postgres(p) => Held::Postgres(Box::new(Lease::Pooled(p.get().await?))),
            Pool::Mysql(p) => Held::Mysql(Box::new(Lease::Pooled(p.get().await?))),
            Pool::SqlServer(p) => {
                Held::SqlServer(Box::new(Lease::Pooled(p.get_owned().await.map_err(mssql_pool_err)?)))
            }
            Pool::Clickhouse(p) => {
                if p.is_closed() {
                    return Err(IdeError::new(ErrorKind::Io, "ClickHouse connection is closed"));
                }
                Held::Clickhouse(p.clone())
            }
            Pool::Oracle(p) => Held::Oracle(Box::new(p.get().await?)),
            Pool::Snowflake(p) => {
                if p.is_closed() {
                    return Err(IdeError::new(ErrorKind::Io, "Snowflake connection is closed"));
                }
                Held::Snowflake(p.clone(), None)
            }
        })
    }

    /// A connection that takes none of the pool's; [`discard`](Self::discard) it when done.
    pub(crate) async fn acquire_own(pool: &Pool) -> IdeResult<Self> {
        Ok(match pool {
            Pool::Postgres(p) => {
                Held::Postgres(Box::new(Lease::Own(p.inner.dedicated_connection().await.map_err(db_err)?)))
            }
            Pool::Mysql(p) => Held::Mysql(Box::new(Lease::Own(p.inner.dedicated_connection().await.map_err(db_err)?))),
            Pool::SqlServer(p) => {
                Held::SqlServer(Box::new(Lease::Own(p.dedicated_connection().await.map_err(mssql_err)?)))
            }
            Pool::Oracle(p) => Held::Oracle(Box::new(p.open_own().await?)),
            _ => Self::acquire(pool).await?,
        })
    }

    /// Whether the server still answers, also inside a failed transaction.
    pub(crate) async fn is_alive(&mut self) -> bool {
        let ping = async {
            match self {
                Held::Sqlite(c) => c.ping().await.is_ok(),
                Held::Postgres(c) => c.conn.is_some() && c.ping().await.is_ok(),
                Held::Mysql(c) => c.conn.is_some() && c.ping().await.is_ok(),
                Held::SqlServer(c) => c.0.is_some() && mssql_command(c, "SELECT 1").await.is_ok(),
                Held::Oracle(c) => {
                    crate::engine::oracle::run(c, "SELECT 1 FROM DUAL", 0, 1, Cells::Text, &CancellationToken::new())
                        .await
                        .is_ok()
                }
                Held::Clickhouse(_) | Held::Snowflake(..) => true,
            }
        };
        tokio::time::timeout(Duration::from_secs(5), ping).await.unwrap_or(false)
    }

    /// Returns the connection that ran `sql` to its pool, unless `sql` left a transaction open
    /// on it or `undrained` left unread rows of the result on the wire.
    pub(crate) async fn release_after(self, sql: &str, driver: DbDriver, undrained: bool) {
        if (undrained && discards_undrained(driver)) || crate::console::console_session::opens_transaction(sql, driver)
        {
            self.discard().await;
        }
    }

    fn context(&mut self) -> Option<&mut Context> {
        match self {
            Held::Postgres(c) => Some(&mut c.context),
            Held::Mysql(c) => Some(&mut c.context),
            Held::SqlServer(c) => Some(&mut c.1),
            Held::Oracle(c) => Some(c.context()),
            _ => None,
        }
    }

    fn invalidate_context(&mut self) {
        if let Some(context) = self.context() {
            context.known = false;
        }
    }

    fn before_statement(&mut self, sql: &str) {
        let control = sql.trim().trim_end_matches(';').trim().to_ascii_uppercase();
        if let Held::Mysql(c) = self {
            if matches!(control.as_str(), "BEGIN" | "START TRANSACTION") {
                c.in_transaction = true;
                return;
            }
            if matches!(control.as_str(), "COMMIT" | "ROLLBACK") {
                return;
            }
        }
        if context_may_change(sql) {
            self.invalidate_context();
        }
    }

    fn after_statement(&mut self, sql: &str) {
        if let Held::Mysql(c) = self
            && crate::console::console_session::ends_transaction(sql, DbDriver::Mysql)
        {
            c.in_transaction = false;
        }
    }

    pub async fn apply_context(&mut self, schema: Option<&str>) -> IdeResult<()> {
        if let Held::Snowflake(_, wanted) = self {
            // Applied with each statement, while it holds the shared session.
            *wanted = schema.filter(|s| !s.is_empty()).map(str::to_owned);
            return Ok(());
        }
        let driver = match self {
            Held::Postgres(_) => DbDriver::Postgres,
            Held::Mysql(_) => DbDriver::Mysql,
            Held::SqlServer(_) => DbDriver::SqlServer,
            Held::Oracle(_) => DbDriver::Oracle,
            _ => return Ok(()),
        };
        if let Held::Postgres(c) = self
            && c.options.read_only == PgReadOnly::Transaction
        {
            let wanted = schema
                .filter(|s| !s.is_empty())
                .map(|s| crate::sql::quote_ident(driver, s))
                .or_else(|| c.context.default.clone());
            return c.select_path(wanted).await;
        }
        let context = self.context().expect("switchable connection");
        let wanted = context.wanted(driver, schema);
        if context.known && context.current == wanted {
            return Ok(());
        }
        context.known = false;
        if let Some(sql) = &wanted {
            self.raw_command(sql).await?;
        } else {
            // MySQL cannot USE an absent database. Re-open with the original options.
            macro_rules! reopen {
                ($c:expr, $manager:ident) => {{
                    let manager = $manager { options: $c.options.clone(), init: $c.init.clone(), timeout: $c.timeout };
                    if $c.in_transaction {
                        return Err(IdeError::invalid("commit or roll back before clearing the selected database"));
                    }
                    let fresh = manager.connect().await.map_err(db_err)?;
                    if let Some(raw) = $c.conn.take() {
                        let _ = raw.close().await;
                    }
                    ***$c = fresh;
                }};
            }
            match self {
                Held::Mysql(c) => reopen!(c, MysqlManager),
                Held::Postgres(c) => reopen!(c, PgManager),
                _ => unreachable!("server context has a default"),
            }
        }
        let context = self.context().expect("switchable connection");
        context.current = wanted;
        context.known = true;
        Ok(())
    }

    /// Restore before a manual session returns its physical connection to the pool.
    pub async fn restore_default(&mut self) -> IdeResult<()> {
        self.apply_context(None).await
    }

    pub(super) async fn fetch_rows(&mut self, sql: &str, max: usize) -> IdeResult<Fetched> {
        self.require_read_only_transaction()?;
        self.before_statement(sql);
        let result = match self {
            Held::Sqlite(c) => fetch!(&mut **c, sql, max, Cells::Text),
            Held::Postgres(c) => fetch!(&mut ****c, sql, max, Cells::Text),
            Held::Mysql(c) => fetch!(&mut ****c, sql, max, Cells::Text),
            Held::SqlServer(c) => mssql_fetch(c, sql, 0, max).await,
            Held::Oracle(c) => crate::engine::oracle::run(c, sql, 0, max, Cells::Text, &CancellationToken::new()).await,
            Held::Clickhouse(_) | Held::Snowflake(..) => unreachable!("they run statements themselves"),
        };
        if result.is_ok() {
            self.after_statement(sql);
        }
        result
    }

    /// Runs a statement without results (`BEGIN`, `COMMIT`, `ROLLBACK`).
    pub async fn command(&mut self, sql: &str) -> IdeResult<()> {
        let owned = self.begin_read_only().await?;
        let result = async {
            self.check_protected_statement(sql).await?;
            self.run_command(sql).await
        }
        .await;
        self.finish_read_only(owned, result).await
    }

    pub(crate) async fn begin_manual(&mut self, driver: DbDriver) -> IdeResult<()> {
        if matches!(self, Self::Postgres(c) if c.options.read_only == PgReadOnly::Transaction) {
            self.begin_read_only().await?;
            return Ok(());
        }
        self.run_command(begin_statement(driver)).await
    }

    pub(crate) async fn finish_manual(&mut self, commit: bool) -> IdeResult<()> {
        if matches!(self, Self::Postgres(c) if c.options.read_only == PgReadOnly::Transaction) {
            return self.end_read_only(commit).await;
        }
        self.run_command(if commit { "COMMIT" } else { "ROLLBACK" }).await
    }

    /// A `COMMIT` in SQL Server ends only the innermost `BEGIN TRAN`. Unknown counts as open.
    pub(crate) async fn in_nested_transaction(&mut self) -> bool {
        let Held::SqlServer(c) = self else { return false };
        let count = mssql_fetch(c, "SELECT @@TRANCOUNT", 0, 1).await;
        !count.is_ok_and(|r| r.1.first().and_then(|row| row.first()).is_some_and(|n| n.as_deref() == Some("0")))
    }

    async fn run_command(&mut self, sql: &str) -> IdeResult<()> {
        self.before_statement(sql);
        let result = self.raw_command(sql).await;
        if result.is_ok() {
            self.after_statement(sql);
        }
        result
    }

    async fn raw_command(&mut self, sql: &str) -> IdeResult<()> {
        self.require_read_only_transaction()?;
        match self {
            Held::SqlServer(c) => mssql_command(c, sql).await,
            Held::Clickhouse(_) => Err(crate::engine::clickhouse::transaction_error()),
            Held::Snowflake(c, schema) => {
                if sql.trim().is_empty() {
                    return Ok(());
                }
                c.execute_in(schema.as_deref(), sql, 0, 0, &CancellationToken::new()).await.map(drop)
            }
            Held::Oracle(c) => {
                let sql = sql.trim();
                if sql.is_empty() {
                    return Ok(()); // Oracle transactions open implicitly.
                }
                crate::engine::oracle::run(c, sql, 0, 0, Cells::Text, &CancellationToken::new()).await.map(drop)
            }
            other => {
                let sql = sqlx::AssertSqlSafe(sql.to_owned());
                match other {
                    Held::Sqlite(c) => sqlx::raw_sql(sql).execute(&mut **c).await.map(drop),
                    Held::Postgres(c) => sqlx::raw_sql(sql).execute(&mut ****c).await.map(drop),
                    Held::Mysql(c) => sqlx::raw_sql(sql).execute(&mut ****c).await.map(drop),
                    Held::SqlServer(_) | Held::Clickhouse(_) | Held::Oracle(_) | Held::Snowflake(..) => {
                        unreachable!("handled above")
                    }
                }
                .map_err(db_err)
            }
        }
    }

    /// Closes the connection instead of returning it to the pool (its statement was
    /// interrupted; an open transaction is rolled back by the server).
    pub async fn discard(self) {
        match self {
            Held::Sqlite(c) => drop(c.detach()),
            Held::Postgres(mut c) => {
                if let Some(raw) = c.conn.take() {
                    let _ = raw.close().await;
                }
            }
            Held::Mysql(mut c) => {
                if let Some(raw) = c.conn.take() {
                    let _ = raw.close().await;
                }
            }
            Held::SqlServer(mut c) => {
                c.0.take();
            }
            Held::Clickhouse(_) | Held::Snowflake(..) => {}
            Held::Oracle(mut c) => c.discard_inner(),
        }
    }

    /// Runs one statement on this connection (see [`Pool::execute`]); after a
    /// cancellation the caller must [`discard`](Self::discard) it.
    pub async fn execute(
        &mut self,
        pool: &Pool,
        sql: &str,
        max_rows: usize,
        cancel: &CancellationToken,
    ) -> IdeResult<QueryResult> {
        self.execute_from(pool, sql, 0, max_rows, cancel).await
    }

    /// [`execute`](Self::execute), reading past the first `skip` rows without keeping them
    /// (see [`Pool::execute_from`]).
    pub async fn execute_from(
        &mut self,
        pool: &Pool,
        sql: &str,
        skip: usize,
        max_rows: usize,
        cancel: &CancellationToken,
    ) -> IdeResult<QueryResult> {
        if let Held::Clickhouse(c) = self {
            return c.execute_from(sql, skip, max_rows, cancel).await;
        }
        if let Held::Snowflake(c, schema) = self {
            return c.execute_in(schema.as_deref(), sql, skip, max_rows, cancel).await;
        }
        let owned = self.begin_read_only().await?;
        let result = async {
            self.check_protected_statement(sql).await?;
            self.run_statement(pool, sql, skip, max_rows, cancel).await
        }
        .await;
        if cancel.is_cancelled()
            && let Held::Postgres(c) = self
            && c.options.read_only == PgReadOnly::Transaction
        {
            c.conn.take();
            return Err(IdeError::cancelled());
        }
        self.finish_read_only(owned, result).await
    }

    async fn run_statement(
        &mut self,
        pool: &Pool,
        sql: &str,
        skip: usize,
        max_rows: usize,
        cancel: &CancellationToken,
    ) -> IdeResult<QueryResult> {
        self.require_read_only_transaction()?;
        self.before_statement(sql);
        let started = Instant::now();
        // `$id`: the query naming the server process, `$kill`: how another connection stops it.
        macro_rules! run {
            ($conn:expr, $id:expr, $kill:expr) => {{
                let backend = match $id {
                    Some(q) => backend_id!(&mut **$conn, q),
                    None => None,
                };
                let r = tokio::select! {
                    r = async { fetch!(&mut **$conn, sql, skip, max_rows, Cells::Display) } => r,
                    () = cancel.cancelled() => Err(IdeError::cancelled()),
                };
                if cancel.is_cancelled() {
                    if let Some(b) = backend {
                        pool.cancel_query($kill(b)).await;
                    }
                    return Err(IdeError::cancelled());
                }
                let mut r = r?;
                if r.0.is_empty() && looks_like_query(sql) {
                    r.0 = (&mut **$conn)
                        .prepare(sqlx::AssertSqlSafe(sql.to_owned()).into_sql_str())
                        .await
                        .map(|s| statement_columns(&s))
                        .unwrap_or_default();
                }
                r
            }};
        }
        let fetched: Fetched = match self {
            Held::Sqlite(c) => run!(c, None::<&str>, |_: String| String::new()),
            Held::Postgres(c) => {
                run!(&mut ***c, Some("SELECT pg_backend_pid()"), |b: String| format!("SELECT pg_cancel_backend({b})"))
            }
            Held::Mysql(c) => run!(&mut ***c, Some("SELECT CONNECTION_ID()"), |b: String| format!("KILL QUERY {b}")),
            Held::SqlServer(c) => {
                // Tiberius has no attention/cancel API; stop reading and discard the connection.
                tokio::select! {
                    r = mssql_fetch(c, sql, skip, max_rows) => r?,
                    () = cancel.cancelled() => return Err(IdeError::cancelled()),
                }
            }
            Held::Oracle(c) => crate::engine::oracle::run(c, sql, skip, max_rows, Cells::Display, cancel).await?,
            Held::Clickhouse(_) | Held::Snowflake(..) => unreachable!("they run statements themselves"),
        };
        self.after_statement(sql);
        Ok(query_result(sql, fetched, started))
    }
}

/// The statement opening a transaction.
pub fn begin_statement(driver: DbDriver) -> &'static str {
    match driver {
        DbDriver::Mysql => "START TRANSACTION",
        DbDriver::SqlServer => "BEGIN TRAN",
        DbDriver::Oracle => "", // opens implicitly with autocommit off
        DbDriver::Sqlite
        | DbDriver::Postgres
        | DbDriver::Clickhouse
        | DbDriver::Snowflake
        | DbDriver::Mongodb
        | DbDriver::Jdbc => "BEGIN",
    }
}

pub(super) fn statement_columns<S: sqlx::Statement>(s: &S) -> Vec<ResultColumn> {
    s.columns()
        .iter()
        .map(|c| ResultColumn { name: c.name().to_owned(), type_name: c.type_info().name().to_owned() })
        .collect()
}
