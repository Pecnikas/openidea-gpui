//! Debug of an Xcode scheme on My Mac with stand-in Xcode tools: `xcodebuild` writes a script as the program and
//! `lldb-dap` starts it. The real tools: `xcode_mac_e2e.rs`.
#![cfg(target_os = "linux")]

use crate::common;

use common::Rig;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::debugger::debug::Debugger;
use ide_gpui::exec::run::Run;
use ide_run::RunConfig;
use std::fs;
use std::path::{Path, PathBuf};

/// The build settings of the scheme's targets and a build that fails, hangs or writes the program, as the files
/// `platforms`, `fail` and `hang` of the project say. It logs its arguments.
const XCODEBUILD: &str = r#"#!/bin/sh
echo "$*" >> xcodebuild.log
out="$PWD/dd/Debug"
case "$*" in
*-showBuildSettings*)
    printf '[{"buildSettings": {"PRODUCT_TYPE": "com.apple.product-type.application", "PLATFORM_NAME": "macosx",
        "SUPPORTED_PLATFORMS": "%s", "TARGET_BUILD_DIR": "%s",
        "WRAPPER_NAME": "Demo.app", "EXECUTABLE_PATH": "Demo.app/Contents/MacOS/runner"}}]' "$(cat platforms)" "$out"
    exit ;;
esac
if [ -e hang ]; then exec sleep 600; fi
if [ -e fail ]; then
    echo "App.swift:1:1: error: cannot find 'x' in scope" >&2
    echo "** BUILD FAILED **"
    exit 65
fi
mkdir -p "$out/Demo.app/Contents/MacOS"
cat > "$out/Demo.app/Contents/MacOS/runner" <<'APP'
#!/bin/sh
echo $$ >> pids
echo "folder: $PWD"
echo "MODE: $MODE"
for a in "$@"; do echo "argument: $a"; done
exec sleep 600
APP
chmod +x "$out/Demo.app/Contents/MacOS/runner"
echo "** BUILD SUCCEEDED **"
"#;

/// A debug adapter that starts the program at `configurationDone`, forwards its output and reports its end. A file
/// `refuse` in the working folder makes the launch fail with its text.
const LLDB_DAP: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys, threading
lock = threading.Lock()
def send(message):
    data = json.dumps(dict(message, seq=0)).encode()
    with lock:
        sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
        sys.stdout.buffer.flush()
def event(kind, **body): send({"type": "event", "event": kind, "body": body})
def reply(request, ok=True, message=None, **body):
    send({"type": "response", "request_seq": request["seq"], "command": request["command"], "success": ok,
          "message": message, "body": body})
def follow(program):
    for line in program.stdout: event("output", category="stdout", output=line)
    event("exited", exitCode=abs(program.wait()))
    event("terminated")
launch, program = None, None
while True:
    header = sys.stdin.buffer.readline()
    if not header: break
    sys.stdin.buffer.readline()
    request = json.loads(sys.stdin.buffer.read(int(header.split(b":")[1])))
    command, arguments = request["command"], request.get("arguments") or {}
    if command == "initialize": reply(request, supportsConfigurationDoneRequest=True)
    elif command == "launch":
        json.dump(arguments, open(os.path.join(arguments["cwd"], "launch.json"), "w"))
        refuse = os.path.join(arguments["cwd"], "refuse")
        if os.path.exists(refuse): reply(request, False, open(refuse).read())
        else:
            launch = arguments
            event("initialized")
            reply(request)
    elif command == "configurationDone":
        env = dict(os.environ, **dict(v.split("=", 1) for v in launch["env"]))
        program = subprocess.Popen([launch["program"], *launch.get("args", [])], cwd=launch["cwd"], env=env,
                                   stdout=subprocess.PIPE, text=True)
        event("process", name="runner", systemProcessId=program.pid, startMethod="launch")
        threading.Thread(target=follow, args=(program,), daemon=True).start()
        reply(request)
    elif command == "disconnect":
        if program and program.poll() is None: program.kill()
        reply(request)
        break
    else: reply(request)
"#;

const CODESIGN: &str = "#!/bin/sh\n\
    case \"$*\" in\n\
    -dv*) echo 'CodeDirectory v=20500 size=7 flags=0x10000(runtime) hashes=1+7' >&2 ;;\n\
    *entitlements*) echo '<plist version=\"1.0\"><dict/></plist>' ;;\n\
    esac\n";

/// Runs the test `name` again in a process that finds the stand-in tools; true in that process.
fn with_tools(name: &str) -> bool {
    const CHILD: &str = "OPENIDEA_XCODE_MAC_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        ide_run::xcode::allow_any_host();
        return true;
    }
    let tools = tempfile::tempdir().unwrap();
    let xcrun = "#!/bin/sh\necho '{}'\n";
    for (tool, text) in [("xcodebuild", XCODEBUILD), ("lldb-dap", LLDB_DAP), ("codesign", CODESIGN), ("xcrun", xcrun)] {
        ide_core::script::write_executable_script(&tools.path().join(tool), text);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    let paths = std::iter::once(tools.path().to_owned()).chain(std::env::split_paths(&path));
    let name = format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args([&*name, "--exact", "--nocapture"])
        .env(CHILD, "1")
        .env("PATH", std::env::join_paths(paths).unwrap())
        .stderr(std::process::Stdio::inherit())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    // A name that matches no test also exits with 0.
    assert!(out.status.success() && said.contains("1 passed"), "{name}: {}\n{said}", out.status);
    false
}

fn open(cx: &mut TestAppContext) -> (Rig, PathBuf) {
    let mut rig = common::rig_with(cx, &[("App.swift", b"print(1)\n"), ("platforms", b"macosx")]);
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    (rig, root)
}

fn config() -> RunConfig {
    let mut config = RunConfig {
        id: "xcode:run:Demo".into(),
        name: "Demo".into(),
        kind: "xcode".into(),
        command: "xcodebuild".into(),
        args: Vec::new(),
        cwd: None,
        env: [("MODE".to_owned(), "from the scheme".to_owned())].into(),
        detected: true,
        is_test: false,
        debug_adapter: Some("lldb-dap".into()),
        allow_parallel: false,
        extras: Default::default(),
    };
    let params = [
        ("container", "Demo.xcodeproj"),
        ("scheme", "Demo"),
        ("simulator", "macos"),
        ("arguments", "--name 'Ada Lovelace'"),
    ];
    config.extras.params.extend(params.map(|(k, v)| (k.to_owned(), v.to_owned())));
    config
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn debugger(rig: &Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

fn debug(rig: &mut Rig) {
    let dbg = debugger(rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config()), cx)));
}

/// The pids of the programs started so far.
fn pids(root: &Path) -> Vec<i32> {
    let text = fs::read_to_string(root.join("pids")).unwrap_or_default();
    text.lines().filter_map(|l| l.parse().ok()).collect()
}

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

/// Waits until the program of the `count`-th Debug wrote its last line.
fn until_running(rig: &mut Rig, root: &Path, count: usize) -> i32 {
    let (dbg, at) = (debugger(rig), root.to_owned());
    rig.until("the program", |cx| {
        let message = dbg.read_with(cx, |d, _| d.message().map(str::to_owned));
        assert_eq!(message, None);
        pids(&at).len() == count && dbg.read_with(cx, |d, _| d.console_text().contains("Ada Lovelace"))
    });
    pids(root)[count - 1]
}

fn until_message(rig: &mut Rig) -> String {
    let dbg = debugger(rig);
    rig.until("the reason", |cx| dbg.read_with(cx, |d, _| d.message().is_some()));
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()), "a session is left");
    dbg.read_with(&rig.cx, |d, _| d.message().unwrap().to_owned())
}

#[gpui_kit::test]
fn debug_on_the_mac_builds_launches_and_leaves_no_process_behind(cx: &mut TestAppContext) {
    if !with_tools("debug_on_the_mac_builds_launches_and_leaves_no_process_behind") {
        return;
    }
    let (mut rig, root) = open(cx);
    let dbg = debugger(&rig);
    debug(&mut rig);
    let first = until_running(&mut rig, &root, 1);

    let log = fs::read_to_string(root.join("xcodebuild.log")).unwrap();
    let builds: Vec<_> = log.lines().filter(|l| l.ends_with(" build")).collect();
    assert_eq!(builds, ["-project Demo.xcodeproj -scheme Demo -destination platform=macOS build"]);
    let launch: serde_json::Value = serde_json::from_slice(&fs::read(root.join("launch.json")).unwrap()).unwrap();
    assert_eq!(launch["program"], root.join("dd/Debug/Demo.app/Contents/MacOS/runner").to_string_lossy().as_ref());
    assert_eq!(launch["sourceMap"][0], serde_json::json!(["/tmp", "/private/tmp"]));
    let console = dbg.read_with(&rig.cx, |d, _| d.console_text());
    let folder = format!("folder: {}", root.display());
    for line in [folder.as_str(), "MODE: from the scheme", "argument: --name", "argument: Ada Lovelace"] {
        assert!(console.lines().any(|l| l == line), "{line} in {console}");
    }
    // The Run window has the build, which is over; only the session is left to stop.
    let r = run(&rig);
    assert_eq!(r.read_with(&rig.cx, |r, _| r.exit_code(r.tab_count() - 1)), Some(Some(0)));

    // Debug again ends the first program before it builds.
    debug(&mut rig);
    let at = root.clone();
    rig.until("the second program", |_| pids(&at).len() == 2);
    assert!(!alive(first), "the first program is left");
    let second = until_running(&mut rig, &root, 2);
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.sessions().len()), 1);

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end of the session", |cx| !d.read_with(cx, |d, _| d.is_live()));
    assert!(!alive(second), "Stop left the program");

    // Rerun starts the same configuration again; closing the project ends it.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.rerun(cx)));
    let third = until_running(&mut rig, &root, 3);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| backend.close_window(cx));
    rig.until("the end of the program", |_| !alive(third));
}

#[gpui_kit::test]
fn a_debug_that_cannot_start_says_why_and_the_next_one_starts(cx: &mut TestAppContext) {
    if !with_tools("a_debug_that_cannot_start_says_why_and_the_next_one_starts") {
        return;
    }
    let (mut rig, root) = open(cx);

    fs::write(root.join("platforms"), "iphoneos iphonesimulator").unwrap();
    debug(&mut rig);
    let why = until_message(&mut rig);
    assert!(why.contains("Scheme Demo does not build for macOS"), "{why}");
    assert!(why.contains("Choose a simulator in the toolbar"), "{why}");
    // The build settings are read again once the project changes.
    fs::write(root.join("platforms"), "macosx").unwrap();
    fs::write(root.join("Base.xcconfig"), "").unwrap();

    fs::write(root.join("fail"), "").unwrap();
    debug(&mut rig);
    let why = until_message(&mut rig);
    assert!(why.contains("The Run window shows why"), "{why}");
    let r = run(&rig);
    let console = r.read_with(&rig.cx, |r, cx| r.view(r.tab_count() - 1).unwrap().read(cx).text());
    assert!(console.contains("cannot find 'x' in scope"), "{console}");
    fs::remove_file(root.join("fail")).unwrap();
    assert!(!root.join("launch.json").exists(), "nothing to debug after a failed build");

    fs::write(root.join("refuse"), "attach failed (Not allowed to attach to process.)").unwrap();
    debug(&mut rig);
    let why = until_message(&mut rig);
    assert!(why.contains("Demo.app has the hardened runtime and no com.apple.security.get-task-allow"), "{why}");
    assert!(why.contains("Not allowed to attach to process"), "{why}");
    fs::remove_file(root.join("refuse")).unwrap();

    // Stop during the build ends it without a message.
    fs::write(root.join("hang"), "").unwrap();
    debug(&mut rig);
    let r = run(&rig);
    let log = root.join("xcodebuild.log");
    rig.until("the build", |cx| {
        r.read_with(cx, |r, _| r.exit_code(r.tab_count() - 1).is_none())
            && fs::read_to_string(&log).unwrap().lines().filter(|l| l.ends_with(" build")).count() == 3
    });
    rig.cx.update(|_, cx| r.update(cx, |r, cx| r.stop(r.tab_count() - 1, cx)));
    rig.until("the end of the build", |cx| r.read_with(cx, |r, _| r.exit_code(r.tab_count() - 1).is_some()));
    rig.cx.run_until_parked();
    let dbg = debugger(&rig);
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned)), None);
    fs::remove_file(root.join("hang")).unwrap();

    debug(&mut rig);
    let pid = until_running(&mut rig, &root, 1);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    rig.until("the end of the program", |_| !alive(pid));
}

/// Debug while a Run of the scheme is going asks first; Cancel leaves the run and does not block the next Debug.
#[gpui_kit::test]
fn debug_asks_before_it_stops_a_run_of_the_scheme(cx: &mut TestAppContext) {
    if !with_tools("debug_asks_before_it_stops_a_run_of_the_scheme") {
        return;
    }
    let (mut rig, root) = open(cx);
    let (r, dbg) = (run(&rig), debugger(&rig));
    rig.cx.update(|_, cx| r.update(cx, |r, cx| r.start(config(), cx)));
    let at = root.clone();
    rig.until("the run", |_| pids(&at).len() == 1);
    let first = pids(&root)[0];

    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    for answer in ["Cancel", "Stop and Rerun"] {
        debug(&mut rig);
        rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.title().is_some_and(|t| t.contains("Demo"))));
        assert!(alive(first));
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(answer, window, cx)));
        rig.cx.run_until_parked();
    }
    until_running(&mut rig, &root, 2);
    assert!(!alive(first), "the run is left");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    rig.until("the end of the session", |cx| !dbg.read_with(cx, |d, _| d.is_live()));
}
