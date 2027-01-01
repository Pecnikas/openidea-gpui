//! The Endpoints tool window and the gutter icon of a Spring mapping: the list, its filters, the generated request,
//! Find Clients and Actions for URL.

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ide_gpui::edit::paint::decor::{self, MarkKind};
use ide_gpui::http::endpoints::{EndpointsPanel, REQUESTS_FILE};
use ide_gpui::shell::workspace::ToolId;

const ORDERS: &str = "orders/src/main/java/shop/OrderController.java";
const CALLER: &str = "web/src/main/java/web/OrderClient.java";

fn files() -> Vec<(&'static str, &'static [u8])> {
    vec![
        (
            ORDERS,
            b"package shop;\n\n@RestController\n@RequestMapping(\"/orders\")\npublic class OrderController {\n    @GetMapping(\"/{id}\")\n    public Order one(@PathVariable long id) { return null; }\n\n    @PostMapping\n    public void add(@RequestBody Order order) { }\n}\n",
        ),
        ("orders/src/main/resources/application.properties", b"server.port=8081\nspring.application.name=orders\n"),
        (
            CALLER,
            b"package web;\n\n@FeignClient(name = \"orders\")\npublic interface OrderClient {\n    @GetMapping(\"/orders/{id}\")\n    Order find(@PathVariable long id);\n}\n",
        ),
        ("server/app.js", b"const express = require('express');\nconst app = express();\napp.get('/health', (req, res) => res.send('ok'));\n"),
    ]
}

fn open_panel(rig: &mut Rig) -> Entity<EndpointsPanel> {
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Endpoints, window, cx)));
    let panel = ws.read_with(&rig.cx, |w, _| w.endpoints());
    rig.until("the endpoints", |cx| panel.read_with(cx, |p, cx| p.shown(cx).len() >= 5));
    panel
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not shown")).center();
    rig.cx.simulate_click(at, Default::default());
}

fn active(cx: &mut VisualTestContext, ws: &Entity<ide_gpui::shell::workspace::Workspace>) -> String {
    let path = ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).path.clone()));
    path.map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default()
}

#[gpui_kit::test]
fn endpoints_are_listed_filtered_and_folded_and_their_request_is_generated(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files());
    rig.trust();
    let panel = open_panel(&mut rig);
    let shown = |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.shown(cx));
    let all = ["orders", "POST /orders", "GET /orders/{id}", "server", "GET /health"];
    assert_eq!(shown(&rig), all);

    click(&mut rig, "endpoints-collapse");
    assert_eq!(shown(&rig), ["orders", "server"]);
    click(&mut rig, "endpoints-expand");
    assert_eq!(shown(&rig), all);
    click(&mut rig, "endpoints-by-file");
    assert_eq!(shown(&rig)[..2], ["orders", "OrderController.java"]);
    click(&mut rig, "endpoints-by-file");

    let search = panel.read_with(&rig.cx, |p, _| p.search().clone());
    rig.cx.update(|window, cx| search.update(cx, |s, cx| s.set_value("get order", window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(shown(&rig), ["orders", "GET /orders/{id}"]);

    click(&mut rig, "endpoints-row-1");
    rig.until("the request", |cx| panel.read_with(cx, |p, _| p.request().is_some()));
    let request = panel.read_with(&rig.cx, |p, _| p.request().unwrap().to_owned());
    assert!(request.contains("GET http://localhost:8081/orders/{{id}}"), "{request}");

    rig.until("the button", |cx| cx.debug_bounds("endpoints-open").is_some());
    click(&mut rig, "endpoints-open");
    let ws = rig.ws.clone();
    rig.until("the generated requests", |cx| active(cx, &ws).ends_with(REQUESTS_FILE));
    // A second request goes below the first one, in the open editor.
    click(&mut rig, "endpoints-open");
    rig.until("the second request", |cx| {
        let text = ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).text(cx))).unwrap_or_default();
        text.matches("GET http://localhost:8081/orders/{{id}}").count() == 2
    });
}

#[gpui_kit::test]
fn a_spring_mapping_has_a_gutter_icon_that_finds_its_clients_and_can_be_turned_off(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &files());
    rig.trust();
    let ws = rig.ws.clone();
    let path = rig.project().join(ORDERS);
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    let rows = |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, cx| {
            let marks = w.active_editor(cx).map(|v| v.read(cx).decor.marks.endpoints()).unwrap_or_default();
            marks.into_iter().map(|(row, _)| row).collect::<Vec<_>>()
        })
    };
    rig.until("the icons", |cx| rows(cx) == [5, 8]);

    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|_, cx| {
        view.update(cx, |v, cx| {
            let slot = (0..9).find(|n| matches!(v.decor.marks.nth(5, *n).map(|m| m.kind), Some(MarkKind::Endpoint(_))));
            assert!(decor::icon_click(v, 5, slot.expect("the endpoint's icon"), cx));
        })
    });
    let chooser = ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.until("the actions", |cx| chooser.read_with(cx, |c, _| c.is_open()));
    assert_eq!(chooser.read_with(&rig.cx, |c, _| c.title().to_owned()), "GET /orders/{id}");
    rig.cx.update(|window, cx| {
        chooser.update(cx, |c, cx| {
            c.set_query("Find Clients", window, cx);
            c.pick(window, cx)
        })
    });
    rig.until("the only client", |cx| active(cx, &ws).ends_with(CALLER));

    let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let path = rig.project().join(ORDERS);
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    rig.until("the controller again", |cx| rows(cx) == [5, 8]);
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "editor.gutterIconsDisabled".into(),
        "[\"springRequests\"]".into(),
    )
    .unwrap();
    backend.emit(ide_core::IdeEvent::SettingsChanged { key: "editor.gutterIconsDisabled".into() });
    rig.until("no icons", |cx| rows(cx).is_empty());
}

#[gpui_kit::test]
fn changes_during_a_pass_start_one_more_and_not_one_each(cx: &mut TestAppContext) {
    use std::time::Duration;
    let mut rig = rig_with(cx, &files());
    rig.trust();
    let panel = open_panel(&mut rig);
    let passes = |rig: &Rig| panel.read_with(&rig.cx, |p, _| p.passes());
    let start = passes(&rig);
    let change =
        |rig: &mut Rig| rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(Duration::from_millis(1), cx)));
    // The answer of a pass is taken when the foreground runs, so none ends between these.
    change(&mut rig);
    rig.cx.executor().advance_clock(Duration::from_millis(2));
    while passes(&rig) == start {
        rig.cx.executor().tick();
    }
    for _ in 0..5 {
        change(&mut rig);
    }
    assert_eq!(passes(&rig), start + 1, "the changes wait for the pass");
    rig.until("the pass after them", |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        panel.read_with(cx, |p, _| p.passes() == start + 2)
    });
    rig.settle(Duration::from_millis(300));
    assert_eq!(passes(&rig), start + 2, "one pass for all of them");
}

const AXUM: &str = "use axum::{Router, routing::get};\n\nmod users;\n\npub fn app() -> Router {\n    Router::new()\n        .route(\"/health\", get(health))\n        .route(\"/users/:id\", get(user))\n        .merge(users::router())\n}\n";

#[gpui_kit::test]
fn axum_routes_have_icons_and_the_ones_that_panic_are_marked_and_fixed(cx: &mut TestAppContext) {
    let users = "use axum::{Router, routing::get};\n\npub fn router() -> Router {\n    Router::new().route(\"/health\", get(ping))\n}\n";
    let manifest = "[package]\nname = \"shop\"\nversion = \"0.1.0\"\n\n[dependencies]\naxum = \"0.8\"\n";
    let mut rig = rig_with(
        cx,
        &[("Cargo.toml", manifest.as_bytes()), ("src/lib.rs", AXUM.as_bytes()), ("src/users.rs", users.as_bytes())],
    );
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let ws = rig.ws.clone();
    let open = |rig: &mut Rig, name: &str| {
        let path = rig.project().join(name);
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
        let name = name.to_owned();
        rig.until("the file", |cx| active(cx, &ws).ends_with(&name));
        ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
    };
    let marked = |rig: &mut Rig, wanted: &[(u32, &str)]| {
        rig.until(&format!("{wanted:?}"), |cx| {
            cx.executor().advance_clock(std::time::Duration::from_millis(500));
            ws.read_with(cx, |w, cx| {
                let path = w.active_editor(cx).unwrap().read(cx).path.clone();
                let found = w.intel().read(cx).diagnostics_for(&path);
                let own = found.iter().filter(|d| d.source.as_deref() == Some("Axum"));
                own.map(|d| (d.range.start.line, d.message.as_str())).collect::<Vec<_>>() == wanted
            })
        });
    };
    let captures = "Axum 0.8 panics at startup: parameters are written '{name}' and '{*rest}'";
    // A file that was open before the project was trusted gets its marks too.
    let view = open(&mut rig, "src/lib.rs");
    rig.trust();
    marked(&mut rig, &[(7, captures)]);
    rig.until("the icons", |cx| {
        let rows = view.read_with(cx, |v, _| v.decor.marks.endpoints()).into_iter().map(|(row, _)| row);
        rows.collect::<Vec<_>>() == [6, 7]
    });

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(gpui_kit::component::input::Position::new(7, 20), window, cx)
    });
    rig.cx.simulate_keystrokes("alt-enter");
    let fix = "Replace with '/users/{id}'";
    let place = |cx: &VisualTestContext| {
        state.read_with(cx, |s, _| s.code_action_menu_state().items.iter().position(|i| i.action.title == fix))
    };
    rig.until_clocked("the fix", |cx| place(cx).is_some());
    for _ in 0..place(&rig.cx).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    assert_eq!(text, AXUM.replace("/users/:id", "/users/{id}"));
    marked(&mut rig, &[]);

    // The second of the two is the one marked, wherever it is.
    open(&mut rig, "src/users.rs");
    marked(&mut rig, &[(3, "Axum panics at startup: conflicts with GET /health at src/lib.rs:7")]);
}

#[gpui_kit::test]
fn python_routes_have_icons_and_a_client_s_call_leads_to_its_route(cx: &mut TestAppContext) {
    let main = "from fastapi import FastAPI\n\napp = FastAPI()\n\n\n@app.get(\"/items/{id}\")\ndef one(id: int, full: bool = False):\n    return id\n\n\n@app.websocket(\"/ws\")\nasync def ws(socket): ...\n";
    let test = "def test_one(client):\n    assert client.get(\"/items/5\").json() == 5\n";
    let mut rig = rig_with(cx, &[("app/main.py", main.as_bytes()), ("tests/test_api.py", test.as_bytes())]);
    rig.trust();
    let ws = rig.ws.clone();
    let open = |rig: &mut Rig, name: &str| {
        let path = rig.project().join(name);
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
        let name = name.to_owned();
        rig.until("the file", |cx| active(cx, &ws).ends_with(&name));
        ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
    };
    let view = open(&mut rig, "app/main.py");
    rig.until("the icons", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        let marks = view.read_with(cx, |v, _| v.decor.marks.endpoints());
        marks.into_iter().map(|(row, e)| (row, e.method)).collect::<Vec<_>>() == [(5, "GET".into()), (10, "WS".into())]
    });

    let view = open(&mut rig, "tests/test_api.py");
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    let at = text.find("items").unwrap();
    let (host, window) = ws.read_with(&rig.cx, |w, _| (w.backend().host.clone(), w.backend().window.clone()));
    let asked = ide_gpui::lang::py::django::definition(
        &host,
        &window,
        rig.project().join("tests/test_api.py"),
        text,
        at,
        "python",
    );
    let (found, bytes) = host.runtime.block_on(asked).expect("the route");
    assert!(found[0].path.ends_with("app/main.py"), "{found:?}");
    assert_eq!((found[0].range.start.line, bytes.len()), (5, "/items/5".len()));

    // And back: the route lists the test that calls it.
    use ide_host::ops::routes;
    let all = host.runtime.block_on(routes::routes_list(&host, &window)).unwrap();
    let one = all.into_iter().find(|e| e.url == "/items/{id}").unwrap();
    let clients = host.runtime.block_on(routes::routes_clients(&host, &window, one)).unwrap();
    let shown: Vec<_> = clients.iter().map(|c| (c.name.as_str(), c.url.as_str(), c.line)).collect();
    assert_eq!(shown, [("test_one", "/items/5", 1)]);
}
