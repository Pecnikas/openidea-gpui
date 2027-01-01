//! Build script assists against Maven Central: an outdated version shows "Newer version available" and Alt+Enter
//! writes the newer one; Cmd+B on `libs.ktor.client` opens the catalog at its alias; typing in
//! `"org.jetbrains.kotlinx:kotlinx-coroutines-` offers the artifacts of the local repository
//! (Settings › Maven), which Central's search tops up.
//!
//! `cargo test -p ide-gpui --test jvm gradle_assists_e2e:: -- --ignored --nocapture` (needs Maven Central).

use crate::common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::edit::editor::DocView;
use std::time::Duration;

const CATALOG: &[u8] = b"[versions]\nktor = \"2.3.4\"\n\n[libraries]\nktor-client = { module = \"io.ktor:ktor-client-core\", version.ref = \"ktor\" }\n";
const SCRIPT: &str = "plugins { java }\nrepositories { mavenCentral() }\ndependencies {\n    implementation(libs.ktor.client)\n    implementation(\"org.slf4j:slf4j-api:1.7.36\")\n    implementation(\"org.jetbrains.kotlinx:kotlinx-coroutines-\")\n}\n";

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file)));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn caret(rig: &mut Rig, view: &Entity<DocView>, at: usize) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx)
    });
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
#[ignore = "asks Maven Central"]
fn outdated_versions_catalog_aliases_and_coordinates_in_a_build_script(cx: &mut TestAppContext) {
    // It answers 429 (Too Many Requests) to an address that downloads a lot.
    let versions = "https://repo1.maven.org/maven2/org/slf4j/slf4j-api/maven-metadata.xml";
    if !ide_core::needs::works("maven-central", "curl", &["-fsS", "-o", "/dev/null", versions]) {
        return;
    }
    let files: &[(&str, &[u8])] = &[
        ("settings.gradle.kts", b"rootProject.name = \"shop\"\n"),
        ("gradle/libs.versions.toml", CATALOG),
        ("build.gradle.kts", SCRIPT.as_bytes()),
    ];
    let mut rig = rig_prepared(cx, files, false, |project| {
        // Central's search endpoint is too slow to answer within a keystroke reliably.
        let repo = project.parent().unwrap().join("m2");
        for artifact in ["kotlinx-coroutines-core", "kotlinx-coroutines-test", "kotlinx-serialization-json"] {
            let dir = repo.join("org/jetbrains/kotlinx").join(artifact).join("1.8.1");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{artifact}-1.8.1.pom")), "<project/>").unwrap();
        }
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let settings = format!("[languages.java.maven]\nlocalRepository = {:?}\n", repo.display().to_string());
        std::fs::write(config.join("settings.toml"), settings).unwrap();
    });
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::shell::keymap::bind(cx));
    let view = open(&mut rig, "build.gradle.kts");

    // The hint on 1.7.36.
    rig.until("the versions", |cx| {
        cx.executor().advance_clock(Duration::from_millis(50));
        view.read_with(cx, |v, _| v.updates.items.iter().any(|u| u.package == "org.slf4j:slf4j-api"))
    });
    let update = view.read_with(&rig.cx, |v, _| {
        v.updates.items.iter().find(|u| u.package == "org.slf4j:slf4j-api").cloned().unwrap()
    });
    println!("{update:?}");
    let at = SCRIPT.find("1.7.36").unwrap();
    assert_eq!(update.range, at..at + "1.7.36".len());
    assert!(update.latest.starts_with("2."), "{update:?}");
    let shown = view.read_with(&rig.cx, |v, _| v.diagnostics_at(at + 1));
    assert!(shown.iter().any(|m| m == &format!("Newer version available: {}", update.latest)), "{shown:?}");

    // Alt+Enter, Enter: the newer version is written.
    caret(&mut rig, &view, at + 2);
    rig.cx.simulate_keystrokes("alt-enter");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the fix list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    let titles: Vec<String> = state
        .read_with(&rig.cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect());
    println!("{titles:?}");
    rig.cx.simulate_keystrokes("enter");
    let want = format!("org.slf4j:slf4j-api:{}\"", update.replacement);
    rig.until("the new version", |cx| view.read_with(cx, |v, cx| v.text(cx).contains(&want)));

    // The coordinate being typed completes from the local repository.
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    let at = text.find("kotlinx-coroutines-\"").unwrap() + "kotlinx-coroutines-".len();
    caret(&mut rig, &view, at);
    rig.cx.simulate_keystrokes("c");
    rig.until("the artifacts", |cx| {
        cx.executor().advance_clock(Duration::from_millis(50));
        state.read_with(cx, |s, _| s.completion_menu_state().items.iter().any(|i| i.label == "kotlinx-coroutines-core"))
    });
    let labels: Vec<String> =
        state.read_with(&rig.cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect());
    println!("{labels:?}");
    assert!(labels.iter().all(|l| l.starts_with("kotlinx-coroutines-c")), "{labels:?}");
    rig.cx.simulate_keystrokes("escape");

    // Cmd+B on the accessor opens the catalog at the alias.
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    let at = text.find("libs.ktor.client").unwrap() + "libs.ktor.".len() + 2;
    caret(&mut rig, &view, at);
    rig.cx.simulate_keystrokes(common::GO_TO_DECLARATION);
    let catalog = rig.project().join("gradle/libs.versions.toml");
    let ws = rig.ws.clone();
    rig.until("the catalog", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == catalog))
    });
    let opened = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = opened.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the alias line", |cx| state.read_with(cx, |s, _| s.cursor_position().line == 4));
}
