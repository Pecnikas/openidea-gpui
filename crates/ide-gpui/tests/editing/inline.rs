//! Inline where the server's own edit is not enough: gopls leaves a variable nobody uses any more, rust-analyzer
//! leaves out brackets. The fake server answers as they do; one undo brings the old text back.

use crate::common;

use common::{Rig, rig_fake_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::edit::editor::DocView;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

fn open(cx: &mut TestAppContext, files: &[(&str, &str)], server: &str) -> (Rig, Entity<DocView>) {
    let bytes: Vec<_> = files.iter().map(|(name, text)| (*name, text.as_bytes())).collect();
    let (mut rig, _) = rig_fake_with(cx, &bytes, |project| {
        let languages = project.parent().unwrap().join("config/languages");
        let extension = Path::new(files[0].0).extension().unwrap().to_str().unwrap();
        let id = if extension == "rs" { "rust" } else { extension };
        let fake = std::fs::read_to_string(languages.join("fake.toml")).unwrap();
        let fake =
            fake.replace("id = \"fake\"", &format!("id = \"{id}\"")).replace("[\"fk\"]", &format!("[\"{extension}\"]"));
        let fake = fake.replace("name = \"fake-ls\"", &format!("name = \"{server}\""));
        let fake = fake.replace("FAKE_LS_LOG", "FAKE_LS_INLINE = \"1\", FAKE_LS_LOG");
        std::fs::write(languages.join(format!("{id}.toml")), fake).unwrap();
    });
    let file = rig.project().join(files[0].0);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    (rig, view)
}

/// Runs `title` at byte `at`, checks the text, then undoes it once.
fn inline(rig: &mut Rig, view: &Entity<DocView>, title: &'static str, at: usize, expected: &str) {
    let before = view.read_with(&rig.cx, |v, cx| v.text(cx));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let fixes = state.read_with(&rig.cx, |s, _| s.lsp().code_action_providers[0].clone());
    let (found, executor) = (Rc::new(RefCell::new(None)), rig.cx.executor());
    rig.until("the action", |cx| {
        executor.advance_clock(Duration::from_millis(100));
        let (fixes, state, into) = (fixes.clone(), state.clone(), found.clone());
        cx.update(|window, cx| {
            let asked = fixes.code_actions(state, at..at, window, cx);
            cx.spawn(async move |_| {
                let listed = asked.await.unwrap_or_default().into_iter().find(|a| a.title == title);
                if listed.is_some() {
                    *into.borrow_mut() = listed;
                }
            })
            .detach();
        });
        cx.run_until_parked();
        found.borrow().is_some()
    });
    let action = found.borrow_mut().take().unwrap();
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| s.focus(window, cx));
        fixes.perform_code_action(state.clone(), action, false, window, cx).detach()
    });
    let text = |rig: &mut Rig, what: &str, wanted: &str| {
        let (executor, view) = (rig.cx.executor(), view.clone());
        rig.until(what, |cx| {
            executor.advance_clock(Duration::from_millis(50));
            view.read_with(cx, |v, cx| v.text(cx)) != if what == "the edit" { before.as_str() } else { expected }
        });
        assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), wanted, "{what}");
    };
    text(rig, "the edit", expected);
    // The editor shows the change before the last file is written. Until then Undo is its own, of this file alone.
    let edited = view.clone();
    rig.until("the whole refactoring", |cx| edited.read_with(cx, |v, _| v.refactoring()));
    rig.cx.dispatch_action(gpui_kit::component::input::Undo);
    text(rig, "the undo", &before);
}

#[gpui_kit::test]
fn the_last_use_of_a_go_variable_takes_its_declaration_along(cx: &mut TestAppContext) {
    let last = "package a\n\nfunc f(a, b int) int {\n\tsum := a + b\n\treturn sum * 2\n}\n";
    let (mut rig, view) = open(cx, &[("inline.go", last)], "gopls");
    let expected = "package a\n\nfunc f(a, b int) int {\n\treturn (a + b) * 2\n}\n";
    inline(&mut rig, &view, "Inline variable \"sum\"", last.rfind("sum").unwrap(), expected);
}

#[gpui_kit::test]
fn a_go_variable_with_another_use_stays(cx: &mut TestAppContext) {
    let two = "package a\n\nfunc f(a, b int) int {\n\tsum := a + b\n\treturn sum * sum\n}\n";
    let (mut rig, view) = open(cx, &[("inline.go", two)], "gopls");
    let expected = two.replace("* sum", "* (a + b)");
    inline(&mut rig, &view, "Inline variable \"sum\"", two.rfind("sum").unwrap(), &expected);
}

#[gpui_kit::test]
fn an_inlined_rust_call_gets_its_brackets(cx: &mut TestAppContext) {
    let main = "fn next(x: i32) -> i32 { x + 1 }\nfn f(y: i32) -> i32 { next(y) * 3 - next(y) }\n";
    let other = "fn g(y: i32) -> i32 { -next(y) }\n";
    let (mut rig, view) = open(cx, &[("main.rs", main), ("other.rs", other)], "rust-analyzer");
    let expected = main.replacen("next(y)", "(y + 1)", 1);
    inline(&mut rig, &view, "Inline `next`", main.find("next(y)").unwrap(), &expected);

    let expected = "\nfn f(y: i32) -> i32 { (y + 1) * 3 - (y + 1) }\n";
    inline(&mut rig, &view, "Inline into all callers", main.find("next").unwrap(), expected);
    let file = rig.project().join("other.rs");
    // It is written after the editor shows the change.
    let other_file = |rig: &mut Rig, what: &str, wanted: &str| {
        let executor = rig.cx.executor();
        rig.until(what, |_| {
            executor.advance_clock(Duration::from_millis(50));
            std::fs::read_to_string(&file).unwrap() == wanted
        });
    };
    other_file(&mut rig, "the undo of the other file", other);
    let edited = view.clone();
    rig.until("the end of the undo", |cx| edited.read_with(cx, |v, _| !v.refactoring()));
    rig.cx.dispatch_action(gpui_kit::component::input::Redo);
    other_file(&mut rig, "the redo of the other file", "fn g(y: i32) -> i32 { -(y + 1) }\n");
}
