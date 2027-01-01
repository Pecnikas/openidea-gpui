//! A loaded Gradle build whose files change outside the editor is read again; an edit saved here only offers that.
#![cfg(unix)]

use crate::common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::lang::jvm::build::gradle::GradlePanel;
use std::time::Duration;

/// Notes each reload in `runs`, takes until `hold` is gone, and reports the root project.
const GRADLEW: &str = r#"#!/bin/sh
echo run >> runs
while [ -e hold ]; do sleep 0.05; done
printf '@openidea-model\t{"path":":","dir":"%s"}\n' "$(pwd -P)"
"#;

fn rig_gradle(cx: &mut TestAppContext) -> (Rig, Entity<GradlePanel>) {
    let mut rig = rig_with(cx, &[("settings.gradle", b"rootProject.name = 'shop'\n"), ("build.gradle", b"\n")]);
    let wrapper = rig.project().join("gradlew");
    std::fs::write(&wrapper, GRADLEW).unwrap();
    ide_core::script::make_executable(&wrapper);
    rig.trust();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.gradle().clone());
    rig.until("the static model", |cx| panel.read_with(cx, |p, _| !p.models().is_empty()));
    (rig, panel)
}

fn runs(rig: &Rig) -> usize {
    std::fs::read_to_string(rig.project().join("runs")).unwrap_or_default().lines().count()
}

fn settled(rig: &mut Rig, panel: &Entity<GradlePanel>, what: &str) {
    rig.until(what, |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        panel.read_with(cx, |p, _| !p.is_syncing() && p.models().iter().all(|m| m.synced_at.is_some() && !m.stale))
    });
}

fn reload(rig: &mut Rig, panel: &Entity<GradlePanel>) {
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(None, cx)));
    settled(rig, panel, "the first reload");
    assert_eq!(runs(rig), 1);
}

#[gpui_kit::test]
fn a_change_outside_the_editor_reloads_a_loaded_build(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_gradle(cx);
    let (script, hold) = (rig.project().join("build.gradle"), rig.project().join("hold"));
    reload(&mut rig, &panel);
    std::fs::write(&hold, "").unwrap();
    std::fs::write(&script, "ext.pulled = 1\n").unwrap();
    rig.until("the automatic reload", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        panel.read_with(cx, |p, _| p.is_syncing())
    });

    // One that comes while the reload runs is loaded after it.
    std::fs::write(&script, "ext.pulled = 2\n").unwrap();
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(100));
        rig.cx.executor().advance_clock(Duration::from_millis(200));
        rig.cx.run_until_parked();
    }
    assert_eq!(runs(&rig), 2, "one reload at a time");
    std::fs::remove_file(&hold).unwrap();
    settled(&mut rig, &panel, "the end of the reloads");
}

#[gpui_kit::test]
fn an_edit_saved_in_the_editor_only_offers_the_reload(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_gradle(cx);
    reload(&mut rig, &panel);
    let script = rig.project().join("build.gradle");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(script.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == script)));
    let editor = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = editor.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_input("ext.typed = 1");
    editor.update(&mut rig.cx, |v, cx| v.save(cx));
    rig.until("the stale model", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        panel.read_with(cx, |p, _| p.models().iter().any(|m| m.stale))
    });
    rig.cx.run_until_parked();
    assert_eq!(runs(&rig), 1);
    assert!(rig.cx.debug_bounds("load-changes").is_some());
}
