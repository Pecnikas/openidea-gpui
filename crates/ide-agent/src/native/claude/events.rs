//! What Claude Code prints, as ACP updates and turn ends.

use super::{Proc, Session, Turn, TurnEnd, USAGE_LIMIT_PREFIXES, Waiting, settings};
use crate::acp::openidea::SESSION_STATE_UPDATE;
use crate::native::claude::cli::Start;
use crate::native::claude::launch::strings;
use crate::native::claude::process::exit_message;
use crate::native::claude::session::belongs;
use crate::native::claude::translate::Update;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl Session {
    /// The process ended. Unless it was stopped on purpose the client's connection goes
    /// too: its next turn starts over and loads the session.
    pub(super) fn on_exit(&self, proc: &Arc<Proc>) {
        let current = self.st.lock().proc.as_ref().is_some_and(|p| Arc::ptr_eq(p, proc));
        if proc.kill.is_cancelled() || !current {
            return;
        }
        let updates = {
            let mut st = self.st.lock();
            let mut updates = st.tr.stop_children();
            updates.extend(st.tr.stop_compaction());
            updates
        };
        let Some(shim) = self.shim() else { return };
        shim.notify(updates);
        self.fail_turn(&exit_message(&proc.output.lock()));
        if !shim.closed.load(Ordering::Acquire)
            && let Some(client) = shim.client.get()
        {
            client.kill();
        }
    }

    pub(super) fn on_cli(self: &Arc<Self>, proc: &Arc<Proc>, msg: Value) {
        let kind = msg.get("type").and_then(Value::as_str).unwrap_or_default();
        match kind {
            "control_response" => {
                let r = msg.get("response").cloned().unwrap_or_default();
                let id = r.get("request_id").and_then(Value::as_str).unwrap_or_default();
                if let Some(tx) = proc.pending.lock().remove(id) {
                    let _ = tx.send(match r.get("subtype").and_then(Value::as_str) {
                        Some("success") => Ok(r.get("response").cloned().unwrap_or(Value::Null)),
                        _ => Err(r.get("error").and_then(Value::as_str).unwrap_or("failed").to_owned()),
                    });
                }
                return;
            }
            "control_request" => {
                let me = self.clone();
                let proc = proc.clone();
                tokio::spawn(async move { me.on_cli_request(&proc, msg).await });
                return;
            }
            "control_cancel_request" => {
                if let Some(t) =
                    msg.get("request_id").and_then(Value::as_str).and_then(|id| proc.asks.lock().remove(id))
                {
                    t.cancel();
                }
                return;
            }
            _ => {}
        }
        let mut updates = Vec::new();
        let mut steers = Vec::new();
        let mut finished = None;
        let mut read_title = false;
        let mut refresh_usage = false;
        {
            let mut st = self.st.lock();
            let st = &mut *st;
            if st.turn.is_none()
                && let Some(running) = autonomous_state(&msg)
                && running != st.autonomous
            {
                st.autonomous = running;
                let state = if running { "running" } else { "idle" };
                updates.push(Update {
                    session: self.id.clone(),
                    update: json!({ "sessionUpdate": SESSION_STATE_UPDATE, "state": state }),
                });
            }
            match kind {
                "system" => match msg.get("subtype").and_then(Value::as_str) {
                    Some("compact_boundary") => {
                        refresh_usage = msg.pointer("/compact_metadata/post_tokens").is_none_or(Value::is_null);
                        updates.extend(st.tr.on_message(&msg));
                    }
                    Some("init") => {
                        st.terminal_only = strings(msg.get("terminal_slash_commands"));
                        let capabilities = strings(msg.get("capabilities"));
                        st.tracks_steers = capabilities.iter().any(|c| c == "msg_lifecycle_v1");
                        st.sends_now = capabilities.iter().any(|c| c == "interrupt_send_now_v1");
                    }
                    Some("status") => {
                        let cancelled = st.turn.as_ref().is_some_and(|t| t.cancelled);
                        updates.extend(st.tr.on_compact_status(&msg, cancelled));
                        if let Some(mode) = msg.get("permissionMode").and_then(Value::as_str)
                            && mode != st.settings.mode
                        {
                            st.settings.mode = mode.to_owned();
                            updates.push(Update {
                                session: self.id.clone(),
                                update: json!({ "sessionUpdate": "current_mode_update", "currentModeId": mode }),
                            });
                            updates.push(Update {
                                session: self.id.clone(),
                                update: json!({ "sessionUpdate": "config_option_update", "configOptions": st.settings.options() }),
                            });
                        }
                    }
                    Some("commands_changed") => {
                        st.settings.commands = settings::commands(msg.get("commands"), &st.terminal_only);
                        updates.push(Update {
                            session: self.id.clone(),
                            update: json!({ "sessionUpdate": "available_commands_update", "availableCommands": st.settings.commands }),
                        });
                    }
                    Some("session_state_changed") => {
                        let state = msg.get("state").and_then(Value::as_str);
                        if state == Some("idle") && st.turn.as_ref().is_some_and(|t| t.cancelled) {
                            // A stopped turn whose result never came (stopped before it started).
                            finished = st.turn.take().map(|t| (t, TurnEnd::Stop("cancelled")));
                        }
                    }
                    _ => updates.extend(st.tr.on_message(&msg)),
                },
                "rate_limit_event" => {
                    let info = msg.get("rate_limit_info").cloned().unwrap_or_default();
                    if info.get("status").and_then(Value::as_str) == Some("rejected") {
                        st.limit_resets_ms = info.get("resetsAt").and_then(Value::as_f64).map(|s| s * 1000.0);
                    }
                    updates.extend(st.tr.on_rate_limit(&info));
                }
                // Generated after the turn; it is about the conversation as it was then.
                "prompt_suggestion" => {
                    if st.turn.is_none()
                        && let Some(text) = msg.get("suggestion").and_then(Value::as_str)
                    {
                        updates.push(Update {
                            session: self.id.clone(),
                            update: json!({ "sessionUpdate": "prompt_suggestions_update",
                                "suggestions": [{ "prompt": [{ "type": "text", "text": text }] }] }),
                        });
                    }
                }
                "command_lifecycle" => {
                    let uuid = msg.get("command_uuid").and_then(Value::as_str);
                    let state = msg.get("state").and_then(Value::as_str);
                    let taken = match state {
                        Some("started" | "completed") => Some(true),
                        Some("cancelled") => Some(false),
                        _ => None,
                    };
                    let done = matches!(state, Some("completed" | "cancelled"));
                    if let (Some(uuid), Some(turn)) = (uuid, st.turn.as_mut()) {
                        if let Some(taken) = taken
                            && let Some(i) = turn.waiting.iter().position(|w| w.uuid == uuid)
                        {
                            steers.push((taken, turn.waiting.remove(i).id));
                        }
                        if done && turn.uuids.iter().any(|u| u == uuid) {
                            turn.finished.push(uuid.to_owned());
                        }
                    }
                    if done && uuid.is_some_and(|uuid| st.turn.as_ref().is_some_and(|t| t.over_after(uuid))) {
                        let stop = if state == Some("cancelled") || st.turn.as_ref().is_some_and(|t| t.cancelled) {
                            "cancelled"
                        } else {
                            "end_turn"
                        };
                        finished = st.turn.take().map(|mut t| {
                            // Claude Code reports a turn that failed as cancelled here.
                            let failure = t.failure.take().filter(|_| !t.cancelled);
                            (t, failure.unwrap_or(TurnEnd::Stop(stop)))
                        });
                    }
                }
                "assistant" if msg.get("parent_tool_use_id").is_none_or(Value::is_null) => {
                    match failure_of(&msg, st.limit_resets_ms) {
                        Some(f) if st.turn.is_some() => {
                            if let Some(t) = st.turn.as_mut() {
                                t.failure = Some(f);
                            }
                        }
                        _ => updates.extend(st.tr.on_message(&msg)),
                    }
                }
                "result" => {
                    updates.extend(st.tr.on_result(&msg));
                    if st.pending {
                        // The CLI wrote the session: it resumes as it is from now on.
                        st.pending = false;
                        st.start = Start::Resume { id: self.id.clone(), at: None };
                        if let Some(shim) = self.shim() {
                            shim.save_pending(&self.id, None);
                        }
                    } else if matches!(st.start, Start::New { .. }) {
                        st.start = Start::Resume { id: self.id.clone(), at: None };
                    }
                    read_title = !st.titled && !st.titling;
                    st.titling |= read_title;
                    if let Some(turn) = st.turn.as_ref()
                        && belongs(turn, &msg)
                    {
                        let turn = st.turn.take().unwrap_or_else(|| unreachable!());
                        let end = turn_end(&turn, &msg, st.limit_resets_ms);
                        finished = Some((turn, end));
                    }
                }
                _ => updates.extend(st.tr.on_message(&msg)),
            }
        }
        // Steers the CLI still holds when the turn ends must not run on their own later.
        let left = finished.as_mut().map(|(turn, _): &mut (Turn, TurnEnd)| std::mem::take(&mut turn.waiting));
        for Waiting { uuid, id, .. } in left.into_iter().flatten() {
            let proc = proc.clone();
            tokio::spawn(async move {
                if let Err(e) = proc.control(json!({ "subtype": "cancel_async_message", "message_uuid": uuid })).await {
                    tracing::debug!("cancelling a steer claude did not take: {e}");
                }
            });
            steers.push((false, id));
        }
        if let Some(shim) = self.shim() {
            shim.notify(updates);
            for (taken, id) in steers {
                shim.notify_steer(&self.id, taken, &id);
            }
        }
        if let Some((mut turn, end)) = finished
            && let Some(done) = turn.done.take()
        {
            let _ = done.send(end);
        }
        if read_title {
            self.read_title();
        }
        if refresh_usage {
            self.refresh_usage();
        }
    }
}

/// Some CLI versions omit `session_state_changed`. A background notification alone
/// needn't wake Claude, but a new model request does. Its result also ends a stopped turn.
pub(super) fn autonomous_state(msg: &Value) -> Option<bool> {
    if msg.get("parent_tool_use_id").is_some_and(|id| !id.is_null()) {
        return None;
    }
    match (msg["type"].as_str()?, msg["subtype"].as_str()) {
        ("system", Some("session_state_changed")) => match msg["state"].as_str()? {
            "running" => Some(true),
            "idle" => Some(false),
            _ => None,
        },
        ("system", Some("status")) if msg["status"] == "requesting" => Some(true),
        ("result", _) if msg["origin"]["kind"] != "human" => Some(false),
        _ => None,
    }
}

/// How `result` ends `turn`.
pub(super) fn turn_end(turn: &Turn, result: &Value, limit_resets_ms: Option<f64>) -> TurnEnd {
    let s = |k: &str| result.get(k).and_then(Value::as_str);
    let aborted = s("terminal_reason").is_some_and(|r| r.starts_with("aborted"));
    if turn.cancelled || aborted {
        return TurnEnd::Stop("cancelled");
    }
    if let Some(f) = &turn.failure {
        return f.clone();
    }
    let status = result.get("api_error_status").and_then(Value::as_i64);
    let text = s("result").unwrap_or_default().trim().to_owned();
    if status == Some(429) || USAGE_LIMIT_PREFIXES.iter().any(|p| text.starts_with(p)) {
        return usage_limit(if text.is_empty() { "You've hit your usage limit." } else { &text }, limit_resets_ms);
    }
    if matches!(status, Some(401 | 403)) {
        return TurnEnd::Fail { message: format!("Claude Code authentication failed: {text}"), data: None };
    }
    let failed =
        result.get("is_error").and_then(Value::as_bool) == Some(true) || s("subtype").is_some_and(|t| t != "success");
    if failed {
        let errors: Vec<String> =
            strings(result.get("errors")).into_iter().filter(|e| !e.starts_with("[ede_diagnostic]")).collect();
        let message = if !text.is_empty() {
            text
        } else if !errors.is_empty() {
            errors.join("\n")
        } else {
            format!("Claude Code failed ({}).", s("subtype").unwrap_or("error"))
        };
        return TurnEnd::Fail { message, data: None };
    }
    TurnEnd::Stop(match s("stop_reason") {
        Some("max_tokens") => "max_tokens",
        Some("refusal") => "refusal",
        _ => "end_turn",
    })
}

/// A main-conversation assistant message that reports a failure instead of answering.
pub(super) fn failure_of(msg: &Value, limit_resets_ms: Option<f64>) -> Option<TurnEnd> {
    let message = msg.get("message")?;
    let text: String = message
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    let synthetic = message.get("model").and_then(Value::as_str) == Some("<synthetic>");
    let error = msg.get("error").and_then(Value::as_str);
    if error == Some("rate_limit") || synthetic && USAGE_LIMIT_PREFIXES.iter().any(|p| text.starts_with(p)) {
        let resets = msg
            .pointer("/api_error_params/rate_limit_info/resetsAt")
            .and_then(Value::as_f64)
            .map(|s| s * 1000.0)
            .or(limit_resets_ms);
        return Some(usage_limit(if text.is_empty() { "You've hit your usage limit." } else { &text }, resets));
    }
    if matches!(error, Some("authentication_failed" | "oauth_org_not_allowed"))
        || synthetic && text.contains("Please run /login")
    {
        return Some(TurnEnd::Fail { message: format!("Claude Code authentication failed: {text}"), data: None });
    }
    if let Some(e) = error.filter(|_| synthetic) {
        return Some(TurnEnd::Fail {
            message: if text.is_empty() { format!("Claude Code failed: {e}") } else { text },
            data: None,
        });
    }
    None
}

fn usage_limit(text: &str, resets_ms: Option<f64>) -> TurnEnd {
    TurnEnd::Fail {
        message: text.to_owned(),
        data: Some(json!({ "openidea": { "usageLimit": { "resetsAtMs": resets_ms } } })),
    }
}
