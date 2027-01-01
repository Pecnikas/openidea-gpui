//! SQL Server through Tiberius.

use super::Context;
use crate::conn::cells::{format_hms, format_time, hex};
use crate::conn::fetch::Fetched;
use crate::conn::result::ResultColumn;
use crate::source::{DbDriver, DbSslMode};
use bb8::ManageConnection;
use futures::StreamExt;
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
use std::time::Instant;

// Keep an empty slot when a connection is discarded after cancellation or rollback failure.
pub struct MssqlConnectionManager(pub(super) tiberius::Config);

type MssqlClient = tiberius::Client<tokio_util::compat::Compat<tokio::net::TcpStream>>;

pub struct MssqlConnection(pub(super) Option<MssqlClient>, pub(super) Context);

impl std::ops::Deref for MssqlConnection {
    type Target = MssqlClient;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("live SQL Server connection")
    }
}

impl std::ops::DerefMut for MssqlConnection {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.as_mut().expect("live SQL Server connection")
    }
}

impl ManageConnection for MssqlConnectionManager {
    type Connection = MssqlConnection;
    type Error = tiberius::error::Error;

    async fn connect(&self) -> Result<Self::Connection, Self::Error> {
        use tokio_util::compat::TokioAsyncWriteCompatExt;

        let tcp = tokio::net::TcpStream::connect(self.0.get_addr()).await?;
        tcp.set_nodelay(true)?;
        let mut client = match Box::pin(MssqlClient::connect(self.0.clone(), tcp.compat_write())).await {
            // Preserve the single redirect supported by the previous pool adapter.
            Err(tiberius::error::Error::Routing { host, port }) => {
                let mut config = self.0.clone();
                config.host(host);
                config.port(port);
                let tcp = tokio::net::TcpStream::connect(config.get_addr()).await?;
                tcp.set_nodelay(true)?;
                Box::pin(MssqlClient::connect(config, tcp.compat_write())).await?
            }
            result => result?,
        };
        let row = client.simple_query("SELECT DB_NAME()").await?.into_row().await?;
        let default = row
            .and_then(|r| r.get::<&str, _>(0).map(str::to_owned))
            // Statements that `USE` another database must not move the pooled connection for good.
            .map(|db| format!("USE {}", crate::sql::quote_ident(DbDriver::SqlServer, &db)));
        Ok(MssqlConnection(Some(client), Context::new(default)))
    }

    async fn is_valid(&self, conn: &mut Self::Connection) -> Result<(), Self::Error> {
        conn.simple_query("SELECT 1").await?.into_results().await?;
        Ok(())
    }

    fn has_broken(&self, conn: &mut Self::Connection) -> bool {
        conn.0.is_none()
    }
}

pub(crate) fn mssql_err(e: tiberius::error::Error) -> IdeError {
    match &e {
        tiberius::error::Error::Server(d) => {
            let code = d.code();
            // Wrong login: SQL Server 18456.
            let auth = matches!(code, 18452 | 18456 | 18470);
            IdeError::new(
                if auth { ErrorKind::PermissionDenied } else { ErrorKind::InvalidInput },
                format!("[{code}] {}", d.message()),
            )
        }
        tiberius::error::Error::Io { .. } | tiberius::error::Error::Tls(_) => {
            IdeError::new(ErrorKind::Io, e.to_string())
        }
        _ => IdeError::new(ErrorKind::Protocol, e.to_string()),
    }
}

pub(super) fn mssql_pool_err(e: bb8::RunError<tiberius::error::Error>) -> IdeError {
    match e {
        bb8::RunError::User(e) => mssql_err(e),
        bb8::RunError::TimedOut => IdeError::new(ErrorKind::Io, "timed out connecting to the database"),
    }
}

/// Tiberius requires TLS when a TLS backend is enabled. `trust_cert` only skips
/// certificate checks, so Disable has to turn encryption off.
pub(super) fn apply_sqlserver_ssl(config: &mut tiberius::Config, ssl: DbSslMode) {
    match ssl {
        DbSslMode::Disable => config.encryption(tiberius::EncryptionLevel::NotSupported),
        DbSslMode::Prefer => config.trust_cert(),
        DbSslMode::Require | DbSslMode::VerifyCa | DbSslMode::VerifyFull => {}
    }
}

const DAYS_1900_01_01: i64 = 693_595;

/// Formats a proleptic Gregorian date given days since `0001-01-01`.
fn format_date(days: i64) -> String {
    let z = days + 306;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

fn format_numeric(n: tiberius::numeric::Numeric) -> String {
    let scale = u32::from(n.scale());
    if scale == 0 {
        return n.value().to_string();
    }
    let sign = if n.value() < 0 { "-" } else { "" };
    let abs = n.value().unsigned_abs();
    let div = 10u128.pow(scale);
    format!("{sign}{}.{:0width$}", abs / div, abs % div, width = scale as usize)
}

pub(super) fn tiberius_cell(cell: &tiberius::ColumnData<'_>, ty: tiberius::ColumnType) -> Option<String> {
    use tiberius::ColumnData as C;
    match cell {
        C::U8(v) => v.map(|v| v.to_string()),
        C::I16(v) => v.map(|v| v.to_string()),
        C::I32(v) => v.map(|v| v.to_string()),
        C::I64(v) => v.map(|v| v.to_string()),
        C::F32(v) => v.map(|v| v.to_string()),
        C::F64(v) if matches!(ty, tiberius::ColumnType::Money | tiberius::ColumnType::Money4) => {
            // Beyond ~9e11, money precision is limited by the driver's f64 decoding.
            v.map(|v| format!("{:.4}", v))
        }
        C::F64(v) => v.map(|v| v.to_string()),
        C::Bit(v) => v.map(|v| v.to_string()),
        C::String(v) => v.as_deref().map(str::to_owned),
        C::Guid(v) => v.map(|v| v.to_string()),
        C::Binary(v) => v.as_deref().map(hex),
        C::Numeric(v) => v.map(format_numeric),
        C::Xml(v) => v.as_deref().map(|x| x.as_ref().to_owned()),
        C::Date(v) => v.map(|d| format_date(i64::from(d.days()))),
        C::Time(v) => v.map(format_time),
        C::DateTime(v) => v.map(|dt| {
            let ms = (u64::from(dt.seconds_fragments()) * 1000 + 150) / 300;
            format!("{} {}", format_date(DAYS_1900_01_01 + i64::from(dt.days())), format_hms(ms / 1000, ms % 1000, 3))
        }),
        C::SmallDateTime(v) => v.map(|dt| {
            let secs = u64::from(dt.seconds_fragments()) * 60;
            format!("{} {}", format_date(DAYS_1900_01_01 + i64::from(dt.days())), format_hms(secs, 0, 0))
        }),
        C::DateTime2(v) => {
            v.map(|dt| format!("{} {}", format_date(i64::from(dt.date().days())), format_time(dt.time())))
        }
        C::DateTimeOffset(v) => v.map(|dto| {
            let dt = dto.datetime2();
            let t = dt.time();
            let scale = t.scale().min(7);
            let div = 10u64.pow(u32::from(scale));
            let utc_secs = i64::from(dt.date().days()) * 86_400 + (t.increments() / div) as i64;
            let local_secs = utc_secs + i64::from(dto.offset()) * 60;
            let days = local_secs.div_euclid(86_400);
            let secs = local_secs.rem_euclid(86_400) as u64;
            let sign = if dto.offset() < 0 { '-' } else { '+' };
            let off = dto.offset().unsigned_abs();
            format!(
                "{} {}{sign}{:02}:{:02}",
                format_date(days),
                format_hms(secs, t.increments() % div, scale),
                off / 60,
                off % 60
            )
        }),
    }
}

pub(super) async fn mssql_command(conn: &mut MssqlClient, sql: &str) -> IdeResult<()> {
    // Transaction control must be a batch: sp_executesql rejects a changed transaction count.
    conn.simple_query(sql).await.map_err(mssql_err)?.into_results().await.map_err(mssql_err)?;
    Ok(())
}

/// Like [`fetch!`] for SQL Server: the first `skip` rows are read past without decoding.
pub(super) async fn mssql_fetch(conn: &mut MssqlClient, sql: &str, skip: usize, max: usize) -> IdeResult<Fetched> {
    let mut stream = conn.simple_query(sql).await.map_err(mssql_err)?;
    let first = Some(Instant::now());
    let columns = stream
        .columns()
        .await
        .map_err(mssql_err)?
        .unwrap_or_default()
        .iter()
        .map(|col| ResultColumn { name: col.name().to_owned(), type_name: format!("{:?}", col.column_type()) })
        .collect();
    let mut rows = Vec::new();
    let mut has_more = false;
    let mut to_skip = skip;
    while let Some(item) = stream.next().await {
        if let tiberius::QueryItem::Row(row) = item.map_err(mssql_err)? {
            if to_skip > 0 {
                to_skip -= 1;
                continue;
            }
            if rows.len() >= max {
                has_more = true;
                break;
            }
            rows.push(row.cells().map(|(col, cell)| tiberius_cell(cell, col.column_type())).collect());
        }
    }
    Ok((columns, rows, None, has_more, first))
}
