//! A refactoring over several files is one undo step.

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_core::{FileEdit, Pos, Range, TextEdit, WorkspaceEdit};
use ide_gpui::edit::editor::DocView;
use ide_host::ops;

fn files(list: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static [u8])> {
    list.iter().map(|(n, t)| (*n, t.as_bytes())).collect()
}

fn open(rig: &mut Rig, name: &str, tabs: usize) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == tabs));
    rig.cx.run_until_parked();
}

fn views(rig: &Rig) -> Vec<Entity<DocView>> {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().to_vec())
}

fn texts(rig: &Rig) -> Vec<String> {
    views(rig).iter().map(|v| v.read_with(&rig.cx, |v, cx| v.text(cx))).collect()
}

fn wait_for(rig: &mut Rig, what: &str, want: [&str; 2]) {
    let list = views(rig);
    rig.until(what, |cx| list.iter().zip(want).all(|(v, w)| v.read_with(cx, |v, cx| v.text(cx) == w)));
}

fn edit(path: std::path::PathBuf, at: Vec<(u32, u32)>) -> FileEdit {
    let edits = at
        .into_iter()
        .map(|(l, c)| TextEdit { range: Range::new(Pos::new(l, c), Pos::new(l, c + 5)), new_text: "world".into() })
        .collect();
    FileEdit::Edit { path: path.into(), edits, version: None }
}

fn refactor_two(rig: &mut Rig) {
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    open(rig, "a.txt", 1);
    open(rig, "b.txt", 2);
    let p = rig.project();
    let workspace_edit = WorkspaceEdit {
        files: vec![edit(p.join("a.txt"), vec![(0, 0), (1, 0)]), edit(p.join("b.txt"), vec![(0, 0)])],
        preconditions: Vec::new(),
    };
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| {
        backend.call(cx, move |host, w| async move { ops::lsp::apply_workspace_edit(&host, &w, workspace_edit).await })
    });
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(task.await)).detach());
    wait_for(rig, "the refactoring", ["world\nworld\n", "world\n"]);
    let list = views(rig);
    rig.until("the host to announce it", |cx| list.iter().all(|v| v.read_with(cx, |v, _| v.refactoring())));
}

#[gpui_kit::test]
fn typing_after_a_refactoring_makes_undo_an_ordinary_one(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\nhello\n"), ("b.txt", "hello\n")]));
    refactor_two(&mut rig);
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "x backspace cmd-z" } else { "x backspace ctrl-z" });
    rig.cx.run_until_parked();
    assert_eq!(texts(&rig), ["world\nworld\n", "xworld\n"]);
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(texts(&rig), ["world\nworld\n", "world\n"]);
}

#[gpui_kit::test]
fn undo_after_a_refactoring_reverts_every_file_in_one_step(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\nhello\n"), ("b.txt", "hello\n"), ("c.txt", "hello\n")]));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    open(&mut rig, "a.txt", 1);
    open(&mut rig, "b.txt", 2);
    let p = rig.project();
    let workspace_edit = WorkspaceEdit {
        files: vec![
            edit(p.join("a.txt"), vec![(0, 0), (1, 0)]),
            edit(p.join("b.txt"), vec![(0, 0)]),
            edit(p.join("c.txt"), vec![(0, 0)]),
        ],
        preconditions: Vec::new(),
    };
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| {
        backend.call(cx, move |host, w| async move { ops::lsp::apply_workspace_edit(&host, &w, workspace_edit).await })
    });
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(task.await)).detach());
    wait_for(&mut rig, "the refactoring", ["world\nworld\n", "world\n"]);
    let list = views(&rig);
    rig.until("the host to announce it", |cx| list.iter().all(|v| v.read_with(cx, |v, _| v.refactoring())));

    rig.cx.simulate_keystrokes(common::UNDO);
    wait_for(&mut rig, "the undo", ["hello\nhello\n", "hello\n"]);
    assert_eq!(std::fs::read_to_string(p.join("c.txt")).unwrap(), "hello\n");

    rig.until("the host to finish", |cx| list.iter().all(|v| v.read_with(cx, |v, _| !v.refactoring())));
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-shift-z" } else { "ctrl-y" });
    wait_for(&mut rig, "the redo", ["world\nworld\n", "world\n"]);
    assert_eq!(std::fs::read_to_string(p.join("c.txt")).unwrap(), "world\n");
    assert_eq!(texts(&rig).len(), 2);
}

#[gpui_kit::test]
fn a_refused_host_undo_gives_cmd_z_back_to_the_editor(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\nhello\n"), ("b.txt", "hello\n")]));
    refactor_two(&mut rig);
    rig.cx.simulate_keystrokes("x");
    rig.cx.run_until_parked();
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|_, cx| editors.update(cx, |e, cx| e.activate(0, cx)));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let a = views(&rig)[0].clone();
    assert!(a.read_with(&rig.cx, |v, _| v.refactoring()));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the refusal", |cx| a.read_with(cx, |v, _| !v.refactoring()));
    assert_eq!(texts(&rig), ["world\nworld\n", "xworld\n"]);
}

fn run_edit(rig: &mut Rig, edit: WorkspaceEdit) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let task = rig.cx.update(|_, cx| {
        backend.call(cx, move |host, w| async move { ops::lsp::apply_workspace_edit(&host, &w, edit).await })
    });
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(task.await)).detach());
}

fn nothing(path: std::path::PathBuf) -> FileEdit {
    let at = TextEdit { range: Range::new(Pos::new(0, 0), Pos::new(0, 0)), new_text: String::new() };
    FileEdit::Edit { path: path.into(), edits: vec![at], version: None }
}

fn focus_editor(rig: &mut Rig, view: &Entity<DocView>) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
}

#[gpui_kit::test]
fn a_refactoring_that_leaves_the_text_alone_takes_no_undo_step_of_the_editor(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n"), ("b.txt", "hello\n")]));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    open(&mut rig, "a.txt", 1);
    let a = views(&rig)[0].clone();
    focus_editor(&mut rig, &a);
    let p = rig.project();
    let text = |rig: &Rig| a.read_with(&rig.cx, |v, cx| v.text(cx));
    // Windows can report a file missing for a moment while it is being replaced.
    let on_disk = |name: &str| std::fs::read_to_string(p.join(name)).ok();

    run_edit(&mut rig, WorkspaceEdit { files: vec![edit(p.join("a.txt"), vec![(0, 0)])], preconditions: Vec::new() });
    rig.until("the first refactoring", |cx| a.read_with(cx, |v, cx| v.text(cx) == "world\n" && v.refactoring()));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("its undo", |cx| a.read_with(cx, |v, cx| v.text(cx) == "hello\n" && !v.refactoring()));

    rig.cx.simulate_keystrokes("x");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "xhello\n");
    let other = WorkspaceEdit {
        files: vec![nothing(p.join("a.txt")), edit(p.join("b.txt"), vec![(0, 0)])],
        preconditions: Vec::new(),
    };
    run_edit(&mut rig, other);
    rig.until("the second refactoring", |cx| {
        on_disk("b.txt").as_deref() == Some("world\n") && a.read_with(cx, |v, _| v.refactoring())
    });
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("its undo", |cx| {
        on_disk("b.txt").as_deref() == Some("hello\n") && a.read_with(cx, |v, _| !v.refactoring())
    });
    assert_eq!(text(&rig), "xhello\n");
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the typing undone", |cx| a.read_with(cx, |v, cx| v.text(cx) == "hello\n"));
}

#[gpui_kit::test]
fn a_refactoring_of_a_file_in_two_groups_is_undone_in_both_views(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    open(&mut rig, "a.txt", 1);
    rig.cx.simulate_keystrokes("cmd-\\");
    let ws = rig.ws.clone();
    let shown = move |cx: &gpui_kit::VisualTestContext| ws.read_with(cx, |w, cx| w.editors().read(cx).shown());
    rig.until("two views", |cx| shown(cx).len() == 2 && shown(cx)[0] != shown(cx)[1]);
    let p = rig.project();
    run_edit(&mut rig, WorkspaceEdit { files: vec![edit(p.join("a.txt"), vec![(0, 0)])], preconditions: Vec::new() });
    rig.until("both views changed", |cx| shown(cx).iter().all(|v| v.read_with(cx, |v, cx| v.text(cx) == "world\n")));
    rig.until("the host to announce it", |cx| shown(cx).iter().all(|v| v.read_with(cx, |v, _| v.refactoring())));
    let first = shown(&rig.cx)[0].clone();
    focus_editor(&mut rig, &first);
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("both views restored", |cx| shown(cx).iter().all(|v| v.read_with(cx, |v, cx| v.text(cx) == "hello\n")));
    // The host's answer ends the pause of every view's history; a letter typed before it would not be recorded.
    rig.until("the pause to end", |cx| shown(cx).iter().all(|v| v.read_with(cx, |v, _| !v.refactoring())));
    rig.cx.simulate_keystrokes("x");
    rig.until("the typing in both", |cx| shown(cx).iter().all(|v| v.read_with(cx, |v, cx| v.text(cx) == "xhello\n")));
    rig.until("the typing synced", |cx| {
        shown(cx).iter().all(|v| v.read_with(cx, |v, cx| v.sync_state(v.state.read(cx).text().len()) == Some(true)))
    });
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("only the typing undone", |cx| {
        shown(cx).iter().all(|v| v.read_with(cx, |v, cx| v.text(cx) == "hello\n"))
    });
}

/// Changes `a.txt`, open and focused, and `b.txt`, which is not open, and stops the host right before it says so.
fn refactor_held(cx: &mut TestAppContext) -> (Rig, Entity<DocView>, std::sync::mpsc::Sender<()>) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n"), ("b.txt", "hello\n")]));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    open(&mut rig, "a.txt", 1);
    let a = views(&rig)[0].clone();
    focus_editor(&mut rig, &a);
    let (release, held) = std::sync::mpsc::channel();
    let (host, window) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().host.clone(), w.backend().window.clone()));
    host.project(&window).unwrap().documents.test_hold_report_until(held);
    let p = rig.project();
    let both = vec![edit(p.join("a.txt"), vec![(0, 0)]), edit(p.join("b.txt"), vec![(0, 0)])];
    run_edit(&mut rig, WorkspaceEdit { files: both, preconditions: Vec::new() });
    rig.until("the change in both files", |cx| {
        a.read_with(cx, |v, cx| v.text(cx) == "world\n")
            && std::fs::read_to_string(p.join("b.txt")).is_ok_and(|b| b == "world\n")
    });
    (rig, a, release)
}

fn wait_for_both(rig: &mut Rig, a: &Entity<DocView>, what: &str, want: &str) {
    let b = rig.project().join("b.txt");
    rig.until(what, |cx| {
        a.read_with(cx, |v, cx| v.text(cx) == want) && std::fs::read_to_string(&b).is_ok_and(|b| b == want)
    });
}

const REDO: &str = if cfg!(target_os = "macos") { "cmd-shift-z" } else { "ctrl-y" };

#[gpui_kit::test]
fn undo_before_the_host_reports_a_refactoring_reverts_every_file(cx: &mut TestAppContext) {
    let (mut rig, a, release) = refactor_held(cx);
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(texts(&rig), ["world\n"], "not this file alone");
    release.send(()).unwrap();
    wait_for_both(&mut rig, &a, "the undo", "hello\n");
    rig.until("the host to finish", |cx| a.read_with(cx, |v, _| !v.refactoring()));
    rig.cx.simulate_keystrokes(REDO);
    wait_for_both(&mut rig, &a, "the redo", "world\n");
}

#[gpui_kit::test]
fn redo_takes_back_an_undo_that_waits_for_the_host(cx: &mut TestAppContext) {
    let (mut rig, a, release) = refactor_held(cx);
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.simulate_keystrokes(REDO);
    release.send(()).unwrap();
    rig.settle(std::time::Duration::from_millis(500));
    wait_for_both(&mut rig, &a, "the refactoring to stay", "world\n");
    rig.cx.simulate_keystrokes(common::UNDO);
    wait_for_both(&mut rig, &a, "the undo", "hello\n");
}

#[gpui_kit::test]
fn typing_before_the_host_reports_a_refactoring_makes_undo_an_ordinary_one(cx: &mut TestAppContext) {
    let (mut rig, a, release) = refactor_held(cx);
    rig.cx.simulate_keystrokes("x");
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(texts(&rig), ["world\n"], "the letter is gone, the refactoring stays");
    release.send(()).unwrap();
    rig.settle(std::time::Duration::from_millis(500));
    wait_for_both(&mut rig, &a, "the refactoring to stay", "world\n");
}

#[gpui_kit::test]
fn undo_pressed_again_while_the_host_undoes_a_refactoring_changes_nothing_more(cx: &mut TestAppContext) {
    let (mut rig, a, release) = refactor_held(cx);
    for _ in 0..3 {
        rig.cx.simulate_keystrokes(common::UNDO);
    }
    release.send(()).unwrap();
    let p = rig.project();
    rig.until("the undo", |cx| a.read_with(cx, |v, cx| v.text(cx) == "hello\n"));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the host to finish", |cx| a.read_with(cx, |v, _| !v.refactoring()));
    assert_eq!(texts(&rig), ["hello\n"]);
    assert_eq!(std::fs::read_to_string(p.join("b.txt")).unwrap(), "hello\n");
}

/// An agent's edit or a file move may reach the editor before the host's answer to the undo of an earlier refactoring.
#[gpui_kit::test]
fn undo_works_again_after_something_else_changed_the_file_while_the_host_undid_a_refactoring(cx: &mut TestAppContext) {
    for by_patch in [true, false] {
        let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
        rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
        open(&mut rig, "a.txt", 1);
        let a = views(&rig)[0].clone();
        focus_editor(&mut rig, &a);
        let path = rig.project().join("a.txt");
        run_edit(&mut rig, WorkspaceEdit { files: vec![edit(path, vec![(0, 0)])], preconditions: Vec::new() });
        rig.until("the refactoring", |cx| a.read_with(cx, |v, cx| v.text(cx) == "world\n" && v.refactoring()));
        rig.settle(std::time::Duration::from_millis(300));

        // The undo is on its way and cannot end.
        let (host, window, events) = rig.ws.read_with(&rig.cx, |w, _| {
            (w.backend().host.clone(), w.backend().window.clone(), w.backend().events.clone())
        });
        let documents = host.project(&window).unwrap().documents.clone();
        let (ready, is_ready) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel();
        let holds = std::thread::spawn(move || documents.test_hold_operations_until(&ready, held));
        is_ready.recv().unwrap();
        rig.cx.simulate_keystrokes(common::UNDO);
        rig.cx.run_until_parked();
        assert_eq!(texts(&rig), ["world\n"]);

        if by_patch {
            let doc = a.read_with(&rig.cx, |v, _| v.doc);
            let patch = ide_core::IdeEvent::DocPatched {
                doc,
                base_version: 0,
                version: 0,
                changes: Vec::new(),
                workspace_edit: true,
                from_disk: false,
                refactoring: Some(99),
            };
            rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(patch))));
        } else {
            a.update(&mut rig.cx, |v, cx| v.remember_file_move(99, cx));
        }
        rig.cx.run_until_parked();
        release.send(()).unwrap();
        holds.join().unwrap();
        rig.until("the undo", |cx| a.read_with(cx, |v, cx| v.text(cx) == "hello\n"));
        rig.settle(std::time::Duration::from_millis(300));

        rig.cx.simulate_keystrokes("x");
        rig.cx.run_until_parked();
        assert_eq!(texts(&rig), ["xhello\n"]);
        rig.cx.simulate_keystrokes(common::UNDO);
        rig.cx.run_until_parked();
        assert_eq!(texts(&rig), ["hello\n"], "by_patch: {by_patch}");
    }
}

/// The tab of a moved file with references of its own keeps its old path when it was typed in, and is in no list then.
#[gpui_kit::test]
fn undo_works_after_a_file_move_in_a_tab_that_kept_its_path(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files(&[("a.txt", "hello\n")]));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    open(&mut rig, "a.txt", 1);
    let a = views(&rig)[0].clone();
    focus_editor(&mut rig, &a);
    rig.cx.simulate_keystrokes("x");
    rig.cx.run_until_parked();

    let (editors, events) = rig.ws.read_with(&rig.cx, |w, _| (w.editors().clone(), w.backend().events.clone()));
    let (doc, path) = a.read_with(&rig.cx, |v, _| (v.doc, v.path.clone()));
    rig.cx.update(|_, cx| editors.update(cx, |e, cx| e.file_move_begins(&[path], cx)));
    let patch = ide_core::IdeEvent::DocPatched {
        doc,
        base_version: 0,
        version: 0,
        changes: Vec::new(),
        workspace_edit: true,
        from_disk: false,
        refactoring: None,
    };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(patch))));
    rig.cx.run_until_parked();
    let moved = rig.project().join("sub/a.txt");
    rig.cx.update(|_, cx| editors.update(cx, |e, cx| e.file_moved(99, &[moved], None, cx)));

    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(texts(&rig), ["hello\n"]);
}
