//! SQL tokens for the formatter, and the words it knows. Literals and comments end where [`crate::split`] ends them.

use super::Dialect;
use crate::DbDriver;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Word,
    /// A quoted name.
    Quoted,
    String,
    Number,
    Param,
    Punct,
    Comment,
}

/// A token or a comment; `from` and `to` count characters.
#[derive(Debug, Clone)]
pub(crate) struct Item {
    pub kind: Kind,
    pub text: String,
    /// The upper-cased text of a word, for keyword checks.
    pub upper: String,
    pub from: usize,
    pub to: usize,
}

impl Item {
    pub fn new(kind: Kind, text: &[char], from: usize, to: usize, dialect: Dialect) -> Self {
        let text: String = text[from..to].iter().collect();
        let upper = if kind == Kind::Word { upper(&text, dialect) } else { text.clone() };
        Self { kind, text, upper, from, to }
    }

    pub fn is(&self, punct: &str) -> bool {
        self.kind == Kind::Punct && self.text == punct
    }

    pub fn is_line_comment(&self) -> bool {
        self.kind == Kind::Comment && ["--", "#", "//"].iter().any(|p| self.text.starts_with(p))
    }
}

fn upper(word: &str, dialect: Dialect) -> String {
    // DuckDB folds ASCII letters only.
    if dialect == Dialect::Duckdb { word.to_ascii_uppercase() } else { word.to_uppercase() }
}

fn starts_word(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn in_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn ends_stage(c: char) -> bool {
    c.is_whitespace() || "(),;'".contains(c)
}

fn find(text: &[char], what: &str, from: usize) -> Option<usize> {
    let what: Vec<char> = what.chars().collect();
    (from..(text.len() + 1).saturating_sub(what.len())).find(|&i| text[i..].starts_with(&what))
}

fn starts(text: &[char], at: usize, what: &str) -> bool {
    text.get(at..).is_some_and(|t| what.chars().enumerate().all(|(i, c)| t.get(i) == Some(&c)))
}

/// Where the block comment opened before `from` closes (at its `*/`).
fn comment_end(text: &[char], from: usize, nested: bool) -> Option<usize> {
    let (mut depth, mut i) = (1, from);
    while i + 1 < text.len() {
        if starts(text, i, "*/") {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
            i += 2;
        } else if nested && starts(text, i, "/*") {
            depth += 1;
            i += 2;
        } else {
            i += 1;
        }
    }
    None
}

/// The end of the quoted run opening at `start`; a doubled closing character stands for itself.
fn quoted(text: &[char], start: usize, close: char, backslash: bool) -> usize {
    let mut j = start + 1;
    while j < text.len() {
        if backslash && text[j] == '\\' {
            j += 2;
        } else if text[j] == close {
            if text.get(j + 1) != Some(&close) {
                return j + 1;
            }
            j += 2;
        } else {
            j += 1;
        }
    }
    text.len()
}

/// The end of the dollar tag (`$$`, `$body$`) opening at `at`.
fn dollar_tag(text: &[char], at: usize) -> Option<usize> {
    let mut j = at + 1;
    while text.get(j).is_some_and(|&c| if j == at + 1 { starts_word(c) } else { in_word(c) && c != '$' }) {
        j += 1;
    }
    (text.get(j) == Some(&'$')).then_some(j + 1)
}

/// The tokens and comments of `text` in their order.
pub(crate) fn lex(text: &[char], dialect: Dialect) -> Vec<Item> {
    use DbDriver::*;
    let is = |d: DbDriver| dialect == Dialect::Db(d);
    let duckdb = dialect == Dialect::Duckdb;
    let (mysql, clickhouse, snowflake) = (is(Mysql), is(Clickhouse), is(Snowflake));
    let (postgres, sqlite, sql_server) = (is(Postgres), is(Sqlite), is(SqlServer));
    let n = text.len();
    let run = |from: usize, keep: &dyn Fn(char) -> bool| {
        text[from.min(n)..].iter().position(|&c| !keep(c)).map_or(n, |p| from + p)
    };
    let mut items = Vec::new();
    let mut i = 0;
    while i < n {
        let c = text[i];
        let next = text.get(i + 1).copied();
        let blank_after = || text.get(i + 2).is_none_or(|&c| c <= ' ' || c == '\u{7f}');
        let (kind, to) = if matches!(c, ' ' | '\t' | '\n' | '\r') {
            i += 1;
            continue;
        } else if c == '-' && next == Some('-') && (!mysql || blank_after())
            || c == '#' && mysql
            || c == '/' && next == Some('/') && snowflake
        {
            (Kind::Comment, run(i, &|c| c != '\n'))
        } else if c == '/' && next == Some('*') {
            (Kind::Comment, comment_end(text, i + 2, postgres || sql_server || duckdb).map_or(n, |e| e + 2))
        } else if (postgres || duckdb) && matches!(c, 'E' | 'e') && next == Some('\'') {
            (Kind::String, quoted(text, i + 1, '\'', true))
        } else if c == '\'' {
            (Kind::String, quoted(text, i, '\'', mysql || clickhouse || snowflake))
        } else if c == '"' {
            (if mysql { Kind::String } else { Kind::Quoted }, quoted(text, i, '"', mysql || clickhouse))
        } else if c == '`' && (mysql || clickhouse || sqlite) {
            (Kind::Quoted, quoted(text, i, '`', clickhouse))
        } else if c == '[' && (sqlite || sql_server) && find(text, "]", i).is_some() {
            let close = find(text, "]", i).map_or(n, |e| e + 1);
            (Kind::Quoted, if sql_server { quoted(text, i, ']', false) } else { close })
        } else if c == '$' && (postgres || duckdb) {
            match dollar_tag(text, i) {
                Some(end) => {
                    let tag: String = text[i..end].iter().collect();
                    (Kind::String, find(text, &tag, end).map_or(n, |e| e + end - i))
                }
                None => (Kind::Param, run(i + 1, &|c| c.is_ascii_digit() || duckdb && in_word(c))),
            }
        } else if c == '$' && snowflake {
            if next == Some('$') {
                (Kind::String, find(text, "$$", i + 2).map_or(n, |e| e + 2))
            } else {
                let to = run(i + 1, &in_word);
                (if to > i + 1 { Kind::Param } else { Kind::Punct }, to)
            }
        } else if c == '@' && snowflake && next.is_some_and(|c| starts_word(c) || "~%\"".contains(c)) {
            // A stage with its path: `@stage/dir/file.csv`.
            (Kind::Param, run(i + 1, &|c| !ends_stage(c)))
        } else if c.is_ascii_digit() || c == '.' && next.is_some_and(|c| c.is_ascii_digit()) {
            (Kind::Number, run(i + 1, &|c| c.is_ascii_hexdigit() || matches!(c, '.' | '_' | 'x' | 'X')))
        } else if starts_word(c) {
            let j = run(i + 1, &in_word);
            let word: String = text[i..j].iter().collect::<String>().to_ascii_lowercase();
            let delimiter = text.get(j + 1).copied().filter(|c| !c.is_whitespace());
            match delimiter {
                Some(open) if is(Oracle) && text.get(j) == Some(&'\'') && matches!(&*word, "q" | "nq") => {
                    let close = match open {
                        '[' => ']',
                        '(' => ')',
                        '{' => '}',
                        '<' => '>',
                        c => c,
                    };
                    (Kind::String, find(text, &format!("{close}'"), j + 2).map_or(n, |e| e + 2))
                }
                // A location of PUT and GET (`file:///tmp/data.csv`): its `//` starts no comment.
                _ if snowflake && starts(text, j, "://") => (Kind::Param, run(j, &|c| !ends_stage(c))),
                _ => (Kind::Word, j),
            }
        } else if matches!(c, '?' | ':' | '@')
            && next.is_some_and(starts_word)
            && !(c == ':' && i > 0 && text[i - 1] == ':')
            // Snowflake's `col:path` reads a VARIANT.
            && !(c == ':' && snowflake && i > 0 && (in_word(text[i - 1]) || ")]\"'".contains(text[i - 1])))
        {
            (Kind::Param, run(i + 1, &in_word))
        } else {
            let two: String = text[i..n.min(i + 2)].iter().collect();
            let pair = matches!(&*two, "::" | "<=" | ">=" | "<>" | "!=" | "||" | "->" | "=>" | ":=")
                || postgres && matches!(&*two, "&&" | "@>" | "<@" | "?|" | "?&")
                || duckdb && two == "//";
            let len = if two == "->" && text.get(i + 2) == Some(&'>') { 3 } else { 1 + usize::from(pair) };
            (Kind::Punct, i + len)
        };
        let to = to.min(n);
        items.push(Item::new(kind, text, i, to, dialect));
        i = to;
    }
    items
}

fn has(list: &str, word: &str) -> bool {
    list.split_ascii_whitespace().any(|w| w == word)
}

/// Words that have to be quoted to be names.
const RESERVED: &str = "ALL AND ANY AS ASC BETWEEN BY CASE CAST CHECK COLLATE COLUMN CONSTRAINT CREATE CROSS CURRENT_DATE \
    CURRENT_TIME CURRENT_TIMESTAMP DEFAULT DELETE DESC DISTINCT DROP ELSE END EXCEPT EXISTS FALSE FETCH FOR FOREIGN FROM \
    FULL GRANT GROUP HAVING IN INNER INSERT INTERSECT INTO IS JOIN LEFT LIKE LIMIT NATURAL NOT NULL OFFSET ON OR ORDER \
    OUTER PRIMARY REFERENCES RIGHT SELECT SET TABLE THEN TO TRUE UNION UNIQUE UPDATE USING VALUES WHEN WHERE WINDOW WITH";

const SNOWFLAKE_RESERVED: &str = "ACCOUNT ALTER ASOF CONNECT CONNECTION CURRENT CURRENT_USER DATABASE FOLLOWING GSCLUSTER \
    ILIKE INCREMENT ISSUE LATERAL LOCALTIME LOCALTIMESTAMP MATCH_RECOGNIZE MINUS OF ORGANIZATION PIVOT QUALIFY REGEXP \
    REVOKE RLIKE ROW ROWS SAMPLE SCHEMA SOME START TABLESAMPLE TRIGGER TRY_CAST UNPIVOT VIEW WHENEVER";

/// Transact-SQL's reserved words, less those called like functions (`COALESCE`, `CONVERT`, `NULLIF`, `TRY_CONVERT`).
const SQL_SERVER_RESERVED: &str = "ADD ALTER AUTHORIZATION BACKUP BEGIN BREAK BROWSE BULK CASCADE CHECKPOINT CLOSE \
    CLUSTERED COMMIT COMPUTE CONTAINS CONTAINSTABLE CONTINUE CURRENT CURRENT_USER CURSOR DATABASE DBCC DEALLOCATE \
    DECLARE DENY DISK DISTRIBUTED DOUBLE DUMP ERRLVL ESCAPE EXEC EXECUTE EXIT EXTERNAL FILE FILLFACTOR FREETEXT \
    FREETEXTTABLE FUNCTION GOTO HOLDLOCK IDENTITY IDENTITY_INSERT IDENTITYCOL IF INDEX KEY KILL LINENO LOAD MERGE \
    NATIONAL NOCHECK NONCLUSTERED OF OFF OFFSETS OPEN OPENDATASOURCE OPENQUERY OPENROWSET OPENXML OPTION OVER PERCENT \
    PIVOT PLAN PRECISION PRINT PROC PROCEDURE PUBLIC RAISERROR READ READTEXT RECONFIGURE REPLICATION RESTORE RESTRICT \
    RETURN REVERT REVOKE ROLLBACK ROWCOUNT ROWGUIDCOL RULE SAVE SCHEMA SECURITYAUDIT SESSION_USER SETUSER SHUTDOWN SOME \
    STATISTICS SYSTEM_USER TABLESAMPLE TEXTSIZE TOP TRAN TRANSACTION TRIGGER TRUNCATE TSEQUAL UNPIVOT UPDATETEXT USE \
    USER VARYING VIEW WAITFOR WHILE WITHIN WRITETEXT";

const DUCKDB_RESERVED: &str = "ANALYSE ANALYZE ARRAY ASYMMETRIC BOTH DEFERRABLE DESCRIBE DO INITIALLY LAMBDA LATERAL \
    LEADING ONLY PIVOT PIVOT_LONGER PIVOT_WIDER PLACING QUALIFY RETURNING SHOW SOME SUMMARIZE SYMMETRIC TRAILING UNPIVOT \
    VARIADIC";

/// Words that read as keywords wherever they are not part of a qualified name.
const KEYWORDS: &str = "SELECT FROM WHERE GROUP ORDER HAVING LIMIT OFFSET UNION INTERSECT EXCEPT JOIN INNER LEFT RIGHT \
    FULL CROSS NATURAL OUTER ON USING SET VALUES RETURNING INTO WINDOW FETCH FOR LATERAL AS WITH UPDATE DELETE INSERT \
    AND OR NOT WHEN THEN ELSE END CASE BY ASC DESC IS IN LIKE ILIKE BETWEEN EXISTS NULL STRAIGHT_JOIN ADD ALTER \
    AUTO_INCREMENT AUTOINCREMENT BEGIN CASCADE COMMIT CONFLICT DATABASE DO DISTINCT DROP ESCAPE EXPLAIN IF IGNORE INDEX \
    KEY MERGE NOTHING NULLS OVER PARTITION RECURSIVE RENAME REPLACE RESTRICT ROLLBACK SCHEMA TEMPORARY TRUNCATE VIEW \
    TRUE FALSE";

fn own_keywords(dialect: Dialect) -> &'static str {
    use DbDriver::*;
    match dialect {
        Dialect::Duckdb => {
            "ATTACH DETACH USE COPY MACRO DESCRIBE SHOW TABLES DATABASES SUMMARIZE PIVOT UNPIVOT GLOB SIMILAR TO"
        }
        Dialect::Db(Clickhouse) => "MATERIALIZED SHOW DATABASES TABLES DESCRIBE USE OPTIMIZE",
        Dialect::Db(Snowflake) => {
            "STAGE FILE FORMAT SEQUENCE FUNCTION PROCEDURE SESSION WAREHOUSE UNDROP COPY PUT GET LIST REMOVE CALL EXECUTE \
             IMMEDIATE USE ROLE SHOW TABLES VIEWS SCHEMAS DATABASES WAREHOUSES PARAMETERS DESCRIBE GRANT REVOKE UNSET \
             ASOF FLATTEN RLIKE REGEXP ANY"
        }
        Dialect::Db(Sqlite) => "PRAGMA VACUUM ATTACH TRIGGER GLOB REGEXP",
        Dialect::Db(Mysql) => "SHOW TABLES DESCRIBE USE START TRANSACTION REGEXP",
        Dialect::Db(Oracle) => "SEQUENCE PROCEDURE FUNCTION TRIGGER SESSION GRANT REVOKE CONNECT PRIOR START",
        Dialect::Db(Postgres) => "FUNCTION MATERIALIZED TO COPY ANALYZE VACUUM ANY SIMILAR",
        Dialect::Db(SqlServer) => "FUNCTION MATERIALIZED TO COPY ANALYZE VACUUM",
        Dialect::Db(Jdbc | Mongodb) => "",
    }
}

pub(crate) fn is_reserved(word: &str, dialect: Dialect) -> bool {
    let word = &*upper(word, dialect);
    has(RESERVED, word)
        || match dialect {
            Dialect::Db(DbDriver::Snowflake) => has(SNOWFLAKE_RESERVED, word),
            Dialect::Db(DbDriver::SqlServer) => has(SQL_SERVER_RESERVED, word),
            Dialect::Duckdb => has(DUCKDB_RESERVED, word),
            _ => false,
        }
}

pub(crate) fn is_keyword(word: &str, dialect: Dialect) -> bool {
    is_reserved(word, dialect) || {
        let word = &*upper(word, dialect);
        has(KEYWORDS, word) || has(own_keywords(dialect), word)
    }
}
