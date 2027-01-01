//! PyCharm's Convert method to property: `@property` above the method, and every call of it in the project without its
//! parentheses. Nothing changes when one usage is something else.

use crate::code::lsp::{offset_of, pos_at};
use crate::edit::editor::DocView;
use crate::ui::prompt::Level;
use gpui_kit::component::input::Rope;
use gpui_kit::*;
use ide_core::{FileEdit, IdeResult, Location, Range, RequestId, TextEdit, WorkspaceEdit};
use std::path::PathBuf;

/// What came of the search for the usages.
enum Found {
    Edit(WorkspaceEdit),
    /// Why not: a message with `{name}` and `{location}`, and the usage it is about.
    Refused(&'static str, Option<Location>),
}

const NOT_SEARCHED: &str = "Cannot convert '{name}' to a property: its usages could not be searched";
const NOT_PYTHON: &str = "Cannot convert '{name}' to a property: usage at {location} is not in a Python file";
const NOT_READ: &str = "Cannot convert '{name}' to a property: usage at {location} could not be read";
const NOT_A_CALL: &str =
    "Cannot convert '{name}' to a property: usage at {location} is not a zero-argument member call";
const NOT_APPLIED: &str = "Cannot convert '{name}' to a property: the edit could not be applied";

/// The usages of `method` in the file `path`, whose text is `text`, turned into one edit of the project.
async fn edit(
    host: &ide_host::Host,
    window: &str,
    path: PathBuf,
    text: &str,
    method: &ide_language::PythonMethod,
) -> IdeResult<Found> {
    let rope = Rope::from(text);
    let start = pos_at(&rope, method.name_range.start);
    let doc = ide_host::ops::doc::doc_open(host, window, path.clone()).await?.id;
    let found = crate::code::hints::references(host, window, RequestId::next(), doc, start, false).await;
    ide_host::ops::doc::doc_close(host, window, doc).await?;
    let Some(found) = found.ok().filter(|f| f.incomplete.is_none()) else {
        return Ok(Found::Refused(NOT_SEARCHED, None));
    };
    let mut usages = found.locations;
    usages.sort_by_key(|u| (u.path.to_path_buf(), u.range.start.line, u.range.start.col));
    usages.dedup_by(|a, b| a.path == b.path && a.range == b.range);
    usages.retain(|u| *u.path != *path || offset_of(&rope, u.range.start) != method.name_range.start);
    if let Some(other) = usages.iter().find(|u| !crate::lang::py::pyintent::applies(&u.path)) {
        return Ok(Found::Refused(NOT_PYTHON, Some(other.clone())));
    }
    let line = pos_at(&rope, method.decorator.0);
    let decorator = TextEdit { range: Range::new(line, line), new_text: method.decorator.1.clone() };
    let mut files = vec![(path.clone(), vec![decorator])];
    for usages in usages.chunk_by(|a, b| a.path == b.path) {
        let file = usages[0].path.to_path_buf();
        // As the server sees it: with the unsaved changes of an open file.
        let documents = &host.project(window)?.documents;
        let other = match documents.by_path(&file) {
            Some(doc) => documents.snapshot(doc).map(|s| s.text.to_string()),
            None => crate::app::backend::read_text(host, &file),
        };
        let Ok(other) = (if file == path { Ok(text.to_owned()) } else { other }) else {
            return Ok(Found::Refused(NOT_READ, Some(usages[0].clone())));
        };
        let rope = Rope::from(other.as_str());
        let names: Vec<_> =
            usages.iter().map(|u| offset_of(&rope, u.range.start)..offset_of(&rope, u.range.end)).collect();
        let calls = match host.syntax().python_property_calls(&other, &names) {
            Ok(calls) => calls,
            Err(i) => return Ok(Found::Refused(NOT_A_CALL, Some(usages[i].clone()))),
        };
        let edits = calls.into_iter().map(|call| TextEdit {
            range: Range::new(pos_at(&rope, call.start), pos_at(&rope, call.end)),
            new_text: String::new(),
        });
        match files.iter_mut().find(|(path, _)| *path == file) {
            Some((_, own)) => own.extend(edits),
            None => files.push((file, edits.collect())),
        }
    }
    let files = files
        .into_iter()
        .map(|(path, mut edits)| {
            edits.sort_by_key(|e| (e.range.start.line, e.range.start.col));
            FileEdit::Edit { path: path.into(), edits, version: None }
        })
        .collect();
    let edit = WorkspaceEdit { files, preconditions: Vec::new() };
    Ok(Found::Edit(ide_host::ops::lsp::prepare_workspace_edit(host, window, edit).await?))
}

/// Converts the method at `at` of the document in `view`.
pub fn convert(view: &mut DocView, at: usize, window: &mut Window, cx: &mut Context<DocView>) {
    let text = view.text(cx);
    let Some(method) = view.backend.host.syntax().python_property_method(&text, at).filter(|_| !view.read_only) else {
        return;
    };
    let (path, name, asked) = (view.path.clone(), method.name.clone(), text.clone());
    let task = view.backend.call(cx, move |host, w| async move { edit(&host, &w, path, &text, &method).await });
    cx.spawn_in(window, async move |this, cx| {
        let found = task.await;
        let applied = this.update(cx, |view, cx| {
            // The document may have changed during the search.
            if view.text(cx) != asked || view.read_only {
                return None;
            }
            match found {
                Ok(Found::Edit(edit)) => Some(view.backend.call(cx, move |host, w| async move {
                    ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await
                })),
                Ok(Found::Refused(why, usage)) => {
                    refuse(view, why, &name, usage, cx);
                    None
                }
                Err(_) => {
                    refuse(view, NOT_APPLIED, &name, None, cx);
                    None
                }
            }
        });
        if let Ok(Some(applied)) = applied
            && applied.await.is_err()
        {
            this.update(cx, |view, cx| refuse(view, NOT_APPLIED, &name, None, cx)).ok();
        }
    })
    .detach();
}

fn refuse(view: &DocView, why: &str, name: &str, usage: Option<Location>, cx: &mut Context<DocView>) {
    let location = usage.map_or_else(String::new, |u| {
        format!("{}:{}:{}", u.path.display(), u.range.start.line + 1, u.range.start.col + 1)
    });
    view.say(Level::Warning, crate::app::locale::messages(why, &[("name", name), ("location", &location)]), cx);
}
