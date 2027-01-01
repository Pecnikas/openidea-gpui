//! Splitting SQL scripts into statements (`;`-terminated, or separated across
//! newlines when a complete statement is followed by a new top-level statement),
//! aware of string literals, quoted identifiers, comments and PostgreSQL dollar
//! quoting.
//! MySQL strings take backslash escapes (no `NO_BACKSLASH_ESCAPES`) and double
//! quotes (no `ANSI_QUOTES`), its defaults; the console's lexer.ts reads them alike.
//! Routine and trigger bodies, the mysql client's `DELIMITER` and SQL Server's
//! `GO` end statements where each dialect's own client ends them.
//! Offsets are UTF-16 code units, like everything on the IPC boundary.

mod guard;
mod scan;
mod statement;
#[cfg(test)]
mod tests;
mod words;

use crate::source::DbDriver;
pub use guard::mysql_guard;
use ide_core::{CancellationToken, IdeError, IdeResult};
pub(crate) use scan::skip_ws_and_comments;
use scan::{
    after_nested_block_comment, alternative_quote_end, boundary_at_or_after, char_at, char_n, delimiter_line,
    ends_line, go_line, keyword_at, last_char_at, mysql_dash_comment, next_at, only_end, prev_char, scan_word_end,
    scan_word_end_until, skip_chars, skip_ws, starts_line, utf16_to, word_at,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use statement::{StmtTracker, Unit, block_keyword, body_of, plsql_unit, scripting_body};

fn cancelled(cancel: Option<&CancellationToken>) -> IdeResult<()> {
    if cancel.is_some_and(CancellationToken::is_cancelled) { Err(IdeError::cancelled()) } else { Ok(()) }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SqlStatement {
    /// UTF-16 offsets of the statement text (whitespace trimmed, `;` excluded except
    /// after an Oracle PL/SQL block, whose `END;` needs it).
    pub from: u32,
    pub to: u32,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Code,
    Single,
    Double,
    Backtick,
    Bracket,
    LineComment,
    BlockComment,
}

/// The routine or trigger body a statement holds: what ends the statement, as its `;` may not.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Body {
    None,
    /// BEGIN … END blocks (and the CASE … END inside them) outside parentheses: psql's rule for
    /// PostgreSQL routines, also read in MySQL routines and every T-SQL statement.
    Blocks,
    /// A SQLite trigger, which only `;` END `;` ends (sqlite3_complete).
    Trigger,
    /// A SQL Server routine: the rest of its batch.
    Batch,
}

/// Consume an unquoted leading word, leaving quoted identifiers and SQL literals alone.
pub(crate) fn clickhouse_keyword<'a>(sql: &mut &'a str) -> Option<&'a str> {
    let mut text = *sql;
    loop {
        text = text.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '\u{feff}');
        if let Some(comment) = text.strip_prefix('#').or_else(|| text.strip_prefix("--")) {
            text = comment.split_once('\n').map_or("", |(_, rest)| rest);
        } else if let Some(comment) = text.strip_prefix("/*") {
            text = after_nested_block_comment(comment);
        } else {
            break;
        }
    }
    let end = text.find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_').unwrap_or(text.len());
    if end == 0 {
        return None;
    }
    let (keyword, rest) = text.split_at(end);
    *sql = rest;
    Some(keyword)
}

/// Every statement of `text` that contains more than whitespace and comments.
pub fn split(text: &str, driver: DbDriver) -> Vec<SqlStatement> {
    split_until(text, driver, None).expect("an uncancellable split")
}

/// [`split`] that also reads DuckDB's `$$ … $$` bodies and `E'…'` escape strings as literals, as the
/// console's lexer does. A DuckDB data source is a `DbDriver::Jdbc` source whose vendor is `duckdb`
/// (`DbDriver` has no variant of its own), so its scripts must ask for this explicitly.
pub fn split_for(text: &str, driver: DbDriver, duckdb: bool) -> Vec<SqlStatement> {
    split_until_for(text, driver, duckdb, None).expect("an uncancellable split")
}

/// [`split`], stopping when `cancel` is set.
pub fn split_until(text: &str, driver: DbDriver, cancel: Option<&CancellationToken>) -> IdeResult<Vec<SqlStatement>> {
    split_until_for(text, driver, false, cancel)
}

/// [`split_until`], with [`split_for`]'s DuckDB literals.
pub fn split_until_for(
    text: &str,
    driver: DbDriver,
    duckdb: bool,
    cancel: Option<&CancellationToken>,
) -> IdeResult<Vec<SqlStatement>> {
    Ok(split_with(text, driver, duckdb, ";".into(), cancel)?.0)
}

fn split_with(
    text: &str,
    driver: DbDriver,
    duckdb: bool,
    mut delimiter: String,
    cancel: Option<&CancellationToken>,
) -> IdeResult<(Vec<SqlStatement>, String)> {
    let mysql = driver == DbDriver::Mysql;
    let clickhouse = driver == DbDriver::Clickhouse;
    // PL/SQL: `;` inside BEGIN…END / DECLARE…END blocks does not terminate a statement.
    let plsql = driver == DbDriver::Oracle;
    let snowflake = driver == DbDriver::Snowflake;
    let postgres = driver == DbDriver::Postgres;
    let sqlite = driver == DbDriver::Sqlite;
    let sql_server = driver == DbDriver::SqlServer;
    let nested_comments = clickhouse || postgres || sql_server;
    cancelled(cancel)?;

    let mut out = Vec::new();
    let mut state = State::Code;
    let mut start = 0usize;
    let mut start_u16 = 0u32;
    // Whether the current segment has anything but whitespace / comments.
    let mut has_code = false;
    let mut next_cancel = 4096usize;
    let mut i = 0usize;
    // PL/SQL block depth (BEGIN / CASE / LOOP open, END closes).
    let mut depth = 0usize;
    // Inside a top-level block's declaration section (`DECLARE … BEGIN`).
    let mut declarations = false;
    // The segment is a PL/SQL block: its closing `;` is part of the statement.
    let mut block = false;
    // `CREATE PACKAGE` / `TYPE BODY`: only `/` on its own line (or the end) ends it.
    let mut package = false;
    // The segment is a Snowflake Scripting block (`DECLARE … BEGIN … END`, `BEGIN … END`).
    let mut script = false;
    // The segment may carry a Scripting block as its body (`CREATE TASK … AS BEGIN … END`).
    let mut defines = false;
    // The open string is PostgreSQL's `E'…'`.
    let mut escape_string = false;
    let mut body = Body::None;
    // Block keywords inside parentheses (a parameter named `begin`) count for nothing.
    let mut parens = 0usize;
    // The previous `;` of a SQLite trigger.
    let mut last_semi: Option<usize> = None;
    let mut tracker = StmtTracker::default();
    let routines = postgres || mysql || sqlite || sql_server;
    // The next statement starts at `$at`, with nothing open.
    macro_rules! next_statement {
        ($at:expr) => {{
            let at = boundary_at_or_after(text, $at);
            start_u16 = utf16_to(text, start, start_u16, at);
            start = at;
            has_code = false;
            (depth, declarations, block, package, script, defines) = (0, false, false, false, false, false);
            (body, parens, last_semi) = (Body::None, 0, None);
            tracker = StmtTracker::default();
        }};
    }
    let push = |out: &mut Vec<SqlStatement>, start: usize, start_u16: u32, end: usize, has_code: bool| {
        if !has_code {
            return;
        }
        let start = start.min(text.len());
        let end = end.min(text.len());
        if start > end {
            return;
        }
        let seg = &text[start..end];
        let lead = seg.len() - seg.trim_start().len();
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            return;
        }
        let from = start_u16 + utf16_to(text, start, 0, start + lead);
        let to = from + utf16_to(trimmed, 0, 0, trimmed.len());
        out.push(SqlStatement { from, to, text: trimmed.to_owned() });
    };
    while i < text.len() {
        if i >= next_cancel {
            cancelled(cancel)?;
            next_cancel = i + 4096;
        }
        let c = char_at(text, i).expect("char boundary");
        let next = char_at(text, next_at(text, i));
        // Lines the client reads itself instead of sending them.
        let command = match c {
            'G' | 'g' => sql_server,
            'D' | 'd' => mysql && !has_code,
            _ => false,
        };
        if command && state == State::Code && starts_line(text, i) {
            if let Some(end) = go_line(text, i) {
                // sqlcmd and SSMS send the batch so far.
                push(&mut out, start, start_u16, i, has_code);
                next_statement!(end);
                i = end;
                continue;
            }
            if let Some((set, end)) = delimiter_line(text, i) {
                delimiter = set;
                next_statement!(end);
                i = end;
                continue;
            }
        }
        if state == State::Code && delimiter != ";" && text[i..].starts_with(delimiter.as_str()) {
            push(&mut out, start, start_u16, i, has_code);
            i = skip_chars(text, i, delimiter.chars().count());
            next_statement!(i);
            continue;
        }
        match state {
            State::Code => match c {
                // Semicolon-free statement boundary: previous statement is complete and a new line
                // begins with a top-level statement keyword.
                _ if has_code
                    && !tracker.line_has_code
                    && tracker.split_cut.is_some()
                    && c.is_ascii_alphabetic()
                    && delimiter == ";"
                    && parens == 0
                    && depth == 0
                    && !declarations
                    && !block
                    && !package
                    && !script
                    && matches!(body, Body::None | Body::Blocks)
                    && tracker.should_split_at(text, i, driver) =>
                {
                    let cut = tracker.split_cut.unwrap_or(i);
                    push(&mut out, start, start_u16, cut, has_code);
                    next_statement!(cut);
                    continue;
                }
                _ if plsql && !has_code && c.is_alphabetic() => {
                    match plsql_unit(text, i) {
                        Unit::Sql => {}
                        Unit::Block => block = true,
                        Unit::Subprogram => (block, declarations) = (true, true),
                        Unit::Package => (block, package) = (true, true),
                    }
                    has_code = true;
                    // Re-read this character as code (it may start BEGIN / DECLARE).
                    continue;
                }
                _ if snowflake && !has_code && c.is_alphabetic() => {
                    if word_at(text, i, "DECLARE") {
                        (script, block, declarations) = (true, true, true);
                    } else if word_at(text, i, "BEGIN") {
                        // `BEGIN;`, `BEGIN TRANSACTION`… open a transaction; anything else a block.
                        let after = skip_ws(text, skip_chars(text, i, 5));
                        let transaction = char_at(text, after).is_none_or(|c| c == ';')
                            || ["TRANSACTION", "WORK", "NAME"].into_iter().any(|w| word_at(text, after, w));
                        (script, block) = (!transaction, !transaction);
                    } else {
                        defines = ["CREATE", "ALTER", "WITH", "EXECUTE"].into_iter().any(|w| word_at(text, i, w));
                    }
                    has_code = true;
                    // Re-read this character as code (it starts BEGIN / DECLARE).
                    continue;
                }
                _ if routines && !has_code && c.is_alphabetic() => {
                    body = body_of(text, i, driver);
                    has_code = true;
                    // Re-read this character as code.
                    continue;
                }
                ';' => {
                    let ends = delimiter == ";"
                        && depth == 0
                        && !declarations
                        && !package
                        && match body {
                            Body::None | Body::Blocks => true,
                            Body::Trigger => last_semi.is_some_and(|semi| only_end(text, next_at(text, semi), i)),
                            Body::Batch => false,
                        };
                    if ends {
                        push(&mut out, start, start_u16, if block { next_at(text, i) } else { i }, has_code);
                        next_statement!(next_at(text, i));
                    } else {
                        has_code = true;
                        last_semi = Some(i);
                        tracker.on_operator(parens == 0);
                    }
                }
                _ if body == Body::Blocks
                    && parens == 0
                    && ["BEGIN", "CASE", "END"].iter().any(|w| keyword_at(text, i, w)) =>
                {
                    let word_end = scan_word_end(text, i, postgres);
                    let word = &text[i..word_end];
                    i = block_keyword(text, i, driver, &mut depth);
                    has_code = true;
                    tracker.on_word(word, text, next_at(text, i), true, driver);
                }
                // PostgreSQL `E'…'` escape string; DuckDB reads it alike.
                'E' | 'e' if (postgres || duckdb) && next == Some('\'') => {
                    (state, escape_string) = (State::Single, true);
                    has_code = true;
                    tracker.on_value(parens == 0);
                    i = next_at(text, i);
                }
                // Oracle's alternative quoting, `q'[it's]'` or `nq'{…}'`: no `'` or `;` inside ends it.
                'n' | 'N' | 'q' | 'Q' if plsql => {
                    has_code = true;
                    if let Some(end) = alternative_quote_end(text, i) {
                        tracker.on_value(parens == 0);
                        i = end;
                        continue;
                    }
                    let end = scan_word_end(text, i, postgres);
                    tracker.on_word(&text[i..end], text, end, parens == 0, driver);
                    i = end;
                    continue;
                }
                '\'' => {
                    state = State::Single;
                    has_code = true;
                    tracker.on_value(parens == 0);
                }
                '"' => {
                    state = State::Double;
                    has_code = true;
                    tracker.on_value(parens == 0);
                }
                '`' if mysql || clickhouse || sqlite => {
                    state = State::Backtick;
                    has_code = true;
                    tracker.on_value(parens == 0);
                }
                '[' if sqlite || sql_server => {
                    state = State::Bracket;
                    has_code = true;
                    tracker.on_value(parens == 0);
                }
                '/' if next == Some('*') => {
                    if nested_comments {
                        let rest = after_nested_block_comment(&text[skip_chars(text, i, 2)..]);
                        i = boundary_at_or_after(text, text.len() - rest.len());
                        continue;
                    }
                    // MySQL runs the code of `/*! … */` and MariaDB that of `/*M! … */`: mysqldump's
                    // SETs and triggers are statements made of them alone.
                    if mysql
                        && (char_n(text, i, 2) == Some('!')
                            || (char_n(text, i, 2) == Some('M') && char_n(text, i, 3) == Some('!')))
                    {
                        has_code = true;
                    }
                    state = State::BlockComment;
                    i = next_at(text, i);
                }
                '/' if plsql && ends_line(text, i) && starts_line(text, i) => {
                    // SQL*Plus block terminator: `/` alone on its line ends the statement.
                    push(&mut out, start, start_u16, i, has_code);
                    while char_at(text, i).is_some_and(|c| c != '\n') {
                        i = next_at(text, i);
                    }
                    next_statement!(next_at(text, i));
                }
                // MySQL reads `5--1` as a subtraction.
                '-' if next == Some('-') && (!mysql || mysql_dash_comment(char_n(text, i, 2))) => {
                    state = State::LineComment;
                    i = next_at(text, i);
                }
                '#' if mysql || clickhouse => state = State::LineComment,
                // The `//` of `file://…` (PUT, GET) or another URL is not a comment.
                '/' if snowflake && next == Some('/') && prev_char(text, i) == Some(':') => {
                    has_code = true;
                    tracker.on_operator(parens == 0);
                    i = next_at(text, i);
                }
                '/' if snowflake && next == Some('/') => {
                    state = State::LineComment;
                    i = next_at(text, i);
                }
                '$' if postgres || snowflake || duckdb => {
                    // `$tag$ … $tag$` (tag may be empty); `$1` parameters are not quotes.
                    let rest = &text[i..];
                    let tag_len = rest[1..].find('$').filter(|&n| {
                        rest[1..1 + n].chars().all(|c| c.is_alphanumeric() || c == '_')
                            && !rest[1..1 + n].starts_with(|c: char| c.is_ascii_digit())
                    });
                    has_code = true;
                    if let Some(n) = tag_len {
                        let tag = &rest[..n + 2];
                        let body_start = i + tag.len();
                        let close = text[body_start..].find(tag).map_or(text.len(), |p| body_start + p + tag.len());
                        tracker.on_value(parens == 0);
                        i = boundary_at_or_after(text, close);
                        continue;
                    }
                    tracker.on_operator(parens == 0);
                }
                // An unquoted body: `… AS BEGIN … END`, `… AS DECLARE … BEGIN … END`, an alert's
                // `THEN BEGIN … END`. A column named `begin` is followed by `,`, `)`, `;` or FROM.
                _ if defines && !script && depth == 0 && scripting_body(text, i) => {
                    script = true;
                    let body_at = skip_ws(text, skip_chars(text, i, if word_at(text, i, "AS") { 2 } else { 4 }));
                    declarations = word_at(text, body_at, "DECLARE");
                    tracker.on_code();
                    i = body_at;
                    continue;
                }
                _ if script && word_at(text, i, "BEGIN") => {
                    depth += 1;
                    declarations = false;
                    tracker.on_code();
                    i = last_char_at(text, i, 5);
                }
                _ if script && word_at(text, i, "CASE") => {
                    depth += 1;
                    tracker.on_code();
                    i = last_char_at(text, i, 4);
                }
                _ if script && word_at(text, i, "END") => {
                    // `END IF` / `FOR` / `WHILE` / `LOOP` / `REPEAT` close statements that opened no
                    // block; `END` and `END CASE` close what BEGIN and CASE opened.
                    let after = skip_ws(text, skip_chars(text, i, 3));
                    let closing =
                        ["IF", "FOR", "WHILE", "LOOP", "REPEAT", "CASE"].into_iter().find(|w| word_at(text, after, w));
                    if matches!(closing, None | Some("CASE")) && depth > 0 {
                        depth -= 1;
                    }
                    tracker.on_code();
                    i = closing.map_or(last_char_at(text, i, 3), |w| last_char_at(text, after, w.len()));
                }
                _ if plsql && word_at(text, i, "BEGIN") => {
                    depth += 1;
                    declarations = false;
                    has_code = true;
                    tracker.on_code();
                    i = last_char_at(text, i, 5);
                }
                _ if plsql && word_at(text, i, "CASE") => {
                    depth += 1;
                    has_code = true;
                    tracker.on_word("CASE", text, skip_chars(text, i, 4), parens == 0, driver);
                    i = last_char_at(text, i, 4);
                }
                _ if plsql && word_at(text, i, "LOOP") => {
                    depth += 1;
                    has_code = true;
                    tracker.on_code();
                    i = last_char_at(text, i, 4);
                }
                // `DECLARE … BEGIN … END;` is one block: the declarations of a top-level block
                // end at BEGIN, so their `;` must not split it.
                _ if plsql && word_at(text, i, "DECLARE") => {
                    if depth == 0 {
                        declarations = true;
                    }
                    has_code = true;
                    tracker.on_code();
                    i = last_char_at(text, i, 7);
                }
                _ if plsql && word_at(text, i, "END") => {
                    // `END IF` closes an IF (which never opened a block); END LOOP / END CASE
                    // close the block their keyword opened. Other ENDs close a block.
                    let after = skip_ws(text, skip_chars(text, i, 3));
                    let closing = ["LOOP", "CASE", "IF"].into_iter().find(|w| word_at(text, after, w));
                    if closing != Some("IF") && depth > 0 {
                        depth -= 1;
                    }
                    i = closing.map_or(last_char_at(text, i, 3), |w| last_char_at(text, after, w.len()));
                    has_code = true;
                    tracker.on_word("END", text, next_at(text, i), parens == 0, driver);
                }
                '(' => {
                    if parens == 0 {
                        tracker.on_open_paren(text, next_at(text, i), driver);
                    } else {
                        tracker.on_code();
                    }
                    parens += 1;
                    has_code = true;
                }
                ')' => {
                    parens = parens.saturating_sub(1);
                    if parens == 0 {
                        tracker.on_close_paren();
                    } else {
                        tracker.on_code();
                    }
                    has_code = true;
                }
                ']' => {
                    has_code = true;
                    tracker.on_value(parens == 0);
                }
                '*' => {
                    has_code = true;
                    tracker.on_star(parens == 0);
                }
                '.' => {
                    has_code = true;
                    tracker.on_dot(parens == 0);
                }
                '=' => {
                    has_code = true;
                    tracker.on_equals(parens == 0);
                }
                c if c.is_alphabetic() || c == '_' => {
                    let end = scan_word_end_until(text, i, postgres, cancel)?;
                    has_code = true;
                    tracker.on_word(&text[i..end], text, end, parens == 0, driver);
                    i = end;
                    continue;
                }
                c if c.is_ascii_digit() => {
                    let mut end = next_at(text, i);
                    let mut step = 0usize;
                    while char_at(text, end).is_some_and(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.')) {
                        step += 1;
                        if step.is_multiple_of(4096) {
                            cancelled(cancel)?;
                        }
                        end = next_at(text, end);
                    }
                    has_code = true;
                    tracker.on_value(parens == 0);
                    i = end;
                    continue;
                }
                '?' => {
                    has_code = true;
                    tracker.on_value(parens == 0);
                }
                '\n' => {
                    tracker.on_newline(next_at(text, i));
                }
                c if !c.is_whitespace() => {
                    has_code = true;
                    tracker.on_operator(parens == 0);
                }
                _ => {}
            },
            State::Single => {
                if (mysql || clickhouse || snowflake || escape_string) && c == '\\' {
                    i = next_at(text, i);
                } else if c == '\'' {
                    if next == Some('\'') {
                        i = next_at(text, i);
                    } else {
                        (state, escape_string) = (State::Code, false);
                    }
                }
            }
            State::Double => {
                if (mysql || clickhouse) && c == '\\' {
                    i = next_at(text, i);
                } else if c == '"' {
                    if next == Some('"') {
                        i = next_at(text, i);
                    } else {
                        state = State::Code;
                    }
                }
            }
            State::Backtick => {
                if clickhouse && (c == '\\' || (c == '`' && next == Some('`'))) {
                    i = next_at(text, i);
                } else if c == '`' {
                    state = State::Code;
                }
            }
            State::Bracket => {
                if sql_server && c == ']' && next == Some(']') {
                    i = next_at(text, i);
                } else if c == ']' {
                    state = State::Code;
                }
            }
            State::LineComment => {
                // PostgreSQL ends a `--` comment at `\r` as well as `\n` (`scan.l`:
                // `non_newline [^\n\r]`); MySQL and SQLite read a bare `\r` as comment text.
                if c == '\n' {
                    state = State::Code;
                    tracker.on_newline(next_at(text, i));
                } else if postgres && c == '\r' {
                    state = State::Code;
                    if next != Some('\n') {
                        tracker.on_newline(next_at(text, i));
                    }
                }
            }
            State::BlockComment => {
                if c == '*' && next == Some('/') {
                    state = State::Code;
                    i = next_at(text, i);
                }
            }
        }
        i = next_at(text, i);
    }
    cancelled(cancel)?;
    push(&mut out, start, start_u16, text.len(), has_code);
    Ok((out, delimiter))
}

/// The statement to run for a caret at `offset` (UTF-16): the one containing
/// it, else the nearest one before it (caret after `;` or on a blank line
/// below), else the next one.
pub fn statement_at(text: &str, offset: u32, driver: DbDriver) -> Option<SqlStatement> {
    statement_at_until(text, offset, driver, None).expect("an uncancellable split")
}

/// [`statement_at`], stopping when `cancel` is set.
pub fn statement_at_until(
    text: &str,
    offset: u32,
    driver: DbDriver,
    cancel: Option<&CancellationToken>,
) -> IdeResult<Option<SqlStatement>> {
    statement_at_until_for(text, offset, driver, false, cancel)
}

/// [`statement_at_until`], with [`split_for`]'s DuckDB literals.
pub fn statement_at_until_for(
    text: &str,
    offset: u32,
    driver: DbDriver,
    duckdb: bool,
    cancel: Option<&CancellationToken>,
) -> IdeResult<Option<SqlStatement>> {
    let all = split_until_for(text, driver, duckdb, cancel)?;
    if let Some(s) = all.iter().find(|s| s.from <= offset && offset <= s.to) {
        return Ok(Some(s.clone()));
    }
    // Between statements: the previous one when only whitespace / `;` separates it from the caret.
    let prev = all.iter().rev().find(|s| s.to <= offset);
    let next = all.iter().find(|s| s.from > offset);
    match (prev, next) {
        (Some(p), Some(n)) => {
            let gap = utf16_slice(text, p.to, offset, cancel)?;
            let blank_lines = gap.matches('\n').count();
            if blank_lines <= 1 { Ok(Some(p.clone())) } else { Ok(Some(n.clone())) }
        }
        (Some(p), None) => Ok(Some(p.clone())),
        (None, n) => Ok(n.cloned()),
    }
}

/// Statements overlapping the UTF-16 range `from..to` (a selection): the
/// selected text itself, split.
pub fn statements_in(text: &str, from: u32, to: u32, driver: DbDriver) -> Vec<SqlStatement> {
    statements_in_until(text, from, to, driver, None).expect("an uncancellable split")
}

/// [`statements_in`], stopping when `cancel` is set.
pub fn statements_in_until(
    text: &str,
    from: u32,
    to: u32,
    driver: DbDriver,
    cancel: Option<&CancellationToken>,
) -> IdeResult<Vec<SqlStatement>> {
    statements_in_until_for(text, from, to, driver, false, cancel)
}

/// [`statements_in_until`], with [`split_for`]'s DuckDB literals.
pub fn statements_in_until_for(
    text: &str,
    from: u32,
    to: u32,
    driver: DbDriver,
    duckdb: bool,
    cancel: Option<&CancellationToken>,
) -> IdeResult<Vec<SqlStatement>> {
    let selected = utf16_slice(text, from, to, cancel)?;
    // A DELIMITER above the selection still holds in it.
    let delimiter = if driver == DbDriver::Mysql {
        split_with(utf16_slice(text, 0, from, cancel)?, driver, duckdb, ";".into(), cancel)?.1
    } else {
        ";".into()
    };
    Ok(split_with(selected, driver, duckdb, delimiter, cancel)?
        .0
        .into_iter()
        .map(|s| SqlStatement { from: s.from + from, to: s.to + from, ..s })
        .collect())
}

fn utf16_slice<'a>(text: &'a str, from: u32, to: u32, cancel: Option<&CancellationToken>) -> IdeResult<&'a str> {
    let mut u = 0u32;
    let (mut a, mut b) = (text.len(), text.len());
    for (n, (i, c)) in text.char_indices().enumerate() {
        if n.is_multiple_of(4096) {
            cancelled(cancel)?;
        }
        if u == from && a == text.len() {
            a = i;
        }
        if u == to {
            b = i;
            break;
        }
        u += c.len_utf16() as u32;
    }
    Ok(if a > b { "" } else { &text[a..b] })
}
