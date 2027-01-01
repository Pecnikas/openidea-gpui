//! Postgres sessions: options, read-only mode and errors.

use super::pg_read_only;
use crate::conn::errors::db_err;

use ide_core::IdeError;
use sqlx::postgres::{PgConnectOptions, PgConnection};
use sqlx::{ConnectOptions, Row};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PgReadOnly {
    Off,
    Session,
    Transaction,
}

#[derive(Clone)]
pub(super) struct PostgresOptions {
    pub(super) connection: PgConnectOptions,
    pub(super) read_only: PgReadOnly,
    pub(super) local_settings: Arc<[String]>,
}

pub(super) const PG_READ_ONLY_HINT: &str = "Read-only requires the pooler to track default_transaction_read_only for each client. \
    For PgBouncer, check track_extra_parameters.";

impl PostgresOptions {
    pub(super) async fn connect(&self) -> Result<PgConnection, sqlx::Error> {
        let mut conn = self.connection.connect().await?;
        // A pooler can silently discard startup options. Check before giving the startup script a connection.
        self.verify_read_only(&mut conn).await?;
        Ok(conn)
    }

    pub(super) async fn verify_read_only(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        if self.read_only == PgReadOnly::Session && !pg_setting_on(conn, "SHOW default_transaction_read_only").await? {
            return Err(sqlx::Error::Configuration(
                format!(
                    "PostgreSQL did not enable the requested default_transaction_read_only setting. \
                    Check the Advanced properties and startup script. {PG_READ_ONLY_HINT}"
                )
                .into(),
            ));
        }
        Ok(())
    }

    async fn verify_startup_script(&self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        self.verify_read_only(conn).await?;
        if self.read_only == PgReadOnly::Session && !pg_setting_on(conn, "SHOW transaction_read_only").await? {
            return Err(sqlx::Error::Configuration(
                "The startup script left a writable transaction open on a read-only PostgreSQL source.".into(),
            ));
        }
        Ok(())
    }
}

async fn pg_setting_on(conn: &mut PgConnection, show: &'static str) -> Result<bool, sqlx::Error> {
    let row = sqlx::raw_sql(show).fetch_one(conn).await?;
    Ok(row.try_get::<&str, _>(0)? == "on")
}

pub(super) fn postgres_read_only_hint(read_only: bool, code: Option<&str>, message: &str) -> Option<&'static str> {
    match (read_only, code, message) {
        (
            true,
            Some("08P01"),
            "unsupported startup parameter in options: default_transaction_read_only"
            | "unsupported startup parameter: default_transaction_read_only",
        ) => Some(PG_READ_ONLY_HINT),
        (true, Some("08P01"), "unsupported startup parameter: options") => Some(
            "This endpoint rejects PostgreSQL startup options. Use an endpoint that supports and tracks \
             default_transaction_read_only for each client.",
        ),
        _ => None,
    }
}

pub(super) fn postgres_connect_error(error: sqlx::Error, read_only: bool) -> IdeError {
    let hint =
        error.as_database_error().and_then(|db| postgres_read_only_hint(read_only, db.code().as_deref(), db.message()));
    let mut error = db_err(error);
    if let Some(hint) = hint {
        error.message.push_str(". ");
        error.message.push_str(hint);
    }
    error
}

pub(super) async fn initialize_postgres(
    options: &PostgresOptions,
    conn: &mut PgConnection,
    init: &[String],
) -> Result<Option<String>, sqlx::Error> {
    let guarded = options.read_only == PgReadOnly::Transaction;
    if guarded {
        sqlx::raw_sql(pg_read_only::BEGIN).execute(&mut *conn).await?;
    }
    for sql in init {
        if guarded {
            pg_read_only::check_single(conn, sql).await?;
        }
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone())).execute(&mut *conn).await?;
    }
    if !guarded && !init.is_empty() {
        options.verify_startup_script(conn).await?;
    }
    let row = sqlx::raw_sql("SHOW search_path").fetch_one(&mut *conn).await?;
    let path: Option<String> = row.try_get(0)?;
    if guarded {
        sqlx::raw_sql("COMMIT").execute(conn).await?;
        return Ok(path);
    }
    Ok(path.map(|v| format!("SET search_path TO {v}")))
}
