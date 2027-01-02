//! The schema behind an address of a GraphQL configuration, loaded from the lens above it and from Alt+Enter.

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext};
use ide_gpui::edit::editor::DocView;
use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Serves `body` to everybody: the port, and how often it was asked.
fn serve(body: &'static str) -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = stream.read(&mut [0; 8192]);
            count.fetch_add(1, Ordering::SeqCst);
            let length = body.len();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}");
        }
    });
    (port, asked)
}

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    let active = move |cx: &VisualTestContext| ws.read_with(cx, |w, cx| w.active_editor(cx));
    rig.until(name, |cx| active(cx).is_some_and(|v| v.read_with(cx, |v, _| v.path == file)));
    active(&rig.cx).unwrap()
}

fn lenses(cx: &VisualTestContext, view: &Entity<DocView>) -> Vec<String> {
    view.read_with(cx, |v, _| v.lens.rows.borrow().iter().flat_map(|r| &r.server).map(|l| l.title.clone()).collect())
}

#[gpui_kit::test]
fn the_lens_above_an_address_and_alt_enter_load_its_schema(cx: &mut TestAppContext) {
    let (port, asked) = serve("type Query {\n  film: String\n}\n");
    let config = format!("documents: '*.graphql'\nschema: http://127.0.0.1:{port}/schema.graphql\n");
    let mut rig = rig_with(cx, &[(".graphqlrc", config.as_bytes()), ("q.graphql", b"{ fil }\n")]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let view = open(&mut rig, ".graphqlrc");
    let v = view.clone();
    rig.until_clocked("the lens", |cx| {
        cx.update(|window, _| window.refresh());
        lenses(cx, &v) == ["Load GraphQL schema"] && v.read_with(cx, |v, _| v.lens.hits.borrow().len() == 1)
    });
    assert_eq!(view.read_with(&rig.cx, |v, _| v.lens.rows.borrow()[0].anchor), 1);
    assert_eq!(asked.load(Ordering::SeqCst), 0, "nothing is loaded by itself");
    let at = view.read_with(&rig.cx, |v, _| v.lens.hits.borrow()[0].bounds.center());
    rig.cx.simulate_click(at, Modifiers::default());
    rig.until_clocked("the loaded schema", |cx| {
        cx.update(|window, _| window.refresh());
        lenses(cx, &v) == ["Update GraphQL schema"]
    });

    // Alt+Enter has it on the line of the address, and loads it again.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(gpui_kit::component::input::Position::new(1, 3), window, cx);
    });
    rig.cx.simulate_keystrokes("alt-enter");
    rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    let item = state.read_with(&rig.cx, |s, _| {
        let items = &s.code_action_menu_state().items;
        items.iter().find(|i| i.action.title == "Update GraphQL schema").cloned()
    });
    let item = item.expect("the action");
    state.update_in(&mut rig.cx, |s, window, cx| s.perform_code_action(&item, window, cx));
    rig.until("the second load", |_| asked.load(Ordering::SeqCst) == 2);

    let query = rig.project().join("q.graphql");
    open(&mut rig, "q.graphql");
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    rig.until("the check against the schema", |cx| {
        intel
            .read_with(cx, |i, _| i.diagnostics_for(&query).iter().any(|d| d.message.contains("Did you mean \"film\"")))
    });
}
