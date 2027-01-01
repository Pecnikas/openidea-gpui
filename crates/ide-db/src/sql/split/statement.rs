//! Where a statement ends without a semicolon.

use super::Body;
use crate::source::DbDriver;
use crate::sql::split::scan::{
    ascii_upper, char_at, last_char_at, next_at, next_word_after, scan_word_end, skip_chars, skip_same_line_ws,
    skip_ws, skip_ws_and_comments, word_at,
};
use crate::sql::split::words::{
    classify_alter, classify_create, is_alter_action, is_alter_object, is_clause_after_order_by,
    is_complete_alter_action, is_create_modifier_or_object, is_cte_name_followed_by_as, is_cte_with,
    is_dangling_keyword, is_ddl_header_word, is_drop_object, is_explain_target,
};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum LastToken {
    #[default]
    None,
    Value,
    Operator,
    Dangling,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum StmtKind {
    #[default]
    Unknown,
    Select,
    With,
    Insert,
    Update,
    Delete,
    Merge,
    Explain,
    Create,
    Alter,
    Transaction,
    Grant,
    Load,
    Vacuum,
    Conditional,
    DeclareSql,
    NoImplicit,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum CreateTarget {
    #[default]
    None,
    Table,
    View,
    Index,
    Type,
    Schema,
    Simple,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AlterTarget {
    NoImplicit,
    Nameless,
    DefaultPrivileges,
    Membership,
    Named,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum UpsertKind {
    #[default]
    None,
    MysqlDuplicateKey,
    ConflictDo,
}

#[derive(Default)]
pub(super) struct StmtTracker {
    kind: StmtKind,
    last: LastToken,
    has_body: bool,
    create_target: CreateTarget,
    create_saw_as: bool,
    in_create_schema: bool,
    is_revoke: bool,
    is_set_or_pragma: bool,
    other_awaits_target: bool,
    other_can_embed_stmt: bool,
    from_first: bool,
    insert_multi_table: bool,
    insert_expect_table: bool,
    alter_expect_object: bool,
    alter_expect_name: bool,
    alter_default_privileges: bool,
    alter_is_membership: bool,
    load_saw_into_table: bool,
    load_saw_set: bool,
    vacuum_saw_target: bool,
    prev_was_for: bool,
    prev_was_default: bool,
    prev_was_on: bool,
    prev_was_on_duplicate: bool,
    prev_was_then: bool,
    prev_was_equals: bool,
    prev_was_to: bool,
    prev_was_dot: bool,
    prev_was_from_or_join: bool,
    prev_was_character: bool,
    prev_was_returning_or_unlisten: bool,
    after_set_op: bool,
    expect_upsert_update: UpsertKind,
    expect_set: bool,
    expr_case_depth: usize,
    pub(super) line_has_code: bool,
    pub(super) split_cut: Option<usize>,
}

impl StmtTracker {
    pub(super) fn on_code(&mut self) {
        self.line_has_code = true;
        self.split_cut = None;
    }

    pub(super) fn on_newline(&mut self, after_newline: usize) {
        if self.line_has_code {
            self.split_cut = Some(after_newline);
            self.line_has_code = false;
        }
    }

    fn clear_word_flags(&mut self) {
        self.prev_was_for = false;
        self.prev_was_default = false;
        self.prev_was_on = false;
        self.prev_was_on_duplicate = false;
        self.prev_was_then = false;
        self.prev_was_equals = false;
        self.prev_was_to = false;
        self.prev_was_dot = false;
        self.prev_was_from_or_join = false;
        self.prev_was_character = false;
        self.prev_was_returning_or_unlisten = false;
    }

    pub(super) fn on_value(&mut self, top_level: bool) {
        self.on_code();
        if !top_level {
            return;
        }
        self.clear_word_flags();
        self.last = LastToken::Value;
        match self.kind {
            StmtKind::Select | StmtKind::Delete | StmtKind::Other | StmtKind::Transaction => self.has_body = true,
            StmtKind::Insert if self.insert_expect_table => self.insert_expect_table = false,
            StmtKind::Create if matches!(self.create_target, CreateTarget::Simple | CreateTarget::Schema) => {
                self.has_body = true;
            }
            StmtKind::Alter if self.alter_expect_name => self.alter_expect_name = false,
            StmtKind::Load if self.load_saw_into_table => self.has_body = true,
            StmtKind::Vacuum => self.vacuum_saw_target = true,
            _ => {}
        }
    }

    pub(super) fn on_operator(&mut self, top_level: bool) {
        self.on_code();
        if !top_level {
            return;
        }
        self.clear_word_flags();
        self.last = LastToken::Operator;
    }

    pub(super) fn on_equals(&mut self, top_level: bool) {
        self.on_code();
        if !top_level {
            return;
        }
        self.clear_word_flags();
        self.prev_was_equals = true;
        self.last = LastToken::Operator;
    }

    pub(super) fn on_dot(&mut self, top_level: bool) {
        self.on_code();
        if !top_level {
            return;
        }
        self.clear_word_flags();
        self.prev_was_dot = true;
        self.last = LastToken::Operator;
    }

    pub(super) fn on_star(&mut self, top_level: bool) {
        self.on_code();
        if !top_level {
            return;
        }
        let complete = self.prev_was_returning_or_unlisten || self.prev_was_dot;
        self.clear_word_flags();
        if complete {
            self.last = LastToken::Value;
            if matches!(self.kind, StmtKind::Select | StmtKind::Other) {
                self.has_body = true;
            }
        } else {
            self.last = LastToken::Operator;
        }
    }

    pub(super) fn on_open_paren(&mut self, text: &str, after_paren: usize, driver: DbDriver) {
        self.on_code();
        self.clear_word_flags();
        self.after_set_op = false;
        if self.kind == StmtKind::Unknown && self.last == LastToken::None {
            let mut pos = skip_ws_and_comments(text, after_paren, driver);
            while char_at(text, pos) == Some('(') {
                pos = skip_ws_and_comments(text, next_at(text, pos), driver);
            }
            if next_word_after(text, pos, driver)
                .is_some_and(|(w, _)| matches_any_ci(w, &["SELECT", "WITH", "VALUES", "TABLE"]))
            {
                self.kind = StmtKind::Select;
                self.has_body = true;
            }
            return;
        }
        match self.kind {
            StmtKind::Select => self.has_body = true,
            StmtKind::Create
                if self.create_saw_as
                    || matches!(self.create_target, CreateTarget::Table | CreateTarget::Index | CreateTarget::Type) =>
            {
                self.has_body = true;
            }
            _ => {}
        }
    }

    pub(super) fn on_close_paren(&mut self) {
        self.on_code();
        self.clear_word_flags();
        self.last = LastToken::Value;
        if matches!(self.kind, StmtKind::Select | StmtKind::Other) {
            self.has_body = true;
        }
    }

    fn is_complete(&self) -> bool {
        if matches!(self.kind, StmtKind::Unknown | StmtKind::NoImplicit | StmtKind::Conditional | StmtKind::DeclareSql)
        {
            return false;
        }
        if !self.has_body
            || self.last != LastToken::Value
            || self.expr_case_depth > 0
            || self.after_set_op
            || self.expect_upsert_update != UpsertKind::None
            || self.expect_set
        {
            return false;
        }
        true
    }

    pub(super) fn should_split_at(&self, text: &str, i: usize, driver: DbDriver) -> bool {
        if !self.is_complete() {
            return false;
        }
        let end = scan_word_end(text, i, driver == DbDriver::Postgres);
        let word = &text[i..end];
        self.starts_new_statement(word, text, end, driver)
    }

    fn starts_new_statement(&self, word: &str, text: &str, after: usize, driver: DbDriver) -> bool {
        let mut buf = [0u8; 24];
        let Some(upper) = ascii_upper(word, &mut buf) else {
            return false;
        };
        match upper {
            "SELECT" => {
                if self.from_first || !has_statement_argument(text, after, driver) {
                    return false;
                }
                // MySQL allows `CREATE TABLE t (cols) [options] SELECT …` without `AS`.
                if driver == DbDriver::Mysql
                    && self.kind == StmtKind::Create
                    && self.create_target == CreateTarget::Table
                {
                    return false;
                }
                true
            }
            "WITH" => is_cte_with(text, after, driver),
            "VALUES" => {
                !matches!(self.kind, StmtKind::Insert | StmtKind::Merge)
                    && char_at(text, skip_ws_and_comments(text, after, driver)) == Some('(')
            }
            "INSERT" | "MERGE" => has_statement_argument(text, after, driver),
            "UPDATE" => {
                if !has_statement_argument(text, after, driver) {
                    return false;
                }
                // Oracle `ALTER TABLE … DROP/MOVE/SPLIT/TRUNCATE PARTITION … UPDATE [GLOBAL] INDEXES`.
                if self.kind == StmtKind::Alter
                    && let Some((w, end)) = next_word_after(text, after, driver)
                    && (w.eq_ignore_ascii_case("INDEXES")
                        || (w.eq_ignore_ascii_case("GLOBAL")
                            && next_word_after(text, end, driver)
                                .is_some_and(|(n, _)| n.eq_ignore_ascii_case("INDEXES"))))
                {
                    return false;
                }
                true
            }
            "DELETE" => {
                // `DELETE WHERE …` (Oracle MERGE / ClickHouse ALTER) and `DELETE ROWS` (ON COMMIT) are never standalone.
                has_statement_argument(text, after, driver)
                    && !next_word_after(text, after, driver).is_some_and(|(w, _)| matches_any_ci(w, &["WHERE", "ROWS"]))
            }
            "REPLACE" => {
                let next_pos = skip_ws_and_comments(text, after, driver);
                if char_at(text, next_pos) == Some('(') {
                    return false;
                }
                next_word_after(text, after, driver).is_some_and(|(w, _)| {
                    matches_any_ci(w, &["INTO", "LOW_PRIORITY", "DELAYED"]) || !is_dangling_keyword(w)
                }) || matches!(char_at(text, next_pos), Some('"' | '`' | '['))
            }
            "CREATE" | "GRANT" => !self.in_create_schema && has_statement_argument(text, after, driver),
            "REVOKE" => {
                has_statement_argument(text, after, driver)
                    && !(self.kind == StmtKind::Grant
                        && next_word_after(text, after, driver).is_some_and(|(w, _)| w.eq_ignore_ascii_case("CURRENT")))
            }
            "ALTER" => {
                let Some((mut next, mut pos)) = next_word_after(text, after, driver) else { return false };
                while matches_any_ci(next, &["ONLINE", "OFFLINE", "IGNORE"]) {
                    let Some((w, p)) = next_word_after(text, pos, driver) else { return false };
                    (next, pos) = (w, p);
                }
                if next.eq_ignore_ascii_case("DEFAULT") {
                    return next_word_after(text, pos, driver)
                        .is_some_and(|(w, _)| w.eq_ignore_ascii_case("PRIVILEGES"));
                }
                is_alter_object(next)
            }
            "DROP" => {
                let Some((mut next, mut pos)) = next_word_after(text, after, driver) else { return false };
                while matches_any_ci(
                    next,
                    &[
                        "TEMPORARY",
                        "TEMP",
                        "MATERIALIZED",
                        "FOREIGN",
                        "EXTERNAL",
                        "DYNAMIC",
                        "PUBLIC",
                        "GLOBAL",
                        "LOCAL",
                        "SHARED",
                        "UNIQUE",
                        "PRIVATE",
                        "SECURE",
                        "TRANSIENT",
                        "VOLATILE",
                        "VIRTUAL",
                    ],
                ) {
                    let Some((w, p)) = next_word_after(text, pos, driver) else { return false };
                    (next, pos) = (w, p);
                }
                if !is_drop_object(next) {
                    return false;
                }
                if self.kind == StmtKind::Alter {
                    if matches_any_ci(
                        next,
                        &[
                            "INDEX",
                            "KEY",
                            "POLICY",
                            "RULE",
                            "TRIGGER",
                            "CONSTRAINT",
                            "COLUMN",
                            "PARTITION",
                            "STATISTICS",
                            "MASKING",
                            "ROW",
                        ],
                    ) {
                        return false;
                    }
                    if self.alter_is_membership
                        && matches_any_ci(
                            next,
                            &["TABLE", "TABLES", "SCHEMA", "USER", "ROLE", "VIEW", "FUNCTION", "SEQUENCE"],
                        )
                    {
                        return false;
                    }
                }
                true
            }
            "TRUNCATE" => {
                has_statement_argument(text, after, driver)
                    && !next_word_after(text, after, driver).is_some_and(|(w, _)| w.eq_ignore_ascii_case("PARTITION"))
            }
            "RENAME" => next_word_after(text, after, driver)
                .is_some_and(|(w, _)| matches_any_ci(w, &["TABLE", "TABLES", "DATABASE", "VIEW", "DICTIONARY"])),
            "COMMENT" => next_word_after(text, after, driver).is_some_and(|(w, _)| w.eq_ignore_ascii_case("ON")),
            "USE" => {
                has_non_clause_argument(text, after, driver)
                    && !next_word_after(text, after, driver).is_some_and(|(w, _)| matches_any_ci(w, &["INDEX", "KEY"]))
            }
            "DESC" => {
                let same_line = skip_same_line_ws(text, after);
                let Some(ch) = char_at(text, same_line) else { return false };
                if matches!(ch, '"' | '`' | '[') {
                    return true;
                }
                if ch.is_alphabetic() || ch == '_' {
                    let end = scan_word_end(text, same_line, driver == DbDriver::Postgres);
                    return !is_clause_after_order_by(&text[same_line..end]);
                }
                false
            }
            "SET" => {
                if !has_non_clause_argument(text, after, driver)
                    || matches!(self.kind, StmtKind::Alter | StmtKind::Merge)
                {
                    return false;
                }
                if self.kind == StmtKind::Load && !self.load_saw_set {
                    return false;
                }
                if let Some((next, next_end)) = next_word_after(text, after, driver) {
                    if next.eq_ignore_ascii_case("NULL") {
                        return false;
                    }
                    if next.eq_ignore_ascii_case("DEFAULT")
                        && !next_word_after(text, next_end, driver).is_some_and(|(w, _)| w.eq_ignore_ascii_case("ROLE"))
                    {
                        return false;
                    }
                }
                true
            }
            "BEGIN" => {
                !next_word_after(text, after, driver).is_some_and(|(w, _)| matches_any_ci(w, &["CATCH", "ATOMIC"]))
            }
            "START" => next_word_after(text, after, driver).is_some_and(|(w, _)| w.eq_ignore_ascii_case("TRANSACTION")),
            "END" => {
                next_word_after(text, after, driver).is_some_and(|(w, _)| matches_any_ci(w, &["TRANSACTION", "WORK"]))
            }
            "COMMIT" | "ROLLBACK" | "VACUUM" | "REINDEX" => true,
            "RELEASE" => next_word_after(text, after, driver)
                .is_some_and(|(w, _)| w.eq_ignore_ascii_case("SAVEPOINT") || !is_dangling_keyword(w)),
            "EXECUTE" => {
                has_statement_argument(text, after, driver)
                    && !next_word_after(text, after, driver)
                        .is_some_and(|(w, _)| matches_any_ci(w, &["FUNCTION", "PROCEDURE"]))
            }
            "ANALYZE" | "ANALYSE" => {
                if self.kind == StmtKind::Alter || (self.kind == StmtKind::Vacuum && !self.vacuum_saw_target) {
                    return false;
                }
                !next_word_after(text, after, driver).is_some_and(|(w, _)| w.eq_ignore_ascii_case("PARTITION"))
            }
            "ATTACH" | "DETACH" => {
                self.kind != StmtKind::Alter
                    && has_statement_argument(text, after, driver)
                    && !next_word_after(text, after, driver).is_some_and(|(w, _)| w.eq_ignore_ascii_case("PARTITION"))
            }
            "RESET" => self.kind != StmtKind::Alter && has_statement_argument(text, after, driver),
            "REFRESH" => next_word_after(text, after, driver).is_some_and(|(w, _)| {
                matches_any_ci(w, &["MATERIALIZED", "DYNAMIC", "TABLE", "VIEW", "PIPE", "STAGE", "EXTERNAL", "ICEBERG"])
            }),
            "LOCK" => {
                next_word_after(text, after, driver).is_some_and(|(w, _)| matches_any_ci(w, &["TABLE", "TABLES"]))
            }
            "UNLOCK" => next_word_after(text, after, driver).is_some_and(|(w, _)| w.eq_ignore_ascii_case("TABLES")),
            "OPTIMIZE" | "REPAIR" | "CHECK" => {
                self.kind != StmtKind::Alter
                    && next_word_after(text, after, driver)
                        .is_some_and(|(w, _)| matches_any_ci(w, &["TABLE", "TABLES"]))
            }
            "LOAD" => {
                let next_pos = skip_ws_and_comments(text, after, driver);
                char_at(text, next_pos) == Some('\'')
                    || next_word_after(text, after, driver)
                        .is_some_and(|(w, _)| matches_any_ci(w, &["DATA", "XML", "EXTENSION", "INDEX"]))
            }
            "COPY" => {
                has_statement_argument(text, after, driver)
                    && !next_word_after(text, after, driver)
                        .is_some_and(|(w, _)| matches_any_ci(w, &["GRANTS", "CURRENT"]))
            }
            "DO" => {
                let next_pos = skip_ws_and_comments(text, after, driver);
                matches!(char_at(text, next_pos), Some('$' | '\''))
                    || next_word_after(text, after, driver).is_some_and(|(w, _)| w.eq_ignore_ascii_case("LANGUAGE"))
            }
            "DECLARE" => {
                let next_pos = skip_ws_and_comments(text, after, driver);
                matches!(char_at(text, next_pos), Some('@' | '"' | '`' | '['))
                    || next_word_after(text, after, driver).is_some()
            }
            "IF" => {
                if driver != DbDriver::SqlServer || !has_statement_argument(text, after, driver) {
                    return false;
                }
                // `ALTER TABLE t DROP COLUMN\nIF EXISTS col`: `IF EXISTS <ident>` (not `IF EXISTS (`) is a clause.
                if self.kind == StmtKind::Alter
                    && let Some((w, end)) = next_word_after(text, after, driver)
                    && w.eq_ignore_ascii_case("EXISTS")
                {
                    let after_exists = skip_ws_and_comments(text, end, driver);
                    if char_at(text, after_exists) != Some('(') {
                        return false;
                    }
                }
                true
            }
            "WHILE" => driver == DbDriver::SqlServer && has_statement_argument(text, after, driver),
            "EXPLAIN" | "SHOW" | "DESCRIBE" | "SAVEPOINT" | "CALL" | "EXEC" | "PRAGMA" | "FLUSH" | "KILL"
            | "PREPARE" | "DEALLOCATE" | "LISTEN" | "NOTIFY" | "UNLISTEN" | "DISCARD" | "UNDROP" => {
                has_non_clause_argument(text, after, driver)
            }
            _ => false,
        }
    }

    pub(super) fn on_word(&mut self, word: &str, text: &str, after: usize, top_level: bool, driver: DbDriver) {
        self.on_code();
        if !top_level {
            return;
        }

        // First top-level word sets the statement kind.
        if self.kind == StmtKind::Unknown && self.last == LastToken::None {
            self.start_statement(word, text, after, driver);
            return;
        }

        let was_dot = self.prev_was_dot;
        let was_from_or_join = self.prev_was_from_or_join;
        let was_for = self.prev_was_for;
        let was_default = self.prev_was_default;
        let was_on = self.prev_was_on;
        let was_on_dup = self.prev_was_on_duplicate;
        let was_then = self.prev_was_then;
        let was_equals = self.prev_was_equals;
        let was_to = self.prev_was_to;
        let was_character = self.prev_was_character;
        self.clear_word_flags();

        // A qualified identifier (`schema.set`, `app.login`, `t.end`, `a.minus`) is never a SQL keyword.
        if was_dot {
            self.last = LastToken::Value;
            if matches!(self.kind, StmtKind::Select | StmtKind::Delete | StmtKind::Other | StmtKind::Transaction) {
                self.has_body = true;
            }
            return;
        }

        // Table name immediately after `FROM` / `JOIN` (e.g. `FROM merge`, `FROM delete`).
        if was_from_or_join {
            if matches_any_ci(word, &["LATERAL", "ONLY"]) {
                self.prev_was_from_or_join = true;
                self.last = LastToken::Dangling;
                return;
            }
            self.last = LastToken::Value;
            if matches!(self.kind, StmtKind::Select | StmtKind::Delete) {
                self.has_body = true;
            }
            return;
        }

        // CASE … END expression tracking outside blocks/parens.
        if word.eq_ignore_ascii_case("CASE") {
            self.expr_case_depth += 1;
            self.last = LastToken::Dangling;
            return;
        }
        if word.eq_ignore_ascii_case("END") {
            self.expr_case_depth = self.expr_case_depth.saturating_sub(1);
            self.last = LastToken::Value;
            if self.kind == StmtKind::Select {
                self.has_body = true;
            }
            return;
        }

        // ClickHouse `INSERT INTO t FORMAT <non-Values>` carries raw unquoted rows until `;`/EOF.
        if driver == DbDriver::Clickhouse && self.kind == StmtKind::Insert && word.eq_ignore_ascii_case("FORMAT") {
            self.has_body = true;
            if !next_word_after(text, after, driver).is_some_and(|(w, _)| w.eq_ignore_ascii_case("VALUES")) {
                self.kind = StmtKind::NoImplicit;
            }
            self.last = LastToken::Dangling;
            return;
        }

        // `EXPLAIN ... <target statement>` transitions to the target statement's kind.
        if self.kind == StmtKind::Explain && is_explain_target(word) {
            self.start_statement(word, text, after, driver);
            return;
        }

        // `WITH cte AS (...) <main query/DML>` transitions to the main statement's kind,
        // unless `word` is itself a CTE name (`WITH delete AS (…)` / `WITH merge AS (…)`).
        if self.kind == StmtKind::With
            && matches_any_ci(word, &["SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "VALUES", "TABLE"])
            && !is_cte_name_followed_by_as(text, after, driver)
        {
            self.start_statement(word, text, after, driver);
            return;
        }

        // MySQL `CREATE TABLE (cols) SELECT`, `CREATE TABLE/VIEW … AS SELECT/WITH`, `PREPARE … AS <stmt>`, `DECLARE … FOR SELECT`.
        if self.kind == StmtKind::Create
            && self.create_target == CreateTarget::Table
            && driver == DbDriver::Mysql
            && word.eq_ignore_ascii_case("SELECT")
        {
            self.start_statement(word, text, after, driver);
            return;
        }
        if self.last == LastToken::Dangling
            && ((self.kind == StmtKind::Create
                && matches!(self.create_target, CreateTarget::Table | CreateTarget::View)
                && matches_any_ci(word, &["SELECT", "WITH"]))
                || (self.kind == StmtKind::Other
                    && self.other_can_embed_stmt
                    && matches_any_ci(
                        word,
                        &["SELECT", "WITH", "INSERT", "REPLACE", "UPDATE", "DELETE", "MERGE", "VALUES", "TABLE"],
                    )))
            && (!word.eq_ignore_ascii_case("WITH") || is_cte_with(text, after, driver))
        {
            self.start_statement(word, text, after, driver);
            return;
        }

        // `FROM`-first query (DuckDB): seeing `SELECT` transitions into a normal `SELECT`.
        if self.from_first && word.eq_ignore_ascii_case("SELECT") {
            self.from_first = false;
            self.has_body = false;
            self.last = LastToken::Dangling;
            return;
        }

        // Set operations (`UNION [ALL|DISTINCT|BY NAME]`, `INTERSECT`, `EXCEPT`, `MINUS`).
        if matches_any_ci(word, &["UNION", "INTERSECT", "EXCEPT", "MINUS"]) {
            self.after_set_op = true;
            self.last = LastToken::Dangling;
            return;
        }
        if self.after_set_op {
            if matches_any_ci(word, &["ALL", "DISTINCT", "CORRESPONDING", "BY", "NAME"]) {
                self.last = LastToken::Dangling;
                return;
            }
            self.after_set_op = false;
            if word.eq_ignore_ascii_case("WITH") && is_cte_with(text, after, driver) {
                self.kind = StmtKind::With;
                self.has_body = false;
                self.last = LastToken::Dangling;
                return;
            }
            if matches_any_ci(word, &["SELECT", "VALUES", "TABLE"]) {
                self.last = LastToken::Dangling;
                return;
            }
        }

        // Shared upsert completion (applies even after `INSERT ... WITH ... SELECT` transitioned `kind` to `Select`).
        if self.expect_upsert_update != UpsertKind::None {
            let upsert = self.expect_upsert_update;
            self.expect_upsert_update = UpsertKind::None;
            if word.eq_ignore_ascii_case("NOTHING") {
                self.last = LastToken::Value;
                return;
            }
            if word.eq_ignore_ascii_case("UPDATE") {
                if upsert == UpsertKind::ConflictDo {
                    self.expect_set = true;
                }
                self.last = LastToken::Dangling;
                return;
            }
        }
        if self.expect_set && word.eq_ignore_ascii_case("SET") {
            self.expect_set = false;
            self.last = LastToken::Dangling;
            return;
        }

        // `ON`, `DUPLICATE KEY`, `CHARACTER`, `FOR [NO KEY] UPDATE / SHARE`, `DEFAULT`, `THEN`, `TO`, `RETURNING`.
        if matches_any_ci(word, &["FROM", "JOIN", "STRAIGHT_JOIN", "APPLY"])
            && matches!(
                self.kind,
                StmtKind::Select | StmtKind::Update | StmtKind::Delete | StmtKind::Insert | StmtKind::Merge
            )
        {
            self.prev_was_from_or_join = true;
            self.last = LastToken::Dangling;
            return;
        }
        if word.eq_ignore_ascii_case("CHARACTER") {
            self.prev_was_character = true;
            self.last = LastToken::Dangling;
            return;
        }
        if word.eq_ignore_ascii_case("ON") {
            if was_equals || was_to || self.is_set_or_pragma {
                self.last = LastToken::Value;
                if matches!(self.kind, StmtKind::Select | StmtKind::Other) {
                    self.has_body = true;
                }
            } else {
                self.prev_was_on = true;
                self.last = LastToken::Dangling;
            }
            return;
        }
        if was_on && word.eq_ignore_ascii_case("DUPLICATE") {
            self.prev_was_on_duplicate = true;
            self.last = LastToken::Dangling;
            return;
        }
        if was_on_dup && word.eq_ignore_ascii_case("KEY") {
            self.expect_upsert_update = UpsertKind::MysqlDuplicateKey;
            self.last = LastToken::Dangling;
            return;
        }
        if was_on && self.kind == StmtKind::Alter && word.eq_ignore_ascii_case("CLUSTER") {
            // ClickHouse `ALTER TABLE t ON CLUSTER prod …` names the cluster, not an ALTER action.
            self.alter_expect_name = true;
            self.last = LastToken::Dangling;
            return;
        }
        if word.eq_ignore_ascii_case("FOR") {
            self.prev_was_for = true;
            self.last = LastToken::Dangling;
            return;
        }
        if matches!(self.kind, StmtKind::Select | StmtKind::Insert) && self.has_body && was_for {
            if matches_any_ci(word, &["UPDATE", "SHARE"]) {
                self.last = LastToken::Value;
                return;
            }
            if matches_any_ci(word, &["NO", "KEY"]) {
                self.prev_was_for = true;
                self.last = LastToken::Dangling;
                return;
            }
        }
        if word.eq_ignore_ascii_case("DEFAULT") {
            self.prev_was_default = true;
            self.last =
                if self.kind == StmtKind::Insert && !self.has_body { LastToken::Dangling } else { LastToken::Value };
            return;
        }
        if word.eq_ignore_ascii_case("THEN") {
            self.prev_was_then = true;
            self.last = LastToken::Dangling;
            return;
        }
        if word.eq_ignore_ascii_case("RETURNING") {
            self.prev_was_returning_or_unlisten = true;
            self.last = LastToken::Dangling;
            return;
        }
        if word.eq_ignore_ascii_case("TO") {
            self.prev_was_to = true;
            if self.kind == StmtKind::Grant && !self.is_revoke && !self.has_body {
                self.has_body = true;
            }
            self.last = LastToken::Dangling;
            return;
        }

        // Per-statement-kind body/completeness progression.
        match self.kind {
            StmtKind::Insert => {
                if !self.has_body {
                    if self.insert_expect_table {
                        // Target table name right after `INTO` (even if named `value`, `set`, etc.).
                        self.insert_expect_table = false;
                        self.last = LastToken::Value;
                        return;
                    }
                    if word.eq_ignore_ascii_case("INTO") {
                        self.insert_expect_table = true;
                        self.last = LastToken::Dangling;
                        return;
                    }
                    if matches_any_ci(
                        word,
                        &["OVERWRITE", "LOW_PRIORITY", "DELAYED", "HIGH_PRIORITY", "IGNORE", "OR", "ABORT", "FAIL"],
                    ) {
                        self.last = LastToken::Dangling;
                        return;
                    }
                    if matches_any_ci(word, &["ALL", "FIRST"]) && self.last == LastToken::Dangling {
                        self.insert_multi_table = true;
                        self.last = LastToken::Dangling;
                        return;
                    }
                    if was_default && word.eq_ignore_ascii_case("VALUES") && !self.insert_multi_table {
                        self.has_body = true;
                        self.last = LastToken::Value;
                        return;
                    }
                    if word.eq_ignore_ascii_case("WITH") && is_cte_with(text, after, driver) {
                        self.kind = StmtKind::With;
                        self.has_body = false;
                        self.insert_multi_table = false;
                        self.last = LastToken::Dangling;
                        return;
                    }
                    if self.insert_multi_table {
                        if word.eq_ignore_ascii_case("SELECT") {
                            self.insert_multi_table = false;
                            self.has_body = true;
                            self.last = LastToken::Dangling;
                            return;
                        }
                    } else if matches_any_ci(word, &["VALUES", "VALUE", "SELECT", "TABLE", "SET", "EXEC", "EXECUTE"]) {
                        self.has_body = true;
                        self.last = LastToken::Dangling;
                        return;
                    }
                } else if word.eq_ignore_ascii_case("DO") {
                    self.expect_upsert_update = UpsertKind::ConflictDo;
                    self.last = LastToken::Dangling;
                    return;
                }
            }
            StmtKind::Select if word.eq_ignore_ascii_case("DO") => {
                self.expect_upsert_update = UpsertKind::ConflictDo;
                self.last = LastToken::Dangling;
                return;
            }
            StmtKind::Update => {
                if !self.has_body && word.eq_ignore_ascii_case("SET") {
                    self.has_body = true;
                    self.last = LastToken::Dangling;
                    return;
                }
            }
            StmtKind::Merge => {
                if word.eq_ignore_ascii_case("WHEN") {
                    self.has_body = true;
                    self.last = LastToken::Dangling;
                    return;
                }
                if was_then {
                    if word.eq_ignore_ascii_case("DELETE") {
                        self.last = LastToken::Value;
                        return;
                    }
                    if word.eq_ignore_ascii_case("UPDATE") {
                        self.expect_set = true;
                        self.last = LastToken::Dangling;
                        return;
                    }
                    if word.eq_ignore_ascii_case("INSERT") {
                        self.last = LastToken::Dangling;
                        return;
                    }
                }
                if was_default && word.eq_ignore_ascii_case("VALUES") {
                    self.last = LastToken::Value;
                    return;
                }
            }
            StmtKind::Create => {
                if word.eq_ignore_ascii_case("AS") {
                    self.create_saw_as = true;
                    self.last = LastToken::Dangling;
                    return;
                }
                if self.create_target == CreateTarget::Table
                    && matches_any_ci(word, &["LIKE", "OF", "PARTITION", "CLONE"])
                {
                    self.has_body = true;
                    self.last = LastToken::Dangling;
                    return;
                }
                if matches!(self.create_target, CreateTarget::Simple | CreateTarget::Schema)
                    && !is_create_modifier_or_object(word)
                    && !is_dangling_keyword(word)
                {
                    self.has_body = true;
                    self.last = LastToken::Value;
                    return;
                }
            }
            StmtKind::Alter => {
                if self.alter_default_privileges && matches_any_ci(word, &["GRANT", "REVOKE"]) {
                    self.start_statement(word, text, after, driver);
                    return;
                }
                if !self.has_body {
                    if self.alter_expect_object {
                        if matches_any_ci(word, &["ONLINE", "OFFLINE", "IGNORE"]) {
                            self.last = LastToken::Dangling;
                            return;
                        }
                        self.alter_expect_object = false;
                        self.last = LastToken::Dangling;
                        return;
                    }
                    if self.alter_expect_name {
                        if !matches_any_ci(word, &["IF", "EXISTS", "ONLY"]) {
                            self.alter_expect_name = false;
                        }
                        self.last = LastToken::Value;
                        return;
                    }
                    if !self.alter_default_privileges && is_alter_action(word) {
                        self.has_body = true;
                        self.last = if is_complete_alter_action(word) { LastToken::Value } else { LastToken::Dangling };
                        return;
                    }
                }
                // ClickHouse `ALTER TABLE v MODIFY QUERY SELECT …`.
                if driver == DbDriver::Clickhouse && word.eq_ignore_ascii_case("QUERY") {
                    self.last = LastToken::Dangling;
                    return;
                }
            }
            StmtKind::Grant => {
                if !self.has_body && self.is_revoke && word.eq_ignore_ascii_case("FROM") {
                    self.has_body = true;
                    self.last = LastToken::Dangling;
                    return;
                }
            }
            StmtKind::Load => {
                if !self.load_saw_into_table && word.eq_ignore_ascii_case("TABLE") {
                    self.load_saw_into_table = true;
                    self.last = LastToken::Dangling;
                    return;
                }
                if self.load_saw_into_table && !self.has_body && !is_dangling_keyword(word) {
                    self.has_body = true;
                    self.last = LastToken::Value;
                    return;
                }
                if word.eq_ignore_ascii_case("SET") && !was_character {
                    self.load_saw_set = true;
                    self.last = LastToken::Dangling;
                    return;
                }
            }
            StmtKind::Vacuum => {
                if matches_any_ci(word, &["FULL", "FREEZE", "VERBOSE", "ANALYZE", "ANALYSE"]) {
                    self.last = LastToken::Value;
                    return;
                }
                if !is_dangling_keyword(word) {
                    self.vacuum_saw_target = true;
                    self.last = LastToken::Value;
                    return;
                }
            }
            StmtKind::Transaction => {
                if matches_any_ci(word, &["TRANSACTION", "WORK"]) {
                    self.has_body = true;
                    self.last = LastToken::Value;
                    return;
                }
                if !self.has_body && !is_dangling_keyword(word) {
                    self.has_body = true;
                    self.last = LastToken::Value;
                    return;
                }
            }
            StmtKind::Select | StmtKind::Delete => {
                if !self.has_body && !is_dangling_keyword(word) {
                    self.has_body = true;
                    self.last = LastToken::Value;
                    return;
                }
            }
            StmtKind::Other => {
                if !self.has_body {
                    if self.other_awaits_target && is_ddl_header_word(word) {
                        self.last = LastToken::Dangling;
                        return;
                    }
                    if self.other_awaits_target || !is_dangling_keyword(word) {
                        self.has_body = true;
                        self.last = LastToken::Value;
                        return;
                    }
                    if matches_any_ci(word, &["CREATE", "TABLE", "VIEW", "INDEX", "DATABASE", "SCHEMA", "EXISTS"]) {
                        self.other_awaits_target = true;
                        self.last = LastToken::Dangling;
                        return;
                    }
                }
            }
            StmtKind::Unknown
            | StmtKind::With
            | StmtKind::Explain
            | StmtKind::Conditional
            | StmtKind::DeclareSql
            | StmtKind::NoImplicit => {}
        }

        self.last = if is_dangling_keyword(word) { LastToken::Dangling } else { LastToken::Value };
    }

    fn start_statement(&mut self, word: &str, text: &str, after: usize, driver: DbDriver) {
        self.clear_word_flags();
        self.after_set_op = false;
        self.expect_upsert_update = UpsertKind::None;
        self.expect_set = false;
        self.from_first = false;
        self.insert_multi_table = false;
        self.insert_expect_table = false;
        self.alter_expect_object = false;
        self.alter_expect_name = false;
        self.alter_default_privileges = false;
        self.alter_is_membership = false;
        self.load_saw_into_table = false;
        self.load_saw_set = false;
        self.vacuum_saw_target = false;
        self.create_target = CreateTarget::None;
        self.create_saw_as = false;
        self.is_revoke = false;
        self.is_set_or_pragma = false;
        self.other_awaits_target = false;
        self.other_can_embed_stmt = false;

        let mut buf = [0u8; 24];
        let Some(upper) = ascii_upper(word, &mut buf) else {
            self.kind = StmtKind::Unknown;
            self.has_body = false;
            self.last = LastToken::Value;
            return;
        };

        match upper {
            "SELECT" => {
                self.kind = StmtKind::Select;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "FROM" => {
                self.kind = StmtKind::Select;
                self.from_first = true;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "WITH" => {
                self.kind = StmtKind::With;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "INSERT" | "REPLACE" => {
                self.kind = StmtKind::Insert;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "UPDATE" => {
                self.kind = StmtKind::Update;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "DELETE" => {
                self.kind = StmtKind::Delete;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "MERGE" => {
                self.kind = StmtKind::Merge;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "EXPLAIN" => {
                self.kind = StmtKind::Explain;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "CREATE" => match classify_create(text, after, driver) {
                None => {
                    self.kind = StmtKind::NoImplicit;
                    self.has_body = false;
                    self.last = LastToken::Dangling;
                }
                Some(target) => {
                    self.kind = StmtKind::Create;
                    self.create_target = target;
                    if target == CreateTarget::Schema
                        && matches!(driver, DbDriver::Postgres | DbDriver::SqlServer | DbDriver::Oracle)
                    {
                        self.in_create_schema = true;
                    }
                    self.has_body = false;
                    self.last = LastToken::Dangling;
                }
            },
            "ALTER" => match classify_alter(text, after, driver) {
                AlterTarget::NoImplicit => {
                    self.kind = StmtKind::NoImplicit;
                    self.has_body = false;
                    self.last = LastToken::Dangling;
                }
                AlterTarget::Nameless => {
                    self.kind = StmtKind::Alter;
                    self.alter_expect_object = true;
                    self.has_body = false;
                    self.last = LastToken::Dangling;
                }
                AlterTarget::DefaultPrivileges => {
                    self.kind = StmtKind::Alter;
                    self.alter_default_privileges = true;
                    self.has_body = false;
                    self.last = LastToken::Dangling;
                }
                AlterTarget::Membership => {
                    self.kind = StmtKind::Alter;
                    self.alter_expect_object = true;
                    self.alter_expect_name = true;
                    self.alter_is_membership = true;
                    self.has_body = false;
                    self.last = LastToken::Dangling;
                }
                AlterTarget::Named => {
                    self.kind = StmtKind::Alter;
                    self.alter_expect_object = true;
                    self.alter_expect_name = true;
                    self.has_body = false;
                    self.last = LastToken::Dangling;
                }
            },
            "BEGIN" | "COMMIT" | "ROLLBACK" | "END" => {
                self.kind = StmtKind::Transaction;
                self.has_body = true;
                self.last = LastToken::Value;
            }
            "START" | "SAVEPOINT" | "RELEASE" => {
                self.kind = StmtKind::Transaction;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "GRANT" => {
                self.kind = StmtKind::Grant;
                self.is_revoke = false;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "REVOKE" => {
                self.kind = StmtKind::Grant;
                self.is_revoke = true;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "LOAD" => {
                self.kind = StmtKind::Load;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "VACUUM" => {
                self.kind = StmtKind::Vacuum;
                self.has_body = true;
                self.last = LastToken::Value;
            }
            "IF" | "WHILE" if driver == DbDriver::SqlServer => {
                self.kind = StmtKind::Conditional;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "DECLARE" if driver == DbDriver::SqlServer => {
                self.kind = StmtKind::DeclareSql;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "PREPARE" | "DECLARE" => {
                self.kind = StmtKind::Other;
                self.other_can_embed_stmt = true;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "ANALYZE" | "ANALYSE" | "REINDEX" | "CHECKPOINT" => {
                self.kind = StmtKind::Other;
                self.has_body = true;
                self.last = LastToken::Value;
            }
            "SET" | "PRAGMA" => {
                self.kind = StmtKind::Other;
                self.is_set_or_pragma = true;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "UNLISTEN" => {
                self.kind = StmtKind::Other;
                self.prev_was_returning_or_unlisten = true;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "DROP" | "TRUNCATE" | "RENAME" | "COMMENT" | "UNDROP" | "OPTIMIZE" | "REPAIR" | "CHECK" | "LOCK"
            | "UNLOCK" | "REFRESH" => {
                self.kind = StmtKind::Other;
                self.other_awaits_target = true;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            "SHOW" | "DESCRIBE" | "DESC" | "USE" | "CALL" | "EXEC" | "EXECUTE" | "COPY" | "ATTACH" | "DETACH"
            | "RESET" | "DO" | "DEALLOCATE" | "LISTEN" | "NOTIFY" | "DISCARD" | "FLUSH" | "KILL" | "VALUES"
            | "TABLE" | "FETCH" | "MOVE" | "CLOSE" | "OPEN" | "PUT" | "GET" | "LIST" | "REMOVE" | "IMPORT"
            | "EXPORT" | "INSTALL" | "UNINSTALL" => {
                self.kind = StmtKind::Other;
                self.has_body = false;
                self.last = LastToken::Dangling;
            }
            _ => {
                self.kind = StmtKind::Unknown;
                self.has_body = false;
                self.last = LastToken::Value;
            }
        }
    }
}

pub(super) fn matches_any_ci(word: &str, candidates: &[&str]) -> bool {
    candidates.iter().any(|c| word.eq_ignore_ascii_case(c))
}

fn has_statement_argument(text: &str, after: usize, driver: DbDriver) -> bool {
    let next = skip_ws_and_comments(text, after, driver);
    char_at(text, next).is_some_and(|c| !matches!(c, ';' | ',' | ')'))
}

/// Like [`has_statement_argument`], and also refuses a `SELECT` continuation clause (`FROM`,
/// `WHERE`, `UNION`…) so bare alias words (`SELECT 1\nSHOW` or `SELECT 1\nSHOW\nFROM t`) never split.
fn has_non_clause_argument(text: &str, after: usize, driver: DbDriver) -> bool {
    if !has_statement_argument(text, after, driver) {
        return false;
    }
    !next_word_after(text, after, driver).is_some_and(|(w, _)| {
        matches_any_ci(
            w,
            &[
                "FROM",
                "WHERE",
                "GROUP",
                "HAVING",
                "ORDER",
                "LIMIT",
                "OFFSET",
                "UNION",
                "INTERSECT",
                "EXCEPT",
                "MINUS",
                "INTO",
                "WINDOW",
                "QUALIFY",
                "FETCH",
                "FOR",
            ],
        )
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Unit {
    Sql,
    /// `DECLARE` / `BEGIN`: an anonymous block.
    Block,
    /// `CREATE PROCEDURE` / `FUNCTION` / `TRIGGER`: declarations up to the body's BEGIN.
    Subprogram,
    /// `CREATE PACKAGE [BODY]` / `TYPE BODY`.
    Package,
}

/// The first `n` words from `i`, upper-cased, as long as only whitespace separates them.
fn leading_words(text: &str, mut i: usize, n: usize) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    while words.len() < n {
        let word: String =
            text[i.min(text.len())..].chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$').collect();
        if word.is_empty() {
            break;
        }
        i = skip_ws(text, i + word.len());
        words.push(word.to_ascii_uppercase());
    }
    words
}

/// What kind of PL/SQL unit, if any, a statement starting at `i` is.
pub(super) fn plsql_unit(text: &str, i: usize) -> Unit {
    let words = leading_words(text, i, 6);
    let w = |n: usize| words.get(n).map_or("", String::as_str);
    match w(0) {
        "DECLARE" | "BEGIN" => return Unit::Block,
        "CREATE" => {}
        _ => return Unit::Sql,
    }
    let mut n = if (w(1), w(2)) == ("OR", "REPLACE") { 3 } else { 1 };
    if matches!(w(n), "EDITIONABLE" | "NONEDITIONABLE") {
        n += 1;
    }
    match (w(n), w(n + 1)) {
        ("PROCEDURE" | "FUNCTION" | "TRIGGER", _) => Unit::Subprogram,
        ("PACKAGE", _) | ("TYPE", "BODY") => Unit::Package,
        _ => Unit::Sql,
    }
}

/// The body a statement starting at `i` may hold, by the rule of the dialect's own client.
pub(super) fn body_of(text: &str, i: usize, driver: DbDriver) -> Body {
    let words = leading_words(text, i, 4);
    let w = |n: usize| words.get(n).map_or("", String::as_str);
    match driver {
        // sqlite3: CREATE [TEMP | TEMPORARY] TRIGGER.
        DbDriver::Sqlite => {
            let n = if matches!(w(1), "TEMP" | "TEMPORARY") { 2 } else { 1 };
            if w(0) == "CREATE" && w(n) == "TRIGGER" { Body::Trigger } else { Body::None }
        }
        // psql: CREATE [OR REPLACE] {FUNCTION | PROCEDURE}.
        DbDriver::Postgres => {
            let n = if (w(1), w(2)) == ("OR", "REPLACE") { 3 } else { 1 };
            if w(0) == "CREATE" && matches!(w(n), "FUNCTION" | "PROCEDURE") { Body::Blocks } else { Body::None }
        }
        DbDriver::Mysql if mysql_routine(text, i) => Body::Blocks,
        // A routine must be alone in its batch, so SQL Server reads the rest of it as the body.
        DbDriver::SqlServer => {
            let n = match (w(0), w(1), w(2)) {
                ("CREATE", "OR", "ALTER") => 3,
                ("CREATE" | "ALTER", ..) => 1,
                _ => return Body::Blocks,
            };
            if matches!(w(n), "PROC" | "PROCEDURE" | "FUNCTION" | "TRIGGER") { Body::Batch } else { Body::Blocks }
        }
        _ => Body::None,
    }
}

/// Whether a MySQL statement at `i` creates a stored program:
/// `CREATE [OR REPLACE] [DEFINER = user] [AGGREGATE] {PROCEDURE | FUNCTION | TRIGGER | EVENT}`.
fn mysql_routine(text: &str, mut i: usize) -> bool {
    let word = |i: &mut usize| {
        let word = leading_words(text, *i, 1).pop().unwrap_or_default();
        *i = skip_ws(text, *i + word.len());
        word
    };
    if word(&mut i) != "CREATE" {
        return false;
    }
    let mut next = word(&mut i);
    if next == "OR" && word(&mut i) == "REPLACE" {
        next = word(&mut i);
    }
    if next == "DEFINER" {
        // `= 'name'@'host'`, `name@host`, `CURRENT_USER()`…: up to a blank outside quotes.
        if char_at(text, i) == Some('=') {
            i = skip_ws(text, next_at(text, i));
        }
        while let Some(c) = char_at(text, i)
            && !c.is_whitespace()
        {
            i = next_at(text, i);
            if matches!(c, '\'' | '"' | '`') {
                i = text[i..].find(c).map_or(text.len(), |n| i + n + c.len_utf8());
            }
        }
        i = skip_ws(text, i);
        next = word(&mut i);
    }
    if next == "AGGREGATE" {
        next = word(&mut i);
    }
    matches!(next.as_str(), "PROCEDURE" | "FUNCTION" | "TRIGGER" | "EVENT")
}

/// Counts the BEGIN, CASE or END at `i` into the block `depth` of a body. Returns the index of
/// its last character, or of the word after END that belongs to it.
pub(super) fn block_keyword(text: &str, i: usize, driver: DbDriver, depth: &mut usize) -> usize {
    if word_at(text, i, "BEGIN") {
        // T-SQL's BEGIN TRAN, BEGIN DIALOG… are statements.
        let after = skip_ws(text, skip_chars(text, i, 5));
        let statement = driver == DbDriver::SqlServer
            && ["TRAN", "TRANSACTION", "DISTRIBUTED", "DIALOG", "CONVERSATION"].iter().any(|w| word_at(text, after, w));
        if !statement {
            *depth += 1;
        }
        return last_char_at(text, i, 5);
    }
    if word_at(text, i, "CASE") {
        // Its END closes it, not the block; outside a block it holds no `;` (psql).
        if *depth > 0 {
            *depth += 1;
        }
        return last_char_at(text, i, 4);
    }
    // MySQL's END IF / LOOP / REPEAT / WHILE close statements that opened no block, and T-SQL's
    // END CONVERSATION is a statement; END CASE / TRY / CATCH close what they name.
    let (closing, neutral): (&[&str], &[&str]) = match driver {
        DbDriver::Mysql => (&["CASE"], &["IF", "LOOP", "REPEAT", "WHILE"]),
        DbDriver::SqlServer => (&["TRY", "CATCH"], &["CONVERSATION"]),
        _ => (&[], &[]),
    };
    let after = skip_ws(text, skip_chars(text, i, 3));
    let named = closing.iter().chain(neutral).find(|w| word_at(text, after, w));
    if named.is_none_or(|w| !neutral.contains(w)) {
        *depth = depth.saturating_sub(1);
    }
    named.map_or(last_char_at(text, i, 3), |w| last_char_at(text, after, w.len()))
}

/// Whether `AS` or `THEN` at `i` is followed by a Snowflake Scripting block.
pub(super) fn scripting_body(text: &str, i: usize) -> bool {
    let Some(word) = ["AS", "THEN"].into_iter().find(|w| word_at(text, i, w)) else { return false };
    let body = skip_ws(text, skip_chars(text, i, word.len()));
    if word_at(text, body, "DECLARE") {
        return true;
    }
    if !word_at(text, body, "BEGIN") {
        return false;
    }
    let after = skip_ws(text, skip_chars(text, body, 5));
    char_at(text, after).is_some_and(|c| !matches!(c, ',' | ')' | ';')) && !word_at(text, after, "FROM")
}
