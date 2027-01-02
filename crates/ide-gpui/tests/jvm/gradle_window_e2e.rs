//! The Gradle tool window against a real Gradle (the `gradle` on `PATH`, 8.x): a multi-module build with an included
//! build lists its modules and tasks, a task runs in the Run window, Offline adds `--offline` to the next run, and Reload
//! picks up a module added to `settings.gradle.kts`.
//!
//! `cargo test -p ide-gpui --test jvm gradle_window_e2e:: -- --ignored --nocapture` (needs `gradle` and a JDK; the first run
//! downloads nothing but Gradle's own startup).

use crate::common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_gpui::shell::workspace::ToolId;

const FILES: &[(&str, &[u8])] = &[
    ("settings.gradle.kts", b"rootProject.name = \"shop\"\ninclude(\":app\", \":core\")\nincludeBuild(\"lib\")\n"),
    ("build.gradle.kts", b""),
    ("app/build.gradle.kts", b"plugins { java }\n"),
    ("app/src/main/java/shop/App.java", b"package shop;\npublic class App {}\n"),
    ("core/build.gradle.kts", b"plugins { java }\n"),
    ("lib/settings.gradle.kts", b"rootProject.name = \"lib\"\ninclude(\":util\")\n"),
    ("lib/build.gradle.kts", b""),
    ("lib/util/build.gradle.kts", b"plugins { java }\n"),
];

#[gpui_kit::test]
#[ignore = "runs a real Gradle"]
fn the_gradle_window_lists_runs_and_reloads_a_real_build(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, FILES);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Gradle, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.gradle().clone());
    rig.until("the static model", |cx| panel.read_with(cx, |p, _| !p.models().is_empty()));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(None, cx)));
    rig.until("the sync", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    let error = panel.read_with(&rig.cx, |p, _| p.error().map(str::to_owned));
    assert_eq!(error, None);
    let synced = panel.read_with(&rig.cx, |p, _| p.models().iter().all(|m| m.synced_at.is_some()));
    assert!(synced, "the build was read from Gradle");

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let rows = panel.read_with(&rig.cx, |p, cx| p.visible_rows(cx));
    println!("{}", rows.join("\n"));
    let at = |name: &str| rows.iter().find(|r| r.trim() == name).map(|r| r.len() - r.trim_start().len());
    assert_eq!(at("shop"), Some(0));
    assert_eq!(at("app"), Some(2), "a module under the root");
    assert_eq!(at("core"), Some(2));
    assert_eq!(at("lib"), Some(2), "the included build nested under the root");
    assert_eq!(at("util"), Some(4), "the module of the included build under it");
    assert!(rows.iter().any(|r| r.trim() == "build"), "the build task group");
    assert!(rows.iter().any(|r| r.trim() == "test"), "the test task");

    // Double-click on `test` of `:app` runs it in the Run window.
    let key = panel.read_with(&rig.cx, |p, cx| p.task_key(":app", "test", cx)).expect("the test task of :app");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.run_row(&key, cx)));
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the test run", |cx| run.read_with(cx, |r, _| r.exit_code(0).is_some_and(|c| c.is_some())));
    let text = run.read_with(&rig.cx, |r, cx| r.view(0).unwrap().read(cx).text());
    println!("{text}");
    assert!(text.contains(":app:test"), "{text}");
    assert!(text.contains("BUILD SUCCESSFUL"), "{text}");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.exit_code(0)), Some(Some(0)));
    let open = rig.ws.read_with(&rig.cx, |w, _| w.open_tools().1);
    assert_eq!(open, Some(ToolId::Run));

    // Offline: the next run passes `--offline`.
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_offline(true, cx)));
    rig.until("the Offline work setting", |cx| panel.read_with(cx, |p, _| p.options().offline));
    let saved = rig.project().join(".openidea/settings.toml");
    assert!(std::fs::read_to_string(&saved).unwrap_or_default().contains("offline = true"), "a project setting");
    let config = panel.read_with(&rig.cx, |p, cx| p.config_of(&key, cx)).unwrap();
    assert_eq!(config.args, [":app:test", "--offline"]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.run_row(&key, cx)));
    rig.until("the offline run", |cx| {
        run.read_with(cx, |r, cx| {
            (0..r.tab_count()).any(|t| {
                r.exit_code(t).is_some_and(|c| c.is_some()) && r.view(t).unwrap().read(cx).text().contains("--offline")
            })
        })
    });

    // A module added to settings.gradle.kts shows after Reload.
    let project = rig.project();
    std::fs::write(
        project.join("settings.gradle.kts"),
        "rootProject.name = \"shop\"\ninclude(\":app\", \":core\", \":api\")\nincludeBuild(\"lib\")\n",
    )
    .unwrap();
    std::fs::create_dir_all(project.join("api")).unwrap();
    std::fs::write(project.join("api/build.gradle.kts"), "plugins { java }\n").unwrap();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(None, cx)));
    rig.until("the second sync", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    rig.until("the new module", |cx| panel.read_with(cx, |p, cx| p.visible_rows(cx).iter().any(|r| r.trim() == "api")));
}
