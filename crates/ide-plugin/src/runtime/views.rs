//! Commands, views, search, endpoints, service details and commit checks.

use super::*;

/// Most table rows one render returns (and a viewport asks for).
const MAX_TABLE_ROWS: u32 = 2_000;

/// Most tree / list items and form fields per view.
pub(crate) const MAX_VIEW_ITEMS: usize = 20_000;

const MAX_CELL: usize = 64 << 10;

const MAX_HTML: usize = 4 << 20;

const MAX_COMMIT_PROBLEMS: usize = 50;

fn commit_problem_from_wit(p: wit_cc::CommitProblem) -> CommitProblem {
    let (path, range) = match p.location {
        Some(l) => (Some(clip(l.path, 4096)), Some(range_from_wit(l.range))),
        None => (None, None),
    };
    CommitProblem { message: clip(p.message, 4096), path, range }
}

const MAX_SERVICE_TABS: usize = 8;

const MAX_LOG_TOGGLES: usize = 8;

const MAX_LOG_ARGS: usize = 256;

const MAX_LOG_ARG: usize = 4096;

fn service_tab_from_wit(t: wit_dt::Tab) -> ServiceTab {
    let body = match t.body {
        wit_dt::Pane::Message(m) => ServicePane::Message(clip(m, 16 << 10)),
        wit_dt::Pane::Text(text) => ServicePane::Text(clip(text, MAX_TEXT)),
        wit_dt::Pane::Log(log) => {
            let args_fit = |args: &[String]| args.len() <= MAX_LOG_ARGS && args.iter().all(|a| a.len() <= MAX_LOG_ARG);
            if args_fit(&log.args)
                && log.toggles.len() <= MAX_LOG_TOGGLES
                && log.toggles.iter().all(|t| args_fit(&t.args))
            {
                ServicePane::Log(ServiceLog {
                    program: clip(log.program, 256),
                    args: log.args,
                    toggles: log
                        .toggles
                        .into_iter()
                        .map(|t| ServiceLogToggle { id: clip(t.id, 64), label: clip(t.label, MAX_TITLE), args: t.args })
                        .collect(),
                })
            } else {
                ServicePane::Message(format!(
                    "This log asks for more than {MAX_LOG_ARGS} arguments of {MAX_LOG_ARG} bytes or {MAX_LOG_TOGGLES} toggles."
                ))
            }
        }
    };
    ServiceTab { id: clip(t.id, 64), label: clip(t.label, MAX_TITLE), body }
}

/// A `table` body carried by the `other` case (the sortable variant, plugins/
/// README.md §10): the usual table fields as JSON plus `sort`, the column the
/// plugin orders by and the direction, or null. Anything unparsable degrades
/// like a body this host doesn't know.
fn sortable_table_from_json(data: &str) -> Option<ViewTable> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Json {
        #[serde(default)]
        columns: Vec<String>,
        #[serde(default)]
        total_rows: u32,
        #[serde(default)]
        first_row: u32,
        #[serde(default)]
        rows: Vec<Vec<String>>,
        #[serde(default)]
        editable: bool,
        #[serde(default)]
        sort: Option<TableSort>,
    }
    let json: Json = serde_json::from_str(data).ok()?;
    Some(ViewTable {
        columns: json.columns.into_iter().take(1000).map(|c| clip(c, MAX_TITLE)).collect(),
        total_rows: json.total_rows,
        first_row: json.first_row,
        rows: json
            .rows
            .into_iter()
            .take(MAX_TABLE_ROWS as usize)
            .map(|r| r.into_iter().take(1000).map(|c| clip(c, MAX_CELL)).collect())
            .collect(),
        editable: json.editable,
        sortable: true,
        sort: json.sort,
    })
}

pub(crate) fn view_from_wit(v: wit_vt::View) -> View {
    let body = match v.body {
        wit_vt::Body::Message(m) => ViewBody::Message(clip(m, 16 << 10)),
        wit_vt::Body::Other(e) => match e.kind.as_str() {
            "table" => match sortable_table_from_json(&e.data) {
                Some(t) => ViewBody::Table(t),
                None => ViewBody::Message("This view needs a newer version of OpenIDEA (table).".into()),
            },
            _ => ViewBody::Message(format!("This view needs a newer version of OpenIDEA ({}).", clip(e.kind, 64))),
        },
        wit_vt::Body::Tree(items) => ViewBody::Tree(
            items
                .into_iter()
                .take(MAX_VIEW_ITEMS)
                .map(|i| ViewTreeItem {
                    key: clip(i.key, 1024),
                    parent: opt_clip(i.parent, 1024),
                    label: clip(i.label, MAX_TITLE),
                    icon: opt_clip(i.icon, 64),
                    detail: opt_clip(i.detail, MAX_TITLE),
                    expandable: i.expandable,
                    expanded: i.expanded,
                })
                .collect(),
        ),
        wit_vt::Body::List(items) => ViewBody::List(
            items
                .into_iter()
                .take(MAX_VIEW_ITEMS)
                .map(|i| ViewListItem {
                    key: clip(i.key, 1024),
                    label: clip(i.label, MAX_TITLE),
                    icon: opt_clip(i.icon, 64),
                    detail: opt_clip(i.detail, MAX_TITLE),
                })
                .collect(),
        ),
        wit_vt::Body::Form(fields) => ViewBody::Form(
            fields
                .into_iter()
                .take(MAX_VIEW_ITEMS)
                .filter_map(|f| {
                    let value = match f.value {
                        wit_vt::FieldValue::Text(t) => FieldValue::Text(clip(t, MAX_CELL)),
                        wit_vt::FieldValue::Multiline(t) => FieldValue::Multiline(clip(t, 1 << 20)),
                        wit_vt::FieldValue::Checkbox(b) => FieldValue::Checkbox(b),
                        wit_vt::FieldValue::Choice((options, selected)) => FieldValue::Choice {
                            options: options.into_iter().take(1000).map(|o| clip(o, MAX_TITLE)).collect(),
                            selected: clip(selected, MAX_TITLE),
                        },
                        wit_vt::FieldValue::Other(e) => match e.kind.as_str() {
                            "label" => FieldValue::Label(clip(serde_json::from_str(&e.data).ok()?, MAX_CELL)),
                            "readonly-text" => {
                                #[derive(serde::Deserialize)]
                                struct ReadonlyText {
                                    text: String,
                                    #[serde(default)]
                                    multiline: bool,
                                }
                                let value: ReadonlyText = serde_json::from_str(&e.data).ok()?;
                                FieldValue::ReadonlyText {
                                    text: clip(value.text, if value.multiline { 1 << 20 } else { MAX_CELL }),
                                    multiline: value.multiline,
                                }
                            }
                            _ => return None,
                        },
                    };
                    Some(ViewField { key: clip(f.key, 128), label: clip(f.label, MAX_TITLE), value })
                })
                .collect(),
        ),
        wit_vt::Body::Table(t) => ViewBody::Table(ViewTable {
            columns: t.columns.into_iter().take(1000).map(|c| clip(c, MAX_TITLE)).collect(),
            total_rows: t.total_rows,
            first_row: t.first_row,
            rows: t
                .rows
                .into_iter()
                .take(MAX_TABLE_ROWS as usize)
                .map(|r| r.into_iter().take(1000).map(|c| clip(c, MAX_CELL)).collect())
                .collect(),
            editable: t.editable,
            // The plain body predates sortable headers; `other` kind `table` opts in.
            sortable: false,
            sort: None,
        }),
        wit_vt::Body::Html(h) => ViewBody::Html(clip(h, MAX_HTML)),
    };
    View {
        toolbar: v
            .toolbar
            .into_iter()
            .take(32)
            .map(|b| ViewButton {
                id: clip(b.id, 64),
                label: clip(b.label, MAX_TITLE),
                icon: opt_clip(b.icon, 64),
                enabled: b.enabled,
            })
            .collect(),
        body,
        status: opt_clip(v.status, 1024),
    }
}

pub(crate) fn event_to_wit_view(e: ViewEvent) -> wit_vt::ViewEvent {
    use wit_vt::ViewEvent as W;
    match e {
        ViewEvent::Button { id } => W::Button(id),
        ViewEvent::Activate { key } => W::Activate(key),
        ViewEvent::Select { key } => W::Select(key),
        ViewEvent::Expand { key } => W::Expand(key),
        ViewEvent::Collapse { key } => W::Collapse(key),
        ViewEvent::Field { key, value } => W::Field((key, value)),
        ViewEvent::Cell { row, column, value } => W::Cell(wit_vt::CellEdit { row, column, value }),
        ViewEvent::InsertRow { before } => W::InsertRow(before),
        ViewEvent::DeleteRows { rows } => W::DeleteRows(rows),
        ViewEvent::Message { text } => W::Message(text),
        ViewEvent::TableSelect { row } => {
            W::Other(wit_types::Extension { kind: "table-select".into(), data: format!(r#"{{"row":{row}}}"#) })
        }
        ViewEvent::TableActivate { row } => {
            W::Other(wit_types::Extension { kind: "table-activate".into(), data: format!(r#"{{"row":{row}}}"#) })
        }
        // A sortable table's header click, as an `other` view-event (plugins/
        // README.md §10): the SDKs decode the kinds they know.
        ViewEvent::Sort { column, descending } => W::Other(wit_types::Extension {
            kind: "sort".into(),
            data: format!(r#"{{"column":{column},"descending":{descending}}}"#),
        }),
        ViewEvent::Closed => W::Other(wit_types::Extension { kind: "closed".into(), data: "{}".into() }),
    }
}

impl Runtime {
    pub fn run_command(
        &mut self,
        id: &str,
        arg: Option<&str>,
        invocation: Invocation,
    ) -> Result<Option<String>, CallError> {
        let result = self.call(invocation, self.limits.timeout, |e, store| {
            let ctx = store.data_mut().new_invocation()?;
            store.data_mut().interactive = true;
            store.data_mut().user_invoked = true;
            let r = e.plugin.openidea_plugin_commands().call_run(
                &mut *store,
                id,
                wasmtime::component::Resource::new_borrow(ctx.rep()),
                arg,
            );
            store.data_mut().drop_invocation(ctx);
            r
        })?;
        result.map_err(|e| CallError::Guest(e.into()))
    }

    /// Content of a view or custom editor (`invocation.editor`: its document).
    pub fn render_view(
        &mut self,
        view: &str,
        viewport: Option<Viewport>,
        invocation: Invocation,
    ) -> Result<View, CallError> {
        if self.exports.views.is_none() {
            return Err(CallError::missing_export("view-provider"));
        }
        let viewport = viewport.map(|v| wit_vt::Viewport { first_row: v.first_row, rows: v.rows.min(MAX_TABLE_ROWS) });
        let result = self.call(invocation, self.limits.timeout, |e, store| {
            let ctx = store.data_mut().new_invocation()?;
            let views = exported(&e.views)?;
            let r =
                views.call_render(&mut *store, view, viewport, wasmtime::component::Resource::new_borrow(ctx.rep()));
            store.data_mut().drop_invocation(ctx);
            r
        })?;
        match result {
            Ok(v) => Ok(view_from_wit(v)),
            Err(e) => Err(CallError::Guest(e.into())),
        }
    }

    /// An on-demand category query, always non-interactive and bounded.
    pub fn search(
        &mut self,
        category: &str,
        query: &str,
        limit: u32,
        invocation: Invocation,
    ) -> Result<crate::search::SearchPage, CallError> {
        if self.exports.search.is_none() {
            return Err(CallError::missing_export("search-provider"));
        }
        let result = self.call(invocation, Duration::from_secs(2), |e, store| {
            let ctx = store.data_mut().new_invocation()?;
            let r = exported(&e.search)?.call_search(
                &mut *store,
                category,
                query,
                limit,
                wasmtime::component::Resource::new_borrow(ctx.rep()),
            );
            store.data_mut().drop_invocation(ctx);
            r
        })?;
        let page = result.map_err(|e| CallError::Guest(e.into()))?;
        if page.items.len() > limit as usize {
            return Err(CallError::Guest(GuestError::Invalid("too many search results".into())));
        }
        Ok(crate::search::SearchPage {
            has_more: page.has_more,
            items: page
                .items
                .into_iter()
                .map(|i| crate::search::SearchItem {
                    id: i.id,
                    title: i.title,
                    description: i.description,
                    target: match i.target {
                        wit_search::SearchTarget::Location(l) => {
                            crate::search::SearchTarget::Location(location_from_wit(l))
                        }
                        wit_search::SearchTarget::Command(c) => {
                            crate::search::SearchTarget::Command { id: c.id, arg: c.arg }
                        }
                    },
                })
                .collect(),
        })
    }

    /// Project routes, with an explicit project invocation and background budget.
    pub fn endpoints(&mut self, invocation: Invocation, timeout: Duration) -> Result<Vec<crate::Endpoint>, CallError> {
        if self.exports.endpoints.is_none() {
            return Err(CallError::missing_export("endpoints-provider"));
        }
        let result = self.call(invocation, timeout, |e, store| {
            let ctx = store.data_mut().new_invocation()?;
            let r = exported(&e.endpoints)?
                .call_endpoints(&mut *store, wasmtime::component::Resource::new_borrow(ctx.rep()));
            store.data_mut().drop_invocation(ctx);
            r
        })?;
        let entries = result.map_err(|e| CallError::Guest(e.into()))?;
        if entries.len() > MAX_PROVIDER_ITEMS {
            return Err(CallError::Guest(GuestError::Invalid("too many endpoints".into())));
        }
        Ok(entries
            .into_iter()
            .map(|e| crate::Endpoint {
                method: e.method,
                path: e.path,
                framework: e.framework,
                handler: e.handler,
                location: location_from_wit(e.location),
            })
            .collect())
    }

    /// The Services pane of node `key` of the plugin's services view `view`.
    pub fn service_detail(
        &mut self,
        view: &str,
        key: &str,
        invocation: Invocation,
    ) -> Result<Vec<ServiceTab>, CallError> {
        if self.exports.details.is_none() {
            return Err(CallError::missing_export("detail-provider"));
        }
        let result = self.call(invocation, self.limits.timeout, |e, store| {
            let ctx = store.data_mut().new_invocation()?;
            let details = exported(&e.details)?;
            let r = details.call_detail(&mut *store, view, key, wasmtime::component::Resource::new_borrow(ctx.rep()));
            store.data_mut().drop_invocation(ctx);
            r
        })?;
        match result {
            Ok(tabs) => Ok(tabs.into_iter().take(MAX_SERVICE_TABS).map(service_tab_from_wit).collect()),
            Err(e) => Err(CallError::Guest(e.into())),
        }
    }

    /// Runs the plugin's before-commit check `check` on `draft`.
    pub fn commit_check(
        &mut self,
        check: &str,
        draft: CommitDraft,
        invocation: Invocation,
    ) -> Result<Vec<CommitProblem>, CallError> {
        if self.exports.commit_checks.is_none() {
            return Err(CallError::missing_export("commit-checker"));
        }
        let draft = crate::wit_host::commit_draft_to_wit(draft);
        let result = self.call(invocation, self.limits.timeout, |e, store| {
            let ctx = store.data_mut().new_invocation()?;
            let checks = exported(&e.commit_checks)?;
            let r = checks.call_check(&mut *store, check, &draft, wasmtime::component::Resource::new_borrow(ctx.rep()));
            store.data_mut().drop_invocation(ctx);
            r
        })?;
        match result {
            Ok(problems) => Ok(problems.into_iter().take(MAX_COMMIT_PROBLEMS).map(commit_problem_from_wit).collect()),
            Err(e) => Err(CallError::Guest(e.into())),
        }
    }

    /// A user action in a view or custom editor.
    pub fn view_event(&mut self, view: &str, event: ViewEvent, invocation: Invocation) -> Result<(), CallError> {
        if self.exports.views.is_none() {
            return Err(CallError::missing_export("view-provider"));
        }
        let user_invoked = !matches!(&event, ViewEvent::Message { .. });
        let event = event_to_wit_view(event);
        let result = self.call(invocation, self.limits.timeout, |e, store| {
            let ctx = store.data_mut().new_invocation()?;
            store.data_mut().interactive = true;
            store.data_mut().user_invoked = user_invoked;
            let views = exported(&e.views)?;
            let r = views.call_handle(&mut *store, view, &event, wasmtime::component::Resource::new_borrow(ctx.rep()));
            store.data_mut().drop_invocation(ctx);
            r
        })?;
        result.map_err(|e| CallError::Guest(e.into()))
    }
}
