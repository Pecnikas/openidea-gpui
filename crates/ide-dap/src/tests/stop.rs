#[cfg(unix)]
use super::fake_adapter;
use super::{FakeLauncher, Script, bp, config, harness, recording_owner};
#[cfg(unix)]
use crate::adapter::AdapterIo;
use crate::adapter::{AdapterLauncher, AdapterSpec, LaunchFuture};
use crate::manager::DebugManager;
#[cfg(unix)]
use crate::manager::SessionOwner;
use crate::manager::start::{RUN_LINK, XCODE_ATTACH};
use crate::manager::stop::remove_delve_binaries;
use crate::model::LaunchConfig;
use crate::protocol::{annotate_core_dump_frames, frame_from};
#[cfg(unix)]
use ide_core::IdeEvent;
use ide_core::event::DebugEvent;
use ide_language::LanguageRegistry;
#[cfg(unix)]
use parking_lot::Mutex;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
#[cfg(unix)]
use std::time::Instant;
#[cfg(unix)]
use tokio::io::BufReader;

/// Stop signals the program an adapter names. To `kill`, these ids mean every process of the user.
/// The session is attached, so nothing is signalled here even when the id is taken.
#[tokio::test]
async fn an_adapter_cannot_name_all_processes_as_the_program() {
    for pid in [1, u32::MAX] {
        let h = harness(Script { debuggee_pid: Some(pid), ..Script::default() });
        let id = h.start(LaunchConfig { request: "attach".into(), ..config() }).await.unwrap();
        // The stop is reported after the program.
        let session = h.manager.session(id).unwrap();
        for _ in 0..500 {
            if session.suspended.ticket() != 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_ne!(session.suspended.ticket(), 0);
        assert!(h.manager.debuggee_pids().is_empty(), "{pid}");
        h.manager.stop(id).await.unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn stop_waits_for_the_launched_program_to_exit() {
    // The adapter answers `disconnect` at once; the program it started is still alive and
    // holds its port for a while. Stop must not report the session as over before it exits.
    // Reaped by a waiting thread: a zombie still "exists" for `kill(pid, 0)`, unlike the
    // program an adapter starts and reaps.
    // Ignores SIGTERM: Stop must wait for the program, not assume the signal ended it.
    let mut child = std::process::Command::new("python3")
        .args(["-c", "import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(1)"])
        .spawn()
        .unwrap();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    let h = harness(Script { debuggee_pid: Some(pid), ..Default::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Initialized)).await;
    for _ in 0..100 {
        if h.manager.session(id).map(|s| s.debuggee_pid.load(Ordering::Acquire)).ok() == Some(i64::from(pid)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await; // let the program install its trap
    let started = Instant::now();
    h.manager.stop(id).await.unwrap();
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(800), "stop returned after {elapsed:?}, before the program exited");
    assert!(elapsed < Duration::from_secs(5), "stop waited {elapsed:?} for a program that ended after a second");
    h.wait_event(|e| matches!(e, DebugEvent::Terminated)).await;
}

/// Delve and other adapters without `terminate`: a program stopped at a breakpoint cannot
/// handle the SIGTERM Stop sends, so Stop has the adapter end it instead of waiting out the grace period.
#[cfg(unix)]
#[tokio::test]
async fn stop_kills_a_program_suspended_at_a_breakpoint_at_once() {
    let mut child = std::process::Command::new("python3")
        .args(["-c", "import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(30)"])
        .spawn()
        .unwrap();
    let pid = child.id();
    let exited = Arc::new(AtomicBool::new(false));
    {
        let exited = exited.clone();
        std::thread::spawn(move || {
            let _ = child.wait();
            exited.store(true, Ordering::Release);
        });
    }
    let h = harness(Script { debuggee_pid: Some(pid), supports_terminate: false, ..Default::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let session = h.manager.session(id).unwrap();
    while session.debuggee_pid.load(Ordering::Acquire) != i64::from(pid) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await; // let the program install its trap
    let started = Instant::now();
    h.manager.stop(id).await.unwrap();
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(3), "stop waited {elapsed:?} for a suspended program");
    assert_eq!(h.request("disconnect")["arguments"]["terminateDebuggee"], true);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !exited.load(Ordering::Acquire) {
        assert!(Instant::now() < deadline, "the suspended program was left running");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A process somebody else started: its parent is gone, so nothing ties it to this one.
#[cfg(unix)]
struct Stranger(u32);

#[cfg(unix)]
impl Stranger {
    fn start() -> Self {
        let out = std::process::Command::new("sh").args(["-c", "sleep 30 >/dev/null 2>&1 & echo $!"]).output().unwrap();
        Self(String::from_utf8(out.stdout).unwrap().trim().parse().unwrap())
    }

    fn runs(&self) -> bool {
        // SAFETY: signal 0 only asks whether the test's own process exists.
        unsafe { libc::kill(self.0 as i32, 0) == 0 }
    }
}

#[cfg(unix)]
impl Drop for Stranger {
    fn drop(&mut self) {
        // SAFETY: ends the `sleep` this test started.
        unsafe { libc::kill(self.0 as i32, libc::SIGKILL) };
    }
}

/// What a session made of the program its adapter named, and what the adapter was asked until the stop was over.
#[cfg(unix)]
struct Stopped {
    programs: Vec<u32>,
    asked: Vec<(String, serde_json::Value)>,
}

#[cfg(unix)]
async fn start_and_stop(script: Script, config: LaunchConfig) -> Stopped {
    // The fake adapter ends its program on `disconnect`, which here runs somewhere else.
    let h = harness(Script { program_out_of_reach: true, ..script });
    let id = h.start(config).await.unwrap();
    // The stop is reported after the program.
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let mut programs = h.manager.debuggee_pids();
    programs.extend(h.manager.debuggee_pid(id).unwrap());
    tokio::time::timeout(Duration::from_secs(5), h.manager.stop(id)).await.expect("nothing to wait for").unwrap();
    programs.extend(h.manager.ending_debuggees());
    let requests = h.log.lock().iter().filter(|m| m["type"] == "request").cloned().collect::<Vec<_>>();
    let asked = requests.iter().map(|m| (m["command"].as_str().unwrap().to_owned(), m["arguments"].clone())).collect();
    Stopped { programs, asked }
}

/// The program of an adapter on another computer, or in a container, has a process id of its own there. Here the id
/// belongs to somebody else's process, which Stop must leave alone: the adapter ends its program.
#[cfg(unix)]
#[tokio::test]
async fn stop_leaves_the_process_with_the_id_of_a_program_elsewhere_alone() {
    let remote = || LaunchConfig { extra_json: Some(r#"{"debugServer": "10.0.0.5:4711"}"#.into()), ..config() };
    for (what, script, config) in [
        ("an adapter on another computer", Script::default(), remote()),
        ("a program the adapter calls remote", Script { debuggee_elsewhere: true, ..Script::default() }, config()),
    ] {
        for (supports_terminate, continued_after_stop) in [(false, false), (false, true), (true, true)] {
            // Even the id of a process this one started.
            let mut other = std::process::Command::new("sleep").arg("30").spawn().unwrap();
            let script =
                Script { debuggee_pid: Some(other.id()), supports_terminate, continued_after_stop, ..script.clone() };
            let Stopped { programs, asked } = start_and_stop(script, config.clone()).await;
            let alive = other.try_wait().unwrap().is_none();
            other.kill().unwrap();
            other.wait().unwrap();
            assert!(alive, "{what}: Stop ended a process of this computer");
            assert!(programs.is_empty(), "{what}: {programs:?}");
            if !supports_terminate {
                let disconnect = asked.iter().find(|(c, _)| c == "disconnect").expect("the adapter ends the program");
                assert_eq!(disconnect.1["terminateDebuggee"], true, "{what}");
            } else {
                assert!(asked.iter().any(|(c, _)| c == "terminate"), "{what}");
            }
        }
    }
}

/// An adapter in a container (`docker exec … adapter`) does not know that its ids mean nothing outside.
#[cfg(unix)]
#[tokio::test]
async fn stop_leaves_a_process_the_ide_did_not_start_alone() {
    for java_process_id in [false, true] {
        for supports_terminate in [false, true] {
            let stranger = Stranger::start();
            assert!(stranger.runs());
            let script =
                Script { debuggee_pid: Some(stranger.0), java_process_id, supports_terminate, ..Script::default() };
            let stopped = start_and_stop(script, config()).await;
            assert!(stranger.runs(), "Stop ended a process the IDE did not start");
            assert!(stopped.programs.is_empty(), "{:?}", stopped.programs);
        }
    }
}

/// The user picks the process to attach to, which somebody else started; any other id an adapter names is not it.
#[cfg(unix)]
#[tokio::test]
async fn an_attached_program_is_the_one_that_was_asked_for() {
    let (asked, other) = (Stranger::start(), Stranger::start());
    for (named, expected) in [(asked.0, vec![asked.0]), (other.0, Vec::new())] {
        for extra in
            [json!({ "processId": asked.0 }), json!({ "pid": asked.0 }), json!({ "processId": asked.0.to_string() })]
        {
            let h = harness(Script { debuggee_pid: Some(named), program_out_of_reach: true, ..Script::default() });
            let attach = LaunchConfig { request: "attach".into(), extra_json: Some(extra.to_string()), ..config() };
            let id = h.start(attach).await.unwrap();
            h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
            assert_eq!(h.manager.debuggee_pids(), expected, "{extra}");
            h.manager.stop(id).await.unwrap();
        }
    }
    assert!(asked.runs() && other.runs());
}

fn core_dump_config() -> LaunchConfig {
    LaunchConfig {
        adapter: "delve".into(),
        program: Some("/p/app".into()),
        env: BTreeMap::new(),
        extra_json: Some(r#"{"mode": "core", "coreFilePath": "/p/core"}"#.into()),
        ..config()
    }
}

/// Delve reports the pid of the crashed program, which another process has here by now.
#[cfg(unix)]
#[tokio::test]
async fn stopping_a_core_dump_leaves_the_process_with_its_pid_alone() {
    let mut other = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let h = harness(Script { debuggee_pid: Some(other.id()), supports_terminate: false, ..Default::default() });
    let id = h.start(core_dump_config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    assert_eq!(h.manager.debuggee_pid(id).unwrap(), None);
    h.manager.stop(id).await.unwrap();
    assert_eq!(h.request("disconnect")["arguments"]["terminateDebuggee"], false);
    tokio::time::sleep(Duration::from_millis(200)).await; // a signalled process takes a moment to end
    let alive = other.try_wait().unwrap().is_none();
    let _ = other.kill();
    let _ = other.wait();
    assert!(alive, "Stop killed an unrelated process");
}

#[tokio::test]
async fn a_core_dump_stops_as_one() {
    let h = harness(Script { supports_terminate: false, ..Default::default() });
    let id = h.start(core_dump_config()).await.unwrap();
    h.wait_event(
        |e| matches!(e, DebugEvent::Stopped { reason, description: None, thread_id: 1, .. } if reason == "core dump"),
    )
    .await;
    let launch = h.request("launch");
    assert_eq!(launch["arguments"]["mode"], "core");
    assert_eq!(launch["arguments"]["coreFilePath"], "/p/core");
    assert!(h.manager.capabilities(id).unwrap().core_dump);

    // Other Delve sessions keep the reason they report.
    let h = harness(Script::default());
    let exec = LaunchConfig { extra_json: Some(r#"{"mode": "exec"}"#.into()), ..core_dump_config() };
    let id = h.start(exec).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { reason, .. } if reason == "breakpoint")).await;
    assert!(!h.manager.capabilities(id).unwrap().core_dump);
}

#[tokio::test]
async fn a_core_dump_leaves_breakpoints_to_the_sessions_that_run() {
    let h = harness(Script { supports_terminate: false, ..Default::default() });
    let path = PathBuf::from("/p/main.go");
    h.manager.set_breakpoints("main", path.clone(), vec![bp(3)]).await.unwrap();
    let id = h.start(core_dump_config()).await.unwrap();
    let caps = h.manager.capabilities(id).unwrap();
    assert!(!caps.function_breakpoints && !caps.data_breakpoints && !caps.set_value);
    h.manager.set_breakpoints("main", path.clone(), vec![bp(3), bp(5)]).await.unwrap();
    assert!(!h.commands().iter().any(|c| c == "setBreakpoints" || c == "setExceptionBreakpoints"));
    assert!(h.manager.breakpoint_states(&path).iter().all(|s| !s.verified && s.message.is_none()));

    // The core dump is the window's first session, yet the next one decides what the gutter shows.
    let exec = LaunchConfig { extra_json: Some(r#"{"mode": "exec"}"#.into()), ..core_dump_config() };
    h.start(exec).await.unwrap();
    // The fake adapter moves the first one on its own.
    assert!(h.manager.breakpoint_states(&path)[1].verified);
    let states = h.manager.set_breakpoints("main", path.clone(), vec![bp(7)]).await.unwrap();
    assert!(states[0].verified);
}

#[test]
fn core_dump_frames_say_what_is_missing_and_what_is_the_runtimes() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let mine = file.path().to_string_lossy();
    let frame =
        |name: &str, path: &str| frame_from(&json!({"id": 1, "name": name, "line": 1, "source": {"path": path}}));
    // Built in place, and with `-trimpath`.
    for go_src in ["/opt/go/src/", ""] {
        let mut frames = vec![
            frame("runtime.raise", &format!("{go_src}runtime/sys_linux_arm64.s")),
            frame("maps.fatal", &format!("{go_src}runtime/panic.go")),
            frame("maps.(*Map).Delete", &format!("{go_src}internal/runtime/maps/map.go")),
            frame("runtime.serve", "/app/src/runtime/serve.go"),
            frame("main.main", &mine),
            frame_from(&json!({"id": 1, "name": "main.asm", "line": 0})),
        ];
        annotate_core_dump_frames(&mut frames);
        let hints: Vec<_> = frames.iter().map(|f| f.presentation_hint.as_deref()).collect();
        assert_eq!(hints, [Some("subtle"), Some("subtle"), Some("subtle"), None, None, None]);
        let missing: Vec<_> = frames.iter().map(|f| f.missing_source.as_deref()).collect();
        assert_eq!(missing, [Some("file"), Some("file"), Some("file"), Some("file"), None, None]);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_second_stop_kills_the_program_instead_of_waiting() {
    let mut child = std::process::Command::new("python3")
        .args(["-c", "import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(30)"])
        .spawn()
        .unwrap();
    let pid = child.id();
    let exited = Arc::new(AtomicBool::new(false));
    {
        let exited = exited.clone();
        std::thread::spawn(move || {
            let _ = child.wait();
            exited.store(true, Ordering::Release);
        });
    }
    let h = harness(Script { debuggee_pid: Some(pid), ..Default::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Initialized)).await;
    for _ in 0..100 {
        if h.manager.session(id).map(|s| s.debuggee_pid.load(Ordering::Acquire)).ok() == Some(i64::from(pid)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    let first = tokio::spawn({
        let manager = h.manager.clone();
        async move { manager.stop(id).await }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!exited.load(Ordering::Acquire), "the program is still alive while the first Stop waits");
    let started = Instant::now();
    h.manager.stop(id).await.unwrap();
    let first_result = tokio::time::timeout(Duration::from_secs(5), first).await.expect("the first Stop returns");
    first_result.unwrap().unwrap();
    assert!(started.elapsed() < Duration::from_secs(2), "a second Stop does not wait out the program");
    for _ in 0..100 {
        if exited.load(Ordering::Acquire) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(exited.load(Ordering::Acquire), "the second Stop killed the program");
}

#[cfg(unix)]
#[tokio::test]
async fn stop_reports_the_signal_as_the_exit_when_the_adapter_sends_no_exited() {
    let mut child = std::process::Command::new("python3").args(["-c", "import time; time.sleep(30)"]).spawn().unwrap();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    let h = harness(Script {
        debuggee_pid: Some(pid),
        supports_terminate: false,
        continued_after_stop: true,
        terminated_when_debuggee_exits: true,
        ..Default::default()
    });
    let id = h.start(config()).await.unwrap();
    let session = h.manager.session(id).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while session.debuggee_pid.load(Ordering::Acquire) != i64::from(pid) || session.suspended.get() {
        assert!(Instant::now() < deadline, "the program never reached the running state");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.manager.stop(id).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Exited { code: 143, signal: Some(15) })).await;
    h.wait_event(|e| matches!(e, DebugEvent::Terminated)).await;
    let events = h.events.lock();
    let debug: Vec<&DebugEvent> = events
        .iter()
        .filter_map(|e| match e {
            IdeEvent::Debug { event, .. } => Some(event),
            _ => None,
        })
        .collect();
    let exited = debug.iter().position(|e| matches!(e, DebugEvent::Exited { code: 143, signal: Some(15) })).unwrap();
    let terminated = debug.iter().position(|e| matches!(e, DebugEvent::Terminated)).unwrap();
    assert!(exited < terminated, "exited must come before terminated: {debug:?}");
    assert_eq!(debug.iter().filter(|e| matches!(e, DebugEvent::Exited { .. })).count(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn stop_waits_for_the_program_when_the_adapter_uses_javas_processid_event() {
    // Ignores SIGTERM: Stop must wait for the program, not assume the signal ended it.
    let mut child = std::process::Command::new("python3")
        .args(["-c", "import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(1)"])
        .spawn()
        .unwrap();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    let h = harness(Script { debuggee_pid: Some(pid), java_process_id: true, ..Default::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Initialized)).await;
    for _ in 0..100 {
        if h.manager.session(id).map(|s| s.debuggee_pid.load(Ordering::Acquire)).ok() == Some(i64::from(pid)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let started = Instant::now();
    h.manager.stop(id).await.unwrap();
    assert!(
        started.elapsed() >= Duration::from_millis(800),
        "stop returned after {:?}, before the program exited",
        started.elapsed()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn output_keeps_arriving_while_a_stopped_program_is_exiting() {
    // Ignores SIGTERM: Stop must wait for the program, not assume the signal ended it.
    let mut child = std::process::Command::new("python3")
        .args(["-c", "import signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(1)"])
        .spawn()
        .unwrap();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    let h = harness(Script { debuggee_pid: Some(pid), output_after_terminate: true, ..Default::default() });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Initialized)).await;
    for _ in 0..100 {
        if h.manager.session(id).map(|s| s.debuggee_pid.load(Ordering::Acquire)).ok() == Some(i64::from(pid)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let started = Instant::now();
    let stop = tokio::spawn({
        let manager = h.manager.clone();
        async move { manager.stop(id).await }
    });
    // The last line must reach the console while Stop still waits for the program.
    h.wait_event(|e| matches!(e, DebugEvent::Output { output, .. } if output == "late\n")).await;
    assert!(started.elapsed() < Duration::from_millis(800), "output arrived only after the program was gone");
    stop.await.unwrap().unwrap();
}

#[tokio::test]
async fn closing_a_project_stops_the_debug_sessions_it_started() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Initialized)).await;
    // The session's cwd is /p, whatever key it was started under.
    h.manager.stop_under(Path::new("/p")).await;
    h.wait_event(|e| matches!(e, DebugEvent::Terminated)).await;
    assert!(h.manager.sessions(None).is_empty(), "session {id:?} is gone");
}

#[cfg(unix)]
#[tokio::test]
async fn stop_kills_the_program_started_by_the_reported_launcher() {
    use std::io::BufRead;
    // java-debug reports the launcher shell; the JVM is its child. Stopping only the reported
    // pid orphans the program, which keeps running (and keeps its ports).
    let mut launcher = std::process::Command::new("sh")
        .args(["-c", "python3 -c 'import time; time.sleep(30)' & echo $!; wait"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let launcher_pid = launcher.id();
    let mut line = String::new();
    std::io::BufReader::new(launcher.stdout.take().unwrap()).read_line(&mut line).unwrap();
    let program: i32 = line.trim().parse().expect("child pid");
    // Reap the launcher: a zombie still "exists" for `kill(pid, 0)`, unlike the shell jdtls reaps.
    std::thread::spawn(move || {
        let _ = launcher.wait();
    });

    let h = harness(Script {
        debuggee_pid: Some(launcher_pid),
        supports_terminate: false, // java-debug does not advertise it
        ..Default::default()
    });
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Initialized)).await;
    for _ in 0..100 {
        if h.manager.session(id).map(|s| s.debuggee_pid.load(Ordering::Acquire)).ok() == Some(i64::from(launcher_pid)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.manager.stop(id).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while unsafe { libc::kill(program, 0) } == 0 {
        assert!(Instant::now() < deadline, "the program the launcher started survived stop");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[test]
fn delve_leftovers_are_removed_without_touching_other_files() {
    let dir = std::env::temp_dir().join(format!("openidea-delve-bin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["__debug_bin", "__debug_bin833767175", "__debug_bin.exe", "__debug_bin.exe3323301925"] {
        std::fs::write(dir.join(name), b"bin").unwrap();
    }
    // Lookalikes that are not Delve's own binaries stay: sources, a future
    // in-progress build, and a directory that happens to share the name.
    for name in ["__debug_bin.go", "__debug_bin.go.exe", "__debug_bin12.go", "main.go"] {
        std::fs::write(dir.join(name), b"keep").unwrap();
    }
    std::fs::create_dir(dir.join("__debug_bin.dir")).unwrap();
    remove_delve_binaries(&dir);
    for name in ["__debug_bin", "__debug_bin833767175", "__debug_bin.exe", "__debug_bin.exe3323301925"] {
        assert!(!dir.join(name).exists(), "{name} should be gone");
    }
    for name in ["__debug_bin.go", "__debug_bin.go.exe", "__debug_bin12.go", "main.go", "__debug_bin.dir"] {
        assert!(dir.join(name).exists(), "{name} should stay");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn rdbg_drains_test_output_after_dap_closes_before_killing_the_process() {
    struct Launcher;
    impl AdapterLauncher for Launcher {
        fn launch(&self, _spec: AdapterSpec, _reuse: Option<u16>) -> LaunchFuture {
            Box::pin(async {
                let (client, server) = tokio::io::duplex(1 << 16);
                tokio::spawn(fake_adapter(server, Arc::default(), Script::default()));
                let mut command = tokio::process::Command::new("/bin/sh");
                ide_core::process::own_group(command.as_std_mut());
                let mut child = command
                    .args(["-c", "sleep 1; printf 'test summary\\n'"])
                    .stdout(std::process::Stdio::piped())
                    .kill_on_drop(true)
                    .spawn()
                    .unwrap();
                let mut stdout = child.stdout.take().unwrap();
                let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
                tokio::spawn(async move {
                    let mut text = String::new();
                    tokio::io::AsyncReadExt::read_to_string(&mut stdout, &mut text).await.unwrap();
                    let _ = tx.send(("stdout", text));
                });
                let (reader, writer) = tokio::io::split(client);
                Ok(AdapterIo {
                    launch_after_configuration: false,
                    reader: Box::new(reader),
                    writer: Box::new(writer),
                    child: Some(child),
                    port: None,
                    stderr: Arc::default(),
                    program_output: Some(rx),
                })
            })
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let manager = DebugManager::with_launcher(Arc::new(LanguageRegistry::from_configs(Vec::new())), Arc::new(Launcher));
    let events = Arc::new(Mutex::new(Vec::new()));
    let collected = events.clone();
    let owner = SessionOwner::new("rdbg-test", Arc::new(move |e| collected.lock().push(e)));
    let id = manager
        .start(
            LaunchConfig { adapter: "rdbg".into(), cwd: Some(dir.path().into()), extra_json: None, ..config() },
            owner,
        )
        .await
        .unwrap();
    manager.session(id).unwrap().conn.close();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !manager.sessions(None).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(events.lock().iter().any(|e| matches!(e,
        IdeEvent::Debug { event: DebugEvent::Output { output, .. }, .. } if output == "test summary\n"
    )));
}

#[cfg(unix)]
#[tokio::test]
async fn cleanup_ends_the_adapter_tree_without_a_process_event() {
    use tokio::io::AsyncBufReadExt;

    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    let session = h.manager.session(id).unwrap();
    let mut command = tokio::process::Command::new("python3");
    ide_core::process::own_group(command.as_std_mut());
    command
        .args([
            "-u",
            "-c",
            "import subprocess,sys,time; subprocess.Popen([sys.executable, '-u', '-c', \
             \"import socket,time; s=socket.socket(); s.bind(('127.0.0.1',0)); s.listen(); \
             print(s.getsockname()[1],flush=True); time.sleep(60)\"]); time.sleep(60)",
        ])
        .stdout(std::process::Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let port: u16 = lines.next_line().await.unwrap().unwrap().parse().unwrap();
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err(), "the descendant holds the port");
    let pid = child.id().unwrap();
    *session.adapter_process.lock() = Some(child);
    session.kill_processes();
    let deadline = Instant::now() + Duration::from_secs(3);
    while std::net::TcpListener::bind(("127.0.0.1", port)).is_err() {
        if Instant::now() >= deadline {
            ide_core::process::kill_tree_of(pid);
            panic!("adapter cleanup left its descendant holding the port");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    h.manager.stop(id).await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn stop_detaches_from_an_attached_program() {
    let mut child = std::process::Command::new("sleep").arg("60").spawn().unwrap();
    let h = harness(Script { debuggee_pid: Some(child.id()), ..Default::default() });
    let id = h.start(LaunchConfig { request: "attach".into(), ..config() }).await.unwrap();
    h.manager.stop(id).await.unwrap();
    let alive = child.try_wait().unwrap().is_none();
    let _ = child.kill();
    let _ = child.wait();
    assert!(alive, "Stop killed the attached program");
    assert!(!h.commands().contains(&"terminate".to_owned()));
    assert_eq!(h.request("disconnect")["arguments"]["terminateDebuggee"], false);
    assert!(
        !h.events.lock().iter().any(|e| matches!(e, IdeEvent::Debug { event: DebugEvent::Exited { .. }, .. })),
        "detaching from an attached program must not report its exit"
    );
}

/// Xcode Debug: lldb-dap attaches to the app a run launched suspended. Stop ends the app through
/// the debugger; detaching would leave it stopped with the run's SIGTERM, holding the simulator.
#[tokio::test]
async fn stop_ends_a_native_program_a_run_started_for_the_debugger() {
    let h = harness(Script::default());
    let linked = |adapter: &str| LaunchConfig {
        adapter: adapter.into(),
        request: "attach".into(),
        extra_json: Some(json!({ RUN_LINK: 7, "pid": 4242 }).to_string()),
        ..config()
    };
    let id = h.start(linked("lldb-dap")).await.unwrap();
    h.manager.stop(id).await.unwrap();
    assert_eq!(h.request("disconnect")["arguments"]["terminateDebuggee"], true);

    // Another adapter's attach to a run (a Gradle test worker JVM) still only detaches.
    let h = harness(Script::default());
    let id = h.start(linked("debugpy")).await.unwrap();
    h.manager.stop(id).await.unwrap();
    assert_eq!(h.request("disconnect")["arguments"]["terminateDebuggee"], false);
}

/// Xcode Debug's attach goes to the shared lldb-dap server, which keeps the system libraries
/// parsed by earlier sessions (#6665 E7); other sessions start their own adapter.
#[tokio::test]
async fn only_an_lldb_dap_attach_to_a_run_shares_the_server() {
    struct CaptureLauncher {
        inner: FakeLauncher,
        shared: Arc<parking_lot::Mutex<Vec<bool>>>,
    }
    impl AdapterLauncher for CaptureLauncher {
        fn launch(&self, spec: AdapterSpec, reuse: Option<u16>) -> LaunchFuture {
            self.shared.lock().push(spec.shared);
            self.inner.launch(spec, reuse)
        }
    }
    let shared: Arc<parking_lot::Mutex<Vec<bool>>> = Arc::default();
    let launcher = CaptureLauncher {
        inner: FakeLauncher { log: Arc::default(), script: Script::default() },
        shared: shared.clone(),
    };
    let manager = DebugManager::with_launcher(Arc::new(LanguageRegistry::from_configs(Vec::new())), Arc::new(launcher));
    let session = |adapter: &str, request: &str, linked: bool, xcode: bool| LaunchConfig {
        adapter: adapter.into(),
        request: request.into(),
        extra_json: Some(
            if linked {
                json!({ RUN_LINK: 7, XCODE_ATTACH: xcode, "pid": 4242 })
            } else {
                json!({ XCODE_ATTACH: xcode, "pid": 4242 })
            }
            .to_string(),
        ),
        ..config()
    };
    for launch in [
        session("lldb-dap", "attach", true, true),
        session("lldb-dap", "attach", true, false),
        session("lldb-dap", "attach", false, true),
        session("lldb-dap", "launch", true, true),
        session("debugpy", "attach", true, true),
    ] {
        let (owner, _) = recording_owner("main");
        manager.start(launch, owner).await.unwrap();
    }
    assert_eq!(*shared.lock(), [true, false, false, false, false]);
}
