//! Breakpoints of every kind, and who gets them.

use super::{DebugManager, REQUEST_TIMEOUT};
use crate::jvm::exception_classes;
use crate::model::{
    Breakpoint, BreakpointState, DataBreakpoint, DataBreakpointInfo, FunctionBreakpoint, SessionExceptionFilters,
};
use crate::protocol::{
    FIELDS_UNSUPPORTED, METHODS_UNSUPPORTED, enabled_filters, exception_filters_from, unsent, unverified,
};
use crate::session::Session;
use crate::{adapter, session};
use futures::future::join_all;
use ide_core::{DebugSessionId, IdeError, IdeResult};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl DebugManager {
    /// `owner`'s breakpoints are kept per file even without a session and sent when one of
    /// its sessions starts. Returns states from its first live session, or unverified states.
    pub async fn set_breakpoints(
        &self,
        owner: &str,
        path: PathBuf,
        breakpoints: Vec<Breakpoint>,
    ) -> IdeResult<Vec<BreakpointState>> {
        {
            let mut store = self.breakpoints.lock();
            let lines = &mut store.entry(owner.to_owned()).or_default().lines;
            if breakpoints.is_empty() {
                lines.remove(&path);
            } else {
                lines.insert(path.clone(), breakpoints.clone());
            }
        }
        self.send_file_breakpoints(owner, path, breakpoints).await
    }

    /// Replaces all of `owner`'s line breakpoints with `files` (the window's whole list), sending
    /// the files that changed to its sessions. A file the window no longer lists can't stay
    /// behind and be sent to every later session, whatever made the two lists diverge (#6116).
    pub async fn replace_breakpoints(&self, owner: &str, files: BTreeMap<PathBuf, Vec<Breakpoint>>) -> IdeResult<()> {
        let changed: Vec<(PathBuf, Vec<Breakpoint>)> = {
            let mut store = self.breakpoints.lock();
            let lines = &mut store.entry(owner.to_owned()).or_default().lines;
            let files: BTreeMap<_, _> = files.into_iter().filter(|(_, b)| !b.is_empty()).collect();
            let removed = lines.keys().filter(|p| !files.contains_key(*p)).map(|p| (p.clone(), Vec::new()));
            let changed = files.iter().filter(|(p, b)| lines.get(*p) != Some(b)).map(|(p, b)| (p.clone(), b.clone()));
            let changed = removed.chain(changed).collect();
            *lines = files;
            changed
        };
        // A file the adapter refuses does not keep the others from the sessions.
        let mut refused = None;
        for (path, breakpoints) in changed {
            if let Err(e) = self.send_file_breakpoints(owner, path, breakpoints).await {
                refused.get_or_insert(e);
            }
        }
        refused.map_or(Ok(()), Err)
    }

    /// Drops `owner`'s breakpoints (its window closed).
    pub fn forget_breakpoints(&self, owner: &str) {
        self.breakpoints.lock().remove(owner);
        self.exception_classes.lock().remove(owner);
    }

    async fn send_file_breakpoints(
        &self,
        owner: &str,
        path: PathBuf,
        breakpoints: Vec<Breakpoint>,
    ) -> IdeResult<Vec<BreakpointState>> {
        let mut result: Option<Vec<BreakpointState>> = None;
        let mut refused = None;
        for s in self.configured_sessions(owner).into_iter().filter(|s| s.takes(&path)) {
            s.jvm_controls.retain(&path, &breakpoints);
            match s.send_breakpoints(&path, &breakpoints, None).await {
                Ok(states) => {
                    result.get_or_insert(states);
                }
                Err(e) => {
                    tracing::debug!("setBreakpoints on session {} failed: {e}", s.id.0);
                    refused.get_or_insert(e);
                }
            }
        }
        let states = result.unwrap_or_else(|| unsent(&breakpoints));
        self.states.lock().insert(path, states.clone());
        // Still update every session, but a waiting client must hear about a rejected request.
        if let Some(e) = refused {
            return Err(e.into());
        }
        Ok(states)
    }

    /// Last known verification states of a file's breakpoints (after `BreakpointsChanged`).
    pub fn breakpoint_states(&self, path: &Path) -> Vec<BreakpointState> {
        self.states.lock().get(path).cloned().unwrap_or_default()
    }

    pub(crate) fn update_breakpoint_state(&self, path: &Path, index: usize, bp: &Value) -> bool {
        let mut states = self.states.lock();
        let Some(slot) = states.get_mut(path).and_then(|v| v.get_mut(index)) else { return false };
        let next = session::state_from(bp, slot.line);
        let kept = slot.message.clone().filter(|m| !(next.verified && m == session::UNBOUND_NATIVE));
        let next = BreakpointState { message: next.message.or(kept), ..next };
        let changed = *slot != next;
        *slot = next;
        changed
    }

    pub(crate) async fn send_exception_breakpoints(&self, s: &Arc<Session>) -> IdeResult<()> {
        let filters = exception_filters_from(&s.caps.lock());
        let enabled = enabled_filters(&filters, &self.exception_choices.lock(), &s.adapter);
        let mut arguments = json!({ "filters": enabled });
        self.add_exception_options(s, &enabled, &mut arguments);
        s.conn.request_timeout("setExceptionBreakpoints", arguments, REQUEST_TIMEOUT).await?;
        Ok(())
    }

    /// Exception filters offered by the adapter of each live session of `owner` (all when `None`).
    pub fn exception_filters(&self, owner: Option<&str>) -> Vec<SessionExceptionFilters> {
        self.live_sessions()
            .iter()
            .filter(|s| owner.is_none_or(|o| s.owner.key == o))
            .map(|s| SessionExceptionFilters {
                session: s.id,
                adapter: s.adapter.clone(),
                filters: exception_filters_from(&s.caps.lock()),
                classes: exception_classes::support(s),
            })
            .collect()
    }

    /// Stores exception filter choices (filter id → enabled; kept without a session, applied on
    /// start) and sends them to every configured session that offers exception filters.
    pub async fn set_exception_breakpoints(&self, choices: BTreeMap<String, bool>) -> IdeResult<()> {
        *self.exception_choices.lock() = choices;
        for s in self.live_sessions() {
            // java-analyzer's go with its class breakpoints, which are resent from then on.
            let sent = if s.adapter == adapter::JAVA_ANALYZER { &s.exceptions_sent } else { &s.configured };
            if !sent.load(Ordering::Acquire) || s.conn.is_closed() {
                continue;
            }
            if exception_filters_from(&s.caps.lock()).is_empty() {
                continue;
            }
            let _turn = s.exception_turn.lock().await;
            if let Err(e) = self.send_exception_breakpoints(&s).await {
                tracing::debug!("setExceptionBreakpoints on session {} failed: {e}", s.id.0);
            }
            self.arm_exception_classes(&s, false).await;
        }
        Ok(())
    }

    /// Sends empty breakpoint lists (line, function, data) to `session` until its next
    /// stop, when the stored ones are restored. `except` is left to the caller.
    pub(super) async fn suspend_breakpoints(&self, session: &Arc<Session>, except: Option<&Path>) -> IdeResult<()> {
        // While paused the adapter holds the stored lists: only files with something enabled change.
        let files: Vec<PathBuf> = self
            .breakpoints
            .lock()
            .get(&session.owner.key)
            .map(|b| {
                b.lines
                    .iter()
                    .filter(|(path, bps)| Some(path.as_path()) != except && bps.iter().any(|b| b.enabled))
                    .map(|(path, _)| path.clone())
                    .collect()
            })
            .unwrap_or_default();
        let sent = join_all(files.iter().map(|path| session.send_breakpoints(path, &[], None))).await;
        let mut failed = None;
        for (path, result) in files.into_iter().zip(sent) {
            match result {
                Ok(_) => {
                    session.pending_restore.lock().files.insert(path);
                }
                Err(e) => failed = failed.or(Some(e)),
            }
        }
        if let Some(e) = failed {
            return Err(e.into());
        }
        if !self.function_breakpoints(&session.owner.key).is_empty() && session.supports("supportsFunctionBreakpoints")
        {
            session.send_function_breakpoints(&[]).await?;
            session.pending_restore.lock().functions = true;
        }
        if !self.data_breakpoints(&session.owner.key).is_empty() && session.supports("supportsDataBreakpoints") {
            session.send_data_breakpoints(&[]).await?;
            session.pending_restore.lock().data = true;
        }
        Ok(())
    }

    /// Re-sends what [`suspend_breakpoints`](Self::suspend_breakpoints) / run to cursor replaced.
    pub(crate) async fn restore_breakpoints(&self, session: &Arc<Session>) {
        let pending = std::mem::take(&mut *session.pending_restore.lock());
        let files: Vec<(PathBuf, Vec<Breakpoint>)> = pending
            .files
            .into_iter()
            .map(|path| (path.clone(), self.stored_breakpoints(&session.owner.key, &path)))
            .collect();
        let sent = join_all(files.iter().map(|(path, bps)| session.send_breakpoints(path, bps, None))).await;
        for ((path, _), result) in files.iter().zip(sent) {
            if let Err(e) = result {
                tracing::debug!("restoring breakpoints of {} failed: {e}", path.display());
            }
        }
        if pending.functions {
            let functions = self.function_breakpoints(&session.owner.key);
            if let Err(e) = session.send_function_breakpoints(&functions).await {
                tracing::debug!("restoring function breakpoints failed: {e}");
            }
        }
        if pending.data {
            let data = self.data_breakpoints(&session.owner.key);
            if let Err(e) = session.send_data_breakpoints(&data).await {
                tracing::debug!("restoring data breakpoints failed: {e}");
            }
        }
    }

    /// Stores `owner`'s method breakpoints (kept without a session, sent on start) and sends them
    /// to each of its configured sessions whose adapter supports them. States from the first one.
    pub async fn set_function_breakpoints(
        &self,
        owner: &str,
        list: Vec<FunctionBreakpoint>,
    ) -> IdeResult<Vec<BreakpointState>> {
        self.breakpoints.lock().entry(owner.to_owned()).or_default().functions = list.clone();
        let mut result = None;
        let (sessions, unsupported) = self.stopping_sessions(owner, "supportsFunctionBreakpoints");
        for s in sessions {
            match s.send_function_breakpoints(&list).await {
                Ok(states) => {
                    result.get_or_insert(states);
                }
                Err(e) => tracing::debug!("setFunctionBreakpoints on session {} failed: {e}", s.id.0),
            }
        }
        let reason = unsupported.then_some(METHODS_UNSUPPORTED);
        Ok(result.unwrap_or_else(|| unverified(list.iter().map(|b| b.enabled), reason)))
    }

    /// Stores `owner`'s field watchpoints and sends them to each of its configured sessions that
    /// supports them.
    pub async fn set_data_breakpoints(
        &self,
        owner: &str,
        list: Vec<DataBreakpoint>,
    ) -> IdeResult<Vec<BreakpointState>> {
        self.breakpoints.lock().entry(owner.to_owned()).or_default().data = list.clone();
        // Each entry's state comes from the first session it was sent to.
        let mut result: Vec<Option<BreakpointState>> = vec![None; list.len()];
        let (sessions, unsupported) = self.stopping_sessions(owner, "supportsDataBreakpoints");
        for s in sessions {
            match s.send_data_breakpoints(&list).await {
                Ok(states) => {
                    for ((state, b), got) in result.iter_mut().zip(&list).zip(states) {
                        if state.is_none() && b.is_for(&s.adapter) {
                            *state = Some(got);
                        }
                    }
                }
                Err(e) => tracing::debug!("setDataBreakpoints on session {} failed: {e}", s.id.0),
            }
        }
        let fallback = unverified(list.iter().map(|b| b.enabled), unsupported.then_some(FIELDS_UNSUPPORTED));
        Ok(result.into_iter().zip(fallback).map(|(state, none)| state.unwrap_or(none)).collect())
    }

    /// Whether (and how) `name` in the variables container `container` can be watched.
    pub async fn data_breakpoint_info(
        &self,
        s: DebugSessionId,
        container: i64,
        name: String,
        frame_id: Option<i64>,
    ) -> IdeResult<DataBreakpointInfo> {
        let session = self.session(s)?;
        if !session.supports("supportsDataBreakpoints") {
            return Err(IdeError::unavailable(format!(
                "debug adapter `{}` does not support field watchpoints",
                session.adapter
            )));
        }
        let mut args = json!({ "name": name });
        if container > 0 {
            args["variablesReference"] = container.into();
        }
        if let Some(f) = frame_id {
            args["frameId"] = f.into();
        }
        let body = session.conn.request_timeout("dataBreakpointInfo", args, REQUEST_TIMEOUT).await?;
        Ok(DataBreakpointInfo {
            data_id: body.get("dataId").and_then(Value::as_str).map(str::to_owned),
            description: body.get("description").and_then(Value::as_str).unwrap_or_default().to_owned(),
            access_types: body
                .get("accessTypes")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default(),
        })
    }
}
