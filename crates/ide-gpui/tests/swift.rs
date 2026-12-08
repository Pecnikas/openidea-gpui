//! Swift packages with the real toolchain: gutter test runs and their tree, and Rerun Failed.
//! Skipped without `swift`.

mod common;

use common::Rig;
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::run::Run;
use ide_gpui::targets::{self, Kind, Target};
use ide_gpui::testtree::TestPanel;
use std::path::{Path, PathBuf};

fn has_swift() -> bool {
    let found = ide_core::process::find_executable("swift", &ide_core::tool_path::search_path()).is_some();
    if !found {
        println!("SKIPPED: swift is not installed on this machine");
    }
    found
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == ".build" || name == ".swiftpm" {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to.join(&name));
        } else {
            std::fs::copy(entry.path(), to.join(&name)).unwrap();
        }
    }
}

/// A trusted window on a copy of `fixtures/swiftpm-app`; returns its canonical folder.
fn tally(cx: &mut TestAppContext) -> (Rig, PathBuf) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app");
    let mut rig = common::rig_prepared(cx, &[], false, |project| copy_dir(&fixture, project));
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    (rig, root)
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

/// The gutter target of the file `rel` whose test path ends with `name`.
fn target(root: &Path, rel: &str, name: &str) -> Target {
    let text = std::fs::read_to_string(root.join(rel)).unwrap();
    let found = targets::find(rel, &text);
    found
        .iter()
        .find(|t| t.path.last().is_some_and(|n| n == name))
        .cloned()
        .unwrap_or_else(|| panic!("no target {name} in {found:?}"))
}

fn gutter_config(root: &Path, rel: &str, name: &str) -> ide_run::RunConfig {
    targets::config(&target(root, rel, name), &root.join(rel), rel).expect("a configuration")
}

fn wait_exit(rig: &mut Rig, run: &Entity<Run>, tab: usize) -> Option<i32> {
    let r = run.clone();
    rig.until("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some()));
    run.read_with(&rig.cx, |r, _| r.exit_code(tab).unwrap())
}

fn panel(rig: &mut Rig, run: &Entity<Run>, tab: usize) -> Entity<TestPanel> {
    run.read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"))
}

fn wait_counts(rig: &mut Rig, panel: &Entity<TestPanel>, passed: u32, failed: u32) {
    let p = panel.clone();
    rig.until("the results", |cx| {
        p.read_with(cx, |p, _| {
            let c = p.counts();
            c.passed == passed && c.failed == failed
        })
    });
}

#[gpui_kit::test]
fn gutter_test_runs_fill_the_tree_and_rerun_failed_runs_only_the_failure(cx: &mut TestAppContext) {
    if !has_swift() {
        return;
    }
    let (mut rig, root) = tally(cx);
    let run = run(&rig);

    // XCTest: the class from its gutter icon, with the failing test switched on.
    let xctests = "Tests/TallyTests/TallyXCTests.swift";
    let mut config = gutter_config(&root, xctests, "TallyXCTests");
    assert_eq!(config.args, ["test", "--filter", r"\.TallyXCTests\b"]);
    config.env.insert("OPENIDEA_FAIL".into(), "1".into());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
    assert_eq!(wait_exit(&mut rig, &run, 0), Some(1));
    let tree = panel(&mut rig, &run, 0);
    wait_counts(&mut rig, &tree, 2, 1);
    let failed = tree.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed, [["TallyTests", "TallyXCTests", "testDeliberatelyFails"]]);

    let rerun = ide_gpui::testtree::rerun_failed(&config, &failed).expect("a rerun");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(rerun, cx)));
    let tab = run.read_with(&rig.cx, |r, _| r.tab_count()) - 1;
    assert_eq!(wait_exit(&mut rig, &run, tab), Some(1));
    let tree = panel(&mut rig, &run, tab);
    wait_counts(&mut rig, &tree, 0, 1);

    // Swift Testing: a suite, its display-named test and the console without the event stream's JSON.
    let swift_tests = "Tests/TallyTests/TallySwiftTests.swift";
    let mut config = gutter_config(&root, swift_tests, "TallySuite");
    config.env.insert("OPENIDEA_FAIL".into(), "1".into());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    let tab = run.read_with(&rig.cx, |r, _| r.tab_count()) - 1;
    assert_eq!(wait_exit(&mut rig, &run, tab), Some(1));
    let tree = panel(&mut rig, &run, tab);
    wait_counts(&mut rig, &tree, 2, 1);
    let failed = tree.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed, [["TallyTests", "TallySuite", "deliberatelyFails()"]]);
    let console = run.read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default());
    assert!(!console.contains("{\"kind\""), "{console}");
    assert!(console.contains("deliberatelyFails"), "{console}");
}
