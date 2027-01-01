//! The words that may follow in DDL and queries.

use crate::source::DbDriver;
use crate::sql::split::scan::{
    after_nested_block_comment, ascii_upper, boundary_at_or_after, char_at, next_at, next_word_after, scan_word_end,
    skip_chars, skip_quoted_ident, skip_same_line_ws, skip_ws_and_comments,
};
use crate::sql::split::statement::{AlterTarget, CreateTarget, matches_any_ci};

/// Skips a CTE column list `(col1, col2, …)`. Rejects nested `(`, `;`, and unclosed quotes
/// immediately so malformed input can never cause quadratic rescans.
fn skip_cte_col_list(text: &str, i: usize, driver: DbDriver) -> Option<usize> {
    if char_at(text, i) != Some('(') {
        return None;
    }
    let mut j = next_at(text, i);
    while j < text.len() {
        j = skip_ws_and_comments(text, j, driver);
        let c = char_at(text, j)?;
        match c {
            ')' => return Some(next_at(text, j)),
            ',' => j = next_at(text, j),
            '"' => j = skip_quoted_ident(text, j, driver)?,
            '`' if matches!(driver, DbDriver::Mysql | DbDriver::Clickhouse | DbDriver::Sqlite) => {
                j = skip_quoted_ident(text, j, driver)?;
            }
            '[' if matches!(driver, DbDriver::Sqlite | DbDriver::SqlServer) => {
                j = skip_quoted_ident(text, j, driver)?;
            }
            c if c.is_alphabetic() || c == '_' => j = scan_word_end(text, j, driver == DbDriver::Postgres),
            _ => return None,
        }
    }
    None
}

/// Whether the word ending at `after` is a CTE name (`name [(cols)] AS [[NOT] MATERIALIZED] (`).
pub(super) fn is_cte_name_followed_by_as(text: &str, after: usize, driver: DbDriver) -> bool {
    let mut p = skip_ws_and_comments(text, after, driver);
    if char_at(text, p) == Some('(') {
        let Some(end) = skip_cte_col_list(text, p, driver) else { return false };
        p = skip_ws_and_comments(text, end, driver);
    }
    let Some((as_kw, after_as)) = next_word_after(text, p, driver) else { return false };
    if !as_kw.eq_ignore_ascii_case("AS") {
        return false;
    }
    p = skip_ws_and_comments(text, after_as, driver);
    if let Some((w, end)) = next_word_after(text, p, driver) {
        if w.eq_ignore_ascii_case("NOT") {
            if let Some((m, end2)) = next_word_after(text, end, driver)
                && m.eq_ignore_ascii_case("MATERIALIZED")
            {
                p = skip_ws_and_comments(text, end2, driver);
            }
        } else if w.eq_ignore_ascii_case("MATERIALIZED") {
            p = skip_ws_and_comments(text, end, driver);
        }
    }
    char_at(text, p) == Some('(')
}

/// Whether `WITH` starts a CTE (`WITH [RECURSIVE] name [(cols)] AS [[NOT] MATERIALIZED] (`),
/// SQL Server `WITH XMLNAMESPACES (…)`, or ClickHouse `WITH <expr> AS <alias>`, as opposed to
/// trailing clauses (`WITH CHECK OPTION`, `WITH NO DATA`, `WITH (NOLOCK)`, `WITH EXECUTE AS OWNER`…).
pub(super) fn is_cte_with(text: &str, after_with: usize, driver: DbDriver) -> bool {
    let mut pos = skip_ws_and_comments(text, after_with, driver);
    if let Some((w, end)) = next_word_after(text, pos, driver) {
        if driver == DbDriver::SqlServer
            && w.eq_ignore_ascii_case("XMLNAMESPACES")
            && char_at(text, skip_ws_and_comments(text, end, driver)) == Some('(')
        {
            return true;
        }
        if w.eq_ignore_ascii_case("RECURSIVE") {
            pos = skip_ws_and_comments(text, end, driver);
        }
    }
    let name_end = skip_quoted_ident(text, pos, driver).or_else(|| next_word_after(text, pos, driver).map(|(_, e)| e));
    if let Some(after_name) = name_end
        && is_cte_name_followed_by_as(text, after_name, driver)
    {
        return true;
    }
    // ClickHouse expression CTE: `WITH <expr> AS <alias>` on the same line (including `WITH (SELECT 2) AS x`).
    // Skips strings/quoted idents/block comments and stops at line comments, `;`, `\n`, or another `WITH` (linear).
    if driver == DbDriver::Clickhouse {
        if next_word_after(text, pos, driver)
            .is_some_and(|(w, _)| matches_any_ci(w, &["TOTALS", "FILL", "TIES", "CUBE", "ROLLUP"]))
        {
            return false;
        }
        let mut p = pos;
        let mut paren_depth = 0usize;
        while p < text.len() {
            let Some(c) = char_at(text, p) else { break };
            if matches!(c, '\n' | ';' | '#') {
                break;
            }
            let next = char_at(text, next_at(text, p));
            if c == '-' && next == Some('-') {
                break;
            }
            if c == '/' && next == Some('*') {
                let rest = after_nested_block_comment(&text[skip_chars(text, p, 2)..]);
                p = boundary_at_or_after(text, text.len() - rest.len());
                continue;
            }
            if c == '\'' {
                p = next_at(text, p);
                while p < text.len() {
                    let Some(sc) = char_at(text, p) else { break };
                    if sc == '\n' {
                        return false;
                    }
                    if sc == '\\' {
                        p = next_at(text, next_at(text, p));
                    } else if sc == '\'' {
                        p = next_at(text, p);
                        if char_at(text, p) == Some('\'') {
                            p = next_at(text, p);
                        } else {
                            break;
                        }
                    } else {
                        p = next_at(text, p);
                    }
                }
                continue;
            }
            if matches!(c, '"' | '`') {
                let Some(end) = skip_quoted_ident(text, p, driver) else { break };
                p = end;
                continue;
            }
            if c == '(' {
                paren_depth += 1;
                p = next_at(text, p);
                continue;
            }
            if c == ')' {
                paren_depth = paren_depth.saturating_sub(1);
                p = next_at(text, p);
                continue;
            }
            if c.is_alphabetic() || c == '_' {
                let end = scan_word_end(text, p, false);
                let w = &text[p..end];
                if w.eq_ignore_ascii_case("WITH") {
                    // Stopping on another `WITH` bounds total work across any line to O(N).
                    break;
                }
                if paren_depth == 0 && w.eq_ignore_ascii_case("AS") {
                    let after_as = skip_same_line_ws(text, end);
                    return char_at(text, after_as)
                        .is_some_and(|ch| ch.is_alphabetic() || matches!(ch, '_' | '"' | '`'));
                }
                p = end;
                continue;
            }
            p = next_at(text, p);
        }
    }
    false
}

/// Classifies `ALTER …` from its leading target object so routine/alert/task/policy alters stay
/// intact and nameless alters (`SYSTEM`/`SESSION`/`ACCOUNT`) don't consume their action as a name.
pub(super) fn classify_alter(text: &str, after_alter: usize, driver: DbDriver) -> AlterTarget {
    let mut pos = after_alter;
    let mut buf = [0u8; 24];
    for _ in 0..4 {
        let Some((w, end)) = next_word_after(text, pos, driver) else {
            return AlterTarget::Named;
        };
        let Some(u) = ascii_upper(w, &mut buf) else {
            return AlterTarget::Named;
        };
        match u {
            "ONLINE" | "OFFLINE" | "IGNORE" => pos = end,
            "ALERT" | "TASK" | "PROCEDURE" | "PROC" | "FUNCTION" | "TRIGGER" | "EVENT" | "RULE" | "PACKAGE"
            | "POLICY" | "PIPE" => return AlterTarget::NoImplicit,
            "SYSTEM" | "SESSION" | "ACCOUNT" => return AlterTarget::Nameless,
            "DEFAULT" => return AlterTarget::DefaultPrivileges,
            "PUBLICATION" | "EXTENSION" | "GROUP" | "ROLE" => return AlterTarget::Membership,
            _ => return AlterTarget::Named,
        }
    }
    AlterTarget::Named
}

/// Classifies `CREATE …`: returns `None` for routine/trigger/rule/package/event/task/alert/pipe/policy
/// statements (which must not implicit-split), else the expected structural target.
pub(super) fn classify_create(text: &str, after_create: usize, driver: DbDriver) -> Option<CreateTarget> {
    let mut pos = after_create;
    let mut buf = [0u8; 24];
    for _ in 0..8 {
        let Some((w, end)) = next_word_after(text, pos, driver) else {
            return Some(CreateTarget::Simple);
        };
        let Some(u) = ascii_upper(w, &mut buf) else {
            return Some(CreateTarget::Simple);
        };
        match u {
            "OR" | "REPLACE" | "ALTER" | "TEMP" | "TEMPORARY" | "UNLOGGED" | "GLOBAL" | "LOCAL" | "UNIQUE"
            | "MATERIALIZED" | "FOREIGN" | "EXTERNAL" | "DYNAMIC" | "VIRTUAL" | "SECURE" | "TRANSIENT" | "VOLATILE"
            | "EDITIONABLE" | "NONEDITIONABLE" | "AGGREGATE" | "PUBLIC" | "PRIVATE" | "CLUSTERED" | "NONCLUSTERED"
            | "FULLTEXT" | "SPATIAL" | "BITMAP" | "MULTISET" | "SET" | "RECURSIVE" | "HYBRID" | "ICEBERG"
            | "CONCURRENTLY" | "CONSTRAINT" => {
                pos = end;
            }
            "DEFINER" => {
                // `DEFINER = 'user' @ 'host'`, `DEFINER = user@host`, `DEFINER = CURRENT_USER()`.
                let mut j = skip_ws_and_comments(text, end, driver);
                if char_at(text, j) == Some('=') {
                    j = skip_ws_and_comments(text, next_at(text, j), driver);
                }
                let skip_atom = |mut k: usize| -> usize {
                    match char_at(text, k) {
                        Some(q @ ('\'' | '"' | '`')) => {
                            k = next_at(text, k);
                            while let Some(c) = char_at(text, k) {
                                k = next_at(text, k);
                                if c == q {
                                    break;
                                }
                            }
                            k
                        }
                        Some(_) => {
                            while let Some(c) = char_at(text, k)
                                && !c.is_whitespace()
                                && !matches!(c, '@' | '(')
                            {
                                k = next_at(text, k);
                            }
                            if char_at(text, k) == Some('(') && char_at(text, next_at(text, k)) == Some(')') {
                                k = next_at(text, next_at(text, k));
                            }
                            k
                        }
                        None => k,
                    }
                };
                j = skip_atom(j);
                let maybe_at = skip_ws_and_comments(text, j, driver);
                if char_at(text, maybe_at) == Some('@') {
                    j = skip_atom(skip_ws_and_comments(text, next_at(text, maybe_at), driver));
                }
                pos = j;
            }
            "PROCEDURE" | "PROC" | "FUNCTION" | "TRIGGER" | "EVENT" | "PACKAGE" | "RULE" | "TASK" | "ALERT"
            | "PIPE" | "POLICY" => {
                return None;
            }
            "TABLE" => return Some(CreateTarget::Table),
            "VIEW" => return Some(CreateTarget::View),
            "INDEX" => return Some(CreateTarget::Index),
            "SCHEMA" => return Some(CreateTarget::Schema),
            "TYPE" => {
                if next_word_after(text, end, driver).is_some_and(|(next, _)| next.eq_ignore_ascii_case("BODY")) {
                    return None;
                }
                return Some(CreateTarget::Type);
            }
            _ => return Some(CreateTarget::Simple),
        }
    }
    Some(CreateTarget::Simple)
}

pub(super) fn is_explain_target(word: &str) -> bool {
    let mut buf = [0u8; 24];
    ascii_upper(word, &mut buf).is_some_and(|u| {
        matches!(
            u,
            "SELECT"
                | "WITH"
                | "INSERT"
                | "REPLACE"
                | "UPDATE"
                | "DELETE"
                | "MERGE"
                | "VALUES"
                | "TABLE"
                | "CREATE"
                | "EXECUTE"
                | "DECLARE"
                | "REFRESH"
        )
    })
}

pub(super) fn is_alter_object(word: &str) -> bool {
    let mut buf = [0u8; 24];
    ascii_upper(word, &mut buf).is_some_and(|u| {
        matches!(
            u,
            "TABLE"
                | "VIEW"
                | "MATERIALIZED"
                | "INDEX"
                | "SCHEMA"
                | "DATABASE"
                | "ROLE"
                | "USER"
                | "GROUP"
                | "FUNCTION"
                | "PROCEDURE"
                | "PROC"
                | "TRIGGER"
                | "SEQUENCE"
                | "TYPE"
                | "DOMAIN"
                | "EXTENSION"
                | "POLICY"
                | "PUBLICATION"
                | "SUBSCRIPTION"
                | "SERVER"
                | "TABLESPACE"
                | "SYSTEM"
                | "SESSION"
                | "EVENT"
                | "WAREHOUSE"
                | "STAGE"
                | "TASK"
                | "ALERT"
                | "PIPE"
                | "STREAM"
                | "INTEGRATION"
                | "ACCOUNT"
                | "MASKING"
                | "ROW"
                | "DYNAMIC"
                | "EXTERNAL"
                | "FOREIGN"
                | "OPERATOR"
                | "AGGREGATE"
                | "COLLATION"
                | "CONVERSION"
                | "LANGUAGE"
                | "LARGE"
                | "ROUTINE"
                | "RULE"
                | "STATISTICS"
                | "TEXT"
                | "PACKAGE"
                | "SYNONYM"
                | "CLUSTER"
                | "PROFILE"
                | "AUDIT"
                | "RESOURCE"
                | "FILE"
                | "TAG"
                | "NETWORK"
                | "SECURITY"
                | "STORAGE"
                | "COMPUTE"
                | "NOTIFICATION"
                | "SECRET"
                | "CATALOG"
                | "NAMESPACE"
        )
    })
}

pub(super) fn is_drop_object(word: &str) -> bool {
    let mut buf = [0u8; 24];
    is_alter_object(word)
        || ascii_upper(word, &mut buf).is_some_and(|u| {
            matches!(u, "TABLES" | "VIEWS" | "CAST" | "TRANSFORM" | "OWNED" | "DICTIONARY" | "QUOTA" | "SETTINGS")
        })
}

pub(super) fn is_ddl_header_word(word: &str) -> bool {
    is_drop_object(word)
        || matches_any_ci(
            word,
            &[
                "IF",
                "NOT",
                "EXISTS",
                "TEMPORARY",
                "TEMP",
                "PUBLIC",
                "GLOBAL",
                "LOCAL",
                "UNIQUE",
                "CREATE",
                "ON",
                "OWNED",
                "BY",
                "CONCURRENTLY",
            ],
        )
}

pub(super) fn is_create_modifier_or_object(word: &str) -> bool {
    is_alter_object(word)
        || matches_any_ci(
            word,
            &[
                "OR",
                "REPLACE",
                "IF",
                "NOT",
                "EXISTS",
                "TEMP",
                "TEMPORARY",
                "UNLOGGED",
                "GLOBAL",
                "LOCAL",
                "UNIQUE",
                "PUBLIC",
                "PRIVATE",
                "SECURE",
                "TRANSIENT",
                "VOLATILE",
                "VIRTUAL",
                "DICTIONARY",
                "QUOTA",
            ],
        )
}

pub(super) fn is_alter_action(word: &str) -> bool {
    let mut buf = [0u8; 24];
    ascii_upper(word, &mut buf).is_some_and(|u| {
        matches!(
            u,
            "ADD"
                | "DROP"
                | "ALTER"
                | "MODIFY"
                | "CHANGE"
                | "RENAME"
                | "SET"
                | "RESET"
                | "OWNER"
                | "ENABLE"
                | "DISABLE"
                | "VALIDATE"
                | "ATTACH"
                | "DETACH"
                | "INHERIT"
                | "NO"
                | "CLUSTER"
                | "REPLICA"
                | "FORCE"
                | "MOVE"
                | "CONVERT"
                | "CHARACTER"
                | "COLLATE"
                | "DEFAULT"
                | "ENGINE"
                | "AUTO_INCREMENT"
                | "COMMENT"
                | "ALGORITHM"
                | "LOCK"
                | "ORDER"
                | "PARTITION"
                | "TRUNCATE"
                | "EXCHANGE"
                | "REORGANIZE"
                | "REBUILD"
                | "COALESCE"
                | "REMOVE"
                | "CHECK"
                | "OPTIMIZE"
                | "REPAIR"
                | "ANALYZE"
                | "IMPORT"
                | "DISCARD"
                | "WITH"
                | "WITHOUT"
                | "COMPILE"
                | "SWAP"
                | "UNSET"
                | "SUSPEND"
                | "RESUME"
                | "GRANT"
                | "REVOKE"
                | "TO"
                | "PASSWORD"
                | "LOGIN"
                | "NOLOGIN"
                | "SUPERUSER"
                | "NOSUPERUSER"
                | "CREATEDB"
                | "NOCREATEDB"
                | "CREATEROLE"
                | "NOCREATEROLE"
                | "CONNECTION"
                | "VALID"
                | "DEPENDS"
                | "UPDATE"
                | "RESTART"
                | "INCREMENT"
                | "MINVALUE"
                | "MAXVALUE"
                | "START"
                | "CACHE"
                | "CYCLE"
                | "OWNED"
                | "FREEZE"
                | "CLEAR"
                | "FLUSH"
                | "KILL"
        )
    })
}

pub(super) fn is_complete_alter_action(word: &str) -> bool {
    let mut buf = [0u8; 24];
    ascii_upper(word, &mut buf).is_some_and(|u| {
        matches!(
            u,
            "COMPILE"
                | "SUSPEND"
                | "RESUME"
                | "LOGIN"
                | "NOLOGIN"
                | "SUPERUSER"
                | "NOSUPERUSER"
                | "CREATEDB"
                | "NOCREATEDB"
                | "CREATEROLE"
                | "NOCREATEROLE"
                | "CYCLE"
                | "RESTART"
        )
    })
}

pub(super) fn is_clause_after_order_by(word: &str) -> bool {
    let mut buf = [0u8; 24];
    ascii_upper(word, &mut buf).is_some_and(|u| {
        matches!(
            u,
            "LIMIT"
                | "OFFSET"
                | "FETCH"
                | "NULLS"
                | "FOR"
                | "UNION"
                | "INTERSECT"
                | "EXCEPT"
                | "MINUS"
                | "INTO"
                | "OPTION"
                | "WINDOW"
                | "HAVING"
                | "WHERE"
                | "GROUP"
                | "ORDER"
                | "SET"
                | "VALUES"
                | "FROM"
                | "JOIN"
                | "ON"
                | "USING"
                | "RETURNING"
                | "SETTINGS"
                | "FORMAT"
                | "QUALIFY"
                | "WITH"
                | "COLLATE"
                | "LOCK"
                | "ASC"
                | "DESC"
                | "FIRST"
                | "LAST"
        )
    })
}

/// Strictly clause/operator/starter keywords that cannot terminate a complete SQL statement.
/// Unreserved nouns commonly used as table/column names (`user`, `event`, `comment`, `type`,
/// `role`, `value`, `key`, `level`…) are deliberately excluded here.
pub(super) fn is_dangling_keyword(word: &str) -> bool {
    let mut buf = [0u8; 24];
    ascii_upper(word, &mut buf).is_some_and(|u| {
        matches!(
            u,
            "SELECT"
                | "DISTINCT"
                | "WITH"
                | "RECURSIVE"
                | "INSERT"
                | "REPLACE"
                | "INTO"
                | "UPDATE"
                | "DELETE"
                | "MERGE"
                | "USING"
                | "VALUES"
                | "SET"
                | "FROM"
                | "WHERE"
                | "HAVING"
                | "QUALIFY"
                | "JOIN"
                | "INNER"
                | "LEFT"
                | "RIGHT"
                | "FULL"
                | "CROSS"
                | "NATURAL"
                | "OUTER"
                | "LATERAL"
                | "STRAIGHT_JOIN"
                | "APPLY"
                | "SEMI"
                | "ANTI"
                | "AND"
                | "OR"
                | "NOT"
                | "IS"
                | "IN"
                | "LIKE"
                | "ILIKE"
                | "SIMILAR"
                | "BETWEEN"
                | "CASE"
                | "WHEN"
                | "THEN"
                | "ELSE"
                | "CAST"
                | "EXISTS"
                | "ANY"
                | "SOME"
                | "OVER"
                | "WITHIN"
                | "AS"
                | "BY"
                | "ORDER"
                | "GROUP"
                | "PARTITION"
                | "WINDOW"
                | "LIMIT"
                | "OFFSET"
                | "FETCH"
                | "NEXT"
                | "PRIOR"
                | "TO"
                | "OF"
                | "FOR"
                | "DO"
                | "UNION"
                | "INTERSECT"
                | "EXCEPT"
                | "MINUS"
                | "IF"
                | "CREATE"
                | "ALTER"
                | "DROP"
                | "TRUNCATE"
                | "EXPLAIN"
                | "GRANT"
                | "REVOKE"
                | "RETURNING"
                | "WITHOUT"
                | "INTERVAL"
                | "ESCAPE"
                | "COLLATE"
        )
    })
}
