//! One debug session: the adapter connection, its capabilities, the event
//! loop translating DAP events into `IdeEvent::Debug`, and reverse requests.

pub mod connection;
pub(crate) mod console;
mod debuggee;
pub(crate) mod disassembly;
mod events;
mod frame_source;
mod java_debuggee;
pub(crate) mod memory;
mod suspension;
mod terminal;
#[cfg(test)]
mod tests;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod utf8_console;

use crate::adapter::AdapterSpec;
use crate::jvm::exception_classes::{ExceptionClassBreakpoint, Unsupported};
use crate::jvm::kotlin_lsp;
use crate::manager::SessionOwner;
use crate::model::{Breakpoint, BreakpointState, DataBreakpoint, FunctionBreakpoint};
use connection::{Connection, DapError};
#[cfg(unix)]
use debuggee::launch_groups;
pub(crate) use debuggee::{
    DEBUGGEE_EXIT_WAIT, remember_debuggee, report_stop_exit, signal_debuggee, wait_for_debuggee,
};
pub(crate) use events::event_loop;
use events::{is_windows_source_path, windows_source_path, with_conditions};
use ide_core::event::DebugEvent;
use ide_core::{DebugSessionId, IdeEvent, RunId, TaskId};
pub(crate) use java_debuggee::{shorten_java_analyzer_classpath, start_kotlin_debuggee};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64};
use std::time::{Duration, Instant};
pub(crate) use suspension::Suspension;
use terminal::ProgramTerminal;
#[cfg(test)]
pub(crate) use terminal::partial_cursor_query;
#[cfg(test)]
pub(crate) use terminal::take_cursor_queries;
pub(crate) use terminal::wait_for_program;

use tokio::process::Child;
use tokio::sync::watch;

/// What has to be re-sent on the next stop.
#[derive(Default)]
pub(crate) struct PendingRestore {
    pub files: BTreeSet<PathBuf>,
    pub functions: bool,
    pub data: bool,
}

pub(crate) struct Session {
    pub id: DebugSessionId,
    /// Who started the session (inherited by child sessions); all its events go to the owner's sink.
    pub owner: SessionOwner,
    pub name: String,
    pub adapter: String,
    pub parent: Option<DebugSessionId>,
    pub request: String,
    pub conn: Connection,
    pub spec: AdapterSpec,
    /// TCP port of a server-mode adapter (for `startDebugging` child sessions).
    pub port: Option<u16>,
    pub caps: Mutex<Value>,
    pub adapter_process: Mutex<Option<Child>>,
    /// On Windows, the adapter that had ended by itself when [`Self::kill_processes`] ran. Its exit code is
    /// all that says why it could not start.
    pub ended_adapter: Mutex<Option<Child>>,
    /// Processes started for `runInTerminal`.
    pub debuggees: Mutex<Vec<Child>>,
    /// The terminal a `runInTerminal` program runs in: typed input goes to it.
    pub program: Mutex<Option<ProgramTerminal>>,
    /// The crate of a Cargo build's executable: a function breakpoint on `main` is sent as `<crate>::main`.
    pub rust_crate: Option<String>,
    /// The job object over the adapter and everything it started: the program an adapter
    /// like java-debug launches is its child, so a forced stop (and the session's
    /// cleanup) ends the whole tree even when the adapter exited first and the reported
    /// pid no longer names it. `None` when the assignment failed; the kill then falls
    /// back to the captured process tree.
    #[cfg(windows)]
    pub job: Mutex<Option<ide_core::process::Job>>,
    /// Set once `configurationDone` was sent; breakpoint updates go out live after that.
    pub configured: AtomicBool,
    /// Set once the adapter answered `launch` / `attach`, after the configuration.
    pub launched: watch::Sender<bool>,
    pub initialized: watch::Sender<bool>,
    pub startup_cancel: ide_core::CancellationToken,
    pub output_drained: watch::Sender<bool>,
    pub terminated: AtomicBool,
    /// Set when the adapter reported the program's exit, so a Stop does not report it twice.
    pub exited: AtomicBool,
    /// Set by a second Stop: the one waiting for the program kills it instead.
    pub stop_force: AtomicBool,
    /// Exit code and signal a Stop of this session's own program ended it with, for adapters
    /// (java-debug) that send `terminated` without `exited` when their program is signalled.
    pub stop_exit_code: AtomicI32,
    pub stop_signal: AtomicI32,
    /// `systemProcessId` from the adapter's `process` event: the program being debugged. 0 when it runs elsewhere
    /// (`debuggee::program_named`).
    pub debuggee_pid: AtomicI64,
    /// The process an `attach` request names.
    pub attach_pid: std::sync::OnceLock<u32>,
    /// The JVM an app-launched (Kotlin) session started, or the local JVM an attach session
    /// found by its JDWP port. Separate from `debuggee_pid`, which decides how Stop signals the
    /// program and is 0 for Kotlin.
    pub jvm_pid: AtomicI64,
    /// JDWP port of an attach to a local JVM, to look the JVM up again; unset for a remote one.
    pub jdwp_port: std::sync::OnceLock<u16>,
    /// The attach goes through the listen-mode relay of [`crate::jdwp::listen_for_jvm`].
    pub listen_relay: AtomicBool,
    /// A Python Debug Server session whose program's debugpy version is checked on its first stop.
    pub(crate) debugpy_version_unchecked: AtomicBool,
    pub suspended: Suspension,
    pub frame_sources: frame_source::Sources,
    pub java_evaluate_frames: Mutex<crate::jvm::java_evaluate::Frames>,
    /// Pids signalled for the current stop: the reported pid and everything it started (an
    /// adapter may report the launcher shell, whose child is the program).
    #[cfg_attr(not(unix), allow(dead_code))]
    pub stop_pids: parking_lot::Mutex<Vec<i32>>,
    #[cfg(windows)]
    pub stop_tree: Mutex<Option<ide_core::process::ProcessTree>>,
    /// Breakpoints replaced for run to cursor / force stepping, restored on the next stop.
    pub pending_restore: Mutex<PendingRestore>,
    /// Adapter breakpoint id → (file, index in the stored list).
    pub breakpoint_ids: Mutex<HashMap<i64, (PathBuf, usize)>>,
    /// Adapter breakpoint id, index in the stored list and name of each method breakpoint.
    /// java-debug gives overloads (the same name) one id.
    function_ids: Mutex<Vec<(i64, usize, String)>>,
    /// The same for field watchpoints, with their data id.
    data_ids: Mutex<Vec<(i64, usize, String)>>,
    /// Resolved path → the path as the IDE knows it, for adapters given resolved paths.
    resolved_paths: Mutex<HashMap<PathBuf, PathBuf>>,
    progress: Mutex<HashMap<String, TaskId>>,
    /// Relay between a Kotlin adapter and its JVM. Dropping it closes both sockets.
    pub jdwp_link: parking_lot::Mutex<Option<ide_jdwp::JdwpLink>>,
    /// The `type` of the launch or attach request (js-debug's `pwa-node`, `pwa-chrome`); a child
    /// session's comes from the configuration the adapter started it with.
    pub launch_type: std::sync::OnceLock<String>,
    /// The response rules of a page once a connection applies them (`js_cdp::serve`).
    /// Dropped with the session, which switches the browser's interception off.
    pub js_overrides: tokio::sync::Mutex<Option<tokio::sync::watch::Sender<Vec<crate::JsResponseRule>>>>,
    /// The file js-debug records the page's CPU profile into, while one is being recorded.
    pub js_profile: parking_lot::Mutex<Option<std::path::PathBuf>>,
    /// The device of the app `flutter debug_adapter` announced, once it did: the Dart adapter
    /// sends the same `dart.*` events.
    pub flutter_app: std::sync::OnceLock<Option<String>>,
    pub jvm_controls: crate::jvm::jvm_controls::Controls,
    pub jvm_inspector: parking_lot::Mutex<Option<Arc<dyn ide_jvm_inspect::JvmInspector>>>,
    /// kotlin-debug-adapter's steps, evaluations and values through the link.
    pub(crate) kotlin: crate::jvm::kotlin_frames::KotlinState,
    /// One inspector request per session at a time.
    pub inspect_lock: tokio::sync::Mutex<()>,
    /// Cancelled when the session ends, so a request still waiting on the inspector lets go of
    /// it (and of the JDWP link it holds).
    pub ended: ide_core::CancellationToken,
    /// `hostName` (empty when absent) and `port` of the session's `attach` request, as the IDE
    /// was given them: Kotlin then replaces them with the link's. Unlike `jdwp_port`, also set
    /// for a remote JVM.
    pub attach_target: std::sync::OnceLock<(String, u16)>,
    /// Set once `configure` has recorded where the program's JVM is (the fields above, the
    /// Kotlin link), just before the `launch`/`attach` request goes out.
    pub jvm_located: watch::Sender<bool>,
    pub kotlin_mirror: Mutex<Option<crate::jvm::kotlin::SourceMirror>>,
    pub jvm_memory: tokio::sync::Mutex<crate::JvmMemoryState>,
    /// The run whose JVM this session attached to (Debug of a build tool's run, Attach to
    /// Process on a run): that run's thread dumps go through this session.
    pub run: Option<RunId>,
    /// Delve's `core` mode: the session shows a crashed program's memory, nothing runs.
    pub core_dump: bool,
    pub stream_tracer: parking_lot::Mutex<Option<Arc<dyn ide_jvm_inspect::StreamTracer>>>,
    pub(crate) class_redefiner: parking_lot::Mutex<Option<Arc<dyn ide_jvm_inspect::ClassRedefiner>>>,
    pub(crate) hot_swap: Arc<tokio::sync::Mutex<crate::jvm::hot_swap::HotSwap>>,
    /// Given at start: the class breakpoints must be armed before `configurationDone`.
    pub(crate) exception_classes: Option<Arc<dyn ide_jvm_inspect::ExceptionClassBreakpoints>>,
    /// A notebook kernel's session: the prefix of its notebook's cell URIs (`…/a.ipynb#`).
    pub(crate) notebook_cells: Option<String>,
    /// Held from `setExceptionBreakpoints`, which drops the class breakpoints, until they are
    /// armed again, so that the last list armed is the manager's.
    pub(crate) exception_turn: tokio::sync::Mutex<()>,
    /// The startup's exception breakpoints are out: a later list needs a request of its own.
    pub(crate) exceptions_sent: AtomicBool,
    /// What the Debug console has said about exception breakpoints on a class.
    pub(crate) exception_notes: Mutex<Vec<(Unsupported, ExceptionClassBreakpoint)>>,
    pub(crate) stream_trace: parking_lot::Mutex<Option<crate::jvm::stream_trace::ActiveTrace>>,
    /// The last trace that finished, until the stop its records were read in ends.
    pub(crate) stream_trace_done: parking_lot::Mutex<Option<crate::jvm::stream_trace::DoneTrace>>,
    /// Used only by a kotlin-lsp session: see [`Session::kotlin_lsp_quirks`].
    pub(crate) quirks: kotlin_lsp::Quirks,
    pub(crate) unity_startup_activity: Mutex<Instant>,
    /// Temporary pathing jars / argfiles created for this session; removed on stop/drop.
    temp_files: Mutex<Vec<TempFile>>,
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Adapters that only match files by their resolved path: Godot maps a script to
/// `res://` by prefix and silently never stops at a breakpoint set through a
/// symlinked path (`/tmp/game` while the editor has `/private/tmp/game`).
const RESOLVES_PATHS: &[&str] = &["godot"];

/// LLDB answers a breakpoint it can't bind yet with no reason: the code may simply not be loaded.
const NATIVE_ADAPTERS: &[&str] = &["lldb-dap", "codelldb"];

/// One literal: the UI looks it up in the text catalogs to translate it.
pub(crate) const UNBOUND_NATIVE: &str = "No loaded code at this line yet. If it stays unbound after its module loads, the debug info may record this file under another path (through a symlink, or /tmp for /private/tmp): set a source map from that path to this one";

impl Session {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: DebugSessionId,
        owner: SessionOwner,
        name: String,
        adapter: String,
        parent: Option<DebugSessionId>,
        request: String,
        conn: Connection,
        spec: AdapterSpec,
        port: Option<u16>,
        child: Option<Child>,
    ) -> Self {
        // Before `child` moves into the session: the adapter is the root of the job, so
        // everything it starts (java-debug's JVM) is in there by inheritance.
        #[cfg(windows)]
        let job = child.as_ref().and_then(tokio::process::Child::id).and_then(ide_core::process::Job::for_pid);
        Self {
            id,
            owner,
            name,
            adapter,
            parent,
            request,
            conn,
            spec,
            port,
            caps: Mutex::new(Value::Null),
            adapter_process: Mutex::new(child),
            ended_adapter: Mutex::new(None),
            debuggees: Mutex::new(Vec::new()),
            program: Mutex::new(None),
            rust_crate: None,
            #[cfg(windows)]
            job: Mutex::new(job),
            configured: AtomicBool::new(false),
            launched: watch::channel(false).0,
            initialized: watch::channel(false).0,
            startup_cancel: ide_core::CancellationToken::new(),
            output_drained: watch::channel(true).0,
            terminated: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            stop_force: AtomicBool::new(false),
            stop_exit_code: AtomicI32::new(0),
            stop_signal: AtomicI32::new(0),
            debuggee_pid: AtomicI64::new(0),
            attach_pid: std::sync::OnceLock::new(),
            jvm_pid: AtomicI64::new(0),
            jdwp_port: std::sync::OnceLock::new(),
            listen_relay: AtomicBool::new(false),
            debugpy_version_unchecked: AtomicBool::new(false),
            suspended: Suspension::default(),
            frame_sources: Default::default(),
            java_evaluate_frames: Mutex::default(),
            stop_pids: parking_lot::Mutex::new(Vec::new()),
            #[cfg(windows)]
            stop_tree: Mutex::new(None),
            pending_restore: Mutex::default(),
            breakpoint_ids: Mutex::new(HashMap::new()),
            function_ids: Mutex::default(),
            data_ids: Mutex::default(),
            resolved_paths: Mutex::new(HashMap::new()),
            progress: Mutex::new(HashMap::new()),
            jdwp_link: parking_lot::Mutex::new(None),
            launch_type: std::sync::OnceLock::new(),
            js_overrides: tokio::sync::Mutex::new(None),
            js_profile: parking_lot::Mutex::new(None),
            flutter_app: std::sync::OnceLock::new(),
            jvm_controls: Default::default(),
            jvm_inspector: parking_lot::Mutex::new(None),
            kotlin: Default::default(),
            inspect_lock: tokio::sync::Mutex::default(),
            ended: ide_core::CancellationToken::new(),
            attach_target: std::sync::OnceLock::new(),
            jvm_located: watch::channel(false).0,
            kotlin_mirror: Mutex::new(None),
            jvm_memory: tokio::sync::Mutex::default(),
            run: None,
            core_dump: false,
            stream_tracer: parking_lot::Mutex::new(None),
            class_redefiner: parking_lot::Mutex::new(None),
            hot_swap: Arc::default(),
            exception_classes: None,
            notebook_cells: None,
            exception_turn: tokio::sync::Mutex::default(),
            exceptions_sent: AtomicBool::new(false),
            exception_notes: Mutex::default(),
            stream_trace: parking_lot::Mutex::new(None),
            stream_trace_done: parking_lot::Mutex::new(None),
            quirks: kotlin_lsp::Quirks::default(),
            unity_startup_activity: Mutex::new(Instant::now()),
            temp_files: Mutex::new(Vec::new()),
        }
    }

    pub fn kotlin_lsp_quirks(&self) -> Option<&kotlin_lsp::Quirks> {
        (self.adapter == kotlin_lsp::ADAPTER).then_some(&self.quirks)
    }

    /// Call before sending a request for thread `id`.
    pub fn check_thread(&self, id: i64) -> ide_core::IdeResult<()> {
        match self.kotlin_lsp_quirks() {
            Some(quirks) => quirks.check_thread(self.suspended.ticket(), self.suspended.get(), id),
            None => Ok(()),
        }
    }

    pub fn emit(&self, event: DebugEvent) {
        self.owner.sink.emit(IdeEvent::Debug { session: self.id, event });
    }

    /// Completes a successful resume or step reply (`ticket` taken before the request): ends the
    /// prior stops and emits a synthetic `continued` event unless an adapter event already ended
    /// them or a newer `stopped` event superseded it.
    pub(crate) fn finish_resume(&self, ticket: u64, thread_id: i64, all: bool) {
        self.suspended.resumed_and_emit(ticket, thread_id, all, || {
            self.emit(DebugEvent::Continued { thread_id, all_threads_continued: all });
        });
        crate::jvm::stream_trace::release_done(self);
    }

    /// `path` as sent to the adapter (resolved for [`RESOLVES_PATHS`] adapters).
    pub fn adapter_path(&self, path: &Path) -> PathBuf {
        if let Some(path) = self.kotlin_mirror.lock().as_ref().and_then(|m| m.adapter_path(path)) {
            return path;
        }
        if self.adapter == "java-debug" || (cfg!(windows) && self.adapter == "netcoredbg") {
            let native = windows_source_path(&path.to_string_lossy());
            self.resolved_paths.lock().insert(native.clone(), path.to_path_buf());
            return native;
        }
        if !RESOLVES_PATHS.contains(&self.adapter.as_str()) {
            return path.to_path_buf();
        }
        match std::fs::canonicalize(path) {
            Ok(real) if real != path => {
                self.resolved_paths.lock().insert(real.clone(), path.to_path_buf());
                real
            }
            _ => path.to_path_buf(),
        }
    }

    /// A path from the adapter as the IDE knows it (undoes [`Session::adapter_path`]).
    pub fn client_path(&self, path: &str) -> Option<PathBuf> {
        if self.adapter == kotlin_lsp::ADAPTER
            && let Some(path) = kotlin_lsp::source_path(path)
        {
            return Some(path);
        }
        if let Some(real) = self.kotlin_mirror.lock().as_ref().and_then(|m| m.client_path(Path::new(path))) {
            return Some(real);
        }
        let key = if self.adapter == "java-debug" || (cfg!(windows) && self.adapter == "netcoredbg") {
            windows_source_path(path)
        } else {
            PathBuf::from(path)
        };
        self.resolved_paths.lock().get(&key).cloned().or_else(|| {
            (self.adapter == "java-debug" && is_windows_source_path(path))
                .then(|| PathBuf::from(path.replace('\\', "/")))
        })
    }

    pub fn supports(&self, cap: &str) -> bool {
        self.caps.lock().get(cap).and_then(Value::as_bool).unwrap_or(false)
    }

    /// Sends the breakpoints of one file (disabled ones omitted, plus an optional
    /// temporary line) and returns verification states aligned with `breakpoints`.
    /// Whether this session gets the breakpoints of `path`: a notebook cell's go only to the
    /// session of that notebook's kernel, which knows the cell's code. A core dump gets none.
    pub(crate) fn takes(&self, path: &Path) -> bool {
        if self.core_dump {
            return false;
        }
        let path = path.to_string_lossy();
        !path.starts_with(crate::model::NOTEBOOK_CELL_SCHEME)
            || self.notebook_cells.as_deref().is_some_and(|cells| path.starts_with(cells))
    }

    pub async fn send_breakpoints(
        &self,
        path: &Path,
        breakpoints: &[Breakpoint],
        temp_line: Option<u32>,
    ) -> Result<Vec<BreakpointState>, DapError> {
        // A Rust condition that the adapter cannot parse is not sent: the breakpoint says why instead.
        let refused: Vec<(usize, String)> = (0..breakpoints.len())
            .filter(|&i| breakpoints[i].enabled)
            .filter_map(|i| {
                let condition = breakpoints[i].condition.as_deref().filter(|c| !c.trim().is_empty())?;
                crate::adapter::rust_syntax::check_condition(&self.adapter, path, condition).err().map(|m| (i, m))
            })
            .collect();
        let enabled: Vec<usize> = (0..breakpoints.len())
            .filter(|&i| breakpoints[i].enabled && !refused.iter().any(|(r, _)| *r == i))
            .collect();
        let mut source_bps: Vec<Value> = enabled
            .iter()
            .map(|&i| {
                let b = &breakpoints[i];
                let mut v = json!({ "line": b.line + 1 });
                if let Some(c) = b.condition.as_deref().filter(|c| !c.trim().is_empty()) {
                    v["condition"] = c.into();
                }
                if let Some(c) = b.hit_condition.as_deref().filter(|c| !c.trim().is_empty()) {
                    v["hitCondition"] = c.into();
                }
                if let Some(m) = b.log_message.as_deref().filter(|m| !m.is_empty()) {
                    v["logMessage"] = m.into();
                }
                v
            })
            .collect();
        if let Some(line) = temp_line
            && !enabled.iter().any(|&i| breakpoints[i].line == line)
        {
            source_bps.push(json!({ "line": line + 1 }));
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let body = self
            .conn
            .request_timeout(
                "setBreakpoints",
                json!({
                    "source": { "path": self.adapter_path(path), "name": name },
                    "breakpoints": source_bps,
                    "sourceModified": false,
                }),
                Duration::from_secs(10),
            )
            .await?;
        let returned = body.get("breakpoints").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut ids = self.breakpoint_ids.lock();
        ids.retain(|_, (p, _)| p != path);
        let mut states: Vec<BreakpointState> = breakpoints
            .iter()
            .map(|b| BreakpointState {
                line: b.line,
                verified: false,
                message: (!b.enabled).then(|| "Disabled".to_owned()),
            })
            .collect();
        for (k, &i) in enabled.iter().enumerate() {
            let Some(r) = returned.get(k) else { continue };
            if let Some(id) = r.get("id").and_then(Value::as_i64) {
                ids.insert(id, (path.to_path_buf(), i));
            }
            states[i] = state_from(r, breakpoints[i].line);
            if !states[i].verified && states[i].message.is_none() && NATIVE_ADAPTERS.contains(&self.adapter.as_str()) {
                states[i].message = Some(UNBOUND_NATIVE.to_owned());
            }
        }
        for (i, message) in refused {
            states[i].message = Some(message);
        }
        Ok(states)
    }

    /// Sends method breakpoints (disabled ones omitted); states aligned with `list`.
    pub async fn send_function_breakpoints(
        &self,
        list: &[FunctionBreakpoint],
    ) -> Result<Vec<BreakpointState>, DapError> {
        let enabled: Vec<usize> = (0..list.len()).filter(|&i| list[i].enabled).collect();
        let sent: Vec<Value> = enabled
            .iter()
            .map(|&i| {
                let b = &list[i];
                let name = match self.rust_crate.as_deref() {
                    Some(krate) if b.name.trim() == "main" => format!("{krate}::main"),
                    _ => b.name.clone(),
                };
                let mut v = json!({ "name": name });
                with_conditions(&mut v, b.condition.as_deref(), b.hit_condition.as_deref());
                v
            })
            .collect();
        let body = self
            .conn
            .request_timeout("setFunctionBreakpoints", json!({ "breakpoints": sent }), Duration::from_secs(10))
            .await?;
        *self.function_ids.lock() = returned_ids(&body, enabled.iter().map(|&i| (i, &list[i].name)));
        Ok(align_states(list.iter().map(|b| b.enabled), &enabled, &body))
    }

    /// Sends field watchpoints (disabled ones omitted); states aligned with `list`.
    pub async fn send_data_breakpoints(&self, list: &[DataBreakpoint]) -> Result<Vec<BreakpointState>, DapError> {
        // Another adapter's data ids mean nothing here.
        let enabled: Vec<usize> =
            (0..list.len()).filter(|&i| list[i].enabled && list[i].is_for(&self.adapter)).collect();
        let sent: Vec<Value> = enabled
            .iter()
            .map(|&i| {
                let b = &list[i];
                let mut v = json!({ "dataId": b.data_id });
                if let Some(a) = b.access_type.as_deref().filter(|a| !a.is_empty()) {
                    v["accessType"] = a.into();
                }
                with_conditions(&mut v, b.condition.as_deref(), b.hit_condition.as_deref());
                v
            })
            .collect();
        let body = self
            .conn
            .request_timeout("setDataBreakpoints", json!({ "breakpoints": sent }), Duration::from_secs(10))
            .await?;
        *self.data_ids.lock() = returned_ids(&body, enabled.iter().map(|&i| (i, &list[i].data_id)));
        Ok(align_states(list.iter().map(|b| b.enabled), &enabled, &body))
    }

    /// Kills the adapter and every debuggee we started.
    pub fn kill_processes(&self) {
        self.ended.cancel();
        // Asked before the job below ends the adapter: one still running would report that kill's exit
        // code (1) as its own.
        #[cfg(windows)]
        let adapter_ended = self.adapter_process.lock().as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(Some(_))));
        // The inspector holds a clone of the link, so both go.
        self.jvm_inspector.lock().take();
        self.kotlin.clear();
        self.jdwp_link.lock().take();
        #[cfg(unix)]
        if self.request == "launch" {
            for group in launch_groups(self) {
                ide_core::process::kill_tree_of(group as u32);
            }
        }
        // The job first: it ends the adapter and everything it started (the program
        // java-debug launched is its child), members included that the stop's captured
        // tree never saw. An empty job is unaffected, and whatever survives this session
        // dies when the handle closes (`KILL_ON_JOB_CLOSE`).
        #[cfg(windows)]
        if let Some(job) = self.job.lock().as_ref() {
            job.terminate();
        }
        #[cfg(windows)]
        if let Some(tree) = self.stop_tree.lock().as_ref() {
            tree.terminate();
        }
        if let Some(mut c) = self.adapter_process.lock().take() {
            if self.adapter == "rdbg"
                && let Some(pid) = c.id()
            {
                ide_core::process::kill_tree_of(pid);
            }
            let _ = c.start_kill();
            #[cfg(windows)]
            if adapter_ended {
                *self.ended_adapter.lock() = Some(c);
            }
        }
        for mut c in std::mem::take(&mut *self.debuggees.lock()) {
            let _ = c.start_kill();
        }
        if let Some(mut program) = self.program.lock().take() {
            program.kill();
        }
        self.temp_files.lock().clear();
    }
}

/// The ids of the breakpoints in a `set…Breakpoints` response, each with the index and name it was sent for.
fn returned_ids<'a>(body: &Value, sent: impl Iterator<Item = (usize, &'a String)>) -> Vec<(i64, usize, String)> {
    let returned = body.get("breakpoints").and_then(Value::as_array).into_iter().flatten();
    returned.zip(sent).filter_map(|(r, (i, name))| Some((r.get("id")?.as_i64()?, i, name.clone()))).collect()
}

/// States for a list whose enabled entries (`sent`, by index) went out in order.
fn align_states(all: impl Iterator<Item = bool>, sent: &[usize], body: &Value) -> Vec<BreakpointState> {
    let returned = body.get("breakpoints").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut states: Vec<BreakpointState> = all
        .map(|e| BreakpointState { line: 0, verified: false, message: (!e).then(|| "Disabled".to_owned()) })
        .collect();
    for (k, &i) in sent.iter().enumerate() {
        if let Some(r) = returned.get(k) {
            states[i] = state_from(r, 0);
        }
    }
    states
}

pub(crate) fn state_from(r: &Value, fallback_line: u32) -> BreakpointState {
    BreakpointState {
        line: r.get("line").and_then(Value::as_u64).map(|l| (l as u32).saturating_sub(1)).unwrap_or(fallback_line),
        verified: r.get("verified").and_then(Value::as_bool).unwrap_or(false),
        message: r.get("message").and_then(Value::as_str).map(str::to_owned),
    }
}
