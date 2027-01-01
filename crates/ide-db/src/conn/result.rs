//! The result of a statement.

use crate::conn::fetch::Fetched;

use serde::{Deserialize, Serialize};
use specta::Type;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbResultColumn")]
pub struct ResultColumn {
    pub name: String,
    pub type_name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbQueryResult")]
pub struct QueryResult {
    pub statement: String,
    pub columns: Vec<ResultColumn>,
    /// Cell text; `None` is SQL NULL. Binary values are `0x…` hex.
    pub rows: Vec<Vec<Option<String>>>,
    /// Rows changed by a DML statement (`None` for queries).
    pub affected: Option<f64>,
    /// More rows exist beyond the limit.
    pub has_more: bool,
    pub elapsed_ms: f64,
    /// Until the server's first answer; the rest of `elapsed_ms` is fetching.
    pub execution_ms: f64,
    /// Cells of `rows` cut short by [`QueryResult::cap_cells`], in row order.
    pub truncated: Vec<TruncatedCell>,
}

/// A cell of a [`QueryResult`] whose text was cut to a prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbTruncatedCell")]
pub struct TruncatedCell {
    pub row: u32,
    pub column: u32,
    /// Length of the whole value in UTF-16 code units (what a JavaScript string counts).
    pub length: u32,
    /// FNV-1a (32 bits) of the whole value's UTF-16 code units, each taken as one 16-bit step,
    /// so a client that reads the value again can tell whether it is the one that was cut.
    pub hash: u32,
}

impl TruncatedCell {
    /// Whether `text` is the whole value this cell was cut from.
    pub fn is_whole(&self, text: &str) -> bool {
        text.encode_utf16().count() as u32 == self.length && fnv1a_utf16(text) == self.hash
    }
}

/// FNV-1a over UTF-16 code units, one step per unit (the same on the client: see `cutCells.ts`).
pub(super) fn fnv1a_utf16(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    let mut pair = [0u16; 2];
    for ch in text.chars() {
        for unit in ch.encode_utf16(&mut pair) {
            hash = (hash ^ u32::from(*unit)).wrapping_mul(0x0100_0193);
        }
    }
    hash
}

impl QueryResult {
    /// Cuts every cell longer than `limit` UTF-16 code units to its first `limit` (never inside a
    /// surrogate pair) and lists it in `truncated`, so a page's size no longer depends on how
    /// wide its values are. The full value is read again, one row at a time, when it is needed.
    pub fn cap_cells(&mut self, limit: usize) {
        for (r, row) in self.rows.iter_mut().enumerate() {
            for (c, cell) in row.iter_mut().enumerate() {
                let Some(text) = cell else { continue };
                // A UTF-16 length never exceeds the UTF-8 one.
                if text.len() <= limit {
                    continue;
                }
                let mut units = 0;
                let mut cut = text.len();
                for (at, ch) in text.char_indices() {
                    if units + ch.len_utf16() > limit && cut == text.len() {
                        cut = at;
                    }
                    units += ch.len_utf16();
                }
                if units <= limit {
                    continue;
                }
                let hash = fnv1a_utf16(text);
                text.truncate(cut);
                self.truncated.push(TruncatedCell { row: r as u32, column: c as u32, length: units as u32, hash });
            }
        }
    }
}

/// A [`QueryResult`] of what `fetched` read of `sql`, run since `started`.
pub(crate) fn query_result(sql: &str, fetched: Fetched, started: Instant) -> QueryResult {
    let (columns, rows, affected, has_more, first) = fetched;
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    QueryResult {
        statement: sql.to_owned(),
        affected: if columns.is_empty() { Some(affected.unwrap_or(0) as f64) } else { None },
        columns,
        rows,
        has_more,
        elapsed_ms,
        execution_ms: first.map_or(elapsed_ms, |t| t.duration_since(started).as_secs_f64() * 1000.0),
        truncated: Vec::new(),
    }
}
