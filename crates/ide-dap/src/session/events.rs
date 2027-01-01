//! Events and reverse requests of the adapter.

use super::{Session, state_from};
use crate::manager::DebugManager;
use crate::model::BreakpointState;
use crate::session::connection::Incoming;
use crate::session::debuggee::{DEBUGGEE_EXIT_WAIT, report_stop_exit, wait_for_debuggee};
use crate::session::terminal::{report_program_exit, run_in_terminal};
use ide_core::event::DebugEvent;
use ide_core::{IdeEvent, TaskId};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Instant;
use tokio::sync::mpsc;

// java-debug and Windows netcoredbg need native separators for source lookup.
// Keep DAP path mode, but normalize Windows drive and UNC paths.
pub(super) fn is_windows_source_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\'))
        || path.starts_with("//")
        || path.starts_with(r"\\")
}

pub(super) fn windows_source_path(path: &str) -> PathBuf {
    if is_windows_source_path(path) { PathBuf::from(path.replace('/', r"\")) } else { PathBuf::from(path) }
}

pub(super) fn with_conditions(v: &mut Value, condition: Option<&str>, hit_condition: Option<&str>) {
    if let Some(c) = condition.filter(|c| !c.trim().is_empty()) {
        v["condition"] = c.into();
    }
    if let Some(c) = hit_condition.filter(|c| !c.trim().is_empty()) {
        v["hitCondition"] = c.into();
    }
}

/// Processes adapter traffic until the connection closes.
pub(crate) async fn event_loop(
    manager: Weak<DebugManager>,
    session: Arc<Session>,
    mut incoming: mpsc::UnboundedReceiver<Incoming>,
) {
    while let Some(msg) = incoming.recv().await {
        let Some(mgr) = manager.upgrade() else { break };
        match msg {
            Incoming::Event { event, body } => on_event(&mgr, &session, &event, body).await,
            Incoming::Request { seq, command, arguments } => {
                on_reverse_request(&mgr, &session, seq, &command, arguments)
            }
            Incoming::Closed => break,
        }
    }
    // rdbg closes DAP before Ruby's remaining at_exit handlers print the test summary.
    if session.adapter == "rdbg" && session.request == "launch" {
        let mut drained = session.output_drained.subscribe();
        let _ = tokio::time::timeout(DEBUGGEE_EXIT_WAIT, drained.wait_for(|done| *done)).await;
    }
    if let Some(mgr) = manager.upgrade() {
        mgr.session_closed(&session);
    }
}

async fn on_event(mgr: &Arc<DebugManager>, s: &Arc<Session>, event: &str, mut body: Value) {
    if s.adapter == "unity"
        && event == "output"
        && body
            .get("output")
            .and_then(Value::as_str)
            .is_some_and(|text| text.starts_with("Loaded assembly:") || text.starts_with("Resolved pending breakpoint"))
    {
        *s.unity_startup_activity.lock() = Instant::now();
    }
    if let Some(mirror) = s.kotlin_mirror.lock().as_ref() {
        mirror.translate(&mut body);
    }
    let int = |k: &str| body.get(k).and_then(Value::as_i64);
    let str_ = |k: &str| body.get(k).and_then(Value::as_str).map(str::to_owned);
    match event {
        "initialized" => {
            s.initialized.send_replace(true);
            if s.adapter != "unity" {
                s.emit(DebugEvent::Initialized);
            }
        }
        "stopped" => {
            let all = body.get("allThreadsStopped").and_then(Value::as_bool).unwrap_or(false);
            if crate::jvm::stream_trace::resume_traced_stop(s, int("threadId"), all) {
                return;
            }
            let reason = body.get("reason").and_then(Value::as_str).unwrap_or("");
            if reason == "breakpoint"
                && let Some(thread) = int("threadId")
                && crate::jvm::jvm_controls::skip_instance(mgr, s, thread, all).await
            {
                return;
            }
            if crate::jvm::kotlin_frames::step_goes_on(s, int("threadId"), reason).await {
                return;
            }
            s.suspended.stopped(int("threadId"), all);
            s.frame_sources.stopped(s, &body);
            if s.adapter == crate::adapter::JAVA_ANALYZER {
                let stop = s.suspended.ticket();
                s.java_evaluate_frames.lock().stopped(int("threadId"), stop);
            }
            let mut reason = str_("reason").unwrap_or_else(|| "pause".into());
            if let Some(quirks) = s.kotlin_lsp_quirks() {
                quirks.saw_threads(s.suspended.ticket(), int("threadId"));
                reason = quirks.stop_reason(reason);
            }
            let mut description = str_("description").or_else(|| str_("text"));
            // Delve stops on the thread that crashed by failing to continue: "runtime error".
            if s.core_dump {
                reason = "core dump".into();
                description = None;
            }
            mgr.restore_breakpoints(s).await;
            s.suspended.emit_synced(|| {
                s.emit(DebugEvent::Stopped {
                    thread_id: int("threadId").unwrap_or(0),
                    reason,
                    description,
                    all_threads_stopped: all,
                });
            });
            if let Some(thread) = int("threadId")
                && s.debugpy_version_unchecked.swap(false, Ordering::AcqRel)
            {
                tokio::spawn(crate::adapter::debugpy::check_version(s.clone(), thread));
            }
        }
        "continued" => {
            let all = body.get("allThreadsContinued").and_then(Value::as_bool);
            // DAP: an event without the flag continues its thread alone. The UI keeps treating
            // it as all threads; the suspension, which holds only threads that stopped, need not.
            s.suspended.continued_and_emit(int("threadId"), all.unwrap_or(false), || {
                s.emit(DebugEvent::Continued {
                    thread_id: int("threadId").unwrap_or(0),
                    all_threads_continued: all.unwrap_or(true),
                });
            });
            crate::jvm::stream_trace::release_done(s);
        }
        "output" => {
            let category = str_("category").unwrap_or_else(|| "console".into());
            if category == "telemetry" {
                return;
            }
            let output = str_("output").unwrap_or_default();
            if tracing::enabled!(tracing::Level::DEBUG) && mgr.stopping.lock().contains_key(&s.id) {
                tracing::debug!(session = ?s.id, bytes = output.len(), "output during stop");
            }
            s.emit(DebugEvent::Output { category, output });
        }
        // The program the adapter started: Stop must wait for it, not for the adapter's reply.
        // `process` is the DAP event; java-debug announces the same thing as `processid`.
        // A core dump's pid is the crashed program's: here it may be any other process.
        "process" | "processid" if !s.core_dump => {
            let pid = int("systemProcessId").or_else(|| int("processId"));
            // Stop signals this process and what it started.
            if let Some(pid) = pid.and_then(ide_core::process::signal_target) {
                s.debuggee_pid.store(pid.into(), Ordering::Release);
            }
        }
        "thread" => {
            let thread_id = int("threadId").unwrap_or(0);
            let started = body.get("reason").and_then(Value::as_str) != Some("exited");
            if !started {
                s.jvm_controls.exited(thread_id);
            }
            s.emit(DebugEvent::Thread { thread_id, started });
        }
        "breakpoint" => {
            let Some(bp) = body.get("breakpoint") else { return };
            let Some(id) = bp.get("id").and_then(Value::as_i64) else { return };
            let line = s.breakpoint_ids.lock().get(&id).cloned();
            if let Some((path, index)) = line {
                if mgr.update_breakpoint_state(&path, index, bp) {
                    s.emit(DebugEvent::BreakpointsChanged { path: path.into() });
                }
                return;
            }
            // GDB describes a deleted breakpoint as it was before.
            if body.get("reason").and_then(Value::as_str) == Some("removed") {
                return;
            }
            let BreakpointState { verified, message, .. } = state_from(bp, 0);
            let of_id = |ids: &Mutex<Vec<(i64, usize, String)>>| -> Vec<(u32, String)> {
                ids.lock()
                    .iter()
                    .filter(|(i, ..)| *i == id)
                    .map(|(_, index, name)| (*index as u32, name.clone()))
                    .collect()
            };
            for (index, name) in of_id(&s.function_ids) {
                s.emit(DebugEvent::FunctionBreakpointChanged { index, name, verified, message: message.clone() });
            }
            for (index, data_id) in of_id(&s.data_ids) {
                s.emit(DebugEvent::DataBreakpointChanged { index, data_id, verified, message: message.clone() });
            }
        }
        // Godot repeats `exited` / `terminated` when the client disconnects afterwards.
        "exited" if !s.terminated.load(Ordering::Acquire) => {
            s.exited.store(true, Ordering::Release);
            s.emit(DebugEvent::Exited { code: int("exitCode").unwrap_or(0) as i32, signal: None })
        }
        "exited" => {}
        "terminated" => {
            let first = !s.terminated.swap(true, Ordering::AcqRel);
            let mgr = mgr.clone();
            let s = s.clone();
            // Waiting here would stop reading the adapter: it keeps sending the program's last
            // output while the program exits. Wait off the reader task, then report the end.
            tokio::spawn(async move {
                if first {
                    wait_for_debuggee(&s, true).await;
                    report_program_exit(&s).await;
                    report_stop_exit(&s);
                    s.emit(DebugEvent::Terminated);
                }
                mgr.shutdown(&s, false).await;
            });
        }
        "capabilities" => {
            if let Some(new) = body.get("capabilities").and_then(Value::as_object) {
                let mut caps = s.caps.lock();
                if !caps.is_object() {
                    *caps = json!({});
                }
                if let Some(obj) = caps.as_object_mut() {
                    obj.extend(new.clone());
                }
            }
        }
        "progressStart" | "progressUpdate" | "progressEnd" => {
            let Some(pid) = str_("progressId") else { return };
            let done = event == "progressEnd";
            let (id, title) = {
                let mut progress = s.progress.lock();
                let id =
                    if done { progress.remove(&pid) } else { Some(*progress.entry(pid).or_insert_with(TaskId::next)) };
                (id, str_("title").map(|t| ide_core::task::display_title(&t)).unwrap_or_else(|| s.name.clone()))
            };
            let Some(id) = id else { return };
            s.owner.sink.emit(IdeEvent::Task {
                id,
                title,
                message: str_("message"),
                fraction: body.get("percentage").and_then(Value::as_f64).map(|p| (p / 100.0) as f32),
                done,
                cancellable: false,
            });
        }
        "hotcodereplace" => s.emit(DebugEvent::HotCodeReplace {
            change_type: crate::protocol::hot_code_replace_type(body.get("changeType")),
            message: str_("message").unwrap_or_default(),
        }),
        "flutter.appStarted" => s.emit(DebugEvent::FlutterAppStarted),
        // Sent only by adapters told `supportsInvalidatedEvent` (kotlin-lsp).
        "invalidated" => s.emit(DebugEvent::Invalidated {
            areas: body
                .get("areas")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
        }),
        // js-debug, after `enableNetworking`.
        "networkEvent" => {
            if let Some(event) = crate::adapter::js_debug::network_event(&body) {
                s.emit(DebugEvent::JsNetwork { event });
            }
        }
        // js-debug, after `startProfile`: where it records the profile.
        "profileStarted" => {
            *s.js_profile.lock() = str_("file").map(std::path::PathBuf::from);
        }
        // Sent before `dart.debuggerUris`, for `launch` and `attach` alike.
        "flutter.appStart" => {
            let _ = s.flutter_app.set(str_("deviceId"));
        }
        "dart.debuggerUris" => {
            if let (Some(device), Some(uri)) = (s.flutter_app.get(), str_("vmServiceUri")) {
                s.emit(DebugEvent::FlutterVmService { uri, device: device.clone() });
            }
        }
        "dart.toolEvent" if s.flutter_app.get().is_some() => {
            if let Some(event) = crate::launch::flutter_navigation(&body) {
                s.emit(event);
            }
        }
        _ => tracing::trace!("dap: ignored event {event}"),
    }
}

fn on_reverse_request(mgr: &Arc<DebugManager>, s: &Arc<Session>, seq: i64, command: &str, args: Value) {
    match command {
        "runInTerminal" => {
            let result = run_in_terminal(s, &args);
            let conn = s.conn.clone();
            let command = command.to_owned();
            tokio::spawn(async move {
                let _ = conn.respond(seq, &command, result).await;
            });
        }
        "startDebugging" => {
            let mgr = mgr.clone();
            let s = s.clone();
            tokio::spawn(async move {
                let request = args.get("request").and_then(Value::as_str).unwrap_or("launch").to_owned();
                let configuration = args.get("configuration").cloned().unwrap_or_else(|| json!({}));
                let result = mgr.start_child(&s, request, configuration).await;
                let _ = s.conn.respond(seq, "startDebugging", result.map(|_| Value::Null).map_err(|e| e.message)).await;
            });
        }
        _ => {
            let conn = s.conn.clone();
            let command = command.to_owned();
            tokio::spawn(async move {
                let _ = conn.respond(seq, &command, Err(format!("unsupported reverse request {command}"))).await;
            });
        }
    }
}

/// `text` as a terminal sends it when typed: Enter is CR. A Unix terminal turns CR into the
/// newline a line read waits for, but Windows' ConPTY reads LF as Ctrl+J, so a program blocked
/// in `input()` never sees its line end (#6041).
pub(super) fn as_typed(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains('\n') { text.replace("\r\n", "\r").replace('\n', "\r").into() } else { text.into() }
}
