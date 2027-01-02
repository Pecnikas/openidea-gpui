//! The sbt tool window over a build whose launcher is a stand-in that prints what the report plugin does.
#![cfg(unix)]

use crate::common;

use common::rig_with;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::lang::jvm::build::sbt::SbtPanel;
use ide_gpui::shell::workspace::ToolId;
use std::os::unix::fs::PermissionsExt;

const FILES: &[(&str, &[u8])] = &[
    ("build.sbt", b"lazy val core = project\nlazy val root = (project in file(\".\")).aggregate(core)\n"),
    ("project/build.properties", b"sbt.version=1.10.7\n"),
    ("sbt", b"#!/bin/sh\nexit 1\n"),
];

fn launcher(rig: &common::Rig, script: &str) {
    let file = rig.project().join("sbt");
    std::fs::write(&file, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn rig_sbt(cx: &mut TestAppContext) -> (common::Rig, Entity<SbtPanel>) {
    let mut rig = rig_with(cx, FILES);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Sbt, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.sbt().clone());
    rig.until("the builds", |cx| panel.read_with(cx, |p, _| p.builds().is_some_and(|b| b.len() == 1)));
    (rig, panel)
}

fn click(rig: &mut common::Rig, selector: &'static str) {
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).expect(selector).center();
    rig.cx.simulate_click(at, Default::default());
}

fn reload(rig: &mut common::Rig, panel: &Entity<SbtPanel>) {
    rig.cx.run_until_parked();
    let button = rig.cx.debug_bounds("sbt-reload").expect("Reload").center();
    rig.cx.simulate_click(button, Default::default());
    rig.until("the reload", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
}

#[gpui_kit::test]
fn a_reload_brings_the_projects_and_libraries_sbt_reports(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_sbt(cx);
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.pinned(ToolId::Sbt)), "an sbt project shows the button");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let rows = panel.read_with(&rig.cx, |p, cx| p.visible_rows(cx));
    assert!(rows.contains(&"  core".to_owned()) && rows.contains(&"      compile".to_owned()), "{rows:#?}");
    assert!(!rows.iter().any(|r| r.trim() == "Dependencies"), "sbt was not asked yet");
    let row = panel.read_with(&rig.cx, |p, cx| p.rows(cx).into_iter().filter(|r| r.label == "test").nth(1).unwrap());
    let config = panel.read_with(&rig.cx, |p, cx| p.config(&row.key, cx)).unwrap();
    assert_eq!((config.command.as_str(), config.args.as_slice()), ("./sbt", ["core/test".to_owned()].as_slice()));

    let base = rig.project();
    let report = serde_json::json!({
        "id": "core", "base": base.join("core"), "mainSrc": [], "testSrc": [], "mainRes": [], "testRes": [],
    });
    let libraries = serde_json::json!({ "id": "core", "dependencies": [{ "group": "org.typelevel", "name": "cats", "version": "2.12.0" }] });
    launcher(
        &rig,
        &format!("cat <<'END'\n[info] loading\n@openidea-model\t{report}\n@openidea-deps\t{libraries}\nEND"),
    );
    reload(&mut rig, &panel);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.error().map(str::to_owned)), None);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let rows = panel.read_with(&rig.cx, |p, cx| p.visible_rows(cx));
    assert!(rows.contains(&"      org.typelevel:cats:2.12.0".to_owned()), "{rows:#?}");
}

#[gpui_kit::test]
fn a_changed_build_file_offers_the_reload_and_a_failure_is_shown(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_sbt(cx);
    launcher(&rig, "echo '/p/build.sbt:3: error: not found: value x'; exit 1");
    reload(&mut rig, &panel);
    let error = panel.read_with(&rig.cx, |p, _| p.error().unwrap_or_default().to_owned());
    assert!(error.contains("not found: value x"), "{error}");

    let file = rig.project().join("build.sbt");
    std::fs::write(&file, "lazy val core = project\nlazy val extra = project\n").unwrap();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.trusted(cx)));
    let changes = rig.ws.read_with(&rig.cx, |w, _| w.load_changes().clone());
    rig.until("the offer", |cx| changes.read_with(cx, |c, _| c.of(&file).is_some()));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    rig.until("the banner", |cx| cx.debug_bounds("load-changes").is_some());
    let button = rig.cx.debug_bounds("load-changes").unwrap().center();
    rig.cx.simulate_click(button, Default::default());
    rig.cx.run_until_parked();
    assert!(changes.read_with(&rig.cx, |c, _| c.of(&file).is_none()), "Load sbt Changes reloads");
}

#[gpui_kit::test]
fn an_unsaved_build_file_offers_the_reload_which_saves_it_first(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_sbt(cx);
    let file = rig.project().join("build.sbt");
    let report = serde_json::json!({
        "id": "core", "base": rig.project().join("core"), "mainSrc": [], "testSrc": [], "mainRes": [], "testRes": [],
    });
    // Tells what the build file held when sbt read it.
    launcher(&rig, &format!("cat build.sbt > seen\ncat <<'END'\n@openidea-model\t{report}\nEND"));
    reload(&mut rig, &panel);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("load-changes").is_none(), "nothing changed");

    let editor = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = editor.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_input("// typed ");
    rig.until("the banner", |cx| cx.debug_bounds("load-changes").is_some());
    assert!(!std::fs::read_to_string(&file).unwrap().contains("typed"), "not saved by the offer");
    click(&mut rig, "load-changes");
    let seen = rig.project().join("seen");
    rig.until("a reload of the saved text", |_| std::fs::read_to_string(&seen).is_ok_and(|t| t.contains("// typed ")));
    rig.until("the end of the reload", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    assert!(!editor.read_with(&rig.cx, |v, _| v.is_dirty()));
    rig.until("the offer to go", |cx| cx.debug_bounds("load-changes").is_none());
}

#[gpui_kit::test]
fn a_build_elsewhere_is_linked_and_unlinked_after_a_question(cx: &mut TestAppContext) {
    let elsewhere = tempfile::tempdir().unwrap();
    let elsewhere = dunce::canonicalize(elsewhere.path()).unwrap();
    std::fs::create_dir_all(elsewhere.join("tools")).unwrap();
    std::fs::write(elsewhere.join("tools/build.sbt"), "").unwrap();
    let (mut rig, panel) = rig_sbt(cx);
    let count = |cx: &gpui_kit::VisualTestContext| panel.read_with(cx, |p, _| p.builds().map_or(0, <[_]>::len));

    rig.cx.run_until_parked();
    let button = rig.cx.debug_bounds("sbt-link").expect("Link sbt Projects").center();
    rig.cx.simulate_click(button, Default::default());
    let picked = elsewhere.join("tools/build.sbt");
    rig.cx.simulate_path_prompt_response(move |_| Some(vec![picked]));
    rig.until("the linked build", |cx| count(cx) == 2);

    let ask = |rig: &mut common::Rig| {
        rig.cx.run_until_parked();
        let row = rig.cx.debug_bounds("sbt-row-tools").expect("the linked build's row").center();
        rig.cx.simulate_mouse_down(row, gpui_kit::MouseButton::Right, Default::default());
        rig.cx.run_until_parked();
        click(rig, "sbt-menu-5");
        rig.cx.run_until_parked();
    };
    ask(&mut rig);
    click(&mut rig, "prompt-choice-1");
    rig.cx.run_until_parked();
    assert_eq!(count(&rig.cx), 2, "Cancel keeps the link");
    ask(&mut rig);
    click(&mut rig, "prompt-choice-0");
    rig.until("the unlinked build", |cx| count(cx) == 1);
    assert!(elsewhere.join("tools/build.sbt").is_file(), "the files stay");
}
