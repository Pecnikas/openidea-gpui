mod mysql_tables;

use super::*;
use crate::conn::cells::{Cells, binary_type, bytes_text, hex};
use crate::conn::errors::tls_failed;
use crate::conn::lease::Held;
use crate::conn::mssql::{MssqlConnection, MssqlConnectionManager, apply_sqlserver_ssl, tiberius_cell};
use crate::conn::postgres::{PG_READ_ONLY_HINT, PgReadOnly, PostgresOptions, postgres_read_only_hint};
use crate::conn::read_only::{cursor_statement, read_only_query};
use crate::conn::result::{QueryResult, TruncatedCell, fnv1a_utf16, query_result};
use crate::conn::server_pool::{PgManager, mysql_names};
use crate::source::{DataSource, DbDriver, DbSslMode};
use crate::source::{DbOptions, DbProperty};
use bb8::Pool as Bb8Pool;

use ide_core::CancellationToken;
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn rows(cells: Vec<Vec<Option<String>>>) -> QueryResult {
    query_result("select", (Vec::new(), cells, None, false, None), Instant::now())
}
#[test]
fn read_only_query_accepts_comments_ctes_and_pragmas_but_rejects_writes() {
    for (driver, text) in [
        (DbDriver::Postgres, "-- lead\nWITH x AS (SELECT 1) SELECT * FROM x"),
        (DbDriver::Postgres, "/* lead set_config */ SELECT 1"),
        (DbDriver::Postgres, "(SELECT 1) UNION (SELECT 2)"),
        (DbDriver::Postgres, "SELECT :delete"),
        (DbDriver::Postgres, "SELECT $$DELETE FROM t; it's text$$"),
        (DbDriver::Postgres, "SELECT $a$ UPDATE $b$ x $b$ $$ $A$ INSERT $a$, 1"),
        (DbDriver::Sqlite, "PRAGMA table_info(items)"),
        (DbDriver::Sqlite, "PRAGMA /* c */ main.table_xinfo(items)"),
        (DbDriver::Sqlite, "PRAGMA index_list(items)"),
        (DbDriver::Sqlite, "PRAGMA foreign_key_list(items)"),
        (DbDriver::Sqlite, "PRAGMA database_list"),
        (DbDriver::Sqlite, "PRAGMA compile_options"),
        (DbDriver::Mysql, "# lead\nSELECT 1"),
        (DbDriver::Mysql, "WITH x AS (SELECT 1) SELECT * FROM x"),
        (DbDriver::Mysql, "SELECT '/*! DELETE FROM t */'"),
        (DbDriver::Mysql, "SELECT \"/*M! DELETE FROM t */\""),
        (DbDriver::Snowflake, "LIST @my_stage/delete"),
        (DbDriver::Snowflake, "SELECT src:a::string FROM t // delete"),
        (DbDriver::Snowflake, "SELECT 'DELETE' FROM t"),
    ] {
        assert!(read_only_query(text, driver), "{driver:?}: {text}");
    }
    for (driver, text) in [
        (DbDriver::Postgres, "WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d"),
        (DbDriver::Postgres, "SELECT set_config('x', 'y', true)"),
        (DbDriver::Postgres, "SELECT nextval('s')"),
        (DbDriver::Postgres, "SELECT * INTO t2 FROM t"),
        (DbDriver::Postgres, "UPDATE t SET a = 1"),
        (DbDriver::Postgres, "SELECT 1; SELECT 2"),
        // What follows a dollar-quoted text is SQL again, and a parameter or a name with a dollar opens none.
        (DbDriver::Postgres, "SELECT $$text$$, nextval('s')"),
        (DbDriver::Postgres, "SELECT $a$ $$ $a$, nextval('s') AS x, $$text$$"),
        (DbDriver::Postgres, "SELECT $1, nextval('s'), $1"),
        (DbDriver::Postgres, "SELECT a$b$, nextval('s') AS c$b$"),
        (DbDriver::Postgres, "$$SELECT 1$$"),
        (DbDriver::Postgres, "PRAGMA table_info(items)"),
        (DbDriver::Sqlite, "PRAGMA journal_mode = WAL"),
        (DbDriver::Sqlite, "PRAGMA journal_mode(WAL)"),
        (DbDriver::Sqlite, "PRAGMA foreign_keys = ON"),
        (DbDriver::Sqlite, "PRAGMA user_version = 5"),
        (DbDriver::Sqlite, "PRAGMA query_only = ON"),
        (DbDriver::Sqlite, "PRAGMA writable_schema = ON"),
        (DbDriver::Sqlite, "PRAGMA optimize"),
        (DbDriver::Sqlite, "PRAGMA wal_checkpoint(TRUNCATE)"),
        (DbDriver::Sqlite, "PRAGMA main.journal_mode = WAL"),
        (DbDriver::Sqlite, "PRAGMA journal_mode = WAL; DELETE FROM t"),
        (DbDriver::Mysql, "SELECT 1 /*! ; DELETE FROM t */"),
        (DbDriver::Mysql, "SELECT 1 /*M! DELETE FROM t */"),
        (DbDriver::Mysql, "SELECT /* comment /*! x */ 1 */"),
        (DbDriver::Mysql, "SELECT * FROM t FOR UPDATE"),
        (DbDriver::Snowflake, "select system$cancel_query('x')"),
        (DbDriver::Snowflake, "select * from table(result_scan(last_query_id()))"),
    ] {
        assert!(!read_only_query(text, driver), "{driver:?}: {text}");
    }
    // The legacy cursor path stays as it was for finite paging.
    assert!(cursor_statement("SELECT * FROM t"));
    assert!(!cursor_statement("-- lead\nWITH x AS (SELECT 1) SELECT * FROM x"));
}

#[test]
fn hex_writes_two_upper_case_digits_per_byte() {
    assert_eq!(hex(&[]), "0x");
    let every: Vec<u8> = (0..=255).collect();
    let expected: String = every.iter().map(|b| format!("{b:02X}")).collect();
    assert_eq!(hex(&every), format!("0x{expected}"));
}

#[test]
fn capping_cells_bounds_a_page_and_reports_the_whole_length() {
    let wide = "x".repeat(1_000_000);
    let mut r = rows(vec![vec![Some("short".into()), Some(wide.clone()), None], vec![Some(wide), None, None]]);
    r.cap_cells(100);
    let size: usize = r.rows.iter().flatten().flatten().map(String::len).sum();
    assert_eq!(size, 5 + 100 + 100);
    assert_eq!(
        r.truncated,
        [
            TruncatedCell { row: 0, column: 1, length: 1_000_000, hash: fnv1a_utf16(&"x".repeat(1_000_000)) },
            TruncatedCell { row: 1, column: 0, length: 1_000_000, hash: fnv1a_utf16(&"x".repeat(1_000_000)) }
        ]
    );
    assert_eq!(r.rows[0][0].as_deref(), Some("short"));
    assert_eq!(r.rows[0][2], None);
}

#[test]
fn a_cut_cell_is_hashed_by_its_utf16_units() {
    // Fixed values: the client (`cutCells.ts`) computes the same hash to recognise a value it reads again.
    assert_eq!(fnv1a_utf16(""), 2_166_136_261);
    assert_eq!(fnv1a_utf16("a"), 3_826_002_220);
    assert_eq!(fnv1a_utf16("a😀b"), 2_412_414_209);
    assert_eq!(fnv1a_utf16("日本語日本語"), 2_778_669_755);
    assert_ne!(fnv1a_utf16(&"x".repeat(100)), fnv1a_utf16(&format!("{}y", "x".repeat(99))));
    let mut r = rows(vec![vec![Some("a😀b".into())]]);
    r.cap_cells(2);
    assert_eq!(r.truncated[0].hash, 2_412_414_209);
}

#[test]
fn capping_cells_keeps_values_at_or_under_the_limit_whole() {
    let mut r = rows(vec![vec![Some("abcd".into()), Some("😀😀".into()), Some("ééé".into())]]);
    // 4 units, 4 units (two pairs), 3 units in 6 bytes.
    r.cap_cells(4);
    assert!(r.truncated.is_empty());
    assert_eq!(r.rows[0][1].as_deref(), Some("😀😀"));
    r.cap_cells(3);
    assert_eq!(
        r.truncated,
        [
            TruncatedCell { row: 0, column: 0, length: 4, hash: fnv1a_utf16("abcd") },
            TruncatedCell { row: 0, column: 1, length: 4, hash: fnv1a_utf16("😀😀") }
        ]
    );
    assert_eq!(r.rows[0][2].as_deref(), Some("ééé"));
}

#[test]
fn capping_cells_never_splits_a_character_or_a_surrogate_pair() {
    // "a😀b": units a=1, 😀=2, b=1. A cut inside the pair falls back to before it.
    let mut r = rows(vec![vec![Some("a😀b".into()), Some("日本語日本語".into())]]);
    r.cap_cells(2);
    assert_eq!(r.rows[0][0].as_deref(), Some("a"));
    assert_eq!(r.rows[0][1].as_deref(), Some("日本"));
    assert_eq!(r.truncated[0].length, 4);
    assert_eq!(r.truncated[1].length, 6);
    // What is kept is a prefix of the whole value, measured in UTF-16 units.
    for (cut, whole) in [(&r.rows[0][0], "a😀b"), (&r.rows[0][1], "日本語日本語")] {
        assert!(whole.starts_with(cut.as_deref().unwrap()));
        assert!(cut.as_deref().unwrap().encode_utf16().count() <= 2);
    }
}

#[test]
fn postgres_read_only_guidance_identifies_what_the_pooler_rejected() {
    let rejected = "unsupported startup parameter in options: default_transaction_read_only";
    assert_eq!(postgres_read_only_hint(true, Some("08P01"), rejected), Some(PG_READ_ONLY_HINT));
    let direct = "unsupported startup parameter: default_transaction_read_only";
    assert_eq!(postgres_read_only_hint(true, Some("08P01"), direct), Some(PG_READ_ONLY_HINT));
    let options = postgres_read_only_hint(true, Some("08P01"), "unsupported startup parameter: options").unwrap();
    assert!(options.contains("rejects PostgreSQL startup options"));
    assert_eq!(postgres_read_only_hint(false, Some("08P01"), rejected), None);
    assert_eq!(postgres_read_only_hint(true, Some("28P01"), rejected), None);
    assert_eq!(postgres_read_only_hint(true, Some("08P01"), "unsupported startup parameter: extra_float_digits"), None);
}

#[test]
fn prefer_retries_without_tls_only_after_a_failed_handshake() {
    use std::io;
    // What a server limited to old TLS versions gives: rustls's alert inside the I/O error.
    let alert = rustls::Error::AlertReceived(rustls::AlertDescription::HandshakeFailure);
    assert!(tls_failed(&sqlx::Error::Io(io::Error::new(io::ErrorKind::InvalidData, alert))));
    assert!(tls_failed(&sqlx::Error::Tls("bad config".into())));
    // Unreachable servers, protocol errors and wrong passwords keep their error.
    assert!(!tls_failed(&sqlx::Error::Io(io::ErrorKind::ConnectionRefused.into())));
    assert!(!tls_failed(&sqlx::Error::Io(io::Error::new(io::ErrorKind::InvalidData, "eof"))));
    assert!(!tls_failed(&sqlx::Error::Protocol("OK_Packet too short".into())));
}

fn sqlserver_debug(ssl: DbSslMode) -> String {
    let mut config = tiberius::Config::new();
    apply_sqlserver_ssl(&mut config, ssl);
    format!("{config:?}")
}

#[test]
fn sqlserver_disable_does_not_require_tls() {
    let debug = sqlserver_debug(DbSslMode::Disable);
    assert!(debug.contains("encryption: NotSupported"), "{debug}");
    assert!(debug.contains("bypass: false"), "{debug}");
}

#[test]
fn sqlserver_prefer_trusts_the_server_certificate() {
    let debug = sqlserver_debug(DbSslMode::Prefer);
    assert!(debug.contains("encryption: Required"), "{debug}");
    assert!(debug.contains("bypass: true"), "{debug}");
}

#[test]
fn sqlserver_require_keeps_validated_tls() {
    let debug = sqlserver_debug(DbSslMode::Require);
    assert!(debug.contains("encryption: Required"), "{debug}");
    assert!(debug.contains("bypass: false"), "{debug}");
}

#[test]
fn discarded_sqlserver_connections_are_broken() {
    let manager = MssqlConnectionManager(tiberius::Config::new());
    assert!(manager.has_broken(&mut MssqlConnection(None, Context::new(None))));
}

#[tokio::test]
async fn sqlserver_connect_reports_io_errors() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = tiberius::Config::new();
    config.host("127.0.0.1");
    config.port(listener.local_addr().unwrap().port());
    drop(listener);
    let result = MssqlConnectionManager(config).connect().await;
    assert!(matches!(result, Err(tiberius::error::Error::Io { .. })));
}

#[test]
fn sqlserver_cells_preserve_values_and_nulls() {
    use std::borrow::Cow;
    use tiberius::time::{Date, DateTime, DateTime2, DateTimeOffset, SmallDateTime, Time};
    use tiberius::{ColumnData as C, ColumnType as T, Uuid, numeric::Numeric};
    let dt = DateTime2::new(Date::new(693_595), Time::new(1234567, 7));
    let cases = [
        (C::U8(Some(255)), "255"),
        (C::I16(Some(-123)), "-123"),
        (C::I32(Some(-456)), "-456"),
        (C::I64(Some(i64::MAX)), "9223372036854775807"),
        (C::F32(Some(1.25)), "1.25"),
        (C::F64(Some(1.25)), "1.25"),
        (C::Bit(Some(true)), "true"),
        (C::String(Some(Cow::Borrowed("hello"))), "hello"),
        (C::Binary(Some(Cow::Borrowed(&[0, 0xAB, 0xFF]))), "0x00ABFF"),
        (
            C::Guid(Some(Uuid::parse_str("ABCDEF01-2345-6789-ABCD-EF0123456789").unwrap())),
            "abcdef01-2345-6789-abcd-ef0123456789",
        ),
        (C::Numeric(Some(Numeric::new_with_scale(-123, 5))), "-0.00123"),
        (C::Numeric(Some(Numeric::new_with_scale(12300, 4))), "1.2300"),
        (C::Numeric(Some(Numeric::new_with_scale(10i128.pow(38) - 1, 0))), "99999999999999999999999999999999999999"),
        (C::Xml(Some(Cow::Owned(tiberius::xml::XmlData::new("<a/>")))), "<a/>"),
        (C::Date(Some(Date::new(0))), "0001-01-01"),
        (C::Date(Some(Date::new(3_652_058))), "9999-12-31"),
        (C::Time(Some(Time::new(452961234567, 7))), "12:34:56.1234567"),
        (C::DateTime(Some(DateTime::new(-1, 1))), "1899-12-31 00:00:00.003"),
        (C::DateTime(Some(DateTime::new(0, 2))), "1900-01-01 00:00:00.007"),
        (C::SmallDateTime(Some(SmallDateTime::new(0, 754))), "1900-01-01 12:34:00"),
        (C::DateTime2(Some(dt)), "1900-01-01 00:00:00.1234567"),
        (C::DateTimeOffset(Some(DateTimeOffset::new(dt, -60))), "1899-12-31 23:00:00.1234567-01:00"),
        (C::DateTimeOffset(Some(DateTimeOffset::new(dt, 330))), "1900-01-01 05:30:00.1234567+05:30"),
    ];
    for (cell, expected) in cases {
        assert_eq!(tiberius_cell(&cell, T::Null).as_deref(), Some(expected), "{cell:?}");
    }
    for cell in [
        C::U8(None),
        C::I16(None),
        C::I32(None),
        C::I64(None),
        C::F32(None),
        C::F64(None),
        C::Bit(None),
        C::String(None),
        C::Guid(None),
        C::Binary(None),
        C::Numeric(None),
        C::Xml(None),
        C::Date(None),
        C::Time(None),
        C::DateTime(None),
        C::SmallDateTime(None),
        C::DateTime2(None),
        C::DateTimeOffset(None),
    ] {
        assert_eq!(tiberius_cell(&cell, T::Null), None);
    }
    for ty in [T::Money, T::Money4] {
        for (v, expected) in [(0.0, "0.0000"), (1.2, "1.2000"), (-123.4567, "-123.4567"), (214748.3647, "214748.3647")]
        {
            assert_eq!(tiberius_cell(&C::F64(Some(v)), ty).as_deref(), Some(expected));
        }
        assert_eq!(tiberius_cell(&C::F64(None), ty), None);
    }
}

fn prop(name: &str, value: &str) -> DbProperty {
    DbProperty { name: name.into(), value: value.into() }
}

#[test]
fn postgres_options_become_runtime_parameters() {
    let s = DataSource {
        driver: DbDriver::Postgres,
        read_only: true,
        options: DbOptions {
            default_schema: "app, public".into(),
            time_zone: "Europe/Paris".into(),
            startup_script: "SET work_mem = '64MB'; select 1;".into(),
            ..Default::default()
        },
        properties: vec![prop("statement_timeout", "5s"), prop("application_name", "me"), prop("", "x")],
        ..Default::default()
    };
    let setup = Setup::of(&s).unwrap();
    let names: Vec<_> = setup.params.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["default_transaction_read_only", "search_path", "statement_timeout"]);
    assert_eq!(setup.application_name.as_deref(), Some("me"));
    // Set once connected: sqlx's startup `TimeZone=UTC` would override a startup option (#8792).
    assert_eq!(setup.statements, ["SET TIME ZONE 'Europe/Paris'", "SET work_mem = '64MB'", "select 1"]);
    let with_property = DataSource { properties: vec![prop("TimeZone", "Asia/Shanghai")], ..s };
    assert_eq!(
        Setup::of(&with_property).unwrap().statements,
        ["SET TIME ZONE 'Europe/Paris'", "SET TIME ZONE 'Asia/Shanghai'", "SET work_mem = '64MB'", "select 1"]
    );
}

#[test]
fn mysql_properties_become_session_variables() {
    let s = DataSource {
        driver: DbDriver::Mysql,
        read_only: true,
        properties: vec![
            prop("sql_mode", "ANSI_QUOTES"),
            prop("max_execution_time", "1000"),
            prop("charset", "utf8mb4"),
            prop("connect-timeout", "5"),
        ],
        ..Default::default()
    };
    let setup = Setup::of(&s).unwrap();
    assert_eq!(
        setup.statements,
        [
            "SET SESSION TRANSACTION READ ONLY",
            "SET SESSION sql_mode = 'ANSI_QUOTES'",
            "SET SESSION max_execution_time = 1000"
        ]
    );
    assert_eq!(setup.charset.as_deref(), Some("utf8mb4"));
    assert_eq!(setup.connect_timeout, Some(Duration::from_secs(5)));
    assert!(Setup::of(&DataSource { properties: vec![prop("a; drop", "1")], ..s.clone() }).is_err());
    assert!(Setup::of(&DataSource { properties: vec![prop("connect_timeout", "0")], ..s.clone() }).is_err());
    assert!(Setup::of(&DataSource { properties: vec![prop("connect_timeout", "soon")], ..s }).is_err());
}

#[test]
fn sqlite_properties_become_pragmas() {
    let s = DataSource { properties: vec![prop("cache_size", "-2000")], ..Default::default() };
    assert_eq!(Setup::of(&s).unwrap().params, [("cache_size".to_owned(), "-2000".to_owned())]);
}

#[test]
fn only_bytes_typed_values_are_binary() {
    // (type name as the driver reports it, the driver reads it as text, binary)
    let cases = [
        ("VARBINARY", false, true),
        ("BLOB", false, true),
        ("LONGBLOB", false, true),
        ("BINARY", false, true),
        // MySQL catalog columns (`utf8mb3_bin`) and `utf8mb4_bin` text: flagged BINARY.
        ("VARBINARY", true, false),
        ("BLOB", true, false),
        ("VARCHAR", true, false),
        ("TEXT", true, false),
        ("BYTEA", false, false),
        ("INT", false, false),
    ];
    for (name, text, binary) in cases {
        assert_eq!(binary_type(name, text), binary, "{name} text={text}");
    }
}

#[test]
fn catalog_bytes_are_names_and_grid_bytes_are_hex() {
    // `oi_数据` as MySQL sends it under `character_set_results = binary`.
    let name = "oi_数据".as_bytes().to_vec();
    assert_eq!(bytes_text(name.clone(), Cells::Text), "oi_数据");
    assert_eq!(bytes_text(name, Cells::Display), "oi_数据");
    assert_eq!(bytes_text(vec![0xCA, 0xFE], Cells::Display), "0xCAFE");
    assert_eq!(bytes_text(vec![b'a', 0xFF], Cells::Text), "a\u{FFFD}");
}

/// Speaks enough of the PostgreSQL wire protocol for a checkout (`SHOW search_path`, ping) and
/// for the cancel statement. No real server: the point is pool slots, not query results.
async fn fake_postgres(mut socket: tokio::net::TcpStream, cancel_statements: Arc<AtomicUsize>) -> std::io::Result<()> {
    socket.set_nodelay(true)?;
    let mut len_buf = [0u8; 4];
    socket.read_exact(&mut len_buf).await?;
    let startup_len = u32::from_be_bytes(len_buf) as usize;
    if !(8..=4096).contains(&startup_len) {
        return Ok(());
    }
    let mut startup = vec![0u8; startup_len - 4];
    socket.read_exact(&mut startup).await?;
    socket.write_all(&pg_startup_ok()).await?;
    socket.flush().await?;
    loop {
        let mut header = [0u8; 5];
        if socket.read_exact(&mut header).await.is_err() {
            return Ok(());
        }
        let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        if len < 4 {
            return Ok(());
        }
        let mut body = vec![0u8; len - 4];
        if socket.read_exact(&mut body).await.is_err() {
            return Ok(());
        }
        match header[0] {
            b'Q' => {
                let sql = String::from_utf8_lossy(body.strip_suffix(&[0u8]).unwrap_or(&body));
                if sql.contains("pg_cancel_backend") {
                    cancel_statements.fetch_add(1, Ordering::SeqCst);
                }
                socket.write_all(&pg_text_row("public")).await?;
                socket.flush().await?;
            }
            b'S' => {
                socket.write_all(&pg_msg(b'Z', b"I")).await?;
                socket.flush().await?;
            }
            b'X' => return Ok(()),
            _ => return Ok(()),
        }
    }
}

fn pg_msg(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(5 + body.len());
    out.push(tag);
    out.extend_from_slice(&(body.len() as u32 + 4).to_be_bytes());
    out.extend_from_slice(body);
    out
}

fn pg_startup_ok() -> Vec<u8> {
    let mut key = [0u8; 8];
    key[..4].copy_from_slice(&1u32.to_be_bytes());
    key[4..].copy_from_slice(&1u32.to_be_bytes());
    let mut out = pg_msg(b'R', &0i32.to_be_bytes());
    out.extend(pg_msg(b'K', &key));
    out.extend(pg_msg(b'Z', b"I"));
    out
}

fn pg_text_row(value: &str) -> Vec<u8> {
    pg_text_rows(&[value])
}

fn pg_text_rows(values: &[&str]) -> Vec<u8> {
    let mut desc = Vec::new();
    desc.extend_from_slice(&1u16.to_be_bytes());
    desc.extend_from_slice(b"result\0");
    desc.extend_from_slice(&0u32.to_be_bytes());
    desc.extend_from_slice(&0i16.to_be_bytes());
    desc.extend_from_slice(&25u32.to_be_bytes());
    desc.extend_from_slice(&(-1i16).to_be_bytes());
    desc.extend_from_slice(&(-1i32).to_be_bytes());
    desc.extend_from_slice(&0i16.to_be_bytes());
    let mut out = pg_msg(b'T', &desc);
    for value in values {
        let mut row = Vec::new();
        row.extend_from_slice(&1u16.to_be_bytes());
        row.extend_from_slice(&(value.len() as i32).to_be_bytes());
        row.extend_from_slice(value.as_bytes());
        out.extend(pg_msg(b'D', &row));
    }
    out.extend(pg_msg(b'C', b"SELECT 1\0"));
    out.extend(pg_msg(b'Z', b"I"));
    out
}

fn pg_command_ok() -> Vec<u8> {
    let mut out = pg_msg(b'C', b"SET\0");
    out.extend(pg_msg(b'Z', b"I"));
    out
}

/// A MySQL server that accepts any login and answers every query, passing its text on.
async fn fake_mysql(mut socket: tokio::net::TcpStream, queries: tokio::sync::mpsc::UnboundedSender<String>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn packet(sequence: u8, body: &[u8]) -> Vec<u8> {
        let mut out = (body.len() as u32).to_le_bytes()[..3].to_vec();
        out.push(sequence);
        out.extend_from_slice(body);
        out
    }
    async fn read(socket: &mut tokio::net::TcpStream) -> std::io::Result<Vec<u8>> {
        let len = socket.read_u32_le().await? & 0xff_ffff;
        let mut body = vec![0; len as usize];
        socket.read_exact(&mut body).await?;
        Ok(body)
    }
    const OK: &[u8] = &[0, 0, 0, 2, 0, 0, 0];
    const EOF: &[u8] = &[0xfe, 0, 0, 2, 0];

    // PROTOCOL_41, SECURE_CONNECTION and PLUGIN_AUTH.
    let mut hello = b"\x0a5.7.25-OceanBase-v3.2.4.7\0\x01\0\0\x0012345678\0\x00\x82\x2d\x02\0\x08\0\x15".to_vec();
    hello.extend([0; 10]);
    hello.extend(b"123456789012\0mysql_native_password\0");
    socket.write_all(&packet(0, &hello)).await.unwrap();
    read(&mut socket).await.unwrap();
    socket.write_all(&packet(2, OK)).await.unwrap();
    while let Ok(command) = read(&mut socket).await {
        let query = String::from_utf8_lossy(&command[1..]).into_owned();
        let reply = if query == "SELECT DATABASE()" {
            let column = b"\x03def\0\0\0\x0aDATABASE()\0\x0c\x2d\0\0\x01\0\0\xfd\0\0\0\0\0";
            let null_row: &[u8] = &[0xfb];
            [&[1][..], column, EOF, null_row, EOF]
                .iter()
                .enumerate()
                .flat_map(|(i, body)| packet(i as u8 + 1, body))
                .collect()
        } else {
            packet(1, OK)
        };
        let _ = queries.send(query);
        if socket.write_all(&reply).await.is_err() {
            return;
        }
    }
}

// OceanBase has no `SET a = b, NAMES c` (#14428).
#[tokio::test]
async fn mysql_names_are_a_statement_of_their_own() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sender, mut queries) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            tokio::spawn(fake_mysql(socket, sender.clone()));
        }
    });
    let source = DataSource {
        driver: DbDriver::Mysql,
        host: "127.0.0.1".into(),
        port: Some(port),
        user: "root".into(),
        ssl: DbSslMode::Disable,
        ..Default::default()
    };
    let _pool = Pool::connect(&source, None, None).await.unwrap();
    let mut sent = Vec::new();
    while let Ok(query) = queries.try_recv() {
        sent.push(query);
    }
    assert_eq!(sent, ["SET time_zone='+00:00';", "SET NAMES utf8mb4", "SELECT DATABASE()"]);
    assert_eq!(mysql_names(Some("latin1"), Some("latin1_bin")), "SET NAMES latin1 COLLATE latin1_bin");
}

/// Every pool slot is checked out. Cancel must open its own connection (`dedicated_connection`)
/// and return without waiting out `connection_timeout` on `Pool::get` / `Held::acquire`.
#[tokio::test]
async fn cancel_query_does_not_take_a_pool_slot_when_every_slot_is_held() {
    use tokio::net::TcpListener;

    const SLOTS: u32 = 2;
    // Long enough that a checkout blocked on a full pool fails the bound below.
    let blocked_for = Duration::from_secs(3);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let opened = Arc::new(AtomicUsize::new(0));
    let cancel_statements = Arc::new(AtomicUsize::new(0));
    let opened_task = Arc::clone(&opened);
    let cancel_task = Arc::clone(&cancel_statements);
    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else { return };
            opened_task.fetch_add(1, Ordering::SeqCst);
            let cancel_statements = Arc::clone(&cancel_task);
            tokio::spawn(async move {
                let _ = fake_postgres(socket, cancel_statements).await;
            });
        }
    });
    tokio::task::yield_now().await;

    let manager = PgManager {
        options: PostgresOptions {
            connection: PgConnectOptions::new()
                .host("127.0.0.1")
                .port(port)
                .username("postgres")
                .database("postgres")
                .ssl_mode(PgSslMode::Disable),
            read_only: PgReadOnly::Off,
            local_settings: Arc::<[String]>::from([]),
        },
        init: Arc::new(Vec::new()),
        timeout: blocked_for,
    };
    let inner = Bb8Pool::builder()
        .max_size(SLOTS)
        .connection_timeout(blocked_for)
        .retry_connection(false)
        .build_unchecked(manager);
    let pool = Pool::Postgres(ServerPool { inner, transaction_read_only: false, closed: AtomicBool::new(false) });
    let mut held = Vec::with_capacity(SLOTS as usize);
    for _ in 0..SLOTS {
        held.push(Held::acquire(&pool).await.unwrap_or_else(|e| panic!("checkout: {e}")));
    }
    assert_eq!(opened.load(Ordering::SeqCst), SLOTS as usize, "filling the pool opened one connection per slot");

    let started = Instant::now();
    pool.cancel_query("SELECT pg_cancel_backend(1)".into()).await;
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(1),
        "cancel waited {elapsed:?}; checking out a pooled connection blocks until the {blocked_for:?} timeout"
    );
    assert_eq!(
        opened.load(Ordering::SeqCst),
        SLOTS as usize + 1,
        "cancel must open a dedicated connection and not a pooled one"
    );
    assert_eq!(
        cancel_statements.load(Ordering::SeqCst),
        1,
        "the cancel statement never reached a connection outside the pool"
    );
    let Pool::Postgres(server) = &pool else { unreachable!("postgres pool") };
    let state = server.inner.state();
    assert_eq!(state.connections, SLOTS, "the dedicated connection took a pool slot");
    assert_eq!(state.idle_connections, 0, "a held slot was returned while cancel ran");
    drop(held);
}

/// Fake PostgreSQL that can leave a first page unread: a query tagged `undrained_page`
/// returns more rows than the page, and every accepted socket is counted.
async fn fake_postgres_pages(mut socket: tokio::net::TcpStream) -> std::io::Result<()> {
    socket.set_nodelay(true)?;
    let mut len_buf = [0u8; 4];
    socket.read_exact(&mut len_buf).await?;
    let startup_len = u32::from_be_bytes(len_buf) as usize;
    if !(8..=4096).contains(&startup_len) {
        return Ok(());
    }
    let mut startup = vec![0u8; startup_len - 4];
    socket.read_exact(&mut startup).await?;
    socket.write_all(&pg_startup_ok()).await?;
    socket.flush().await?;
    loop {
        let mut header = [0u8; 5];
        if socket.read_exact(&mut header).await.is_err() {
            return Ok(());
        }
        let len = u32::from_be_bytes([header[1], header[2], header[3], header[4]]) as usize;
        if len < 4 {
            return Ok(());
        }
        let mut body = vec![0u8; len - 4];
        if socket.read_exact(&mut body).await.is_err() {
            return Ok(());
        }
        match header[0] {
            b'Q' => {
                let sql = String::from_utf8_lossy(body.strip_suffix(&[0u8]).unwrap_or(&body));
                let reply = if sql.contains("undrained_page") {
                    pg_text_rows(&["keep", "leftover-a", "leftover-b", "leftover-c"])
                } else if sql.to_ascii_uppercase().contains("SHOW SEARCH_PATH") {
                    pg_text_row("public")
                } else if sql.to_ascii_uppercase().starts_with("SET ") {
                    pg_command_ok()
                } else {
                    pg_text_row("1")
                };
                socket.write_all(&reply).await?;
                socket.flush().await?;
            }
            b'S' => {
                socket.write_all(&pg_msg(b'Z', b"I")).await?;
                socket.flush().await?;
            }
            b'X' => return Ok(()),
            _ => return Ok(()),
        }
    }
}

async fn postgres_page_pool() -> (Pool, Arc<AtomicUsize>, u16) {
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let opened = Arc::new(AtomicUsize::new(0));
    let opened_task = Arc::clone(&opened);
    tokio::spawn(async move {
        loop {
            let Ok((socket, _)) = listener.accept().await else { return };
            opened_task.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let _ = fake_postgres_pages(socket).await;
            });
        }
    });
    tokio::task::yield_now().await;

    let manager = PgManager {
        options: PostgresOptions {
            connection: PgConnectOptions::new()
                .host("127.0.0.1")
                .port(port)
                .username("postgres")
                .database("postgres")
                .ssl_mode(PgSslMode::Disable),
            read_only: PgReadOnly::Off,
            local_settings: Arc::<[String]>::from([]),
        },
        init: Arc::new(Vec::new()),
        timeout: Duration::from_secs(5),
    };
    let inner = Bb8Pool::builder().max_size(1).connection_timeout(Duration::from_secs(5)).build_unchecked(manager);
    (Pool::Postgres(ServerPool { inner, transaction_read_only: false, closed: AtomicBool::new(false) }), opened, port)
}

/// After a first page is left unread, the ordinary pool must not hand that connection
/// to the next borrower (leftover rows or a protocol error from the previous stream).
#[tokio::test]
async fn undrained_first_page_is_not_reused_by_the_ordinary_pool() {
    let (pool, opened, port) = postgres_page_pool().await;
    let cancel = CancellationToken::new();
    let first = pool.execute_from("SELECT 'undrained_page'", 0, 1, &cancel).await.expect("first page");
    assert_eq!(first.rows, vec![vec![Some("keep".into())]]);
    assert!(first.has_more);
    assert_eq!(opened.load(Ordering::SeqCst), 1, "the first page opened one connection");

    let next = pool.execute("SELECT 1", 1, &cancel).await.expect("next query");
    assert_eq!(next.rows, vec![vec![Some("1".into())]], "next query saw leftover rows: {:?}", next.rows);
    assert_eq!(opened.load(Ordering::SeqCst), 2, "the undrained connection was returned to the pool and reused");

    // Selected-schema path in `DbManager::run_paged`: schema applied, then the same pool release.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let ssh = std::sync::Arc::new(ide_ssh::SshManager::new(root.join("ssh-passwords.json")));
    let db = crate::manager::DbManager::new(root.clone(), root.join("passwords.json"), root.join("history.json"), ssh);
    db.save_sources(vec![DataSource {
        id: "p".into(),
        name: "postgres".into(),
        driver: DbDriver::Postgres,
        host: "127.0.0.1".into(),
        port: Some(port),
        user: "postgres".into(),
        ssl: DbSslMode::Disable,
        ..Default::default()
    }])
    .await
    .unwrap();
    db.set_password("p", Some(String::new()), false).await.unwrap();
    let page = db.execute_from("p", "SELECT 'undrained_page'", 0, 1, &cancel, Some("app")).await.expect("schema page");
    assert_eq!(page.rows, vec![vec![Some("keep".into())]]);
    assert!(page.has_more);
    let opened_after_page = opened.load(Ordering::SeqCst);
    let after_schema = db.execute("p", "SELECT 1", 1, &cancel).await.expect("query after schema page");
    assert_eq!(
        after_schema.rows,
        vec![vec![Some("1".into())]],
        "schema path saw leftover rows: {:?}",
        after_schema.rows
    );
    assert_eq!(
        opened.load(Ordering::SeqCst),
        opened_after_page + 1,
        "the selected-schema path returned an undrained connection to the pool"
    );
}
