//! "Show import popup" of a Python file: while the caret is on an unresolved name, a hint above it asks whether to
//! import it (`collections.OrderedDict? ⌥⏎`). Alt+Enter or a click adds the import, or lists the candidates when there
//! are several. The hint leaves the keyboard to the editor and goes away on any edit, caret move or blur.

use crate::code::importpaste::{self, Fix};
use crate::code::lsp::{self, Slot};
use crate::edit::actions::smart;
use crate::edit::editor::DocView;
use crate::ui::theme;
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::*;
use ide_core::editor_settings::PreferredImportStyle;
use ide_core::{Diagnostic, Severity};
use ide_lsp::types::CodeAction;
use std::ops::Range;
use std::time::Duration;

const SETTLE: Duration = Duration::from_millis(250);

/// The state of the hint of one editor.
#[derive(Default)]
pub struct ImportHint {
    /// The text length, the caret and whether the editor has the keyboard, as last seen.
    at: (usize, usize, bool),
    turn: u64,
    slot: Slot,
    /// The problems asked about already: each is asked about once.
    asked: Vec<Diagnostic>,
    shown: Option<Shown>,
}

struct Shown {
    name: Range<usize>,
    text: SharedString,
    fixes: Vec<Fix>,
}

impl ImportHint {
    pub fn text(&self) -> Option<&SharedString> {
        self.shown.as_ref().map(|s| &s.text)
    }
}

fn wanted(view: &DocView) -> bool {
    view.language.as_str() == "python"
        && !view.read_only
        && view.has_provider()
        && smart(view, |s| s.editor.auto_import.show_import_popup)
}

/// Whether something else has the caret's place.
fn busy(view: &DocView, cx: &App) -> bool {
    let state = view.state.read(cx);
    view.menu.is_some()
        || view.rename.is_some()
        || state.completion_menu_state().open
        || state.code_action_menu_state().open
}

/// Called on every render: a moved caret ends the hint, and asks for one where it rests.
pub fn tick(view: &mut DocView, window: &Window, cx: &mut Context<DocView>) {
    let state = view.state.read(cx);
    let focused = state.focus_handle(cx).contains_focused(window, cx);
    let at = (state.text().len(), state.cursor(), focused);
    if view.import_hint.at != at {
        view.import_hint.at = at;
        view.import_hint.shown = None;
        schedule(view, cx);
    } else if view.import_hint.shown.is_some() && (busy(view, cx) || !wanted(view)) {
        view.import_hint.shown = None;
    }
}

/// Looks for an unresolved name under the caret once typing and problems have settled.
pub fn schedule(view: &mut DocView, cx: &mut Context<DocView>) {
    view.import_hint.turn += 1;
    let turn = view.import_hint.turn;
    if !view.import_hint.at.2 || view.import_hint.shown.is_some() || !wanted(view) {
        return;
    }
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(SETTLE).await;
        this.update(cx, |this, cx| {
            if this.import_hint.turn == turn {
                check(this, turn, cx);
            }
        })
        .ok();
    })
    .detach();
}

fn check(view: &mut DocView, turn: u64, cx: &mut Context<DocView>) {
    let state = view.state.read(cx);
    let (text, caret) = (state.text().clone(), state.cursor());
    let line = text.slice_line(text.offset_to_point(caret).row).to_string();
    let line = line.trim_start();
    let import = line.starts_with("import ") || line.starts_with("from ") && line.contains(" import");
    let ready = state.selected_range().is_empty() && !import && lsp::in_code(state, caret);
    if !ready || busy(view, cx) || view.sync_state(text.len()) != Some(true) {
        return;
    }
    let Some(problem) = unresolved(&view.intel.read(cx).diagnostics_for(&view.path), lsp::pos_at(&text, caret)) else {
        return;
    };
    let Some(provider) = view.provider.clone().filter(|_| !view.import_hint.asked.contains(&problem)) else { return };
    let name = lsp::offset_of(&text, problem.range.start)..lsp::offset_of(&text, problem.range.end);
    let (slot, path, asked) = (view.import_hint.slot.clone(), view.path.clone(), problem.clone());
    let task = provider.ask(&slot, text.len(), cx, move |host, w, request, doc| async move {
        importpaste::candidates(&host, &w, request, doc, &path, &asked).await
    });
    cx.spawn(async move |this, cx| {
        let Ok(mut fixes) = task.await else { return };
        this.update(cx, |this, cx| {
            if this.import_hint.turn != turn || busy(this, cx) || fixes.is_empty() {
                return;
            }
            let style = smart(this, |s| s.editor.auto_import.preferred_import_style.clone());
            fixes.sort_by_key(|f| style_of(&f.action).as_ref() != Some(&style));
            let word = text.slice(name.clone()).to_string();
            let one = qualified(&fixes[0].action, &word);
            let text = match fixes.len() {
                1 => format!("{one}?"),
                _ => crate::app::locale::text("{0}? (multiple choices\u{2026})").replace("{0}", &one),
            };
            this.import_hint.asked.push(problem);
            this.import_hint.shown = Some(Shown { name, text: text.into(), fixes });
            cx.notify();
        })
        .ok();
    })
    .detach();
}

/// The narrowest error about an unresolved name that covers `at`.
fn unresolved(problems: &[Diagnostic], at: ide_core::Pos) -> Option<Diagnostic> {
    let covers = |d: &&Diagnostic| d.severity == Severity::Error && d.range.start <= at && at <= d.range.end;
    let here: Vec<Diagnostic> = problems.iter().filter(covers).cloned().collect();
    let whole = [ide_core::Range::new(ide_core::Pos::new(0, 0), ide_core::Pos::new(u32::MAX, 0))];
    let span = |d: &Diagnostic| {
        let r = &d.range;
        (r.end.line - r.start.line, r.end.col.saturating_sub(r.start.col))
    };
    importpaste::pasted_diagnostics(&whole, &here).into_iter().min_by_key(span)
}

/// The import statement an action adds: its module, and whether names are imported from it.
fn statement(action: &CodeAction) -> Option<(String, PreferredImportStyle)> {
    let added = action.edit.iter().flat_map(|e| &e.files).flat_map(|file| match file {
        ide_core::FileEdit::Edit { edits, .. } => edits.iter().map(|e| e.new_text.as_str()).collect(),
        _ => Vec::new(),
    });
    let mut lines = added.flat_map(str::lines).chain([action.title.as_str()]);
    lines.find_map(|line| {
        let mut words = line.split_whitespace();
        let (first, module) = (words.next()?, words.next()?);
        let named = module.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
        match first {
            "from" if named && words.next() == Some("import") => Some((module.to_owned(), PreferredImportStyle::From)),
            "import" if named => Some((module.to_owned(), PreferredImportStyle::Import)),
            _ => None,
        }
    })
}

fn style_of(action: &CodeAction) -> Option<PreferredImportStyle> {
    statement(action).map(|(_, style)| style)
}

/// `collections.OrderedDict`: the name with the module it is imported from.
fn qualified(action: &CodeAction, name: &str) -> String {
    match statement(action) {
        Some((module, _)) if module != name && !module.ends_with(&format!(".{name}")) => format!("{module}.{name}"),
        Some((module, _)) => module,
        None => name.to_owned(),
    }
}

/// Alt+Enter while the hint shows: adds the import, or lists the candidates.
pub fn accept(view: &mut DocView, cx: &mut Context<DocView>) -> bool {
    let Some(shown) = view.import_hint.shown.take() else { return false };
    importpaste::choose(view, shown.name, shown.fixes, cx);
    cx.notify();
    true
}

pub fn render(view: &DocView, window: &Window, cx: &mut Context<DocView>) -> Option<AnyElement> {
    let shown = view.import_hint.shown.as_ref()?;
    let at = view.state.read(cx).range_to_bounds(&(shown.name.start..shown.name.start))?;
    let p = *theme::palette(cx);
    let keys = crate::shell::ctxmenu::shortcut(window, &gpui_kit::component::input::ToggleCodeActions, None);
    let hint = div()
        .id("import-hint")
        .debug_selector(|| "import-hint".into())
        .occlude()
        .cursor_pointer()
        .flex()
        .flex_row()
        .gap_2()
        .px_2()
        .py_1()
        .rounded(theme::metrics::control_radius())
        .border_1()
        .border_color(p.border_popup)
        .bg(p.popup)
        .text_color(p.fg)
        .text_size(theme::metrics::fs_small())
        .child(shown.text.clone())
        .children(keys.map(|keys| div().text_color(p.fg_muted).child(keys)))
        // The caret stays in the editor.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(cx.listener(|this, _, _, cx| {
            accept(this, cx);
        }));
    let place = anchored()
        .position(point(at.origin.x, at.origin.y - px(4.)))
        .anchor(Anchor::BottomLeft)
        .snap_to_window_with_margin(px(8.))
        .child(hint);
    Some(deferred(place).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn adding(title: &str, line: &str) -> CodeAction {
        let at = ide_core::Pos::new(0, 0);
        let edits = vec![ide_core::TextEdit { range: ide_core::Range::new(at, at), new_text: line.into() }];
        let path = std::path::PathBuf::from("/p/a.py").into();
        CodeAction {
            title: title.into(),
            diagnostics: Vec::new(),
            original_diagnostics: None,
            kind: Some("quickfix".into()),
            is_preferred: false,
            disabled_reason: None,
            edit: Some(ide_core::WorkspaceEdit {
                files: vec![ide_core::FileEdit::Edit { path, edits, version: None }],
                preconditions: Vec::new(),
            }),
            command: None,
            data: None,
            server: ide_core::ServerId(0),
        }
    }

    #[test]
    fn a_name_is_told_with_the_module_it_comes_from() {
        let from = adding("Import", "\nfrom collections import OrderedDict\n");
        assert_eq!(qualified(&from, "OrderedDict"), "collections.OrderedDict");
        assert_eq!(style_of(&from), Some(PreferredImportStyle::From));
        let module = adding("Import", "import os.path\n");
        assert_eq!(qualified(&module, "path"), "os.path");
        assert_eq!(style_of(&module), Some(PreferredImportStyle::Import));
        // A name added to a statement the file has: the title still says where from.
        assert_eq!(qualified(&adding("from a.b import c", ", c"), "c"), "a.b.c");
        assert_eq!(qualified(&adding("Add import", ", c"), "c"), "c");
    }
}
