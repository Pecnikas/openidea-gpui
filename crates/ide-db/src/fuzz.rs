//! What the fuzz targets in `fuzz/` run, one function for each; the test replays their saved inputs.

use crate::engine::jdbc;
use crate::{DbDriver, assist, conn, split, unsafe_sql};

const DRIVERS: [DbDriver; 9] = [
    DbDriver::Sqlite,
    DbDriver::Postgres,
    DbDriver::Mysql,
    DbDriver::SqlServer,
    DbDriver::Clickhouse,
    DbDriver::Oracle,
    DbDriver::Snowflake,
    DbDriver::Mongodb,
    DbDriver::Jdbc,
];

/// The first byte picks the database. Every statement lies in the text, after the one before it.
pub fn sql(data: &[u8]) {
    let Some((driver, text)) = data.split_first() else { return };
    let driver = DRIVERS[usize::from(*driver) % DRIVERS.len()];
    let text = String::from_utf8_lossy(text);
    let units = text.encode_utf16().count() as u32;
    let mut last = 0;
    for statement in split::split(&text, driver) {
        assert!(last <= statement.from && statement.from <= statement.to && statement.to <= units);
        last = statement.to;
        unsafe_sql::unsafe_statement(&statement.text, driver);
        conn::read_only_query(&statement.text, driver);
    }
    assist::lex(&text, driver);
    assist::in_string(&text, 0..text.len(), driver);
}

pub fn jdbc(data: &[u8]) {
    let _ = jdbc::decode(data, "", 0.0);
}

#[cfg(test)]
#[path = "../../../fuzz/replay.rs"]
mod replay;

#[test]
fn saved_inputs_are_read() {
    replay::replay(&[("sql", sql), ("jdbc", jdbc)]);
}

#[test]
fn deep_nesting_is_read_or_refused() {
    replay::nested(&[("sql", sql, 9)]);
}
