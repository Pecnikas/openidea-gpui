//! Imports on paste with the real gopls (needs `go` and gopls on the machine, so it runs on request):
//! `cargo test -p ide-gpui --test lang importpaste_gopls:: -- --ignored --nocapture`.

use crate::common;

use common::rig_prepared;
use gpui_kit::component::input::{Paste, Position};
use gpui_kit::{ClipboardItem, TestAppContext};
use std::time::{Duration, Instant};

const SRC: &str = "package main\n\nfunc main() {\n\t\n\tprintln(1)\n}\n";

fn paste_into_go(cx: &mut TestAppContext, at: (u32, u32), linewise: bool) -> (String, Duration) {
    let mut rig = rig_prepared(cx, &[("go.mod", b"module m\n\ngo 1.21\n"), ("main.go", SRC.as_bytes())], false, |_| {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let tools = std::path::PathBuf::from("/private/tmp/gpui-check/data/tools/gopls/bin");
        let all = std::env::join_paths(std::iter::once(tools).chain(std::env::split_paths(&path))).unwrap();
        // SAFETY: set before the project opens, by the only test of this binary running at a time.
        unsafe { std::env::set_var("PATH", all) };
    });
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "editor.autoImport.importsOnPaste".into(),
        "\"always\"".into(),
    )
    .unwrap();
    let file = rig.project().join("main.go");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    std::thread::sleep(Duration::from_secs(4));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_cursor_position(Position::new(at.0, at.1), window, cx);
            s.focus(window, cx);
        });
        let text = "s := strings.ToUpper(\"x\")\n_ = s\n";
        if linewise {
            cx.default_global::<ide_gpui::edit::actions::ClipHistory>().record(text.into(), true);
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text.into()));
    });
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(Paste);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(25) {
        rig.cx.executor().advance_clock(Duration::from_millis(50));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(50));
        if view.read_with(&rig.cx, |v, cx| v.text(cx)).contains("import") {
            break;
        }
    }
    (view.read_with(&rig.cx, |v, cx| v.text(cx)), start.elapsed())
}

#[gpui_kit::test]
#[ignore = "needs gopls"]
fn gopls_adds_the_import_for_a_paste_at_column_zero_before_indented_text(cx: &mut TestAppContext) {
    let (text, took) = paste_into_go(cx, (4, 0), false);
    eprintln!("after {took:?}:\n{text}");
    assert!(text.contains("import \"strings\""), "{text}");
}

#[gpui_kit::test]
#[ignore = "needs gopls"]
fn gopls_adds_the_import_for_a_paste_on_a_blank_indented_line(cx: &mut TestAppContext) {
    let (text, took) = paste_into_go(cx, (3, 1), false);
    eprintln!("after {took:?}:\n{text}");
    assert!(text.contains("import \"strings\""), "{text}");
}

#[gpui_kit::test]
#[ignore = "needs gopls"]
fn gopls_adds_the_import_for_a_copied_line_pasted_at_column_zero_before_indented_text(cx: &mut TestAppContext) {
    let (text, took) = paste_into_go(cx, (4, 0), true);
    eprintln!("after {took:?}:\n{text}");
    assert!(text.contains("import \"strings\""), "{text}");
    assert!(text.contains("\n\ts := strings.ToUpper"), "{text}");
}
