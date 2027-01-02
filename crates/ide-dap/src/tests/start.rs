#[cfg(unix)]
use super::{Log, recording_owner};
use super::{Script, bp, config, harness, running_program};
#[cfg(unix)]
use crate::manager::DebugManager;
use crate::model::{Breakpoint, BreakpointState, LaunchConfig};
use crate::protocol::exit_note;
#[cfg(unix)]
use crate::tests::adapters::{fake_editor, godot_launch, reserved_port};
use crate::tests::breakpoints::{function_bp, requests};
use ide_core::event::DebugEvent;
#[cfg(unix)]
use ide_language::LanguageRegistry;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(start_paused = true)]
async fn slow_launch_and_attach_follow_adapter_startup() {
    for request in ["launch", "attach"] {
        for before_initialized in [true, false] {
            let delay = Duration::from_secs(125);
            let h = harness(Script {
                initialized_delay: if before_initialized { delay } else { Duration::ZERO },
                launch_delay: if before_initialized { Duration::ZERO } else { delay },
                ..Script::default()
            });
            let config = LaunchConfig { request: request.into(), ..config() };
            let id = h.start(config).await.expect("a slow adapter can finish starting");
            h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
            assert!(!h.commands().iter().any(|c| c == "terminate" || c == "disconnect"));
            h.manager.stop(id).await.unwrap();
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_slow_configuration_done_is_waited_for() {
    let h = harness(Script { configuration_done_delay: Duration::from_secs(125), ..Script::default() });
    let id = h
        .start(LaunchConfig { adapter: "codelldb".into(), ..config() })
        .await
        .expect("the adapter answers once the program is loaded");
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    h.manager.stop(id).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn stop_cancels_pending_launch_and_attach() {
    for request in ["launch", "attach"] {
        for configured in [false, true] {
            let h = harness(Script { pending_startup: Some(configured), ..Script::default() });
            let config = LaunchConfig { request: request.into(), ..config() };
            let start = h.start(config);
            tokio::pin!(start);
            let stop = async {
                loop {
                    let command = if configured { "configurationDone" } else { request };
                    if h.commands().iter().any(|c| c == command) {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
                let id = h.manager.sessions(None)[0].id;
                h.manager.stop(id).await.unwrap();
            };
            let (result, ()) = tokio::join!(&mut start, stop);
            assert_eq!(result.unwrap_err().kind, ide_core::error::ErrorKind::Cancelled);
            assert!(h.manager.sessions(None).is_empty());
        }
    }
}

/// GDB 15 must receive breakpoints and configurationDone before launch.
#[tokio::test(start_paused = true)]
async fn gdb_15_launch_waits_for_the_configuration() {
    for deferred in [false, true] {
        let h =
            harness(Script { gdb15_starts_at_launch: true, launch_after_configuration: deferred, ..Script::default() });
        let result = h.start(LaunchConfig { adapter: "gdb".into(), ..config() }).await;
        if deferred {
            let id = result.expect("GDB 15 defers its launch past the configuration");
            let commands = h.commands();
            let pos = |c: &str| commands.iter().position(|x| x == c).unwrap();
            assert!(pos("launch") > pos("configurationDone"), "{commands:?}");
            h.manager.stop(id).await.unwrap();
        } else {
            let error = result.unwrap_err();
            assert!(error.message.contains("configurationDone failed: notStopped"), "{}", error.message);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn gdb_attach_keeps_the_normal_configuration_order() {
    let h = harness(Script { launch_after_configuration: true, ..Script::default() });
    let id = h.start(LaunchConfig { adapter: "gdb".into(), request: "attach".into(), ..config() }).await.unwrap();
    let commands = h.commands();
    let pos = |c: &str| commands.iter().position(|x| x == c).unwrap();
    assert!(pos("attach") < pos("configurationDone"), "{commands:?}");
    h.manager.stop(id).await.unwrap();
}

/// What lldb-dap of Swift 6.4 gives at a stop on `#expect`: the frame has the disassembly for its source, and the
/// line is one of that text. The file of the breakpoint that was hit must not get it.
#[tokio::test]
async fn a_line_of_lldb_s_disassembly_is_not_put_in_the_source_file() {
    let frame = json!({
        "id": 10, "name": "TallySuite.singlePrice()", "line": 8, "column": 1, "presentationHint": "normal",
        "instructionPointerReference": "0x1000",
        "source": {
            "name": "TallyTests`TallyTests.TallySuite.singlePrice() -> ()",
            "path": "/p/.build/out/Products/Debug/TallyTests.xctest/Contents/MacOS/TallyTests`TallyTests.TallySuite.singlePrice() -> ()",
            "presentationHint": "deemphasize", "sourceReference": 1,
        },
    });
    let h = harness(Script { library_frame: Some(frame), ..Script::default() });
    let file = PathBuf::from("/p/Tests/TallyTests/TallySwiftTests.swift");
    h.manager.set_breakpoints(&h.owner.key, file, vec![bp(11)]).await.unwrap();
    let id = h.start(LaunchConfig { adapter: "codelldb".into(), ..config() }).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let frames = h.manager.stack_trace(id, 1).await.unwrap();
    assert_eq!(frames[0].path, None);
    assert_eq!(frames[0].presentation_hint.as_deref(), Some("normal"));
}

/// A new launch waits for the program of an ended session, but never for one the user started.
#[tokio::test]
async fn only_a_launched_program_counts_as_ending_after_its_session() {
    for request in ["launch", "attach"] {
        let pid = running_program();
        let ending = if request == "launch" { vec![pid] } else { Vec::new() };
        let h = harness(Script { debuggee_pid: Some(pid), ..Script::default() });
        let id = h.start(LaunchConfig { request: request.into(), ..config() }).await.unwrap();
        for _ in 0..500 {
            if h.manager.debuggee_pids() == [pid] {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(h.manager.debuggee_pids(), [pid], "{request}");
        assert!(h.manager.ending_debuggees().is_empty(), "{request}");
        h.manager.stop(id).await.unwrap();
        assert!(h.manager.debuggee_pids().is_empty(), "{request}");
        assert_eq!(h.manager.ending_debuggees(), ending, "{request}");
    }
}

#[tokio::test(start_paused = true)]
async fn gdb_run_environment_overrides_preserve_inheritance() {
    for explicit in [None, Some(r#"{"env":{"ONLY":"explicit"}}"#)] {
        let h = harness(Script::default());
        let id = h
            .start(LaunchConfig { adapter: "gdb".into(), extra_json: explicit.map(str::to_owned), ..config() })
            .await
            .unwrap();
        let session = h.manager.session(id).unwrap();
        {
            let log = h.log.lock();
            let args = &log.iter().find(|m| m["command"] == "launch").unwrap()["arguments"];
            if explicit.is_some() {
                assert_eq!(args["env"], json!({"ONLY": "explicit"}));
                assert!(session.spec.env.is_empty());
            } else {
                assert!(args.get("env").is_none(), "GDB must inherit its process environment");
                assert!(session.spec.env.contains(&("A".into(), "1".into())));
            }
        }
        h.manager.stop(id).await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn startup_still_reports_adapter_failure_and_connection_closure() {
    for request in ["launch", "attach"] {
        let h = harness(Script { startup_error: Some("interpreter could not start"), ..Script::default() });
        let error = h.start(LaunchConfig { request: request.into(), ..config() }).await.unwrap_err();
        assert_eq!(error.message, format!("{request} failed: interpreter could not start"));
        assert!(h.manager.sessions(None).is_empty());
        let h = harness(Script { close_during_startup: true, ..Script::default() });
        let error = h.start(LaunchConfig { request: request.into(), ..config() }).await.unwrap_err();
        assert!(error.message.contains("debug adapter `debugpy` exited during startup"), "{error}");
        assert!(h.manager.sessions(None).is_empty());
    }
}

#[tokio::test]
async fn an_adapter_that_could_not_load_on_windows_says_why() {
    // STATUS_DLL_NOT_FOUND, as Windows' loader ends a program whose DLL is missing.
    let code = 0xC000_0135_u32 as i32;
    let h = harness(Script {
        close_during_startup: true,
        exit_code: Some(if cfg!(windows) { code } else { 1 }),
        ..Script::default()
    });
    let error = h.start(config()).await.unwrap_err();
    let first = error.message.lines().next().unwrap_or_default();
    if cfg!(windows) {
        assert_eq!(
            first,
            "debug adapter `debugpy` exited during startup (exit code 0xC0000135: a DLL it needs was not found)"
        );
    } else {
        assert_eq!(first, "debug adapter `debugpy` exited during startup");
    }
}

/// The startup error gives the exit code of an adapter that ended by itself. One still running when the
/// connection closed is ended by the cleanup, and that kill's code (1 on Windows) is not the adapter's.
#[tokio::test]
async fn only_an_adapter_that_ended_by_itself_gives_its_exit_code() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    let session = h.manager.session(id).unwrap();
    let spawn = |windows: &[&str], unix: &[&str]| {
        let (program, args) = if cfg!(windows) { windows } else { unix }.split_first().unwrap();
        tokio::process::Command::new(program).args(args).stdout(std::process::Stdio::null()).spawn().unwrap()
    };
    *session.adapter_process.lock() = Some(spawn(&["ping", "-n", "30", "127.0.0.1"], &["sleep", "30"]));
    session.kill_processes();
    assert_eq!(exit_note(&session).await, None);

    let mut ended = spawn(&["cmd", "/D", "/C", "exit 3"], &["sh", "-c", "exit 3"]);
    ended.wait().await.unwrap();
    *session.adapter_process.lock() = Some(ended);
    session.kill_processes();
    assert_eq!(exit_note(&session).await, cfg!(windows).then(|| "exit code 3".to_owned()));
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn unknown_adapter_is_unavailable() {
    let h = harness(Script::default());
    let mut c = config();
    c.adapter = "no-such-adapter".into();
    let err = h.start(c).await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::Unavailable);
}

#[tokio::test]
async fn startup_sends_every_file_at_once_and_skips_files_with_nothing_enabled() {
    let h = harness(Script { hold_set_breakpoints: 2, ..Script::default() });
    h.manager.set_breakpoints(&h.owner.key, PathBuf::from("/p/a.py"), vec![bp(1)]).await.unwrap();
    h.manager.set_breakpoints(&h.owner.key, PathBuf::from("/p/b.py"), vec![bp(3)]).await.unwrap();
    let off = PathBuf::from("/p/off.py");
    h.manager.set_breakpoints(&h.owner.key, off.clone(), vec![Breakpoint { enabled: false, ..bp(5) }]).await.unwrap();
    // Waiting for each answer before the next request would stall until the request timeout.
    tokio::time::timeout(Duration::from_secs(5), h.start(config())).await.expect("requests pipelined").unwrap();
    let paths: Vec<Value> = requests(&h, "setBreakpoints").into_iter().map(|r| r["source"]["path"].clone()).collect();
    assert_eq!(paths, [json!("/p/a.py"), json!("/p/b.py")]);
    assert_eq!(
        h.manager.breakpoint_states(&off),
        [BreakpointState { line: 5, verified: false, message: Some("Disabled".into()) }]
    );
}

#[tokio::test]
async fn sessions_get_only_their_windows_breakpoints_and_a_replaced_list_drops_stale_files() {
    let h = harness(Script::default());
    let other = "project-2";
    h.manager.set_breakpoints(other, PathBuf::from("/p/other.py"), vec![bp(1)]).await.unwrap();
    h.manager.set_function_breakpoints(other, vec![function_bp("elsewhere", true)]).await.unwrap();
    let stale = PathBuf::from("/p/stale.py");
    h.manager.set_breakpoints(&h.owner.key, stale.clone(), vec![bp(2)]).await.unwrap();
    let id = h.start(config()).await.unwrap();
    let paths = || -> Vec<(Value, Value)> {
        requests(&h, "setBreakpoints")
            .into_iter()
            .map(|r| (r["source"]["path"].clone(), r["breakpoints"].clone()))
            .collect()
    };
    assert_eq!(paths(), [(json!("/p/stale.py"), json!([{"line": 3}]))], "another window's file is not sent");
    assert!(requests(&h, "setFunctionBreakpoints").is_empty(), "nor its method breakpoints");

    // The window's list no longer has the stale file (#6116): replacing clears it in the session...
    let kept = PathBuf::from("/p/kept.py");
    h.manager.replace_breakpoints(&h.owner.key, BTreeMap::from([(kept.clone(), vec![bp(4)])])).await.unwrap();
    assert_eq!(paths()[1..], [(json!("/p/stale.py"), json!([])), (json!("/p/kept.py"), json!([{"line": 5}]))]);
    // ...unchanged files are not sent again...
    h.manager.replace_breakpoints(&h.owner.key, BTreeMap::from([(kept.clone(), vec![bp(4)])])).await.unwrap();
    assert_eq!(paths().len(), 3);
    h.manager.stop(id).await.unwrap();
    // ...and the next session gets only what the window lists.
    let h2 = harness(Script::default());
    h2.manager.set_breakpoints(&h2.owner.key, stale.clone(), vec![bp(2)]).await.unwrap();
    h2.manager.replace_breakpoints(&h2.owner.key, BTreeMap::new()).await.unwrap();
    h2.start(config()).await.unwrap();
    assert!(requests(&h2, "setBreakpoints").is_empty());
}

/// A built-in language definition (GDScript) shipped by a plugin
/// instead: its debugger starts the program approved for the plugin's
/// `process:godot` grant, and refuses once that file changed.
#[cfg(unix)]
#[tokio::test]
async fn a_plugin_language_runs_its_debug_adapter_from_the_approved_program() {
    use ide_language::ProgramPin;
    use ide_language::plugin_point::{PluginLanguages, parse_definition};

    let dir = std::env::temp_dir().join(format!("openidea-plugin-dap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Stands in for `godot --headless --editor …`.
    let program = dir.join("godot");
    std::fs::write(&program, "#!/bin/sh\nexec sleep 30\n").unwrap();
    ide_core::script::make_executable(&program);

    let (editor, port) = reserved_port();
    let mut gdscript = parse_definition(include_str!("../../../../languages/gdscript.toml")).unwrap();
    let debugger = gdscript.debugger.as_mut().unwrap();
    debugger.args.clear();
    debugger.connect = Some(format!("127.0.0.1:{port}"));

    // No built-in GDScript: it comes from the plugin.
    let registry = Arc::new(LanguageRegistry::from_configs(Vec::new()));
    let store = PluginLanguages::new();
    registry.attach_plugins(store.clone());
    let pin = ProgramPin::approve(&program).unwrap();
    store.set_process_policy(Arc::new(move |plugin, cap| {
        (plugin == "acme.godot" && cap.to_string() == "process:godot").then(|| pin.clone())
    }));
    let _language = store.add("acme.godot".into(), gdscript);

    let log: Log = Arc::default();
    fake_editor(editor, Duration::from_millis(300), log.clone());
    let (owner, _events) = recording_owner("main");
    let manager = DebugManager::new(registry.clone());
    let id = manager.start(godot_launch(&dir), owner).await.unwrap();
    assert!(log.lock().iter().any(|m| m["command"] == "launch"));
    manager.stop(id).await.unwrap();

    // Replaced after approval: refused before anything starts.
    std::fs::write(&program, "#!/bin/sh\nexec sleep 31\n").unwrap();
    let (owner, _events) = recording_owner("main");
    let err = manager.start(godot_launch(&dir), owner).await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::PermissionDenied, "{}", err.message);
    let _ = std::fs::remove_dir_all(&dir);
}
