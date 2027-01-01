//! The preview of a rename that may leave usages behind or change ones that are not meant: every change with a checkbox,
//! and nothing is written before it is confirmed.

use crate::app::locale::{message, text};
use crate::code::refactor::editpreview::{self, Handlers, Row, Spec};
use crate::edit::editor::DocView;
use crate::ui::prompt::Level;
use gpui_kit::component::input::Rope;
use gpui_kit::*;
use ide_core::{FileEdit, WorkspaceEdit};
use std::path::Path;
use std::rc::Rc;

/// A rename to look at first.
pub struct Review {
    pub edit: WorkspaceEdit,
    /// Whether usages could not be checked.
    pub incomplete: bool,
    rows: Vec<Row>,
}

impl Review {
    /// `read`: the text the edits were made for.
    pub fn new(edit: WorkspaceEdit, incomplete: bool, root: &Path, read: impl Fn(&Path) -> Option<String>) -> Self {
        let rows = rows(&edit, root, read);
        Self { edit, incomplete, rows }
    }
}

/// A row per change of a text, and one per file operation, which can't be left out.
fn rows(edit: &WorkspaceEdit, root: &Path, read: impl Fn(&Path) -> Option<String>) -> Vec<Row> {
    let shown = |path: &Path| path.strip_prefix(root).unwrap_or(path).display().to_string();
    let mut rows = Vec::new();
    for file in &edit.files {
        let operation = match file {
            FileEdit::Edit { path, edits, .. } => {
                let rope = Rope::from(read(path).unwrap_or_default().as_str());
                let source = rope.to_string();
                for edit in edits {
                    let at = |p| crate::code::lsp::offset_of(&rope, p);
                    let (from, to) = (at(edit.range.start), at(edit.range.end));
                    let start = source[..from].rfind('\n').map_or(0, |i| i + 1);
                    let end = source[to..].find('\n').map_or(source.len(), |i| to + i);
                    let before = &source[start..end];
                    rows.push(Row {
                        label: format!("{}:{}  {}", shown(path), edit.range.start.line + 1, before.trim()),
                        before: before.to_owned(),
                        after: format!("{}{}{}", &source[start..from], edit.new_text, &source[to..end]),
                        checked: true,
                        ..Row::default()
                    });
                }
                continue;
            }
            FileEdit::Rename { from, to } => (shown(from), shown(to)),
            FileEdit::Create { path, .. } => (shown(path), String::new()),
            FileEdit::Delete { path, .. } => (shown(path), String::new()),
        };
        rows.push(Row { label: operation.0, detail: operation.1, fixed: true, checked: true, ..Row::default() });
    }
    rows
}

/// `edit` with the changes of the texts in `rows` only.
fn picked(edit: &WorkspaceEdit, rows: &[usize]) -> WorkspaceEdit {
    let mut row = 0;
    let mut out = WorkspaceEdit { files: Vec::new(), preconditions: edit.preconditions.clone() };
    for file in &edit.files {
        let FileEdit::Edit { path, edits, version } = file else {
            row += 1;
            out.files.push(file.clone());
            continue;
        };
        let kept = edits.iter().enumerate().filter(|(i, _)| rows.contains(&(row + i)));
        let kept: Vec<_> = kept.map(|(_, e)| e.clone()).collect();
        row += edits.len();
        if !kept.is_empty() {
            out.files.push(FileEdit::Edit { path: path.clone(), edits: kept, version: *version });
        }
    }
    out
}

pub fn open(view: Entity<DocView>, name: &str, review: Review, window: &mut Window, cx: &mut App) {
    let Review { edit, incomplete, rows } = review;
    let note = match incomplete {
        true => "The list may be incomplete: some usages could not be checked",
        false => "Some of these may stand for something else with the same name",
    };
    let spec = Spec {
        title: message("Rename to {name}", "name", name),
        note: Some(text(note).to_string()),
        action: text("Rename").to_string(),
        extra: None,
        deliberate: incomplete,
        rows,
    };
    let edit = Rc::new(edit);
    let apply = move |checked: Vec<usize>, _: &mut Window, cx: &mut App| {
        let edit = picked(&edit, &checked);
        let files = edit.files.len();
        let backend = view.read(cx).backend.clone();
        let task = backend
            .call(cx, move |host, w| async move { ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await });
        let view = view.clone();
        cx.spawn(async move |cx| {
            task.await.map_err(|e| e.message)?;
            view.update(cx, |this, cx| {
                let text = "Renamed in {n} file(s); open files without unsaved changes were saved";
                this.say(Level::Info, message(text, "n", &files.to_string()), cx)
            });
            Ok::<(), String>(())
        })
    };
    editpreview::open(spec, Handlers { toggled: None, apply: Box::new(apply), extra: None }, window, cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_core::{Pos, Range, TextEdit};

    #[test]
    fn every_change_is_a_row_and_only_the_checked_ones_are_made() {
        let change = |line, from, to, new: &str| TextEdit {
            range: Range::new(Pos::new(line, from), Pos::new(line, to)),
            new_text: new.into(),
        };
        let file =
            |path: &str, edits| FileEdit::Edit { path: Path::new(path).to_path_buf().into(), edits, version: Some(3) };
        let edit = WorkspaceEdit {
            files: vec![
                file("/p/a.ts", vec![change(0, 7, 12, "label"), change(1, 6, 11, "title: label")]),
                FileEdit::Rename {
                    from: Path::new("/p/title.ts").to_path_buf().into(),
                    to: Path::new("/p/label.ts").to_path_buf().into(),
                },
                file("/p/b.ts", vec![change(0, 0, 5, "label")]),
            ],
            preconditions: Vec::new(),
        };
        let read = |path: &Path| {
            Some(if path.ends_with("a.ts") { "/*😀*/ title;\n  f({ title });\n" } else { "title" }.to_owned())
        };
        let found = rows(&edit, Path::new("/p"), read);
        let shown: Vec<_> = found.iter().map(|r| (r.label.as_str(), r.after.as_str(), r.fixed)).collect();
        assert_eq!(
            shown,
            [
                ("a.ts:1  /*😀*/ title;", "/*😀*/ label;", false),
                ("a.ts:2  f({ title });", "  f({ title: label });", false),
                ("title.ts", "", true),
                ("b.ts:1  title", "label", false),
            ]
        );
        assert_eq!(picked(&edit, &[0, 1, 2, 3]), edit);
        let some = picked(&edit, &[1]);
        assert_eq!(some.files.len(), 2, "the second file has nothing left");
        assert_eq!(some.files[0], file("/p/a.ts", vec![change(1, 6, 11, "title: label")]));
    }
}
