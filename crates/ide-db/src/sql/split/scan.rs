//! Walking SQL text: words, strings, comments and lines.

use super::cancelled;
use crate::source::DbDriver;
use ide_core::{CancellationToken, IdeResult};

// Starts just after the opening `/*`.
pub(super) fn after_nested_block_comment(mut text: &str) -> &str {
    let mut depth = 1usize;
    while let Some(at) = text.find(['/', '*']) {
        text = &text[at..];
        if let Some(rest) = text.strip_prefix("/*") {
            text = rest;
            depth += 1;
        } else if let Some(rest) = text.strip_prefix("*/") {
            text = rest;
            depth -= 1;
            if depth == 0 {
                return text;
            }
        } else {
            text = &text[1..];
        }
    }
    ""
}

/// [`split`] with the mysql client's `delimiter` in effect at the start; also returns the one in
/// effect at the end.
pub(super) fn char_at(text: &str, i: usize) -> Option<char> {
    text.get(i..)?.chars().next()
}

pub(super) fn prev_char(text: &str, i: usize) -> Option<char> {
    text.get(..i)?.chars().next_back()
}

pub(super) fn next_at(text: &str, i: usize) -> usize {
    char_at(text, i).map_or(i.min(text.len()), |c| i + c.len_utf8())
}

pub(super) fn skip_chars(text: &str, mut i: usize, n: usize) -> usize {
    for _ in 0..n {
        i = next_at(text, i);
    }
    i
}

pub(super) fn char_n(text: &str, i: usize, n: usize) -> Option<char> {
    char_at(text, skip_chars(text, i, n))
}

pub(super) fn last_char_at(text: &str, i: usize, n: usize) -> usize {
    if n == 0 {
        return i;
    }
    let after = skip_chars(text, i, n);
    prev_char(text, after).map_or(i, |c| after - c.len_utf8())
}

pub(super) fn boundary_at_or_after(text: &str, mut i: usize) -> usize {
    i = i.min(text.len());
    while i < text.len() && !text.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// Walk `from` to `to` (byte offsets on char boundaries) and return the UTF-16 offset of `to`.
pub(super) fn utf16_to(text: &str, mut from: usize, mut u16: u32, to: usize) -> u32 {
    let to = boundary_at_or_after(text, to.min(text.len()));
    while from < to {
        let c = char_at(text, from).expect("char boundary");
        u16 += c.len_utf16() as u32;
        from += c.len_utf8();
    }
    u16
}

pub(super) fn scan_word_end_until(
    text: &str,
    i: usize,
    postgres: bool,
    cancel: Option<&CancellationToken>,
) -> IdeResult<usize> {
    let mut end = next_at(text, i);
    let mut step = 0usize;
    while let Some(ch) = char_at(text, end) {
        if ch.is_alphanumeric() || ch == '_' || (ch == '$' && (postgres || !text[end..].starts_with("$$"))) {
            step += 1;
            if step.is_multiple_of(4096) {
                cancelled(cancel)?;
            }
            end = next_at(text, end);
        } else {
            break;
        }
    }
    Ok(end)
}

pub(super) fn scan_word_end(text: &str, i: usize, postgres: bool) -> usize {
    let mut end = next_at(text, i);
    while let Some(ch) = char_at(text, end) {
        if ch.is_alphanumeric() || ch == '_' || (ch == '$' && (postgres || !text[end..].starts_with("$$"))) {
            end = next_at(text, end);
        } else {
            break;
        }
    }
    end
}

pub(super) fn skip_same_line_ws(text: &str, mut i: usize) -> usize {
    while let Some(c) = char_at(text, i) {
        if c == ' ' || c == '\t' {
            i = next_at(text, i);
        } else {
            break;
        }
    }
    i
}

pub(crate) fn skip_ws_and_comments(text: &str, mut i: usize, driver: DbDriver) -> usize {
    let mysql = driver == DbDriver::Mysql;
    let clickhouse = driver == DbDriver::Clickhouse;
    let snowflake = driver == DbDriver::Snowflake;
    let postgres = driver == DbDriver::Postgres;
    let nested = matches!(driver, DbDriver::Clickhouse | DbDriver::Postgres | DbDriver::SqlServer);
    while i < text.len() {
        let c = char_at(text, i).expect("char boundary");
        if c.is_whitespace() {
            i = next_at(text, i);
            continue;
        }
        let next = char_at(text, next_at(text, i));
        if c == '-' && next == Some('-') && (!mysql || mysql_dash_comment(char_n(text, i, 2))) {
            i = text[i..].find(|ch| ch == '\n' || (postgres && ch == '\r')).map_or(text.len(), |n| i + n + 1);
            continue;
        }
        if c == '#' && (mysql || clickhouse) {
            i = text[i..].find('\n').map_or(text.len(), |n| i + n + 1);
            continue;
        }
        if c == '/' && snowflake && next == Some('/') && prev_char(text, i) != Some(':') {
            i = text[i..].find('\n').map_or(text.len(), |n| i + n + 1);
            continue;
        }
        if c == '/' && next == Some('*') {
            if nested {
                let rest = after_nested_block_comment(&text[skip_chars(text, i, 2)..]);
                i = boundary_at_or_after(text, text.len() - rest.len());
            } else {
                let after_open = skip_chars(text, i, 2);
                i = text[after_open..].find("*/").map_or(text.len(), |n| after_open + n + 2);
            }
            continue;
        }
        break;
    }
    i
}

pub(super) fn next_word_after(text: &str, i: usize, driver: DbDriver) -> Option<(&str, usize)> {
    let at = skip_ws_and_comments(text, i, driver);
    let c = char_at(text, at)?;
    if !c.is_alphabetic() && c != '_' {
        return None;
    }
    let end = scan_word_end(text, at, driver == DbDriver::Postgres);
    Some((&text[at..end], end))
}

pub(super) fn skip_quoted_ident(text: &str, i: usize, driver: DbDriver) -> Option<usize> {
    let open = char_at(text, i)?;
    let close = match open {
        '"' => '"',
        '`' if matches!(driver, DbDriver::Mysql | DbDriver::Clickhouse | DbDriver::Sqlite) => '`',
        '[' if matches!(driver, DbDriver::Sqlite | DbDriver::SqlServer) => ']',
        _ => return None,
    };
    let backslash_escape = match open {
        '"' => matches!(driver, DbDriver::Mysql | DbDriver::Clickhouse),
        '`' => driver == DbDriver::Clickhouse,
        _ => false,
    };
    let doubled_escape = match open {
        '"' => true,
        '`' => driver == DbDriver::Clickhouse,
        '[' => driver == DbDriver::SqlServer,
        _ => false,
    };
    let mut j = next_at(text, i);
    while let Some(c) = char_at(text, j) {
        if backslash_escape && c == '\\' {
            j = next_at(text, next_at(text, j));
            continue;
        }
        if c == close {
            let next = next_at(text, j);
            if doubled_escape && char_at(text, next) == Some(close) {
                j = next_at(text, next);
                continue;
            }
            return Some(next);
        }
        j = next_at(text, j);
    }
    None
}

pub(super) fn ascii_upper<'a>(word: &str, buf: &'a mut [u8; 24]) -> Option<&'a str> {
    let bytes = word.as_bytes();
    if bytes.is_empty() || bytes.len() > buf.len() || !word.is_ascii() {
        return None;
    }
    for (dst, &b) in buf.iter_mut().zip(bytes) {
        *dst = b.to_ascii_uppercase();
    }
    std::str::from_utf8(&buf[..bytes.len()]).ok()
}

/// MySQL starts a `--` line comment only when the character after it is an ASCII space or an
/// ASCII control character: the server checks the next byte with `my_isspace`/`my_iscntrl`.
/// A Unicode space (U+00A0, U+2000…, U+3000…) is an identifier character to the server, so it
/// must not start a comment here either.
pub(super) fn mysql_dash_comment(next: Option<char>) -> bool {
    next.is_none_or(|c| c == ' ' || c.is_ascii_control())
}

/// Whether `/*!` or `/*M!`, whose contents a MySQL/MariaDB server runs as SQL, starts at `i`.
pub(super) fn executable_comment_start(chars: &[char], i: usize) -> bool {
    chars.get(i) == Some(&'/')
        && chars.get(i + 1) == Some(&'*')
        && (chars.get(i + 2) == Some(&'!')
            || (matches!(chars.get(i + 2), Some('M' | 'm')) && chars.get(i + 3) == Some(&'!')))
}

/// [`word_at`] for a keyword, which a MySQL / T-SQL `@variable` or a qualified `t.end` is not.
pub(super) fn keyword_at(text: &str, i: usize, word: &str) -> bool {
    word_at(text, i, word) && prev_char(text, i).is_none_or(|c| c != '@' && c != '.')
}

/// The end (`\n` or the end of the text) of a SQL Server `GO` line starting at `i`. As in sqlcmd, a
/// `--` comment may follow GO and `GO;` is SQL. A repeat count (`GO 2`) is not run here: the line
/// is left to the server.
pub(super) fn go_line(text: &str, i: usize) -> Option<usize> {
    if !word_at(text, i, "GO") {
        return None;
    }
    let end = text[i..].find('\n').map_or(text.len(), |n| i + n);
    let rest = text[skip_chars(text, i, 2)..end].trim_start();
    (rest.is_empty() || rest.starts_with("--")).then_some(end)
}

/// The mysql client's `DELIMITER x` at `i`: the new delimiter and the end of its line, which the
/// command takes whole. An argument the client refuses (none, a backslash) leaves it SQL.
pub(super) fn delimiter_line(text: &str, i: usize) -> Option<(String, usize)> {
    if !word_at(text, i, "DELIMITER") {
        return None;
    }
    let end = text[i..].find('\n').map_or(text.len(), |n| i + n);
    let line = &text[skip_chars(text, i, "DELIMITER".len())..end];
    let argument = line.strip_prefix([' ', '\t'])?.trim_start_matches([' ', '\t']);
    let delimiter = match argument.chars().next()? {
        quote @ ('\'' | '"' | '`') => argument[1..].split(quote).next().unwrap_or_default(),
        _ => argument.split([' ', '\t', '\r']).next().unwrap_or_default(),
    };
    (!delimiter.is_empty() && !delimiter.contains('\\')).then(|| (delimiter.to_owned(), end))
}

/// Whether only END, blanks and comments lie in `from..to`: the `;` END `;` ending a SQLite trigger.
pub(super) fn only_end(text: &str, from: usize, to: usize) -> bool {
    let at = past_blanks(text, from, to);
    word_at(text, at, "END") && past_blanks(text, skip_chars(text, at, 3), to) == to
}

/// The first index of `i..to` that is neither whitespace nor in a comment.
fn past_blanks(text: &str, mut i: usize, to: usize) -> usize {
    let starts = |i: usize, s: &str| text.get(i..to).is_some_and(|rest| rest.starts_with(s));
    while i < to {
        let c = char_at(text, i).expect("char boundary");
        if c.is_whitespace() {
            i = next_at(text, i);
        } else if starts(i, "--") {
            i = text[i..to].find('\n').map_or(to, |n| i + n);
        } else if starts(i, "/*") {
            let from = skip_chars(text, i, 2);
            i = text[from..to].find("*/").map_or(to, |n| from + n + 2);
        } else {
            break;
        }
    }
    i
}

/// Whether the characters at `i` are the keyword `word` (identifier bounds respected).
pub(super) fn word_at(text: &str, i: usize, word: &str) -> bool {
    let (before, after) = (prev_char(text, i), char_at(text, i));
    before.is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '$')
        && after.is_some_and(|c| c.is_ascii_alphabetic())
        && text[i..].chars().take(word.len()).map(|c| c.to_ascii_uppercase()).eq(word.chars())
        && char_at(text, skip_chars(text, i, word.len())).is_none_or(|c| !c.is_alphanumeric() && c != '_' && c != '$')
}

/// The index just past the Oracle `q'…'` or `nq'…'` literal at `i` (the end when unclosed). Its
/// delimiter closes with `]`, `}`, `)` or `>` after `[`, `{`, `(` or `<`, else with itself.
pub(super) fn alternative_quote_end(text: &str, i: usize) -> Option<usize> {
    if prev_char(text, i).is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '#')) {
        return None;
    }
    let q = if matches!(char_at(text, i), Some('n' | 'N')) { next_at(text, i) } else { i };
    if !matches!(char_at(text, q), Some('q' | 'Q')) || char_n(text, q, 1) != Some('\'') {
        return None;
    }
    let close = match char_n(text, q, 2)? {
        '[' => ']',
        '{' => '}',
        '(' => ')',
        '<' => '>',
        c if c.is_whitespace() => return None,
        c => c,
    };
    let mut j = skip_chars(text, q, 3);
    while j < text.len() {
        if char_at(text, j) == Some(close) && char_n(text, j, 1) == Some('\'') {
            return Some(skip_chars(text, j, 2));
        }
        j = next_at(text, j);
    }
    Some(text.len())
}

/// Whether only whitespace follows `i` until the end of its line.
pub(super) fn ends_line(text: &str, i: usize) -> bool {
    let mut at = next_at(text, i);
    while at < text.len() {
        let c = char_at(text, at).expect("char boundary");
        if c == '\n' {
            return true;
        }
        if !c.is_whitespace() {
            return false;
        }
        at = next_at(text, at);
    }
    true
}

/// Whether only whitespace precedes `i` since the start of its line.
pub(super) fn starts_line(text: &str, mut i: usize) -> bool {
    while i > 0 {
        let c = prev_char(text, i).expect("char boundary");
        if c == '\n' {
            return true;
        }
        if !c.is_whitespace() {
            return false;
        }
        i -= c.len_utf8();
    }
    true
}

/// The index of the first non-whitespace character at or after `i`.
pub(super) fn skip_ws(text: &str, mut i: usize) -> usize {
    while i < text.len() {
        let c = char_at(text, i).expect("char boundary");
        if !c.is_whitespace() {
            return i;
        }
        i = next_at(text, i);
    }
    text.len()
}
