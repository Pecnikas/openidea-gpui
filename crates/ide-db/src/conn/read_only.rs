//! Whether a statement only reads, by its text.

use crate::conn::lease::{context_may_change, looks_like_query};
use crate::source::DbDriver;

/// Whether the pages of `sql`'s result can be read by a cursor (see [`cursor`]): a query that
/// leaves the session as it was.
pub(crate) fn cursor_statement(sql: &str) -> bool {
    looks_like_query(sql) && !context_may_change(sql)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadOnly {
    Query,
    SqlitePragma,
}

/// Whether re-running `sql` only reads, using the same lexical rules as the client's
/// `isReadOnlyQuery` (comments, literals and quoted identifiers are skipped).
pub(crate) fn read_only_query(sql: &str, driver: DbDriver) -> bool {
    read_only_kind(sql, driver).is_some()
}

/// Whether `sql` is a SQLite metadata PRAGMA from the read-only whitelist.
pub(crate) fn sqlite_read_only_pragma(sql: &str) -> bool {
    read_only_kind(sql, DbDriver::Sqlite) == Some(ReadOnly::SqlitePragma)
}

fn read_only_kind(sql: &str, driver: DbDriver) -> Option<ReadOnly> {
    if driver == DbDriver::Mysql && crate::sql::split::mysql_guard(sql).is_err() {
        return None;
    }
    let statements = crate::sql::split::split(sql, driver);
    if statements.len() != 1 {
        return None;
    }
    let chars: Vec<char> = statements[0].text.chars().collect();
    let mut i = 0;
    let mut first: Option<String> = None;
    let mut words: Vec<String> = Vec::new();
    let mut has_equals = false;
    let mut dots: Vec<usize> = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        let next = chars.get(i + 1).copied();
        if c == '-' && next == Some('-') && (driver != DbDriver::Mysql || mysql_dash_comment(chars.get(i + 2).copied()))
        {
            i = skip_line_comment(&chars, i + 2);
            continue;
        }
        if c == '#' && driver == DbDriver::Mysql {
            i = skip_line_comment(&chars, i + 1);
            continue;
        }
        if c == '/' && next == Some('/') && driver == DbDriver::Snowflake {
            i = skip_line_comment(&chars, i + 2);
            continue;
        }
        if c == '/' && next == Some('*') {
            i = skip_block_comment(&chars, i + 2, matches!(driver, DbDriver::Postgres | DbDriver::SqlServer));
            continue;
        }
        if c == '$'
            && driver == DbDriver::Postgres
            && let Some(end) = dollar_quote_end(&chars, i)
        {
            first.as_ref()?;
            i = end;
            continue;
        }
        if c == '$' && driver == DbDriver::Snowflake && next == Some('$') {
            first.as_ref()?;
            i = find_pair(&chars, i + 2, '$', '$').unwrap_or(chars.len());
            continue;
        }
        if (c == 'E' || c == 'e') && driver == DbDriver::Postgres && next == Some('\'') {
            first.as_ref()?;
            i = skip_quoted(&chars, i + 1, '\'', true);
            continue;
        }
        if c == '\'' || c == '"' {
            first.as_ref()?;
            let backslash = matches!(driver, DbDriver::Mysql | DbDriver::Clickhouse)
                || (c == '\'' && driver == DbDriver::Snowflake);
            i = skip_quoted(&chars, i, c, backslash);
            continue;
        }
        if c == '`' && matches!(driver, DbDriver::Mysql | DbDriver::Clickhouse | DbDriver::Sqlite) {
            first.as_ref()?;
            i = skip_quoted(&chars, i, '`', driver == DbDriver::Clickhouse);
            continue;
        }
        if c == '[' && matches!(driver, DbDriver::Sqlite | DbDriver::SqlServer) {
            first.as_ref()?;
            i = skip_bracket(&chars, i, driver == DbDriver::SqlServer);
            continue;
        }
        if c == '@' && driver == DbDriver::Snowflake && next.is_some_and(is_stage_start) {
            first.as_ref()?;
            i = skip_stage(&chars, i);
            continue;
        }
        if c == '(' {
            i += 1;
            continue;
        }
        if matches!(c, '?' | ':' | '@')
            && next.is_some_and(|n| n.is_alphabetic() || n == '_')
            && !(c == ':' && i.checked_sub(1).and_then(|p| chars.get(p)) == Some(&':'))
        {
            // A bound parameter's name is not a SQL word (the client lexer reads it as one token).
            first.as_ref()?;
            i += 1;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
            }
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_' || chars[i] == '$') {
                i += 1;
            }
            if driver == DbDriver::Snowflake && location_follows(&chars, i) {
                i = skip_stage(&chars, i);
                first.as_ref()?;
                continue;
            }
            let word: String = chars[start..i].iter().collect::<String>().to_ascii_uppercase();
            if first.is_none() {
                first = Some(word.clone());
            }
            words.push(word);
            continue;
        }
        first.as_ref()?;
        if c == '=' {
            has_equals = true;
        } else if c == '.' {
            dots.push(words.len());
        }
        i += 1;
    }
    let first = first?;
    let forbidden = words.iter().any(|word| {
        matches!(
            word.as_str(),
            "INSERT"
                | "UPDATE"
                | "DELETE"
                | "MERGE"
                | "INTO"
                | "NEXTVAL"
                | "SETVAL"
                | "SET_CONFIG"
                | "CALL"
                | "EXEC"
                | "EXECUTE"
        ) || (driver == DbDriver::Snowflake
            && (word.starts_with("SYSTEM$") || word == "LAST_QUERY_ID" || word == "RESULT_SCAN"))
    });
    if first == "PRAGMA" {
        if driver != DbDriver::Sqlite || has_equals || forbidden {
            return None;
        }
        let name = if dots.contains(&2) { words.get(2) } else { words.get(1) };
        return name.filter(|name| sqlite_pragma_is_read_only(name)).map(|_| ReadOnly::SqlitePragma);
    }
    let allowed =
        matches!(first.as_str(), "SELECT" | "WITH" | "VALUES" | "TABLE" | "SHOW" | "DESCRIBE" | "DESC" | "EXPLAIN")
            || (driver == DbDriver::Snowflake && matches!(first.as_str(), "LIST" | "LS"));
    (allowed && !forbidden).then_some(ReadOnly::Query)
}

/// SQLite pragmas that only inspect the database, never change settings or write.
fn sqlite_pragma_is_read_only(name: &str) -> bool {
    matches!(
        name,
        "TABLE_INFO"
            | "TABLE_XINFO"
            | "TABLE_LIST"
            | "INDEX_LIST"
            | "INDEX_INFO"
            | "INDEX_XINFO"
            | "FOREIGN_KEY_LIST"
            | "FOREIGN_KEY_CHECK"
            | "DATABASE_LIST"
            | "COLLATION_LIST"
            | "FUNCTION_LIST"
            | "MODULE_LIST"
            | "PRAGMA_LIST"
            | "COMPILE_OPTIONS"
            | "INTEGRITY_CHECK"
            | "QUICK_CHECK"
            | "STATS"
            | "PAGE_COUNT"
            | "FREELIST_COUNT"
    )
}

fn mysql_dash_comment(next: Option<char>) -> bool {
    next.is_none_or(|c| c == ' ' || c.is_ascii_control())
}

fn is_stage_start(c: char) -> bool {
    c.is_alphabetic() || matches!(c, '_' | '~' | '%' | '"')
}

fn skip_line_comment(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && chars[i] != '\n' {
        i += 1;
    }
    i
}

fn skip_block_comment(chars: &[char], mut i: usize, nested: bool) -> usize {
    let mut depth = 1usize;
    while i < chars.len() {
        if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
            i += 2;
            depth -= 1;
            if depth == 0 {
                return i;
            }
        } else if nested && chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
            depth += 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    i
}

fn skip_quoted(chars: &[char], start: usize, close: char, backslash: bool) -> usize {
    let mut i = start + 1;
    while i < chars.len() {
        if backslash && chars[i] == '\\' {
            i += 2;
        } else if chars[i] == close {
            if chars.get(i + 1) == Some(&close) {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    chars.len()
}

fn skip_bracket(chars: &[char], start: usize, doubled: bool) -> usize {
    let mut i = start + 1;
    while i < chars.len() {
        if chars[i] == ']' {
            if doubled && chars.get(i + 1) == Some(&']') {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    chars.len()
}

fn dollar_quote_end(chars: &[char], start: usize) -> Option<usize> {
    let mut i = start + 1;
    if chars.get(i) == Some(&'$') {
        return find_pair(chars, i + 1, '$', '$');
    }
    let first = *chars.get(i)?;
    if !(first.is_alphabetic() || first == '_') {
        return None;
    }
    i += 1;
    while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
        i += 1;
    }
    if chars.get(i) != Some(&'$') {
        return None;
    }
    let tag_len = i + 1 - start;
    let tag: Vec<char> = chars[start..start + tag_len].to_vec();
    let mut j = i + 1;
    while j + tag_len <= chars.len() {
        if chars[j..j + tag_len].iter().copied().eq(tag.iter().copied()) {
            return Some(j + tag_len);
        }
        j += 1;
    }
    Some(chars.len())
}

fn find_pair(chars: &[char], start: usize, first: char, second: char) -> Option<usize> {
    let mut i = start;
    while i + 1 < chars.len() {
        if chars[i] == first && chars[i + 1] == second {
            return Some(i + 2);
        }
        i += 1;
    }
    None
}

fn location_follows(chars: &[char], i: usize) -> bool {
    chars.get(i) == Some(&':') && chars.get(i + 1) == Some(&'/') && chars.get(i + 2) == Some(&'/')
}

fn skip_stage(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && !(chars[i].is_whitespace() || matches!(chars[i], '(' | ')' | ',' | ';' | '\'')) {
        i += 1;
    }
    i
}
