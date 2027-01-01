//! Reading what an adapter sends into the types of this crate.

use crate::adapter;
use crate::adapter::{js_debug, rust_syntax};
use crate::jvm::jvm_memory::JVM_MEMORY_ADAPTERS;
use crate::jvm::stream_trace;
use crate::manager::REQUEST_TIMEOUT;
use crate::manager::inspect::request_variables;
use crate::model::{
    Breakpoint, BreakpointState, DebugCapabilities, ExceptionFilter, HotSwapResult, StackFrame, StepInTarget, Variable,
};
use crate::session::Session;
use crate::session::connection::DapError;
use ide_core::{IdeError, IdeResult};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

/// Adapters that implement java-debug's hot code replace protocol.
pub const HOT_CODE_REPLACE_ADAPTERS: &[&str] = &["java-debug"];

/// java-debug's `HotCodeReplaceEvent.changeType` (an enum name, or its numeric code).
pub(crate) fn hot_code_replace_type(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => match n.as_i64() {
            Some(-1) => "ERROR",
            Some(-2) => "WARNING",
            Some(1) => "STARTING",
            Some(2) => "END",
            Some(3) => "BUILD_COMPLETE",
            _ => "UNKNOWN",
        }
        .to_owned(),
        _ => "UNKNOWN".to_owned(),
    }
}

pub(crate) fn hot_swap_result(body: &Value) -> HotSwapResult {
    HotSwapResult {
        changed_classes: body
            .get("changedClasses")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|c| c.as_str().map(str::to_owned)).collect())
            .unwrap_or_default(),
        error_message: body.get("errorMessage").and_then(Value::as_str).filter(|m| !m.is_empty()).map(str::to_owned),
    }
}

/// How the adapter process ended, once it has: on Windows one that could not load prints nothing, and its exit
/// code is all that says why. A process still running is kept for the shutdown that follows.
pub(crate) async fn exit_note(session: &Session) -> Option<String> {
    let running = session.adapter_process.lock().take();
    // The closed connection may have ended the session's processes first: the adapter is then kept, ended.
    let (mut child, ended) = match running {
        Some(child) => (child, false),
        None => (session.ended_adapter.lock().take()?, true),
    };
    match tokio::time::timeout(Duration::from_millis(500), child.wait()).await {
        Ok(Ok(status)) => status.code().map(adapter::windows_exit_note),
        _ => {
            if !ended {
                *session.adapter_process.lock() = Some(child);
            }
            None
        }
    }
}

/// LLDB-based adapters, which debug native programs (and Swift on Apple platforms).
pub(crate) fn is_native(adapter: &str) -> bool {
    matches!(adapter, "lldb-dap" | "codelldb")
}

/// A source served only through the `source` request whose `path` is no file, such as
/// lldb-dap's ``/usr/lib/swift/libswiftCore.dylib`swift_willThrow`` for a frame without
/// debug info. Opening it would show an error tab; without a path the stop selects the
/// first frame with source instead. Non-file paths (`jdt://`, `<node_internals>`) stay.
/// Rooted rather than absolute: on Windows a `/usr/…` path has a root but no drive.
pub(crate) fn is_pseudo_path(source: Option<&Value>, path: &str) -> bool {
    let reference = source.and_then(|s| s.get("sourceReference")).and_then(Value::as_i64).unwrap_or(0);
    reference > 0 && Path::new(path).has_root() && !Path::new(path).exists()
}

/// DAP stack frame → [`StackFrame`] (1-based → 0-based).
pub(crate) fn frame_from(f: &Value) -> StackFrame {
    let source = f.get("source");
    let source_hint = source.and_then(|s| s.get("presentationHint")).and_then(Value::as_str);
    let hint = f
        .get("presentationHint")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| (source_hint == Some("deemphasize")).then(|| "subtle".to_owned()));
    StackFrame {
        id: f.get("id").and_then(Value::as_i64).unwrap_or_default(),
        name: f.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
        path: source
            .and_then(|s| s.get("path"))
            .and_then(Value::as_str)
            .filter(|p| !is_pseudo_path(source, p))
            .map(Into::into),
        line: (f.get("line").and_then(Value::as_u64).unwrap_or(0) as u32).saturating_sub(1),
        column: (f.get("column").and_then(Value::as_u64).unwrap_or(0) as u32).saturating_sub(1),
        presentation_hint: hint,
        instruction_pointer_reference: f
            .get("instructionPointerReference")
            .and_then(Value::as_str)
            .filter(|r| !r.is_empty())
            .map(str::to_owned),
        adapter_source: false,
        missing_source: None,
    }
}

pub(crate) fn exception_filters_from(caps: &Value) -> Vec<ExceptionFilter> {
    caps.get("exceptionBreakpointFilters")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|f| {
                    let filter = f.get("filter").and_then(Value::as_str)?.to_owned();
                    Some(ExceptionFilter {
                        label: f
                            .get("label")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| filter.clone()),
                        description: f.get("description").and_then(Value::as_str).map(str::to_owned),
                        default: f.get("default").and_then(Value::as_bool).unwrap_or(false),
                        supports_condition: f.get("supportsCondition").and_then(Value::as_bool).unwrap_or(false),
                        filter,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Filter ids to enable: explicit choices win (`adapter:filter`, then the bare filter id,
/// since adapters reuse ids such as `uncaught`), otherwise the adapter's default. "Any exception" of
/// the Java Exception Breakpoints, stored as java-debug's filters, turns java-analyzer's on too.
pub(crate) fn enabled_filters(
    filters: &[ExceptionFilter],
    choices: &BTreeMap<String, bool>,
    adapter: &str,
) -> Vec<String> {
    filters
        .iter()
        .filter(|f| {
            let choice = |adapter: &str| {
                choices.get(&format!("{adapter}:{}", f.filter)).or_else(|| choices.get(&f.filter)).copied()
            };
            choice(adapter).unwrap_or(f.default)
                || (adapter == adapter::JAVA_ANALYZER && choice("java-debug") == Some(true))
        })
        .map(|f| f.filter.clone())
        .collect()
}

pub(crate) fn step_in_target_from(t: &Value) -> StepInTarget {
    let num = |k: &str| t.get(k).and_then(Value::as_u64).map(|n| (n as u32).saturating_sub(1));
    StepInTarget {
        id: t.get("id").and_then(Value::as_i64).unwrap_or_default(),
        label: t.get("label").and_then(Value::as_str).unwrap_or_default().to_owned(),
        line: num("line"),
        column: num("column"),
        end_column: num("endColumn"),
    }
}

pub(crate) fn capabilities_from(caps: &Value) -> DebugCapabilities {
    let has = |k: &str| caps.get(k).and_then(Value::as_bool).unwrap_or(false);
    DebugCapabilities {
        restart_frame: has("supportsRestartFrame"),
        step_in_targets: has("supportsStepInTargetsRequest"),
        function_breakpoints: has("supportsFunctionBreakpoints"),
        data_breakpoints: has("supportsDataBreakpoints"),
        set_value: has("supportsSetVariable") || has("supportsSetExpression"),
        conditional_breakpoints: has("supportsConditionalBreakpoints"),
        hit_conditional_breakpoints: has("supportsHitConditionalBreakpoints"),
        log_points: has("supportsLogPoints"),
        hot_code_replace: false,
        jvm_memory: false,
        jvm_instances: false,
        jvm_heap: false,
        js_page: false,
        live_evaluate: false,
        stream_trace: false,
        read_memory: has("supportsReadMemoryRequest"),
        disassemble: has("supportsDisassembleRequest"),
        instruction_stepping: has("supportsSteppingGranularity"),
        clipboard_context: has("supportsClipboardContext"),
        goto_targets: false,
        core_dump: false,
    }
}

pub(crate) fn session_capabilities(session: &Session) -> DebugCapabilities {
    let mut caps = capabilities_from(&session.caps.lock());
    caps.hot_code_replace = HOT_CODE_REPLACE_ADAPTERS.contains(&session.adapter.as_str());
    caps.jvm_memory = JVM_MEMORY_ADAPTERS.contains(&session.adapter.as_str());
    caps.jvm_instances = session.jvm_inspector.lock().is_some();
    caps.jvm_heap = JVM_MEMORY_ADAPTERS.contains(&session.adapter.as_str());
    caps.js_page = js_debug::is_page(session);
    caps.live_evaluate = session.adapter == js_debug::ADAPTER;
    caps.stream_trace = stream_trace::available(session);
    caps.goto_targets = can_set_next_statement(session);
    caps.core_dump = session.core_dump;
    caps
}

/// CodeLLDB is left out: LLDB's `JumpToLine` goes to a line of another function when the current
/// one has no code there, and the program then runs on with the wrong stack frame.
pub(crate) fn can_set_next_statement(session: &Session) -> bool {
    !session.core_dump && session.supports("supportsGotoTargetsRequest") && session.adapter != "codelldb"
}

/// A failed evaluation of Rust syntax under lldb-dap, which parsed it as C, explained.
pub(crate) fn rust_evaluate_error(session: &Session, expression: &str, error: IdeError) -> IdeError {
    if session.adapter != rust_syntax::LLDB_DAP || !rust_syntax::in_cargo_project(&session.spec.cwd) {
        return error;
    }
    match rust_syntax::rust_only(expression) {
        Some(fragment) => IdeError::invalid(rust_syntax::lldb_dap_message(expression.trim(), &fragment)),
        None => error,
    }
}

/// What only a running program has: Delve announces it before it knows it opens a core dump.
pub(crate) fn remove_live_capabilities(caps: &mut Value) {
    let Some(caps) = caps.as_object_mut() else { return };
    for key in [
        "supportsFunctionBreakpoints",
        "supportsDataBreakpoints",
        "supportsSetVariable",
        "supportsSetExpression",
        "exceptionBreakpointFilters",
    ] {
        caps.remove(key);
    }
}

/// Marks the frames whose source isn't on disk (the crashed program was often built elsewhere) and
/// those of Go's runtime that Delve doesn't mark as `subtle`: it does so for the package `runtime`
/// only, not for `internal/runtime/maps`, where a concurrent map write ends.
pub(crate) fn annotate_core_dump_frames(frames: &mut [StackFrame]) {
    let source = |f: &StackFrame| f.path.as_ref().map(|p| p.to_string_lossy().replace('\\', "/"));
    let runtime = frames.iter().find(|f| f.name.starts_with("runtime.")).and_then(source);
    let go_src = runtime.as_deref().and_then(|p| p.rsplit_once('/')?.0.strip_suffix("runtime"));
    for frame in frames {
        let Some(text) = source(frame) else { continue };
        let in_runtime = go_src
            .and_then(|src| text.strip_prefix(src))
            .is_some_and(|p| p.starts_with("runtime/") || p.starts_with("internal/runtime/"));
        if in_runtime && frame.presentation_hint.is_none() {
            frame.presentation_hint = Some("subtle".into());
        }
        if !frame.path.as_ref().is_some_and(|p| p.is_file()) {
            frame.missing_source = Some("file".into());
        }
    }
}

/// States of a file's line breakpoints that no session has been sent.
pub(crate) fn unsent(breakpoints: &[Breakpoint]) -> Vec<BreakpointState> {
    breakpoints
        .iter()
        .map(|b| BreakpointState {
            line: b.line,
            verified: false,
            message: (!b.enabled).then(|| "Disabled".to_owned()),
        })
        .collect()
}

// Literals: the UI looks them up in the text catalogs.
pub(crate) const METHODS_UNSUPPORTED: &str = "Method breakpoints are not supported by this debugger";

pub(crate) const FIELDS_UNSUPPORTED: &str = "Field watchpoints are not supported by this debugger";

/// States for breakpoints no session has verified yet; `reason`: why the enabled ones can't stop.
pub(crate) fn unverified(enabled: impl Iterator<Item = bool>, reason: Option<&str>) -> Vec<BreakpointState> {
    enabled
        .map(|e| BreakpointState {
            line: 0,
            verified: false,
            message: if e { reason.map(str::to_owned) } else { Some("Disabled".to_owned()) },
        })
        .collect()
}

/// A step request's outcome; a failed one leaves no step pending, so the next stop keeps its reason.
pub(crate) fn step_settled(session: &Session, sent: Result<Value, DapError>) -> Result<Value, DapError> {
    if sent.is_err()
        && let Some(quirks) = session.kotlin_lsp_quirks()
    {
        quirks.resume_sent();
    }
    sent
}

pub(crate) fn variable_from(v: &Value) -> Variable {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    Variable {
        name: s("name").unwrap_or_default(),
        value: s("value").unwrap_or_default(),
        type_name: s("type").filter(|t| !t.is_empty()),
        variables_reference: v.get("variablesReference").and_then(Value::as_i64).unwrap_or(0),
        evaluate_name: s("evaluateName"),
        read_only: v
            .pointer("/presentationHint/attributes")
            .and_then(Value::as_array)
            .is_some_and(|attrs| attrs.iter().any(|a| a == "readOnly")),
        lazy: v.pointer("/presentationHint/lazy").and_then(Value::as_bool).unwrap_or(false),
        memory_reference: memory_reference(v),
    }
}

/// A variable's or evaluation result's `memoryReference`.
pub(crate) fn memory_reference(v: &Value) -> Option<String> {
    v.get("memoryReference").and_then(Value::as_str).filter(|r| !r.is_empty()).map(str::to_owned)
}

pub(crate) async fn session_variables(session: &Session, reference: i64) -> IdeResult<Vec<Variable>> {
    let body = request_variables(session, reference).await?;
    Ok(body
        .get("variables")
        .and_then(Value::as_array)
        .map(|v| v.iter().map(variable_from).collect())
        .unwrap_or_default())
}

pub(crate) async fn evaluate_request(
    session: &Session,
    frame_id: Option<i64>,
    expression: &str,
    context: &str,
) -> IdeResult<Variable> {
    let args = evaluate_args(frame_id, expression, context);
    let body = session.conn.request_timeout("evaluate", args, REQUEST_TIMEOUT).await?;
    Ok(evaluated_variable(expression, &body))
}

pub(crate) fn evaluate_args(frame_id: Option<i64>, expression: &str, context: &str) -> Value {
    let mut args = json!({ "expression": expression, "context": context });
    if let Some(frame) = frame_id {
        args["frameId"] = frame.into();
    }
    args
}

pub(crate) fn evaluated_variable(expression: &str, body: &Value) -> Variable {
    Variable {
        name: expression.to_owned(),
        value: body.get("result").and_then(Value::as_str).unwrap_or_default().to_owned(),
        type_name: body.get("type").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned),
        variables_reference: body.get("variablesReference").and_then(Value::as_i64).unwrap_or(0),
        evaluate_name: Some(expression.to_owned()),
        lazy: body.pointer("/presentationHint/lazy").and_then(Value::as_bool).unwrap_or(false),
        read_only: false,
        memory_reference: memory_reference(body),
    }
}

pub(crate) async fn resolve_in(session: &Session, variable: Variable) -> IdeResult<Variable> {
    if !variable.lazy || variable.variables_reference <= 0 {
        return Ok(variable);
    }
    let mut inner = session_variables(session, variable.variables_reference).await?;
    Ok(match (inner.pop(), inner.is_empty()) {
        (Some(value), true) => Variable {
            type_name: value.type_name.or(variable.type_name),
            evaluate_name: variable.evaluate_name.or(value.evaluate_name),
            name: variable.name,
            value: value.value,
            variables_reference: value.variables_reference,
            lazy: value.lazy,
            read_only: value.read_only || variable.read_only,
            memory_reference: value.memory_reference.or(variable.memory_reference),
        },
        _ => variable,
    })
}
