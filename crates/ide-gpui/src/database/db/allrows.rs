//! Load All Rows: a result or a table read to its end from one cursor, chunk by chunk, so the rows of one moment show
//! as they come and Stop keeps those read so far.

use super::*;
use ops::db::DbExecuteCursorRequest;

/// Rows read at a time.
const CHUNK: u32 = 5000;

/// The databases whose results stay open between two chunks.
pub(super) fn supported(driver: DbDriver) -> bool {
    matches!(driver, DbDriver::Sqlite | DbDriver::Postgres | DbDriver::Mysql)
}

/// `cancelled` shows as rows that are still missing, not as an error.
pub(super) fn is_cancelled(e: &ide_core::IdeError) -> bool {
    e.kind == ide_core::error::ErrorKind::Cancelled
}

/// Appends a later chunk to `whole`.
fn extend(whole: &mut QueryResult, chunk: QueryResult) {
    let at = whole.rows.len() as u32;
    whole.truncated.extend(chunk.truncated.into_iter().map(|mut t| {
        t.row += at;
        t
    }));
    whole.rows.extend(chunk.rows);
    whole.has_more = chunk.has_more;
    whole.elapsed_ms += chunk.elapsed_ms;
}

fn release(backend: &Backend, cursor: String, cx: &App) {
    backend.call(cx, move |host, w| async move { ops::db::db_release_cursor(&host, &w, cursor) }).detach();
}

impl Console {
    /// Whether the shown result has rows left that can be read without running a change again.
    pub fn can_load_all(&self) -> bool {
        !self.running
            && self.result_statement.is_some()
            && self.result.as_ref().is_some_and(|r| r.has_more)
            && supported(self.source.driver)
    }

    /// Load All Rows: reads the shown query again from its first row to its last.
    pub fn load_all(&mut self, cx: &mut Context<Self>) {
        let (true, Some(statement)) = (self.can_load_all(), self.result_statement.clone()) else { return };
        let request = RequestId::next();
        (self.error, self.stopped) = (None, false);
        self.load_chunk(statement, request, request.0.to_string(), 0, cx);
    }

    fn load_chunk(
        &mut self,
        statement: SqlStatement,
        request: RequestId,
        cursor: String,
        skip: u32,
        cx: &mut Context<Self>,
    ) {
        (self.running, self.request, self.cursor) = (true, Some(request), Some(cursor.clone()));
        cx.notify();
        let input = DbExecuteCursorRequest {
            request,
            id: self.source.id.clone(),
            statements: vec![statement.clone()],
            skip,
            max_rows: CHUNK,
            schema: None,
            cell_limit: Some(CELL_LIMIT),
            console: Some(console_key(&self.source.id)),
            console_manual: None,
            cursor: cursor.clone(),
        };
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::db::db_execute_cursor(&host, &w, input).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                (this.running, this.request, this.cursor) = (false, None, None);
                let chunk = match result {
                    Ok(mut outcomes) => match outcomes.pop() {
                        Some(StatementOutcome { error: Some(e), .. }) => Err(Some(e)),
                        Some(StatementOutcome { result: Some(r), .. }) => Ok(r),
                        _ => Err(None),
                    },
                    Err(e) if is_cancelled(&e) => Err(None),
                    Err(e) => Err(Some(e.message)),
                };
                match chunk {
                    Ok(chunk) => {
                        let more = chunk.has_more && !chunk.rows.is_empty();
                        let read = chunk.rows.len() as u32;
                        this.all = true;
                        if skip == 0 {
                            this.grid.update(cx, |g, cx| g.set(Some(&chunk), cx));
                            this.result = Some(chunk);
                        } else if let Some(whole) = &mut this.result {
                            this.grid.update(cx, |g, cx| g.extend(&chunk, cx));
                            extend(whole, chunk);
                        }
                        if more && !this.stopped {
                            this.load_chunk(statement, RequestId::next(), cursor, skip + read, cx);
                        } else {
                            release(&this.backend, cursor, cx);
                        }
                    }
                    Err(error) => {
                        this.error = error;
                        release(&this.backend, cursor, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl TableView {
    /// Whether the table has rows left to read, or all of them are shown.
    pub fn can_load_all(&self) -> bool {
        supported(self.source.driver)
            && !self.loading
            && self.nav.current.is_none()
            && (self.all || self.page.as_ref().is_some_and(|p| p.result.has_more))
    }

    /// Load All Rows, which reloads keep, and back to the first page.
    pub fn toggle_all(&mut self, cx: &mut Context<Self>) {
        if self.can_load_all() {
            self.all = !self.all;
            self.reload(cx);
        }
    }

    /// Stop: cancels what loads the rows, in the database too; the rows shown stay.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(request) = self.request.take() else { return };
        self.backend.host.cancel_request(request);
        self.finish_load(cx);
        self.refresh += 1;
        self.auto.pause();
        self.keep_shown();
        cx.notify();
    }

    /// A load ended before its first rows: those shown are still the ones of the load before.
    fn keep_shown(&mut self) {
        if self.chunks == 0 {
            self.all = self.shown_all;
        }
    }

    /// The tab closes: nothing keeps loading for it.
    pub(super) fn abandon(&mut self, cx: &App) {
        if let Some(request) = self.request.take() {
            self.backend.host.cancel_request(request);
        }
        if let Some(cursor) = self.cursor.take() {
            release(&self.backend, cursor, cx);
        }
    }

    /// Whether Stop has something to cancel.
    pub fn is_stoppable(&self) -> bool {
        self.request.is_some()
    }

    fn finish_load(&mut self, cx: &mut Context<Self>) {
        self.request = None;
        self.set_loading(false, cx);
        if let Some(cursor) = self.cursor.take() {
            release(&self.backend, cursor, cx);
        }
    }

    pub(super) fn set_loading(&mut self, on: bool, cx: &mut Context<Self>) {
        self.loading = on;
        self.grid.update(cx, |g, _| g.busy = on);
    }

    /// Reads the shown page again; with Load All Rows every row.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.request.take() {
            self.backend.host.cancel_request(request);
            self.finish_load(cx);
        }
        self.deleting = None;
        self.refresh += 1;
        self.metadata(false, cx);
        self.error = None;
        self.chunks = 0;
        self.read_rows(0, cx);
        cx.notify();
    }

    fn read_rows(&mut self, offset: u32, cx: &mut Context<Self>) {
        let id = self.source.id.clone();
        let relations::Destination { name: (schema, table), key } = self.target();
        let own = self.nav.current.is_none();
        let all = own && self.all;
        let refresh = self.refresh;
        let request = RequestId::next();
        if all && offset == 0 {
            self.cursor = Some(request.0.to_string());
        }
        let cursor = self.cursor.clone();
        self.set_loading(true, cx);
        // The rows of a followed link are read by a call of their own, which has no request to cancel.
        self.request = own.then_some(request);
        let (filter, sort) = if own { self.filter.applied.clone() } else { Default::default() };
        let filter = Some(filter).filter(|f| !f.is_empty());
        let limit = if all { CHUNK } else { PAGE };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if !key.is_empty() {
                let db = host.project(&w)?.db.clone();
                return db.related_page(&id, &schema, &table, &key, PAGE).await;
            }
            ops::db::db_table_page(&host, &w, request, id, schema, table, filter, sort, offset, limit, cursor).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.refresh != refresh {
                    return;
                }
                match result {
                    Ok(page) => {
                        this.chunks += 1;
                        let more = all && page.result.has_more && !page.result.rows.is_empty();
                        let read = page.result.rows.len() as u32;
                        if offset == 0 {
                            this.show(&page.result, cx);
                            this.page = Some(page);
                            this.shown_all = all;
                            this.remember_filter(cx);
                        } else if let Some(whole) = &mut this.page {
                            this.grid.update(cx, |g, cx| g.extend(&page.result, cx));
                            extend(&mut whole.result, page.result);
                        }
                        if let Some(column) = this.column.take() {
                            this.grid.update(cx, |g, cx| g.reveal_column(&column, cx));
                        }
                        if more {
                            this.read_rows(offset + read, cx);
                        } else {
                            this.finish_load(cx);
                            this.schedule_refresh(cx);
                        }
                    }
                    Err(e) => {
                        this.finish_load(cx);
                        // Trying again by itself could ask for a password at every interval.
                        this.auto.pause();
                        this.keep_shown();
                        if !is_cancelled(&e) {
                            this.error = Some(e.message);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
