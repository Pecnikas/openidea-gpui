//! Rename in place through real keys against the fake language server.

use crate::common;

use common::{Rig, rig_fake};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::edit::editor::DocView;

fn view(rig: &Rig) -> Entity<DocView> {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

fn text(rig: &Rig) -> String {
    view(rig).read_with(&rig.cx, |v, cx| v.text(cx))
}

fn open(rig: &mut Rig, body_len: usize) {
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().canonicalize().unwrap().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let v = view(rig);
    rig.until("synced", |cx| v.read_with(cx, |v, cx| v.text(cx).len() == body_len));
    rig.cx.run_until_parked();
}

fn session(rig: &Rig) -> bool {
    view(rig).read_with(&rig.cx, |v, _| v.rename_active())
}

fn start(rig: &mut Rig) {
    start_at(rig, 5);
}

fn start_at(rig: &mut Rig, at: usize) {
    let state = view(rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(at..at, cx)));
    rig.cx.simulate_keystrokes("shift-f6");
    for _ in 0..50 {
        if session(rig) {
            break;
        }
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(session(rig), "the session started");
}

const BODY: &[u8] = b"let foo = 1;\nuse(foo);\n";

#[gpui_kit::test]
fn typing_the_name_changes_its_occurrences_and_escape_restores_it(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", BODY)]);
    open(&mut rig, BODY.len());
    start(&mut rig);
    rig.cx.simulate_input("bar");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "let bar = 1;\nuse(bar);\n");
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "let foo = 1;\nuse(foo);\n");
    assert!(!session(&rig));
}

#[gpui_kit::test]
fn select_all_takes_the_name_and_not_the_file(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", BODY)]);
    open(&mut rig, BODY.len());
    start(&mut rig);
    rig.cx.simulate_keystrokes("right");
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    rig.cx.run_until_parked();
    assert!(session(&rig), "the rename goes on");
    rig.cx.simulate_input("bar");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "let bar = 1;\nuse(bar);\n");
}

#[gpui_kit::test]
fn enter_renames_through_the_server_from_the_original_text(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", BODY)]);
    open(&mut rig, BODY.len());
    start(&mut rig);
    rig.cx.simulate_input("bar");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");
    let v = view(&rig);
    for _ in 0..100 {
        if v.read_with(&rig.cx, |v, cx| v.text(cx)) == "let bar = 1;\nuse(bar);\n" && !session(&rig) {
            break;
        }
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(text(&rig), "let bar = 1;\nuse(bar);\n");
    assert!(!session(&rig));
}

fn settle(rig: &mut Rig, want: &str) {
    let v = view(rig);
    for _ in 0..100 {
        if v.read_with(&rig.cx, |v, cx| v.text(cx)) == want && !session(rig) {
            break;
        }
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[gpui_kit::test]
fn typing_in_the_last_occurrence_keeps_the_session(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", BODY)]);
    open(&mut rig, BODY.len());
    start_at(&mut rig, 18);
    rig.cx.simulate_input("b");
    for _ in 0..3 {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
    }
    assert_eq!(text(&rig), "let b = 1;\nuse(b);\n");
    assert!(session(&rig), "the caret is still in the name");
}

#[gpui_kit::test]
fn leaving_the_name_renames_the_name_not_the_word_under_the_caret(cx: &mut TestAppContext) {
    let body: &[u8] = b"let foo = 1;\notherword(foo);\n";
    let (mut rig, _) = rig_fake(cx, &[("a.fk", body)]);
    open(&mut rig, body.len());
    start(&mut rig);
    rig.cx.simulate_input("bar");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("down");
    settle(&mut rig, "let bar = 1;\notherword(bar);\n");
    assert_eq!(text(&rig), "let bar = 1;\notherword(bar);\n");
}

#[gpui_kit::test]
fn an_edit_outside_the_name_ends_the_session_and_undo_stays_consistent(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", BODY)]);
    open(&mut rig, BODY.len());
    let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(BODY.len()..BODY.len(), cx)));
    rig.cx.simulate_input("q");
    start_at(&mut rig, 5);
    rig.cx.simulate_input("bar");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-d");
    settle(&mut rig, "");
    for _ in 0..3 {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
    }
    assert!(!session(&rig));
    let after = text(&rig);
    assert!(after.contains("use(foo)"), "the old name is back, no project rename: {after:?}");
    rig.cx.simulate_keystrokes("cmd-z");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), after, "undo does not replay a step at stale offsets");
}

#[gpui_kit::test]
fn vim_normal_mode_leaves_the_keys_of_a_rename_to_the_editor(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", BODY)]);
    open(&mut rig, BODY.len());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_vim(cx)));
    start(&mut rig);
    rig.cx.simulate_keystrokes("b a r");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "let bar = 1;\nuse(bar);\n");
}

/// A rename the server could not do as a whole: nothing changes before it is confirmed, and then the checked rows do.
#[gpui_kit::test]
fn a_rename_to_review_changes_what_is_checked(cx: &mut TestAppContext) {
    use ide_core::{FileEdit, Pos, Range, TextEdit, WorkspaceEdit};
    let (mut rig, _) = rig_fake(cx, &[("a.fk", BODY)]);
    open(&mut rig, BODY.len());
    let v = view(&rig);
    let (path, root) = (v.read_with(&rig.cx, |v, _| v.path.clone()), rig.project().canonicalize().unwrap());
    let change = |line, from| TextEdit {
        range: Range::new(Pos::new(line, from), Pos::new(line, from + 3)),
        new_text: "bar".into(),
    };
    let show = |rig: &mut Rig| {
        let edits = vec![change(0, 4), change(1, 4)];
        let files = vec![FileEdit::Edit { path: path.clone().into(), edits, version: None }];
        let edit = WorkspaceEdit { files, ..Default::default() };
        let review = ide_gpui::code::refactor::renamepreview::Review::new(edit, true, &root, |p| {
            std::fs::read_to_string(p).ok()
        });
        let v = v.clone();
        rig.cx.update(|window, cx| ide_gpui::code::refactor::renamepreview::open(v, "bar", review, window, cx));
        rig.until("the preview", |cx| cx.debug_bounds("edit-preview").is_some());
    };
    show(&mut rig);
    assert!(rig.cx.debug_bounds("edit-preview-check-1").is_some());
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "let foo = 1;\nuse(foo);\n", "Escape renames nothing");
    show(&mut rig);
    rig.cx.simulate_keystrokes("down space enter");
    rig.settle(std::time::Duration::from_millis(200));
    assert_eq!(text(&rig), "let foo = 1;\nuse(foo);\n", "Enter does not confirm a list that may be incomplete");
    let apply = rig.cx.debug_bounds("edit-preview-apply").expect("the button").center();
    rig.cx.simulate_click(apply, Default::default());
    let v = view(&rig);
    rig.until("the checked change", |cx| v.read_with(cx, |v, cx| v.text(cx)) == "let bar = 1;\nuse(foo);\n");
    rig.until("the closed preview", |cx| cx.debug_bounds("edit-preview").is_none());
}
