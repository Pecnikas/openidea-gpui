//! The Settings pages act on the live IDE after Apply: the soft wrap and font options reach open
//! editors.

mod common;

use gpui_kit::{AppContext as _, Entity, TestAppContext};
use ide_gpui::settings::{Draft, PageScope};
use serde_json::{Value as Json, json};

fn open(rig: &mut common::Rig, name: &str) -> Entity<ide_gpui::editor::DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let (ws, path) = (rig.ws.clone(), rig.project().join(name));
    let is_it = move |w: &ide_gpui::workspace::Workspace, cx: &gpui_kit::App| {
        w.active_editor(cx).is_some_and(|v| v.read(cx).path == path)
    };
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| is_it(w, cx)));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn draft(rig: &mut common::Rig) -> Entity<Draft> {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| cx.new(|_| Draft::new(backend)))
}

/// Sets `edits` in the user settings and applies them; waits for the write.
fn apply(rig: &mut common::Rig, edits: &[(&str, Json)]) {
    apply_in(rig, PageScope::Global, edits)
}

fn apply_in(rig: &mut common::Rig, scope: PageScope, edits: &[(&str, Json)]) {
    let draft = draft(rig);
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            if scope != PageScope::Global {
                d.set_scope(ide_workspace::SettingsScope::Project, cx);
            }
            for (key, value) in edits {
                d.set(key, value.clone(), scope, cx);
            }
        })
    });
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true), "{:?}", rig.cx.update(|_, cx| draft.read(cx).error().map(str::to_owned)));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn soft_wrap_and_the_editor_font_reach_open_editors(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let wraps = |rig: &mut common::Rig| rig.cx.update(|_, cx| ide_gpui::viewopts::shown(&state, cx)[0]);
    assert!(wraps(&mut rig));
    apply(&mut rig, &[("editor.softWrap", json!(false))]);
    rig.until("no soft wrap", |cx| !cx.update(|_, cx| ide_gpui::viewopts::shown(&state, cx)[0]));

    apply(&mut rig, &[("editor.fontFamily", json!("DejaVu Sans Mono")), ("editor.fontSize", json!(17.0))]);
    rig.until("the code font", |_| {
        let (family, size) = ide_gpui::theme::code_font();
        family.as_ref() == "DejaVu Sans Mono" && size == 17.0
    });
    let text = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
    assert!(text.contains("fontSize = 17"), "{text}");
}

#[gpui_kit::test]
fn the_parameter_info_delay_is_read_when_the_popup_is_due(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    apply(&mut rig, &[("editor.completion.parameterInfoDelay", json!(250))]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let settings = ide_host::ops::project::settings_get(&backend.host, &backend.window);
    assert_eq!(settings.editor.completion.parameter_info_delay, 250);
}
