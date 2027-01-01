//! The result of a statement.

use crate::conn::fetch::Fetched;

pub use crate::model::{QueryResult, ResultColumn, TruncatedCell};
use std::time::Instant;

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
