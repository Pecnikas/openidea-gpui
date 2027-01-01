//! Pools of Postgres and MySQL connections.

use super::Context;
use crate::conn::postgres::{PgReadOnly, PostgresOptions, initialize_postgres};
use crate::source::DbDriver;
use bb8::ManageConnection;
use sqlx::mysql::{MySqlConnectOptions, MySqlConnection};
use sqlx::postgres::PgConnection;
use sqlx::{ConnectOptions, Connection, Row};
use std::sync::Arc;
use std::time::Duration;

macro_rules! sqlx_pool {
    ($manager:ident, $handle:ident, $options:ty, $connection:ty, $initialize:ident, $unfinished:expr) => {
        pub struct $manager {
            pub(super) options: $options,
            pub(super) init: Arc<Vec<String>>,
            pub(super) timeout: Duration,
        }

        pub struct $handle {
            pub(super) conn: Option<$connection>,
            pub(super) context: Context,
            pub(super) options: $options,
            pub(super) init: Arc<Vec<String>>,
            pub(super) timeout: Duration,
            pub(super) in_transaction: bool,
        }

        impl std::ops::Deref for $handle {
            type Target = $connection;
            fn deref(&self) -> &Self::Target {
                self.conn.as_ref().expect("live connection")
            }
        }

        impl std::ops::DerefMut for $handle {
            fn deref_mut(&mut self) -> &mut Self::Target {
                self.conn.as_mut().expect("live connection")
            }
        }

        impl $manager {
            pub(super) async fn initialize(&self, mut conn: $connection) -> Result<$handle, sqlx::Error> {
                let context = Context::new($initialize(&self.options, &mut conn, &self.init).await?);
                Ok($handle {
                    conn: Some(conn),
                    context,
                    options: self.options.clone(),
                    init: self.init.clone(),
                    timeout: self.timeout,
                    in_transaction: false,
                })
            }
        }

        impl ManageConnection for $manager {
            type Connection = $handle;
            type Error = sqlx::Error;

            async fn connect(&self) -> Result<Self::Connection, Self::Error> {
                tokio::time::timeout(self.timeout, async { self.initialize(self.options.connect().await?).await })
                    .await
                    .map_err(|_| sqlx::Error::PoolTimedOut)?
            }

            async fn is_valid(&self, conn: &mut Self::Connection) -> Result<(), Self::Error> {
                conn.ping().await
            }

            fn has_broken(&self, conn: &mut Self::Connection) -> bool {
                conn.conn.is_none() || ($unfinished)(conn)
            }
        }
    };
}

/// The character set statements and results are sent in, and the session's collation.
pub(super) fn mysql_names(charset: Option<&str>, collation: Option<&str>) -> String {
    let names = format!("SET NAMES {}", charset.unwrap_or("utf8mb4"));
    collation.map_or(names.clone(), |collation| format!("{names} COLLATE {collation}"))
}

async fn initialize_mysql(
    _: &MySqlConnectOptions,
    conn: &mut MySqlConnection,
    init: &[String],
) -> Result<Option<String>, sqlx::Error> {
    for sql in init {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql.clone())).execute(&mut *conn).await?;
    }
    let row = sqlx::raw_sql("SELECT DATABASE()").fetch_one(conn).await?;
    Ok(row.try_get::<Option<String>, _>(0)?.and_then(|v| crate::sql::use_schema(DbDriver::Mysql, &v)))
}

sqlx_pool!(PgManager, PgHandle, PostgresOptions, PgConnection, initialize_postgres, |c: &PgHandle| c.options.read_only
    == PgReadOnly::Transaction
    && c.in_transaction);

sqlx_pool!(MysqlManager, MysqlHandle, MySqlConnectOptions, MySqlConnection, initialize_mysql, |_: &MysqlHandle| false);
