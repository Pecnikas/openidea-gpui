//! Inspect Code against the fake language server (`.fk` files, `Unresolved…` names are errors with an import fix):
//! the Inspection Results tree, opening a problem, Fix All of an inspection and Code Cleanup as one undo step.

use crate::common;

use common::{Rig, rig_fake, rig_fake_with};
use gpui_kit::TestAppContext;
use ide_core::Severity;
use ide_gpui::code::analysis::inspect::{Node, Scope};
use ide_gpui::shell::workspace::ToolId;
use std::time::Duration;

const A: &str = "let x = UnresolvedA;\nlet y = UnresolvedB;\n";
const B: &str = "let z = UnresolvedC;\n";

fn wait_for(rig: &mut Rig, what: &str, done: impl Fn(&mut Rig) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(30);
    while !done(rig) {
        assert!(std::time::Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(200));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn inspect(rig: &mut Rig, scope: Scope) {
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| ide_gpui::code::analysis::inspect::start(w, scope, None, window, cx))
    });
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.inspection());
    wait_for(rig, "the inspection", |r| panel.read_with(&r.cx, |p, _| !p.running() && p.summary().is_some()));
}

#[gpui_kit::test]
fn inspect_code_groups_opens_and_fixes_all_problems_of_an_inspection(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("src/a.fk", A.as_bytes()), ("src/b.fk", B.as_bytes()), ("notes.txt", b"x\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let root = rig.project().canonicalize().unwrap();
    inspect(&mut rig, Scope::Project);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.inspection());
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.open_tools().1), Some(ToolId::Inspection));

    let summary = panel.read_with(&rig.cx, |p, _| p.summary().cloned().unwrap());
    assert_eq!((summary.files, summary.problems, summary.skipped), (2, 3, 1), "the text file has no server");
    let groups = panel.read_with(&rig.cx, |p, _| p.groups());
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].severity, Severity::Error);
    let kind = &groups[0].kinds[0];
    assert_eq!((kind.kind.as_str(), kind.count), ("fake(E0425)", 3));
    assert_eq!(kind.files.iter().map(|f| f.rel.as_str()).collect::<Vec<_>>(), ["src/a.fk", "src/b.fk"]);
    let rows = panel.read_with(&rig.cx, |p, _| p.visible_rows());
    assert_eq!(rows.len(), 1 + 1 + 2 + 3, "severity, inspection, two files, three problems");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.title().to_owned()), "Project 'project'");

    // Down to the second problem of a.fk; Enter opens it there.
    panel.update_in(&mut rig.cx, |p, window, cx| window.focus(p.focus_handle(), cx));
    rig.cx.simulate_keystrokes("down down down down down");
    let selected = panel.read_with(&rig.cx, |p, _| p.selected().cloned());
    assert!(
        matches!(&selected, Some(Node::Problem(_, _, path, at, _)) if path.ends_with("src/a.fk") && at.line == 1),
        "{selected:?}"
    );
    rig.cx.simulate_keystrokes("enter");
    let ws = rig.ws.clone();
    wait_for(&mut rig, "the editor", |r| {
        ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("src/a.fk")))
    });

    // Its rows follow an edit of the file.
    let state = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    let lines = |rig: &mut Rig| -> Vec<u32> {
        let groups = panel.read_with(&rig.cx, |p, _| p.groups());
        groups[0].kinds[0].files[0].problems.iter().map(|d| d.range.start.line).collect()
    };
    let before = lines(&mut rig);
    let edit = |rig: &mut Rig, range: std::ops::Range<usize>, text: &str| {
        let edits = [(range, text.to_owned())];
        state.update_in(&mut rig.cx, |s, window, cx| s.edit_atomic(&edits, &[(0..0, false)], window, cx));
        rig.cx.run_until_parked();
    };
    edit(&mut rig, 0..0, "// x\n");
    assert_eq!(lines(&mut rig), before.iter().map(|l| l + 1).collect::<Vec<_>>());
    edit(&mut rig, 0..5, "");
    assert_eq!(lines(&mut rig), before);

    // Fix All on the inspection: the import fix of each problem; b.fk, which no editor has open, is saved.
    let kind_row = Node::Kind(Severity::Error, "fake(E0425)".to_owned());
    panel.update(&mut rig.cx, |p, cx| {
        p.select(kind_row, cx);
        p.fix_selected(cx)
    });
    wait_for(&mut rig, "the fixes", |r| panel.read_with(&r.cx, |p, _| !p.fixing()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.note().map(str::to_owned)).as_deref(), Some("Fixed 3 problems"));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    assert_eq!(text, format!("use lib::UnresolvedA;\nuse lib::UnresolvedB;\n{A}"));
    let saved = std::fs::read_to_string(root.join("src/b.fk")).unwrap();
    assert_eq!(saved, format!("use lib::UnresolvedC;\n{B}"));
}

/// Inspects `a.fk`, opens it in the editor and applies the fixes at once, with a server that reports a file opened
/// again after `delay` seconds (never below zero): the note, and the text of the editor.
fn fix_a_file_just_opened(cx: &mut TestAppContext, delay: &str) -> (String, String) {
    let (mut rig, _) = rig_fake_with(cx, &[("a.fk", A.as_bytes())], |project| {
        let config = project.parent().unwrap().join("config/languages/fake.toml");
        let text = std::fs::read_to_string(&config).unwrap();
        let env = format!("FAKE_LS_REOPEN_DELAY = \"{delay}\", FAKE_LS_LOG");
        std::fs::write(&config, text.replacen("FAKE_LS_LOG", &env, 1)).unwrap();
    });
    inspect(&mut rig, Scope::Project);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    wait_for(&mut rig, "the tab", |r| ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some()));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.inspection());
    panel.update(&mut rig.cx, |p, cx| {
        p.select(Node::Kind(Severity::Error, "fake(E0425)".to_owned()), cx);
        p.fix_selected(cx)
    });
    wait_for(&mut rig, "the fixes", |r| panel.read_with(&r.cx, |p, _| !p.fixing()));
    let note = panel.read_with(&rig.cx, |p, _| p.note().map(str::to_owned)).unwrap();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    (note, view.read_with(&rig.cx, |v, cx| v.text(cx)))
}

#[gpui_kit::test]
fn apply_fix_waits_for_the_server_to_report_a_file_just_opened(cx: &mut TestAppContext) {
    let (note, text) = fix_a_file_just_opened(cx, "1");
    assert_eq!(note, "Fixed 2 problems");
    assert_eq!(text, format!("use lib::UnresolvedA;\nuse lib::UnresolvedB;\n{A}"));
}

#[gpui_kit::test]
fn apply_fix_says_when_the_server_does_not_report_the_problems_again(cx: &mut TestAppContext) {
    let (note, text) = fix_a_file_just_opened(cx, "-1");
    assert_eq!(note, "Nothing fixed: the language server did not report the problems again");
    assert_eq!(text, A);
}

#[gpui_kit::test]
fn code_cleanup_applies_the_safe_fixes_as_one_undo_step(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    wait_for(&mut rig, "the tab", |r| ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let s = state.clone();
    wait_for(&mut rig, "the text", |r| s.read_with(&r.cx, |s, _| s.text().len() > 0));
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.dispatch_action(ide_gpui::code::analysis::inspect::CodeCleanup);
    let v = view.clone();
    wait_for(&mut rig, "the cleanup", |r| v.read_with(&r.cx, |v, cx| v.text(cx)).starts_with("// organized\n"));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "// organized\nlet value = 1;\n");
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" });

    let v = view.clone();
    wait_for(&mut rig, "the undo", |r| v.read_with(&r.cx, |v, cx| v.text(cx)) == "let value = 1;\n");
}

/// Run Inspection by Name with a file mask: only the files with matching names are inspected, again by Rerun.
#[gpui_kit::test]
fn an_inspection_by_name_takes_a_file_mask(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("src/a.fk", A.as_bytes()), ("src/b.fk", B.as_bytes()), ("notes.txt", b"x\n")]);
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    inspect(&mut rig, Scope::Project);
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| ide_gpui::code::analysis::inspect::choose_by_name(w, window, cx))
    });
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    let labels = |rig: &Rig| {
        quick.read_with(&rig.cx, |q, _| {
            q.items().iter().map(|i| (i.label.clone(), i.detail.clone())).collect::<Vec<_>>()
        })
    };
    assert_eq!(labels(&rig), [("fake(E0425)".into(), String::new()), ("File mask\u{2026}".into(), String::new())]);
    rig.cx.simulate_keystrokes("down enter");
    rig.cx.run_until_parked();
    rig.cx.simulate_input("*.FK, !a.*");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(labels(&rig)[1].1, "*.FK, !a.*", "the list is back and shows the mask");
    rig.cx.simulate_keystrokes("enter");
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.inspection());
    for again in [false, true] {
        if again {
            panel.update(&mut rig.cx, |p, cx| p.rerun(cx));
        }
        wait_for(&mut rig, "the masked run", |r| {
            panel.read_with(&r.cx, |p, _| !p.running() && p.summary().is_some_and(|s| s.files == 1))
        });
        let summary = panel.read_with(&rig.cx, |p, _| p.summary().cloned().unwrap());
        assert_eq!((summary.problems, summary.skipped), (1, 0));
        let title = panel.read_with(&rig.cx, |p, _| p.title().to_owned());
        assert_eq!(title, "fake(E0425) in Project 'project' (*.FK, !a.*)");
    }
}
