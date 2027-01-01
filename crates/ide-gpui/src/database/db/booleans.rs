//! PostgreSQL sends a boolean as `t` / `f`; the grid reads `true` / `false`, SQL and edits keep the stored value.

use ide_db::DbDriver;

fn is_boolean(driver: DbDriver, type_name: &str) -> bool {
    driver == DbDriver::Postgres && matches!(type_name.to_ascii_lowercase().as_str(), "bool" | "boolean")
}

/// A cell as the grid, a copy and an export show it.
pub fn shown<'a>(driver: DbDriver, type_name: &str, value: &'a str) -> &'a str {
    match value {
        "t" if is_boolean(driver, type_name) => "true",
        "f" if is_boolean(driver, type_name) => "false",
        _ => value,
    }
}

/// What is written for a value typed or pasted into such a cell; text that is no boolean stays.
pub fn written(driver: DbDriver, type_name: &str, value: String) -> String {
    if !is_boolean(driver, type_name) {
        return value;
    }
    match value.to_ascii_lowercase().as_str() {
        "true" | "t" | "1" => "t".into(),
        "false" | "f" | "0" => "f".into(),
        _ => value,
    }
}

/// The rows of a result as the grid shows them.
pub fn shown_rows(driver: DbDriver, types: &[String], rows: &[Vec<Option<String>>]) -> Vec<Vec<Option<String>>> {
    let cell = |(c, v): (usize, &Option<String>)| {
        v.as_deref().map(|v| shown(driver, types.get(c).map_or("", String::as_str), v).to_owned())
    };
    rows.iter().map(|r| r.iter().enumerate().map(cell).collect()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn only_postgres_booleans_read_as_words_and_are_written_as_letters() {
        use DbDriver::{Mysql, Postgres};
        assert_eq!([shown(Postgres, "bool", "t"), shown(Postgres, "BOOLEAN", "f")], ["true", "false"]);
        assert_eq!([shown(Postgres, "text", "t"), shown(Mysql, "bool", "t")], ["t", "t"]);
        assert_eq!(written(Postgres, "bool", "TRUE".into()), "t");
        assert_eq!(written(Postgres, "bool", "0".into()), "f");
        assert_eq!(written(Postgres, "bool", "maybe".into()), "maybe");
        assert_eq!(written(Postgres, "text", "true".into()), "true");
    }
}
