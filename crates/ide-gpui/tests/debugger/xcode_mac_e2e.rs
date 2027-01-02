//! `fixtures/xcode-mac` debugged on My Mac with this Mac's Xcode: an app and a command-line tool, and an iPhone
//! scheme, which cannot be. `cargo test -p ide-gpui --test debugger xcode_mac_e2e:: -- --test-threads=1`. With stand-in tools on
//! Linux: `xcode_mac.rs`.
#![cfg(target_os = "macos")]

use crate::common;

use common::Rig;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::debugger::debug::Debugger;
use ide_gpui::exec::run::Run;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A first build takes minutes on a cold machine.
const SLOW: Duration = Duration::from_secs(900);

fn has_xcode() -> bool {
    let found = std::process::Command::new("xcodebuild").arg("-version").output().is_ok_and(|o| o.status.success());
    if !found {
        common::skipped("xcode", "Xcode is not installed on this machine");
    }
    found
}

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

fn until_slow(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    let end = Instant::now() + SLOW;
    while !done(&mut rig.cx) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn debugger(rig: &Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

fn console(rig: &Rig, tab: usize) -> String {
    run(rig).read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default())
}

fn last_tab(rig: &Rig) -> usize {
    run(rig).read_with(&rig.cx, |r, _| r.tab_count()) - 1
}

fn line_of(file: &Path, needle: &str) -> u32 {
    let text = std::fs::read_to_string(file).unwrap();
    text.lines().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle} in {}", file.display())) as u32
}

/// `fixtures/xcode-mac` opened as a trusted project, and its canonical folder.
fn mac_fixture(cx: &mut TestAppContext) -> (Rig, PathBuf) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/xcode-mac");
    let mut rig = common::rig_prepared(cx, &[], false, |project| copy_dir(&fixture, project));
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    (rig, root)
}

/// The detected configuration of `scheme` with My Mac chosen.
fn on_my_mac(rig: &mut Rig, scheme: &str) -> RunConfig {
    let r = run(rig);
    let named = |c: &RunConfig| c.kind == "xcode" && c.name == scheme;
    rig.until(scheme, |cx| r.read_with(cx, |r, _| r.configs().iter().any(named)));
    let mut config = r.read_with(&rig.cx, |r, _| r.configs().iter().find(|c| named(c)).cloned().unwrap());
    config.extras.params.insert("simulator".into(), "macos".into());
    config
}

fn toggle(rig: &mut Rig, at: &(PathBuf, u32)) {
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&at.0, at.1, cx)));
}

fn start_debug(rig: &mut Rig, config: &RunConfig) {
    let dbg = debugger(rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config.clone()), cx)));
}

/// Waits for a stop at `at`.
fn until_stopped_at(rig: &mut Rig, at: &(PathBuf, u32)) {
    let dbg = debugger(rig);
    let d = dbg.clone();
    until_slow(rig, &format!("the stop at {at:?}"), |cx| {
        d.read_with(cx, |d, _| d.message().is_some() || (d.is_stopped() && d.location().is_some()))
    });
    let message = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    let console = dbg.read_with(&rig.cx, |d, _| d.console_text());
    assert_eq!(message, None, "{console}\n{}", self::console(rig, last_tab(rig)));
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.location()), Some(at.clone()), "{console}");
}

fn resume(rig: &mut Rig) {
    let dbg = debugger(rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
}

/// Resumes and waits for the next stop, which has to be at `at`. The stop it resumes from is shown until the debugger
/// says that the program runs.
fn resume_to(rig: &mut Rig, at: &(PathBuf, u32)) {
    let dbg = debugger(rig);
    let before = dbg.read_with(&rig.cx, |d, _| d.location());
    resume(rig);
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let location = dbg.read_with(&rig.cx, |d, _| d.location());
        if location.as_ref() == Some(at) {
            return;
        }
        let console = dbg.read_with(&rig.cx, |d, _| d.console_text());
        assert!(location.is_none() || location == before, "{location:?}, not {at:?}: {console}");
        assert!(Instant::now() < end, "still at {location:?}, not {at:?}: {console}");
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn until_printed(rig: &mut Rig, texts: &[&str]) {
    let dbg = debugger(rig);
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        let console = dbg.read_with(&rig.cx, |d, _| d.console_text());
        if texts.iter().all(|t| console.contains(t)) {
            return;
        }
        assert!(Instant::now() < end, "{texts:?} not in:\n{console}");
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Stops the session and checks that no process runs from the folder `program` was built into; returns how long it
/// took.
fn stop_leaves_nothing(rig: &mut Rig, program: &str) -> Duration {
    assert!(running(program), "{program} is not running");
    let dbg = debugger(rig);
    let started = Instant::now();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    rig.until("the session to end", |cx| dbg.read_with(cx, |d, _| !d.is_live()));
    assert!(!running(program), "{program} still runs");
    started.elapsed()
}

/// Whether a process runs whose command line ends its program with `program`.
fn running(program: &str) -> bool {
    let out = std::process::Command::new("ps").args(["-axo", "stat=,comm="]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().any(|l| !l.trim_start().starts_with('Z') && l.ends_with(program))
}

/// An app of Swift, Objective-C and C on My Mac: breakpoints in its first lines and in all three languages stop, its
/// arguments and environment arrive, Stop ends it while it runs and while it is held, and Debug again starts it again.
#[gpui_kit::test]
fn a_mac_app_stops_in_swift_objective_c_and_c_and_stop_ends_it(cx: &mut TestAppContext) {
    if !has_xcode() {
        return;
    }
    let (mut rig, root) = mac_fixture(cx);
    let config = on_my_mac(&mut rig, "MacDemo");
    let at = |file: &str, needle: &str| {
        let file = root.join("MacDemo").join(file);
        let line = line_of(&file, needle);
        (file, line)
    };
    let stops =
        [at("MacDemoApp.swift", "let greeting ="), at("Greeter.m", "return text;"), at("checksum.c", "return sum;")];
    stops.iter().for_each(|s| toggle(&mut rig, s));
    start_debug(&mut rig, &config);
    until_stopped_at(&mut rig, &stops[0]);
    stops[1..].iter().for_each(|s| resume_to(&mut rig, s));
    const APP: &str = "MacDemo.app/Contents/MacOS/mac-demo";
    let held = stop_leaves_nothing(&mut rig, APP);

    stops.iter().for_each(|s| toggle(&mut rig, s));
    start_debug(&mut rig, &config);
    let folder = format!("folder: {}", root.display());
    let dbg = debugger(&rig);
    until_slow(&mut rig, "the second session", |cx| dbg.read_with(cx, |d, _| d.is_live() || d.message().is_some()));
    until_printed(
        &mut rig,
        &["arguments: --name|Ada Lovelace", "GREETING: from the scheme", &folder, "Hello, Mac!", "checksum: 273"],
    );
    let ran = stop_leaves_nothing(&mut rig, APP);
    println!("Stop took {held:?} at a breakpoint and {ran:?} while the app ran");
    // Longer: the app was killed because the debugger held it on the signal.
    assert!(ran < Duration::from_secs(8), "{ran:?}");
}

/// A command-line tool on My Mac: a breakpoint in `main`, its arguments, and Stop.
#[gpui_kit::test]
fn a_mac_command_line_tool_stops_in_main_and_gets_its_arguments(cx: &mut TestAppContext) {
    if !has_xcode() {
        return;
    }
    let (mut rig, root) = mac_fixture(cx);
    let config = on_my_mac(&mut rig, "mac-tool");
    let file = root.join("mac-tool/main.m");
    let first = (file.clone(), line_of(&file, "int count ="));
    toggle(&mut rig, &first);
    start_debug(&mut rig, &config);
    until_stopped_at(&mut rig, &first);
    resume(&mut rig);
    until_printed(&mut rig, &["2 arguments", "  two words", "GREETING: from the scheme", "waiting for Stop"]);
    stop_leaves_nothing(&mut rig, "/mac-tool");
}

/// An iPhone scheme with My Mac chosen says why it cannot be debugged there, and the next Debug starts again.
#[gpui_kit::test]
fn an_iphone_scheme_on_my_mac_says_why_it_cannot_be_debugged(cx: &mut TestAppContext) {
    if !has_xcode() {
        return;
    }
    let (mut rig, _) = mac_fixture(cx);
    let config = on_my_mac(&mut rig, "PhoneDemo");
    let (runs, dbg) = (run(&rig), debugger(&rig));
    for attempt in 1..=2 {
        let before = runs.read_with(&rig.cx, |r, _| r.launches());
        start_debug(&mut rig, &config);
        let (r, d) = (runs.clone(), dbg.clone());
        until_slow(&mut rig, "the reason", |cx| {
            r.read_with(cx, |r, _| r.launches() > before) && d.read_with(cx, |d, _| d.message().is_some())
        });
        let message = dbg.read_with(&rig.cx, |d, _| d.message().unwrap().to_owned());
        println!("attempt {attempt}: {message}");
        assert!(message.contains("Scheme PhoneDemo does not build for macOS"), "attempt {attempt}: {message}");
        assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()), "attempt {attempt}: a session is left");
    }
}
