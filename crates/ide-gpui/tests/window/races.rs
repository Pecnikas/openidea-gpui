//! Replies that arrive late or out of order must not leave a stale or empty result behind.

use crate::common;

use common::rig_with;
use gpui_kit::{AppContext as _, TestAppContext};
use ide_core::IdeEvent;
use ide_gpui::backend::BackendEvent;
use ide_gpui::navigate::everywhere::{Sec, Tab};
use ide_gpui::navigate::quick::{Mode, QuickOpen};

#[gpui_kit::test]
fn quick_open_asks_again_when_the_index_is_ready(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("main.rs", b"fn main() {}\n")]);
    let (backend, intel) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone()));
    let quick = rig.cx.update(|window, cx| cx.new(|cx| QuickOpen::new(backend, intel, window, cx)));
    rig.cx.update(|window, cx| quick.update(cx, |q, cx| q.show(Mode::Files, None, window, cx)));
    let before = quick.read_with(&rig.cx, |q, _| q.generation());
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let index_state = |indexing| BackendEvent::Ide(IdeEvent::IndexState { indexing, files: 1, symbols: 0 });

    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(index_state(true))));
    assert_eq!(quick.read_with(&rig.cx, |q, _| q.generation()), before, "still indexing: nothing to ask");
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(index_state(false))));
    assert!(quick.read_with(&rig.cx, |q, _| q.generation()) > before, "indexing finished: ask again");

    let list = vec![ide_gpui::navigate::quick::Item {
        label: "one".into(),
        detail: String::new(),
        path: rig.project().join("main.rs"),
        pos: None,
        find: None,
        run: None,
        pinned: false,
    }];
    rig.cx.update(|window, cx| quick.update(cx, |q, cx| q.pick("Pick".into(), list, window, cx)));
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(index_state(false))));
    assert_eq!(quick.read_with(&rig.cx, |q, _| q.items().len()), 1, "a pick list is not a search");
}

#[gpui_kit::test]
fn the_file_opened_last_is_the_active_tab_even_when_it_loads_first(cx: &mut TestAppContext) {
    // `big` takes the host much longer to open than `small`, so its reply arrives second.
    let big = vec![b'x'; 8 * 1024 * 1024];
    let mut rig = rig_with(cx, &[("big.txt", &big), ("small.txt", b"small\n")]);
    for name in ["big.txt", "small.txt"] {
        let file = rig.project().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    }
    let ws = rig.ws.clone();
    rig.until("two tabs", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 2));
    rig.cx.run_until_parked();
    let active = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).path.clone());
    assert_eq!(active, rig.project().join("small.txt"));
}

#[gpui_kit::test]
fn search_everywhere_asks_again_when_the_index_is_ready(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("needle.txt", b"x\n")]);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.search_everywhere(Tab::Files, window, cx)));
    let e = rig.ws.read_with(&rig.cx, |w, _| w.everywhere().clone());
    rig.cx.simulate_input("needle");
    rig.cx.run_until_parked();
    let before = e.read_with(&rig.cx, |e, _| e.generation(Sec::Files));
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let index_state = |indexing| BackendEvent::Ide(IdeEvent::IndexState { indexing, files: 1, symbols: 0 });

    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(index_state(true))));
    assert_eq!(e.read_with(&rig.cx, |e, _| e.generation(Sec::Files)), before, "still indexing: nothing to ask");
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(index_state(false))));
    assert!(e.read_with(&rig.cx, |e, _| e.generation(Sec::Files)) > before, "indexing finished: ask again");
}
