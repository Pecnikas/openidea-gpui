//! Extract Variable through rust-analyzer and gopls: the server's edit inserts a `let` / `:=` with a name of its own,
//! the name is renamed in place at once (selected, its use linked), typing replaces both and Enter renames through
//! the server. Inline on the new local puts the value back.
//!
//! `PATH=<folders with rust-analyzer and gopls>:$PATH cargo test -p ide-gpui --test lang introduce_e2e:: -- --ignored --nocapture`

use crate::common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::edit::editor::DocView;
use std::path::Path;
use std::time::{Duration, Instant};

const MAIN_RS: &str = "fn main() {\n    let total = 2 * 21 + 1;\n    println!(\"{total}\");\n}\n";
const MAIN_GO: &str =
    "package main\n\nfunc f(s string) int {\n\treturn len(s) * 2\n}\n\nfunc main() { println(f(\"ab\")) }\n";

fn wait_for(rig: &mut Rig, what: &str, limit: Duration, done: impl Fn(&mut Rig) -> bool) {
    let end = Instant::now() + limit;
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// How often `name` occurs as a whole identifier.
fn uses(text: &str, name: &str) -> usize {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    text.split(|c: char| !word(c)).filter(|w| *w == name).count()
}

fn open(rig: &mut Rig, file: &Path) -> Entity<DocView> {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    wait_for(rig, "the editor", Duration::from_secs(30), |r| {
        ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == f))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    wait_for(rig, "the text", Duration::from_secs(30), |r| state.read_with(&r.cx, |s, _| s.text().len() > 0));
    view
}

/// Selects `expr`, runs Extract Variable until the server offers it, applies it and checks the rename in place
/// started on `server_name`; then types `name` and Enter.
fn extract(rig: &mut Rig, view: &Entity<DocView>, expr: &str, server_name: &str, name: &str) -> String {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let end = Instant::now() + Duration::from_secs(300);
    loop {
        let at = view.read_with(&rig.cx, |v, cx| v.text(cx)).find(expr).unwrap();
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.focus(window, cx);
            s.set_selected_range(at..at + expr.len(), cx);
        });
        rig.cx.dispatch_action(ide_gpui::code::lsp::RefactorVariable);
        let s = state.clone();
        let until = Instant::now() + Duration::from_secs(20);
        wait_for(rig, "the list", Duration::from_secs(30), |r| {
            Instant::now() > until || s.read_with(&r.cx, |s, _| s.code_action_menu_state().open)
        });
        let titles: Vec<String> = state.read_with(&rig.cx, |s, _| {
            s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect()
        });
        if !titles.is_empty() {
            println!("ACTIONS {titles:?}");
            break;
        }
        rig.cx.simulate_keystrokes("escape");
        assert!(Instant::now() < end, "the server never offered Extract Variable");
        std::thread::sleep(Duration::from_secs(2));
    }
    rig.cx.simulate_keystrokes("enter");
    let v = view.clone();
    wait_for(rig, "the rename in place", Duration::from_secs(60), |r| v.read_with(&r.cx, |v, _| v.rename_active()));
    let after = view.read_with(&rig.cx, |v, cx| v.text(cx));
    println!("EXTRACTED\n{after}");
    let selected = state.read_with(&rig.cx, |s, _| s.text().slice(s.selected_range()).to_string());
    assert_eq!(selected, server_name, "the server's name is selected");
    assert_eq!(uses(&after, server_name), 2, "declaration and use");

    rig.cx.simulate_keystrokes(&name.chars().map(String::from).collect::<Vec<_>>().join(" "));
    let v = view.clone();
    let n = name.to_owned();
    wait_for(rig, "the linked use", Duration::from_secs(10), |r| {
        uses(&v.read_with(&r.cx, |v, cx| v.text(cx)), &n) == 2
    });
    rig.cx.simulate_keystrokes("enter");
    let v = view.clone();
    wait_for(rig, "the rename", Duration::from_secs(60), |r| v.read_with(&r.cx, |v, _| !v.rename_active()));
    let s = server_name.to_owned();
    wait_for(rig, "the renamed text", Duration::from_secs(30), |r| {
        let t = v.read_with(&r.cx, |v, cx| v.text(cx));
        uses(&t, &s) == 0 && uses(&t, &n) == 2
    });
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
#[ignore = "needs rust-analyzer and cargo"]
fn extract_variable_in_rust_renames_the_new_let_in_place(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("Cargo.toml", b"[package]\nname = \"shop\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
        ("src/main.rs", MAIN_RS.as_bytes()),
    ];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().canonicalize().unwrap().join("src/main.rs");
    let view = open(&mut rig, &file);
    let text = extract(&mut rig, &view, "2 * 21", "var_name", "answer");
    assert_eq!(
        text,
        "fn main() {\n    let answer = 2 * 21;\n    let total = answer + 1;\n    println!(\"{total}\");\n}\n"
    );

    // Inline on the new local puts its value back into the use and removes the declaration.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = text.find("answer").unwrap() + 2;
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx);
    });
    rig.cx.dispatch_action(ide_gpui::code::lsp::RefactorInline);
    let s = state.clone();
    wait_for(&mut rig, "the Inline list", Duration::from_secs(30), |r| {
        s.read_with(&r.cx, |s, _| s.code_action_menu_state().open)
    });
    let titles: Vec<String> = state
        .read_with(&rig.cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect());
    println!("INLINE {titles:?}");
    rig.cx.simulate_keystrokes("enter");
    let v = view.clone();
    wait_for(&mut rig, "the inlined text", Duration::from_secs(30), |r| {
        uses(&v.read_with(&r.cx, |v, cx| v.text(cx)), "answer") == 0
    });
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), MAIN_RS);
    assert!(!view.read_with(&rig.cx, |v, _| v.rename_active()), "Inline names nothing");
}

#[gpui_kit::test]
#[ignore = "needs gopls and go"]
fn extract_variable_in_go_renames_the_new_short_declaration_in_place(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("go.mod", b"module shop\n\ngo 1.21\n"), ("main.go", MAIN_GO.as_bytes())];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let file = rig.project().canonicalize().unwrap().join("main.go");
    let view = open(&mut rig, &file);
    let text = extract(&mut rig, &view, "len(s)", "newVar", "size");
    assert!(text.contains("\tsize := len(s)\n\treturn size * 2\n"), "{text}");
}
