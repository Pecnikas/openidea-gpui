//! Prompts, compaction and cancelling.

use super::{CopilotShim, EARLY_CANCEL, ResponseError, error, invalid, str_param, translate};
use crate::acp::AUTH_REQUIRED;
use crate::acp::openidea::BACKGROUND_TASKS_UPDATE;
use crate::native::copilot::discover::is_transient_timeout_or_network_text;
use crate::native::copilot::prompt::{build_prompt_payload, cleanup_files};
use crate::native::copilot::title::prompt_title_inputs;
use crate::native::copilot::translate::TurnTerminal;
use ide_jsonrpc::codes;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::oneshot;

impl CopilotShim {
    async fn compact_session(&self, session_id: &str, instructions: Option<&str>) -> Result<Value, ResponseError> {
        let mut req = json!({
            "sessionId": session_id,
            "trigger": "manual",
        });
        if let Some(text) = instructions.map(str::trim).filter(|s| !s.is_empty()) {
            req["customInstructions"] = json!(text);
        }
        let res = self.call("session.history.compact", req).await?;
        let success = res.get("success").and_then(Value::as_bool).unwrap_or(true);
        if !success {
            let msg = res.get("error").and_then(Value::as_str).unwrap_or("Conversation compaction failed");
            return Err(error(codes::INTERNAL_ERROR, msg));
        }

        let catalog = self.models().await.ok();
        let meter_update = {
            let mut st = self.state.lock();
            st.sessions.get_mut(session_id).and_then(|entry| {
                let cw = res.get("contextWindow")?;
                let used = cw.get("currentTokens").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())?;
                let fallback_limit = catalog.as_deref().and_then(|models| entry.settings.active_context_tokens(models));
                let size = cw
                    .get("tokenLimit")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|&n| n > 0)
                    .or(fallback_limit.filter(|&n| n > 0))?;
                let u32_field = |k: &str| cw.get(k).and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok());
                entry.translator.record_snapshot(translate::UsageSnapshot {
                    current_tokens: used,
                    token_limit: size,
                    system_tokens: u32_field("systemTokens"),
                    tool_definitions_tokens: u32_field("toolDefinitionsTokens"),
                    conversation_tokens: u32_field("conversationTokens"),
                });
                Some(entry.translator.usage_update(used, size))
            })
        };
        if let Some(update) = meter_update {
            self.send_update(session_id, update);
        }

        let tokens_removed = res.get("tokensRemoved").and_then(Value::as_u64).unwrap_or(0);
        let messages_removed = res.get("messagesRemoved").and_then(Value::as_u64).unwrap_or(0);
        let summary = if tokens_removed > 0 || messages_removed > 0 {
            format!("Compacted conversation ({tokens_removed} tokens, {messages_removed} messages removed).")
        } else {
            "Conversation compacted.".to_owned()
        };
        self.send_update(
            session_id,
            json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": summary } }),
        );
        if let Some(entry) = self.state.lock().sessions.get_mut(session_id) {
            entry.early_cancel = None;
        }
        Ok(json!({ "stopReason": "end_turn" }))
    }

    pub(super) async fn prompt(&self, params: &Value, steer: bool) -> Result<Value, ResponseError> {
        let session_id = str_param(params, "sessionId")?.to_owned();
        let blocks = params.get("prompt").and_then(Value::as_array).ok_or_else(|| invalid("missing prompt"))?;
        let (text, attachments, temp_files) = build_prompt_payload(&session_id, blocks);

        if !steer
            && attachments.is_empty()
            && let Some(instructions) = parse_compact_command(&text)
        {
            cleanup_files(&temp_files);
            return self.compact_session(&session_id, instructions).await;
        }

        if steer {
            let (is_running, main_busy) = {
                let st = self.state.lock();
                let entry = st.sessions.get(&session_id);
                (entry.is_some_and(|e| e.prompt.is_some() || e.main_busy), entry.is_some_and(|e| e.main_busy))
            };
            if !is_running {
                cleanup_files(&temp_files);
                return Err(error(codes::INVALID_PARAMS, "no turn running to steer"));
            }
            let mut send_req = json!({
                "sessionId": session_id,
                "prompt": text,
            });
            // Joins the running loop; once it went idle (only background work is left), a plain
            // send starts the loop again with this message.
            if main_busy {
                send_req["mode"] = json!("immediate");
            }
            if !attachments.is_empty() {
                send_req["attachments"] = Value::Array(attachments);
            }
            if !main_busy && let Some(entry) = self.state.lock().sessions.get_mut(&session_id) {
                // Stop must abort the run this send starts, even before `assistant.turn_start`.
                entry.main_busy = true;
            }
            let res = self.call("session.send", send_req).await;
            if let Some(entry) = self.state.lock().sessions.get_mut(&session_id) {
                entry.temp_files.extend(temp_files);
                if res.is_err() && !main_busy {
                    entry.main_busy = false;
                }
            }
            res?;
            return Ok(json!({}));
        }

        let (user_text, attached_files) = prompt_title_inputs(blocks);
        let (done_tx, done_rx) = oneshot::channel();
        let (agent_mode, cancelled_early, set_first_sent, prev_last_sent, set_title_prompt, set_title_files) = {
            let mut st = self.state.lock();
            let entry =
                st.sessions.get_mut(&session_id).ok_or_else(|| invalid(format!("unknown session {session_id}")))?;
            let early = entry.early_cancel.take().is_some_and(|t| t.elapsed() < EARLY_CANCEL);
            entry.translator.reset_turn();
            entry.temp_files.extend(temp_files);
            let mode = entry.settings.mode.wire();
            let mut set_first_sent = false;
            let mut prev_last_sent = None;
            let mut set_title_prompt = false;
            let mut set_title_files = false;
            if !early {
                entry.prompt = Some(done_tx);
                entry.main_busy = true;
                entry.cancel_requested = false;
                entry.tried_this_turn = false;
                if !text.trim().is_empty() {
                    if entry.first_sent_prompt.is_none() {
                        entry.first_sent_prompt = Some(text.clone());
                        set_first_sent = true;
                    }
                    prev_last_sent = Some(entry.last_sent_prompt.replace(text.clone()));
                }
                if entry.title_prompt.is_none() && !user_text.is_empty() {
                    entry.title_prompt = Some(user_text);
                    set_title_prompt = true;
                }
                if entry.title_files.is_empty() && !attached_files.is_empty() {
                    entry.title_files = attached_files;
                    set_title_files = true;
                }
            }
            (mode, early, set_first_sent, prev_last_sent, set_title_prompt, set_title_files)
        };
        if cancelled_early {
            return Ok(json!({ "stopReason": "cancelled" }));
        }

        let mut send_req = json!({
            "sessionId": session_id,
            "prompt": text,
            "agentMode": agent_mode,
        });
        if !attachments.is_empty() {
            send_req["attachments"] = Value::Array(attachments);
        }

        if let Err(e) = self.call("session.send", send_req).await {
            self.finish_turn_files(&session_id);
            if let Some(entry) = self.state.lock().sessions.get_mut(&session_id) {
                entry.prompt = None;
                entry.main_busy = false;
                entry.cancel_requested = false;
                if set_first_sent {
                    entry.first_sent_prompt = None;
                }
                if let Some(prev) = prev_last_sent {
                    entry.last_sent_prompt = prev;
                }
                if set_title_prompt {
                    entry.title_prompt = None;
                }
                if set_title_files {
                    entry.title_files.clear();
                }
            }
            return Err(e);
        }

        let outcome = done_rx
            .await
            .unwrap_or_else(|_| TurnTerminal::Error { message: "GitHub Copilot exited".into(), data: None });
        self.finish_turn_files(&session_id);
        match outcome {
            TurnTerminal::Idle { aborted: true } => Ok(json!({ "stopReason": "cancelled" })),
            TurnTerminal::Idle { aborted: false } => Ok(json!({ "stopReason": "end_turn" })),
            TurnTerminal::Error { message, data } => {
                let code = if crate::acp::auth_required(codes::INTERNAL_ERROR, &message) {
                    AUTH_REQUIRED
                } else {
                    codes::INTERNAL_ERROR
                };
                let transient = code != AUTH_REQUIRED && is_transient_timeout_or_network_text(&message);
                Err(ResponseError { code, message, data, transient })
            }
        }
    }

    pub(super) fn cancel(&self, session_id: &str) {
        let (has_turn, ended) = {
            let mut st = self.state.lock();
            match st.sessions.get_mut(session_id) {
                // A background task can wake the main loop without a client prompt.
                Some(entry) if entry.main_busy => {
                    entry.cancel_requested = true;
                    (true, None)
                }
                Some(entry) if entry.prompt.is_none() => {
                    entry.early_cancel = Some(Instant::now());
                    (false, None)
                }
                // The agent is done with the turn and only its background work runs, which
                // `session.idle` waits for: the turn ends now and that work keeps running
                // (it shows as background tasks, stoppable one by one).
                Some(entry) => {
                    entry.cancel_requested = false;
                    (false, entry.prompt.take())
                }
                None => (false, None),
            }
        };
        if let Some(tx) = ended {
            let _ = tx.send(TurnTerminal::Idle { aborted: true });
        }
        if has_turn {
            let peer = self.copilot().clone();
            let sid = session_id.to_owned();
            self.runtime.spawn(async move {
                let _ = peer.request::<_, Value>("session.abort", json!({ "sessionId": sid }), None).await;
            });
        }
    }

    pub(super) fn finish_turn_files(&self, session_id: &str) {
        let files = self
            .state
            .lock()
            .sessions
            .get_mut(session_id)
            .map(|e| std::mem::take(&mut e.temp_files))
            .unwrap_or_default();
        cleanup_files(&files);
    }

    /// Reports the session's running background shells and agents (`session.tasks.list`).
    pub(super) fn refresh_background_tasks(self: &Arc<Self>, session_id: &str) {
        let seq = {
            let mut st = self.state.lock();
            let Some(entry) = st.sessions.get_mut(session_id) else { return };
            entry.tasks_seq += 1;
            entry.tasks_seq
        };
        let shim = self.clone();
        let sid = session_id.to_owned();
        self.runtime.spawn(async move {
            let Ok(list) = shim.call("session.tasks.list", json!({ "sessionId": sid })).await else { return };
            let latest = shim.state.lock().sessions.get(&sid).is_some_and(|e| e.tasks_seq == seq);
            if latest {
                let tasks = translate::background_tasks(&list);
                shim.send_update(&sid, json!({ "sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": tasks }));
            }
        });
    }

    /// Stops one background shell or agent (`session.tasks.cancel`).
    pub(super) async fn stop_task(self: &Arc<Self>, params: &Value) -> Result<Value, ResponseError> {
        let session_id = str_param(params, "sessionId")?;
        let task_id = str_param(params, "taskId")?;
        self.call("session.tasks.cancel", json!({ "sessionId": session_id, "id": task_id })).await?;
        self.refresh_background_tasks(session_id);
        Ok(json!({}))
    }
}

fn parse_compact_command(text: &str) -> Option<Option<&str>> {
    let trimmed = text.trim();
    if trimmed == "/compact" {
        return Some(None);
    }
    let rest = trimmed.strip_prefix("/compact")?;
    let first = rest.chars().next()?;
    if first.is_whitespace() {
        let focus = rest.trim();
        Some((!focus.is_empty()).then_some(focus))
    } else {
        None
    }
}
