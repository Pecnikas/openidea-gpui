//! Rust against a connected SQLite database: SQL in strings, the columns a `FromRow` struct needs and Diesel's
//! `table!`. Nothing is said of the database before it is connected.

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::component::input::Position;
use gpui_kit::{Focusable, TestAppContext};
use ide_gpui::backend::BackendEvent;
use ide_gpui::shell::workspace::ToolId;
use std::path::{Path, PathBuf};
use std::time::Duration;

const QUERIES: &str = r#"async fn load(pool: &Pool) {
    sqlx::query("SELECT p.id, p.nme FROM people p").fetch_all(pool).await;
    sqlx::query_as::<_, Person>("SELECT id FROM people").fetch_all(pool).await;
    diesel::sql_query("SELECT 1 FROM peopel").execute(conn);
    sqlx::query("SELECT id FROM people WHERE ").fetch_all(pool).await;
}
"#;
const ROWS: &str = "#[derive(sqlx::FromRow)]\npub struct Person {\n    id: i64,\n    name: String,\n}\n";
const SCHEMA: &str = "diesel::table! {\n    people (id) {\n        id -> Integer,\n        name -> Text,\n        age -> Integer,\n    }\n}\n";

/// Waits until the problems of the file, by the text they are at, are `wanted`.
fn marked(rig: &mut Rig, path: &Path, text: &str, wanted: &[&str]) {
    let ws = rig.ws.clone();
    rig.until(&format!("{wanted:?}"), |cx| {
        cx.executor().advance_clock(Duration::from_millis(500));
        ws.read_with(cx, |w, cx| {
            let mut found = w.intel().read(cx).diagnostics_for(path);
            // The misspelt names are typos as well.
            found.retain(|d| !d.message.starts_with("Typo"));
            let mut at: Vec<_> = found.iter().map(|d| (d.range.start, d.range.end)).collect();
            at.sort();
            let line = |n: u32| text.lines().nth(n as usize).unwrap();
            at.iter().map(|(a, b)| &line(a.line)[a.col as usize..b.col as usize]).eq(wanted.iter().copied())
        })
    });
}

#[gpui_kit::test]
fn a_connected_database_checks_and_completes_the_sql_of_rust(cx: &mut TestAppContext) {
    let files: [(&str, &[u8]); 4] = [
        ("app.db", b""),
        ("src/main.rs", QUERIES.as_bytes()),
        ("src/rows.rs", ROWS.as_bytes()),
        ("src/schema.rs", SCHEMA.as_bytes()),
    ];
    let mut rig = rig_with(cx, &files);
    rig.trust();
    let ws = rig.ws.clone();
    let (main, schema) = (rig.project().join("src/main.rs"), rig.project().join("src/schema.rs"));
    let open = |rig: &mut Rig, path: &PathBuf| {
        let to = path.clone();
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(to, None, window, cx)));
        rig.until("the file", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == *path))
        });
    };
    open(&mut rig, &main);
    // The struct is in another file of the project; this needs no database.
    marked(&mut rig, &main, QUERIES, &["Person"]);

    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel = ws.read_with(&rig.cx, |w, _| w.database_panel());
    let file = rig.project().join("app.db");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.add_sqlite(file, cx)));
    rig.until("the connection", |cx| panel.read_with(cx, |p, _| !p.connected.is_empty()));
    let id = panel.read_with(&rig.cx, |p, _| p.sources[0].id.clone());
    let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let events = backend.events.clone();
    rig.cx.update(|_, cx| {
        let text = "create table people(id integer primary key, name text)".into();
        let statement = ide_db::split::SqlStatement { text, from: 0, to: 0 };
        let run = backend.call_trusted(cx, move |host, w| async move {
            let (request, run) = (ide_core::RequestId::next(), ide_host::ops::db::db_execute);
            let made = run(&host, &w, request, id.clone(), vec![statement], 0, 10, None, None, None, None).await;
            // As a console does after a statement that changes tables.
            ide_gpui::database::sqlstrings::forget(&host, &w, &id);
            made
        });
        cx.spawn(async move |cx| {
            assert!(run.await.is_ok());
            events.update(cx, |_, cx| cx.emit(BackendEvent::DatabaseRead));
        })
        .detach();
    });
    marked(&mut rig, &main, QUERIES, &["nme", "Person", "peopel"]);

    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let column = QUERIES.lines().nth(4).unwrap().find("WHERE ").unwrap() + 6;
    rig.cx.update(|window, cx| window.focus(&state.read(cx).focus_handle(cx), cx));
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(4, column as u32), window, cx));
    rig.cx.simulate_input("n");
    rig.until_clocked("the columns", |cx| {
        state.read_with(cx, |s, _| s.completion_menu_state().items.iter().any(|i| i.label == "name"))
    });

    open(&mut rig, &schema);
    marked(&mut rig, &schema, SCHEMA, &["age"]);
}
