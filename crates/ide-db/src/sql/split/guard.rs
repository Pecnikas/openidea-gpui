//! MySQL's executable comments.

use super::State;
use crate::sql::split::scan::{executable_comment_start, mysql_dash_comment};
use ide_core::{IdeError, IdeResult};

/// Refuses what a MySQL/MariaDB server runs but [`split`] reads as a comment or a literal:
/// executable comments (`/*! … */`, `/*M! … */`), whose contents the server tokenizes as SQL,
/// and `INTO OUTFILE` / `INTO DUMPFILE`, which write a file on the server. The client cannot
/// switch the server's multi-statement handling off, so a statement handed to a MySQL/MariaDB
/// read-only session must pass this first (with the default quote modes, see
/// `mysql_quote_mode_unsupported` in `conn`).
///
/// Executable comments are refused wherever they appear outside a string or a quoted identifier,
/// even inside a genuine comment: the conservative refusal cannot be bypassed if the comment
/// rules of this guard and the server ever diverge.
pub fn mysql_guard(sql: &str) -> IdeResult<()> {
    let chars: Vec<char> = sql.chars().collect();
    let mut state = State::Code;
    // The last word outside quotes and comments, so `INTO /* … */ OUTFILE` is one clause.
    let mut last = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if !matches!(state, State::Single | State::Double | State::Backtick) && executable_comment_start(&chars, i) {
            return Err(IdeError::invalid(
                "MySQL executable comments (/*! … */ and /*M! … */) are not allowed here: \
                 the server runs their contents as SQL",
            ));
        }
        match state {
            State::Code => match c {
                '\'' => state = State::Single,
                '"' => state = State::Double,
                '`' => state = State::Backtick,
                '#' => state = State::LineComment,
                '-' if next == Some('-') && mysql_dash_comment(chars.get(i + 2).copied()) => {
                    state = State::LineComment;
                    i += 1;
                }
                '/' if next == Some('*') => {
                    state = State::BlockComment;
                    i += 1;
                }
                c if c.is_alphanumeric() || c == '_' || c == '$' => {
                    let start = i;
                    while chars.get(i).is_some_and(|c| c.is_alphanumeric() || *c == '_' || *c == '$') {
                        i += 1;
                    }
                    let word: String = chars[start..i].iter().collect::<String>().to_ascii_uppercase();
                    if matches!(word.as_str(), "OUTFILE" | "DUMPFILE") && last == "INTO" {
                        return Err(IdeError::invalid(
                            "MySQL INTO OUTFILE / INTO DUMPFILE is not allowed here: it writes a file on the server",
                        ));
                    }
                    last = word;
                    continue;
                }
                c if c.is_whitespace() => {}
                _ => last.clear(),
            },
            State::Single => {
                if c == '\\' {
                    i += 1;
                } else if c == '\'' {
                    if next == Some('\'') {
                        i += 1;
                    } else {
                        state = State::Code;
                    }
                }
            }
            State::Double => {
                if c == '\\' {
                    i += 1;
                } else if c == '"' {
                    if next == Some('"') {
                        i += 1;
                    } else {
                        state = State::Code;
                    }
                }
            }
            State::Backtick => {
                if c == '`' {
                    if next == Some('`') {
                        i += 1;
                    } else {
                        state = State::Code;
                    }
                }
            }
            State::LineComment => {
                if c == '\n' {
                    state = State::Code;
                }
            }
            State::BlockComment => {
                if c == '*' && next == Some('/') {
                    state = State::Code;
                    i += 1;
                }
            }
            // MySQL quotes identifiers only with backticks.
            State::Bracket => unreachable!("MySQL has no bracketed identifiers"),
        }
        i += 1;
    }
    Ok(())
}
