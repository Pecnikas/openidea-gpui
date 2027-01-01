//! The completion list of a Rust file against a real rust-analyzer, typed and taken with the keyboard: a type that is
//! not imported yet brings its `use`, and postfix templates, derives and macros are inserted as rustc reads them.

use crate::common;

use common::Rig;
use gpui_kit::component::input::{EditorState, Position};
use gpui_kit::{Entity, TestAppContext};
use std::time::{Duration, Instant};

const MAIN: &str = "#[derive()]\nstruct Point;\n\nfn main() {\n    let value = Some(1);\n    \n}\n";

fn state(rig: &mut Rig) -> Entity<EditorState> {
    let file = rig.project().join("src/main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    view.read_with(&rig.cx, |v, _| v.state.clone())
}

/// Types `typed` at `at` in [`MAIN`], waits for `label` in the list, goes to it and takes it. Gives the text after, with
/// `part` in it unless that does not come.
fn take(rig: &mut Rig, state: &Entity<EditorState>, at: Position, typed: &str, label: &str, part: &str) -> String {
    let labels = |cx: &mut gpui_kit::VisualTestContext| -> Vec<String> {
        state.read_with(cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect())
    };
    let mut asked = Instant::now() - Duration::from_secs(60);
    rig.until(label, |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.update(|window, _| window.refresh());
        if labels(cx).iter().any(|l| l.starts_with(label)) {
            return true;
        }
        // The server may still be loading: typed again until it answers.
        if asked.elapsed() > Duration::from_secs(4) {
            state.update_in(cx, |s, window, cx| {
                s.set_value(MAIN, window, cx);
                s.focus(window, cx);
                s.set_cursor_position(at, window, cx);
            });
            cx.simulate_input(typed);
            asked = Instant::now();
        }
        false
    });
    let found = labels(&mut rig.cx);
    println!("{typed}: {found:?}");
    let row = found.iter().position(|l| l.starts_with(label)).unwrap();
    for _ in 0..row {
        rig.cx.simulate_keystrokes("down");
    }
    let before = state.read_with(&rig.cx, |s, _| s.text().to_string());
    rig.cx.simulate_keystrokes("enter");
    rig.until("the inserted item", |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        state.read_with(cx, |s, _| *s.text() != before)
    });
    // The server gives an import only when it is asked about the item, which takes seconds on a busy machine.
    let deadline = Instant::now() + Duration::from_secs(60);
    rig.until("the edits", |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        state.read_with(cx, |s, _| s.text().to_string().contains(part)) || Instant::now() > deadline
    });
    state.read_with(&rig.cx, |s, _| s.text().to_string())
}

#[gpui_kit::test]
fn the_list_imports_types_and_inserts_postfixes_derives_and_macros(cx: &mut TestAppContext) {
    if ide_core::needs::on_path("rust-analyzer").is_none() {
        return;
    }
    let manifest: &[u8] = b"[package]\nname = \"list\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n";
    let mut rig = common::rig_with(cx, &[("Cargo.toml", manifest), ("src/main.rs", MAIN.as_bytes())]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let state = state(&mut rig);
    let body = Position::new(5, 4);

    let text = take(&mut rig, &state, body, "HashMa", "HashMap", "use std");
    assert!(text.starts_with("use std::collections::HashMap;\n"), "{text}");
    assert!(text.contains("\n    HashMap"), "{text}");

    let text = take(&mut rig, &state, body, "value.ma", "match", "match value");
    assert!(text.contains("\n    match value {\n") && !text.contains("value.ma"), "{text}");
    // The server's arms once it knows the type, until then one for everything: the server's or the IDE's own template.
    let arms = ["        Some(_) => {},\n        None => {},\n    }\n", "        _ => {},\n    }\n"];
    assert!(arms.iter().any(|arms| text.contains(&format!("match value {{\n{arms}"))), "{text}");

    let text = take(&mut rig, &state, Position::new(0, 9), "Deb", "Debug", "(Debug)");
    assert!(text.starts_with("#[derive(Debug)]\n"), "{text}");

    let text = take(&mut rig, &state, body, "printl", "println!", "println!(");
    assert!(text.contains("    println!(") && !text.contains('$'), "{text}");
}
