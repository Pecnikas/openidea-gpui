//! PyCharm's Python inspections in an editor: what is marked, fixed, silenced and configured.

use crate::common;

use common::Rig;
use gpui_kit::component::input::EditorState;
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use ide_gpui::config::settings::{Draft, PageScope};
use ide_gpui::edit::editor::DocView;
use serde_json::json;

fn open(cx: &mut TestAppContext, marked: &str) -> (Rig, Entity<DocView>, Entity<EditorState>) {
    let caret = marked.find('|').expect("a caret");
    let mut rig = common::rig_with(cx, &[("a.py", marked.replacen('|', "", 1).as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.trust();
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.py");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    (rig, view, state)
}

/// Waits until the messages of the Python inspections in the tab are `want`.
fn problems(rig: &mut Rig, view: &Entity<DocView>, want: &[&str]) {
    let (ws, path) = (rig.ws.clone(), view.read_with(&rig.cx, |v, _| v.path.clone()));
    rig.until_clocked(&format!("{want:?}"), |cx| {
        ws.read_with(cx, |w, cx| {
            let all = w.intel().read(cx).diagnostics_for(&path);
            let own = all.iter().filter(|d| d.source.as_deref() == Some("Python"));
            own.map(|d| d.message.as_str()).collect::<Vec<_>>() == want
        })
    });
}

fn titles(state: &Entity<EditorState>, cx: &gpui_kit::VisualTestContext) -> Vec<String> {
    state.read_with(cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect())
}

fn run(rig: &mut Rig, state: &Entity<EditorState>, title: &str) {
    rig.cx.simulate_keystrokes("alt-enter");
    rig.until(title, |cx| titles(state, cx).iter().any(|t| t == title));
    for _ in 0..titles(state, &rig.cx).iter().position(|t| t == title).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

fn text(rig: &Rig, state: &Entity<EditorState>) -> String {
    state.read_with(&rig.cx, |s, _| s.text().to_string())
}

fn configure(rig: &mut Rig, overrides: serde_json::Value) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let draft = rig.cx.update(|_, cx| cx.new(|_| Draft::new(backend)));
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        draft.update(cx, |d, cx| d.set("inspections.default", overrides, PageScope::Global, cx));
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get() == Some(true));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_problem_is_marked_and_its_fix_clears_it(cx: &mut TestAppContext) {
    let (mut rig, view, state) = open(cx, "def f(x):\n    if x |== None:\n        pass\n");
    problems(&mut rig, &view, &["Comparison with None performed with equality operators"]);
    run(&mut rig, &state, "Replace equality");
    assert_eq!(text(&rig, &state), "def f(x):\n    if x is None:\n        pass\n");
    problems(&mut rig, &view, &[]);
}

#[gpui_kit::test]
fn a_problem_is_silenced_by_a_comment(cx: &mut TestAppContext) {
    let (mut rig, view, state) = open(cx, "x = 1 |/ 0\n");
    problems(&mut rig, &view, &["Division by zero"]);
    run(&mut rig, &state, "Suppress for statement");
    assert!(text(&rig, &state).starts_with("# noinspection "), "{}", text(&rig, &state));
    problems(&mut rig, &view, &[]);
}

#[gpui_kit::test]
fn the_profile_turns_inspections_and_their_options_on_and_off(cx: &mut TestAppContext) {
    let (mut rig, view, _) = open(cx, "|def f(a):\n    a = a + 1\n    return (a, 1)\n");
    problems(&mut rig, &view, &["Remove redundant parentheses"]);
    configure(
        &mut rig,
        json!({
            "builtin:python-augment-assignment": { "enabled": true },
            "builtin:python-redundant-parentheses": { "options": { "myIgnoreTupleInReturn": true } },
        }),
    );
    problems(&mut rig, &view, &["Assignment can be replaced with an augmented assignment"]);
}

#[gpui_kit::test]
fn renaming_starts_from_a_shadowing_name(cx: &mut TestAppContext) {
    let (mut rig, view, state) = open(cx, "def f(li|st):\n    return list\n");
    problems(&mut rig, &view, &["Shadows built-in name 'list'"]);
    rig.cx.simulate_keystrokes("alt-enter");
    rig.until("the action", |cx| titles(&state, cx).iter().any(|t| t == "Rename element"));
}
