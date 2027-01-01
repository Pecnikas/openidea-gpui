//! Imports on paste: a pasted unresolved name gets the import fix of the language server, per `editor.autoImport.importsOnPaste`.

use crate::common;

use common::rig_fake;
use gpui_kit::component::input::{Paste, Position};
use gpui_kit::{ClipboardItem, TestAppContext};

fn pasted(cx: &mut TestAppContext, mode: &str) -> (String, bool) {
    pasted_at(cx, mode, b"fn main() {\n    \n}\n", (1, 4), "UnresolvedThing(1)")
}

fn pasted_at(cx: &mut TestAppContext, mode: &str, doc: &[u8], at: (u32, u32), clip: &str) -> (String, bool) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", doc)]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "editor.autoImport.importsOnPaste".into(),
        format!("\"{mode}\""),
    )
    .unwrap();
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_cursor_position(Position::new(at.0, at.1), window, cx);
            s.focus(window, cx);
        });
        cx.write_to_clipboard(ClipboardItem::new_string(clip.into()));
    });
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(Paste);
    for _ in 0..100 {
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    let menu = view.read_with(&rig.cx, |v, _| ide_gpui::code::importpaste::listed(v));
    (text, menu)
}

#[gpui_kit::test]
fn always_adds_the_import_of_a_pasted_unresolved_name(cx: &mut TestAppContext) {
    let (text, _) = pasted(cx, "always");
    assert_eq!(text, "use lib::UnresolvedThing;\nfn main() {\n    UnresolvedThing(1)\n}\n");
}

#[gpui_kit::test]
fn ask_lists_the_import_and_never_leaves_the_text_alone(cx: &mut TestAppContext) {
    let (text, menu) = pasted(cx, "ask");
    assert_eq!(text, "fn main() {\n    UnresolvedThing(1)\n}\n");
    assert!(menu);
}

#[gpui_kit::test]
fn never_leaves_the_text_alone(cx: &mut TestAppContext) {
    let (text, menu) = pasted(cx, "never");
    assert_eq!(text, "fn main() {\n    UnresolvedThing(1)\n}\n");
    assert!(!menu);
}

#[gpui_kit::test]
fn a_paste_at_column_zero_before_indented_text_keeps_its_import(cx: &mut TestAppContext) {
    let (text, menu) = pasted_at(cx, "ask", b"fn main() {\n    x()\n}\n", (1, 0), "UnresolvedThing(1)\n");
    assert_eq!(text, "fn main() {\n    UnresolvedThing(1)\n    x()\n}\n");
    assert!(menu);
}

/// A Python file served by the fake server, with the import popup on and the caret at the end of its unresolved name.
fn on_unresolved(
    cx: &mut TestAppContext,
    code: &str,
) -> (common::Rig, gpui_kit::Entity<ide_gpui::edit::editor::DocView>) {
    let (mut rig, _) = common::rig_fake_with(cx, &[("a.py", code.as_bytes())], common::fake_python);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "editor.autoImport.showImportPopup".into(),
        "true".into(),
    )
    .unwrap();
    let file = rig.project().join("a.py");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            let at = code.find("Unresolved").unwrap();
            s.set_selected_range(at + 3..at + 3, cx);
            s.focus(window, cx);
        })
    });
    let v = view.clone();
    rig.until_clocked("the hint", |cx| v.read_with(cx, |v, _| v.import_hint.text().is_some()));
    (rig, view)
}

#[gpui_kit::test]
fn an_unresolved_python_name_at_the_caret_offers_its_import(cx: &mut TestAppContext) {
    let (mut rig, view) = on_unresolved(cx, "x = 1\ny = UnresolvedThing(x)\n");
    let hint = view.read_with(&rig.cx, |v, _| v.import_hint.text().unwrap().to_string());
    assert_eq!(hint, "shop.UnresolvedThing?");
    rig.cx.simulate_keystrokes("alt-enter");
    let v = view.clone();
    rig.until("the import", |cx| {
        v.read_with(cx, |v, cx| v.text(cx) == "from shop import UnresolvedThing\nx = 1\ny = UnresolvedThing(x)\n")
    });
    assert!(view.read_with(&rig.cx, |v, _| v.import_hint.text().is_none()));
}

#[gpui_kit::test]
fn several_imports_of_a_name_are_listed_with_the_preferred_style_first(cx: &mut TestAppContext) {
    let (mut rig, view) = on_unresolved(cx, "y = UnresolvedTwice()\n");
    let hint = view.read_with(&rig.cx, |v, _| v.import_hint.text().unwrap().to_string());
    assert_eq!(hint, "shop.UnresolvedTwice? (multiple choices\u{2026})");
    rig.cx.simulate_keystrokes("alt-enter");
    rig.cx.run_until_parked();
    let titles = view.read_with(&rig.cx, |v, _| ide_gpui::code::importpaste::titles(v));
    assert_eq!(titles, ["from shop import UnresolvedTwice", "import shop.UnresolvedTwice"]);
    assert!(view.read_with(&rig.cx, |v, _| ide_gpui::code::importpaste::listed(v)));
    // Moving the caret away ends a hint, which does not come back for the same name.
    rig.cx.simulate_keystrokes("escape right");
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.import_hint.text().is_none()));
}
