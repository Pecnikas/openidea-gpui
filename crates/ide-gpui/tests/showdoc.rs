//! A language server's `window/showDocument` (sourcekit-lsp's Expand Macro) opens the file with the range selected.

mod common;

use common::rig_fake;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn a_shown_document_opens_with_its_range_selected(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"// show: shown.fk\n"), ("shown.fk", b"first\n  value here\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the shown file", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("shown.fk")))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let executor = rig.cx.executor();
    rig.until("the selection", |cx| {
        // The selection waits for the host to hold the text, retrying on a timer.
        executor.advance_clock(std::time::Duration::from_millis(100));
        state.read_with(cx, |s, _| !s.selected_range().is_empty())
    });
    let selected = state.read_with(&rig.cx, |s, _| s.text().slice(s.selected_range()).to_string());
    assert_eq!(selected, "value");
    assert!(!view.read_with(&rig.cx, |v, _| v.read_only), "a file of the project stays editable");
}
