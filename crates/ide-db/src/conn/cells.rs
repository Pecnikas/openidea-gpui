//! Values as text, and reading the rows of a result.

use crate::conn::errors::db_err;
use crate::conn::fetch::Fetched;
use crate::conn::result::ResultColumn;
use futures::StreamExt;
use ide_core::IdeResult;
use sqlx::{Column, ColumnIndex, Decode, Row, TypeInfo, ValueRef};
use std::time::Instant;

pub(super) fn format_hms(secs: u64, frac: u64, scale: u8) -> String {
    let (h, m, s) = (secs / 3600, (secs / 60) % 60, secs % 60);
    if scale == 0 || frac == 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        let frac = format!("{frac:0width$}", width = usize::from(scale));
        format!("{h:02}:{m:02}:{s:02}.{}", frac.trim_end_matches('0'))
    }
}

pub(super) fn format_time(t: tiberius::time::Time) -> String {
    let scale = t.scale().min(7);
    let div = 10u64.pow(u32::from(scale));
    format_hms(t.increments() / div, t.increments() % div, scale)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    // A table rather than `format!`: a page of blobs would allocate a string per byte.
    const DIGITS: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = String::with_capacity(2 + bytes.len() * 2);
    s.push_str("0x");
    for &b in bytes {
        s.push(DIGITS[usize::from(b >> 4)] as char);
        s.push(DIGITS[usize::from(b & 0x0F)] as char);
    }
    s
}

/// How [`cell`] shows a value whose bytes are not text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cells {
    /// Result grids: binary values as `0x…` hex.
    Display,
    /// Catalog queries: names and definitions, so bytes are read as UTF-8 whatever the
    /// column's type (MySQL flags `utf8mb3_bin` catalog columns BINARY, and sends every
    /// column as binary under `character_set_results = binary`).
    Text,
}

/// Whether a value of type `ty` is binary data (see [`binary_type`]).
fn is_binary<DB: sqlx::Database>(ty: &DB::TypeInfo) -> bool
where
    String: sqlx::Type<DB>,
{
    binary_type(ty.name(), <String as sqlx::Type<DB>>::compatible(ty))
}

/// A BLOB / BINARY type that the driver does not read as text: MySQL flags text in a
/// binary collation (`utf8mb4_bin`) BINARY too, and only the `binary` collation is bytes.
pub(super) fn binary_type(name: &str, text: bool) -> bool {
    let name = name.to_ascii_uppercase();
    (name.contains("BLOB") || name.contains("BINARY")) && !text
}

/// Bytes as text: UTF-8, else hex (grids) or with invalid sequences replaced (catalog names).
pub(crate) fn bytes_text(bytes: Vec<u8>, mode: Cells) -> String {
    match (String::from_utf8(bytes), mode) {
        (Ok(s), _) => s,
        (Err(e), Cells::Display) => hex(e.as_bytes()),
        (Err(e), Cells::Text) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    }
}

/// The text of column `i` of `row`.
pub(super) fn cell<R: Row>(row: &R, i: usize, mode: Cells) -> Option<String>
where
    usize: ColumnIndex<R>,
    String: sqlx::Type<R::Database>,
    for<'r> String: Decode<'r, R::Database>,
    for<'r> Vec<u8>: Decode<'r, R::Database>,
{
    let raw = row.try_get_raw(i).ok()?;
    if raw.is_null() {
        return None;
    }
    if mode == Cells::Display && is_binary::<R::Database>(&raw.type_info()) {
        return <Vec<u8> as Decode<R::Database>>::decode(raw).ok().map(|b| hex(&b));
    }
    match <String as Decode<R::Database>>::decode(raw) {
        Ok(s) => Some(s),
        Err(_) => {
            let raw = row.try_get_raw(i).ok()?;
            <Vec<u8> as Decode<R::Database>>::decode(raw).ok().map(|b| bytes_text(b, mode))
        }
    }
}

fn result_columns<R: Row>(row: &R) -> Vec<ResultColumn> {
    row.columns()
        .iter()
        .map(|c| ResultColumn { name: c.name().to_owned(), type_name: c.type_info().name().to_owned() })
        .collect()
}

/// How far a statement's stream has been read: the columns seen so far, and the row that
/// showed more were coming, which the next read starts with.
pub(crate) struct Reader<R> {
    columns: Vec<ResultColumn>,
    carry: Option<R>,
}

impl<R> Default for Reader<R> {
    fn default() -> Self {
        Self { columns: Vec::new(), carry: None }
    }
}

#[cfg(test)]
thread_local! {
    /// Rows pulled from statement streams on this thread (tests count what paging reads).
    pub(crate) static ROWS_PULLED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Reads on from `stream`: past the next `skip` rows without decoding them, then keeping at
/// most `max` rows with their cells read as `mode`. `rows_affected` reads a command's count.
pub(super) async fn drain<S, D, R>(
    stream: &mut S,
    reader: &mut Reader<R>,
    skip: usize,
    max: usize,
    mode: Cells,
    rows_affected: impl Fn(&D) -> u64,
) -> IdeResult<Fetched>
where
    S: futures::Stream<Item = Result<sqlx::Either<D, R>, sqlx::Error>> + Unpin,
    R: Row,
    usize: ColumnIndex<R>,
    String: sqlx::Type<R::Database>,
    for<'r> String: Decode<'r, R::Database>,
    for<'r> Vec<u8>: Decode<'r, R::Database>,
{
    let mut rows: Vec<Vec<Option<String>>> = Vec::new();
    let mut affected: Option<u64> = None;
    let mut has_more = false;
    let mut first: Option<Instant> = None;
    let mut to_skip = skip;
    loop {
        let item = match reader.carry.take() {
            Some(row) => Ok(sqlx::Either::Right(row)),
            None => match stream.next().await {
                Some(item) => {
                    #[cfg(test)]
                    if matches!(item, Ok(sqlx::Either::Right(_))) {
                        ROWS_PULLED.with(|n| n.set(n.get() + 1));
                    }
                    item
                }
                None => break,
            },
        };
        first.get_or_insert_with(Instant::now);
        match item {
            Ok(sqlx::Either::Left(done)) => affected = Some(affected.unwrap_or(0) + rows_affected(&done)),
            Ok(sqlx::Either::Right(row)) => {
                if reader.columns.is_empty() {
                    reader.columns = result_columns(&row);
                }
                if to_skip > 0 {
                    to_skip -= 1;
                    continue;
                }
                if rows.len() >= max {
                    reader.carry = Some(row);
                    has_more = true;
                    break;
                }
                rows.push((0..row.len()).map(|i| cell(&row, i, mode)).collect());
            }
            Err(e) => return Err(db_err(e)),
        }
    }
    Ok((reader.columns.clone(), rows, affected, has_more, first))
}
