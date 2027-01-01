//! Go to DDL: the statement that creates a table or view, in a tab that can only be read.

use super::*;
use gpui_kit::component::input::{Editor, EditorState};

pub fn ddl_key(id: &str, schema: &str, table: &str) -> String {
    format!("db-ddl-{id}-{schema}.{table}")
}

pub struct DdlView {
    backend: Backend,
    source: DataSource,
    schema: String,
    table: String,
    editor: Entity<EditorState>,
    pub loading: bool,
    pub error: Option<String>,
    /// The latest reading; an earlier one that answers late is dropped.
    asked: u64,
}

impl DdlView {
    pub fn new(
        backend: Backend,
        source: DataSource,
        schema: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let grammar = crate::edit::paint::syntax::grammar_of(&backend.host, "sql");
        let editor = cx.new(|cx| {
            let mut state =
                EditorState::new(window, cx).line_number(true).gutter_order(theme::GUTTER_ORDER).language(grammar);
            state.set_readonly(true, cx);
            state
        });
        let mut this = Self { backend, source, schema, table, editor, loading: false, error: None, asked: 0 };
        this.reload(window, cx);
        this
    }

    pub fn text(&self, cx: &App) -> String {
        self.editor.read(cx).text().to_string()
    }

    /// Reads the statement again; what is shown stays until it is here.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        (self.loading, self.asked) = (true, self.asked + 1);
        cx.notify();
        let (id, schema, table, asked) = (self.source.id.clone(), self.schema.clone(), self.table.clone(), self.asked);
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::db::db_ddl(&host, &w, id, schema, table).await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.asked != asked {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(ddl) => {
                        this.error = None;
                        this.editor.update(cx, |e, cx| e.set_value(ddl, window, cx));
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Focusable for DdlView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.read(cx).focus_handle(cx)
    }
}

impl Render for DdlView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(
                grid::tool_button("db-ddl-reload", "refresh", "Refresh", cx)
                    .when(self.loading, |d| d.opacity(0.4).cursor_default())
                    .on_click(cx.listener(|this, _, window, cx| this.reload(window, cx))),
            )
            .child(div().text_color(p.fg_muted).child(format!("{}.{}", self.schema, self.table)))
            .child(div().flex_1())
            .child(div().text_color(p.fg_muted).child(locale::text("Read only")));
        div()
            .size_full()
            .key_context("DbDdl")
            .flex()
            .flex_col()
            .bg(p.island)
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .child(toolbar)
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "db-ddl-error".into()).px_3().py_1().text_color(p.danger).child(e))
            })
            .child(div().flex_1().min_h_0().child(Editor::new(&self.editor).h_full()))
    }
}

impl DatabasePanel {
    /// Go to DDL for the selected table or view.
    pub fn open_ddl(&mut self, cx: &mut Context<Self>) {
        if let Some(Node::Table(id, schema, table) | Node::Column(id, schema, table, _)) = &self.selected
            && let Some(source) = self.source(id).filter(|s| runs_sql(s.driver)).cloned()
        {
            cx.emit(DatabaseEvent::OpenDdl(source, schema.clone(), table.clone()));
        }
    }
}
