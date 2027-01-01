//! Help while writing SQL in a console: the columns behind a `*`, the names of an INSERT's columns beside its values,
//! and column names dropped from the tree.

use super::*;
use gpui_kit::component::input::{InlayHint, InputHitArea};
use ide_db::{CompletionModel, assist, format};

/// Whether `sql` can change which tables and columns there are.
fn changes_schema(sql: &str) -> bool {
    let first = sql.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    !matches!(first.as_str(), "select" | "with" | "insert" | "update" | "delete" | "values" | "explain" | "show")
}

/// The byte of `text` its UTF-16 offset `offset` is at.
fn byte_at(text: &str, offset: u32) -> usize {
    let mut units = 0;
    text.char_indices()
        .find(|(_, c)| {
            let found = units >= offset;
            units += c.len_utf16() as u32;
            found
        })
        .map_or(text.len(), |(i, _)| i)
}

impl Console {
    /// Reads the tables and columns of the source; without `connect` only over a connection that is open.
    fn read_model(&self, connect: bool, cx: &App) -> Task<ide_core::IdeResult<Option<CompletionModel>>> {
        let id = self.source.id.clone();
        self.backend.call_trusted(cx, move |host, w| async move {
            if !connect && !ops::db::db_connected(&host, &w)?.contains(&id) {
                return Ok(None);
            }
            ops::db::db_completion(&host, &w, id).await.map(Some)
        })
    }

    pub(super) fn load_model(&mut self, cx: &mut Context<Self>) {
        let (task, id) = (self.read_model(false, cx), self.source.id.clone());
        let forgotten = self.backend.call_trusted(cx, move |host, w| async move {
            crate::database::sqlstrings::forget(&host, &w, &id).await;
            Ok(())
        });
        cx.spawn(async move |this, cx| match task.await {
            Ok(Some(model)) => {
                let _ = forgotten.await;
                this.update(cx, |this, cx| {
                    this.model = Some(model);
                    this.update_hints(cx);
                    this.backend.events.update(cx, |_, cx| cx.emit(crate::app::backend::BackendEvent::DatabaseRead));
                })
                .ok();
            }
            Ok(None) => {}
            Err(e) => tracing::debug!("reading the columns for a console: {}", e.message),
        })
        .detach();
    }

    /// Reads the columns after a run: the first one, and any that can have changed them.
    pub(super) fn model_after(&mut self, outcomes: &[StatementOutcome], cx: &mut Context<Self>) {
        if self.model.is_none() || outcomes.iter().any(|o| changes_schema(&o.statement.text)) {
            self.load_model(cx);
        }
    }

    /// The names of the INSERT columns, in front of their values.
    pub(super) fn update_hints(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).value();
        let columns = assist::insert_columns(&text, self.source.driver, self.model.as_ref());
        let hints = columns
            .into_iter()
            .map(|(offset, name)| InlayHint { offset, label: format!("{name}: ").into(), color: None })
            .collect();
        self.editor.update(cx, |e, cx| e.set_inlay_hints(hints, cx));
    }

    /// Expand Column List: replaces the `*` at the caret with the columns it stands for.
    pub fn expand_columns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let (text, caret) = (editor.value(), editor.cursor());
        let task = self.read_model(true, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                // Typed on while the columns were read: the star may be elsewhere.
                if this.editor.read(cx).value() != text {
                    return;
                }
                match result {
                    Ok(model) => {
                        this.model = model;
                        this.update_hints(cx);
                    }
                    Err(e) => {
                        this.error = Some(e.message);
                        return cx.notify();
                    }
                }
                let model = this.model.as_ref();
                match model.and_then(|m| assist::expand_star(&text, caret, this.source.driver, m)) {
                    Some(change) => {
                        this.error = None;
                        let end = change.from + change.text.len();
                        this.editor.update(cx, |e, cx| {
                            e.replace_text_in_ranges(&[(change.from..change.to, change.text)], window, cx);
                            e.set_selected_range(end..end, cx);
                        });
                    }
                    None => {
                        this.error =
                            Some(locale::text("There is no * at the caret whose columns are known").to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// What is selected in the editor, as the string helpers want it.
    fn string_selections(&self, cx: &App) -> (SharedString, Vec<crate::edit::actions::Sel>) {
        let editor = self.editor.read(cx);
        let sels =
            editor.selections().into_iter().map(|(r, _)| crate::edit::actions::Sel { anchor: r.start, head: r.end });
        (editor.value(), sels.collect())
    }

    /// Paste inside a `'…'`: its quotes are doubled, and backslashes where the dialect reads them. Whether it did so.
    pub(super) fn paste_in_string(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text()) else { return false };
        let (text, sels) = self.string_selections(cx);
        let Some(out) = crate::lang::web::strclip::sql_paste(&text, &sels, &pasted, self.source.driver) else {
            return false;
        };
        self.editor.update(cx, |e, cx| {
            e.replace_text_in_ranges(&out.edits, window, cx);
            if let Some(caret) = out.sels.last() {
                e.set_selected_range(caret.range(), cx);
            }
        });
        true
    }

    /// Copy inside a `'…'`: the text it stands for. Whether there was one to read.
    pub(super) fn copy_from_string(&mut self, cx: &mut Context<Self>) -> bool {
        let (text, sels) = self.string_selections(cx);
        let copied = crate::lang::web::strclip::sql_copied(&text, &sels, self.source.driver);
        copied.map(|text| cx.write_to_clipboard(ClipboardItem::new_string(text))).is_some()
    }

    /// Reformat Code: lays out the statements of the selection, or all of them, as Code Style › SQL says.
    pub fn reformat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let (text, selected) = (editor.value(), editor.selected_range());
        let range = (!selected.is_empty()).then(|| utf16(&text, selected.start)..utf16(&text, selected.end));
        let style = ide_host::sql_style(&self.backend.effective(), 4);
        let edits: Vec<_> = format::format(&text, format::Dialect::of(&self.source), range, &style)
            .into_iter()
            .map(|e| (byte_at(&text, e.from)..byte_at(&text, e.to), e.insert))
            .collect();
        if !edits.is_empty() {
            self.editor.update(cx, |e, cx| e.replace_text_in_ranges(&edits, window, cx));
        }
    }

    /// Columns dropped from the tree are written where the pointer is, or at the caret beside the text.
    pub fn drop_columns(
        &mut self,
        columns: &ColumnDrag,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = columns.text();
        self.editor.update(cx, |e, cx| {
            let offset = match e.hit_test(at).map(|hit| hit.area) {
                Some(InputHitArea::Text { offset, .. }) => offset,
                _ => e.cursor(),
            };
            let end = offset + text.len();
            e.replace_text_in_ranges(&[(offset..offset, text)], window, cx);
            e.set_selected_range(end..end, cx);
            e.focus(window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn only_other_statements_can_change_the_schema() {
        assert!(changes_schema("  CREATE table x(id int)"));
        assert!(changes_schema("alter table x add y int"));
        assert!(!changes_schema("Select 1"));
        assert!(!changes_schema("INSERT into x values (1)"));
    }
}
