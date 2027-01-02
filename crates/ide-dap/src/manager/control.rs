//! Resuming, stepping and moving the execution point.

use super::{DebugManager, REQUEST_TIMEOUT};
use crate::jvm::jvm_controls;
use crate::model::{Breakpoint, HotReloadReason, StepInTarget, StepKind};
use crate::protocol::{can_set_next_statement, step_in_target_from, step_settled};
use ide_core::{DebugSessionId, IdeError, IdeResult};
use serde_json::{Value, json};
use std::path::PathBuf;

impl DebugManager {
    pub async fn resume(&self, s: DebugSessionId, thread_id: i64) -> IdeResult<()> {
        let session = self.session(s)?;
        session.check_thread(thread_id)?;
        if let Some(quirks) = session.kotlin_lsp_quirks() {
            quirks.resume_sent();
        }
        let ticket = session.suspended.ticket();
        if jvm_controls::continue_frozen(&session, thread_id).await? {
            session.finish_resume(ticket, thread_id, false);
            return Ok(());
        }
        let body = session.conn.request_timeout("continue", json!({ "threadId": thread_id }), REQUEST_TIMEOUT).await?;
        // DAP: a response without the flag continued every thread.
        let all = body.get("allThreadsContinued").and_then(Value::as_bool).unwrap_or(true);
        session.finish_resume(ticket, thread_id, all);
        Ok(())
    }

    pub async fn pause(&self, s: DebugSessionId, thread_id: i64) -> IdeResult<()> {
        self.session(s)?.conn.request_timeout("pause", json!({ "threadId": thread_id }), REQUEST_TIMEOUT).await?;
        Ok(())
    }

    /// Types `text` into the terminal the session's program runs in (see [`ide_core::event::DebugEvent::ProgramInput`]).
    pub fn send_input(&self, s: DebugSessionId, text: &str) -> IdeResult<()> {
        let session = self.session(s)?;
        let mut program = session.program.lock();
        let program = program
            .as_mut()
            .ok_or_else(|| IdeError::invalid("The program doesn't read input from the debug console"))?;
        program.write(text).map_err(|e| IdeError::internal(format!("cannot write to the program: {e}")))
    }

    /// Flutter's DAP adapter: injects the changed sources into the running app.
    /// Not part of the DAP standard; adapters that do not know the request reject it.
    pub async fn hot_reload(&self, s: DebugSessionId, reason: HotReloadReason) -> IdeResult<()> {
        self.session(s)?.conn.request_timeout("hotReload", json!({ "reason": reason }), REQUEST_TIMEOUT).await?;
        Ok(())
    }

    /// Flutter's DAP adapter: restarts the app without preserving state.
    pub async fn hot_restart(&self, s: DebugSessionId) -> IdeResult<()> {
        self.session(s)?.conn.request_timeout("hotRestart", json!({ "reason": "manual" }), REQUEST_TIMEOUT).await?;
        Ok(())
    }

    pub async fn step(&self, s: DebugSessionId, thread_id: i64, kind: StepKind) -> IdeResult<()> {
        self.step_with(s, thread_id, kind, json!({ "threadId": thread_id })).await
    }

    /// Step Over / Into Instruction: a step by one machine instruction (DAP `granularity`).
    pub async fn step_instruction(&self, s: DebugSessionId, thread_id: i64, kind: StepKind) -> IdeResult<()> {
        let session = self.session(s)?;
        if !session.supports("supportsSteppingGranularity") {
            return Err(IdeError::unavailable(format!(
                "debug adapter `{}` cannot step by instruction",
                session.adapter
            )));
        }
        self.step_with(s, thread_id, kind, json!({ "threadId": thread_id, "granularity": "instruction" })).await
    }

    async fn step_with(&self, s: DebugSessionId, thread_id: i64, kind: StepKind, args: Value) -> IdeResult<()> {
        let command = match kind {
            StepKind::Over => "next",
            StepKind::Into => "stepIn",
            StepKind::Out => "stepOut",
        };
        let session = self.session(s)?;
        session.check_thread(thread_id)?;
        session.jvm_controls.check_step(thread_id)?;
        if let Some(quirks) = session.kotlin_lsp_quirks() {
            quirks.step_sent();
        }
        session.kotlin.step_sent(thread_id, kind, args.get("granularity").is_none());
        let ticket = session.suspended.ticket();
        let sent = session.conn.request_timeout(command, args, REQUEST_TIMEOUT).await;
        step_settled(&session, sent)?;
        // A step runs its thread; other threads stopped by their own events stay stopped.
        session.finish_resume(ticket, thread_id, false);
        Ok(())
    }

    /// Run to cursor: a temporary breakpoint at `line` (0-based) plus `continue`;
    /// the file's real breakpoints are restored on the next stop. `force` (Force Run
    /// to Cursor) also suspends every other breakpoint until then.
    pub async fn run_to(
        &self,
        s: DebugSessionId,
        thread_id: i64,
        path: PathBuf,
        line: u32,
        force: bool,
    ) -> IdeResult<()> {
        let session = self.session(s)?;
        // Before touching breakpoints: a refused `continue` would leave them replaced.
        session.check_thread(thread_id)?;
        session.jvm_controls.check_step(thread_id)?;
        if force {
            self.suspend_breakpoints(&session, Some(&path)).await?;
        }
        let stored = self.stored_breakpoints(&session.owner.key, &path);
        let sent: Vec<Breakpoint> =
            if force { stored.iter().map(|b| Breakpoint { enabled: false, ..b.clone() }).collect() } else { stored };
        session.send_breakpoints(&path, &sent, Some(line)).await?;
        session.pending_restore.lock().files.insert(path);
        self.resume(s, thread_id).await
    }

    /// Force Step Over: `next` with every breakpoint suspended until the step ends.
    pub async fn force_step_over(&self, s: DebugSessionId, thread_id: i64) -> IdeResult<()> {
        let session = self.session(s)?;
        session.check_thread(thread_id)?;
        session.jvm_controls.check_step(thread_id)?;
        self.suspend_breakpoints(&session, None).await?;
        self.step(s, thread_id, StepKind::Over).await
    }

    /// Step into a specific call of the current line (Smart Step Into).
    pub async fn step_in_target(&self, s: DebugSessionId, thread_id: i64, target_id: i64) -> IdeResult<()> {
        let session = self.session(s)?;
        session.check_thread(thread_id)?;
        session.jvm_controls.check_step(thread_id)?;
        if let Some(quirks) = session.kotlin_lsp_quirks() {
            quirks.step_sent();
        }
        let ticket = session.suspended.ticket();
        let sent = session
            .conn
            .request_timeout("stepIn", json!({ "threadId": thread_id, "targetId": target_id }), REQUEST_TIMEOUT)
            .await;
        step_settled(&session, sent)?;
        session.finish_resume(ticket, thread_id, false);
        Ok(())
    }

    /// Calls on the current line of `frame_id` that can be stepped into.
    pub async fn step_in_targets(&self, s: DebugSessionId, frame_id: i64) -> IdeResult<Vec<StepInTarget>> {
        let session = self.session(s)?;
        if !session.supports("supportsStepInTargetsRequest") {
            return Err(IdeError::unavailable(format!(
                "debug adapter `{}` does not support Smart Step Into",
                session.adapter
            )));
        }
        let body =
            session.conn.request_timeout("stepInTargets", json!({ "frameId": frame_id }), REQUEST_TIMEOUT).await?;
        Ok(body
            .get("targets")
            .and_then(Value::as_array)
            .map(|t| t.iter().map(step_in_target_from).collect())
            .unwrap_or_default())
    }

    /// Reset Frame (IDEA's Drop Frame): `restartFrame`, so execution re-enters the frame.
    pub async fn restart_frame(&self, s: DebugSessionId, frame_id: i64) -> IdeResult<()> {
        let session = self.session(s)?;
        if !session.supports("supportsRestartFrame") {
            return Err(IdeError::unavailable(format!("debug adapter `{}` cannot reset frames", session.adapter)));
        }
        session.conn.request_timeout("restartFrame", json!({ "frameId": frame_id }), REQUEST_TIMEOUT).await?;
        Ok(())
    }

    /// Set Next Statement: moves the execution point of `thread_id` to `line` (0-based) of `path`
    /// without running the code in between. The adapter reports the new place with a stop.
    pub async fn set_next_statement(
        &self,
        s: DebugSessionId,
        thread_id: i64,
        path: PathBuf,
        line: u32,
    ) -> IdeResult<()> {
        let session = self.session(s)?;
        if !can_set_next_statement(&session) {
            return Err(IdeError::unavailable(format!(
                "debug adapter `{}` cannot set the next statement",
                session.adapter
            )));
        }
        session.check_thread(thread_id)?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let source = json!({ "path": session.adapter_path(&path), "name": name });
        let body = session
            .conn
            .request_timeout("gotoTargets", json!({ "source": source, "line": line + 1 }), REQUEST_TIMEOUT)
            .await?;
        let target = body
            .pointer("/targets/0/id")
            .and_then(Value::as_i64)
            .ok_or_else(|| IdeError::not_found(format!("no statement to continue from on line {}", line + 1)))?;
        session
            .conn
            .request_timeout("goto", json!({ "threadId": thread_id, "targetId": target }), REQUEST_TIMEOUT)
            .await?;
        Ok(())
    }
}
