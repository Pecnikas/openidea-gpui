//! The actions of [`super`] in Show Context Actions (Alt+Enter), next to the servers' actions.

use super::{Change, mdtable, properties, tags};
use crate::editor::DocView;
use crate::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use std::ops::Range;

pub fn is_markdown(language: &str) -> bool {
    matches!(language, "markdown" | "mdx")
}

/// Whether there may be an action in `language`.
pub fn applies(language: &str) -> bool {
    is_markdown(language)
        || language == "properties"
        || crate::jsxtags::is_jsx(language)
        || matches!(language, "xml" | "axaml" | "uxml" | "html" | "vue" | "svelte" | "astro")
}

pub struct Intentions {
    pub language: String,
    pub xaml: bool,
    pub view: WeakEntity<DocView>,
}

fn edits(title: &str, change: Change, stamp: u64) -> lsp_types::CodeAction {
    let carried = Carried {
        stamp,
        edits: change.edits.into_iter().map(|(r, t)| (r.start, r.end, t)).collect(),
        select: (change.caret, change.caret),
    };
    action(title, serde_json::to_value(carried).ok())
}

fn action(title: &str, data: Option<serde_json::Value>) -> lsp_types::CodeAction {
    lsp_types::CodeAction {
        title: crate::locale::text(title).to_string(),
        kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
        data,
        ..Default::default()
    }
}

/// The actions at `caret`; `unit` is one level of indentation.
fn found(language: &str, text: &str, caret: usize, xaml: bool, unit: &str) -> Vec<lsp_types::CodeAction> {
    if language == "properties" {
        let Some((key, value)) = properties::entry(text, caret) else { return Vec::new() };
        let copy = |title, text: String| (!text.is_empty()).then(|| action(title, Some(text.into())));
        let value = value.and_then(|v| copy("Copy property value to the clipboard", v));
        return copy("Copy property key to the clipboard", key).into_iter().chain(value).collect();
    }
    let changes = if is_markdown(language) {
        // The registry of `ide-language` has Reformat table for Markdown.
        let mut found = mdtable::intentions(text, caret);
        found.retain(|(title, _)| language != "markdown" || *title != "Reformat table");
        found
    } else if crate::jsxtags::is_jsx(language) {
        crate::jsxtags::expand_tag(language, text, caret)
            .into_iter()
            .map(|(range, insert)| ("Expand tag", Change { edits: vec![(range, insert)], caret: 0 }.around(caret)))
            .collect()
    } else {
        tags::intentions(language, text, caret, xaml, unit)
    };
    let stamp = stamp(text);
    changes.into_iter().map(|(title, change)| edits(title, change, stamp)).collect()
}

impl CodeActionProvider for Intentions {
    fn id(&self) -> SharedString {
        "text-intentions".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        if !range.is_empty() || state.read(cx).selections().len() > 1 {
            return Task::ready(Ok(Vec::new()));
        }
        let text = state.read(cx).text().to_string();
        let (language, xaml, view) = (self.language.clone(), self.xaml, self.view.clone());
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: its indent is read once that is over.
            let unit =
                cx.update(|cx| view.upgrade().map(|v| v.read(cx)).filter(|v| !v.read_only).map(|v| v.indent.unit()));
            // A read-only file has nothing to edit; what copies still works.
            let Some(unit) = unit.or_else(|| (language == "properties").then(String::new)) else {
                return Ok(Vec::new());
            };
            let task = cx.background_executor().spawn(async move { found(&language, &text, range.start, xaml, &unit) });
            Ok(task.await)
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if let Some(serde_json::Value::String(text)) = action.data {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        } else {
            crate::pyintent::perform(state, action, window, cx);
        }
        Task::ready(Ok(()))
    }
}
