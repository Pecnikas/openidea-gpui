//! Throwaway, never merged: what issues 281 and 282 ask to see on a Mac. `cargo test -p ide-gpui --test mac_check`.
#![cfg(unix)]

mod common;

use common::Rig;
use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use ide_gpui::debug::Debugger;
use ide_gpui::run::Run;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const SLOW: Duration = Duration::from_secs(900);
const BUNDLE: &str = "com.example.Counter";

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

/// The `apple-app` template made as "Counter" for iOS, changed by `edit`, opened and trusted.
fn project(cx: &mut TestAppContext, edit: impl FnOnce(&Path)) -> (Rig, PathBuf) {
    let made = tempfile::tempdir().unwrap();
    let values = [("platform", "ios"), ("testing", "none")];
    let req = ide_scaffold::CreateRequest {
        generator: "apple-app".into(),
        location: made.path().to_path_buf().into(),
        name: "Counter".into(),
        git: false,
        values: values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        tool_dirs: Vec::new(),
    };
    let dir = ide_scaffold::create(&req, &ide_core::CancellationToken::new(), &|_| {}).unwrap();
    let mut rig = common::rig_prepared(cx, &[], false, |project| {
        copy_dir(&dir, project);
        edit(project);
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    (rig, root)
}

/// Like `Rig::until_clocked`, for builds and simulators.
fn until_slow(rig: &mut Rig, what: &str, limit: Duration, mut done: impl FnMut(&mut VisualTestContext) -> bool) -> bool {
    let (start, mut last) = (Instant::now(), Instant::now());
    while !done(&mut rig.cx) {
        if start.elapsed() > limit {
            println!("timed out after {limit:?}: {what}; the IDE said {:?}", said(rig));
            return false;
        }
        let now = Instant::now();
        rig.cx.executor().advance_clock((now - last).min(Duration::from_millis(50)));
        last = now;
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("[{:.1?}] {what}", start.elapsed());
    true
}

fn said(rig: &Rig) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.to_string()).collect())
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn debugger(rig: &Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

fn line_of(file: &Path, needle: &str) -> u32 {
    let text = std::fs::read_to_string(file).unwrap();
    text.lines().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle} in {}", file.display())) as u32
}

fn toggle(rig: &mut Rig, file: &Path, line: u32) {
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(file, line, cx)));
}

fn output(program: &str, args: &[&str]) -> String {
    let out = Command::new(program).args(args).output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The app in the booted simulator's launchd and among this Mac's processes (zombies left out).
fn app_processes() -> (Vec<String>, Vec<String>) {
    let jobs = output("xcrun", &["simctl", "spawn", "booted", "launchctl", "list"]);
    let ps = output("ps", &["-axo", "pid=,stat=,comm="]);
    (
        jobs.lines().filter(|l| l.contains(BUNDLE)).map(str::to_owned).collect(),
        ps.lines()
            .filter(|l| l.ends_with("Counter.app/Counter") && !l.split_whitespace().nth(1).unwrap().starts_with('Z'))
            .map(str::to_owned)
            .collect(),
    )
}

fn stop_and_look(rig: &mut Rig, when: &str) {
    let dbg = debugger(rig);
    let before = app_processes();
    println!("before Stop ({when}): launchctl {:?}, ps {:?}", before.0, before.1);
    assert!(!before.0.is_empty() && !before.1.is_empty(), "the app is not seen running: {before:?}");
    let start = Instant::now();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    rig.until("the session to end", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
    let runs = run(rig);
    rig.until("the app's run to end", |cx| {
        runs.read_with(cx, |r, _| r.exit_code(r.tab_count() - 1).is_some())
    });
    println!("Stop ended the session and the run in {:.1?}", start.elapsed());
    let after = app_processes();
    println!("after Stop ({when}): launchctl {:?}, ps {:?}", after.0, after.1);
    assert!(after.1.is_empty(), "the app still runs: {after:?}");
    assert!(after.0.is_empty(), "the simulator still lists the app: {after:?}");
}

/// Issue 281: a breakpoint in a SwiftUI view's `body`; Stop ends the session and the app, held or running.
#[gpui_kit::test]
fn a_breakpoint_in_a_views_body_stops_on_the_simulator_and_stop_ends_the_app(cx: &mut TestAppContext) {
    let (mut rig, root) = project(cx, |_| {});
    let runs = run(&rig);
    let xcode = |r: &Run| r.configs().iter().find(|c| c.kind == "xcode").cloned();
    rig.until("the scheme", |cx| runs.read_with(cx, |r, _| xcode(r).is_some()));
    let config = runs.read_with(&rig.cx, |r, _| xcode(r)).unwrap();
    let file = root.join("Counter/ContentView.swift");
    let (stack, text) = (line_of(&file, "VStack {"), line_of(&file, "Text(\"Hello"));
    toggle(&mut rig, &file, stack);
    let dbg = debugger(&rig);
    let start = |rig: &mut Rig| {
        let (d, config) = (debugger(rig), config.clone());
        rig.cx.update(|_, cx| d.update(cx, |d, cx| d.start_with(Some(config), cx)));
    };
    let fail = |rig: &Rig| {
        let console = runs.read_with(&rig.cx, |r, cx| {
            r.view(r.tab_count().saturating_sub(1)).map(|v| v.read(cx).text()).unwrap_or_default()
        });
        let (message, log, at) = dbg
            .read_with(&rig.cx, |d, _| (d.message().map(str::to_owned), d.console_text(), d.location()));
        panic!("at {at:?}, message {message:?}\nconsole: {log}\nrun: {console}");
    };

    start(&mut rig);
    let d = dbg.clone();
    let at = |line: u32| Some((file.clone(), line));
    let seen = until_slow(&mut rig, "a stop", SLOW, |cx| {
        d.read_with(cx, |d, _| d.message().is_some() || (d.is_stopped() && d.location().is_some()))
    });
    if !seen || dbg.read_with(&rig.cx, |d, _| d.location()) != at(stack) {
        fail(&rig);
    }
    println!("stopped in ContentView.body at line {}", stack + 1);
    // The closure that builds the stack's content is the next part of `body`.
    toggle(&mut rig, &file, stack);
    toggle(&mut rig, &file, text);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    if !until_slow(&mut rig, "the stop at Text", Duration::from_secs(60), |cx| {
        d.read_with(cx, |d, _| d.location()) == at(text)
    }) {
        fail(&rig);
    }
    println!("stopped in ContentView.body at line {}", text + 1);
    stop_and_look(&mut rig, "held at the breakpoint");

    // Again without a breakpoint: the app is on screen when Stop is pressed.
    toggle(&mut rig, &file, text);
    start(&mut rig);
    if !until_slow(&mut rig, "the second session with the app running", SLOW, |cx| {
        d.read_with(cx, |d, _| d.is_live()) && !app_processes().1.is_empty()
    }) {
        fail(&rig);
    }
    rig.settle(Duration::from_secs(20));
    if let Some(out) = std::env::var_os("CHECK_OUT") {
        let png = PathBuf::from(out).join("simulator.png");
        println!("{}", output("xcrun", &["simctl", "io", "booted", "screenshot", png.to_str().unwrap()]));
    }
    stop_and_look(&mut rig, "running");
}

const GREETER: &str = "struct Greeter {\n    let name: String\n\n    func greeting() -> String {\n        \"Hello, \\(name)!\"\n    }\n}\n";

fn with_greeter(project: &Path) {
    std::fs::write(project.join("Counter/Greeter.swift"), GREETER).unwrap();
    let view = project.join("Counter/ContentView.swift");
    let text = std::fs::read_to_string(&view).unwrap();
    let text = text.replace("Text(\"Hello, world!\")", "Text(Greeter(name: \"World\").greeting())");
    assert!(text.contains("Greeter("), "{text}");
    std::fs::write(view, text).unwrap();
}

/// Puts the caret into `needle` of `from` and presses Go to Declaration every few seconds until `to` is the active
/// file; returns the text at the caret there.
fn go_to(rig: &mut Rig, from: &Path, needle: &str, to: &str, limit: Duration) -> Option<String> {
    let path = from.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    let ws = rig.ws.clone();
    let active = move |cx: &mut VisualTestContext| {
        ws.read_with(cx, |w, cx| w.active_editor(cx)).map(|v| v.read_with(cx, |v, _| (v.path.clone(), v.state.clone())))
    };
    let show = active.clone();
    rig.until("the file", |cx| show(cx).is_some_and(|(p, _)| p == from));
    let (_, state) = active(&mut rig.cx).unwrap();
    let caret = std::fs::read_to_string(from).unwrap().find(needle).unwrap() + 1;
    let mut asked = None::<Instant>;
    let found = until_slow(rig, &format!("Go to Declaration on {needle}"), limit, |cx| {
        if active(cx).is_some_and(|(p, _)| p.ends_with(to)) {
            return true;
        }
        if asked.is_none_or(|a| a.elapsed() > Duration::from_secs(5)) {
            state.update_in(cx, |s, window, cx| {
                s.set_selected_range(caret..caret, cx);
                s.focus(window, cx);
            });
            cx.simulate_keystrokes(common::GO_TO_DECLARATION);
            asked = Some(Instant::now());
        }
        false
    });
    if !found {
        return None;
    }
    rig.settle(Duration::from_secs(1));
    let (path, state) = active(&mut rig.cx).unwrap();
    let at = state.read_with(&rig.cx, |s, _| s.cursor());
    let text = std::fs::read_to_string(path).unwrap();
    Some(text[at..].lines().next().unwrap_or_default().to_owned())
}

fn build_root(root: &Path) -> PathBuf {
    let text = std::fs::read_to_string(root.join("buildServer.json")).unwrap();
    println!("buildServer.json: {text}");
    serde_json::from_str::<serde_json::Value>(&text).unwrap()["build_root"].as_str().unwrap().into()
}

fn has_build_log(build_root: &Path) -> bool {
    std::fs::read_to_string(build_root.join("Logs/Build/LogStoreManifest.plist"))
        .is_ok_and(|m| m.contains(".xcactivitylog"))
}

fn has_tool() -> bool {
    Path::new("/opt/homebrew/bin/xcode-build-server").exists()
}

/// Issue 282: without a tool the notice; the tool installed and Check Again: the config, the index build, Go to
/// Declaration across files with this Xcode's sourcekit-lsp.
#[gpui_kit::test]
fn a_setup_notice_then_the_index_build_gives_go_to_declaration_across_files(cx: &mut TestAppContext) {
    assert!(!has_tool(), "this test installs xcode-build-server itself");
    let (mut rig, root) = project(cx, with_greeter);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the install notice", |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text.contains("xcode-build-server")))
    });
    println!("without the tool the IDE says: {:?}", said(&rig));
    assert!(!root.join("buildServer.json").exists());
    let view = root.join("Counter/ContentView.swift");
    let early = go_to(&mut rig, &view, "Greeter(", "Greeter.swift", Duration::from_secs(40));
    println!("Go to Declaration without a build server: {early:?}");

    let brew = Command::new("brew").args(["install", "xcode-build-server"]).output().unwrap();
    assert!(brew.status.success(), "{}", String::from_utf8_lossy(&brew.stderr));
    println!("{}", output("brew", &["list", "--versions", "xcode-build-server"]));
    let (id, labels) = overlay.read_with(&rig.cx, |o, _| {
        let e = o.log().iter().find(|e| e.text.contains("xcode-build-server")).unwrap();
        (e.id, e.actions.iter().map(|a| a.0.to_string()).collect::<Vec<_>>())
    });
    assert_eq!(labels, ["Check Again"]);
    let again = overlay.update(&mut rig.cx, |o, _| o.take_action(id, 0)).expect("Check Again");
    rig.cx.update(|window, cx| again(window, cx));
    assert!(until_slow(&mut rig, "buildServer.json", SLOW, |_| root.join("buildServer.json").exists()));
    let dir = build_root(&root);
    assert!(until_slow(&mut rig, "the index build's log", SLOW, |_| has_build_log(&dir)));
    let first = go_to(&mut rig, &view, "Greeter(", "Greeter.swift", Duration::from_secs(180));
    println!("Go to Declaration on Greeter: {first:?}; the IDE said {:?}", said(&rig));
    assert!(first.as_deref().is_some_and(|l| l.starts_with("Greeter {")), "{first:?}");
    let method = go_to(&mut rig, &view, "greeting()", "Greeter.swift", Duration::from_secs(60));
    println!("Go to Declaration on greeting: {method:?}");
    assert!(method.as_deref().is_some_and(|l| l.starts_with("greeting()")), "{method:?}");
    let app = root.join("Counter/CounterApp.swift");
    let view = go_to(&mut rig, &app, "ContentView()", "ContentView.swift", Duration::from_secs(60));
    println!("Go to Declaration on ContentView: {view:?}");
    assert!(view.as_deref().is_some_and(|l| l.starts_with("ContentView: View")), "{view:?}");
    assert!(!said(&rig).iter().any(|t| t.contains("index build failed")), "{:?}", said(&rig));
}

/// Issue 282: `build.xcodeIndexBuild` off writes the config and builds nothing.
#[gpui_kit::test]
fn the_index_build_setting_off_builds_nothing(cx: &mut TestAppContext) {
    assert!(has_tool());
    let (mut rig, root) = project(cx, |project| {
        with_greeter(project);
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("settings.toml"), "[build]\nxcodeIndexBuild = false\n").unwrap();
    });
    assert!(until_slow(&mut rig, "buildServer.json", SLOW, |_| root.join("buildServer.json").exists()));
    let dir = build_root(&root);
    let end = Instant::now() + Duration::from_secs(90);
    let mut builds = Vec::new();
    until_slow(&mut rig, "a minute and a half without a build", SLOW, |_| {
        builds.extend(output("ps", &["-axo", "command="]).lines().filter(|l| l.contains("xcodebuild") && l.ends_with(" build")).map(str::to_owned));
        Instant::now() > end
    });
    println!("build commands seen: {builds:?}; build log: {}; the IDE said {:?}", has_build_log(&dir), said(&rig));
    assert!(builds.is_empty(), "{builds:?}");
    assert!(!has_build_log(&dir));
    let early = go_to(&mut rig, &root.join("Counter/ContentView.swift"), "Greeter(", "Greeter.swift", Duration::from_secs(40));
    println!("Go to Declaration with the config but no build: {early:?}");
}
