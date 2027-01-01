//! Live connections (one small pool per data source) and statement execution.
//!
//! Statements run through `raw_sql` (PostgreSQL's simple query protocol,
//! MySQL's text protocol), so every value arrives as text and is shown as is,
//! whatever its type.

mod cells;
pub(crate) mod cursor;
mod errors;
mod fetch;
mod lease;
mod mssql;
mod mysql_edits;
pub(crate) mod pg_read_only;
mod postgres;
mod read_only;
mod related;
mod result;
mod server_pool;
#[cfg(test)]
mod tests;

use crate::source::{DataSource, DbAuth, DbDriver, DbSslMode};
use bb8::{ManageConnection, Pool as Bb8Pool};
pub(crate) use cells::{Cells, bytes_text, hex};
pub(crate) use cursor::Cursors;
pub(crate) use errors::db_err;
use errors::{legacy_eof, tls_failed};
pub(crate) use fetch::Fetched;

use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult};
use lease::discards_undrained;
pub use lease::{Held, Lease, begin_statement};
pub use mssql::{MssqlConnection, MssqlConnectionManager};
use mssql::{apply_sqlserver_ssl, mssql_command, mssql_err, mssql_pool_err};
pub(crate) use pg_read_only::{leading_word, validate as validate_pg_read_only};
use postgres::{PgReadOnly, PostgresOptions, postgres_connect_error, postgres_read_only_hint};
pub(crate) use read_only::{cursor_statement, read_only_query, sqlite_read_only_pragma};
pub(crate) use result::query_result;
pub use result::{QueryResult, ResultColumn, TruncatedCell};
use server_pool::{MysqlManager, PgManager, mysql_names};
use sqlx::mysql::{MySqlConnectOptions, MySqlSslMode};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use sqlx::{ConnectOptions, Connection, Row};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Session context belongs to the physical connection, including across pool checkouts.
#[derive(Debug, Clone)]
pub struct Context {
    default: Option<String>,
    current: Option<String>,
    known: bool,
}

impl Context {
    pub(crate) fn new(default: Option<String>) -> Self {
        Self { current: default.clone(), default, known: true }
    }

    pub(crate) fn set_current(&mut self, current: Option<String>) {
        self.current = current;
    }

    fn wanted(&self, driver: DbDriver, schema: Option<&str>) -> Option<String> {
        schema
            .filter(|s| !s.is_empty())
            .and_then(|s| crate::sql::use_schema(driver, s))
            .or_else(|| self.default.clone())
    }
}

pub struct ServerPool<M: ManageConnection> {
    inner: Bb8Pool<M>,
    transaction_read_only: bool,
    closed: AtomicBool,
}

impl<M: ManageConnection> ServerPool<M> {
    async fn get(&self) -> IdeResult<bb8::PooledConnection<'static, M>>
    where
        M::Error: std::fmt::Display,
    {
        if self.closed.load(Ordering::Relaxed) {
            return Err(IdeError::new(ErrorKind::Io, "database connection is closed"));
        }
        self.inner.get_owned().await.map_err(|e| match e {
            bb8::RunError::User(e) => IdeError::new(ErrorKind::Io, e.to_string()),
            bb8::RunError::TimedOut => IdeError::new(ErrorKind::Io, "timed out connecting to the database"),
        })
    }
}

pub enum Pool {
    Sqlite(SqlitePool),
    Postgres(ServerPool<PgManager>),
    Mysql(ServerPool<MysqlManager>),
    SqlServer(Bb8Pool<MssqlConnectionManager>),
    Clickhouse(crate::engine::clickhouse::ClickhousePool),
    Jdbc(Box<crate::engine::jdbc::JdbcPool>),
    Oracle(crate::engine::oracle::OraclePool),
    Snowflake(crate::engine::snowflake::SnowflakePool),
    Mongo(Arc<crate::engine::mongo::MongoPool>),
}

pub(crate) fn file_setting(path: &str) -> Option<PathBuf> {
    let path = path.trim();
    (!path.is_empty()).then(|| ide_ssh::expand(path))
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
}

/// A MySQL `SET` value: numbers and keywords as they are, anything else quoted.
/// sqlx sends `TimeZone=UTC` in the startup packet, which the server applies after the
/// `options` parameters, so a configured time zone is set once connected instead.
fn pg_set_time_zone(zone: &str) -> String {
    format!("SET TIME ZONE {}", crate::sql::quote_literal(DbDriver::Postgres, zone))
}

fn mysql_value(v: &str) -> String {
    let keyword = ["ON", "OFF", "TRUE", "FALSE", "DEFAULT"].iter().any(|k| k.eq_ignore_ascii_case(v));
    if keyword || v.parse::<f64>().is_ok() {
        v.to_owned()
    } else {
        format!("'{}'", v.replace('\\', "\\\\").replace('\'', "''"))
    }
}

/// How the Options and Advanced tabs reach a connection.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Setup {
    /// PostgreSQL run-time parameters (startup `options`), SQLite pragmas.
    pub params: Vec<(String, String)>,
    /// Run on every new connection: MySQL session settings, then the startup script.
    pub statements: Vec<String>,
    pub application_name: Option<String>,
    pub charset: Option<String>,
    pub collation: Option<String>,
    pub statement_cache: Option<usize>,
    pub connect_timeout: Option<Duration>,
}

impl Setup {
    pub fn of(source: &DataSource) -> IdeResult<Self> {
        let mut s = Setup::default();
        let o = &source.options;
        match source.driver {
            DbDriver::Postgres => {
                if source.read_only {
                    s.params.push(("default_transaction_read_only".into(), "on".into()));
                }
                if !o.default_schema.trim().is_empty() {
                    s.params.push(("search_path".into(), o.default_schema.trim().into()));
                }
                if !o.time_zone.trim().is_empty() {
                    s.statements.push(pg_set_time_zone(o.time_zone.trim()));
                }
            }
            DbDriver::Mysql if source.read_only => s.statements.push("SET SESSION TRANSACTION READ ONLY".into()),
            DbDriver::Oracle => {
                let schema = o.default_schema.trim();
                if !schema.is_empty() {
                    if !is_identifier(schema) {
                        return Err(IdeError::invalid(format!("invalid schema name: {schema}")));
                    }
                    s.statements.push(format!("ALTER SESSION SET CURRENT_SCHEMA = {schema}"));
                }
                if !o.time_zone.trim().is_empty() {
                    s.statements.push(format!("ALTER SESSION SET TIME_ZONE = {}", mysql_value(o.time_zone.trim())));
                }
            }
            _ => {}
        }
        for p in &source.properties {
            let value = p.value.trim();
            let name = p.name.trim().replace('-', "_");
            if name.is_empty() {
                continue;
            }
            if !is_identifier(&name) {
                return Err(IdeError::invalid(format!("invalid driver property name: {}", p.name.trim())));
            }
            let number = |what: &str| {
                value.parse::<u64>().map_err(|_| IdeError::invalid(format!("{what} must be a whole number: {value}")))
            };
            match (source.driver, name.to_ascii_lowercase().as_str()) {
                (DbDriver::Clickhouse, "statement_cache_capacity") => {
                    return Err(IdeError::invalid("ClickHouse HTTP does not support statement caching"));
                }
                (_, "statement_cache_capacity") => s.statement_cache = Some(number(&name)? as usize),
                (_, "connect_timeout") => {
                    let seconds = number(&name)?;
                    if seconds == 0 {
                        return Err(IdeError::invalid("connect_timeout must be greater than zero"));
                    }
                    s.connect_timeout = Some(Duration::from_secs(seconds));
                }
                (DbDriver::Postgres, "application_name") => s.application_name = Some(value.to_owned()),
                (DbDriver::Postgres, "timezone") => s.statements.push(pg_set_time_zone(value)),
                (DbDriver::Mysql, "charset") => s.charset = Some(value.to_owned()),
                (DbDriver::Mysql, "collation") => s.collation = Some(value.to_owned()),
                (DbDriver::Mysql, _) => s.statements.push(format!("SET SESSION {name} = {}", mysql_value(value))),
                (DbDriver::Oracle, _) => {
                    s.statements.push(format!("ALTER SESSION SET {name} = {}", mysql_value(value)))
                }
                _ => s.params.push((name, value.to_owned())),
            }
        }
        if source.driver == DbDriver::Clickhouse && !o.time_zone.trim().is_empty() {
            s.params.push(("session_timezone".into(), o.time_zone.trim().into()));
        }
        if source.driver == DbDriver::Snowflake && !o.time_zone.trim().is_empty() {
            s.params.push(("TIMEZONE".into(), o.time_zone.trim().into()));
        }
        let script = o.startup_script.trim();
        if !script.is_empty() {
            let duckdb = crate::manager::sources::is_duckdb(source);
            s.statements
                .extend(crate::sql::split::split_for(script, source.driver, duckdb).into_iter().map(|st| st.text));
        }
        Ok(s)
    }
}

impl Pool {
    pub(crate) fn transaction_read_only(&self) -> bool {
        matches!(self, Pool::Postgres(p) if p.transaction_read_only)
    }

    pub fn driver(&self) -> DbDriver {
        match self {
            Pool::Sqlite(_) => DbDriver::Sqlite,
            Pool::Postgres(_) => DbDriver::Postgres,
            Pool::Mysql(_) => DbDriver::Mysql,
            Pool::SqlServer(_) => DbDriver::SqlServer,
            Pool::Clickhouse(_) => DbDriver::Clickhouse,
            Pool::Jdbc(_) => DbDriver::Jdbc,
            Pool::Oracle(_) => DbDriver::Oracle,
            Pool::Snowflake(_) => DbDriver::Snowflake,
            Pool::Mongo(_) => DbDriver::Mongodb,
        }
    }

    /// The keep-alive ping (Oracle needs a FROM clause).
    /// Keep-alive: one cheap round trip on the session.
    pub async fn ping(&self) -> IdeResult<()> {
        match self {
            Pool::Jdbc(p) => p.ping().await,
            Pool::Clickhouse(p) => p.ping().await,
            Pool::Mongo(p) => Box::pin(p.ping()).await,
            _ => self.rows(self.ping_sql(), 1).await.map(|_| ()),
        }
    }

    pub fn ping_sql(&self) -> &'static str {
        match self {
            Pool::Oracle(_) => "SELECT 1 FROM DUAL",
            _ => "SELECT 1",
        }
    }

    /// Opens a pool and one connection (so bad settings fail here).
    pub async fn connect(source: &DataSource, password: Option<&str>, root: Option<&Path>) -> IdeResult<Self> {
        const MAX: u32 = 4;
        if source.driver == DbDriver::Mongodb {
            // Boxed, here and in `lib.rs`: the driver's futures are large enough to overflow a debug build's stack.
            let pool = Box::pin(crate::engine::mongo::MongoPool::connect(source, password)).await?;
            return Ok(Pool::Mongo(Arc::new(pool)));
        }
        let setup = Setup::of(source)?;
        if source.driver == DbDriver::Clickhouse {
            return crate::engine::clickhouse::ClickhousePool::connect(source, password, setup)
                .await
                .map(Pool::Clickhouse);
        }
        if source.driver == DbDriver::Oracle {
            return crate::engine::oracle::OraclePool::connect(source, password, &setup).await.map(Pool::Oracle);
        }
        if source.driver == DbDriver::Snowflake {
            return crate::engine::snowflake::SnowflakePool::connect(source, password, setup, root)
                .await
                .map(Pool::Snowflake);
        }
        let timeout = setup.connect_timeout.unwrap_or(Duration::from_secs(30));
        let init = Arc::new(setup.statements);
        // Runs the session statements (startup script…) on every new connection.
        macro_rules! after_connect {
            () => {{
                let init = init.clone();
                move |conn, _| {
                    let init = init.clone();
                    Box::pin(async move {
                        for sql in init.iter() {
                            sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone())).execute(&mut *conn).await?;
                        }
                        Ok(())
                    })
                }
            }};
        }
        match source.driver {
            DbDriver::Sqlite => {
                let file = source.file.as_deref().ok_or_else(|| IdeError::invalid("no database file"))?;
                let file = match root {
                    Some(r) if file.is_relative() => r.join(file),
                    _ => file.to_path_buf(),
                };
                let mut opts =
                    SqliteConnectOptions::new().filename(&file).create_if_missing(false).read_only(source.read_only);
                for (k, v) in setup.params {
                    opts = opts.pragma(k, v);
                }
                if let Some(n) = setup.statement_cache {
                    opts = opts.statement_cache_capacity(n);
                }
                let pool = SqlitePoolOptions::new()
                    // sqlx opens connections for a pool only, so console sessions count here.
                    .max_connections(MAX + crate::console::console_session::MAX_SESSIONS)
                    .acquire_timeout(timeout)
                    .after_connect(after_connect!())
                    .connect_with(opts)
                    .await
                    .map_err(db_err)?;
                Ok(Pool::Sqlite(pool))
            }
            DbDriver::Postgres => {
                let mut opts = PgConnectOptions::new()
                    .host(&source.host)
                    .port(source.port.unwrap_or(5432))
                    .username(&source.user)
                    .application_name(setup.application_name.as_deref().unwrap_or("OpenIDEA"))
                    .ssl_mode(match source.ssl {
                        DbSslMode::Disable => PgSslMode::Disable,
                        DbSslMode::Prefer => PgSslMode::Prefer,
                        DbSslMode::Require => PgSslMode::Require,
                        DbSslMode::VerifyCa => PgSslMode::VerifyCa,
                        DbSslMode::VerifyFull => PgSslMode::VerifyFull,
                    });
                if let Some(f) = file_setting(&source.ssl_ca_file) {
                    opts = opts.ssl_root_cert(f);
                }
                if let Some(f) = file_setting(&source.ssl_cert_file) {
                    opts = opts.ssl_client_cert(f);
                }
                if let Some(f) = file_setting(&source.ssl_key_file) {
                    opts = opts.ssl_client_key(f);
                }
                if !source.database.is_empty() {
                    opts = opts.database(&source.database);
                }
                if let Some(p) = password {
                    opts = opts.password(p);
                }
                if let Some(n) = setup.statement_cache {
                    opts = opts.statement_cache_capacity(n);
                }
                // Remove only the option supplied by the Read-only checkbox on a retry.
                let fallback = source.read_only.then(|| {
                    let opts = opts.clone().statement_cache_capacity(0);
                    if setup.params.len() == 1 { opts } else { opts.options(setup.params.iter().skip(1).cloned()) }
                });
                if !setup.params.is_empty() {
                    opts = opts.options(setup.params);
                }
                let mode = if source.read_only { PgReadOnly::Session } else { PgReadOnly::Off };
                let mut manager = PgManager {
                    options: PostgresOptions { connection: opts, read_only: mode, local_settings: Arc::default() },
                    init: init.clone(),
                    timeout,
                };
                let mut fallback = fallback;
                let mut try_plain = source.ssl == DbSslMode::Prefer;
                let first = loop {
                    let mut login_failed = false;
                    let result = tokio::time::timeout(timeout, async {
                        let mut conn =
                            manager.options.connection.connect().await.inspect_err(|_| login_failed = true)?;
                        manager.options.verify_read_only(&mut conn).await?;
                        manager.initialize(conn).await
                    })
                    .await
                    .unwrap_or(Err(sqlx::Error::PoolTimedOut));
                    match result {
                        Err(e) if login_failed && try_plain && tls_failed(&e) => {
                            tracing::info!("TLS handshake failed, connecting without TLS (SSL mode Prefer): {e}");
                            try_plain = false;
                            manager.options.connection =
                                manager.options.connection.clone().ssl_mode(PgSslMode::Disable);
                            fallback = fallback.map(|opts| opts.ssl_mode(PgSslMode::Disable));
                        }
                        Err(e)
                            if login_failed
                                && fallback.is_some()
                                && e.as_database_error().is_some_and(|db| {
                                    postgres_read_only_hint(true, db.code().as_deref(), db.message()).is_some()
                                }) =>
                        {
                            manager.options.connection =
                                fallback.take().expect("read-only startup option was supplied");
                            manager.options.read_only = PgReadOnly::Transaction;
                            try_plain = false;
                            let (startup, settings) = pg_read_only::startup(&init).map_err(IdeError::invalid)?;
                            manager.init = Arc::new(startup);
                            manager.options.local_settings = settings.into();
                            tracing::info!(
                                "PostgreSQL endpoint rejected read-only startup; using read-only transactions"
                            );
                        }
                        result => break result.map_err(|e| postgres_connect_error(e, source.read_only))?,
                    }
                };
                let transaction_read_only = manager.options.read_only == PgReadOnly::Transaction;
                let pool = Bb8Pool::builder().max_size(MAX).connection_timeout(timeout).build_unchecked(manager);
                let _ = pool.add(first);
                Ok(Pool::Postgres(ServerPool { inner: pool, transaction_read_only, closed: AtomicBool::new(false) }))
            }
            DbDriver::Mysql => {
                let mut opts = MySqlConnectOptions::new()
                    .host(&source.host)
                    .port(source.port.unwrap_or(3306))
                    .username(&source.user)
                    .ssl_mode(match source.ssl {
                        DbSslMode::Disable => MySqlSslMode::Disabled,
                        DbSslMode::Prefer => MySqlSslMode::Preferred,
                        DbSslMode::Require => MySqlSslMode::Required,
                        DbSslMode::VerifyCa => MySqlSslMode::VerifyCa,
                        DbSslMode::VerifyFull => MySqlSslMode::VerifyIdentity,
                    });
                if let Some(f) = file_setting(&source.ssl_ca_file) {
                    opts = opts.ssl_ca(f);
                }
                if let Some(f) = file_setting(&source.ssl_cert_file) {
                    opts = opts.ssl_client_cert(f);
                }
                if let Some(f) = file_setting(&source.ssl_key_file) {
                    opts = opts.ssl_client_key(f);
                }
                if !source.database.is_empty() {
                    opts = opts.database(&source.database);
                }
                if let Some(p) = password {
                    opts = opts.password(p);
                }
                if let Some(c) = &setup.charset {
                    opts = opts.charset(c);
                }
                if let Some(c) = &setup.collation {
                    opts = opts.collation(c);
                }
                // The session keeps the server's `sql_mode`, as the MySQL JDBC driver leaves it. With
                // either flag on, sqlx's handshake sends `SET sql_mode=(SELECT CONCAT(...))`, a
                // subquery that MySQL-protocol servers such as StarRocks (#2452) and OceanBase (#9326)
                // reject whichever preset reaches them, and PIPES_AS_CONCAT would turn `||` into
                // concatenation in the user's own queries.
                opts = opts.pipes_as_concat(false).no_engine_substitution(false);
                if let Some(n) = setup.statement_cache {
                    opts = opts.statement_cache_capacity(n);
                }
                let tz = source.options.time_zone.trim();
                if !tz.is_empty() {
                    opts = opts.timezone(Some(tz.to_owned()));
                }
                // sqlx sends it in the same SET as the time zone, which OceanBase rejects.
                let names = mysql_names(setup.charset.as_deref(), setup.collation.as_deref());
                let init = Arc::new(std::iter::once(names).chain(init.iter().cloned()).collect::<Vec<_>>());
                let mut manager = MysqlManager { options: opts.set_names(false), init, timeout };
                // Open once directly so authentication failures retain their database error.
                let mut first = manager.connect().await;
                if source.ssl == DbSslMode::Prefer && first.as_ref().is_err_and(tls_failed) {
                    if let Err(e) = &first {
                        tracing::info!("TLS handshake failed, connecting without TLS (SSL mode Prefer): {e}");
                    }
                    manager.options = manager.options.clone().ssl_mode(MySqlSslMode::Disabled);
                    first = manager.connect().await;
                }
                if first.as_ref().is_err_and(legacy_eof) {
                    manager.options = manager.options.clone().deprecate_eof(false);
                    first = manager.connect().await;
                }
                let first = first.map_err(db_err)?;
                let pool = Bb8Pool::builder().max_size(MAX).connection_timeout(timeout).build_unchecked(manager);
                let _ = pool.add(first);
                Ok(Pool::Mysql(ServerPool {
                    inner: pool,
                    transaction_read_only: false,
                    closed: AtomicBool::new(false),
                }))
            }
            DbDriver::SqlServer => {
                use tiberius::Config;
                let mut config = Config::new();
                config.host(&source.host);
                config.port(source.port.unwrap_or(1433));
                if source.auth == DbAuth::Windows {
                    #[cfg(windows)]
                    config.authentication(tiberius::AuthMethod::Integrated);
                    #[cfg(not(windows))]
                    return Err(IdeError::invalid("Windows credentials can only be used on Windows"));
                } else if !source.user.is_empty() {
                    config.authentication(tiberius::AuthMethod::sql_server(
                        source.user.clone(),
                        password.unwrap_or_default().to_owned(),
                    ));
                }
                if !source.database.is_empty() {
                    config.database(&source.database);
                }
                apply_sqlserver_ssl(&mut config, source.ssl);
                let manager = MssqlConnectionManager(config);
                let pool = bb8::Pool::builder()
                    .max_size(MAX)
                    .connection_timeout(timeout)
                    .build(manager)
                    .await
                    .map_err(mssql_err)?;
                let mut conn = pool.get_owned().await.map_err(mssql_pool_err)?;
                conn.query("SELECT 1", &[]).await.map_err(mssql_err)?.into_results().await.map_err(mssql_err)?;
                Ok(Pool::SqlServer(pool))
            }
            DbDriver::Jdbc => Err(IdeError::invalid("An installed JDBC driver profile is required")),
            DbDriver::Clickhouse | DbDriver::Oracle | DbDriver::Snowflake | DbDriver::Mongodb => {
                unreachable!("connected at the start")
            }
        }
    }

    pub async fn close(&self) {
        match self {
            Pool::SqlServer(_) | Pool::Oracle(_) => {}
            Pool::Clickhouse(p) => p.close(),
            Pool::Jdbc(p) => p.close().await,
            Pool::Snowflake(p) => p.close().await,
            Pool::Mongo(p) => Box::pin(p.close()).await,
            Pool::Sqlite(p) => p.close().await,
            Pool::Postgres(p) => p.closed.store(true, Ordering::Relaxed),
            Pool::Mysql(p) => p.closed.store(true, Ordering::Relaxed),
        }
    }

    pub fn is_closed(&self) -> bool {
        match self {
            Pool::SqlServer(_) => false,
            Pool::Oracle(p) => p.is_closed(),
            Pool::Clickhouse(p) => p.is_closed(),
            Pool::Jdbc(p) => p.is_closed(),
            Pool::Snowflake(p) => p.is_closed(),
            Pool::Mongo(p) => p.is_closed(),
            Pool::Sqlite(p) => p.is_closed(),
            Pool::Postgres(p) => p.closed.load(Ordering::Relaxed),
            Pool::Mysql(p) => p.closed.load(Ordering::Relaxed),
        }
    }

    /// Whether a later page of a result can be read from a cursor instead of by running the statement
    /// again: the drivers whose rows stream from one connection that can wait for the next page.
    pub(crate) fn keeps_cursors(&self) -> bool {
        matches!(self, Pool::Sqlite(_) | Pool::Postgres(_) | Pool::Mysql(_))
    }

    async fn cancel_query(&self, sql: String) {
        const TIMEOUT: Duration = Duration::from_secs(2);
        // The target owns its backend until cancellation finishes; all regular pool slots may be busy.
        match self {
            Pool::Postgres(p) => {
                let transaction_read_only = p.transaction_read_only;
                let cancel = async move {
                    let mut c = p.inner.dedicated_connection().await.map_err(db_err)?;
                    if transaction_read_only {
                        c.start_read_only().await?;
                    }
                    let stmt = if transaction_read_only { format!("{sql}; ROLLBACK") } else { sql };
                    sqlx::raw_sql(sqlx::AssertSqlSafe(stmt)).execute(&mut *c).await.map_err(db_err)?;
                    Ok::<_, IdeError>(())
                };
                if tokio::time::timeout(TIMEOUT, cancel).await.is_err() {
                    tracing::debug!(
                        "No PostgreSQL backend available to signal cancellation; discarding the client connection"
                    );
                }
            }
            Pool::Mysql(p) => {
                let cancel = async move {
                    let mut c = p.inner.dedicated_connection().await.map_err(db_err)?;
                    sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&mut *c).await.map_err(db_err)?;
                    Ok::<_, IdeError>(())
                };
                if tokio::time::timeout(TIMEOUT, cancel).await.is_err() {
                    tracing::debug!(
                        "No MySQL backend available to signal cancellation; discarding the client connection"
                    );
                }
            }
            _ => {
                let _ = self.rows(&sql, 1).await;
            }
        }
    }

    /// Runs `sql` (no row limit beyond `max`), for introspection: cells are text (see [`Cells::Text`]).
    pub async fn rows(&self, sql: &str, max: usize) -> IdeResult<Vec<Vec<Option<String>>>> {
        if let Pool::Jdbc(p) = self {
            return Ok(p.query(sql, 0, max, &CancellationToken::new()).await?.rows);
        }
        if let Pool::Clickhouse(p) = self {
            return Ok(p.execute(sql, max, &CancellationToken::new()).await?.rows);
        }
        if let Pool::Snowflake(p) = self {
            return Ok(p.metadata().execute(sql, max, &CancellationToken::new()).await?.rows);
        }
        let mut conn = Held::acquire(self).await?;
        conn.apply_context(None).await?;
        let owned = conn.begin_read_only().await?;
        let result = async {
            conn.check_protected_statement(sql).await?;
            conn.fetch_rows(sql, max).await
        }
        .await;
        let fetched = conn.finish_read_only(owned, result).await?;
        if fetched.3 && discards_undrained(self.driver()) {
            // Unread rows stay on the wire; the next borrower must not inherit them.
            conn.discard().await;
        }
        Ok(fetched.1)
    }

    pub(crate) async fn read_workspace_postgres(
        &self,
        request: &crate::workspace::workspace_input::WorkspaceInputRequest,
        selection: Option<&[&str]>,
        cancel: &CancellationToken,
    ) -> IdeResult<crate::workspace::workspace_input::WorkspaceInput> {
        let Pool::Postgres(pool) = self else {
            return Err(IdeError::internal("Expected a PostgreSQL workspace connection"));
        };
        let mut conn = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(IdeError::cancelled()),
            result = pool.get() => result?,
        };
        let mut backend = None;
        let read = async {
            if conn.options.read_only == PgReadOnly::Transaction {
                conn.start_read_only().await?;
            } else {
                sqlx::raw_sql("BEGIN READ ONLY").execute(&mut **conn).await.map_err(db_err)?;
            }
            let row = sqlx::raw_sql(
                "SELECT pg_catalog.pg_backend_pid(), pg_catalog.current_setting('transaction_read_only') = 'on'",
            )
            .fetch_one(&mut **conn)
            .await
            .map_err(db_err)?;
            backend = Some(row.try_get::<i32, _>(0).map_err(db_err)?);
            if !row.try_get::<bool, _>(1).map_err(db_err)? {
                return Err(IdeError::new(
                    ErrorKind::PermissionDenied,
                    "Workspace PostgreSQL transaction is not read-only",
                ));
            }
            crate::workspace::workspace_input::read_postgres(&mut conn, request, selection).await
        };
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(IdeError::cancelled()),
            () = tokio::time::sleep(Duration::from_secs(30)) =>
                Err(IdeError::new(ErrorKind::TimedOut, "Workspace PostgreSQL source read timed out")),
            result = read => result,
        };
        if result.is_ok() {
            // Do not send a PID-based cancel once a pooler may have released this backend.
            let rollback =
                tokio::time::timeout(Duration::from_secs(3), sqlx::raw_sql("ROLLBACK").execute(&mut **conn)).await;
            if matches!(rollback, Ok(Ok(_))) {
                conn.in_transaction = false;
            } else {
                conn.conn.take();
            }
        } else {
            if let Some(pid) = backend {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    self.cancel_query(format!("SELECT pg_catalog.pg_cancel_backend({pid})")),
                )
                .await;
            }
            conn.conn.take();
        }
        result
    }

    /// Runs one statement and keeps at most `max_rows` rows. Cancelling stops
    /// the statement on the server (PostgreSQL, MySQL) and drops the connection.
    pub async fn execute(&self, sql: &str, max_rows: usize, cancel: &CancellationToken) -> IdeResult<QueryResult> {
        self.execute_from(sql, 0, max_rows, cancel).await
    }

    /// [`execute`](Self::execute), reading past the first `skip` rows without keeping them
    /// (a later page of a result: only that page is decoded and returned).
    pub async fn execute_from(
        &self,
        sql: &str,
        skip: usize,
        max_rows: usize,
        cancel: &CancellationToken,
    ) -> IdeResult<QueryResult> {
        if let Pool::Jdbc(p) = self {
            return p.query(sql, skip, max_rows, cancel).await;
        }
        if let Pool::Clickhouse(p) = self {
            return p.execute_from(sql, skip, max_rows, cancel).await;
        }
        if let Pool::Snowflake(p) = self {
            return p.execute_from(sql, skip, max_rows, cancel).await;
        }
        let mut conn = Held::acquire(self).await?;
        let r = match conn.apply_context(None).await {
            Ok(()) => conn.execute_from(self, sql, skip, max_rows, cancel).await,
            Err(e) => Err(e),
        };
        if cancel.is_cancelled() {
            conn.discard().await;
            return Err(IdeError::cancelled());
        }
        conn.release_after(sql, self.driver(), r.as_ref().is_ok_and(|result| result.has_more)).await;
        r
    }

    /// Runs `statements` in one transaction; each must change `expect_one`
    /// row when flagged (table editor submits).
    pub async fn transaction(&self, statements: &[(String, bool)]) -> IdeResult<u64> {
        if self.transaction_read_only() {
            return Err(IdeError::invalid("Cannot submit table changes on a read-only PostgreSQL source"));
        }
        match self {
            Pool::Jdbc(_) => Err(IdeError::invalid("Custom JDBC table editing is unsupported")),
            Pool::Clickhouse(_) => Err(crate::engine::clickhouse::transaction_error()),
            Pool::Snowflake(p) => p.transaction(statements).await,
            Pool::SqlServer(_) => {
                let mut held = Held::acquire(self).await?;
                held.apply_context(None).await?;
                let Held::SqlServer(mut conn) = held else { unreachable!("held for this pool") };
                let result = async {
                    mssql_command(&mut conn, "BEGIN TRAN").await?;
                    let mut total = 0;
                    for (sql, expect_one) in statements {
                        let n = conn.execute(sql, &[]).await.map_err(mssql_err)?.total();
                        if *expect_one && n != 1 {
                            return Err(IdeError::invalid(format!(
                                "{sql}: expected to change 1 row, changed {n}; nothing was saved"
                            )));
                        }
                        total += n;
                    }
                    mssql_command(&mut conn, "COMMIT TRAN").await?;
                    Ok(total)
                }
                .await;
                if result.is_err() && mssql_command(&mut conn, "IF @@TRANCOUNT > 0 ROLLBACK TRAN").await.is_err() {
                    // A failed rollback must never return an open transaction to the pool.
                    conn.0.take();
                }
                result
            }
            Pool::Oracle(_) => {
                let mut held = Held::acquire(self).await?;
                held.apply_context(None).await?;
                let Held::Oracle(mut conn) = held else { unreachable!("held for this pool") };
                let result = crate::engine::oracle::transaction(&mut conn, statements).await;
                if result.is_err() {
                    // An open transaction must never return to the pool with the connection.
                    conn.discard_inner();
                }
                result
            }
            _ => {
                let mut conn = Held::acquire(self).await?;
                conn.apply_context(None).await?;
                macro_rules! transaction {
                    ($c:expr) => {{
                        let mut tx = (&mut **$c).begin().await.map_err(db_err)?;
                        let mut total = 0;
                        let mut failed = None;
                        for (sql, expect_one) in statements {
                            let n = match sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone())).execute(&mut *tx).await {
                                Ok(done) => done.rows_affected(),
                                Err(e) => {
                                    failed = Some(db_err(e));
                                    break;
                                }
                            };
                            if *expect_one && n != 1 {
                                failed = Some(IdeError::invalid(format!(
                                    "{sql}: expected to change 1 row, changed {n}; nothing was saved"
                                )));
                                break;
                            }
                            total += n;
                        }
                        match failed {
                            None => (tx.commit().await.map(|()| total).map_err(db_err), true),
                            // Rolled back here: a dropped transaction rolls back only when its connection
                            // is next used, and keeps the table's locks in the pool until then.
                            Some(error) => (Err(error), tx.rollback().await.is_ok()),
                        }
                    }};
                }
                let (result, clean) = match &mut conn {
                    Held::Sqlite(c) => transaction!(c),
                    Held::Postgres(c) => transaction!(&mut ***c),
                    Held::Mysql(c) => return mysql_edits::submit(c, statements).await,
                    _ => unreachable!("the other pools are handled above"),
                };
                if !clean {
                    // A failed rollback must never return an open transaction to the pool.
                    conn.discard().await;
                }
                result
            }
        }
    }
}
