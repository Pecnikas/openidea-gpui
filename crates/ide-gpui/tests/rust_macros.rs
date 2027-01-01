//! Expand Macro Recursively against a real rust-analyzer: a `vec!` call and a macro calling it open the expansion popup,
//! Copy puts it on the clipboard, Open in Scratch File opens it in an editor, and a place without a macro says so.

mod common;

use gpui_kit::component::input::Position;
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
use ide_gpui::edit::editor::DocView;
use std::time::{Duration, Instant};

const MAIN: &[u8] = b"macro_rules! pair {\n    ($a:expr) => {\n        vec![$a, $a]\n    };\n}\n\nfn main() {\n    let v = vec![1, 2];\n    let w = pair!(3);\n    println!(\"{v:?} {w:?}\");\n}\n";

fn expansion(view: &Entity<DocView>, cx: &VisualTestContext) -> Option<(String, String)> {
    view.read_with(cx, |v, _| v.macros.shown.as_ref().map(|s| (s.name.clone(), s.text.clone())))
}

/// Puts the caret at `line`, `col` and asks, again while the server is still loading.
fn expand_at(rig: &mut common::Rig, view: &Entity<DocView>, line: u32, col: u32, what: &str) -> (String, String) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let mut asked = Instant::now() - Duration::from_secs(60);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until(what, |cx| {
        if asked.elapsed() > Duration::from_secs(3) {
            state.update_in(cx, |s, window, cx| {
                s.focus(window, cx);
                s.set_cursor_position(Position::new(line, col), window, cx);
            });
            cx.dispatch_action(ide_gpui::code::lsp::ExpandMacroRecursively);
            asked = Instant::now();
        }
        overlay.update(cx, |o, cx| o.clear_log(cx));
        expansion(view, cx).is_some()
    });
    expansion(view, &rig.cx).unwrap()
}

#[gpui_kit::test]
fn expand_macro_recursively_shows_copies_and_opens_the_expansion(cx: &mut TestAppContext) {
    let on_path = std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("rust-analyzer").is_file()));
    if !on_path {
        println!("skipped: rust-analyzer is not on PATH");
        return;
    }
    let manifest: &[u8] = b"[package]\nname = \"macros\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n";
    let mut rig = common::rig_with(cx, &[("Cargo.toml", manifest), ("src/main.rs", MAIN)]);
    rig.trust();
    let file = rig.project().join("src/main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();

    let (name, text) = expand_at(&mut rig, &view, 7, 14, "the vec! expansion");
    println!("{name}: {text}");
    assert_eq!(name, "vec!");
    assert!(text.contains("[1, 2]") && text.contains("Box"), "{text}");

    // Copy.
    rig.cx.run_until_parked();
    let copy = rig.cx.debug_bounds("macro-copy").expect("the Copy button");
    rig.cx.simulate_click(copy.center(), Modifiers::default());
    let copied = rig.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some(text.as_str()));

    // A move of the caret closes it.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(6, 0), window, cx));
    rig.cx.run_until_parked();
    assert!(expansion(&view, &rig.cx).is_none(), "the caret moved away");

    // A macro of the project's: expanded down to the `vec!` it calls.
    let (name, text) = expand_at(&mut rig, &view, 8, 13, "the pair! expansion");
    println!("{name}: {text}");
    assert_eq!(name, "pair!");
    assert!(text.contains("[3, 3]") && text.contains("Box"), "{text}");

    // Open in Scratch File: a new editor with the expansion.
    rig.cx.run_until_parked();
    let scratch = rig.cx.debug_bounds("macro-scratch").expect("the Open in Scratch File button");
    rig.cx.simulate_click(scratch.center(), Modifiers::default());
    let ws = rig.ws.clone();
    rig.until("the scratch file", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 2));
    let opened = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let (path, body) = opened.read_with(&rig.cx, |v, cx| (v.path.clone(), v.text(cx)));
    assert_eq!(path.file_name().unwrap(), "expanded_pair.rs");
    assert!(body.starts_with("// Recursive expansion of pair! macro\n\n") && body.contains(text.trim_end()), "{body}");

    // A place without a macro: a short message, no popup.
    let main = rig.project().join("src/main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(main, None, window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(6, 4), window, cx);
    });
    rig.cx.dispatch_action(ide_gpui::code::lsp::ExpandMacroRecursively);
    rig.until("the message", |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text == "No macro to expand at the caret"))
    });
    assert!(expansion(&view, &rig.cx).is_none());
}
