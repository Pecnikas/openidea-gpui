//! Threads, frames, variables, evaluation and memory.

use super::{DebugManager, REQUEST_TIMEOUT};
use crate::adapter;
use crate::jvm::{coroutines, java_evaluate, kotlin, kotlin_frames, kotlin_lsp};
use crate::manager::start::resolve_lazy;
use crate::model::{DebugCompletion, Scope, StackFrame, ThreadInfo, Variable};
use crate::protocol::{
    annotate_core_dump_frames, evaluate_args, evaluate_request, evaluated_variable, frame_from, memory_reference,
    resolve_in, rust_evaluate_error, session_variables,
};
use crate::session::connection::DapError;
use crate::session::disassembly::{Instruction, MAX_INSTRUCTIONS};
use crate::session::memory::{MAX_READ, MemoryBlock};
use crate::session::{Session, disassembly, memory};
use futures::future::join_all;
use ide_core::{DebugSessionId, IdeError, IdeResult};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

/// How long Godot may refuse the variables of a frame before its refusal is taken as the answer.
pub(crate) const GODOT_FRAME_TIMEOUT: Duration = Duration::from_secs(2);

const GODOT_FRAME_POLL: Duration = Duration::from_millis(50);

/// `variables` as the adapter answers it. Godot answers `scopes` at once but refuses their variables until the game
/// has sent the frame to the editor, a moment later, and says nothing when it has.
pub(crate) async fn request_variables(session: &Session, reference: i64) -> Result<Value, DapError> {
    let deadline = tokio::time::Instant::now() + GODOT_FRAME_TIMEOUT;
    loop {
        let args = json!({ "variablesReference": reference });
        let answer = session.conn.request_timeout("variables", args, REQUEST_TIMEOUT).await;
        let refused = session.adapter == "godot" && matches!(answer, Err(DapError::Failed { .. }));
        if !refused || tokio::time::Instant::now() >= deadline {
            return answer;
        }
        tokio::time::sleep(GODOT_FRAME_POLL).await;
    }
}

impl DebugManager {
    /// Changes a variable's value: `setVariable` in its container, or `setExpression`
    /// on its evaluate name when the adapter only supports that. Returns the new value.
    pub async fn set_variable(
        &self,
        s: DebugSessionId,
        container: i64,
        name: String,
        evaluate_name: Option<String>,
        frame_id: Option<i64>,
        value: String,
    ) -> IdeResult<Variable> {
        let session = self.session(s)?;
        let body = if container > 0 && session.supports("supportsSetVariable") {
            session
                .conn
                .request_timeout(
                    "setVariable",
                    json!({ "variablesReference": container, "name": name, "value": value }),
                    REQUEST_TIMEOUT,
                )
                .await?
        } else if let (Some(expr), true) = (evaluate_name.as_ref(), session.supports("supportsSetExpression")) {
            let mut args = json!({ "expression": expr, "value": value });
            if let Some(f) = frame_id {
                args["frameId"] = f.into();
            }
            session.conn.request_timeout("setExpression", args, REQUEST_TIMEOUT).await?
        } else {
            return Err(IdeError::unavailable(format!("debug adapter `{}` cannot change values", session.adapter)));
        };
        Ok(Variable {
            name: name.clone(),
            value: body.get("value").and_then(Value::as_str).unwrap_or(&value).to_owned(),
            type_name: body.get("type").and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned),
            variables_reference: body.get("variablesReference").and_then(Value::as_i64).unwrap_or(0),
            evaluate_name: evaluate_name.or(Some(name)),
            lazy: false,
            read_only: false,
            memory_reference: memory_reference(&body),
        })
    }

    pub async fn threads(&self, s: DebugSessionId) -> IdeResult<Vec<ThreadInfo>> {
        let session = self.session(s)?;
        // Before sending: a stop that overtakes the reply must not take the reply's ids as its own.
        let stop = session.suspended.ticket();
        let body = session.conn.request_timeout("threads", Value::Null, REQUEST_TIMEOUT).await?;
        let threads: Vec<ThreadInfo> = body
            .get("threads")
            .and_then(Value::as_array)
            .map(|t| {
                t.iter()
                    .map(|t| ThreadInfo {
                        id: t.get("id").and_then(Value::as_i64).unwrap_or_default(),
                        name: t.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(quirks) = session.kotlin_lsp_quirks() {
            quirks.saw_threads(stop, threads.iter().map(|t| t.id));
        }
        Ok(threads)
    }

    pub async fn stack_trace(&self, s: DebugSessionId, thread_id: i64) -> IdeResult<Vec<StackFrame>> {
        self.stack_trace_levels(s, thread_id, None).await
    }

    /// [`Self::stack_trace`] with at most `levels` frames from the top (all of them, up to a limit, for `None`).
    pub async fn stack_trace_levels(
        &self,
        s: DebugSessionId,
        thread_id: i64,
        levels: Option<u64>,
    ) -> IdeResult<Vec<StackFrame>> {
        const MAX_FRAMES: u64 = 400;
        let most = levels.unwrap_or(MAX_FRAMES).clamp(1, MAX_FRAMES);
        let session = self.session(s)?;
        session.check_thread(thread_id)?;
        let stop = session.suspended.thread_ticket(thread_id);
        let request = |start: u64, levels: u64| {
            session.conn.request_timeout(
                "stackTrace",
                json!({ "threadId": thread_id, "startFrame": start, "levels": levels }),
                REQUEST_TIMEOUT,
            )
        };
        let frames_of = |mut body: Value| match body.get_mut("stackFrames").map(Value::take) {
            Some(Value::Array(frames)) => frames,
            _ => Vec::new(),
        };
        let raw = match request(0, most).await {
            Ok(body) => frames_of(body),
            // java-debug fails the whole request when one frame's source lookup throws (on Windows,
            // a CGLIB proxy's `<generated>` source against `sourcePaths`): the frames come one at a
            // time instead, without the ones it cannot describe.
            // ponytail: one request per frame; page around the failing ones if deep stacks get slow.
            Err(first @ DapError::Failed { .. }) => {
                let Ok(top) = request(0, 1).await else { return Err(first.into()) };
                let total = top.get("totalFrames").and_then(Value::as_u64).unwrap_or(most).min(most);
                let mut raw = frames_of(top);
                for start in 1..total {
                    if let Ok(body) = request(start, 1).await {
                        raw.extend(frames_of(body));
                    }
                }
                raw
            }
            Err(e) => return Err(e.into()),
        };
        let kotlin_lsp = session.kotlin_lsp_quirks().is_some();
        let frame = |f: &Value| {
            let mut frame = frame_from(f);
            if let Some(client) = frame.path.as_deref().and_then(|p| session.client_path(&p.to_string_lossy())) {
                frame.path = Some(client.into());
            }
            if kotlin_lsp {
                frame.name = kotlin_lsp::frame_name(&frame.name).to_owned();
            }
            frame
        };
        let mut frames: Vec<StackFrame> = raw.iter().map(frame).collect();
        if let Some(top) = frames.first_mut() {
            session.frame_sources.resolve(&session, thread_id, stop, top, &raw[0]["source"]).await;
        }
        if session.adapter == adapter::JAVA_ANALYZER
            && let Some(stop) = stop
        {
            session.java_evaluate_frames.lock().stack(&session, thread_id, stop, frames.iter().map(|f| f.id));
        }
        session.kotlin.listed(thread_id, frames.iter().map(|f| f.id));
        let resume = session
            .jdwp_link
            .lock()
            .is_some()
            .then(|| coroutines::resume_index(&session.adapter, &raw, &frames))
            .flatten();
        if let Some(at) = resume {
            let name = if kotlin_lsp {
                let threads = self.threads(s).await.unwrap_or_default();
                threads.into_iter().find(|t| t.id == thread_id).map(|t| t.name).unwrap_or_default()
            } else {
                String::new()
            };
            if let Some(stack) = coroutines::async_stack(&session, thread_id, &name).await {
                coroutines::stitch(&mut frames, &stack, &session.spec.cwd, at);
            }
        }
        if session.core_dump {
            frames = tokio::task::spawn_blocking(move || {
                annotate_core_dump_frames(&mut frames);
                frames
            })
            .await
            .map_err(|e| IdeError::internal(e.to_string()))?;
        }
        Ok(frames)
    }

    pub async fn scopes(&self, s: DebugSessionId, frame_id: i64) -> IdeResult<Vec<Scope>> {
        let session = self.session(s)?;
        let body = session.conn.request_timeout("scopes", json!({ "frameId": frame_id }), REQUEST_TIMEOUT).await?;
        session.kotlin.scopes_listed(frame_id, kotlin_frames::scope_references(&body));
        Ok(body
            .get("scopes")
            .and_then(Value::as_array)
            .map(|sc| {
                sc.iter()
                    .map(|sc| Scope {
                        name: sc.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        variables_reference: sc.get("variablesReference").and_then(Value::as_i64).unwrap_or(0),
                        expensive: sc.get("expensive").and_then(Value::as_bool).unwrap_or(false),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    pub async fn variables(&self, s: DebugSessionId, reference: i64) -> IdeResult<Vec<Variable>> {
        let session = self.session(s)?;
        let vars = session_variables(&session, reference).await?;
        let vars = kotlin_frames::variables(&session, reference, vars).await;
        if !session.spec.resolve_lazy_variables {
            return Ok(vars);
        }
        Ok(join_all(vars.into_iter().map(|v| resolve_lazy(&session, v))).await)
    }

    /// Computes a lazy variable's value (DAP `presentationHint.lazy`); any other variable, or one
    /// whose value the adapter does not give as a single variable, comes back unchanged.
    pub async fn resolve_variable(&self, s: DebugSessionId, variable: Variable) -> IdeResult<Variable> {
        resolve_in(&*self.session(s)?, variable).await
    }

    /// Evaluates in the `repl` context.
    pub async fn evaluate(&self, s: DebugSessionId, frame_id: Option<i64>, expression: String) -> IdeResult<Variable> {
        self.evaluate_in(s, frame_id, expression, None).await
    }

    /// Evaluates with an explicit DAP context: `repl` (default), `watch`, `hover`, `clipboard`.
    pub async fn evaluate_in(
        &self,
        s: DebugSessionId,
        frame_id: Option<i64>,
        expression: String,
        context: Option<String>,
    ) -> IdeResult<Variable> {
        let session = self.session(s)?;
        let mut context = context.unwrap_or_else(|| "repl".into());
        if context == "hover" && !session.supports("supportsEvaluateForHovers") {
            context = "watch".into();
        }
        if session.adapter == adapter::JAVA_ANALYZER
            && context == "repl"
            && session.supports("supportsSetVariable")
            && let Some(frame) = frame_id
        {
            let origin = session.java_evaluate_frames.lock().get(frame);
            let input = expression.clone();
            let statements = tokio::task::spawn_blocking(move || java_evaluate::statements(&input))
                .await
                .map_err(|e| IdeError::internal(e.to_string()))?;
            if let Some(statements) = statements {
                let origin = origin.ok_or_else(java_evaluate::stale_frame)?;
                let mut result = None;
                for statement in statements {
                    let evaluated = if let Err(error) = origin.check(&session, false) {
                        Err(error)
                    } else {
                        match statement {
                            java_evaluate::Statement::Evaluate(expr) => {
                                evaluate_request(&session, Some(frame), &expr, "repl").await
                            }
                            java_evaluate::Statement::Assign { expression, target, value } => {
                                self.java_assign(&session, frame, origin, &expression, target, &value).await
                            }
                        }
                    };
                    if evaluated.is_err() {
                        session.emit(ide_core::event::DebugEvent::Invalidated { areas: vec!["variables".into()] });
                    }
                    result = Some(evaluated?);
                }
                if let Some(mut result) = result {
                    session.emit(ide_core::event::DebugEvent::Invalidated { areas: vec!["variables".into()] });
                    result.name = expression;
                    result.evaluate_name = None;
                    return Ok(result);
                }
            }
        }
        let args = evaluate_args(frame_id, &expression, &context);
        let body = match session.conn.request_timeout("evaluate", args, REQUEST_TIMEOUT).await {
            Ok(body) => body,
            Err(e) => {
                return match kotlin_frames::evaluate(&session, frame_id, &expression).await {
                    Some(read) => read.map_err(IdeError::invalid),
                    None => Err(rust_evaluate_error(&session, &expression, e.into())),
                };
            }
        };
        // fwcd 0.4.4 reports unsupported expressions as a successful, untyped "unknown".
        // Only try a read-only JDWP frame inspection, never execute the expression again.
        if session.adapter == kotlin::ADAPTER
            && body == json!({"result": "unknown", "variablesReference": 0})
            && let Some(Ok(read)) = kotlin_frames::evaluate(&session, frame_id, &expression).await
        {
            return Ok(read);
        }
        let result = evaluated_variable(&expression, &body);
        if !session.spec.resolve_lazy_variables {
            return Ok(result);
        }
        Ok(resolve_lazy(&session, result).await)
    }

    async fn java_assign(
        &self,
        session: &Arc<Session>,
        frame_id: i64,
        origin: java_evaluate::Frame,
        expression: &str,
        target: java_evaluate::Target,
        value: &str,
    ) -> IdeResult<Variable> {
        use java_evaluate::Target;

        let (container, name, frame_local) = match target {
            Target::Local(name) => {
                let mut reference = None;
                let mut this = None;
                // java-analyzer returns locals first, then static fields. Only the locals
                // reference carries its frame into setVariable's RHS evaluator.
                for (index, scope) in self.scopes(session.id, frame_id).await?.into_iter().enumerate() {
                    origin.check(session, false)?;
                    let variables = self.variables(session.id, scope.variables_reference).await?;
                    if variables.iter().any(|v| v.name == name) {
                        reference = Some((scope.variables_reference, index == 0));
                        break;
                    }
                    this = this.or_else(|| variables.iter().find(|v| v.name == "this").map(|v| v.variables_reference));
                }
                origin.check(session, false)?;
                if reference.is_none()
                    && let Some(this) = this
                    && self.variables(session.id, this).await?.iter().any(|v| v.name == name)
                {
                    reference = Some((this, false));
                }
                let (reference, local) = reference.ok_or_else(|| {
                    IdeError::unavailable(format!("Cannot find writable variable `{name}` in this frame"))
                })?;
                (reference, name, local)
            }
            Target::Field { container, name } => {
                origin.check(session, true)?;
                let variable = evaluate_request(session, Some(frame_id), &container, "repl").await?;
                if variable.variables_reference == 0 {
                    return Err(IdeError::unavailable(format!("`{container}` is not a writable object")));
                }
                (variable.variables_reference, name, false)
            }
            Target::Element { container, index } => {
                origin.check(session, true)?;
                let variable = evaluate_request(session, Some(frame_id), &container, "repl").await?;
                if variable.variables_reference == 0 {
                    return Err(IdeError::unavailable(format!("`{container}` is not a writable array")));
                }
                let index = if index.parse::<usize>().is_ok() {
                    index
                } else {
                    origin.check(session, true)?;
                    evaluate_request(session, Some(frame_id), &index, "repl").await?.value
                };
                (variable.variables_reference, index, false)
            }
        };
        origin.check(session, !frame_local)?;
        let mut result = self.set_variable(session.id, container, name, None, Some(frame_id), value.to_owned()).await?;
        result.name = expression.to_owned();
        result.evaluate_name = None;
        Ok(result)
    }

    /// Completions for `text` at `line` / `column` (0-based, UTF-16) in the frame's scope; none
    /// when the adapter doesn't offer them.
    pub async fn completions(
        &self,
        s: DebugSessionId,
        frame_id: Option<i64>,
        text: String,
        line: u32,
        column: u32,
    ) -> IdeResult<Vec<DebugCompletion>> {
        let session = self.session(s)?;
        if !session.supports("supportsCompletionsRequest") {
            return Ok(Vec::new());
        }
        let mut args = json!({ "text": text, "line": line + 1, "column": column + 1 });
        if let Some(f) = frame_id {
            args["frameId"] = f.into();
        }
        let body = session.conn.request_timeout("completions", args, REQUEST_TIMEOUT).await?;
        let text =
            |v: &Value, key: &str| v.get(key).and_then(Value::as_str).filter(|t| !t.is_empty()).map(str::to_owned);
        Ok(body
            .get("targets")
            .and_then(Value::as_array)
            .map(|targets| {
                targets
                    .iter()
                    .filter_map(|t| {
                        Some(DebugCompletion {
                            label: text(t, "label")?,
                            text: text(t, "text"),
                            kind: text(t, "type"),
                            detail: text(t, "detail"),
                            sort_text: text(t, "sortText"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// `count` bytes (at most [`MAX_READ`]) from `offset` bytes after `memory_reference`, which
    /// comes from a variable, an evaluation result or an earlier read's address.
    pub async fn read_memory(
        &self,
        s: DebugSessionId,
        memory_reference: String,
        offset: i64,
        count: u32,
    ) -> IdeResult<MemoryBlock> {
        let session = self.session(s)?;
        if !session.supports("supportsReadMemoryRequest") {
            return Err(IdeError::unavailable(format!("debug adapter `{}` cannot read memory", session.adapter)));
        }
        let count = count.min(MAX_READ);
        let body = session
            .conn
            .request_timeout(
                "readMemory",
                json!({ "memoryReference": memory_reference, "offset": offset, "count": count }),
                REQUEST_TIMEOUT,
            )
            .await?;
        memory::memory_block(&body, count)
    }

    /// `count` instructions (at most [`MAX_INSTRUCTIONS`]) from `before` instructions ahead of
    /// `memory_reference` (a frame's instruction pointer or an instruction's address). Adapters that
    /// cannot disassemble backwards start at the reference instead.
    pub async fn disassemble(
        &self,
        s: DebugSessionId,
        memory_reference: String,
        before: u32,
        count: u32,
    ) -> IdeResult<Vec<Instruction>> {
        let session = self.session(s)?;
        if !session.supports("supportsDisassembleRequest") {
            return Err(IdeError::unavailable(format!("debug adapter `{}` cannot disassemble", session.adapter)));
        }
        let count = count.clamp(1, MAX_INSTRUCTIONS);
        let before = before.min(count - 1);
        let request = |offset: i64, count: u32| {
            session.conn.request_timeout(
                "disassemble",
                json!({
                    "memoryReference": memory_reference,
                    "offset": 0,
                    "instructionOffset": offset,
                    "instructionCount": count,
                    "resolveSymbols": true,
                }),
                REQUEST_TIMEOUT,
            )
        };
        if before > 0 {
            // GDB (up to 17 at least) answers a negative instruction offset with the instructions after
            // the reference, or fails: only an answer with the reference in its place is used.
            if let Ok(body) = request(-i64::from(before), count).await {
                let instructions = disassembly::instructions(&body);
                if disassembly::at_index(&instructions, &memory_reference, before as usize) {
                    return Ok(instructions.into_iter().flatten().collect());
                }
            }
        }
        let body = request(0, count - before).await?;
        Ok(disassembly::instructions(&body).into_iter().flatten().collect())
    }
}
