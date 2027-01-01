use super::{Harness, Script, bp, config, harness};
use crate::adapter;
use crate::model::{Breakpoint, BreakpointState, DataBreakpoint, FunctionBreakpoint, LaunchConfig};
use ide_core::IdeEvent;
use ide_core::event::DebugEvent;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub(super) fn requests(h: &Harness, command: &str) -> Vec<Value> {
    h.log
        .lock()
        .iter()
        .filter(|m| m["command"] == command && m["type"] == "request")
        .map(|m| m["arguments"].clone())
        .collect()
}

pub(super) fn function_bp(name: &str, enabled: bool) -> FunctionBreakpoint {
    FunctionBreakpoint {
        name: name.into(),
        path: Some("/w/B.java".into()),
        condition: None,
        hit_condition: None,
        enabled,
    }
}

fn data_bp(data_id: &str, enabled: bool) -> DataBreakpoint {
    DataBreakpoint {
        data_id: data_id.into(),
        path: Some("/w/B.java".into()),
        access_type: None,
        condition: None,
        hit_condition: None,
        enabled,
        adapter: None,
    }
}

pub(super) fn console_lines(h: &Harness) -> Vec<String> {
    h.events
        .lock()
        .iter()
        .filter_map(|e| match e {
            IdeEvent::Debug { event: DebugEvent::Output { category, output }, .. } if category == "console" => {
                Some(output.clone())
            }
            _ => None,
        })
        .collect()
}

pub(super) fn state(message: Option<&str>) -> BreakpointState {
    BreakpointState { line: 0, verified: false, message: message.map(str::to_owned) }
}

#[tokio::test]
async fn unsupported_method_and_field_breakpoints_say_why_they_do_not_stop() {
    let h = harness(Script { no_special_breakpoints: true, ..Script::default() });
    let cond = FunctionBreakpoint { condition: Some("n > 1".into()), ..function_bp("com.a.B#run", true) };
    // A class without a package, and names from other languages' files and the Breakpoints dialog.
    let python = FunctionBreakpoint { path: Some("/w/a.py".into()), ..function_bp("parse", true) };
    let ruby = FunctionBreakpoint { path: None, ..function_bp("Order#paid?", true) };
    let functions = vec![cond, function_bp("com.a.B#off", false), function_bp("Main#main", true), python, ruby];
    let data = vec![data_bp("com.a.B#count", true), data_bp("com.a.B#off", false)];
    let before = h.manager.set_function_breakpoints(&h.owner.key, functions.clone()).await.unwrap();
    assert_eq!(before, [state(None), state(Some("Disabled")), state(None), state(None), state(None)], "no session yet");
    h.manager.set_data_breakpoints(&h.owner.key, data.clone()).await.unwrap();

    let id = h.start(LaunchConfig { adapter: adapter::JAVA_ANALYZER.into(), ..config() }).await.unwrap();
    assert_eq!(
        console_lines(&h),
        [
            "Method breakpoints are not supported by java-analyzer: com.a.B#run, Main#main\n",
            "Field watchpoints are not supported by java-analyzer: com.a.B#count\n"
        ],
        "only enabled ones, from Java files"
    );
    let reason = state(Some("Method breakpoints are not supported by this debugger"));
    assert_eq!(
        h.manager.set_function_breakpoints(&h.owner.key, functions).await.unwrap(),
        [reason.clone(), state(Some("Disabled")), reason.clone(), reason.clone(), reason]
    );
    assert_eq!(
        h.manager.set_data_breakpoints(&h.owner.key, data).await.unwrap(),
        [state(Some("Field watchpoints are not supported by this debugger")), state(Some("Disabled"))]
    );
    assert_eq!(console_lines(&h).len(), 2, "said once, at the start");
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn nothing_is_said_without_an_unsupported_breakpoint() {
    let h = harness(Script { no_special_breakpoints: true, ..Script::default() });
    h.manager.set_function_breakpoints(&h.owner.key, vec![function_bp("com.a.B#run", false)]).await.unwrap();
    h.start(LaunchConfig { adapter: adapter::JAVA_ANALYZER.into(), ..config() }).await.unwrap();
    // Java's are no news in another language's session.
    h.manager.set_function_breakpoints(&h.owner.key, vec![function_bp("com.a.B#run", true)]).await.unwrap();
    h.start(LaunchConfig { adapter: "js-debug".into(), ..config() }).await.unwrap();
    assert_eq!(console_lines(&h), [""; 0]);

    let supported = harness(Script::default());
    let list = vec![function_bp("com.a.B#run", true)];
    supported.manager.set_function_breakpoints(&supported.owner.key, list).await.unwrap();
    supported.start(LaunchConfig { adapter: "java-debug".into(), ..config() }).await.unwrap();
    assert_eq!(console_lines(&supported), [""; 0]);
}

#[tokio::test]
async fn an_ending_session_no_longer_vouches_for_method_and_field_breakpoints() {
    let h = harness(Script::default());
    let supporting = h.start(config()).await.unwrap();
    let other = h.start(config()).await.unwrap();
    {
        let session = h.manager.session(other).unwrap();
        let mut caps = session.caps.lock();
        caps["supportsFunctionBreakpoints"] = false.into();
        caps["supportsDataBreakpoints"] = false.into();
    }
    let functions = || h.manager.set_function_breakpoints(&h.owner.key, vec![function_bp("com.a.B#run", true)]);
    let data = || h.manager.set_data_breakpoints(&h.owner.key, vec![data_bp("com.a.B#count", true)]);
    assert!(functions().await.unwrap()[0].verified && data().await.unwrap()[0].verified, "one of them supports both");

    // The UI hears that the program ended before the session is gone.
    h.manager.session(supporting).unwrap().terminated.store(true, Ordering::Release);
    assert_eq!(functions().await.unwrap(), [state(Some("Method breakpoints are not supported by this debugger"))]);
    assert_eq!(data().await.unwrap(), [state(Some("Field watchpoints are not supported by this debugger"))]);
}

#[tokio::test]
async fn a_watchpoint_goes_only_to_sessions_of_the_adapter_that_made_it() {
    let h = harness(Script::default());
    let watch = |id: &str, adapter: &str| DataBreakpoint {
        data_id: id.into(),
        path: None,
        access_type: Some("write".into()),
        condition: None,
        hit_condition: None,
        enabled: true,
        adapter: Some(adapter.into()),
    };
    let list = vec![watch("a.B#f", "java-debug"), watch("0x7ffd0010/4", "debugpy")];
    h.manager.set_data_breakpoints(&h.owner.key, list.clone()).await.unwrap();
    let id = h.start(config()).await.unwrap();
    assert_eq!(
        requests(&h, "setDataBreakpoints"),
        [json!({"breakpoints": [{"dataId": "0x7ffd0010/4", "accessType": "write"}]})]
    );
    let states = h.manager.set_data_breakpoints(&h.owner.key, list).await.unwrap();
    assert_eq!(
        requests(&h, "setDataBreakpoints")[1],
        json!({"breakpoints": [{"dataId": "0x7ffd0010/4", "accessType": "write"}]})
    );
    assert_eq!(states.len(), 2);
    assert!(!states[0].verified && states[0].message.is_none(), "no session of its adapter: {states:?}");
    assert!(
        watch("a.B#f", "java-debug").is_for("kotlin-debug-adapter")
            && watch("a.B#f", "java-debug").is_for("java-analyzer")
    );
    assert!(!watch("0x1/4", "lldb-dap").is_for("codelldb"));
    assert!(DataBreakpoint { adapter: None, ..watch("x", "y") }.is_for("gdb"));
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn function_and_data_breakpoints_set_when_their_class_loads_are_announced() {
    let h = harness(Script { late_special_breakpoints: true, ..Script::default() });
    let functions =
        vec![function_bp("com.a.B#off", false), function_bp("com.a.B#run", true), function_bp("com.a.B#run", true)];
    h.manager.set_function_breakpoints(&h.owner.key, functions).await.unwrap();
    h.manager.set_data_breakpoints(&h.owner.key, vec![data_bp("com.a.B#count", true)]).await.unwrap();
    h.start(config()).await.unwrap();
    for overload in [1, 2] {
        h.wait_event(|e| {
            matches!(e, DebugEvent::FunctionBreakpointChanged { index, name, verified: true, .. } if (*index, name.as_str()) == (overload, "com.a.B#run"))
        })
        .await;
    }
    h.wait_event(|e| {
        matches!(e, DebugEvent::DataBreakpointChanged { index: 0, data_id, verified: true, .. } if data_id == "com.a.B#count")
    })
    .await;
    let removed = |e: &IdeEvent| matches!(e, IdeEvent::Debug { event: DebugEvent::FunctionBreakpointChanged { message: Some(m), .. }, .. } if m == "removed");
    assert!(!h.events.lock().iter().any(removed), "GDB describes a deleted breakpoint as it was before");
}

#[tokio::test]
async fn function_and_data_breakpoints_are_stored_and_sent() {
    let h = harness(Script::default());
    let cond = FunctionBreakpoint { condition: Some("n > 1".into()), ..function_bp("com.a.B#run", true) };
    let states = h.manager.set_function_breakpoints(&h.owner.key, vec![cond, function_bp("off", false)]).await.unwrap();
    assert!(!states[0].verified && states[1].message.as_deref() == Some("Disabled"), "no session yet");
    let watch = DataBreakpoint {
        data_id: "Req#count".into(),
        path: None,
        access_type: Some("write".into()),
        condition: None,
        hit_condition: Some("2".into()),
        enabled: true,
        adapter: None,
    };
    h.manager.set_data_breakpoints(&h.owner.key, vec![watch]).await.unwrap();

    let id = h.start(config()).await.unwrap();
    assert_eq!(
        requests(&h, "setFunctionBreakpoints"),
        [json!({"breakpoints": [{"name": "com.a.B#run", "condition": "n > 1"}]})],
        "sent during configuration, disabled omitted"
    );
    assert_eq!(
        requests(&h, "setDataBreakpoints"),
        [json!({"breakpoints": [{"dataId": "Req#count", "accessType": "write", "hitCondition": "2"}]})]
    );
    let order = h.commands();
    let pos = |c: &str| order.iter().position(|x| x == c).unwrap();
    assert!(pos("setFunctionBreakpoints") < pos("configurationDone"));

    let states = h
        .manager
        .set_function_breakpoints(&h.owner.key, vec![function_bp("missing", true), function_bp("ok", true)])
        .await
        .unwrap();
    assert_eq!((states[0].verified, states[1].verified), (false, true), "live states from the session");

    let info = h.manager.data_breakpoint_info(id, 101, "count".into(), Some(10)).await.unwrap();
    assert_eq!(info.data_id.as_deref(), Some("Req#count"));
    assert_eq!(info.access_types, ["write", "read"]);
    assert_eq!(
        h.request("dataBreakpointInfo")["arguments"],
        json!({"name": "count", "variablesReference": 101, "frameId": 10})
    );

    let caps = h.manager.capabilities(id).unwrap();
    assert!(caps.function_breakpoints && caps.data_breakpoints && caps.restart_frame && caps.step_in_targets);
    assert!(caps.set_value && !caps.log_points);
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn force_stepping_suspends_breakpoints_until_the_next_stop() {
    let h = harness(Script::default());
    let a = PathBuf::from("/p/a.py");
    let b = PathBuf::from("/p/b.py");
    h.manager.set_breakpoints(&h.owner.key, a.clone(), vec![bp(1)]).await.unwrap();
    h.manager.set_breakpoints(&h.owner.key, b.clone(), vec![bp(3)]).await.unwrap();
    h.manager
        .set_breakpoints(&h.owner.key, PathBuf::from("/p/off.py"), vec![Breakpoint { enabled: false, ..bp(5) }])
        .await
        .unwrap();
    h.manager.set_function_breakpoints(&h.owner.key, vec![function_bp("run", true)]).await.unwrap();
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    let sent_for = |path: &str| -> Vec<Value> {
        requests(&h, "setBreakpoints")
            .into_iter()
            .filter(|r| r["source"]["path"] == path)
            .map(|r| r["breakpoints"].clone())
            .collect()
    };

    h.manager.force_step_over(id, 1).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { reason, .. } if reason == "step")).await;
    for _ in 0..100 {
        if sent_for("/p/b.py").len() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(sent_for("/p/b.py"), [json!([{"line": 4}]), json!([]), json!([{"line": 4}])], "muted, then restored");
    let functions = requests(&h, "setFunctionBreakpoints");
    assert_eq!(functions[1], json!({"breakpoints": []}));
    assert_eq!(functions[2], json!({"breakpoints": [{"name": "run"}]}));

    // Force run to cursor: only the temporary breakpoint stays in the target file.
    h.manager.run_to(id, 1, a.clone(), 9, true).await.unwrap();
    assert_eq!(sent_for("/p/a.py").last().unwrap(), &json!([{"line": 10}]));
    assert_eq!(sent_for("/p/b.py").last().unwrap(), &json!([]));
    assert!(sent_for("/p/off.py").is_empty(), "nothing enabled there, nothing to suspend or restore");
}

/// LLDB leaves a breakpoint it can't bind unverified without a reason: say what may be wrong
/// (#6665 E1b: Xcode's debug info had `/tmp/…` for a project under `/private/tmp`).
#[tokio::test]
async fn an_unbound_native_breakpoint_says_why() {
    for (adapter, hint) in [("lldb-dap", true), ("codelldb", true), ("debugpy", false)] {
        let h = harness(Script { unbound_breakpoints: true, ..Script::default() });
        h.start(LaunchConfig { adapter: adapter.into(), ..config() }).await.unwrap();
        let path = PathBuf::from("/private/tmp/app/Counter.swift");
        let states = h.manager.set_breakpoints(&h.owner.key, path, vec![bp(6)]).await.unwrap();
        assert!(!states[0].verified);
        assert_eq!(states[0].message.as_deref() == Some(crate::session::UNBOUND_NATIVE), hint, "{adapter}");
    }

    // Bound once the module loads (lldb-dap's `breakpoint` event has no message): the hint goes.
    let path = PathBuf::from("/private/tmp/app/Counter.swift");
    let h = harness(Script { unbound_breakpoints: true, ..Script::default() });
    h.start(LaunchConfig { adapter: "lldb-dap".into(), ..config() }).await.unwrap();
    h.manager.set_breakpoints(&h.owner.key, path.clone(), vec![bp(6)]).await.unwrap();
    assert!(h.manager.update_breakpoint_state(&path, 0, &json!({"id": 1, "verified": true, "line": 7})));
    assert_eq!(h.manager.breakpoint_states(&path)[0].message, None);
}

#[tokio::test]
async fn cell_breakpoints_go_only_to_their_notebooks_kernel_session() {
    use crate::jvm::jvm_memory::test_support::bare_session_of;
    use std::path::Path;
    let (a, b) = ("vscode-notebook-cell:/p/a.ipynb#c1", "vscode-notebook-cell:/p/b.ipynb#c1");
    let mut kernel = bare_session_of(crate::model::NOTEBOOK_ADAPTER, "attach");
    std::sync::Arc::get_mut(&mut kernel.session).unwrap().notebook_cells =
        Some("vscode-notebook-cell:/p/a.ipynb#".into());
    let python = bare_session_of("debugpy", "launch");
    assert!(kernel.session.takes(Path::new(a)));
    assert!(!kernel.session.takes(Path::new(b)), "another notebook's cells");
    assert!(kernel.session.takes(Path::new("/p/lib.py")), "files the cells may call");
    assert!(!python.session.takes(Path::new(a)));
    assert!(python.session.takes(Path::new("/p/lib.py")));
}
