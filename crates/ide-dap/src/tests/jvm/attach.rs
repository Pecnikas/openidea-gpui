#[cfg(unix)]
use crate::jvm::jvm_memory::threads::{JvmThreadsResult, JvmThreadsUnavailable};
use crate::jvm::jvm_memory::{JvmMemoryResult, JvmMemoryUnavailable};
#[cfg(unix)]
use crate::jvm::{jdwp, jvm_memory};
use crate::jvm::{kotlin, kotlin_lsp};
#[cfg(unix)]
use crate::manager::start::RUN_LINK;
use crate::model::LaunchConfig;
#[cfg(unix)]
use crate::session::Session;
#[cfg(unix)]
use crate::tests::{Harness, event_sessions};
use crate::tests::{Script, config, harness};
#[cfg(unix)]
use ide_core::event::DebugEvent;
#[cfg(unix)]
use ide_core::{DebugSessionId, RunId};
#[cfg(unix)]
use parking_lot::Mutex;
#[cfg(unix)]
use serde_json::Value;
use serde_json::json;
#[cfg(unix)]
use std::sync::Arc;
#[cfg(unix)]
use std::sync::atomic::Ordering;
use std::time::Duration;

pub(in crate::tests) fn java_config(request: &str) -> LaunchConfig {
    LaunchConfig { adapter: "java-debug".into(), request: request.into(), extra_json: None, ..config() }
}

pub(super) fn remote_attach(adapter: &str, project: &std::path::Path) -> LaunchConfig {
    LaunchConfig {
        adapter: adapter.into(),
        cwd: Some(project.to_owned().into()),
        extra_json: Some(json!({"projectRoot": project, "hostName": "10.0.0.5", "port": 5005}).to_string()),
        ..java_config("attach")
    }
}

#[tokio::test]
async fn attach_session_reports_capability() {
    let h = harness(Script::default());
    let project = tempfile::tempdir().unwrap();
    for adapter in ["java-debug", kotlin::ADAPTER] {
        let id = h.start(remote_attach(adapter, project.path())).await.unwrap();
        let caps = h.manager.capabilities(id).unwrap();
        assert!(caps.jvm_memory, "{adapter}");
        assert_eq!(caps.jvm_heap, caps.jvm_memory, "{adapter}");
    }

    let id = h.start(config()).await.unwrap();
    let caps = h.manager.capabilities(id).unwrap();
    assert!(!caps.jvm_memory);
    assert_eq!(caps.jvm_heap, caps.jvm_memory);
    assert_eq!(
        h.manager.jvm_memory_classes(id).await.unwrap(),
        JvmMemoryResult::Unavailable { reason: JvmMemoryUnavailable::NoJvmProcess, can_count_when_paused: false }
    );
}

#[cfg(unix)]
#[tokio::test]
async fn ended_attach_session_without_pid_reports_program_exited() {
    let h = harness(Script::default());
    let project = tempfile::tempdir().unwrap();
    let id = h.start(remote_attach("java-debug", project.path())).await.unwrap();
    h.manager.session(id).unwrap().terminated.store(true, Ordering::Release);
    assert_eq!(
        h.manager.jvm_memory_classes(id).await.unwrap(),
        JvmMemoryResult::Unavailable { reason: JvmMemoryUnavailable::ProgramExited, can_count_when_paused: false }
    );
}

#[cfg(unix)]
#[tokio::test]
async fn listen_mode_attach_is_not_scanned() {
    let h = harness(Script::default());
    let scans = Arc::new(Mutex::new(Vec::new()));
    let counted = scans.clone();
    h.manager.set_jvm_finder(Arc::new(move |port, _| {
        counted.lock().push(port);
        None
    }));
    let (_jvm, relay) = jdwp::tests::connected_jvm().await;
    let mut cfg = java_config("attach");
    cfg.extra_json = Some(json!({"hostName": "127.0.0.1", "port": relay}).to_string());
    let id = h.start(cfg).await.unwrap();
    assert_eq!(
        h.manager.jvm_memory_classes(id).await.unwrap(),
        JvmMemoryResult::Unavailable {
            reason: JvmMemoryUnavailable::ListenModeNotSupported,
            can_count_when_paused: false
        }
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(scans.lock().is_empty());
}

/// The debugger attaches through a relay port, the memory view needs the JVM behind it.
#[cfg(unix)]
#[tokio::test]
async fn a_waited_for_jvm_is_known_by_its_own_port() {
    let h = harness(Script::default());
    h.manager.set_jvm_finder(Arc::new(|_, _| Some(4242)));
    let jvm = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = jvm.local_addr().unwrap().port();
    let accepted = tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut jvm = jvm.accept().await.unwrap().0;
        let mut hello = [0; 14];
        jvm.read_exact(&mut hello).await.unwrap();
        jvm.write_all(&hello).await.unwrap();
        jvm
    });
    let relay = h.manager.wait_for_jvm(port, ide_core::CancellationToken::new()).await.unwrap().unwrap();
    let _jvm = accepted.await.unwrap();
    let mut cfg = java_config("attach");
    cfg.extra_json = Some(json!({"hostName": "127.0.0.1", "port": relay}).to_string());
    let id = h.start(cfg).await.unwrap();
    let session = h.manager.session(id).unwrap();
    assert_eq!(session.jdwp_port.get(), Some(&port));
    assert_eq!(session.jvm_pid.load(Ordering::Acquire), 4242);
    assert!(!session.listen_relay.load(Ordering::Acquire));
}

#[cfg(unix)]
#[tokio::test]
async fn remote_host_is_not_scanned() {
    let h = harness(Script::default());
    let project = tempfile::tempdir().unwrap();
    let id = h.start(remote_attach("java-debug", project.path())).await.unwrap();
    let session = h.manager.session(id).unwrap();
    assert_eq!(session.jdwp_port.get(), None);
    assert_eq!(
        h.manager.jvm_memory_classes(id).await.unwrap(),
        JvmMemoryResult::Unavailable {
            reason: JvmMemoryUnavailable::AttachedJvmNotFound,
            can_count_when_paused: false
        }
    );
    assert_eq!(session.jvm_pid.load(Ordering::Acquire), 0);
}

/// The Memory view asks as soon as the session appears, while its JVM is still being looked up:
/// answering then would claim there is no JVM to ask.
#[cfg(unix)]
#[tokio::test]
async fn memory_asked_while_an_attach_connects_waits_for_its_jvm() {
    let h = harness(Script { delay_initialize: Some(Duration::from_millis(300)), ..Script::default() });
    let project = tempfile::tempdir().unwrap();
    let (manager, owner) = (h.manager.clone(), h.owner.clone());
    let config = remote_attach("java-debug", project.path());
    let start = tokio::spawn(async move { manager.start(config, owner).await });
    h.wait_event(|e| matches!(e, DebugEvent::Started { .. })).await;
    let id = DebugSessionId(*event_sessions(&h.events).first().unwrap());
    let session = h.manager.session(id).unwrap();
    assert!(session.attach_target.get().is_none(), "asked too late to cover the connecting session");

    h.manager.jvm_memory_classes(id).await.unwrap();
    assert!(session.attach_target.get().is_some(), "answered before the attach was looked at");
    start.await.unwrap().unwrap();
}

/// A JVM clears its JDWP listener address once a debugger connects, so only a scan made before
/// the `attach` request can tell it by its port.
#[cfg(unix)]
#[tokio::test]
async fn local_attach_finds_its_jvm_before_the_debugger_connects() {
    let h = harness(Script::default());
    let log = h.log.clone();
    h.manager.set_jvm_finder(Arc::new(move |port, _| {
        std::thread::sleep(Duration::from_millis(50));
        let attached = log.lock().iter().any(|m| m["command"] == "attach");
        (port == 5005 && !attached).then_some(4242)
    }));
    let mut cfg = java_config("attach");
    cfg.extra_json = Some(json!({"hostName": "127.0.0.1", "port": 5005}).to_string());
    let id = h.start(cfg).await.unwrap();
    let session = h.manager.session(id).unwrap();
    assert_eq!(session.jvm_pid.load(Ordering::Acquire), 4242);
}

/// Gradle bootRun Debug: the JVM has no attach listener, so the session never learns its pid. The
/// run's dump still goes through the session and, the program being stopped, signals nothing.
#[cfg(unix)]
#[tokio::test]
async fn a_run_dump_goes_through_the_session_attached_to_the_run() {
    let h = harness(Script::default());
    let project = tempfile::tempdir().unwrap();
    let mut cfg = remote_attach("java-debug", project.path());
    let mut extra: Value = serde_json::from_str(cfg.extra_json.as_deref().unwrap()).unwrap();
    extra[RUN_LINK] = json!(7);
    cfg.extra_json = Some(extra.to_string());
    let id = h.start(cfg).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    assert!(h.request("attach")["arguments"].get(RUN_LINK).is_none(), "IDE-side only");
    let session = h.manager.session(id).unwrap();
    assert_eq!((session.run, session.jvm_pid.load(Ordering::Acquire)), (Some(RunId(7)), 0));

    // `sleep` stands in for the JVM: a SIGQUIT would end it.
    let mut jvm = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let pid = jvm.id();
    assert_eq!(h.manager.jvm_session_of(RunId(7), pid).map(|s| s.id), Some(id));
    assert!(h.manager.jvm_session_of(RunId(8), pid).is_none());
    let dump = h.manager.debugged_jvm_thread_dump(RunId(7), pid, None).await.unwrap().unwrap();
    let alive = jvm.try_wait().unwrap().is_none();
    let _ = jvm.kill();
    let _ = jvm.wait();
    assert_eq!(
        dump,
        JvmThreadsResult::Unavailable {
            reason: JvmThreadsUnavailable::Jvm { reason: JvmMemoryUnavailable::ListenerNotRunning }
        }
    );
    assert!(alive, "the stopped JVM was signalled");
}

/// A run's Dump Threads reaches the session attached to the run's JVM, not the plain run path.
#[cfg(unix)]
#[tokio::test]
async fn a_run_jvm_is_found_by_the_session_attached_to_it() {
    let h = harness(Script::default());
    h.manager.set_jvm_finder(Arc::new(|port, _| (port == 5005).then_some(4242)));
    let mut cfg = java_config("attach");
    cfg.extra_json = Some(json!({"hostName": "127.0.0.1", "port": 5005}).to_string());
    let id = h.start(cfg).await.unwrap();
    assert_eq!(h.manager.jvm_session_of(RunId(1), 4242).map(|s| s.id), Some(id));
    assert!(h.manager.jvm_session_of(RunId(1), 4243).is_none());
    assert!(h.manager.debugged_jvm_thread_dump(RunId(1), 4243, None).await.is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn local_attach_remembers_its_jdwp_port() {
    let h = harness(Script::default());
    let ports = Arc::new(Mutex::new(Vec::new()));
    let asked = ports.clone();
    h.manager.set_jvm_finder(Arc::new(move |port, _| {
        asked.lock().push(port);
        Some(4242)
    }));
    let mut cfg = java_config("attach");
    cfg.extra_json = Some(json!({"hostName": "localhost", "port": "5005"}).to_string());
    let id = h.start(cfg).await.unwrap();
    let session = h.manager.session(id).unwrap();
    assert_eq!(session.jdwp_port.get(), Some(&5005));
    assert_eq!(h.request("attach")["arguments"]["port"], "5005");
    for _ in 0..200 {
        if session.jvm_pid.load(Ordering::Acquire) != 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(session.jvm_pid.load(Ordering::Acquire), 4242);
    assert_eq!(ports.lock().first(), Some(&5005));
}

/// A fake `find_jvm_by_jdwp_port` for the JVM 4242, recording whether each scan ran while
/// suspended. A JVM not `safe_while_suspended` (JDK below 17) is skipped by a suspended scan.
#[cfg(unix)]
fn counting_find(
    safe_while_suspended: bool,
) -> (Arc<Mutex<Vec<bool>>>, impl Fn(bool) -> Option<u32> + Clone + Send + 'static) {
    let scans = Arc::new(Mutex::new(Vec::new()));
    let counted = scans.clone();
    (scans, move |suspended| {
        counted.lock().push(suspended);
        (!suspended || safe_while_suspended).then_some(4242)
    })
}

#[cfg(unix)]
async fn suspended_remote_attach(h: &Harness) -> Arc<Session> {
    let project = tempfile::tempdir().unwrap();
    let id = h.start(remote_attach("java-debug", project.path())).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let session = h.manager.session(id).unwrap();
    assert!(session.suspended.get());
    session
}

#[cfg(unix)]
#[tokio::test]
async fn background_scan_skips_an_old_jdk_while_suspended() {
    let h = harness(Script::default());
    let session = suspended_remote_attach(&h).await;
    let (scans, find) = counting_find(false);
    let task =
        jvm_memory::watch_for_attached_jvm(&session, 5005, find, Duration::from_millis(5), Duration::from_secs(5));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!scans.lock().is_empty() && scans.lock().iter().all(|&suspended| suspended));
    assert_eq!(session.jvm_pid.load(Ordering::Acquire), 0);

    session.suspended.continued(None, true);
    tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
    assert_eq!(scans.lock().last(), Some(&false));
    assert_eq!(session.jvm_pid.load(Ordering::Acquire), 4242);
}

#[cfg(unix)]
#[tokio::test]
async fn background_scan_finds_a_jdk_17_or_later_while_suspended() {
    let h = harness(Script::default());
    let session = suspended_remote_attach(&h).await;
    let (scans, find) = counting_find(true);
    let task =
        jvm_memory::watch_for_attached_jvm(&session, 5005, find, Duration::from_millis(5), Duration::from_secs(5));
    tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
    assert_eq!(*scans.lock(), [true]);
    assert_eq!(session.jvm_pid.load(Ordering::Acquire), 4242);
}

#[cfg(unix)]
#[tokio::test]
async fn background_scan_keeps_a_known_pid_and_stops_with_the_session() {
    let h = harness(Script::default());
    let project = tempfile::tempdir().unwrap();
    let id = h.start(remote_attach("java-debug", project.path())).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let session = h.manager.session(id).unwrap();
    session.suspended.continued(None, true);
    session.jvm_pid.store(7, Ordering::Release);
    let watch = |find| {
        jvm_memory::watch_for_attached_jvm(&session, 5005, find, Duration::from_millis(5), Duration::from_secs(5))
    };
    let (scans, find) = counting_find(true);
    tokio::time::timeout(Duration::from_secs(2), watch(find)).await.unwrap().unwrap();
    assert!(scans.lock().is_empty(), "a known pid needs no scan");
    assert_eq!(session.jvm_pid.load(Ordering::Acquire), 7);

    // A refresh stores the pid while this scan is still running.
    session.jvm_pid.store(0, Ordering::Release);
    let racing = session.clone();
    let find = move |_| {
        racing.jvm_pid.store(7, Ordering::Release);
        Some(4242)
    };
    let task =
        jvm_memory::watch_for_attached_jvm(&session, 5005, find, Duration::from_millis(5), Duration::from_secs(5));
    tokio::time::timeout(Duration::from_secs(2), task).await.unwrap().unwrap();
    assert_eq!(session.jvm_pid.load(Ordering::Acquire), 7, "a pid stored first is kept");

    h.manager.stop(id).await.unwrap();
    let (scans, find) = counting_find(true);
    tokio::time::timeout(Duration::from_secs(2), watch(find)).await.unwrap().unwrap();
    assert!(scans.lock().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn unknown_pid_reports_no_jvm_process() {
    let h = harness(Script::default());
    let id = h.start(java_config("launch")).await.unwrap();
    assert!(h.manager.capabilities(id).unwrap().jvm_memory);
    assert_eq!(
        h.manager.jvm_memory_classes(id).await.unwrap(),
        JvmMemoryResult::Unavailable { reason: JvmMemoryUnavailable::NoJvmProcess, can_count_when_paused: false }
    );
}

pub(super) fn kotlin_attach(project: &std::path::Path, host: &str, port: u16) -> LaunchConfig {
    LaunchConfig {
        adapter: kotlin::ADAPTER.into(),
        cwd: Some(project.to_owned().into()),
        extra_json: Some(json!({"projectRoot": project, "hostName": host, "port": port}).to_string()),
        ..java_config("attach")
    }
}

#[test]
fn link_options_hold_only_for_fwcd() {
    assert!(kotlin::link_options(kotlin::ADAPTER).hold_resumes);
    assert!(!kotlin::link_options(kotlin_lsp::ADAPTER).hold_resumes);
    assert!(!kotlin::link_options("x").hold_resumes);
}

#[tokio::test]
async fn kotlin_session_installs_link_inspector() {
    let h = harness(Script::default());
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_attach(project.path(), "127.0.0.1", 5005)).await.unwrap();
    let session = h.manager.session(id).unwrap();
    assert!(session.jdwp_link.lock().is_some());
    assert!(session.jvm_inspector.lock().is_some());
}

#[tokio::test]
async fn attach_target_recorded_before_kotlin_rewrite() {
    let h = harness(Script::default());
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_attach(project.path(), "10.0.0.5", 5005)).await.unwrap();
    let session = h.manager.session(id).unwrap();
    assert_eq!(session.attach_target.get(), Some(&("10.0.0.5".to_owned(), 5005)));
    let sent = &h.request("attach")["arguments"];
    assert_eq!(sent["hostName"], "127.0.0.1");
    let link_port = sent["port"].as_u64().unwrap();
    assert!(link_port != 0 && link_port != 5005);
}

#[tokio::test]
async fn java_attach_records_target() {
    let h = harness(Script::default());
    let mut cfg = java_config("attach");
    cfg.extra_json = Some(json!({"hostName": "localhost", "port": 5005}).to_string());
    let id = h.start(cfg).await.unwrap();
    let session = h.manager.session(id).unwrap();
    assert_eq!(session.attach_target.get(), Some(&("localhost".to_owned(), 5005)));
    assert!(session.jdwp_link.lock().is_none());
    assert!(session.jvm_inspector.lock().is_none());
}

#[tokio::test]
async fn attach_target_recorded_for_any_adapter() {
    let h = harness(Script::default());
    let mut cfg = java_config("attach");
    // "x" is not a registered adapter; debugpy has no JVM link or memory support.
    cfg.adapter = "debugpy".into();
    cfg.extra_json = Some(json!({"hostName": "h", "port": 7}).to_string());
    let id = h.start(cfg).await.unwrap();
    assert_eq!(h.manager.session(id).unwrap().attach_target.get(), Some(&("h".to_owned(), 7)));
}

#[tokio::test]
async fn launch_sessions_have_no_attach_target() {
    let h = harness(Script::default());
    let id = h.start(java_config("launch")).await.unwrap();
    assert_eq!(h.manager.session(id).unwrap().attach_target.get(), None);
}

#[tokio::test]
async fn closing_the_session_drops_the_link() {
    let h = harness(Script { hang_up_on_pause: true, ..Script::default() });
    let project = tempfile::tempdir().unwrap();
    let id = h.start(kotlin_attach(project.path(), "127.0.0.1", 5005)).await.unwrap();
    let session = h.manager.session(id).unwrap();
    assert!(session.jdwp_link.lock().is_some() && session.jvm_inspector.lock().is_some());
    let _ = session.conn.request_timeout("pause", json!({"threadId": 1}), Duration::from_secs(2)).await;
    for _ in 0..200 {
        if h.manager.session(id).is_err() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(session.jdwp_link.lock().is_none());
    assert!(session.jvm_inspector.lock().is_none());
}
