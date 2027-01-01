//! Running statements.

use super::{ConsoleId, DbManager, cancellable, postgres_console_mode_changed};
use crate::conn::{Held, Pool, QueryResult};
use crate::console::history;
use crate::console::history::HistoryEntry;
use crate::manager::schema::MAX_META_ROWS;
use crate::manager::sources::split_target;
use crate::source::DbDriver;
use crate::sql::plan::PlanNode;
use crate::sql::{plan, split};
use crate::{conn, sql};
use ide_core::error::ErrorKind;
use ide_core::{CancellationToken, IdeError, IdeResult};

impl DbManager {
    /// Runs `statement` on `id` (in its open transaction in manual-commit mode),
    /// recording it in the data source's query history.
    pub async fn execute(
        &self,
        id: &str,
        statement: &str,
        max_rows: usize,
        cancel: &CancellationToken,
    ) -> IdeResult<QueryResult> {
        self.execute_from(id, statement, 0, max_rows, cancel, None).await
    }

    /// Refuses transaction control anywhere in a guarded console script before running its first statement.
    pub async fn validate_script(&self, id: &str, statements: &[split::SqlStatement]) -> IdeResult<()> {
        let cancel = CancellationToken::new();
        self.validate_console_script(id, statements, None, &cancel).await
    }

    pub async fn validate_console_script(
        &self,
        id: &str,
        statements: &[split::SqlStatement],
        console: Option<ConsoleId<'_>>,
        cancel: &CancellationToken,
    ) -> IdeResult<()> {
        if statements.len() > 1
            && self.source(id).is_ok_and(|s| s.driver == DbDriver::Postgres && s.read_only)
            && Box::pin(self.connection_cancellable(id, cancel)).await?.pool.transaction_read_only()
        {
            for statement in statements {
                if let Err(error) = conn::validate_pg_read_only(&statement.text) {
                    if let Some(console) = console {
                        self.finish_postgres_console_transaction(id, console, false).await?;
                    } else {
                        self.finish_transaction(id, false).await?;
                    }
                    return Err(IdeError::invalid(error));
                }
            }
        }
        Ok(())
    }

    /// [`execute`](Self::execute), reading past the first `skip` rows without keeping
    /// them: a later page of a result, where only that page is decoded and returned.
    /// `schema` is a query console's active context: the connection that runs the
    /// statement is put in it first, so unqualified names resolve there.
    pub async fn execute_from(
        &self,
        id: &str,
        statement: &str,
        skip: usize,
        max_rows: usize,
        cancel: &CancellationToken,
        schema: Option<&str>,
    ) -> IdeResult<QueryResult> {
        self.execute_in_console(id, statement, skip, max_rows, cancel, schema, None).await
    }

    /// Executes in the originating editor's transaction or session when supported by the driver.
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_in_console(
        &self,
        id: &str,
        statement: &str,
        skip: usize,
        max_rows: usize,
        cancel: &CancellationToken,
        schema: Option<&str>,
        console: Option<ConsoleId<'_>>,
    ) -> IdeResult<QueryResult> {
        self.execute_in_console_cursor(id, statement, skip, max_rows, cancel, schema, console, false, None).await
    }

    /// Like [`execute_in_console`](Self::execute_in_console), with `cursor` requesting that
    /// even its first page be held in one cursor so later chunks read the same snapshot.
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_in_console_cursor(
        &self,
        id: &str,
        statement: &str,
        skip: usize,
        max_rows: usize,
        cancel: &CancellationToken,
        schema: Option<&str>,
        console: Option<ConsoleId<'_>>,
        cursor: bool,
        load: Option<&str>,
    ) -> IdeResult<QueryResult> {
        let r = self.run_paged(id, statement, skip, max_rows, cancel, schema, console, true, cursor, load).await;
        let ran = match &r {
            Ok(_) => true,
            Err(e) => !matches!(e.kind, ErrorKind::Cancelled | ErrorKind::PermissionDenied),
        };
        if ran {
            self.remember_statement(id, statement);
        }
        r
    }

    /// Row number `row` (from 0) of the result of `statement`, whole: what a page shows cut
    /// short. It leaves the cursor of the result's pages where it stands, and is not recorded
    /// in the history (the statement already was).
    pub async fn read_row(
        &self,
        id: &str,
        statement: &str,
        row: usize,
        cancel: &CancellationToken,
        schema: Option<&str>,
    ) -> IdeResult<QueryResult> {
        self.read_console_row(id, statement, row, cancel, schema, None).await
    }

    pub async fn read_console_row(
        &self,
        id: &str,
        statement: &str,
        row: usize,
        cancel: &CancellationToken,
        schema: Option<&str>,
        console: Option<ConsoleId<'_>>,
    ) -> IdeResult<QueryResult> {
        self.run_paged(id, statement, row, 1, cancel, schema, console, false, false, None).await
    }

    /// Closes the cursor that reads the pages of `statement` on `id` (its result tab was closed).
    pub fn release_result(&self, id: &str, statement: &str, schema: Option<&str>) {
        self.release_console_result(id, statement, schema, None, None);
    }

    /// Closes the cursor of one All-rows load (by its window-scoped load id).
    pub fn release_load(&self, load: &str) {
        self.cursors.release_load(load);
    }

    pub fn release_console_result(
        &self,
        id: &str,
        statement: &str,
        schema: Option<&str>,
        console: Option<ConsoleId<'_>>,
        load: Option<&str>,
    ) {
        self.cursors
            .release(&crate::conn::cursor::Key::new(id, statement, schema).with_console(console).with_load(load));
    }

    pub(super) fn remember_statement(&self, id: &str, statement: &str) {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        let recorder = self.recorder.get_or_init(|| history::recorder(self.history.clone()));
        let _ = recorder.send((split_target(id).0.to_owned(), statement.to_owned(), time));
    }

    /// The query history of data source `id`, newest first.
    pub async fn history(&self, id: &str) -> IdeResult<Vec<HistoryEntry>> {
        let (history, source) = (self.history.clone(), split_target(id).0.to_owned());
        tokio::task::spawn_blocking(move || history.list(&source)).await.map_err(|e| IdeError::internal(e.to_string()))
    }

    /// Forgets statements of the query history of `id` (all of them for `None`).
    pub async fn remove_history(&self, id: &str, texts: Option<Vec<String>>) -> IdeResult<()> {
        let (history, source) = (self.history.clone(), split_target(id).0.to_owned());
        tokio::task::spawn_blocking(move || history.remove(&source, texts.as_deref()))
            .await
            .map_err(|e| IdeError::internal(e.to_string()))?
    }

    /// The execution plan of `statement` (explained, not run), in the console's
    /// active `schema` when it has one.
    pub async fn explain(
        &self,
        id: &str,
        statement: &str,
        cancel: &CancellationToken,
        schema: Option<&str>,
    ) -> IdeResult<Vec<PlanNode>> {
        self.explain_in_console(id, statement, cancel, schema, None).await
    }

    pub async fn explain_in_console(
        &self,
        id: &str,
        statement: &str,
        cancel: &CancellationToken,
        schema: Option<&str>,
        console: Option<ConsoleId<'_>>,
    ) -> IdeResult<Vec<PlanNode>> {
        let pool = self.pool(id).await?;
        let driver = pool.driver();
        if let Pool::Jdbc(jdbc) = &*pool {
            if self.source(id)?.vendor != "duckdb" || !jdbc.version.starts_with("DuckDB ") {
                return Err(IdeError::invalid("Custom JDBC execution plans are unsupported"));
            }
            let sql = statement.trim().trim_end_matches(';');
            if sql.contains(';') {
                // The driver can execute a whole script. Have DuckDB count its statements before prefixing EXPLAIN.
                let literal = sql::quote_literal(driver, sql);
                let check = format!("SELECT json_array_length(json_serialize_plan({literal}), '$.plans')");
                let result = self.run(id, &check, 0, 1, cancel, schema, console).await?;
                if result.rows.first().and_then(|r| r.first()).and_then(Option::as_deref) != Some("1") {
                    return Err(IdeError::invalid("Choose one statement to explain"));
                }
            }
            let result = self.run(id, &format!("EXPLAIN (FORMAT JSON) {sql}"), 0, 3, cancel, schema, console).await?;
            return plan::duckdb(&result);
        }
        if driver == DbDriver::Oracle {
            // EXPLAIN PLAN writes PLAN_TABLE; the plan is read (and cleaned up) separately.
            let plan_id = format!(
                "OPENIDEA{}",
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos())
            );
            self.run(
                id,
                &format!(
                    "EXPLAIN PLAN SET STATEMENT_ID = '{}' FOR {}",
                    plan_id,
                    statement.trim().trim_end_matches(';')
                ),
                0,
                MAX_META_ROWS,
                cancel,
                schema,
                None,
            )
            .await?;
            let result = self.run(id, &plan::oracle_plan_query(&plan_id), 0, MAX_META_ROWS, cancel, None, None).await?;
            let nodes = plan::parse(driver, &result);
            let _ = self.run(id, &plan::oracle_plan_cleanup(&plan_id), 0, 0, cancel, None, None).await;
            return nodes;
        }
        // SHOWPLAN is a setting of the connection that would stay on in the console's session.
        let console = console.filter(|_| driver != DbDriver::SqlServer);
        let result = self
            .run(id, &plan::explain_statement(driver, statement), 0, MAX_META_ROWS, cancel, schema, console)
            .await?;
        plan::parse(driver, &result)
    }

    /// `paging`: whether the page may continue a cursor of `statement` (see `conn::cursor`).
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn run_paged(
        &self,
        id: &str,
        statement: &str,
        skip: usize,
        max_rows: usize,
        cancel: &CancellationToken,
        schema: Option<&str>,
        console: Option<ConsoleId<'_>>,
        paging: bool,
        force_cursor: bool,
        load: Option<&str>,
    ) -> IdeResult<QueryResult> {
        let connection = Box::pin(self.connection_cancellable(id, cancel)).await?;
        let pool = connection.pool;
        let expected_manual = console.and_then(|console| console.expected_manual);
        if expected_manual.is_some() && !matches!(&*pool, Pool::Postgres(_)) {
            return Err(postgres_console_mode_changed());
        }
        if force_cursor && (!pool.keeps_cursors() || !conn::read_only_query(statement, pool.driver())) {
            return Err(IdeError::invalid(
                "All rows is only available for read-only queries on SQLite, PostgreSQL and MySQL.",
            ));
        }
        if let Pool::Jdbc(p) = &*pool {
            return p.query_in_console(statement, skip, max_rows, cancel, schema, console).await;
        }
        if let Pool::Clickhouse(p) = &*pool
            && console.is_some()
        {
            return p.execute_in_console(statement, skip, max_rows, cancel, console).await;
        }
        let editor = console.filter(|_| !matches!(&*pool, Pool::Snowflake(_)) && !pool.transaction_read_only());
        // A script has no console transaction: it runs in the data source's manual transaction, if any.
        let console = console.filter(|c| !c.script && matches!(&*pool, Pool::Postgres(_)));
        let session = match console {
            Some(console) => connection.console_transactions.session(console),
            None => self.sessions.lock().get(id).cloned(),
        };
        if expected_manual.is_some_and(|manual| manual != session.is_some()) {
            return Err(postgres_console_mode_changed());
        }
        let protected = pool.transaction_read_only();
        // The All-rows path already validated its statement and must hold its first page in a
        // cursor; ordinary finite paging keeps its original cursor_statement rule.
        let cursor = protected || force_cursor || conn::cursor_statement(statement);
        if force_cursor && session.is_some() {
            return Err(IdeError::invalid(
                "All rows cannot continue in an open console transaction. Commit or roll back, or use a finite page.",
            ));
        }
        if !cursor || (protected && skip == 0 && paging) {
            // A cursor's open statement could keep this one waiting (a lock), and would show data from before it.
            self.cursors.release_target(id);
        }
        if session.is_none()
            && let Some(editor) = editor
            && let Some(result) = connection
                .console_transactions
                .execute_auto(editor, &pool, statement, skip, max_rows, cancel, schema, force_cursor)
                .await?
        {
            if force_cursor {
                return Err(IdeError::invalid(
                    "All rows cannot continue in a console session. Use a finite page or close the session.",
                ));
            }
            return Ok(result);
        }
        if paging && session.is_none() && (skip > 0 || protected || force_cursor) && pool.keeps_cursors() && cursor {
            let key = crate::conn::cursor::Key::new(id, statement, schema).with_console(console).with_load(load);
            let started = std::time::Instant::now();
            let page = match self.cursors.resume(&key, skip, max_rows, cancel, protected).await {
                Some(page) => page,
                None => {
                    if (protected || force_cursor) && skip > 0 {
                        return Err(IdeError::invalid(
                            "This result is no longer open at this page. Run the query again.",
                        ));
                    }
                    let mut held = cancellable(cancel, Held::acquire(&pool)).await?;
                    held.apply_context(schema).await?;
                    self.cursors.start(held, pool.clone(), key, skip, max_rows, cancel).await
                }
            };
            return page.map(|fetched| conn::query_result(statement, fetched, started));
        }
        let Some(session) = session else {
            if schema.is_none() {
                return pool.execute_from(statement, skip, max_rows, cancel).await;
            }
            // Like `Pool::execute_from`, with the schema applied to the connection first.
            let mut conn = cancellable(cancel, Held::acquire(&pool)).await?;
            let r = match conn.apply_context(schema).await {
                Ok(()) => conn.execute_from(&pool, statement, skip, max_rows, cancel).await,
                Err(e) => Err(e),
            };
            if cancel.is_cancelled() {
                conn.discard().await;
                return Err(IdeError::cancelled());
            }
            conn.release_after(statement, pool.driver(), r.as_ref().is_ok_and(|result| result.has_more)).await;
            return r;
        };
        if pool.driver() == DbDriver::Clickhouse {
            return Err(IdeError::invalid("ClickHouse manual transactions are unsupported"));
        }
        session
            .execute(&pool, &connection.console_transactions.capacity, statement, skip, max_rows, cancel, schema)
            .await
    }
}
