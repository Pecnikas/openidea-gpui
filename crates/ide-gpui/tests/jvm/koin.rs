//! Koin on a copy of `fixtures/kotlin-koin`: Related Symbol between requests and definitions.

use crate::common;

use common::{Rig, rig_prepared};
use gpui_kit::TestAppContext;
use ide_gpui::code::lsp::{GotoRelated, IntelEvent};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            if !matches!(entry.file_name().to_str(), Some("build" | ".gradle" | ".kotlin")) {
                copy_dir(&entry.path(), &target);
            }
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn until(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    rig.until(what, |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        done(cx)
    });
}

/// Puts the caret behind `before` in `file` and asks for the related symbol.
fn ask(rig: &mut Rig, file: &str, before: &str) {
    let file: PathBuf = rig.project().join("src/main/kotlin/com/example/library").join(file);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    until(rig, "the file", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    let at = text.find(before).unwrap() + before.len();
    let line = text[..at].matches('\n').count() as u32;
    let col = (at - text[..at].rfind('\n').map_or(0, |i| i + 1)) as u32;
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(line, col), window, cx);
        s.focus(window, cx);
    });
    rig.cx.dispatch_action(GotoRelated);
}

#[gpui_kit::test]
fn related_symbol_connects_requests_and_definitions(cx: &mut TestAppContext) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kotlin-koin");
    let mut rig = rig_prepared(cx, &[], false, |project| copy_dir(&fixture, project));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.trust();
    let picked: Rc<RefCell<Option<Vec<String>>>> = Rc::default();
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let sink = picked.clone();
    let _listen = rig.cx.update(|_, cx| {
        cx.subscribe(&intel, move |_, e: &IntelEvent, _| {
            if let IntelEvent::PickItems(_, items) = e {
                *sink.borrow_mut() = Some(items.iter().map(|i| format!("{}: {}", i.label, i.detail)).collect());
            }
        })
    });
    // Two definitions: a chooser, that of the tests last.
    ask(&mut rig, "Library.kt", "val books: Boo");
    let p = picked.clone();
    until(&mut rig, "the chooser", move |_| p.borrow().is_some());
    assert_eq!(
        picked.borrow().clone().unwrap(),
        [
            "Modules.kt: single<BookStore> { MemoryBookStore(get(), get(named(\"limit\"))) }",
            "LibraryTest.kt: single<BookStore> { EmptyBookStore() }",
        ]
    );
    rig.cx.simulate_keystrokes("escape");
    // The one request of a definition opens right away.
    ask(&mut rig, "Notices.kt", "class MailNot");
    let (ws, want) = (rig.ws.clone(), rig.project().join("src/main/kotlin/com/example/library/Library.kt"));
    until(&mut rig, "the request", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                let s = v.state.read(cx);
                v.path == want && ide_gpui::code::lsp::pos_at(s.text(), s.cursor()).line == 8
            })
        })
    });
    ask(&mut rig, "Library.kt", "fun li");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    until(&mut rig, "the message", move |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|n| n.text == "No related symbols found"))
    });
}
