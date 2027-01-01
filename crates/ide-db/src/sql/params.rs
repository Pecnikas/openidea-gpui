//! Query parameters of console statements (`:id`, `?`, `?1`, `@name`, `$1`), filled in before the statement runs: each
//! value is inserted as SQL text, so strings carry their quotes. A name has one value; every bare `?` has its own.

use crate::DbDriver;
use crate::sql::format::Dialect;
use crate::sql::format::lexer::{Kind, lex};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    /// What the user is asked for, and the key of its value (`:id`, `?2`).
    pub name: String,
    /// Where it stands, in characters.
    pub range: Range<usize>,
    /// A bare `?`, numbered in order.
    pub positional: bool,
}

/// `{name:Type}` of ClickHouse.
fn typed(name: &str) -> bool {
    let Some((name, kind)) = name.strip_prefix('{').and_then(|n| n.strip_suffix('}')).and_then(|n| n.split_once(':'))
    else {
        return false;
    };
    let name = name.trim_end();
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !kind.trim().is_empty()
        && !kind.contains(['{', '}'])
}

/// The parameters of `text`; a bare `?` is numbered from `numbered + 1` (what the statements before it hold).
pub fn find_params(text: &str, dialect: Dialect, numbered: usize) -> Vec<Param> {
    let chars: Vec<char> = text.chars().collect();
    let mut items = lex(&chars, dialect);
    items.retain(|i| i.kind != Kind::Comment);
    let Dialect::Db(driver) = dialect else { return found(&chars, &items, None, numbered) };
    if driver == DbDriver::Mongodb { Vec::new() } else { found(&chars, &items, Some(driver), numbered) }
}

fn found(
    chars: &[char],
    items: &[crate::sql::format::lexer::Item],
    driver: Option<DbDriver>,
    numbered: usize,
) -> Vec<Param> {
    let is = |d: DbDriver| driver == Some(d);
    let trigger = is(DbDriver::Oracle) && items.iter().any(|i| i.text.eq_ignore_ascii_case("trigger"));
    let prepares = is(DbDriver::Postgres) && items.first().is_some_and(|i| i.upper == "PREPARE");
    let (mut out, mut positional, mut typed_end) = (Vec::new(), numbered, 0);
    for (i, item) in items.iter().enumerate() {
        if item.from < typed_end {
            continue;
        }
        if is(DbDriver::Clickhouse)
            && item.is("{")
            && let Some(end) = items[i + 1..].iter().find(|e| e.is("}"))
        {
            let name: String = chars[item.from..end.to].iter().collect();
            if typed(&name) {
                out.push(Param { name, range: item.from..end.to, positional: false });
                typed_end = end.to;
                continue;
            }
        }
        if item.kind == Kind::Param {
            let at = item.text.starts_with('@');
            let own = match driver {
                // Session variables, a script's own locals, `EXEC`'s argument names, PostgreSQL's absolute value and
                // Oracle's database links.
                Some(DbDriver::Mysql | DbDriver::SqlServer | DbDriver::Postgres) => at,
                // In a trigger `:new` and `:old` are the row's own values.
                Some(DbDriver::Oracle) => {
                    at || trigger && [":new", ":old"].iter().any(|n| item.text.eq_ignore_ascii_case(n))
                }
                // Stages, `$1` columns, session variables and `file://` locations.
                Some(DbDriver::Snowflake) => at || item.text.starts_with('$') || item.text.contains("://"),
                _ => false,
            };
            // The upper bound of an array slice (`a[1:n]`), and what PREPARE leaves open.
            let slice = is(DbDriver::Postgres)
                && item.text.starts_with(':')
                && i > 0
                && items[i - 1].to == item.from
                && (matches!(items[i - 1].kind, Kind::Word | Kind::Quoted | Kind::Number)
                    || [")", "]"].iter().any(|p| items[i - 1].is(p)));
            let own = own || slice || prepares && item.text.starts_with('$');
            if !own && !(i > 0 && items[i - 1].text == "@") {
                out.push(Param { name: item.text.clone(), range: item.from..item.to, positional: false });
            }
        } else if item.is("?") && !is(DbDriver::Postgres) {
            // PostgreSQL's `?` is a jsonb operator; its parameters are `$1`.
            match items.get(i + 1).filter(|n| n.kind == Kind::Number && n.from == item.to) {
                Some(n) => out.push(Param { name: format!("?{}", n.text), range: item.from..n.to, positional: false }),
                None => {
                    positional += 1;
                    out.push(Param { name: format!("?{positional}"), range: item.from..item.to, positional: true });
                }
            }
        }
    }
    out
}

/// `text` with each parameter replaced by its value; one without a value is `NULL`.
pub fn bind_params(text: &str, params: &[Param], values: &HashMap<String, String>) -> String {
    let chars: Vec<char> = text.chars().collect();
    let (mut out, mut at) = (String::new(), 0);
    for p in params {
        out.extend(&chars[at..p.range.start]);
        let value = values.get(&p.name).map_or("", |v| v.trim());
        out.push_str(if value.is_empty() { "NULL" } else { value });
        at = p.range.end;
    }
    out.extend(&chars[at..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names_after(sql: &str, driver: DbDriver, numbered: usize) -> Vec<String> {
        find_params(sql, Dialect::Db(driver), numbered).into_iter().map(|p| p.name).collect()
    }

    fn names(sql: &str, driver: DbDriver) -> Vec<String> {
        names_after(sql, driver, 0)
    }

    fn bound(sql: &str, driver: DbDriver, values: &[(&str, &str)]) -> String {
        let values = values.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        bind_params(sql, &find_params(sql, Dialect::Db(driver), 0), &values)
    }

    const NONE: [&str; 0] = [];

    #[test]
    fn parameters_are_found_per_dialect_and_bound() {
        use DbDriver::{Clickhouse, Jdbc, Mysql, Postgres, Sqlite};
        let sql = "select * from t where a = :id and b = ? and c = ?3 and d = @x and e = '?' -- ?";
        assert_eq!(names(sql, Sqlite), [":id", "?1", "?3", "@x"]);
        assert_eq!(names_after("select * from t where a = ? and b = ?", Sqlite, 2), ["?3", "?4"]);
        assert_eq!(names("select @x := 1, @@version, ? from t", Mysql), ["?1"]);
        assert_eq!(names("select j ? 'k', $1, a::int from t where b = :name", Postgres), ["$1", ":name"]);
        assert_eq!(names("select * from t where a = @id", Jdbc), ["@id"]);
        assert_eq!(
            bound("update t set é = :v where id = :id and b = :v", Sqlite, &[(":v", "'x'"), (":id", " 3 ")]),
            "update t set é = 'x' where id = 3 and b = 'x'"
        );
        assert_eq!(bound("select ?", Sqlite, &[]), "select NULL");
        let sql = "select {value:UInt64}, {label: Nullable(String)}, '{skip:String}'";
        assert_eq!(names(sql, Clickhouse), ["{value:UInt64}", "{label: Nullable(String)}"]);
        assert_eq!(
            bound(sql, Clickhouse, &[("{value:UInt64}", "12"), ("{label: Nullable(String)}", "'test'")]),
            "select 12, 'test', '{skip:String}'"
        );
    }

    #[test]
    fn what_a_dialect_writes_like_a_parameter_is_left_alone() {
        use DbDriver::{Mongodb, Oracle, Postgres, Snowflake, SqlServer, Sqlite};
        let sql = "SELECT src:customer.name::string, $1 FROM @my_stage/path (FILE_FORMAT => 'ff') t WHERE x = :id";
        assert_eq!(bound(sql, Snowflake, &[(":id", "7")]), sql.replace(":id", "7"));
        let sql = "select src:a.b, \"V\":k, f(x):y, a[0]:z, {'k':v}, $1, $var, t.$2 from @~/dir, @%tbl, @db.sch.stg t \
                   where a = $$ :no ? $$ and b = 'it\\'s :no' // :no ?\n";
        assert_eq!(names(sql, Snowflake), NONE);
        assert_eq!(names("select 1 where a = ? and b=:name and c in (:x, ?)", Snowflake), ["?1", ":name", ":x", "?2"]);

        assert_eq!(names("DECLARE @a int = 1;\nSELECT @a AS A;\nSELECT @a + 1 AS B;", SqlServer), NONE);
        assert_eq!(names("EXEC dbo.MyProc @planningId = @id; select @@rowcount", SqlServer), NONE);
        assert_eq!(names("select * from t where a = :id", SqlServer), [":id"]);

        assert_eq!(names("select @amount from accounts where balance < 0", Postgres), NONE);
        assert_eq!(names("select a[1:n], a[lo:hi], a[f(1):n], b[:id] from t", Postgres), [":id"]);
        assert_eq!(names("prepare p as select $1", Postgres), NONE);
        assert_eq!(names("select $1", Postgres), ["$1"]);
        assert_eq!(names("select * from sales.orders@remote where id = 1", Oracle), NONE);

        let trigger =
            "create trigger t before insert on users for each row begin :new.id := coalesce(:NEW.id, 1); end;";
        assert_eq!(names(trigger, Oracle), NONE);
        assert_eq!(names("begin :new_id := 1; end;", Oracle), [":new_id"]);
        assert_eq!(names("select * from t where a = :new", Oracle), [":new"]);
        assert_eq!(names("select * from t where a = :new", Sqlite), [":new"]);
        assert_eq!(names("db.t.find({ a: x ? 1 : 2 })", Mongodb), NONE);
    }
}
