//! Ktor in the editor, on a copy of `fixtures/ktor-app`: the gutter icons of the routes, and Go to Declaration from the
//! strings of Kotlin code to `application.conf`, the routes and back.

use crate::common;

use common::{Rig, rig_prepared};
use gpui_kit::component::input::{GoToDefinition, Position};
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ide_gpui::code::lsp::{IntelEvent, pos_at};
use ide_gpui::edit::paint::decor::{self, MarkKind};
use ide_gpui::shell::workspace::Workspace;
use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

const CODE: &str = "src/main/kotlin/com/example/orders";
const TESTS: &str = "src/test/kotlin/com/example/orders/OrderRoutesTest.kt";
const CONF: &str = "src/main/resources/application.conf";

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn shop(cx: &mut TestAppContext) -> Rig {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ktor-app/src");
    let mut rig = rig_prepared(cx, &[], false, |project| copy_dir(&fixture, &project.join("src")));
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.trust();
    rig
}

fn until(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    rig.until(what, |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        done(cx)
    });
}

/// The file of the active editor below the project and the line of its caret.
fn shown(ws: &Entity<Workspace>, root: &Path, cx: &VisualTestContext) -> (String, u32) {
    ws.read_with(cx, |w, cx| {
        let Some(view) = w.active_editor(cx) else { return Default::default() };
        let view = view.read(cx);
        let state = view.state.read(cx);
        let path = view.path.strip_prefix(root).unwrap_or(&view.path).to_string_lossy().replace('\\', "/");
        (path, pos_at(state.text(), state.cursor()).line)
    })
}

/// Puts the caret after `before` in the file.
fn put_caret(rig: &mut Rig, file: &str, before: &str) {
    let path = rig.project().join(file);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    until(rig, "the file", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    let at = text.find(before).unwrap_or_else(|| panic!("{before}")) + before.len();
    let line = text[..at].matches('\n').count() as u32;
    let col = (at - text[..at].rfind('\n').map_or(0, |i| i + 1)) as u32;
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(Position::new(line, col), window, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn ktor_routes_have_icons_with_the_actions_of_a_url(cx: &mut TestAppContext) {
    let mut rig = shop(cx);
    put_caret(&mut rig, &format!("{CODE}/SiteRoutes.kt"), "routing {");
    let ws = rig.ws.clone();
    let rows = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, cx| {
            let view = w.active_editor(cx).unwrap().read(cx);
            view.decor.marks.endpoints().into_iter().map(|(row, _)| row).collect::<Vec<_>>()
        })
    };
    let text = std::fs::read_to_string(rig.project().join(format!("{CODE}/SiteRoutes.kt"))).unwrap();
    let row = |of: &str| text.lines().position(|l| l.contains(of)).unwrap() as u32;
    let wanted = ["get(\"/health", "Paths.V1", "/greeting", "sse(", "webSocket(", "staticResources(", "swaggerUI("];
    let wanted = wanted.map(row);
    until(&mut rig, "the icons", |cx| rows(cx) == wanted);

    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            let mark = |n: &usize| v.decor.marks.nth(wanted[0], *n).map(|m| m.kind);
            let slot = (0..9).find(|n| matches!(mark(n), Some(MarkKind::Endpoint(_)))).expect("the icon");
            assert!(decor::icon_click(v, wanted[0] as usize, slot, cx));
        })
    });
    let chooser = ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    until(&mut rig, "the actions", |cx| chooser.read_with(cx, |c, _| c.is_open()));
    assert_eq!(chooser.read_with(&rig.cx, |c, _| c.title().to_owned()), "GET /health");
    rig.cx.update(|window, cx| {
        chooser.update(cx, |c, cx| {
            c.set_query("Find Clients", window, cx);
            c.pick(window, cx)
        })
    });
    let clients = ["OrderRoutesTest.an added order is listed", "OrdersClient.health"];
    until(&mut rig, "the clients", |cx| chooser.read_with(cx, |c, _| c.is_open() && c.labels() == clients));
}

#[gpui_kit::test]
fn a_string_leads_to_the_key_the_route_and_the_module(cx: &mut TestAppContext) {
    let mut rig = shop(cx);
    let picked: Rc<RefCell<Vec<String>>> = Rc::default();
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let sink = picked.clone();
    let root = rig.project();
    let _listen = rig.cx.update(|_, cx| {
        cx.subscribe(&intel, move |_, e: &IntelEvent, _| {
            if let IntelEvent::Pick(_, items) = e {
                let name = |p: &Path| p.strip_prefix(&root).unwrap_or(p).to_string_lossy().replace('\\', "/");
                *sink.borrow_mut() = items.iter().map(|(_, path, at)| format!("{}:{}", name(path), at.line)).collect();
            }
        })
    });
    let app = format!("{CODE}/Application.kt");
    for (file, before, target, line) in [
        (app.as_str(), "propertyOrNull(\"lim", CONF.to_owned(), "limit ="),
        (TESTS, "client.get(\"/hea", format!("{CODE}/SiteRoutes.kt"), "get(\"/health"),
        (CONF, "com.example.orders.App", app.clone(), "fun Application.module"),
        // A key set once leads to the code that reads it.
        (CONF, "  lim", app.clone(), "propertyOrNull(\"limit"),
    ] {
        put_caret(&mut rig, file, before);
        rig.cx.dispatch_action(GoToDefinition);
        let text = std::fs::read_to_string(rig.project().join(&target)).unwrap();
        let wanted = text.lines().position(|l| l.contains(line)).unwrap() as u32;
        let (ws, root) = (rig.ws.clone(), rig.project());
        until(&mut rig, before, move |cx| shown(&ws, &root, cx) == (target.clone(), wanted));
        assert!(picked.borrow().is_empty(), "{before}");
    }
    // Two layers set the greeting.
    put_caret(&mut rig, &app, "propertyOrNull(\"orders.gre");
    rig.cx.dispatch_action(GoToDefinition);
    let found = picked.clone();
    until(&mut rig, "the list", move |_| !found.borrow().is_empty());
    let mut found = picked.borrow().clone();
    found.sort();
    assert_eq!(found, ["src/main/resources/application-dev.conf:2", &format!("{CONF}:11")]);
}
