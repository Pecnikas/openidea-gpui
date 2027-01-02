//! Requests wait until the host has the text they are about. The test clock stands still here unless a test moves it:
//! a wait that looks again after a while would never end.

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::edit::editor::{DocView, HostText};
use ide_gpui::edit::snippets::templates::SurroundWith;
use ide_gpui::shell::workspace::CloseTab;

fn open(cx: &mut TestAppContext) -> (Rig, Entity<DocView>) {
    let mut rig = rig_with(cx, &[("a.rs", b"fn main() {\n    one();\n}\n")]);
    rig.trust();
    let file = rig.project().join("a.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab");
    (rig, view)
}

/// Types at the caret, which puts an edit on its way to the host.
fn insert(rig: &mut Rig, view: &Entity<DocView>, text: &str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert(text.to_owned(), window, cx)));
}

#[gpui_kit::test]
fn a_command_runs_as_soon_as_the_host_has_what_was_typed(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    for i in 0..20 {
        // In one step, so that the host cannot have the text yet when the command asks.
        rig.cx.update(|window, cx| {
            state.update(cx, |s, cx| s.insert("// a\n".to_owned(), window, cx));
            window.dispatch_action(Box::new(SurroundWith), cx);
        });
        rig.until("the popup", |cx| cx.debug_bounds("surround-menu-0").is_some());
        rig.cx.simulate_keystrokes("escape");
        rig.cx.run_until_parked();
        assert!(rig.cx.debug_bounds("surround-menu-0").is_none(), "closed again, {i}");
    }
}

#[gpui_kit::test]
fn who_waits_hears_when_the_text_has_arrived_or_is_gone(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    insert(&mut rig, &view, "// a\n");
    let len = view.read_with(&rig.cx, |v, cx| v.text(cx).len());
    let ask = |rig: &mut Rig, text| view.update(&mut rig.cx, |v, _| v.host_has(text));
    let (mut this, mut latest) = (ask(&mut rig, HostText::Of(len)), ask(&mut rig, HostText::Latest));
    rig.until("the text", |_| latest.try_recv() == Ok(Some(true)));
    assert_eq!(this.try_recv(), Ok(Some(true)));

    let mut older = ask(&mut rig, HostText::Of(len + 1));
    assert_eq!(older.try_recv(), Ok(Some(false)), "a text the editor does not have");
}

#[gpui_kit::test]
fn a_wait_ends_when_the_tab_closes(cx: &mut TestAppContext) {
    let (mut rig, view) = open(cx);
    let mut never = view.update(&mut rig.cx, |v, _| v.host_has(HostText::Version(u32::MAX)));
    drop(view);
    rig.cx.run_until_parked();
    assert_eq!(never.try_recv(), Ok(None), "still waiting");
    rig.cx.dispatch_action(CloseTab);
    rig.until("the end of the wait", |_| never.try_recv().is_err());
}
