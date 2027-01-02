//! Protocol flow against an in-memory fake adapter.

mod adapters;
mod breakpoints;
mod browser;
mod inspect;
mod jvm;
mod start;
mod stepping;
mod stop;
mod terminal;

use crate::adapter::{AdapterIo, AdapterLauncher, AdapterSpec, LaunchFuture};
use crate::debug_server::{DebugServer, take_debug_server};
use crate::launch::substitute_free_port;
use crate::manager::{DebugManager, SessionOwner};
use crate::model::{Breakpoint, BreakpointState, HotReloadReason, LaunchConfig};
use crate::protocol::variable_from;
use base64::Engine;
use breakpoints::requests;
use ide_core::event::DebugEvent;
use ide_core::{DebugSessionId, IdeEvent, IdeResult, SharedSink};
use ide_jsonrpc::framing;
use ide_language::LanguageRegistry;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

type Log = Arc<Mutex<Vec<Value>>>;

#[cfg(windows)]
#[test]
#[ignore = "helper process, not a test"]
fn windows_debuggee_process() {
    if std::env::var_os("OPENIDEA_TEST_DEBUGGEE").is_none() {
        return;
    }
    if std::env::var("OPENIDEA_TEST_DEBUGGEE").unwrap() == "wrapper" {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        let mut child = ide_core::process::prepare(&mut command)
            .args(["--exact", "tests::windows_debuggee_process", "--ignored", "--nocapture"])
            .env("OPENIDEA_TEST_DEBUGGEE", "leaf")
            .spawn()
            .unwrap();
        let _ = child.wait();
        return;
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    println!("LISTENING {}", listener.local_addr().unwrap().port());
    std::thread::sleep(Duration::from_secs(60));
}

#[cfg(windows)]
#[tokio::test]
async fn windows_stop_releases_the_debuggees_port_before_returning() {
    use std::io::BufRead;
    use std::sync::atomic::Ordering;

    struct Child(std::process::Child, Option<ide_core::process::ProcessTree>);
    impl Drop for Child {
        fn drop(&mut self) {
            if let Some(tree) = &self.1 {
                tree.terminate();
            }
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    for (second_stop, wrapper, supports_terminate) in
        [(false, false, false), (true, false, false), (true, true, false), (true, true, true)]
    {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        ide_core::process::prepare(&mut command)
            .args(["--exact", "tests::windows_debuggee_process", "--ignored", "--nocapture"])
            .env("OPENIDEA_TEST_DEBUGGEE", if wrapper { "wrapper" } else { "leaf" })
            .stdout(std::process::Stdio::piped());
        let mut child = Child(command.spawn().unwrap(), None);
        let port: u16 = std::io::BufReader::new(child.0.stdout.take().unwrap())
            .lines()
            .map(Result::unwrap)
            .find_map(|line| line.split("LISTENING ").nth(1).and_then(|p| p.parse().ok()))
            .unwrap();
        let pid = child.0.id();
        child.1 = Some(ide_core::process::ProcessTree::capture(pid));
        // A running program: one suspended at a breakpoint is killed at once (#3658), without the
        // wait for its tree this test is about.
        let h = harness(Script {
            debuggee_pid: Some(pid),
            supports_terminate,
            continued_after_stop: true,
            ..Default::default()
        });
        let id = h.start(config()).await.unwrap();
        let session = h.manager.session(id).unwrap();
        // The pid, then the stop at launch and the `continued` that ends it.
        while session.debuggee_pid.load(Ordering::Acquire) != i64::from(pid)
            || session.suspended.ticket() == 0
            || session.suspended.get()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let stop = tokio::spawn({
            let manager = h.manager.clone();
            async move { manager.stop(id).await }
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while session.stop_tree.lock().is_none() && !stop.is_finished() {
            assert!(std::time::Instant::now() < deadline, "Stop did not capture the program tree");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(!stop.is_finished(), "Stop must wait for the live program");
        if wrapper {
            assert!(session.stop_tree.lock().is_some());
            child.0.kill().unwrap();
            child.0.wait().unwrap();
            assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err(), "the child still owns its port");
        }
        if second_stop {
            h.manager.stop(id).await.unwrap();
        }
        let limit = if second_stop { 10 } else { 25 };
        tokio::time::timeout(Duration::from_secs(limit), stop).await.unwrap().unwrap().unwrap();
        assert!(child.0.try_wait().unwrap().is_some(), "Stop returned with the program alive");
        let _listener = std::net::TcpListener::bind(("127.0.0.1", port)).expect("Stop returned with its port occupied");
    }
}

#[derive(Clone)]
struct Script {
    /// Send a `runInTerminal` reverse request when `launch` arrives.
    run_in_terminal: Option<Vec<String>>,
    /// This long after `launch`, send `exited` with this code (when set), then `terminated`.
    end_after_launch: Option<(Duration, Option<i32>)>,
    /// Make Evaluate return array references so Java statement assignment can address them.
    java_assignment_values: bool,
    /// Continue thread 1 while the request is in flight and wait for the test to release the reply.
    java_resume_during_request: Option<(&'static str, Arc<tokio::sync::Notify>)>,
    /// Send a `startDebugging` reverse request (child session) when a non-child `launch` arrives.
    start_debugging: bool,
    /// The child's `startDebugging` arguments instead of a js-debug style `launch`.
    child_request: Option<Value>,
    ignore_configuration_done: bool,
    source_path: Option<String>,
    library_frame: Option<Value>,
    /// Fail each `stackTrace` request whose frames include this one (java-debug, one frame's source lookup throwing).
    failing_frame: Option<u64>,
    /// Report this process id in the adapter's `process` event (the program being debugged).
    debuggee_pid: Option<u32>,
    /// `disconnect` does not end the program named above.
    #[cfg_attr(not(unix), allow(dead_code))]
    program_out_of_reach: bool,
    /// The `process` event says the program runs on another computer than the adapter.
    debuggee_elsewhere: bool,
    /// java-debug's spelling of the same event.
    java_process_id: bool,
    /// Send one more output event right after the `terminated` event (a program still logging
    /// while it shuts down).
    output_after_terminate: bool,
    /// Send `terminated` when the program whose pid was reported is gone, without `exited`
    /// (java-debug after the IDE signals the JVM).
    #[cfg(unix)]
    terminated_when_debuggee_exits: bool,
    /// Advertise `supportsTerminateRequest` (java-debug does not, so Stop signals the program).
    supports_terminate: bool,
    /// Answer `setBreakpoints` with unverified breakpoints and no reason (LLDB before the code loads).
    unbound_breakpoints: bool,
    /// Answer `setBreakpoints` only once this many are waiting (a client that waits for each never gets one).
    hold_set_breakpoints: usize,
    /// Send a `continued` event right after the first `stopped` one.
    continued_after_stop: bool,
    /// Close the connection when a `pause` request arrives (the adapter dies).
    hang_up_on_pause: bool,
    /// Close the connection at the first request after the first `stopped` event.
    hang_up_after_stop: bool,
    /// Answer `continue` with this body and keep the program running, instead of letting it exit.
    continue_reply: Option<Value>,
    /// Answer `continue` and stop at a breakpoint again, instead of letting the program exit.
    stop_after_continue: bool,
    /// Answer `stepOut` and stop these threads one after the other, 100 ms apart (java-debug
    /// stops the stepping thread right after the call returns).
    step_out_stops: &'static [i64],
    /// Refuse `stepOut`.
    refuse_step_out: bool,
    /// Refuse `continue`.
    refuse_continue: bool,
    /// Stop thread 1 alone at a breakpoint right after each of the first this many `continue`s
    /// that `continue_reply` answers.
    breakpoints_after_continue: usize,
    /// The `reason` of the stop a `next` ends with (`step` when unset; kotlin-lsp says `breakpoint`).
    step_reason: Option<&'static str>,
    /// Send `stopped` before answering `next` / `stepIn` / `stepOut` / `continue` (like php-debug
    /// when Xdebug finishes a step before the DAP reply is handled).
    stop_before_reply: bool,
    /// Send `continued` before answering `next` / `continue`.
    continued_before_reply: bool,
    /// Refuse `next`, then stop at a breakpoint (one the program hit meanwhile).
    refuse_next: bool,
    /// Stop thread 1 after `stepIn` and `stepOut` too, as after `next`.
    steps_stop: bool,
    /// Refuse this many `variables` requests first (Godot until the game has sent the frame to the editor).
    refuse_variables: usize,
    /// Refuse `evaluate` (kotlin-debug-adapter evaluates little).
    refuse_evaluate: bool,
    evaluate_reply: Option<Value>,
    /// Send `invalidated { areas: ["variables"] }` right after the first `stopped` event.
    invalidated_after_stop: bool,
    /// On `threads`: stop again on thread 2 first, then answer with thread 1 of the earlier stop.
    stop_during_threads: bool,
    /// Method breakpoints and field watchpoints are set only once the program runs, as java-debug
    /// does when their class loads.
    late_special_breakpoints: bool,
    /// Name of the first stack frame (`main` when unset).
    frame_name: Option<&'static str>,
    /// Answer `initialize` only after this long (a slow adapter keeps the session connecting).
    delay_initialize: Option<Duration>,
    initialized_delay: Duration,
    launch_delay: Duration,
    /// Answer `configurationDone` this late, as CodeLLDB does while it loads the program's modules.
    configuration_done_delay: Duration,
    /// Answer a child session's `launch` this long after its `configurationDone`, reading
    /// requests meanwhile. Like js-debug, one of `accept` that arrives in between is answered
    /// and has no effect: the log gets a `dropped` entry for it.
    child_launch_delay: Duration,
    /// Leave startup pending before `initialized` (false) or after configuration (true).
    pending_startup: Option<bool>,
    startup_error: Option<&'static str>,
    close_during_startup: bool,
    /// The adapter is a process that exits with this code at once.
    exit_code: Option<i32>,
    /// GDB 15 semantics: `initialized` right after `initialize`, the program starts at
    /// `launch`, and a `configurationDone` sent while it runs is refused with `notStopped`.
    gdb15_starts_at_launch: bool,
    launch_after_configuration: bool,
    empty_thread_responses: usize,
    /// Requests of the adapter's own (js-debug's `setCustomBreakpoints`…) answered with an empty body.
    accept: &'static [&'static str],
    /// Requests of the adapter's own answered with a body and followed by events.
    custom: Option<fn(&Value) -> Option<CustomReply>>,
    /// Advertise `supportsReadMemoryRequest`: memory below 0x1010 reads as its low address byte,
    /// memory from there on is unmapped.
    read_memory: bool,
    /// Advertise `supportsDisassembleRequest` and `supportsSteppingGranularity`, disassembling like
    /// this adapter: 4-byte instructions from 0x1000 to 0x1100, nothing mapped around them.
    disassemble: Option<FakeDisassembler>,
    /// Advertise neither method breakpoints nor field watchpoints (java-analyzer, js-debug).
    no_special_breakpoints: bool,
    /// Advertise `supportsExceptionOptions` (java-analyzer).
    exception_options: bool,
    /// Refuse `setExceptionBreakpoints`.
    refuse_exception_breakpoints: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum FakeDisassembler {
    /// Negative instruction offsets work; unmapped places are `invalid` padding.
    Lldb,
    /// GDB 17: disassembles `instructionOffset + instructionCount` instructions from the reference and
    /// drops the first `instructionOffset` of them, the way a Python slice does.
    Gdb,
}

/// The answer to a request of the adapter's own: the response body, then events (name, body).
type CustomReply = (Value, Vec<(&'static str, Value)>);

impl Default for Script {
    fn default() -> Self {
        Self {
            run_in_terminal: None,
            end_after_launch: None,
            java_assignment_values: false,
            java_resume_during_request: None,
            unbound_breakpoints: false,
            start_debugging: false,
            child_request: None,
            ignore_configuration_done: false,
            source_path: None,
            library_frame: None,
            failing_frame: None,
            debuggee_pid: None,
            debuggee_elsewhere: false,
            program_out_of_reach: false,
            java_process_id: false,
            output_after_terminate: false,
            #[cfg(unix)]
            terminated_when_debuggee_exits: false,
            supports_terminate: true,
            hold_set_breakpoints: 0,
            continued_after_stop: false,
            hang_up_on_pause: false,
            hang_up_after_stop: false,
            continue_reply: None,
            stop_after_continue: false,
            step_out_stops: &[],
            refuse_step_out: false,
            refuse_continue: false,
            breakpoints_after_continue: 0,
            step_reason: None,
            stop_before_reply: false,
            continued_before_reply: false,
            refuse_next: false,
            refuse_variables: 0,
            steps_stop: false,
            refuse_evaluate: false,
            evaluate_reply: None,
            invalidated_after_stop: false,
            stop_during_threads: false,
            late_special_breakpoints: false,
            frame_name: None,
            delay_initialize: None,
            initialized_delay: Duration::ZERO,
            launch_delay: Duration::ZERO,
            configuration_done_delay: Duration::ZERO,
            child_launch_delay: Duration::ZERO,
            pending_startup: None,
            startup_error: None,
            close_during_startup: false,
            exit_code: None,
            gdb15_starts_at_launch: false,
            launch_after_configuration: false,
            empty_thread_responses: 0,
            accept: &[],
            custom: None,
            read_memory: false,
            disassemble: None,
            no_special_breakpoints: false,
            exception_options: false,
            refuse_exception_breakpoints: false,
        }
    }
}

struct FakeLauncher {
    log: Log,
    script: Script,
}

impl AdapterLauncher for FakeLauncher {
    fn launch(&self, _spec: AdapterSpec, _reuse: Option<u16>) -> LaunchFuture {
        let (client, server) = tokio::io::duplex(1 << 16);
        let log = self.log.clone();
        let script = self.script.clone();
        let launch_after_configuration = script.launch_after_configuration;
        let mut child = script.exit_code.map(|code| {
            let mut command =
                if cfg!(windows) { tokio::process::Command::new("cmd") } else { tokio::process::Command::new("sh") };
            if cfg!(windows) {
                command.args(["/D", "/C", &format!("exit {code}")]);
            } else {
                command.args(["-c", &format!("exit {code}")]);
            }
            command.spawn().unwrap()
        });
        tokio::spawn(fake_adapter(server, log, script));
        let (r, w) = tokio::io::split(client);
        Box::pin(async move {
            // Ended before the session starts, as an adapter the loader refuses.
            if let Some(child) = child.as_mut() {
                child.wait().await.unwrap();
            }
            Ok(AdapterIo {
                launch_after_configuration,
                reader: Box::new(r),
                writer: Box::new(w),
                child,
                port: None,
                stderr: Arc::default(),
                program_output: None,
            })
        })
    }
}

async fn fake_adapter<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(stream: S, log: Log, script: Script) {
    let (r, w) = tokio::io::split(stream);
    // Shared with the task that answers a child's `launch` late (`child_launch_delay`).
    let w = Arc::new(tokio::sync::Mutex::new(w));
    let mut r = BufReader::new(r);
    let mut seq = 1000;
    let mut pending_launch: Option<i64> = None;
    let mut child = false;
    // Between `configurationDone` and the answer to `launch`.
    let starting = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut held: Vec<Value> = Vec::new();
    let mut stopped = false;
    let mut running = false;
    let mut thread_requests = 0;
    let mut unity = false;
    let mut breakpoints_left = script.breakpoints_after_continue;
    let mut refuse_variables = script.refuse_variables;
    // A source this adapter refuses breakpoints in, named by the launch (one session of several).
    let mut refused_source: Option<String> = None;
    let mut java_resumed = false;
    macro_rules! send {
        ($v:expr) => {{
            let mut v: Value = $v;
            seq += 1;
            v["seq"] = seq.into();
            framing::write_message(&mut *w.lock().await, &serde_json::to_vec(&v).unwrap()).await.unwrap();
        }};
    }
    macro_rules! ok {
        ($req:expr, $body:expr) => {
            send!(json!({"type": "response", "request_seq": $req["seq"], "command": $req["command"], "success": true, "body": $body}))
        };
    }
    while let Ok(Some(body)) = framing::read_message(&mut r).await {
        let msg: Value = serde_json::from_slice(&body).unwrap();
        log.lock().push(msg.clone());
        if msg["type"] == "response" {
            continue;
        }
        if !java_resumed
            && let Some((request, release)) = &script.java_resume_during_request
            && msg["command"] == *request
        {
            java_resumed = true;
            send!(
                json!({"type": "event", "event": "continued", "body": {"threadId": 1, "allThreadsContinued": false}})
            );
            release.notified().await;
        }
        if script.hang_up_after_stop && stopped {
            break;
        }
        match msg["command"].as_str().unwrap_or_default() {
            "initialize" => {
                unity = msg["arguments"]["adapterID"] == "unity";
                if let Some(delay) = script.delay_initialize {
                    tokio::time::sleep(delay).await;
                }
                ok!(
                    msg,
                    json!({
                        "supportsConfigurationDoneRequest": !unity,
                        "supportsCompletionsRequest": true,
                        "supportsTerminateRequest": script.supports_terminate,
                        "supportsSetVariable": true,
                        "supportsFunctionBreakpoints": !script.no_special_breakpoints,
                        "supportsDataBreakpoints": !script.no_special_breakpoints,
                        "supportsStepInTargetsRequest": true,
                        "supportsRestartFrame": true,
                        "supportsGotoTargetsRequest": !unity,
                        "supportsReadMemoryRequest": script.read_memory,
                        "supportsDisassembleRequest": script.disassemble.is_some(),
                        "supportsSteppingGranularity": script.disassemble.is_some(),
                        "supportsExceptionOptions": script.exception_options,
                        "exceptionBreakpointFilters": [
                            {"filter": "raised", "label": "Raised"},
                            {"filter": "uncaught", "label": "Uncaught", "default": true, "description": "Uncaught exceptions"},
                            {"filter": "caught", "label": "Caught"},
                        ],
                    })
                );
                if script.gdb15_starts_at_launch {
                    // GDB 15 announces itself before it sees `launch` (which a client that
                    // defers it sends late).
                    send!(json!({"type": "event", "event": "initialized"}));
                }
                if unity {
                    send!(json!({"type": "event", "event": "initialized"}));
                }
            }
            "launch" | "attach" => {
                refused_source = msg["arguments"]["refuseBreakpointsIn"].as_str().map(str::to_owned);
                if unity {
                    ok!(msg, Value::Null);
                    continue;
                }
                if script.gdb15_starts_at_launch {
                    // GDB 15 starts the program here and answers `launch` right away.
                    running = true;
                    ok!(msg, Value::Null);
                    continue;
                }
                if script.close_during_startup {
                    return;
                }
                if let Some(message) = script.startup_error {
                    send!(
                        json!({"type": "response", "request_seq": msg["seq"], "command": msg["command"], "success": false, "message": message})
                    );
                    continue;
                }
                pending_launch = msg["seq"].as_i64();
                child = msg["arguments"]["isChild"] == true;
                if let Some(args) = &script.run_in_terminal {
                    send!(
                        json!({"type": "request", "command": "runInTerminal", "arguments": {"kind": "integrated", "args": args, "cwd": std::env::temp_dir()}})
                    );
                }
                if let Some((delay, exit_code)) = script.end_after_launch {
                    let w = w.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(delay).await;
                        let mut events = Vec::new();
                        if let Some(code) = exit_code {
                            events.push(
                                json!({"type": "event", "seq": 999_997, "event": "exited", "body": {"exitCode": code}}),
                            );
                        }
                        events.push(json!({"type": "event", "seq": 999_998, "event": "terminated"}));
                        for event in events {
                            let _ = framing::write_message(&mut *w.lock().await, &serde_json::to_vec(&event).unwrap())
                                .await;
                        }
                    });
                }
                if script.start_debugging && msg["arguments"]["isChild"] != true {
                    let arguments = script.child_request.clone().unwrap_or_else(
                        // Like js-debug, the child's configuration repeats the launch's `type`.
                        || json!({"request": "launch", "configuration": {"name": "child", "isChild": true, "type": msg["arguments"]["type"]}}),
                    );
                    send!(json!({"type": "request", "command": "startDebugging", "arguments": arguments}));
                }
                if script.pending_startup != Some(false) {
                    tokio::time::sleep(script.initialized_delay).await;
                    send!(json!({"type": "event", "event": "initialized"}));
                }
            }
            "setBreakpoints" => {
                held.push(msg);
                if held.len() < script.hold_set_breakpoints {
                    continue;
                }
                for msg in std::mem::take(&mut held) {
                    let path = msg["arguments"]["source"]["path"].as_str().unwrap_or_default();
                    if refused_source.as_deref().is_some_and(|refused| path.ends_with(refused)) {
                        send!(json!({"type": "response", "request_seq": msg["seq"], "command": "setBreakpoints",
                            "success": false, "message": "refused"}));
                        continue;
                    }
                    let bps: Vec<Value> = msg["arguments"]["breakpoints"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .enumerate()
                        .map(|(i, b)| json!({"id": i + 1, "verified": !script.unbound_breakpoints, "line": b["line"]}))
                        .collect();
                    ok!(msg, json!({"breakpoints": bps}));
                }
            }
            "setExceptionBreakpoints" if script.refuse_exception_breakpoints => {
                send!(
                    json!({"type": "response", "request_seq": msg["seq"], "command": msg["command"], "success": false, "message": "no"})
                );
            }
            "setExceptionBreakpoints" => ok!(msg, json!({})),
            "setFunctionBreakpoints" | "setDataBreakpoints" if script.late_special_breakpoints => {
                // One id for all: java-debug's answer for overloads, which have the same name.
                let id = if msg["command"] == "setDataBreakpoints" { 201 } else { 101 };
                let sent = msg["arguments"]["breakpoints"].as_array().unwrap();
                let bps: Vec<Value> = sent.iter().map(|_| json!({"id": id, "verified": false})).collect();
                ok!(msg, json!({"breakpoints": bps}));
            }
            "setFunctionBreakpoints" | "setDataBreakpoints" => {
                let bps: Vec<Value> = msg["arguments"]["breakpoints"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|b| json!({"verified": b["name"] != "missing", "message": b["name"]}))
                    .collect();
                ok!(msg, json!({"breakpoints": bps}));
            }
            "dataBreakpointInfo" => ok!(
                msg,
                json!({"dataId": format!("Req#{}", msg["arguments"]["name"].as_str().unwrap()), "description": "field", "accessTypes": ["write", "read"]})
            ),
            "stepInTargets" => ok!(
                msg,
                json!({"targets": [{"id": 1, "label": "parse()", "line": 5, "column": 9, "endColumn": 16}, {"id": 2, "label": "run()"}]})
            ),
            "restartFrame" => {
                ok!(msg, Value::Null);
                send!(json!({"type": "event", "event": "stopped", "body": {"reason": "restart", "threadId": 1}}));
            }
            // Line 99 has no code, line 98 is one the adapter refuses to jump to.
            "gotoTargets" => {
                let line = msg["arguments"]["line"].as_i64().unwrap();
                let targets = if line == 99 { json!([]) } else { json!([{"id": line, "label": "here", "line": line}]) };
                ok!(msg, json!({"targets": targets}));
            }
            "goto" if msg["arguments"]["targetId"] == 98 => send!(
                json!({"type": "response", "request_seq": msg["seq"], "command": "goto", "success": false, "message": "can't jump into the middle of a block"})
            ),
            "goto" => {
                ok!(msg, Value::Null);
                send!(json!({"type": "event", "event": "stopped", "body": {"reason": "goto", "threadId": 1}}));
            }
            "next" if script.refuse_next => {
                send!(
                    json!({"type": "response", "request_seq": msg["seq"], "command": "next", "success": false, "message": "refused"})
                );
                // Lets the client handle the refusal before the stop.
                tokio::time::sleep(Duration::from_millis(50)).await;
                send!(json!({"type": "event", "event": "stopped", "body": {"reason": "breakpoint", "threadId": 1}}));
            }
            "next" if script.stop_before_reply => {
                let reason = script.step_reason.unwrap_or("step");
                send!(json!({"type": "event", "event": "stopped", "body": {"reason": reason, "threadId": 1}}));
                tokio::time::sleep(Duration::from_millis(50)).await;
                ok!(msg, Value::Null);
            }
            "next" if script.continued_before_reply => {
                send!(
                    json!({"type": "event", "event": "continued", "body": {"threadId": 1, "allThreadsContinued": false}})
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
                ok!(msg, Value::Null);
            }
            "next" => {
                ok!(msg, Value::Null);
                let reason = script.step_reason.unwrap_or("step");
                send!(json!({"type": "event", "event": "stopped", "body": {"reason": reason, "threadId": 1}}));
            }
            "setVariable" if msg["arguments"]["value"] == "bad value" => {
                send!(json!({"type": "response", "request_seq": msg["seq"], "command": "setVariable",
                    "success": false, "message": "Expected an integer"}));
            }
            "setVariable" => {
                ok!(msg, json!({"value": format!("{}!", msg["arguments"]["value"].as_str().unwrap()), "type": "int"}))
            }
            "configurationDone" => {
                if script.gdb15_starts_at_launch && running {
                    // GDB 15 answers `configurationDone` with `notStopped` while the program
                    // it started at `launch` is still running.
                    send!(
                        json!({"type": "response", "request_seq": msg["seq"], "command": "configurationDone", "success": false, "message": "notStopped"})
                    );
                    continue;
                }
                tokio::time::sleep(script.configuration_done_delay).await;
                if !script.ignore_configuration_done {
                    ok!(msg, Value::Null);
                }
                if script.pending_startup == Some(true) {
                    continue;
                }
                tokio::time::sleep(script.launch_delay).await;
                if let Some(l) = pending_launch.take() {
                    let answer = json!({"type": "response", "request_seq": l, "command": "launch", "success": true});
                    if child && !script.child_launch_delay.is_zero() {
                        starting.store(true, Ordering::Release);
                        let (w, starting, delay) = (w.clone(), starting.clone(), script.child_launch_delay);
                        tokio::spawn(async move {
                            tokio::time::sleep(delay).await;
                            let mut answer = answer;
                            answer["seq"] = 999_999.into();
                            let _ = framing::write_message(&mut *w.lock().await, &serde_json::to_vec(&answer).unwrap())
                                .await;
                            starting.store(false, Ordering::Release);
                        });
                    } else {
                        send!(answer);
                    }
                }
                if let Some(pid) = script.debuggee_pid {
                    let event = if script.java_process_id {
                        json!({"type": "event", "event": "processid", "body": {"processId": pid, "shellProcessId": pid}})
                    } else {
                        json!({"type": "event", "event": "process", "body": {
                            "name": "prog", "systemProcessId": pid, "isLocalProcess": !script.debuggee_elsewhere,
                        }})
                    };
                    send!(event);
                    #[cfg(unix)]
                    if script.terminated_when_debuggee_exits {
                        let w = w.clone();
                        tokio::spawn(async move {
                            while unsafe { libc::kill(pid as i32, 0) } == 0 {
                                tokio::time::sleep(Duration::from_millis(10)).await;
                            }
                            let event = json!({"type": "event", "seq": 999_998, "event": "terminated"});
                            let _ = framing::write_message(&mut *w.lock().await, &serde_json::to_vec(&event).unwrap())
                                .await;
                        });
                    }
                }
                send!(json!({"type": "event", "event": "output", "body": {"category": "stdout", "output": "hello\n"}}));
                let two_threads =
                    script.java_resume_during_request.as_ref().is_some_and(|(command, _)| *command == "variables");
                let mut stop = json!({"reason": "breakpoint", "threadId": 1, "allThreadsStopped": !two_threads});
                if script.library_frame.is_some() {
                    stop["hitBreakpointIds"] = json!([1]);
                }
                send!(json!({"type": "event", "event": "stopped", "body": stop}));
                if two_threads {
                    send!(
                        json!({"type": "event", "event": "stopped", "body": {"reason": "breakpoint", "threadId": 2, "allThreadsStopped": false}})
                    );
                }
                stopped = true;
                if script.late_special_breakpoints {
                    for (reason, id) in [("removed", 101), ("changed", 101), ("new", 201)] {
                        send!(
                            json!({"type": "event", "event": "breakpoint", "body": {"reason": reason, "breakpoint": {"id": id, "verified": true, "message": reason}}})
                        );
                    }
                }
                if script.invalidated_after_stop {
                    send!(
                        json!({"type": "event", "event": "invalidated", "body": {"areas": ["variables"], "threadId": 1}})
                    );
                }
                if script.continued_after_stop {
                    send!(json!({"type": "event", "event": "continued", "body": {"threadId": 1}}));
                }
                send!(
                    json!({"type": "event", "event": "breakpoint", "body": {"reason": "changed", "breakpoint": {"id": 1, "verified": false, "message": "moved", "line": 9, "source": {"path": script.source_path}}}})
                );
            }
            "threads" if script.stop_during_threads => {
                send!(
                    json!({"type": "event", "event": "stopped", "body": {"reason": "breakpoint", "threadId": 2, "allThreadsStopped": true}})
                );
                // Lets the client handle the stop before it reads the reply.
                tokio::time::sleep(Duration::from_millis(50)).await;
                ok!(msg, json!({"threads": [{"id": 1, "name": "\"main\"@1"}]}));
            }
            "threads" => {
                thread_requests += 1;
                if thread_requests <= script.empty_thread_responses {
                    ok!(msg, json!({"threads": []}));
                } else {
                    ok!(msg, json!({"threads": [{"id": 1, "name": "MainThread"}]}));
                }
            }
            "source" => ok!(msg, json!({"content": "package demo; public class OrderBook {}"})),
            "stackTrace" if let Some(frame) = &script.library_frame => {
                ok!(
                    msg,
                    json!({"stackFrames": [frame, {"id": 11, "name": "App.main", "line": 6, "source": {"path": "/p/App.java"}}]})
                );
            }
            "stackTrace" if let Some(bad) = script.failing_frame => {
                let start = msg["arguments"]["startFrame"].as_u64().unwrap();
                let end = (start + msg["arguments"]["levels"].as_u64().unwrap()).min(3);
                if (start..end).contains(&bad) {
                    send!(
                        json!({"type": "response", "request_seq": msg["seq"], "command": "stackTrace", "success": false, "message": "Illegal char <<> at index 21: C:\\p\\com\\x\\<generated>"})
                    );
                } else {
                    let frames: Vec<Value> = (start..end)
                        .map(|i| json!({"id": 10 + i, "name": format!("f{i}"), "line": 1, "column": 1}))
                        .collect();
                    ok!(msg, json!({"stackFrames": frames, "totalFrames": 3}));
                }
            }
            "stackTrace" => ok!(
                msg,
                json!({"stackFrames": [
                    {"id": 10, "name": script.frame_name.unwrap_or("main"), "line": 5, "column": 3, "source": {"path": script.source_path.as_deref().unwrap_or("/p/a.py")}},
                    {"id": 11, "name": "lib", "line": 1, "column": 1, "source": {"path": "/usr/lib/x.py", "presentationHint": "deemphasize"}},
                ]})
            ),
            "scopes" => {
                ok!(msg, json!({"scopes": [{"name": "Locals", "variablesReference": 100, "expensive": false}]}))
            }
            // 200 holds a lazy value (java-debug's toString(), js-debug's getters): asked for, its
            // reference answers one nameless child with the value and the reference of its fields.
            "variables" if refuse_variables > 0 => {
                refuse_variables -= 1;
                send!(
                    json!({"type": "response", "request_seq": msg["seq"], "command": "variables", "success": false, "message": "unknown"})
                );
            }
            "variables" => match msg["arguments"]["variablesReference"].as_i64() {
                Some(200) => ok!(
                    msg,
                    json!({"variables": [
                        {"name": "order", "value": "Order@7", "type": "Order", "variablesReference": 201,
                         "evaluateName": "order", "presentationHint": {"lazy": true}},
                        {"name": "n", "value": "2", "type": "int", "variablesReference": 0, "presentationHint": {"lazy": false}},
                    ]})
                ),
                Some(201) => ok!(
                    msg,
                    json!({"variables": [{"name": "", "value": "Order@7 \"Order(1)\"", "variablesReference": 202, "evaluateName": "order"}]})
                ),
                _ => ok!(
                    msg,
                    json!({"variables": [
                        {"name": "x", "value": "1", "type": "int", "variablesReference": 0},
                        {"name": "req", "value": "{Req}", "type": "Req", "variablesReference": 101, "evaluateName": "req"},
                    ]})
                ),
            },
            "evaluate" if script.java_assignment_values && msg["arguments"]["expression"] == "args" => {
                ok!(msg, json!({"result": "String[2]", "type": "String[]", "variablesReference": 300}))
            }
            "evaluate" if msg["arguments"]["expression"] == "&msg[0]" => ok!(
                msg,
                json!({"result": "0x1000 \"Hello\"", "type": "char *", "variablesReference": 1, "memoryReference": "0x1000"})
            ),
            "evaluate" if script.refuse_evaluate => send!(
                json!({"type": "response", "request_seq": msg["seq"], "command": "evaluate", "success": false, "message": "unsupported expression"})
            ),
            "evaluate" if script.evaluate_reply.is_some() => ok!(msg, script.evaluate_reply),
            "evaluate" => ok!(msg, json!({"result": "42", "type": "int", "variablesReference": 0})),
            "readMemory" => {
                let args = &msg["arguments"];
                let reference = args["memoryReference"].as_str().unwrap().trim_start_matches("0x");
                let start = i64::from_str_radix(reference, 16).unwrap() + args["offset"].as_i64().unwrap_or(0);
                let count = args["count"].as_i64().unwrap();
                const END: i64 = 0x1010;
                if start >= END {
                    send!(
                        json!({"type": "response", "request_seq": msg["seq"], "command": "readMemory", "success": false, "message": format!("Cannot access memory at address {start:#x}")})
                    );
                } else {
                    let bytes: Vec<u8> = (start..(start + count).min(END)).map(|a| a as u8).collect();
                    ok!(
                        msg,
                        json!({"address": format!("{start:#x}"), "data": base64::engine::general_purpose::STANDARD.encode(&bytes), "unreadableBytes": count - bytes.len() as i64})
                    );
                }
            }
            "disassemble" => {
                let args = &msg["arguments"];
                let reference = args["memoryReference"].as_str().unwrap().trim_start_matches("0x");
                let pc = i64::from_str_radix(reference, 16).unwrap() + args["offset"].as_i64().unwrap_or(0);
                let (offset, count) =
                    (args["instructionOffset"].as_i64().unwrap(), args["instructionCount"].as_i64().unwrap());
                let insn = |a: i64| {
                    if (0x1000..0x1100).contains(&a) {
                        json!({"address": format!("{a:#x}"), "instruction": format!("insn {}", (a - 0x1000) / 4), "instructionBytes": "90909090"})
                    } else {
                        json!({"address": format!("{a:#x}"), "instruction": "", "presentationHint": "invalid"})
                    }
                };
                let addresses: Option<Vec<i64>> = match script.disassemble.unwrap() {
                    FakeDisassembler::Lldb => Some((0..count).map(|i| pc + 4 * (offset + i)).collect()),
                    FakeDisassembler::Gdb if offset + count < 0 => None,
                    FakeDisassembler::Gdb => {
                        let all: Vec<i64> = (0..offset + count).map(|i| pc + 4 * i).collect();
                        let from = if offset >= 0 { offset } else { (all.len() as i64 + offset).max(0) };
                        Some(all[from as usize..].to_vec())
                    }
                };
                match addresses {
                    Some(a) => ok!(msg, json!({"instructions": a.into_iter().map(insn).collect::<Vec<_>>()})),
                    None => send!(
                        json!({"type": "response", "request_seq": msg["seq"], "command": "disassemble", "success": false, "message": "Argument 'count' should be an non-negative integer."})
                    ),
                }
            }
            "completions" => ok!(
                msg,
                json!({"targets": [
                    {"label": "getName()", "text": "getName", "type": "method", "detail": "String"},
                    {"label": "name", "type": "field"},
                    {"label": ""},
                ]})
            ),
            "continue" if script.refuse_continue => send!(
                json!({"type": "response", "request_seq": msg["seq"], "command": "continue", "success": false, "message": "Thread is not suspended"})
            ),
            "continue" if script.continue_reply.is_some() => {
                ok!(msg, script.continue_reply.clone().unwrap());
                if breakpoints_left > 0 {
                    breakpoints_left -= 1;
                    send!(
                        json!({"type": "event", "event": "stopped", "body": {"reason": "breakpoint", "threadId": 1}})
                    );
                }
            }
            "stepOut" if script.refuse_step_out => send!(
                json!({"type": "response", "request_seq": msg["seq"], "command": "stepOut", "success": false, "message": "Thread is not suspended"})
            ),
            "continue" if script.stop_before_reply => {
                send!(
                    json!({"type": "event", "event": "stopped", "body": {"reason": "breakpoint", "threadId": 1, "allThreadsStopped": true}})
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
                ok!(msg, json!({"allThreadsContinued": true}));
            }
            "continue" if script.continued_before_reply => {
                send!(
                    json!({"type": "event", "event": "continued", "body": {"threadId": 1, "allThreadsContinued": true}})
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
                ok!(msg, json!({"allThreadsContinued": true}));
            }
            "continue" if script.stop_after_continue => {
                ok!(msg, json!({"allThreadsContinued": true}));
                send!(
                    json!({"type": "event", "event": "stopped", "body": {"reason": "breakpoint", "threadId": 1, "allThreadsStopped": true}})
                );
            }
            "continue" => {
                ok!(msg, json!({"allThreadsContinued": true}));
                send!(json!({"type": "event", "event": "exited", "body": {"exitCode": 3}}));
                send!(json!({"type": "event", "event": "terminated"}));
            }
            "pause" if script.hang_up_on_pause => break,
            "stepOut" if !script.step_out_stops.is_empty() => {
                ok!(msg, Value::Null);
                for (i, thread) in script.step_out_stops.iter().enumerate() {
                    if i > 0 {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    let reason = if i + 1 == script.step_out_stops.len() { "step" } else { "breakpoint" };
                    send!(json!({"type": "event", "event": "stopped", "body": {"reason": reason, "threadId": thread}}));
                }
            }
            "stepIn" | "stepOut" if script.stop_before_reply => {
                send!(json!({"type": "event", "event": "stopped", "body": {"reason": "step", "threadId": 1}}));
                tokio::time::sleep(Duration::from_millis(50)).await;
                ok!(msg, Value::Null);
            }
            "stepIn" | "stepOut" if script.steps_stop => {
                ok!(msg, Value::Null);
                send!(json!({"type": "event", "event": "stopped", "body": {"reason": "step", "threadId": 1}}));
            }
            "stepIn" | "stepOut" | "pause" => ok!(msg, Value::Null),
            "hotReload" => {
                ok!(msg, Value::Null);
                send!(json!({"type": "event", "event": "flutter.appStarted", "body": {}}));
            }
            "redefineClasses" => {
                send!(
                    json!({"type": "event", "event": "hotcodereplace", "body": {"changeType": "STARTING", "message": "Start hot code replacement procedure..."}})
                );
                ok!(msg, json!({"changedClasses": ["com.x.App"]}));
                send!(
                    json!({"type": "event", "event": "hotcodereplace", "body": {"changeType": 3, "message": "Build completed"}})
                );
            }
            "hotRestart" => {
                ok!(msg, Value::Null);
                let uris = json!({"vmServiceUri": "ws://127.0.0.1:1/t=/ws"});
                let navigate =
                    |file: &str| json!({"kind": "navigate", "data": {"fileUri": file, "line": 3, "column": 5}});
                // Not Flutter's yet: a plain Dart session sends these too.
                send!(json!({"type": "event", "event": "dart.debuggerUris", "body": uris}));
                send!(json!({"type": "event", "event": "dart.toolEvent", "body": navigate("file:///early.dart")}));
                send!(json!({"type": "event", "event": "flutter.appStart", "body": {"deviceId": "d1"}}));
                send!(json!({"type": "event", "event": "dart.debuggerUris", "body": uris}));
                send!(json!({"type": "event", "event": "dart.toolEvent", "body": {"kind": "other", "data": {}}}));
                send!(json!({"type": "event", "event": "dart.toolEvent", "body": navigate("package:a/a.dart")}));
                send!(json!({"type": "event", "event": "dart.toolEvent", "body": navigate("file:///a%20b/main.dart")}));
            }
            "terminate" => {
                ok!(msg, Value::Null);
                send!(json!({"type": "event", "event": "terminated"}));
                if script.output_after_terminate {
                    send!(
                        json!({"type": "event", "event": "output", "body": {"category": "stdout", "output": "late\n"}})
                    );
                }
            }
            "disconnect" => {
                // Like Delve: the adapter ends the program it launched.
                #[cfg(unix)]
                if msg["arguments"]["terminateDebuggee"] == true
                    && !script.program_out_of_reach
                    && let Some(pid) = script.debuggee_pid
                {
                    // SAFETY: plain syscall on the test's own child process.
                    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
                }
                ok!(msg, Value::Null);
                let _ = w.lock().await.shutdown().await;
                break;
            }
            other if script.accept.contains(&other) => {
                if starting.load(Ordering::Acquire) {
                    log.lock().push(json!({"type": "dropped", "command": other}));
                }
                ok!(msg, json!({}))
            }
            other if script.custom.and_then(|custom| custom(&msg)).is_some() => {
                if starting.load(Ordering::Acquire) {
                    log.lock().push(json!({"type": "dropped", "command": other}));
                }
                let (body, events) = script.custom.and_then(|custom| custom(&msg)).unwrap();
                ok!(msg, body);
                for (event, body) in events {
                    send!(json!({"type": "event", "event": event, "body": body}));
                }
            }
            other => send!(
                json!({"type": "response", "request_seq": msg["seq"], "command": other, "success": false, "message": "unsupported"})
            ),
        }
    }
}

/// A program for an adapter to name: it runs until the adapter ends it or its time is over, and is reaped at once.
fn running_program() -> u32 {
    let mut command = if cfg!(windows) {
        let mut ping = std::process::Command::new("ping");
        ping.args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null());
        ping
    } else {
        let mut sleep = std::process::Command::new("sleep");
        sleep.arg("30");
        sleep
    };
    let mut child = command.spawn().unwrap();
    let pid = child.id();
    std::thread::spawn(move || child.wait());
    pid
}

struct Harness {
    manager: Arc<DebugManager>,
    log: Log,
    events: Arc<Mutex<Vec<IdeEvent>>>,
    owner: SessionOwner,
}

/// An owner whose events are collected in the returned list.
fn recording_owner(key: &str) -> (SessionOwner, Arc<Mutex<Vec<IdeEvent>>>) {
    let events: Arc<Mutex<Vec<IdeEvent>>> = Arc::default();
    let sink_events = events.clone();
    let sink: SharedSink = Arc::new(move |e: IdeEvent| sink_events.lock().push(e));
    (SessionOwner::new(key, sink), events)
}

fn harness(script: Script) -> Harness {
    let log: Log = Arc::default();
    let (owner, events) = recording_owner("main");
    let manager = DebugManager::with_launcher(
        Arc::new(LanguageRegistry::from_configs(Vec::new())),
        Arc::new(FakeLauncher { log: log.clone(), script }),
    );
    // A local attach must not send requests to the developer's own JVMs.
    manager.set_jvm_finder(Arc::new(|_, _| None));
    Harness { manager, log, events, owner }
}

/// Session ids that appear in debug events.
fn event_sessions(events: &Mutex<Vec<IdeEvent>>) -> std::collections::BTreeSet<u32> {
    events
        .lock()
        .iter()
        .filter_map(|e| match e {
            IdeEvent::Debug { session, .. } => Some(session.0),
            _ => None,
        })
        .collect()
}

impl Harness {
    async fn start(&self, config: LaunchConfig) -> IdeResult<DebugSessionId> {
        self.manager.start(config, self.owner.clone()).await
    }

    async fn wait_event(&self, pred: impl Fn(&DebugEvent) -> bool) -> DebugEvent {
        for _ in 0..200 {
            let found = self.events.lock().iter().find_map(|e| match e {
                IdeEvent::Debug { event, .. } if pred(event) => Some(event.clone()),
                _ => None,
            });
            if let Some(e) = found {
                return e;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("event not received; got {:?}", self.events.lock());
    }

    fn commands(&self) -> Vec<String> {
        self.log
            .lock()
            .iter()
            .filter(|m| m["type"] == "request")
            .map(|m| m["command"].as_str().unwrap().to_owned())
            .collect()
    }

    fn request(&self, command: &str) -> Value {
        self.log.lock().iter().find(|m| m["command"] == command && m["type"] == "request").cloned().unwrap()
    }
}

fn config() -> LaunchConfig {
    LaunchConfig {
        name: "app".into(),
        adapter: "debugpy".into(),
        request: "launch".into(),
        program: Some("/p/a.py".into()),
        args: vec!["--flag".into()],
        cwd: Some("/p".into()),
        env: BTreeMap::from([("A".into(), "1".into())]),
        extra_json: Some(r#"{"justMyCode": false, "args": ["--override"]}"#.into()),
    }
}

fn bp(line: u32) -> Breakpoint {
    Breakpoint { line, condition: None, hit_condition: None, log_message: None, enabled: true }
}

#[tokio::test]
async fn full_protocol_flow() {
    let h = harness(Script::default());
    let path = PathBuf::from("/p/a.py");
    let disabled = Breakpoint { enabled: false, ..bp(2) };
    let cond = Breakpoint { condition: Some("x > 1".into()), ..bp(7) };
    let states = h.manager.set_breakpoints(&h.owner.key, path.clone(), vec![bp(4), disabled, cond]).await.unwrap();
    assert!(states.iter().all(|s| !s.verified), "no session yet");

    let id = h.start(config()).await.unwrap();
    assert!(
        matches!(h.events.lock().first(), Some(IdeEvent::Debug { session, event: DebugEvent::Started { parent: None, .. } }) if *session == id),
        "a session is announced first"
    );
    assert_eq!(
        h.commands(),
        ["initialize", "launch", "setBreakpoints", "setExceptionBreakpoints", "configurationDone"],
        "lifecycle order"
    );
    let init = h.request("initialize");
    assert_eq!(init["arguments"]["clientID"], "openidea");
    assert_eq!(init["arguments"]["linesStartAt1"], true);
    assert_eq!(init["arguments"]["columnsStartAt1"], true);
    assert_eq!(init["arguments"]["pathFormat"], "path");
    assert_eq!(init["arguments"]["supportsRunInTerminalRequest"], true);
    let launch = h.request("launch");
    assert_eq!(launch["arguments"]["program"], "/p/a.py");
    assert_eq!(launch["arguments"]["args"], json!(["--override"]), "extra_json wins");
    assert_eq!(launch["arguments"]["justMyCode"], false);
    assert_eq!(launch["arguments"]["env"]["A"], "1");
    assert_eq!(launch["arguments"]["cwd"], "/p");
    let sb = h.request("setBreakpoints");
    assert_eq!(sb["arguments"]["source"]["path"], "/p/a.py");
    // 0-based → 1-based, disabled omitted, condition passed through.
    assert_eq!(sb["arguments"]["breakpoints"], json!([{"line": 5}, {"line": 8, "condition": "x > 1"}]));
    assert_eq!(h.request("setExceptionBreakpoints")["arguments"]["filters"], json!(["uncaught"]), "defaults");

    match h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await {
        DebugEvent::Stopped { thread_id, reason, all_threads_stopped, .. } => {
            assert_eq!((thread_id, reason.as_str(), all_threads_stopped), (1, "breakpoint", true));
        }
        _ => unreachable!(),
    }
    h.wait_event(
        |e| matches!(e, DebugEvent::Output { category, output } if category == "stdout" && output == "hello\n"),
    )
    .await;
    h.wait_event(|e| matches!(e, DebugEvent::Initialized)).await;

    // Breakpoint states: stored after configuration, updated by the `breakpoint` event (id 1 → first bp).
    h.wait_event(|e| matches!(e, DebugEvent::BreakpointsChanged { path } if path.ends_with("a.py"))).await;
    for _ in 0..100 {
        if h.manager.breakpoint_states(&path).first().is_some_and(|s| !s.verified) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let states = h.manager.breakpoint_states(&path);
    assert_eq!(states[0], BreakpointState { line: 8, verified: false, message: Some("moved".into()) });
    assert_eq!(states[1].message.as_deref(), Some("Disabled"));
    assert!(states[2].verified);

    let threads = h.manager.threads(id).await.unwrap();
    assert_eq!((threads[0].id, threads[0].name.as_str()), (1, "MainThread"));
    let frames = h.manager.stack_trace(id, 1).await.unwrap();
    assert_eq!((frames[0].line, frames[0].column), (4, 2), "1-based → 0-based");
    assert_eq!(frames[0].path.as_deref(), Some(Path::new("/p/a.py")));
    assert_eq!(frames[1].presentation_hint.as_deref(), Some("subtle"));
    let scopes = h.manager.scopes(id, 10).await.unwrap();
    assert_eq!(scopes[0].variables_reference, 100);
    let vars = h.manager.variables(id, 100).await.unwrap();
    assert_eq!(vars[0].type_name.as_deref(), Some("int"));
    assert_eq!(vars[1].variables_reference, 101);
    let v = h.manager.evaluate_in(id, Some(10), "x * 42".into(), Some("watch".into())).await.unwrap();
    assert_eq!((v.name.as_str(), v.value.as_str()), ("x * 42", "42"));
    let eval = h.request("evaluate");
    assert_eq!(eval["arguments"]["context"], "watch");
    assert_eq!(eval["arguments"]["frameId"], 10);
    let items = h.manager.completions(id, Some(10), "req.na".into(), 0, 6).await.unwrap();
    assert_eq!(
        items.iter().map(|c| (c.label.as_str(), c.text.as_deref(), c.kind.as_deref())).collect::<Vec<_>>(),
        [("getName()", Some("getName"), Some("method")), ("name", None, Some("field"))]
    );
    let asked = h.request("completions");
    assert_eq!((asked["arguments"]["line"].clone(), asked["arguments"]["column"].clone()), (json!(1), json!(7)));
    assert_eq!(asked["arguments"]["frameId"], 10);

    // Live breakpoint updates reach the session.
    let states = h.manager.set_breakpoints(&h.owner.key, path.clone(), vec![bp(0)]).await.unwrap();
    assert!(states[0].verified);

    h.manager.resume(id, 1).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Continued { thread_id: 1, .. })).await;
    h.wait_event(|e| matches!(e, DebugEvent::Exited { code: 3, .. })).await;
    h.wait_event(|e| matches!(e, DebugEvent::Terminated)).await;
    for _ in 0..100 {
        if h.manager.sessions(None).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(h.manager.sessions(None).is_empty(), "session removed after termination");
    let console = h.manager.console(&h.owner.key, id).expect("the console outlives the session");
    assert_eq!((console.exit_code, console.ended), (Some(3), true));
    assert!(h.commands().contains(&"disconnect".to_owned()));
    let terminated =
        h.events.lock().iter().filter(|e| matches!(e, IdeEvent::Debug { event: DebugEvent::Terminated, .. })).count();
    assert_eq!(terminated, 1, "terminated emitted once");
}

#[tokio::test]
async fn run_to_cursor_uses_temporary_breakpoint() {
    let h = harness(Script::default());
    let path = PathBuf::from("/p/a.py");
    h.manager.set_breakpoints(&h.owner.key, path.clone(), vec![bp(1)]).await.unwrap();
    let id = h.start(config()).await.unwrap();
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    h.manager.run_to(id, 1, path.clone(), 9, false).await.unwrap();
    let sets: Vec<Value> = h
        .log
        .lock()
        .iter()
        .filter(|m| m["command"] == "setBreakpoints" && m["type"] == "request")
        .map(|m| m["arguments"]["breakpoints"].clone())
        .collect();
    assert_eq!(sets.last().unwrap(), &json!([{"line": 2}, {"line": 10}]));
    assert!(h.commands().contains(&"continue".to_owned()));
}

#[tokio::test]
async fn stop_terminates_and_disconnects() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.manager.stop(id).await.unwrap();
    let cmds = h.commands();
    let t = cmds.iter().position(|c| c == "terminate").unwrap();
    let d = cmds.iter().position(|c| c == "disconnect").unwrap();
    assert!(t < d);
    assert!(h.manager.sessions(None).is_empty());
    h.wait_event(|e| matches!(e, DebugEvent::Terminated)).await;
    assert!(h.manager.threads(id).await.is_err());
}

#[tokio::test]
async fn unity_attach_waits_for_mono_and_disconnects_without_terminating_editor() {
    let h = harness(Script { empty_thread_responses: 2, ..Script::default() });
    h.manager.set_breakpoints(&h.owner.key, PathBuf::from("/p/a.cs"), vec![bp(4)]).await.unwrap();
    let start = h.start(LaunchConfig {
        adapter: "unity".into(),
        request: "attach".into(),
        program: None,
        extra_json: Some(json!({ "name": "Unity Editor (42)", "__exceptionOptions": [] }).to_string()),
        ..config()
    });
    let ready = async {
        h.wait_event(|e| matches!(e, DebugEvent::Initialized)).await;
        let commands = h.commands();
        let before_breakpoints = commands.iter().take_while(|c| *c != "setBreakpoints");
        assert!(before_breakpoints.filter(|c| *c == "threads").count() >= 3);
        assert!(commands.iter().any(|c| c == "setBreakpoints"));
    };
    let (id, ()) = tokio::join!(start, ready);
    let id = id.unwrap();
    assert_eq!(h.request("attach")["arguments"]["name"], "Unity Editor (42)");
    h.manager.stop(id).await.unwrap();
    assert!(!h.commands().iter().any(|c| c == "launch" || c == "terminate"));
    assert_eq!(h.request("disconnect")["arguments"]["terminateDebuggee"], false);
}

#[tokio::test]
async fn a_refused_file_keeps_neither_the_other_files_nor_the_other_session_from_their_breakpoints() {
    let h = harness(Script::default());
    let refusing = LaunchConfig { extra_json: Some(r#"{"refuseBreakpointsIn": "a.py"}"#.into()), ..config() };
    let a = h.start(refusing).await.unwrap();
    let b = h.start(config()).await.unwrap();
    let files = BTreeMap::from([(PathBuf::from("/p/a.py"), vec![bp(1)]), (PathBuf::from("/p/b.py"), vec![bp(2)])]);
    let err = h.manager.replace_breakpoints("main", files).await.unwrap_err();
    assert!(err.message.contains("refused"), "{}", err.message);
    let sent = |file: &str| {
        let log = h.log.lock();
        let requests = log.iter().filter(|m| m["type"] == "request" && m["command"] == "setBreakpoints");
        requests.filter(|m| m["arguments"]["source"]["path"].as_str().is_some_and(|p| p.ends_with(file))).count()
    };
    assert_eq!((sent("a.py"), sent("b.py")), (2, 2));
    assert!(h.manager.breakpoint_states(Path::new("/p/a.py")).iter().all(|s| s.verified), "the other session's answer");
    assert!(h.manager.breakpoint_states(Path::new("/p/b.py")).iter().all(|s| s.verified));
    h.manager.stop(a).await.unwrap();
    h.manager.stop(b).await.unwrap();
}

#[tokio::test]
async fn concurrent_sessions_are_independent() {
    let h = harness(Script::default());
    let a = h.start(config()).await.unwrap();
    let b = h.start(config()).await.unwrap();
    assert_ne!(a, b);
    assert_eq!(h.manager.sessions(None).len(), 2);
    h.manager.stop(a).await.unwrap();
    assert_eq!(h.manager.sessions(None).iter().map(|s| s.id).collect::<Vec<_>>(), [b]);
    h.manager.stop(b).await.unwrap();
}

#[tokio::test]
async fn exception_filters_and_set_variable() {
    let h = harness(Script::default());
    h.manager.set_exception_breakpoints(BTreeMap::from([("raised".into(), true)])).await.unwrap();
    let id = h.start(config()).await.unwrap();
    let sets = || -> Vec<Value> {
        h.log
            .lock()
            .iter()
            .filter(|m| m["command"] == "setExceptionBreakpoints" && m["type"] == "request")
            .map(|m| m["arguments"]["filters"].clone())
            .collect()
    };
    assert_eq!(sets(), [json!(["raised", "uncaught"])], "choice + default applied at start");

    let all = h.manager.exception_filters(Some("main"));
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].session, id);
    assert_eq!(all[0].filters[1].label, "Uncaught");
    assert!(all[0].filters[1].default);
    assert_eq!(all[0].filters[1].description.as_deref(), Some("Uncaught exceptions"));

    h.manager
        .set_exception_breakpoints(BTreeMap::from([("raised".into(), false), ("uncaught".into(), false)]))
        .await
        .unwrap();
    assert_eq!(sets().last().unwrap(), &json!([]), "live update");
    h.manager
        .set_exception_breakpoints(BTreeMap::from([
            ("debugpy:raised".into(), true),
            ("raised".into(), false),
            ("js-debug:uncaught".into(), true),
        ]))
        .await
        .unwrap();
    assert_eq!(
        sets().last().unwrap(),
        &json!(["raised", "uncaught"]),
        "adapter-scoped choice wins; others' don't apply"
    );

    let v = h.manager.set_variable(id, 100, "x".into(), None, Some(10), "5".into()).await.unwrap();
    assert_eq!((v.value.as_str(), v.type_name.as_deref()), ("5!", Some("int")));
    let req = h.request("setVariable");
    assert_eq!(req["arguments"], json!({"variablesReference": 100, "name": "x", "value": "5"}));
    let err = h.manager.set_variable(id, 100, "x".into(), None, Some(10), "bad value".into()).await.unwrap_err();
    assert!(err.message.contains("Expected an integer"), "{}", err.message);
    let constant = variable_from(&json!({"name":"LIMIT","presentationHint":{"attributes":["static","readOnly"]}}));
    assert!(constant.read_only);
    assert!(!variable_from(&json!({"name":"x"})).read_only);
    // No setExpression support: a variable without a container cannot be changed.
    assert!(h.manager.set_variable(id, 0, "y".into(), Some("y".into()), None, "1".into()).await.is_err());
    h.manager.stop(id).await.unwrap();
}

#[tokio::test]
async fn sessions_deliver_events_to_their_owner_only() {
    let h = harness(Script { start_debugging: true, ..Script::default() });
    let (other, other_events) = recording_owner("other");
    let a = h.start(config()).await.unwrap();
    let b = h.manager.start(config(), other).await.unwrap();

    // Each adapter starts a child session, which inherits its parent's owner.
    let mut child = None;
    for _ in 0..200 {
        child = h.manager.sessions(Some("main")).into_iter().find(|s| s.parent == Some(a));
        if child.is_some() && h.manager.sessions(Some("other")).iter().any(|s| s.parent == Some(b)) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let child = child.expect("child session started").id;
    for _ in 0..200 {
        if event_sessions(&h.events).contains(&child.0) && event_sessions(&other_events).contains(&b.0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;

    let ids =
        |owner| h.manager.sessions(Some(owner)).into_iter().map(|s| s.id.0).collect::<std::collections::BTreeSet<_>>();
    let (main_ids, other_ids) = (ids("main"), ids("other"));
    assert!(main_ids.contains(&a.0) && main_ids.contains(&child.0) && !main_ids.contains(&b.0));
    assert!(other_ids.contains(&b.0) && main_ids.is_disjoint(&other_ids));
    assert_eq!(other_ids.len(), 2, "b and its child");

    let mine = event_sessions(&h.events);
    let theirs = event_sessions(&other_events);
    assert!(mine.contains(&a.0) && mine.contains(&child.0), "owner gets its sessions and their children: {mine:?}");
    assert!(mine.is_subset(&main_ids), "no events of another owner's sessions: {mine:?}");
    assert!(theirs.contains(&b.0) && theirs.is_subset(&other_ids), "other owner only sees its own: {theirs:?}");
    // A child is announced to its owner with its parent, before any of its other events.
    let first_of_child = h.events.lock().iter().find_map(|e| match e {
        IdeEvent::Debug { session, event } if *session == child => Some(event.clone()),
        _ => None,
    });
    assert!(
        matches!(&first_of_child, Some(DebugEvent::Started { name, parent: Some(p), .. }) if name == "child" && *p == a),
        "{first_of_child:?}"
    );
    let filters: Vec<u32> = h.manager.exception_filters(Some("other")).iter().map(|f| f.session.0).collect();
    assert!(filters.iter().all(|id| other_ids.contains(id)) && filters.contains(&b.0));
    assert_eq!(h.manager.sessions(None).len(), 4);

    h.manager.stop(b).await.unwrap();
    for _ in 0..100 {
        if other_events.lock().iter().any(|e| matches!(e, IdeEvent::Debug { event: DebugEvent::Terminated, .. })) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        !h.events
            .lock()
            .iter()
            .any(|e| matches!(e, IdeEvent::Debug { session, event: DebugEvent::Terminated } if *session == b)),
        "termination of another owner's session is not delivered here"
    );
    assert!(other_events.lock().iter().any(|e| matches!(e, IdeEvent::Debug { event: DebugEvent::Terminated, .. })));
    h.manager.stop(a).await.unwrap();
}

#[test]
fn debug_server_is_taken_from_launch_arguments() {
    let local = |port| Some(DebugServer { host: None, port, preamble: None });
    let remote = |host: &str, port| Some(DebugServer { host: Some(host.into()), port, preamble: None });
    let mut args = json!({"name": "x", "debugServer": 4711, "mainClass": "a.B"});
    assert_eq!(take_debug_server(&mut args).unwrap(), local(4711));
    assert!(args.get("debugServer").is_none());
    assert_eq!(args["mainClass"], "a.B");
    assert_eq!(take_debug_server(&mut json!({"debugServer": "5005"})).unwrap(), local(5005));
    assert_eq!(take_debug_server(&mut json!({"name": "x"})).unwrap(), None);
    // A remote adapter: `dlv --headless --listen=:2345`, `debugpy --listen 0.0.0.0:5678`.
    assert_eq!(take_debug_server(&mut json!({"debugServer": "build-box:2345"})).unwrap(), remote("build-box", 2345));
    assert_eq!(take_debug_server(&mut json!({"debugServer": "10.0.0.7:5678"})).unwrap(), remote("10.0.0.7", 5678));
    assert_eq!(take_debug_server(&mut json!({"debugServer": "[::1]:2345"})).unwrap(), remote("::1", 2345));
    assert_eq!(take_debug_server(&mut json!({"debugServer": ":2345"})).unwrap(), local(2345));
    assert!(take_debug_server(&mut json!({"debugServer": 0})).is_err());
    assert!(take_debug_server(&mut json!({"debugServer": 70000})).is_err());
    assert!(take_debug_server(&mut json!({"debugServer": "host:"})).is_err());
    assert!(take_debug_server(&mut json!({"debugServer": "host:abc"})).is_err());
    // java-debug's session token, which the IDE adds: sent on connecting, never to the adapter.
    let mut args =
        json!({"debugServer": 4711, crate::debug_server::DEBUG_SERVER_PREAMBLE: "JavaDebug-Auth: t\r\n\r\n"});
    let server = take_debug_server(&mut args).unwrap().unwrap();
    assert_eq!(server.preamble.as_deref(), Some("JavaDebug-Auth: t\r\n\r\n"));
    assert_eq!(args, json!({}));
}

#[test]
fn free_port_placeholder_is_one_port_everywhere() {
    let mut args = json!({
        "runtimeArgs": ["run", "--inspect-wait=127.0.0.1:${freePort}", "main.ts"],
        "attachSimplePort": "${freePort}",
        "env": {"PORT": "${freePort}"},
        "name": "no placeholder",
    });
    let mut calls = 0;
    substitute_free_port(&mut args, &mut || {
        calls += 1;
        Ok(9339)
    })
    .unwrap();
    assert_eq!(calls, 1, "one port per launch");
    assert_eq!(args["runtimeArgs"], json!(["run", "--inspect-wait=127.0.0.1:9339", "main.ts"]));
    assert_eq!(args["attachSimplePort"], json!(9339), "a bare placeholder becomes a number");
    assert_eq!(args["env"]["PORT"], "9339", "environment values stay strings");
    assert_eq!(args["name"], "no placeholder");
    let mut none = json!({"program": "a.js"});
    substitute_free_port(&mut none, &mut || panic!("no port needed")).unwrap();
}

#[tokio::test]
async fn hot_reload_sends_its_reason_and_reports_the_flutter_app() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.manager.hot_reload(id, HotReloadReason::Manual).await.unwrap();
    h.manager.hot_reload(id, HotReloadReason::Save).await.unwrap();
    let reasons: Vec<_> = requests(&h, "hotReload").iter().map(|args| args["reason"].clone()).collect();
    assert_eq!(reasons, [json!("manual"), json!("save")]);
    h.wait_event(|e| matches!(e, DebugEvent::FlutterAppStarted)).await;
}

#[tokio::test]
async fn flutter_events_need_a_flutter_app() {
    let h = harness(Script::default());
    let id = h.start(config()).await.unwrap();
    h.manager.hot_restart(id).await.unwrap();
    let navigate = h.wait_event(|e| matches!(e, DebugEvent::FlutterNavigate { .. })).await;
    let DebugEvent::FlutterNavigate { path, line, column } = navigate else { unreachable!() };
    assert_eq!((path.as_ref(), line, column), (Path::new("/a b/main.dart"), 2, 4));
    let events = h.events.lock();
    let count = |want: fn(&DebugEvent) -> bool| {
        events.iter().filter(|e| matches!(e, IdeEvent::Debug { event, .. } if want(event))).count()
    };
    assert_eq!(
        count(
            |e| matches!(e, DebugEvent::FlutterVmService { uri, device } if uri == "ws://127.0.0.1:1/t=/ws" && device.as_deref() == Some("d1"))
        ),
        1
    );
    assert_eq!(count(|e| matches!(e, DebugEvent::FlutterNavigate { .. })), 1);
}
