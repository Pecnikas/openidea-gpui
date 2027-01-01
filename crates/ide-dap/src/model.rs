//! Breakpoints, frames, variables and sessions, as the UI sees them.

use crate::jvm::exception_classes::ExceptionClassSupport;
use ide_core::DebugSessionId;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;

/// The adapter name of a notebook kernel's own debugger (see [`DebugManager::start_over`]).
pub const NOTEBOOK_ADAPTER: &str = "jupyter-kernel";

/// How a notebook cell's breakpoints are keyed: `vscode-notebook-cell:<notebook>#<cell>`.
pub const NOTEBOOK_CELL_SCHEME: &str = "vscode-notebook-cell:";

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LaunchConfig {
    pub name: String,
    /// DAP adapter name from `languages/*.toml` (or a built-in: codelldb, debugpy, js-debug, delve, netcoredbg).
    pub adapter: String,
    /// `launch` or `attach`.
    pub request: String,
    pub program: Option<String>,
    pub args: Vec<String>,
    pub cwd: Option<ide_core::IpcPath>,
    pub env: BTreeMap<String, String>,
    /// Adapter specific extra arguments as JSON text, merged into the launch request.
    /// A `"cargo": {"args": [...], "filter": {"name", "kind"}}` entry builds with cargo
    /// and launches the produced executable, with `"nextestList": [...]` (the arguments of a
    /// `cargo nextest list`) the test binary and the tests that it selects; `"debugServer": <port>` connects to an
    /// adapter already listening on that local port (e.g. java-debug inside jdtls)
    /// instead of starting one, `"debugServer": "host:port"` to one on another machine
    /// (`dlv --headless`, `debugpy --listen`).
    pub extra_json: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Breakpoint {
    pub line: u32,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    /// Logpoint message; when set the breakpoint logs instead of suspending.
    pub log_message: Option<String>,
    pub enabled: bool,
}

/// A method breakpoint (DAP function breakpoint). `name` uses the adapter's syntax:
/// `pkg.Class#method` for java-debug, `pkg.Func` / `pkg.(*T).Method` for Delve, a plain
/// function name for debugpy and LLDB.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FunctionBreakpoint {
    pub name: String,
    /// The source file it was set in (`None`: added by name).
    pub path: Option<String>,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    pub enabled: bool,
}

/// A field watchpoint (DAP data breakpoint) on a `dataId` from [`DebugManager::data_breakpoint_info`]
/// (java-debug ids, `Class#field`, stay valid across sessions).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DataBreakpoint {
    pub data_id: String,
    /// The source file it was set in (`None`: added from a value in the debugger).
    pub path: Option<String>,
    /// `read`, `write` or `readWrite` (adapter default when unset).
    pub access_type: Option<String>,
    pub condition: Option<String>,
    pub hit_condition: Option<String>,
    pub enabled: bool,
    /// The adapter whose session made the id; only its sessions (or another JVM adapter's) get it. `None`: every
    /// session.
    #[serde(default)]
    pub adapter: Option<String>,
}

impl DataBreakpoint {
    /// Whether a session of `adapter` takes it.
    pub fn is_for(&self, adapter: &str) -> bool {
        const JVM: [&str; 3] = ["java-debug", "kotlin-debug-adapter", "java-analyzer"];
        self.adapter.as_deref().is_none_or(|a| a == adapter || JVM.contains(&a) && JVM.contains(&adapter))
    }
}

/// Answer of `dataBreakpointInfo`: `data_id` is `None` when the value cannot be watched.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DataBreakpointInfo {
    pub data_id: Option<String>,
    pub description: String,
    pub access_types: Vec<String>,
}

/// A call on the current line that Smart Step Into can enter (`stepInTargets`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StepInTarget {
    pub id: i64,
    pub label: String,
    /// 0-based, when the adapter reports where the call is.
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub end_column: Option<u32>,
}

/// What a session's adapter supports, for enabling actions.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DebugCapabilities {
    pub restart_frame: bool,
    pub step_in_targets: bool,
    pub function_breakpoints: bool,
    pub data_breakpoints: bool,
    /// `setVariable` or `setExpression`.
    pub set_value: bool,
    pub conditional_breakpoints: bool,
    pub hit_conditional_breakpoints: bool,
    pub log_points: bool,
    /// HotSwap ("Reload Changed Classes"): java-debug's `redefineClasses` request.
    pub hot_code_replace: bool,
    /// The session debugs a JVM, so it has a Memory view; [`DebugManager::jvm_memory_classes`]
    /// says why when it has no data (platform, remote JVM, ...).
    pub jvm_memory: bool,
    /// The session has a JVM inspector: instances, fields and referrers while suspended. Can
    /// change during the session ([`ide_core::event::DebugEvent::Capabilities`]).
    pub jvm_instances: bool,
    /// The session can be asked for a heap dump ([`DebugManager::jvm_heap_dump`]).
    pub jvm_heap: bool,
    /// The session debugs a page in a browser: js-debug's requests for pages apply
    /// ([`DebugManager::js_set_custom_breakpoints`]).
    pub js_page: bool,
    /// The adapter evaluates expressions while the program runs, without a stack frame.
    pub live_evaluate: bool,
    /// A stream chain can be traced while the program runs it ([`DebugManager::stream_trace`]).
    /// Can change during the session, like `jvm_instances`.
    pub stream_trace: bool,
    /// The program's raw memory can be read ([`DebugManager::read_memory`]): the Memory View.
    pub read_memory: bool,
    /// The program's machine code can be disassembled ([`DebugManager::disassemble`]): the Disassembly view.
    pub disassemble: bool,
    /// Steps can move by one instruction ([`DebugManager::step_instruction`]).
    pub instruction_stepping: bool,
    /// `evaluate` takes the `clipboard` context: the whole value as Copy Value should put it.
    #[serde(default)]
    pub clipboard_context: bool,
    /// The execution point can be moved ([`DebugManager::set_next_statement`]).
    #[serde(default)]
    pub goto_targets: bool,
    /// The session shows a core dump: its program can't be resumed, stepped or changed.
    #[serde(default)]
    pub core_dump: bool,
}

/// Result of [`DebugManager::redefine_classes`].
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HotSwapResult {
    /// Fully qualified names of the classes reloaded (empty: nothing had changed).
    pub changed_classes: Vec<String>,
    pub error_message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct BreakpointState {
    pub line: u32,
    pub verified: bool,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct ThreadInfo {
    pub id: i64,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StackFrame {
    pub id: i64,
    pub name: String,
    pub path: Option<ide_core::IpcPath>,
    pub line: u32,
    pub column: u32,
    /// `subtle` frames (library/generated) are collapsed in the UI.
    pub presentation_hint: Option<String>,
    /// The frame's program counter, for [`DebugManager::disassemble`] (DAP `instructionPointerReference`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub instruction_pointer_reference: Option<String>,
    /// The adapter supplied this file through DAP `source`. Open it read-only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[specta(optional)]
    pub adapter_source: bool,
    /// Why the frame has no source to show: `file` (a core dump's program was built from a file that isn't on disk).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub missing_source: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Scope {
    pub name: String,
    pub variables_reference: i64,
    pub expensive: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub type_name: Option<String>,
    /// > 0 when expandable.
    pub variables_reference: i64,
    pub evaluate_name: Option<String>,
    /// DAP presentationHint.attributes includes readOnly.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[specta(optional)]
    pub read_only: bool,
    /// `value` is not computed yet (DAP `presentationHint.lazy`): the single variable that
    /// `variables` returns for `variables_reference` holds the value and its children.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[specta(optional)]
    pub lazy: bool,
    /// Where the value points to or is stored, for [`DebugManager::read_memory`] (DAP `memoryReference`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub memory_reference: Option<String>,
}

/// A completion the adapter offers for an expression (DAP `completions`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DebugCompletion {
    pub label: String,
    /// What to insert, when it differs from `label`.
    pub text: Option<String>,
    /// DAP item type: `method`, `field`, `variable`, `class`, `keyword`, …
    pub kind: Option<String>,
    pub detail: Option<String>,
    pub sort_text: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum StepKind {
    Over,
    Into,
    Out,
}

/// An exception breakpoint filter offered by an adapter (`exceptionBreakpointFilters`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionFilter {
    pub filter: String,
    pub label: String,
    pub description: Option<String>,
    /// Enabled unless the user chose otherwise.
    pub default: bool,
    pub supports_condition: bool,
}

/// Exception filters of one session (see [`DebugManager::exception_filters`]).
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SessionExceptionFilters {
    pub session: DebugSessionId,
    pub adapter: String,
    pub filters: Vec<ExceptionFilter>,
    /// Set when the session takes exception breakpoints on a chosen class.
    pub classes: Option<ExceptionClassSupport>,
}

/// What triggered a hot reload; `flutter debug_adapter` takes it as `reason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum HotReloadReason {
    Manual,
    Save,
}

/// A live session, as listed by [`DebugManager::sessions`].
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub id: DebugSessionId,
    pub name: String,
    pub adapter: String,
    /// Set for child sessions started by the adapter (`startDebugging`).
    pub parent: Option<DebugSessionId>,
}
