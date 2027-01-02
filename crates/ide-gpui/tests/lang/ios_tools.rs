//! The iOS Tools window over stand-ins for `fastlane`, `pod`, `bundle` and `swift`, which write down how they were
//! called and print what the real ones do.
#![cfg(unix)]

use crate::common;

use common::{Rig, make_executable, press, rig_with};
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext};
use ide_gpui::lang::native::iostools::IosToolsPanel;
use ide_gpui::shell::workspace::ToolId;
use std::path::{Path, PathBuf};

const FASTFILE: &str = "default_platform(:ios)\n\nplatform :ios do\n  desc \"Ships a beta\"\n  lane :beta do |options|\n    gym(x: options[:build])\n  end\n\n  private_lane :sign do\n  end\nend\n\nlane :lint do\nend\n";
const PODFILE: &str = "platform :ios, '15.0'\n\ntarget 'Demo' do\n  pod 'Net', '~> 5.8.0'\nend\n";
const LOCK: &str = "PODS:\n  - Core (1.1.0)\n  - Net (5.8.0):\n    - Core (~> 1.0)\n\nDEPENDENCIES:\n  - Net (~> 5.8.0)\n\nCOCOAPODS: 1.17.0\n";
const MANIFEST: &str = "// swift-tools-version:6.0\nimport PackageDescription\nlet package = Package(\n  name: \"Kit\",\n  dependencies: [\n    .package(url: \"https://example.com/Nio.git\", from: \"2.0.0\"),\n  ]\n)\n";
const RESOLVED: &str = r#"{"pins":[{"identity":"nio","location":"https://example.com/Nio.git","state":{"revision":"0123456789","version":"2.1.0"}}],"version":3}"#;

fn files() -> Vec<(&'static str, &'static [u8])> {
    vec![
        ("fastlane/Fastfile", FASTFILE.as_bytes()),
        ("fastlane/.env", b"MATCH_PASSWORD=hunter2\n"),
        ("fastlane/Matchfile", b"git_url \"https://secret.example.com\"\n"),
        ("Gemfile", b"gem 'fastlane'\n"),
        ("Podfile", PODFILE.as_bytes()),
        ("Podfile.lock", LOCK.as_bytes()),
        ("Pods/Manifest.lock", LOCK.as_bytes()),
        ("Package.swift", MANIFEST.as_bytes()),
        ("Package.resolved", RESOLVED.as_bytes()),
    ]
}

/// Puts the stand-ins first on the PATH; the log has a line for each call, with the folder it ran in.
fn stand_ins(dir: &Path) -> PathBuf {
    let (bin, log) = (dir.join("bin"), dir.join("calls"));
    std::fs::create_dir_all(&bin).unwrap();
    for tool in ["bundle", "fastlane", "pod", "swift"] {
        let script = format!(
            "#!/bin/sh\necho \"{tool} $*|$(basename \"$PWD\")\" >> '{log}'\ncase \"$*\" in\n\
             outdated*) echo 'The following pod updates are available:'; echo '- Net 5.8.0 -> 5.8.1 (latest version 6.0.0)';;\n\
             'package update --dry-run') echo '~ nio 2.1.0 -> nio 2.2.0';;\n\
             'install') printf '%s' \"$(sed 's/5.8.0)/5.8.1)/' Podfile.lock)\" > Podfile.lock; cp Podfile.lock Pods/Manifest.lock;;\nesac\n",
            log = log.display()
        );
        let path = bin.join(tool);
        std::fs::write(&path, script).unwrap();
        make_executable(&path);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let all = std::iter::once(bin).chain(std::env::split_paths(&path));
    // Each test is a process of its own.
    unsafe { std::env::set_var("PATH", std::env::join_paths(all).unwrap()) };
    log
}

fn shown(rig: &mut Rig) -> Entity<IosToolsPanel> {
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::IosTools, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.ios_tools());
    rig.until("the rows", |cx| panel.read_with(cx, |p, _| !p.visible_rows().is_empty()));
    panel
}

fn rows(rig: &Rig, panel: &Entity<IosToolsPanel>) -> Vec<String> {
    panel.read_with(&rig.cx, |p, _| p.visible_rows())
}

fn menu(rig: &mut Rig, row: &'static str, item: &'static str) {
    press(&mut rig.cx, row, MouseButton::Right, Modifiers::none(), 1);
    press(&mut rig.cx, item, MouseButton::Left, Modifiers::none(), 1);
}

fn called(rig: &mut Rig, log: &Path, line: &str) {
    rig.until(line, |_| std::fs::read_to_string(log).unwrap_or_default().lines().any(|l| l == line));
}

#[gpui_kit::test]
fn the_window_lists_lanes_pods_and_packages_without_running_anything(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let log = stand_ins(dir.path());
    // The project is not trusted: its files are read all the same.
    let mut rig = rig_with(cx, &files());
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.pinned(ToolId::IosTools)), "the project shows the button");
    let panel = shown(&mut rig);
    let found = rows(&rig, &panel);
    assert_eq!(
        found,
        [
            "fastlane | bundle exec",
            "  ios",
            "    beta | Ships a beta",
            "  lint",
            "  Private Lanes",
            "CocoaPods | 1.17.0",
            "  Net | 5.8.0  ~> 5.8.0",
            "  Transitive Dependencies",
            "Swift Packages | Kit",
            "  nio | 2.1.0  2.0.0 \u{2013} Next Major",
        ]
    );
    assert!(!found.join("\n").contains("hunter2") && !found.join("\n").contains("secret"));
    assert!(!log.exists(), "{:?}", std::fs::read_to_string(&log));
}

#[gpui_kit::test]
fn a_lane_runs_through_bundler_from_the_folder_above_fastlane(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let log = stand_ins(dir.path());
    let mut rig = rig_with(cx, &files());
    rig.trust();
    shown(&mut rig);
    press(&mut rig.cx, "ios-row-beta", MouseButton::Left, Modifiers::none(), 1);
    press(&mut rig.cx, "ios-run", MouseButton::Left, Modifiers::none(), 1);
    called(&mut rig, &log, "bundle exec fastlane ios beta|project");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.tool_shown(ToolId::Run)));
    // The same lane is a run configuration.
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the configurations", |cx| run.read_with(cx, |r, _| r.loaded()));
    let lanes: Vec<String> = run.read_with(&rig.cx, |r, _| {
        r.configs().iter().filter(|c| c.kind == "fastlane" && c.detected).map(|c| c.name.clone()).collect()
    });
    assert_eq!(lanes, ["fastlane ios beta", "fastlane lint"]);
}

#[gpui_kit::test]
fn checks_for_updates_show_beside_the_versions_and_an_install_reads_them_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let log = stand_ins(dir.path());
    let mut rig = rig_with(cx, &files());
    rig.trust();
    let panel = shown(&mut rig);
    for (section, outdated) in [
        ("ios-row-CocoaPods", "  Net | 5.8.0  ~> 5.8.0 | -> 5.8.1 (6.0.0)"),
        ("ios-row-Swift Packages", "  nio | 2.1.0  2.0.0 \u{2013} Next Major | -> 2.2.0"),
    ] {
        press(&mut rig.cx, section, MouseButton::Left, Modifiers::none(), 1);
        press(&mut rig.cx, "ios-outdated", MouseButton::Left, Modifiers::none(), 1);
        rig.until(outdated, |cx| panel.read_with(cx, |p, _| p.visible_rows().iter().any(|r| r == outdated)));
    }
    called(&mut rig, &log, "pod outdated --no-ansi|project");
    press(&mut rig.cx, "ios-row-CocoaPods", MouseButton::Left, Modifiers::none(), 1);
    press(&mut rig.cx, "ios-install", MouseButton::Left, Modifiers::none(), 1);
    called(&mut rig, &log, "pod install|project");
    let new = "  Net | 5.8.1  ~> 5.8.0";
    rig.until_clocked("the installed version", |cx| {
        panel.read_with(cx, |p, _| p.visible_rows().iter().any(|r| r == new))
    });
}

#[gpui_kit::test]
fn what_deletes_something_asks_first(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let log = stand_ins(dir.path());
    let mut rig = rig_with(cx, &files());
    rig.trust();
    shown(&mut rig);
    menu(&mut rig, "ios-row-CocoaPods", "ios-menu-Deintegrate");
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).is_open()), "the question");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert!(!log.exists(), "Enter does not answer it");
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(!log.exists());
}

#[gpui_kit::test]
fn a_project_without_these_tools_says_so(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("main.rs", b"fn main() {}\n")]);
    assert!(!rig.ws.read_with(&rig.cx, |w, _| w.pinned(ToolId::IosTools)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::IosTools, cx)));
    rig.until("the message", |cx| cx.debug_bounds("ios-empty").is_some());
}
