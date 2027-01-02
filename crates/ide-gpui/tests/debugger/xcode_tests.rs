//! Debug of one test of an Xcode project with stand-in tools: `xcodebuild` starts a script as the process of the tests,
//! and `lldb-dap` attaches to it and lets it go on, as the real one does.
#![cfg(target_os = "linux")]

use crate::common;

use gpui_kit::TestAppContext;
use ide_gpui::exec::targets;
use ide_gpui::lang::native::swift;
use std::path::Path;

const PROJECT: &[u8] = br#"{ objects = {
    P = { isa = PBXProject; mainGroup = G; targets = (U); };
    G = { isa = PBXGroup; children = (S); sourceTree = "<group>"; };
    S = { isa = PBXFileSystemSynchronizedRootGroup; path = ShopUITests; sourceTree = "<group>"; };
    U = { isa = PBXNativeTarget; name = ShopUITests; fileSystemSynchronizedGroups = (S); productType = "com.apple.product-type.bundle.ui-testing"; };
}; rootObject = P; }"#;
const SCHEME: &[u8] = br#"<Scheme><TestAction buildConfiguration="Debug"><Testables><TestableReference skipped="NO"><BuildableReference BlueprintName="ShopUITests"/></TestableReference></Testables></TestAction></Scheme>"#;
const TEST: &str = "import XCTest\n\nfinal class LoginTests: XCTestCase {\n    func testLogin() {}\n}\n";

/// With a file `none` in the project no test runs: nothing to attach to.
const XCODEBUILD: &str = r#"#!/bin/sh
echo "$*" >> xcodebuild.log
case "$*" in
*-showBuildSettings*)
    echo '[{"buildSettings": {"PRODUCT_TYPE": "com.apple.product-type.application", "PLATFORM_NAME": "macosx", "SUPPORTED_PLATFORMS": "macosx"}}]' ;;
test-without-building*)
    [ ! -e none ] || exit 0
    "$PWD/dd/ShopUITests-Runner.app/ShopUITests-Runner" & wait $! ;;
esac
"#;

const LLDB_DAP: &str = r#"#!/usr/bin/env python3
import json, os, signal, sys, threading, time
lock = threading.Lock()
def send(message):
    data = json.dumps(dict(message, seq=0)).encode()
    with lock:
        sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
        sys.stdout.buffer.flush()
def event(kind, **body): send({"type": "event", "event": kind, "body": body})
def reply(request, **body):
    send({"type": "response", "request_seq": request["seq"], "command": request["command"], "success": True, "body": body})
def alive(pid):
    try: return open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[0] != "Z"
    except OSError: return False
def follow(pid):
    while alive(pid): time.sleep(0.02)
    event("exited", exitCode=0)
    event("terminated")
pid = None
while True:
    header = sys.stdin.buffer.readline()
    if not header: break
    sys.stdin.buffer.readline()
    request = json.loads(sys.stdin.buffer.read(int(header.split(b":")[1])))
    command, arguments = request["command"], request.get("arguments") or {}
    if command == "attach":
        pid = arguments["pid"]
        state = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[0]
        open(os.environ["ATTACHED"], "w").write(state)
        event("initialized")
    if command == "configurationDone":
        os.kill(pid, signal.SIGCONT)
        threading.Thread(target=follow, args=(pid,), daemon=True).start()
    reply(request, **({"supportsConfigurationDoneRequest": True} if command == "initialize" else {}))
    if command == "disconnect": break
"#;

/// Puts the stand-ins first on the PATH. Each test is a process of its own.
fn stand_ins(dir: &Path) -> std::path::PathBuf {
    ide_run::xcode::allow_any_host();
    for (tool, text) in [("xcodebuild", XCODEBUILD), ("lldb-dap", LLDB_DAP), ("xcrun", "#!/bin/sh\necho '{}'\n")] {
        ide_core::script::write_executable_script(&dir.join(tool), text);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let all = std::iter::once(dir.to_owned()).chain(std::env::split_paths(&path));
    let attached = dir.join("attached");
    unsafe {
        std::env::set_var("PATH", std::env::join_paths(all).unwrap());
        std::env::set_var("ATTACHED", &attached);
    }
    attached
}

fn rig(cx: &mut TestAppContext) -> common::Rig {
    let mut rig = common::rig_with(
        cx,
        &[
            ("Shop.xcodeproj/project.pbxproj", PROJECT),
            ("Shop.xcodeproj/xcshareddata/xcschemes/Shop.xcscheme", SCHEME),
            ("ShopUITests/LoginTests.swift", TEST.as_bytes()),
        ],
    );
    rig.trust();
    let runner = rig.project().join("dd/ShopUITests-Runner.app/ShopUITests-Runner");
    std::fs::create_dir_all(runner.parent().unwrap()).unwrap();
    ide_core::script::write_executable_script(&runner, "#!/bin/sh\nsleep 1\necho done > tested\n");
    rig
}

fn debug(rig: &mut common::Rig) {
    let rel = "ShopUITests/LoginTests.swift";
    let target = swift::targets_in(TEST, rel, true).pop().unwrap();
    let config = targets::config(&target, &rig.project().join(rel), rel).unwrap();
    assert!(targets::can_debug(&target, &config), "the icon offers Debug");
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
}

#[gpui_kit::test]
fn a_test_is_held_until_the_debugger_is_attached_and_then_runs(cx: &mut TestAppContext) {
    let tools = tempfile::tempdir().unwrap();
    let attached = stand_ins(tools.path());
    let mut rig = rig(cx);
    debug(&mut rig);
    let root = rig.project();
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.until("the test", |cx| {
        assert_eq!(dbg.read_with(cx, |d, _| d.message().map(str::to_owned)), None);
        root.join("tested").exists()
    });
    assert_eq!(std::fs::read_to_string(attached).unwrap(), "T", "nothing of the test ran before the debugger came");
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the end of the run", |cx| run.read_with(cx, |r, _| r.exit_code(r.tab_count() - 1).is_some()));
    rig.until("the end of the session", |cx| !dbg.read_with(cx, |d, _| d.is_live()));
    let log = std::fs::read_to_string(root.join("xcodebuild.log")).unwrap();
    let only = "-only-testing:ShopUITests/LoginTests/testLogin";
    for step in ["build-for-testing", "test-without-building"] {
        assert!(log.lines().any(|l| l.starts_with(step) && l.contains(only)), "{step} in {log}");
    }
}

#[gpui_kit::test]
fn a_run_without_the_process_of_the_tests_says_so(cx: &mut TestAppContext) {
    let tools = tempfile::tempdir().unwrap();
    let attached = stand_ins(tools.path());
    let mut rig = rig(cx);
    std::fs::write(rig.project().join("none"), "").unwrap();
    debug(&mut rig);
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.until("the reason", |cx| dbg.read_with(cx, |d, _| d.message().is_some()));
    let why = dbg.read_with(&rig.cx, |d, _| d.message().unwrap().to_owned());
    assert!(why.contains("before the debugger could attach"), "{why}");
    assert!(!attached.exists());
}
