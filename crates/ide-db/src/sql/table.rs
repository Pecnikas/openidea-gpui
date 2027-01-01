//! Pages and row edits of a table.

use super::{qualified, quote_ident, quote_literal};
use crate::source::DbDriver;
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbSortKey")]
pub struct SortKey {
    pub column: String,
    pub descending: bool,
}

pub(crate) fn table_select(
    qualified_name: &str,
    filter: Option<&str>,
    sort: &[SortKey],
    quote: impl Fn(&str) -> String,
) -> String {
    let mut sql = format!("SELECT * FROM {}", qualified_name);
    if let Some(f) = filter.map(str::trim).filter(|f| !f.is_empty()) {
        let mut f = f.strip_prefix("WHERE ").or_else(|| f.strip_prefix("where ")).unwrap_or(f);
        if let Some(i) = f.find(';') {
            f = &f[..i];
        }
        f = f.trim();
        if !f.is_empty() {
            sql.push_str(&format!(" WHERE {f}"));
        }
    }
    if !sort.is_empty() {
        let keys: Vec<String> =
            sort.iter().map(|k| format!("{}{}", quote(&k.column), if k.descending { " DESC" } else { "" })).collect();
        sql.push_str(&format!(" ORDER BY {}", keys.join(", ")));
    }
    sql
}

/// One page of a table: `limit + 1` rows so the caller knows whether more exist.
pub fn table_page(
    driver: DbDriver,
    schema: &str,
    table: &str,
    filter: Option<&str>,
    sort: &[SortKey],
    offset: u64,
    limit: u64,
) -> String {
    let mut sql = table_select(&qualified(driver, schema, table), filter, sort, |name| quote_ident(driver, name));
    if driver == DbDriver::SqlServer {
        if sort.is_empty() {
            sql.push_str(" ORDER BY (SELECT 1)");
        }
        sql.push_str(&format!(" OFFSET {offset} ROWS FETCH NEXT {} ROWS ONLY", limit + 1));
    } else if driver == DbDriver::Oracle {
        sql.push_str(&format!(" OFFSET {offset} ROWS FETCH FIRST {} ROWS ONLY", limit + 1));
    } else {
        sql.push_str(&format!(" LIMIT {} OFFSET {offset}", limit + 1));
    }
    sql
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "DbCellValue")]
pub struct CellValue {
    pub column: String,
    /// `None` is SQL NULL.
    pub value: Option<String>,
}

/// A pending change of the table editor. `key` identifies the row: its primary
/// key columns with their original values.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum DbRowEdit {
    Update { key: Vec<CellValue>, values: Vec<CellValue> },
    Insert { values: Vec<CellValue> },
    Delete { key: Vec<CellValue> },
}

/// Whether a column of type `data_type` (as [`columns`] lists it) holds bytes that the grid
/// shows as `0x…` hex. PostgreSQL shows `bytea` as its own `\x…` input text.
pub fn binary_column(driver: DbDriver, data_type: &str) -> bool {
    let t = data_type.to_ascii_lowercase();
    match driver {
        DbDriver::Sqlite => t.contains("blob"),
        DbDriver::Mysql => t.contains("blob") || t.contains("binary"),
        DbDriver::SqlServer => {
            matches!(t.split('(').next(), Some("binary" | "varbinary" | "image" | "timestamp" | "rowversion"))
        }
        _ => false,
    }
}

/// The literal of `value` for a column: the bytes of a `0x…` hex value in a binary column, else text.
fn column_literal(driver: DbDriver, column: &str, value: &str, binary: &[String]) -> String {
    let hex = value.strip_prefix("0x").or_else(|| value.strip_prefix("0X"));
    match hex {
        Some(hex)
            if hex.len() % 2 == 0
                && hex.bytes().all(|b| b.is_ascii_hexdigit())
                && binary.iter().any(|b| b.eq_ignore_ascii_case(column)) =>
        {
            if driver == DbDriver::SqlServer {
                format!("0x{hex}")
            } else {
                format!("X'{hex}'")
            }
        }
        _ => quote_literal(driver, value),
    }
}

fn where_key(driver: DbDriver, key: &[CellValue], binary: &[String]) -> String {
    key.iter()
        .map(|c| match &c.value {
            Some(v) => format!("{} = {}", quote_ident(driver, &c.column), column_literal(driver, &c.column, v, binary)),
            None => format!("{} IS NULL", quote_ident(driver, &c.column)),
        })
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// The DML statement for `edit`. Values are written as quoted literals, which every supported
/// database coerces to the column type, except the `0x…` hex of the `binary` columns: their bytes.
pub fn edit_statement(
    driver: DbDriver,
    schema: &str,
    table: &str,
    edit: &DbRowEdit,
    binary: &[String],
) -> Result<String, String> {
    if driver == DbDriver::Jdbc {
        return Err("Custom JDBC table editing is unsupported".into());
    }
    if driver == DbDriver::Clickhouse {
        return Err("ClickHouse table editing is unsupported: primary keys do not uniquely identify rows and edits require transactions".into());
    }
    let target = qualified(driver, schema, table);
    let literal = |c: &CellValue| {
        c.value.as_deref().map_or_else(|| "NULL".to_owned(), |v| column_literal(driver, &c.column, v, binary))
    };
    match edit {
        DbRowEdit::Update { key, values } => {
            if key.is_empty() {
                return Err("rows can only be updated in tables with a primary key".into());
            }
            if values.is_empty() {
                return Err("nothing to update".into());
            }
            let set: Vec<String> =
                values.iter().map(|c| format!("{} = {}", quote_ident(driver, &c.column), literal(c))).collect();
            Ok(format!("UPDATE {target} SET {} WHERE {}", set.join(", "), where_key(driver, key, binary)))
        }
        DbRowEdit::Insert { values } => {
            if values.is_empty() {
                return Ok(match driver {
                    DbDriver::Mysql => format!("INSERT INTO {target} () VALUES ()"),
                    // Oracle has no DEFAULT VALUES; without columns there is nothing to insert.
                    DbDriver::Oracle => return Err("Oracle needs at least one column value to insert".into()),
                    DbDriver::Snowflake => {
                        return Err("Snowflake needs at least one column value to insert".into());
                    }
                    _ => format!("INSERT INTO {target} DEFAULT VALUES"),
                });
            }
            let cols: Vec<String> = values.iter().map(|c| quote_ident(driver, &c.column)).collect();
            let vals: Vec<String> = values.iter().map(literal).collect();
            Ok(format!("INSERT INTO {target} ({}) VALUES ({})", cols.join(", "), vals.join(", ")))
        }
        DbRowEdit::Delete { key } => {
            if key.is_empty() {
                return Err("rows can only be deleted in tables with a primary key".into());
            }
            Ok(format!("DELETE FROM {target} WHERE {}", where_key(driver, key, binary)))
        }
    }
}
