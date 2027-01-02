//! jOOQ on a copy of `fixtures/kotlin-jooq` with a stand-in for Gradle: Related Symbol from generated names to their
//! migrations, and Regenerate jOOQ Sources.
#![cfg(unix)]

use crate::common;

use common::{Rig, rig_prepared};
use gpui_kit::TestAppContext;
use ide_gpui::code::lsp::{GotoRelated, IntelEvent};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Reports the model with the tasks of the file `tasks`; notes what else it is asked to run in `ran`.
const GRADLEW: &str = r#"#!/bin/sh
for a in "$@"; do case "$a" in *jooq*|*Jooq*) echo "$a" >> ran; exit 0;; esac; done
root=$(pwd -P)
printf '@openidea-model\t{"path":":","dir":"%s","sourceSets":[{"name":"main","test":false,"src":["%s/src/main/kotlin","%s/src/generated/kotlin"]}]}\n' "$root" "$root" "$root"
cat tasks
"#;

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

fn shop(cx: &mut TestAppContext, tasks: &str) -> Rig {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kotlin-jooq");
    let mut rig = rig_prepared(cx, &[], false, |project| {
        copy_dir(&fixture, project);
        std::fs::write(project.join("tasks"), tasks).unwrap();
        std::fs::write(project.join("gradlew"), GRADLEW).unwrap();
        ide_core::script::make_executable(&project.join("gradlew"));
    });
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    rig.trust();
    rig
}

fn until(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    rig.until(what, |cx| {
        cx.executor().advance_clock(Duration::from_millis(100));
        done(cx)
    });
}

fn load_build(rig: &mut Rig) {
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.gradle().clone());
    until(rig, "the static model", |cx| panel.read_with(cx, |p, _| !p.models().is_empty()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(None, cx)));
    until(rig, "the reload", |cx| {
        panel.read_with(cx, |p, _| !p.is_syncing() && p.models().iter().all(|m| m.synced_at.is_some()))
    });
}

fn put_caret(rig: &mut Rig, file: &Path, before: &str, name: &str) {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.to_path_buf(), None, window, cx)));
    let (ws, want) = (rig.ws.clone(), file.to_path_buf());
    until(rig, "the file", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    let at = text.find(&format!("{before}{name}")).unwrap() + before.len() + 1;
    let line = text[..at].matches('\n').count() as u32;
    let col = (at - text[..at].rfind('\n').map_or(0, |i| i + 1)) as u32;
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(line, col), window, cx);
        s.focus(window, cx);
    });
}

/// The title of the last chooser and its rows.
type Picked = Rc<RefCell<Option<(String, Vec<String>)>>>;

#[gpui_kit::test]
fn related_symbol_goes_from_generated_names_to_their_migrations(cx: &mut TestAppContext) {
    let mut rig = shop(cx, "");
    load_build(&mut rig);
    let picked: Picked = Rc::default();
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let sink = picked.clone();
    let _listen = rig.cx.update(|_, cx| {
        cx.subscribe(&intel, move |_, e: &IntelEvent, _| {
            if let IntelEvent::PickItems(title, items) = e {
                *sink.borrow_mut() = Some((title.clone(), items.iter().map(|i| i.label.clone()).collect()));
            }
        })
    });
    let source = rig.project().join("src/main/kotlin/com/example/orders/OrderRepository.kt");
    for (before, name, expected) in [
        (
            ".from(",
            "ORDERS",
            &["V1__create_orders.sql", "V2__add_status.sql", "V3__rename.sql", "V4__add_note.sql"][..],
        ),
        ("tx.insertInto(", "ORDER_ITEMS", &["V1__create_orders.sql", "V3__rename.sql"]),
        ("ORDERS.CUSTOMER, ORDERS.", "TOTAL", &["V1__create_orders.sql", "V3__rename.sql"]),
    ] {
        put_caret(&mut rig, &source, before, name);
        picked.borrow_mut().take();
        rig.cx.dispatch_action(GotoRelated);
        let p = picked.clone();
        until(&mut rig, name, move |_| p.borrow().is_some());
        let (title, labels) = picked.borrow().clone().unwrap();
        assert_eq!(title, "Related Symbol");
        assert_eq!(labels, expected, "{name}");
        rig.cx.simulate_keystrokes("escape");
    }
    // One migration opens right away.
    for (before, name, file, line) in [
        ("ORDERS.TOTAL, ORDERS.", "STATUS", "V2__add_status.sql", 0),
        ("DSL.table(\"", "order_totals", "R__view.sql", 0),
    ] {
        put_caret(&mut rig, &source, before, name);
        rig.cx.dispatch_action(GotoRelated);
        let (ws, want) = (rig.ws.clone(), rig.project().join("src/main/resources/db/migration").join(file));
        until(&mut rig, file, move |cx| {
            ws.read_with(cx, |w, cx| {
                w.active_editor(cx).is_some_and(|v| {
                    let v = v.read(cx);
                    let s = v.state.read(cx);
                    v.path == want && ide_gpui::code::lsp::pos_at(s.text(), s.cursor()).line == line
                })
            })
        });
    }
    // Any other name has none.
    put_caret(&mut rig, &source, "val ", "status");
    rig.cx.dispatch_action(GotoRelated);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    until(&mut rig, "the message", move |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|n| n.text == "No related symbols found"))
    });
}

fn ran(rig: &Rig) -> Vec<String> {
    let text = std::fs::read_to_string(rig.project().join("ran")).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

/// Lets the app work for a while, to see that something does not happen.
fn idle(rig: &mut Rig) {
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
    }
}

#[gpui_kit::test]
fn regenerate_runs_the_only_code_generation_task(cx: &mut TestAppContext) {
    let mut rig = shop(cx, "Jooq tasks\n----------\njooqCodegen - jOOQ code generation for all executions\n\n");
    load_build(&mut rig);
    idle(&mut rig);
    assert_eq!(ran(&rig), Vec::<String>::new(), "nothing runs on its own");
    rig.cx.dispatch_action(ide_gpui::lang::jvm::jooq::RegenerateJooqSources);
    let marks: PathBuf = rig.project().join("ran");
    until(&mut rig, "the task", move |_| marks.exists());
    assert_eq!(ran(&rig), [":jooqCodegen"]);
}

#[gpui_kit::test]
fn regenerate_asks_which_of_several_tasks_and_says_when_there_is_none(cx: &mut TestAppContext) {
    let mut rig =
        shop(cx, "Jooq tasks\n----------\njooqCodegen - all executions\njooqCodegenMain - main execution\n\n");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.gradle().clone());
    until(&mut rig, "the static model", |cx| panel.read_with(cx, |p, _| !p.models().is_empty()));
    let known = panel.read_with(&rig.cx, |p, _| p.models().iter().any(|m| m.synced_at.is_some()));
    if !known {
        rig.cx.dispatch_action(ide_gpui::lang::jvm::jooq::RegenerateJooqSources);
        let o = overlay.clone();
        until(&mut rig, "the offer", move |cx| {
            o.read_with(cx, |o, _| {
                o.log().iter().any(|n| {
                    n.text == "No jOOQ code generation task found in the Gradle projects."
                        && n.actions.iter().any(|(label, _)| *label == "Reload All Gradle Projects")
                })
            })
        });
    }
    load_build(&mut rig);
    rig.cx.dispatch_action(ide_gpui::lang::jvm::jooq::RegenerateJooqSources);
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    let q = quick.clone();
    until(&mut rig, "the chooser", move |cx| q.read_with(cx, |q, _| q.items().len() == 2));
    let labels = quick.read_with(&rig.cx, |q, _| q.items().iter().map(|i| i.label.clone()).collect::<Vec<_>>());
    assert_eq!(labels, ["jooqCodegen", "jooqCodegenMain"]);
    assert_eq!(ran(&rig), Vec::<String>::new());
    rig.cx.simulate_keystrokes("down enter");
    let marks: PathBuf = rig.project().join("ran");
    until(&mut rig, "the chosen task", move |_| marks.exists());
    assert_eq!(ran(&rig), [":jooqCodegenMain"]);
}

fn active_banner(rig: &Rig) -> Option<Vec<String>> {
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let stale = view.read_with(&rig.cx, |v, _| v.jooq_stale.clone())?;
    stale.read_with(&rig.cx, |s, _| s.found().map(<[String]>::to_vec))
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_banner_offers_to_regenerate_classes_behind_the_migrations(cx: &mut TestAppContext) {
    let mut rig = shop(cx, "Jooq tasks\n----------\njooqCodegen - jOOQ code generation for all executions\n\n");
    load_build(&mut rig);
    let migrations = rig.project().join("src/main/resources/db/migration");
    let class = rig.project().join("src/generated/kotlin/com/example/orders/db/tables/Orders.kt");
    let shown = |rig: &mut Rig, file: &Path, word: &str| {
        put_caret(rig, file, "", word);
        let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
        until(rig, "the banner", move |cx| {
            let stale = view.read_with(cx, |v, _| v.jooq_stale.clone()).unwrap();
            stale.read_with(cx, |s, _| s.found().is_some())
        });
        assert_eq!(active_banner(rig), Some(vec!["orders.note".to_owned()]), "{word}");
    };
    shown(&mut rig, &migrations.join("V4__add_note.sql"), "alter");
    shown(&mut rig, &class, "Orders");
    // Nothing is behind the first migration.
    put_caret(&mut rig, &migrations.join("V1__create_orders.sql"), "", "create");
    idle(&mut rig);
    assert_eq!(active_banner(&rig), None);

    put_caret(&mut rig, &class, "", "Orders");
    click(&mut rig, "jooq-stale-regenerate");
    let marks = rig.project().join("ran");
    until(&mut rig, "the task", move |_| marks.exists());
    assert_eq!(ran(&rig), [":jooqCodegen"]);

    // The banner goes once the classes have the column.
    let text = std::fs::read_to_string(&class).unwrap();
    let note = "    val NOTE: TableField<OrdersRecord, String?> = createField(DSL.name(\"note\"), SQLDataType.VARCHAR(500), this, \"\")\n";
    let at = text.find("    constructor()").unwrap();
    std::fs::write(&class, format!("{}{note}{}", &text[..at], &text[at..])).unwrap();
    let files = vec![class.clone().into()];
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    backend.emit(ide_core::IdeEvent::FsChanged {
        created: Vec::new(),
        modified: files,
        removed: Vec::new(),
        ignore_rules: Vec::new(),
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    until(&mut rig, "the banner to go", move |cx| {
        let stale = view.read_with(cx, |v, _| v.jooq_stale.clone()).unwrap();
        stale.read_with(cx, |s, _| s.found().is_none())
    });
}

/// The source folder of the classes is only known from the build.
#[gpui_kit::test]
fn the_banner_comes_to_an_open_file_when_the_build_is_loaded(cx: &mut TestAppContext) {
    let mut rig = shop(cx, "");
    let migration = rig.project().join("src/main/resources/db/migration/V4__add_note.sql");
    put_caret(&mut rig, &migration, "", "alter");
    idle(&mut rig);
    assert_eq!(active_banner(&rig), None);
    load_build(&mut rig);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    until(&mut rig, "the banner", move |cx| {
        let stale = view.read_with(cx, |v, _| v.jooq_stale.clone()).unwrap();
        stale.read_with(cx, |s, _| s.found().is_some())
    });
    assert_eq!(active_banner(&rig), Some(vec!["orders.note".to_owned()]));
}

#[gpui_kit::test]
fn the_end_of_a_run_is_one_question_for_all_open_files(cx: &mut TestAppContext) {
    let mut rig = shop(cx, "");
    load_build(&mut rig);
    let migrations = rig.project().join("src/main/resources/db/migration");
    let mut views = Vec::new();
    for (name, word) in [("V1__create_orders.sql", "create"), ("V4__add_note.sql", "alter")] {
        put_caret(&mut rig, &migrations.join(name), "", word);
        views.push(rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap());
    }
    let class = rig.project().join("src/generated/kotlin/com/example/orders/db/tables/Orders.kt");
    put_caret(&mut rig, &class, "", "Orders");
    views.push(rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap());
    let found = |views: &[gpui_kit::Entity<_>], cx: &gpui_kit::VisualTestContext| -> Vec<bool> {
        views
            .iter()
            .map(|v: &gpui_kit::Entity<ide_gpui::edit::editor::DocView>| {
                v.read_with(cx, |v, cx| v.jooq_stale.as_ref().unwrap().read(cx).found().is_some())
            })
            .collect()
    };
    let all = views.clone();
    until(&mut rig, "the banners", move |cx| found(&all, cx) == [false, true, true]);
    idle(&mut rig);
    let stale = views[0].read_with(&rig.cx, |v, _| v.jooq_stale.clone()).unwrap();
    let checks = stale.read_with(&rig.cx, |s, _| s.checks().clone());
    let before = checks.read_with(&rig.cx, |c, _| c.asked());

    // Generated by something else than the IDE, in a folder that is not watched.
    std::fs::remove_file(&class).unwrap();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    backend.emit(ide_core::IdeEvent::RunExited { run: ide_core::RunId(77), code: Some(0) });
    let all = views.clone();
    until(&mut rig, "the banners to go", move |cx| found(&all, cx) == [false, false, false]);
    idle(&mut rig);
    let asked = checks.read_with(&rig.cx, |c, _| c.asked()) - before;
    // The removed file is an event of its own when its folder is watched.
    assert!((1..=2).contains(&asked), "{asked} questions for three files");
}

#[gpui_kit::test]
fn an_ignored_difference_is_not_shown_again(cx: &mut TestAppContext) {
    let mut rig = shop(cx, "");
    load_build(&mut rig);
    let migration = rig.project().join("src/main/resources/db/migration/V4__add_note.sql");
    let class = rig.project().join("src/generated/kotlin/com/example/orders/db/tables/Orders.kt");
    put_caret(&mut rig, &migration, "", "alter");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    until(&mut rig, "the banner", move |cx| {
        let stale = view.read_with(cx, |v, _| v.jooq_stale.clone()).unwrap();
        stale.read_with(cx, |s, _| s.found().is_some())
    });
    click(&mut rig, "jooq-stale-ignore");
    assert_eq!(active_banner(&rig), None);
    put_caret(&mut rig, &class, "", "Orders");
    idle(&mut rig);
    assert_eq!(active_banner(&rig), None);
}

#[gpui_kit::test]
fn related_symbol_shows_the_column_in_a_connected_database(cx: &mut TestAppContext) {
    use ide_gpui::database::db::Node;
    let mut rig = shop(cx, "");
    load_build(&mut rig);
    let file = rig.project().join("app.db");
    let made = std::process::Command::new("python3")
        .args(["-c", "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute(sys.argv[2]); c.commit()"])
        .arg(&file)
        .arg("create table orders(id integer, status text)")
        .status()
        .unwrap();
    assert!(made.success());
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.add_sqlite(file, cx)));
    let p = panel.clone();
    until(&mut rig, "the connection", move |cx| p.read_with(cx, |p, _| !p.connected.is_empty()));
    let id = panel.read_with(&rig.cx, |p, _| p.sources[0].id.clone());

    let source = rig.project().join("src/main/kotlin/com/example/orders/OrderRepository.kt");
    put_caret(&mut rig, &source, "ORDERS.TOTAL, ORDERS.", "STATUS");
    rig.cx.dispatch_action(GotoRelated);
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    let q = quick.clone();
    until(&mut rig, "the chooser", move |cx| q.read_with(cx, |q, _| q.items().len() == 2));
    let labels = quick.read_with(&rig.cx, |q, _| q.items().iter().map(|i| i.label.clone()).collect::<Vec<_>>());
    assert_eq!(labels, ["V2__add_status.sql", "orders.status"]);
    rig.cx.simulate_keystrokes("down enter");
    let column = Node::Column(id, "main".into(), "orders".into(), "status".into());
    until(&mut rig, "the column", move |cx| panel.read_with(cx, |p, _| p.selection() == std::slice::from_ref(&column)));
}
