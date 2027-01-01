//! Settings › Files: "Strip trailing spaces on save" and "Ensure every saved file ends with a line break", in the editor.

use crate::common;

use common::{Rig, UNDO, rig_fake_with, rig_prepared, rig_with};
use gpui_kit::{App, Entity, TestAppContext};
use ide_gpui::edit::editor::{DocEvent, DocView};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

type View = Entity<DocView>;

fn open(rig: &mut Rig, name: &str) -> View {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(name)))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    view
}

fn select(rig: &mut Rig, view: &View, range: std::ops::Range<usize>) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selections(&[(range, false)], cx)));
}

/// Types `what` before the byte `at`, then leaves the caret at `caret`.
fn edit(rig: &mut Rig, view: &View, at: usize, what: &str, caret: usize) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.edit_atomic(&[(at..at, what.to_owned())], &[(caret..caret, false)], window, cx);
    });
    rig.cx.run_until_parked();
}

fn caret(rig: &Rig, view: &View) -> std::ops::Range<usize> {
    view.read_with(&rig.cx, |v, cx| v.state.read(cx).selections()[0].0.clone())
}

fn text(rig: &Rig, view: &View) -> String {
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

fn disk(rig: &Rig, name: &str) -> String {
    String::from_utf8(std::fs::read(rig.project().join(name)).unwrap()).unwrap()
}

/// Starts a save of `views` and waits until each of them has been written. That a document is not unsaved does not show
/// the end: a save of a file without changes can still clean it, and it is unsaved while it does.
fn saved(rig: &mut Rig, views: &[View], start: impl FnOnce(&mut App)) {
    let ended = Rc::new(RefCell::new(Vec::new()));
    let _events: Vec<_> = views
        .iter()
        .map(|view| {
            let ended = ended.clone();
            rig.cx.update(|_, cx| {
                cx.subscribe(view, move |view, event: &DocEvent, _| match event {
                    DocEvent::Saved => ended.borrow_mut().push(view.entity_id()),
                    DocEvent::SaveFailed(why) => panic!("not saved: {why}"),
                    DocEvent::SaveRefused => panic!("not saved: the file changed on disk"),
                    _ => {}
                })
            })
        })
        .collect();
    rig.cx.update(|_, cx| start(cx));
    rig.until("the end of the save", |_| views.iter().all(|v| ended.borrow().contains(&v.entity_id())));
    rig.settle(Duration::from_millis(200));
    for view in views {
        assert!(!view.read_with(&rig.cx, |v, _| v.is_dirty()), "nothing is unsaved again after the save");
    }
}

fn save(rig: &mut Rig, view: &View) {
    saved(rig, std::slice::from_ref(view), |cx| view.update(cx, |v, cx| v.save(cx)));
}

fn autosave(rig: &mut Rig, view: &View) {
    saved(rig, std::slice::from_ref(view), |cx| view.update(cx, |v, cx| v.autosave(cx)));
}

fn with_project_file(cx: &mut TestAppContext, files: &[(&str, &[u8])], name: &'static str, body: &'static str) -> Rig {
    rig_prepared(cx, files, false, move |project| {
        let file = project.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    })
}

#[gpui_kit::test]
fn a_save_cleans_the_changed_lines_and_no_others(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"old  \nsame\t\nend  ")]);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, 6, "new  \nnext \t\n", 0);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "old  \nnew\nnext\nsame\t\nend  \n");
    assert_eq!(text(&rig, &view), disk(&rig, "a.txt"));
    assert_eq!(caret(&rig, &view), 0..0);
    // What the first save left alone is left alone by the next one too.
    edit(&mut rig, &view, 0, "x", 1);
    select(&mut rig, &view, 10..10);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "xold\nnew\nnext\nsame\t\nend  \n");
}

#[gpui_kit::test]
fn a_save_with_nothing_to_clean_leaves_the_file_and_its_history_as_they_are(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"old  \nsame"), ("empty.txt", b"")]);
    let view = open(&mut rig, "a.txt");
    // Save on a file without changes does not add the line break.
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "old  \nsame");
    let edits = view.read_with(&rig.cx, |v, _| v.edit_count());
    assert_eq!(edits, 0);

    let view = open(&mut rig, "empty.txt");
    edit(&mut rig, &view, 0, "x", 1);
    select(&mut rig, &view, 0..1);
    rig.cx.simulate_keystrokes("backspace");
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "empty.txt"), "");
}

#[gpui_kit::test]
fn an_automatic_save_does_not_disturb_typing(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo")]);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, 3, "  ", 0);
    select(&mut rig, &view, 9..9);
    rig.cx.simulate_input(" and  ");
    autosave(&mut rig, &view);
    assert_eq!(text(&rig, &view), "one\ntwo and  \n", "the line being typed keeps its spaces");
    assert_eq!(disk(&rig, "a.txt"), "one\ntwo and  \n");
    assert_eq!(caret(&rig, &view), 13..13);
    rig.cx.simulate_input("on");
    assert_eq!(text(&rig, &view), "one\ntwo and  on\n");

    // The spaces left behind go with the next save, once the caret is elsewhere.
    edit(&mut rig, &view, 15, "  ", 17);
    autosave(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "one\ntwo and  on  \n");
    select(&mut rig, &view, 0..2);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "one\ntwo and  on\n", "also when nothing is unsaved");
    assert_eq!(caret(&rig, &view), 0..2, "the selection does not move");
}

#[gpui_kit::test]
fn one_undo_takes_back_the_edit_and_what_the_save_cleaned(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\n")]);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, 4, "new  \n", 0);
    autosave(&mut rig, &view);
    assert_eq!(text(&rig, &view), "one\nnew\ntwo\n");
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.cx.simulate_keystrokes(UNDO);
    assert_eq!(text(&rig, &view), "one\ntwo\n");

    // After an undo an automatic save changes nothing: Redo would be lost.
    edit(&mut rig, &view, 4, "a  \n", 0);
    edit(&mut rig, &view, 0, "b", 1);
    rig.cx.simulate_keystrokes(UNDO);
    autosave(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "one\na  \ntwo\n");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    assert!(state.read_with(&rig.cx, |s, _| s.can_redo()));
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "one\na  \ntwo\n", "the text is saved already");
}

#[gpui_kit::test]
fn the_settings_turn_the_cleaning_off(cx: &mut TestAppContext) {
    let off = "[files]\ntrimTrailingWhitespace = false\nensureFinalNewline = false\n";
    let mut rig = with_project_file(cx, &[("a.txt", b"one")], ".openidea/settings.toml", off);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, 3, "  \ntwo", 0);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "one  \ntwo");
}

#[gpui_kit::test]
fn editorconfig_wins_and_is_read_when_the_file_is_saved(cx: &mut TestAppContext) {
    let off = "root = true\n[*]\ntrim_trailing_whitespace = false\ninsert_final_newline = false\n";
    let mut rig = with_project_file(cx, &[("a.txt", b"one")], ".editorconfig", off);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, 3, "  \ntwo", 0);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "one  \ntwo");

    std::fs::write(rig.project().join(".editorconfig"), off.replace("false", "true")).unwrap();
    edit(&mut rig, &view, 6, "x", 0);
    select(&mut rig, &view, 6..6);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "one\nxtwo\n");
}

#[gpui_kit::test]
fn editorconfig_turns_on_what_the_settings_turn_off(cx: &mut TestAppContext) {
    let mut rig = rig_prepared(cx, &[("a.txt", b"one")], false, |project| {
        let on = "root = true\n[*]\ntrim_trailing_whitespace = true\ninsert_final_newline = true\n";
        std::fs::write(project.join(".editorconfig"), on).unwrap();
        std::fs::create_dir_all(project.join(".openidea")).unwrap();
        let off = "[files]\ntrimTrailingWhitespace = false\nensureFinalNewline = false\n";
        std::fs::write(project.join(".openidea/settings.toml"), off).unwrap();
    });
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, 3, "  \ntwo", 6);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "one\ntwo\n");
}

#[gpui_kit::test]
fn line_endings_hard_breaks_and_strings_survive(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one  \r\ntwo"), ("a.md", b"x\n"), ("a.py", b"x = 1\n")]);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, 6, "new  \n", 0);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "one  \r\nnew\r\ntwo\r\n");

    let view = open(&mut rig, "a.md");
    edit(&mut rig, &view, 0, "a  \nb \n", 7);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.md"), "a  \nb\nx\n");

    let view = open(&mut rig, "a.py");
    edit(&mut rig, &view, 0, "s = \"\"\"a  \nb\"\"\"  \n", 0);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.py"), "s = \"\"\"a  \nb\"\"\"\nx = 1\n");
}

#[gpui_kit::test]
fn text_that_came_from_the_file_is_not_the_users(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\n")]);
    let view = open(&mut rig, "a.txt");
    // Another program writes the file: the editor takes it over.
    std::fs::write(rig.project().join("a.txt"), "one\npulled  \n").unwrap();
    let v = view.clone();
    rig.until("the new text", |cx| v.read_with(cx, |v, cx| v.text(cx)) == "one\npulled  \n");
    edit(&mut rig, &view, 0, "mine  \n", 7);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "a.txt"), "mine\none\npulled  \n");
}

#[gpui_kit::test]
fn read_only_and_binary_files_are_left_alone(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one"), ("b.txt", b"two")]);
    let view = open(&mut rig, "a.txt");
    edit(&mut rig, &view, 3, "  \nx", 0);
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.set_read_only(true, cx)));
    save(&mut rig, &view);
    assert_eq!(text(&rig, &view), "one  \nx");

    let view = open(&mut rig, "b.txt");
    edit(&mut rig, &view, 3, "\0  \nx", 0);
    save(&mut rig, &view);
    assert_eq!(disk(&rig, "b.txt"), "two\0  \nx");
}

/// Shows the file of `first` in a second view and returns that one.
fn split(rig: &mut Rig, first: &View) -> View {
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.cx.simulate_keystrokes("cmd-\\");
    let e = editors.clone();
    rig.until("the second view", |cx| {
        e.read_with(cx, |e, _| {
            let shown = e.shown();
            shown.len() == 2 && shown[0] != shown[1]
        })
    });
    editors.read_with(&rig.cx, |e, _| e.shown().into_iter().find(|v| v != first).unwrap())
}

#[gpui_kit::test]
fn the_caret_of_the_other_view_of_the_file_stays_too(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\nthree")]);
    let first = open(&mut rig, "a.txt");
    let second = split(&mut rig, &first);
    edit(&mut rig, &first, 3, "  \nnew  ", 12);
    let s = second.clone();
    rig.until("the text in the second view", |cx| s.read_with(cx, |v, cx| v.text(cx)).starts_with("one  \nnew  \n"));
    select(&mut rig, &second, 11..11);
    save(&mut rig, &first);
    assert_eq!(disk(&rig, "a.txt"), "one\nnew  \ntwo\nthree\n", "somebody is typing in the second view");
    assert_eq!(caret(&rig, &second), 9..9);
}

#[gpui_kit::test]
fn the_added_line_break_leaves_the_caret_of_the_other_view_on_its_line(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one")]);
    let first = open(&mut rig, "a.txt");
    let second = split(&mut rig, &first);
    edit(&mut rig, &first, 0, "x", 0);
    let s = second.clone();
    rig.until("the text in the second view", |cx| s.read_with(cx, |v, cx| v.text(cx)) == "xone");
    select(&mut rig, &second, 4..4);
    save(&mut rig, &first);
    assert_eq!(disk(&rig, "a.txt"), "xone\n");
    assert_eq!(text(&rig, &second), "xone\n");
    assert_eq!(caret(&rig, &second), 4..4);
}

#[gpui_kit::test]
fn save_all_cleans_every_unsaved_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one"), ("b.txt", b"two")]);
    // Both are open before the first edit: leaving a tab saves it.
    let views = ["a.txt", "b.txt"].map(|name| open(&mut rig, name));
    for view in &views {
        edit(&mut rig, view, 3, "  \nx", 6);
        assert!(view.read_with(&rig.cx, |v, _| v.is_dirty()));
    }
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    saved(&mut rig, &views, |cx| editors.update(cx, |e, cx| e.save_all(cx)));
    assert_eq!(disk(&rig, "a.txt"), "one\nx\n");
    assert_eq!(disk(&rig, "b.txt"), "two\nx\n");
}

/// The formatter runs first and the cleaning last, so the spaces the formatter wrote do not reach the file.
#[gpui_kit::test]
fn the_cleaning_comes_after_the_formatter(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake_with(cx, &[("a.fk", b"one\n")], |project| {
        std::fs::create_dir_all(project.join(".openidea")).unwrap();
        std::fs::write(project.join(".openidea/settings.toml"), "[editor]\nformatOnSave = true\n").unwrap();
        let language = project.parent().unwrap().join("config/languages/fake.toml");
        let server = std::fs::read_to_string(&language).unwrap();
        std::fs::write(&language, server.replace("FAKE_LS_LOG", "FAKE_LS_FORMAT = \"LET  \", FAKE_LS_LOG")).unwrap();
    });
    let view = open(&mut rig, "a.fk");
    let r = rig.dir.path().join("fake_ls.log");
    rig.until("the server", |_| common::asked_in(&r, "textDocument/didOpen") == 1);
    edit(&mut rig, &view, 3, "\ntwo", 7);
    save(&mut rig, &view);
    assert_eq!(rig.asked("textDocument/formatting"), 1);
    assert_eq!(disk(&rig, "a.fk"), "LET\ntwo\n");
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.cx.simulate_keystrokes(UNDO);
    assert_eq!(text(&rig, &view), "one\ntwo\n", "the formatting and the cleaning are one step");
}
