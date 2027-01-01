//! The right-click menus of the editor, drawn inside the window like the other menus. The text menu holds the items of the web
//! menu (`onContextMenu`, editor/core/controller.ts) that have a native action, in the web order, with the shortcut of each;
//! Cut and Copy only with a selection, as there. The gutter menu is `gutterMenu.ts`.

use crate::code::lsp::{
    ExpandMacroRecursively, FindReferences, GenerateCode, GotoImplementation, GotoRelated, GotoSuperMethod,
    GotoTypeDeclaration, RefactorConstant, RefactorField, RefactorInline, RefactorInterface, RefactorMethod,
    RefactorMove, RefactorParameter, RefactorPullUp, RefactorPushDown, RefactorSafeDelete, RefactorSignature,
    RefactorSuperclass, RefactorThis, RefactorTypeAlias, RefactorVariable, RenameSymbol,
};
use crate::edit::actions::{
    CopyAbsolutePathWithLineNumber, CopyPathWithLineNumber, CopyReference, FoldAll, PasteFromHistory, ToggleColumnMode,
    UnfoldAll,
};
use crate::edit::editor::DocView;
use crate::lang::json::jsonstructs::PasteJsonAsStructs;
use crate::navigate::search::FindInFiles;
use crate::shell::menus::{
    DebugContext, GitCompareWithRevision, GitShowDiff, GitShowHistory, GitShowHistoryForSelection,
    LocalHistoryPutLabel, LocalHistoryShow, LocalHistoryShowForSelection, RunContext,
};
use crate::shell::workspace::SplitRight;
use crate::ui::ctxpop::{self, Row};
use gpui_kit::component::input::{Copy, Cut, GoToDefinition, Paste, Position, ToggleCodeActions};
use gpui_kit::*;

pub enum Entry {
    Item(SharedString, Box<dyn Action>, bool),
    Sub(SharedString, Vec<Entry>),
    Sep,
}

impl Entry {
    pub fn label(&self) -> Option<&str> {
        match self {
            Entry::Item(label, ..) => Some(label.as_ref()),
            Entry::Sub(label, _) => Some(label.as_ref()),
            Entry::Sep => None,
        }
    }
}

pub fn entries(selection: bool, read_only: bool, python: bool) -> Vec<Entry> {
    let item = |label: &'static str, action: Box<dyn Action>| Entry::Item(label.into(), action, false);
    let mut v = vec![
        item("Show Context Actions", Box::new(ToggleCodeActions)),
        item("Send to Agent", Box::new(crate::ai::agent::SendToAgent)),
        Entry::Sep,
    ];
    if selection {
        v.push(Entry::Item("Cut".into(), Box::new(Cut), read_only));
        v.push(item("Copy", Box::new(Copy)));
    }
    v.push(Entry::Item("Paste".into(), Box::new(Paste), read_only));
    v.push(Entry::Sub(
        "Copy / Paste Special".into(),
        vec![
            item("Copy Reference", Box::new(CopyReference)),
            item("Copy Path with Line Number", Box::new(CopyPathWithLineNumber)),
            item("Copy Absolute Path with Line Number", Box::new(CopyAbsolutePathWithLineNumber)),
            Entry::Item("Paste from History\u{2026}".into(), Box::new(PasteFromHistory), read_only),
        ],
    ));
    v.push(item("Column Selection Mode", Box::new(ToggleColumnMode)));
    v.push(Entry::Sep);
    if selection {
        v.push(item("Find in Files\u{2026}", Box::new(FindInFiles)));
    }
    v.push(item("Find Usages", Box::new(FindReferences)));
    v.push(Entry::Sub(
        "Go To".into(),
        vec![
            item("Declaration or Usages", Box::new(GoToDefinition)),
            item("Implementation(s)", Box::new(GotoImplementation)),
            item("Type Declaration", Box::new(GotoTypeDeclaration)),
            item("Super Method", Box::new(GotoSuperMethod)),
            item("Test", Box::new(crate::navigate::gototest::GotoTest)),
            item("Related Symbol\u{2026}", Box::new(GotoRelated)),
            Entry::Sep,
            item("Type Hierarchy", Box::new(crate::navigate::hierarchy::TypeHierarchy)),
            item("Method Hierarchy", Box::new(crate::navigate::hierarchy::MethodHierarchy)),
            item("Call Hierarchy", Box::new(crate::navigate::hierarchy::CallHierarchy)),
        ],
    ));
    v.push(Entry::Sep);
    v.push(Entry::Sub(
        "Folding".into(),
        vec![item("Expand All", Box::new(UnfoldAll)), item("Collapse All", Box::new(FoldAll))],
    ));
    v.push(Entry::Sep);
    v.push(Entry::Item("Rename\u{2026}".into(), Box::new(RenameSymbol), read_only));
    let edit = |label: &'static str, action: Box<dyn Action>| Entry::Item(label.into(), action, read_only);
    v.push(Entry::Sub(
        "Refactor".into(),
        vec![
            edit("Refactor This\u{2026}", Box::new(RefactorThis)),
            Entry::Sep,
            edit("Move\u{2026}", Box::new(RefactorMove)),
            edit("Introduce Variable\u{2026}", Box::new(RefactorVariable)),
            edit("Introduce Constant\u{2026}", Box::new(RefactorConstant)),
            edit("Introduce Field\u{2026}", Box::new(RefactorField)),
            edit("Introduce Parameter\u{2026}", Box::new(RefactorParameter)),
            edit("Extract Method\u{2026}", Box::new(RefactorMethod)),
            edit("Extract Interface\u{2026}", Box::new(RefactorInterface)),
            edit("Extract Superclass\u{2026}", Box::new(RefactorSuperclass)),
            edit("Extract Type Alias\u{2026}", Box::new(RefactorTypeAlias)),
            edit("Inline\u{2026}", Box::new(RefactorInline)),
            edit("Change Signature\u{2026}", Box::new(RefactorSignature)),
            edit("Pull Members Up\u{2026}", Box::new(RefactorPullUp)),
            edit("Push Members Down\u{2026}", Box::new(RefactorPushDown)),
            Entry::Sep,
            edit("Safe Delete\u{2026}", Box::new(RefactorSafeDelete)),
        ],
    ));
    v.push(edit("Generate\u{2026}", Box::new(GenerateCode)));
    v.push(Entry::Sep);
    v.push(item("Split Right", Box::new(SplitRight)));
    v.push(Entry::Sub(
        "Local History".into(),
        vec![
            item("Show History", Box::new(LocalHistoryShow)),
            item("Show History for Selection", Box::new(LocalHistoryShowForSelection)),
            item("Put Label\u{2026}", Box::new(LocalHistoryPutLabel)),
        ],
    ));
    v.push(Entry::Sub(
        "Git".into(),
        vec![
            item("Show Diff", Box::new(GitShowDiff)),
            item("Show History", Box::new(GitShowHistory)),
            item("Show History for Selection", Box::new(GitShowHistoryForSelection)),
            item("Compare with Branch or Revision\u{2026}", Box::new(GitCompareWithRevision)),
        ],
    ));
    if python {
        v.push(Entry::Sep);
        v.push(item(
            "Execute Selection in Python Console",
            Box::new(crate::lang::py::pyconsole::ExecuteSelectionInPythonConsole),
        ));
        v.push(item("Run File in Python Console", Box::new(crate::lang::py::pyconsole::RunFileInPythonConsole)));
    }
    v
}

/// A Rust file's menu also has the expansions of macros, after Go To, and Paste JSON as Structs, after Paste.
pub fn with_rust_items(mut v: Vec<Entry>, read_only: bool) -> Vec<Entry> {
    let at = v.iter().position(|e| e.label() == Some("Go To")).map_or(v.len(), |i| i + 1);
    let expand = |label: &'static str, action: Box<dyn Action>| Entry::Item(label.into(), action, false);
    v.splice(
        at..at,
        [
            expand("Expand Macro Recursively", Box::new(ExpandMacroRecursively)),
            expand("Expand Macros in File", Box::new(crate::lang::rust::cargoexpand::ExpandMacrosInFile)),
        ],
    );
    let at = v.iter().position(|e| e.label() == Some("Paste")).map_or(v.len(), |i| i + 1);
    v.insert(at, Entry::Item("Paste JSON as Structs".into(), Box::new(PasteJsonAsStructs), read_only));
    v
}

/// A Kotlin file's menu also has the argument fills, JSON to Kotlin Data Class and Generate Missing Actuals after Generate, Replace Deprecated
/// Usages in Refactor after Change Signature, and the TypeScript client and Detekt items at the end.
pub fn with_kotlin_items(mut v: Vec<Entry>, read_only: bool) -> Vec<Entry> {
    let at = v.iter().position(|e| e.label() == Some("Generate\u{2026}")).map_or(v.len(), |i| i + 1);
    let item = |label: &'static str, action: Box<dyn Action>| Entry::Item(label.into(), action, read_only);
    v.splice(
        at..at,
        [
            item("Fill Missing Arguments", Box::new(crate::lang::jvm::kotlin::kotlinfill::FillMissingArguments)),
            item("Fill All Arguments", Box::new(crate::lang::jvm::kotlin::kotlinfill::FillAllArguments)),
            item(
                "JSON to Kotlin Data Class\u{2026}",
                Box::new(crate::lang::jvm::kotlin::jsonkotlin::JsonToKotlinDataClass),
            ),
            Entry::Item(
                "Generate Missing Actuals\u{2026}".into(),
                Box::new(crate::lang::jvm::kotlin::kmpactuals::GenerateMissingActuals),
                false,
            ),
        ],
    );
    if let Some(Entry::Sub(_, items)) = v.iter_mut().find(|e| e.label() == Some("Refactor")) {
        let at =
            items.iter().position(|e| e.label() == Some("Change Signature\u{2026}")).map_or(items.len(), |i| i + 1);
        items.insert(
            at,
            Entry::Item(
                "Replace Deprecated Usages\u{2026}".into(),
                Box::new(crate::lang::jvm::kotlin::kotlin_replace::ReplaceDeprecatedUsages),
                false,
            ),
        );
    }
    v.extend([
        Entry::Sep,
        item("Generate TypeScript Client\u{2026}", Box::new(crate::lang::web::tsclient::GenerateTypeScriptClient)),
        Entry::Item("Run Detekt".into(), Box::new(crate::lang::jvm::kotlin::detekt::RunDetekt), false),
        Entry::Item(
            "Add to Detekt Baseline\u{2026}".into(),
            Box::new(crate::lang::jvm::kotlin::detekt::AddToDetektBaseline),
            false,
        ),
    ]);
    v
}

/// A Go file's menu also has JSON to Go Struct, after Generate.
pub fn with_go_items(mut v: Vec<Entry>, read_only: bool) -> Vec<Entry> {
    let at = v.iter().position(|e| e.label() == Some("Generate\u{2026}")).map_or(v.len(), |i| i + 1);
    v.insert(
        at,
        Entry::Item("JSON to Go Struct\u{2026}".into(), Box::new(crate::lang::go::gojson::JsonToGoStruct), read_only),
    );
    let playground = Box::new(crate::lang::go::goplayground::OpenInGoPlayground);
    v.extend([Entry::Sep, Entry::Item("Open in Go Playground\u{2026}".into(), playground, false)]);
    v
}

/// The menu of an `.http` file also copies the request at the caret as a cURL command, after Paste.
pub fn with_http_items(mut v: Vec<Entry>) -> Vec<Entry> {
    let at = v.iter().position(|e| e.label() == Some("Paste")).map_or(v.len(), |i| i + 1);
    let curl = Entry::Item("Convert to cURL and Copy".into(), Box::new(crate::http::httpclient::ConvertToCurl), false);
    v.insert(at, Entry::Sub("Copy / Paste Special".into(), vec![curl]));
    v
}

/// Markup also has Update Tag with Emmet, after Generate.
pub fn with_markup_items(mut v: Vec<Entry>, read_only: bool) -> Vec<Entry> {
    let at = v.iter().position(|e| e.label() == Some("Generate\u{2026}")).map_or(v.len(), |i| i + 1);
    v.insert(
        at,
        Entry::Item("Update Tag with Emmet\u{2026}".into(), Box::new(crate::edit::actions::UpdateTag), read_only),
    );
    v
}

/// Run '<name>' and Debug '<name>' for what Run Context Configuration runs here, before Split Right.
pub fn with_run_items(mut v: Vec<Entry>, name: &str, debug: bool) -> Vec<Entry> {
    let at = v.iter().position(|e| e.label() == Some("Split Right")).unwrap_or(v.len());
    let items = [
        Some(Entry::Item(format!("Run '{name}'").into(), Box::new(RunContext), false)),
        debug.then(|| Entry::Item(format!("Debug '{name}'").into(), Box::new(DebugContext), false)),
        Some(Entry::Sep),
    ];
    v.splice(at..at, items.into_iter().flatten());
    v
}

/// Items that depend on the kind of file: Go's generate commands, and the `go mod` / `go work` commands.
pub fn file_entries(path: &std::path::Path) -> Vec<Entry> {
    let item = |label: &'static str, action: Box<dyn Action>| Entry::Item(label.into(), action, false);
    match path.extension().and_then(|e| e.to_str()) {
        Some("go") => vec![
            Entry::Sep,
            item("Go Generate File", Box::new(crate::lang::go::golang::GoGenerateFile)),
            item("Go Generate Package", Box::new(crate::lang::go::golang::GoGeneratePackage)),
        ],
        _ => {
            let ops = crate::lang::go::golang::ModOp::for_file(path);
            let mut v: Vec<Entry> = ops.iter().map(|op| item(op.title(), op.action())).collect();
            if !v.is_empty() {
                v.insert(0, Entry::Sep);
            }
            v
        }
    }
}

/// A submenu for each group of external tools, run on the editor's file.
fn tool_entries(tools: &[ide_core::workflow_settings::ExternalTool]) -> Vec<Entry> {
    let groups = crate::exec::exttools::grouped(tools).into_iter().map(|(group, names)| {
        let run = |name: String| {
            Entry::Item(
                name.clone().into(),
                Box::new(crate::exec::exttools::RunExternalTool(name)) as Box<dyn Action>,
                false,
            )
        };
        Entry::Sub(group.into(), names.into_iter().map(run).collect())
    });
    let mut v: Vec<Entry> = groups.collect();
    if !v.is_empty() {
        v.insert(0, Entry::Sep);
    }
    v
}

/// The right-click menu of an editor that is open.
#[derive(Clone, Copy)]
pub enum Menu {
    Gutter(Point<Pixels>, usize),
    Text(Point<Pixels>),
    History(Point<Pixels>),
    Imports(Point<Pixels>),
}

pub mod gutter {
    pub const ANNOTATE: usize = 0;
    pub const BOOKMARK: usize = 1;
    pub const RENAME_BOOKMARK: usize = 2;
    pub const FIELD_WATCHPOINT: usize = 3;
    pub const METHOD_BREAKPOINT: usize = 4;
    pub const COVERING_TESTS: usize = 5;
}

/// `field`: the line declares a Java or Kotlin field, which can be watched.
pub fn gutter_rows(annotating: bool, bookmarked: bool, field: bool) -> Vec<Row> {
    let mut rows =
        vec![Row::item(gutter::ANNOTATE, if annotating { "Close Annotations" } else { "Annotate with Git Blame" })];
    if bookmarked {
        rows.push(Row::item(gutter::RENAME_BOOKMARK, "Rename Bookmark\u{2026}"));
    }
    rows.push(Row::item(gutter::BOOKMARK, if bookmarked { "Delete Bookmark" } else { "Add Bookmark" }).hint("F3"));
    if field {
        rows.extend([Row::Sep, Row::item(gutter::FIELD_WATCHPOINT, "Toggle Field Watchpoint")]);
    }
    rows
}

/// `text` with the key symbols of macOS written as the names of the keys elsewhere: `⇧F6` is `Shift+F6`.
pub fn key_names(text: &str) -> String {
    if cfg!(target_os = "macos") { text.to_owned() } else { spelled(text) }
}

fn spelled(text: &str) -> String {
    const MODIFIERS: [(&str, &str); 3] = [("\u{2303}\u{2318}", "Ctrl+"), ("\u{2325}", "Alt+"), ("\u{21E7}", "Shift+")];
    let mut out = String::new();
    let mut held = [false; 3];
    for c in text.chars() {
        if let Some(i) = MODIFIERS.iter().position(|(symbols, _)| symbols.contains(c)) {
            held[i] = true;
            continue;
        }
        for (held, (_, name)) in held.iter_mut().zip(MODIFIERS) {
            if std::mem::take(held) {
                out.push_str(name);
            }
        }
        match c {
            '\u{21A9}' => out.push_str("Enter"),
            '\u{238B}' => out.push_str("Esc"),
            '\u{232B}' => out.push_str("Backspace"),
            c => out.push(c),
        }
    }
    out
}

/// The system's file manager.
pub const FILE_MANAGER: &str = if cfg!(target_os = "macos") {
    "Finder"
} else if cfg!(windows) {
    "Explorer"
} else {
    "Files"
};

/// What the action that shows a file in the system's file manager is called.
pub const REVEAL: &str = if cfg!(target_os = "macos") {
    "Reveal in Finder"
} else if cfg!(windows) {
    "Show in Explorer"
} else {
    "Show in Files"
};

/// Match the keymap settings on Linux and Windows and the native menu symbols on macOS.
pub fn keystroke_label(key: &Keystroke) -> String {
    if !cfg!(target_os = "macos") {
        return crate::config::settings::keymap::display(&crate::config::settings::keymap::keystroke_to_web(key));
    }
    let m = key.modifiers;
    let mut out = String::new();
    for (on, symbol) in [(m.control, "\u{2303}"), (m.alt, "\u{2325}"), (m.shift, "\u{21E7}"), (m.platform, "\u{2318}")]
    {
        if on {
            out.push_str(symbol);
        }
    }
    out.push_str(match key.key.as_str() {
        "enter" => "\u{21A9}",
        "backspace" => "\u{232B}",
        "delete" => "\u{2326}",
        "escape" => "\u{238B}",
        "tab" => "\u{21E5}",
        "home" => "Home",
        "up" => "\u{2191}",
        "down" => "\u{2193}",
        "left" => "\u{2190}",
        "right" => "\u{2192}",
        "space" => "Space",
        other => return out + &other.to_uppercase(),
    });
    out
}

pub fn shortcut(window: &Window, action: &dyn Action, focus: Option<&FocusHandle>) -> Option<String> {
    let mut bindings = match focus {
        Some(focus) => window.bindings_for_action_in(action, focus),
        None => window.bindings_for_action(action),
    };
    if bindings.is_empty() {
        // Nothing focused: the keys of the workspace still work, as the next key press shows.
        bindings = window.bindings_for_action_in_context(action, KeyContext::parse("Workspace").ok()?);
    }
    let binding = bindings.into_iter().next()?;
    Some(binding.keystrokes().iter().map(|k| keystroke_label(k.inner())).collect::<Vec<_>>().join(" "))
}

/// The keys of `action` wherever it is bound, for a label drawn without a window.
pub fn keys(action: &dyn Action, cx: &App) -> Option<String> {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let mut bindings = keymap.bindings_for_action(action);
    let first = bindings.next()?;
    // Off macOS `cmd` is the Windows/Super key: another binding is the one people use.
    let meta = |b: &KeyBinding| b.keystrokes().iter().any(|k| k.modifiers().platform);
    let binding =
        if cfg!(target_os = "macos") || !meta(first) { first } else { bindings.find(|b| !meta(b)).unwrap_or(first) };
    Some(binding.keystrokes().iter().map(|k| keystroke_label(k.inner())).collect::<Vec<_>>().join(" "))
}

/// A button's tooltip: its name and the keys of `action`.
pub fn tip(label: &str, action: &dyn Action, cx: &App) -> String {
    let label = crate::app::locale::text(label);
    keys(action, cx).map_or_else(|| label.to_string(), |keys| format!("{label} ({keys})"))
}

fn rows(entries: Vec<Entry>, window: &Window, focus: &FocusHandle, actions: &mut Vec<Box<dyn Action>>) -> Vec<Row> {
    entries
        .into_iter()
        .map(|entry| match entry {
            Entry::Item(label, action, disabled) => {
                let hint = shortcut(window, action.as_ref(), Some(focus));
                let row = Row::item(actions.len(), label).when(!disabled);
                actions.push(action);
                match hint {
                    Some(hint) => row.hint(&hint),
                    None => row,
                }
            }
            Entry::Sub(label, inner) => {
                Row::Sub { label: label.to_string(), rows: rows(inner, window, focus, actions) }
            }
            Entry::Sep => Row::Sep,
        })
        .collect()
}

/// The plugins' entries of the editor menu, each running with the focused editor, and their Open In entries.
pub fn plugin_rows(view: &DocView, selection: bool, actions: &mut Vec<Box<dyn Action>>, cx: &App) -> Vec<Row> {
    use crate::plugins::ui;
    if !ui::declares("menus", &view.backend.window, cx) {
        return Vec::new();
    }
    let mut facts = ui::facts(&view.backend, cx);
    facts.extend(ui::editor_facts(&view.path, &view.language, view.read_only, selection));
    let paths = [view.path.clone()];
    let list = ui::menu("editor.context", &facts, &[ui::resource_facts(&paths, false)], &view.backend.window, cx);
    let open_in = ui::menu("openIn", &facts, &[ui::resource_facts(&paths, false)], &view.backend.window, cx);
    let mut rows = Vec::new();
    ui::extend_file_menu(&mut rows, &list, &open_in, actions.len());
    actions.extend(list.iter().map(|e| Box::new(e.action(None, &[])) as Box<dyn Action>));
    let arg = ui::path_arg(&view.path, None);
    actions.extend(open_in.iter().map(|e| Box::new(e.action(Some(arg.clone()), &paths)) as Box<dyn Action>));
    rows
}

pub fn menu_view(view: &DocView, window: &Window, cx: &mut Context<DocView>) -> Option<AnyElement> {
    let me = cx.entity();
    let mut actions: Vec<Box<dyn Action>> = Vec::new();
    let (at, list, prefix) = match view.menu? {
        Menu::Gutter(at, row) => {
            let marked = view.bookmarks.read(cx).lines_in(&view.path).contains(&(row as u32));
            let field = matches!(view.language.as_str(), "java" | "kotlin")
                && crate::lang::jvm::jvmfield::field_at(&view.path, &view.text(cx), row as u32).is_some();
            let mut rows = gutter_rows(view.blame.read(cx).annotate, marked, field);
            if view.language.as_str() == "swift"
                && crate::lang::native::swift::method_at(&view.path, &view.text(cx), row as u32).is_some()
            {
                rows.extend([Row::Sep, Row::item(gutter::METHOD_BREAKPOINT, "Toggle Method Breakpoint")]);
            }
            if crate::exec::coverage::covered_stripe(view, row, cx).is_some() {
                rows.extend([Row::Sep, Row::item(gutter::COVERING_TESTS, "Show Covering Tests")]);
            }
            (at, rows, "gutter-menu")
        }
        Menu::Text(at) => {
            let selection = !view.state.read(cx).selected_range().is_empty();
            let focus = view.state.read(cx).focus_handle(cx);
            let python = view.language == "python";
            let mut list = entries(selection, view.read_only, python);
            if crate::lang::json::jsonpath::is_json(&view.language)
                && let Some(Entry::Sub(_, copies)) = list.iter_mut().find(|e| e.label() == Some("Copy / Paste Special"))
            {
                copies.insert(
                    1,
                    Entry::Item("Copy JSON Pointer".into(), Box::new(crate::edit::actions::CopyJsonPointer), false),
                );
            }
            list.push(Entry::Item(
                "Compare with Clipboard".into(),
                Box::new(crate::edit::actions::CompareWithClipboard),
                !crate::vcs::compare::clipboard_has_text(cx),
            ));
            if view.language == "rust" {
                list = with_rust_items(list, view.read_only);
            }
            if view.language == "kotlin" {
                list = with_kotlin_items(list, view.read_only);
            }
            if view.language == "go" {
                list = with_go_items(list, view.read_only);
            }
            if crate::edit::typing::marktags::is_markup(&view.language) && view.language != "php" {
                list = with_markup_items(list, view.read_only);
            }
            if view.path.extension().is_some_and(|e| e == "http" || e == "rest") {
                list = with_http_items(list);
            }
            if let Some(target) = view.context_target(cx) {
                let debug = crate::edit::paint::decor::native_kotlin(view, &target, cx).is_none_or(|n| n.jvm);
                list = with_run_items(list, &crate::exec::targets::label(&target), debug);
            }
            if window.is_action_available(&crate::debugger::debug::AddInlineWatch, cx) {
                list.extend([
                    Entry::Sep,
                    Entry::Item("Add Inline Watch".into(), Box::new(crate::debugger::debug::AddInlineWatch), false),
                ]);
            }
            let root = view.root.clone();
            if let Some(manifest) = crate::project::installdeps::Manifest::of(&view.path, root.as_deref()) {
                let install = Box::new(crate::project::installdeps::InstallDependencies);
                list.extend([Entry::Sep, Entry::Item(manifest.title().into(), install, false)]);
            }
            list.extend(file_entries(&view.path));
            if view.language == "go" {
                let text = view.text(cx);
                if crate::lang::go::gojet::applies(&text) {
                    let regenerate = Box::new(crate::lang::go::gojet::RegenerateGoJetCode);
                    list.push(Entry::Item(crate::lang::go::gojet::TITLE.into(), regenerate, false));
                }
                if crate::lang::go::gojet::names_tables(&text) {
                    list.push(Entry::Item(
                        crate::lang::go::gojet::SHOW.into(),
                        Box::new(crate::lang::go::gojet::ShowGoJetTable),
                        false,
                    ));
                }
            }
            if view.language == "ruby" {
                list.push(Entry::Sep);
                list.push(Entry::Item(
                    "Execute Selection in IRB Console".into(),
                    Box::new(crate::lang::ruby::irb::ExecuteSelectionInIrbConsole),
                    false,
                ));
            }
            if view.language == "rust" {
                list.push(Entry::Sep);
                list.push(Entry::Item(
                    "Execute Selection in Rust Console".into(),
                    Box::new(crate::lang::rust::evcxr::ExecuteSelectionInRustConsole),
                    false,
                ));
            }
            list.extend(tool_entries(&view.backend.effective().external_tools));
            let mut list = rows(list, window, &focus, &mut actions);
            list.extend(plugin_rows(view, selection, &mut actions, cx));
            (at, list, "editor-menu")
        }
        Menu::Imports(at) => {
            let list =
                crate::code::importpaste::titles(view).into_iter().enumerate().map(|(i, t)| Row::item(i, t)).collect();
            (at, list, "imports-menu")
        }
        Menu::History(at) => {
            let clips = cx.try_global::<crate::edit::actions::ClipHistory>().map(|h| h.0.clone()).unwrap_or_default();
            let list = clips
                .iter()
                .enumerate()
                .map(|(i, c)| Row::data(i, crate::edit::actions::clip_label(&c.text)))
                .collect();
            (at, list, "history-menu")
        }
    };
    let text = matches!(view.menu, Some(Menu::Text(_)));
    let history = matches!(view.menu, Some(Menu::History(_)));
    let imports = matches!(view.menu, Some(Menu::Imports(_)));
    let gutter_row = match view.menu {
        Some(Menu::Gutter(_, row)) => Some(row),
        _ => None,
    };
    let actions = std::rc::Rc::new(actions);
    let (pick, close) = (me.clone(), me);
    Some(
        ctxpop::menu(
            prefix,
            at,
            &list,
            move |id| {
                let (view, actions) = (pick.clone(), actions.clone());
                Box::new(move |_, window, cx| {
                    let handle = view.update(cx, |v, cx| {
                        v.menu = None;
                        if imports {
                            let n = v.pasted.as_ref().map_or(0, |p| p.found.len());
                            let chosen = if id >= n { (0..n).collect() } else { vec![id] };
                            crate::code::importpaste::apply(v, &chosen, cx);
                        }
                        if gutter_row.is_some() && id == gutter::ANNOTATE {
                            v.blame.update(cx, |b, cx| b.toggle_annotate(cx));
                        }
                        let at_row = matches!(
                            id,
                            gutter::BOOKMARK
                                | gutter::RENAME_BOOKMARK
                                | gutter::FIELD_WATCHPOINT
                                | gutter::METHOD_BREAKPOINT
                                | gutter::COVERING_TESTS
                        );
                        if let (Some(row), true) = (gutter_row, at_row) {
                            let state = v.state.clone();
                            state.update(cx, |s, cx| s.set_cursor_position(Position::new(row as u32, 0), window, cx));
                            let action: Box<dyn Action> = match id {
                                gutter::BOOKMARK => Box::new(crate::navigate::bookmarks::ToggleBookmark),
                                gutter::FIELD_WATCHPOINT => Box::new(crate::debugger::debug::ToggleFieldWatchpoint),
                                gutter::COVERING_TESTS => Box::new(crate::exec::coverage::ShowCoveringTests),
                                gutter::METHOD_BREAKPOINT => Box::new(crate::debugger::debug::ToggleMethodBreakpoint),
                                _ => Box::new(crate::navigate::bookmarks::RenameBookmarkAtCaret),
                            };
                            let handle = state.read(cx).focus_handle(cx);
                            window.defer(cx, move |window, cx| {
                                window.focus(&handle, cx);
                                window.dispatch_action(action, cx)
                            });
                        }
                        cx.notify();
                        v.state.read(cx).focus_handle(cx)
                    });
                    if history {
                        let view = view.clone();
                        window.defer(cx, move |window, cx| {
                            window.focus(&handle, cx);
                            view.update(cx, |v, cx| crate::edit::actions::paste_entry(v, id, window, cx));
                        });
                    } else if let Some(action) = text.then(|| actions.get(id).map(|a| a.boxed_clone())).flatten() {
                        window.defer(cx, move |window, cx| {
                            window.focus(&handle, cx);
                            window.dispatch_action(action, cx);
                        });
                    }
                })
            },
            move |_, cx| {
                close.update(cx, |v, cx| {
                    v.menu = None;
                    if imports {
                        v.pasted = None;
                    }
                    cx.notify()
                })
            },
            cx,
        )
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{Entry, entries, keystroke_label};
    use gpui_kit::Keystroke;

    /// A refactoring that is only in the menu could not be searched for or given a shortcut.
    #[test]
    fn every_refactoring_of_the_menu_is_an_action_with_the_same_name() {
        let actions = crate::shell::keymap::keymap_actions();
        let menu = entries(false, false, false).into_iter().find_map(|e| match e {
            Entry::Sub(label, items) if label.as_ref() == "Refactor" => Some(items),
            _ => None,
        });
        for item in menu.unwrap() {
            let Entry::Item(label, action, _) = item else { continue };
            let known = actions.iter().find(|a| a.action.name() == action.name());
            assert_eq!(known.map(|a| a.label), Some(label.as_ref()));
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn shortcuts_follow_the_bound_modifiers() {
        fn label(s: &'static str) -> String {
            keystroke_label(&Keystroke::parse(s).unwrap())
        }
        assert_eq!(label("ctrl-shift-o"), "Ctrl+Shift+O");
        assert_eq!(label("alt-home"), "Alt+Home");
        assert_eq!(label("ctrl-e"), "Ctrl+E");
        assert_eq!(label("cmd-e"), "Super+E");
        assert_eq!(label("f12"), "F12");
    }

    #[test]
    fn key_symbols_are_spelled_out() {
        assert_eq!(super::spelled("\u{21e7}F6"), "Shift+F6");
        assert_eq!(super::spelled("Reformat (\u{21e7}\u{2318}L)"), "Reformat (Ctrl+Shift+L)");
        assert_eq!(super::spelled("Next (\u{21a9}), \u{238b}"), "Next (Enter), Esc");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn shortcuts_are_drawn_as_macos_does() {
        fn label(s: &'static str) -> String {
            keystroke_label(&Keystroke::parse(s).unwrap())
        }
        assert_eq!(label("cmd-shift-8"), "\u{21E7}\u{2318}8");
        assert_eq!(label("alt-enter"), "\u{2325}\u{21A9}");
        assert_eq!(label("f12"), "F12");
        assert_eq!(label("cmd-x"), "\u{2318}X");
        assert_eq!(label("ctrl-alt-up"), "\u{2303}\u{2325}\u{2191}");
    }
}
