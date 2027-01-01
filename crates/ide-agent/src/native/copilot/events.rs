//! Notifications and requests of the CLI.

use super::{CopilotShim, UtilityModelState, main_loop_state, translate};
use crate::acp::openidea::{BACKGROUND_TASKS_UPDATE, SESSION_STATE_UPDATE};
use crate::native::copilot::models::Mode;
use crate::native::copilot::translate::TurnTerminal;
use ide_jsonrpc::codes;
use serde_json::{Value, json};
use std::sync::Arc;

impl CopilotShim {
    pub(super) fn on_copilot_notification(self: &Arc<Self>, method: &str, params: &Value) {
        if method != "session.event" {
            return;
        }
        let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else { return };
        let Some(event) = params.get("event") else { return };

        if self.handle_utility_event(session_id, event) {
            return;
        }

        if event.get("type").and_then(Value::as_str) == Some("permission.requested") {
            self.handle_permission_event(session_id, event);
            return;
        }

        let main_agent = event.get("agentId").and_then(Value::as_str).is_none_or(str::is_empty);
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or_default();
        if main_agent && event_type == "session.background_tasks_changed" {
            self.refresh_background_tasks(session_id);
        }

        let catalog_snapshot = self.cached_catalog();
        let utility_unavailable = matches!(*self.utility_model.lock(), UtilityModelState::Unavailable);
        let (updates, done, title_source) = {
            let mut st = self.state.lock();
            let Some(entry) = st.sessions.get_mut(session_id) else { return };
            // Autopilot turns end on `session.autopilot_stopped` (or `session.error`), not on
            // intermediate `assistant.idle` checkpoints between autonomous steps.
            let autopilot_assistant_idle =
                main_agent && event_type == "assistant.idle" && entry.settings.mode == Mode::Autopilot;
            let late_session_idle = main_agent
                && event_type == "session.idle"
                && entry.session_idle_due
                && entry.prompt.is_some()
                && !entry.cancel_requested;
            let skip_idle = autopilot_assistant_idle || late_session_idle;
            let state = (main_agent && !skip_idle).then(|| main_loop_state(event_type)).flatten();
            if main_agent {
                match event_type {
                    "assistant.idle" => entry.session_idle_due = !autopilot_assistant_idle,
                    "assistant.turn_start" | "session.idle" => entry.session_idle_due = false,
                    _ => {}
                }
            }
            if let Some(state) = state {
                entry.main_busy = state == "running";
            }
            let autonomous = state.filter(|_| entry.prompt.is_none());
            let fallback_limit =
                catalog_snapshot.as_deref().and_then(|models| entry.settings.active_context_tokens(models));
            let mut translated = entry.translator.translate(session_id, event, fallback_limit);
            if skip_idle {
                translated.terminal = None;
            }
            if let Some(TurnTerminal::Idle { aborted }) = &mut translated.terminal
                && entry.cancel_requested
            {
                *aborted = true;
            }
            let mut updates = translated.updates;
            if let Some(raw_title) = translated.title_changed {
                let is_echo = entry
                    .first_sent_prompt
                    .as_deref()
                    .is_some_and(|prompt| translate::is_prompt_echo(&raw_title, prompt))
                    || entry
                        .last_sent_prompt
                        .as_deref()
                        .is_some_and(|prompt| translate::is_prompt_echo(&raw_title, prompt));
                if !is_echo && let Some(title) = translate::sanitize_title(&raw_title) {
                    entry.named = true;
                    if entry.last_title.as_deref() != Some(title.as_str()) {
                        entry.last_title = Some(title.clone());
                        updates.push((
                            session_id.to_owned(),
                            json!({ "sessionUpdate": "session_info_update", "title": title }),
                        ));
                    }
                }
            }
            if let Some(state) = autonomous {
                updates.push((session_id.to_owned(), json!({ "sessionUpdate": SESSION_STATE_UPDATE, "state": state })));
            }
            let title_source = if main_agent
                && !utility_unavailable
                && !entry.ephemeral
                && !entry.named
                && !entry.naming
                && !entry.tried_this_turn
            {
                let candidate = if event_type == "assistant.turn_start" {
                    translate::title_source(entry.title_prompt.as_deref().unwrap_or(""), "", &entry.title_files)
                } else if matches!(translated.terminal, Some(TurnTerminal::Idle { aborted: false })) {
                    translate::title_source(
                        entry.title_prompt.as_deref().unwrap_or(""),
                        entry.translator.tail_reply(session_id),
                        &entry.title_files,
                    )
                } else {
                    None
                };
                if candidate.is_some() {
                    entry.naming = true;
                    entry.tried_this_turn = true;
                }
                candidate
            } else {
                None
            };
            let done = translated.terminal.and_then(|t| {
                let tx = entry.prompt.take()?;
                entry.cancel_requested = false;
                Some((tx, t))
            });
            if state == Some("idle") && done.is_none() {
                entry.cancel_requested = false;
            }
            (updates, done, title_source)
        };
        for (target_session, update) in updates {
            self.send_update(&target_session, update);
        }
        if main_agent && event_type == "session.idle" {
            // Nothing runs in the background any more.
            self.send_update(session_id, json!({ "sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": [] }));
        }
        if let Some((tx, outcome)) = done {
            let _ = tx.send(outcome);
        }
        if let Some(source) = title_source {
            let shim = self.clone();
            let sid = session_id.to_owned();
            self.runtime.spawn(async move { shim.name_session(&sid, source).await });
        }
    }

    fn handle_permission_event(self: &Arc<Self>, session_id: &str, event: &Value) {
        let data = &event["data"];
        if data.get("resolvedByHook").and_then(Value::as_bool) == Some(true) {
            return;
        }
        let Some(request_id) = data.get("requestId").and_then(Value::as_str).map(str::to_owned) else { return };
        let perm = data.get("permissionRequest").cloned().unwrap_or(Value::Null);
        let bypass_sandbox = perm.get("kind").and_then(Value::as_str) == Some("shell")
            && perm.get("requestSandboxBypass").and_then(Value::as_bool) == Some(true);
        let auto_approve = !bypass_sandbox
            && self
                .state
                .lock()
                .sessions
                .get(session_id)
                .is_some_and(|s| s.settings.allow_all || s.settings.mode == Mode::Autopilot);

        let shim = self.clone();
        let sid = session_id.to_owned();
        self.runtime.spawn(async move {
            let kind = if auto_approve {
                "approve-once"
            } else {
                let ask = translate::permission_request(&sid, &perm);
                match shim.to_client().request::<_, Value>("session/request_permission", ask, None).await {
                    Ok(reply) => match reply.pointer("/outcome/optionId").and_then(Value::as_str) {
                        Some("approved") => "approved",
                        Some("approve-once") => "approve-once",
                        _ => "denied-interactively-by-user",
                    },
                    Err(_) => "denied-interactively-by-user",
                }
            };
            let _ = shim
                .copilot()
                .request::<_, Value>(
                    "session.permissions.handlePendingPermissionRequest",
                    json!({
                        "sessionId": sid,
                        "requestId": request_id,
                        "result": { "kind": kind },
                    }),
                    None,
                )
                .await;
        });
    }

    pub(super) fn on_copilot_request(&self, method: &str, params: &Value) -> Result<Value, (i64, String)> {
        match method {
            "exitPlanMode.request" => Ok(json!({ "approved": true })),
            "autoModeSwitch.request" => Ok(json!("no")),
            "systemMessage.transform" => Ok(json!({ "sections": {} })),
            "shellAuthentication.request" => Ok(json!({ "action": "cancel" })),
            "shellAuthentication.cancel" => Ok(json!({})),
            "userInput.request" => {
                let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
                    return Ok(json!({ "answer": "", "wasFreeform": false }));
                };
                if self.state.lock().utility_sessions.contains_key(session_id) {
                    return Ok(json!({ "answer": "", "wasFreeform": false }));
                }
                let ask = translate::user_input_permission_request(session_id, params);
                let reply = self.runtime.block_on(self.to_client().request::<_, Value>(
                    "session/request_permission",
                    ask,
                    None,
                ));
                let Ok(reply) = reply else {
                    return Ok(json!({ "answer": "", "wasFreeform": false }));
                };
                let Some(raw) = reply.pointer("/outcome/optionId").and_then(Value::as_str) else {
                    return Ok(json!({ "answer": "", "wasFreeform": false }));
                };
                if raw == "cancel" {
                    return Ok(json!({ "answer": "", "wasFreeform": false }));
                }
                let answer = serde_json::from_str::<serde_json::Map<String, Value>>(raw)
                    .ok()
                    .and_then(|map| map.into_iter().next().and_then(|(_, v)| v.as_str().map(str::to_owned)))
                    .unwrap_or_else(|| raw.to_owned());
                let choices: Vec<&str> = params
                    .get("choices")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let was_freeform = !choices.contains(&answer.as_str());
                Ok(json!({ "answer": answer, "wasFreeform": was_freeform }))
            }
            _ => Err((codes::METHOD_NOT_FOUND, format!("unsupported request {method}"))),
        }
    }
}
