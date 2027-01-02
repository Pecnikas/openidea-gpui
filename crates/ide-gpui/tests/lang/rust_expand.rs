//! Expand Macros in File and in Module with a real cargo-expand: the file's module in a read-only tab, unsaved text
//! included, a test module through its test build, and what is said when cargo cannot expand it.

use crate::common;

use common::Rig;
use gpui_kit::component::input::Position;
use gpui_kit::{Action, TestAppContext};
use ide_gpui::lang::rust::cargoexpand::{ExpandMacrosInFile, ExpandMacrosInModule};

const SHOP: &str = "#[derive(Clone)]\npub struct Cart(pub u32);\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        \
                    assert_eq!(super::Cart(1).clone().0, 1);\n    }\n}\n";

fn open(rig: &mut Rig, rel: &str) {
    let file = rig.project().join(rel);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(rel)))
    });
}

/// The text of the tab that `action` opens, and whether it can be edited.
fn expanded(rig: &mut Rig, action: &dyn Action, name: &str) -> (String, bool) {
    rig.cx.update(|window, cx| window.dispatch_action(action.boxed_clone(), cx));
    let ws = rig.ws.clone();
    let view = |cx: &mut gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).filter(|v| v.read(cx).name() == name && v.read(cx).read_only))
    };
    rig.until(name, |cx| view(cx).is_some());
    let view = view(&mut rig.cx).unwrap();
    view.read_with(&rig.cx, |v, cx| (v.text(cx), !v.read_only))
}

#[gpui_kit::test]
fn a_file_and_a_module_open_expanded(cx: &mut TestAppContext) {
    let found = std::process::Command::new("cargo").args(["expand", "--version"]).output();
    if !found.is_ok_and(|o| o.status.success()) {
        return common::skipped("cargo-expand", "cargo-expand is not installed");
    }
    let manifest: &[u8] = b"[package]\nname = \"my-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n";
    let files: [(&str, &[u8]); 3] =
        [("Cargo.toml", manifest), ("src/lib.rs", b"pub mod shop;\n"), ("src/shop.rs", SHOP.as_bytes())];
    let mut rig = common::rig_with(cx, &files);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    open(&mut rig, "src/shop.rs");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    // An edit that is not saved yet counts.
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(0, 9), window, cx);
    });
    rig.cx.simulate_input("Debug, ");
    let (text, editable) = expanded(&mut rig, &ExpandMacrosInFile, "my_app_shop_expanded.rs");
    println!("{text}");
    assert!(text.starts_with("// cargo expand --color never --lib shop\n"), "{text}");
    assert!(text.contains("Clone for Cart") && text.contains("Debug for Cart"), "{text}");
    assert!(!editable && !text.contains("mod tests"));

    open(&mut rig, "src/shop.rs");
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(7, 10), window, cx);
    });
    let (text, _) = expanded(&mut rig, &ExpandMacrosInModule, "my_app_shop_tests_expanded.rs");
    assert!(text.contains("--tests shop::tests\n") && text.contains("fn adds()"), "{text}");
    assert!(!text.contains("struct Cart"), "the module alone: {text}");

    // A program that does not compile says why.
    open(&mut rig, "src/shop.rs");
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(0, 0), window, cx);
    });
    rig.cx.simulate_input("mod missing; ");
    rig.cx.update(|window, cx| window.dispatch_action(ExpandMacrosInFile.boxed_clone(), cx));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the error", |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text.contains("file not found for module `missing`")))
    });
}
