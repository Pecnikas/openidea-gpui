//! Steering, rolling back and the end of a turn.

use super::{CodexShim, NAME_PROMPT, ROLLBACK_WAIT, ResponseError, Thread, error, invalid, str_param, translate};
use crate::acp::AUTH_REQUIRED;
use crate::acp::openidea::SESSION_STATE_UPDATE;
use crate::native::codex::translate::Failure;
use ide_jsonrpc::codes;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

impl CodexShim {
    pub(super) async fn steer(&self, params: &Value) -> Result<Value, ResponseError> {
        let session = str_param(params, "sessionId")?;
        let turn = self.state.lock().threads.get(session).and_then(|t| t.turn.clone());
        let turn = turn.ok_or_else(|| invalid("no turn is running"))?;
        let input = translate::user_input(params.get("prompt").unwrap_or(&Value::Null));
        self.call("turn/steer", json!({ "threadId": session, "expectedTurnId": turn, "input": input })).await?;
        Ok(json!({}))
    }

    pub(super) async fn rollback(&self, params: &Value) -> Result<Value, ResponseError> {
        let session = str_param(params, "sessionId")?;
        let turns = params.get("turns").and_then(Value::as_u64).filter(|n| *n > 0).ok_or_else(|| invalid("turns"))?;
        let roots: Vec<&str> = params
            .pointer("/_meta/openidea/droppedSubagents")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if !roots.is_empty() {
            self.stop_rollback_threads(&roots).await?;
        }
        let result = match self.call("thread/rollback", json!({ "threadId": session, "numTurns": turns })).await {
            Ok(_) => Ok(()),
            Err(e)
                if e.code == codes::METHOD_NOT_FOUND
                    || (e.code == codes::INVALID_REQUEST
                        && e.message.contains("unknown variant `thread/rollback`")) =>
            {
                self.revert(session, turns).await
            }
            Err(e) => Err(e),
        };
        if let Err(e) = result {
            self.clear_stopping(&roots);
            return Err(e);
        }
        Ok(json!({}))
    }

    /// A failed rollback leaves these subagents in the conversation.
    fn clear_stopping(&self, roots: &[&str]) {
        let mut state = self.state.lock();
        for id in state.subagent_tree(roots) {
            if let Some(thread) = state.threads.get_mut(&id) {
                thread.stopping = false;
            }
        }
    }

    /// An interrupted turn can leave a command running in a background terminal.
    async fn stop_rollback_threads(&self, roots: &[&str]) -> Result<(), ResponseError> {
        {
            let mut state = self.state.lock();
            for id in state.subagent_tree(roots) {
                let Some(t) = state.threads.get_mut(&id) else { continue };
                t.stopping = true;
                if let Some(turn) = &t.turn {
                    self.interrupt(&id, turn);
                }
            }
        }
        let deadline = Instant::now() + ROLLBACK_WAIT;
        loop {
            let stopped = {
                let state = self.state.lock();
                let ids = state.subagent_tree(roots);
                ids.iter().all(|id| state.threads[id].turn.is_none()).then_some(ids)
            };
            if let Some(ids) = stopped {
                self.clean_terminals(&ids).await;
                return Ok(());
            }
            if Instant::now() >= deadline {
                self.clear_stopping(roots);
                return Err(error(
                    codes::INTERNAL_ERROR,
                    "Couldn't stop a subagent of the turns being undone. Try again.",
                ));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// New Codex versions replace rollback counts with an exclusive turn id.
    async fn revert(&self, session: &str, mut remaining: u64) -> Result<(), ResponseError> {
        let mut cursor = Value::Null;
        let mut seen = HashSet::new();
        loop {
            let page = self
                .call(
                    "thread/turns/list",
                    json!({ "threadId": session, "sortDirection": "desc", "limit": remaining.min(100), "cursor": cursor }),
                )
                .await?;
            let turns = page.get("data").and_then(Value::as_array).ok_or_else(|| invalid("Codex returned no turns"))?;
            if remaining <= turns.len() as u64 {
                let before = str_param(&turns[remaining as usize - 1], "id")?;
                self.call("thread/revert", json!({ "threadId": session, "beforeTurnId": before })).await?;
                return Ok(());
            }
            remaining -= turns.len() as u64;
            let next = page.get("nextCursor").and_then(Value::as_str);
            let Some(next) = next.filter(|next| seen.insert((*next).to_owned())) else {
                return Err(invalid(
                    "Codex history has fewer turns than the conversation; reload the task before editing",
                ));
            };
            cursor = json!(next);
        }
    }

    /// `session/cancel`: interrupts the session's turn, or the one about to start.
    pub(super) fn cancel(&self, session: &str) {
        let mut state = self.state.lock();
        let Some(t) = state.threads.get_mut(session) else { return };
        match t.turn.clone() {
            Some(turn) => self.interrupt(session, &turn),
            None => match t.prompt.as_mut() {
                Some(p) => p.cancel = true,
                None => t.early_cancel = Some(Instant::now()),
            },
        }
    }

    pub(super) fn turn_completed(self: &Arc<Self>, thread: &str, turn: &Value) {
        let id = turn.get("id").and_then(Value::as_str).unwrap_or_default();
        let completed = turn.get("status").and_then(Value::as_str) == Some("completed");
        let autonomous = self.autonomous_turn(thread);
        let (parent, answer, name) = {
            let mut state = self.state.lock();
            let Some(t) = state.threads.get_mut(thread) else { return };
            if t.turn.as_deref().is_none_or(|r| r == id) {
                t.turn = None;
            }
            t.completed = Some(id.to_owned());
            let error = t.error.take();
            // A failed compaction's item never completes: the turn says how it ended.
            let status = turn.get("status").and_then(Value::as_str);
            let why = turn.get("error").filter(|e| !e.is_null()).or(error.as_ref());
            let compactions = t.items.values().filter(|i| i["type"] == "contextCompaction");
            for id in compactions.filter_map(|i| i["id"].as_str()) {
                self.emit(thread, translate::compaction_end(id, status, why));
            }
            // A command still open when its turn completed goes on in the background (a
            // background terminal): its call returned, so it didn't fail with the turn. Its
            // own completion reports how it ended. Sent before the prompt's answer settles the
            // turn.
            if completed {
                let commands = t.items.values().filter(|i| i["type"] == "commandExecution");
                for id in commands.filter_map(|i| i["id"].as_str()) {
                    self.emit(
                        thread,
                        json!({ "sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed" }),
                    );
                }
            }
            t.items.clear();
            t.last_chunk = None;
            if t.prompt.as_ref().is_some_and(|p| p.turn.as_deref().is_none_or(|p| p == id))
                && let Some(p) = t.prompt.take()
            {
                let _ = p.done.send((turn.clone(), error.clone()));
            }
            let answer = std::mem::take(&mut t.answer);
            let name =
                completed && !id.is_empty() && t.parent.is_none() && t.settings.is_some() && !t.named && !t.naming;
            t.naming |= name;
            (t.parent.clone(), (answer, error), name)
        };
        self.watch_terminals(parent.as_deref().unwrap_or(thread));
        if autonomous {
            self.emit(thread, json!({ "sessionUpdate": SESSION_STATE_UPDATE, "state": "idle" }));
        }
        if name {
            let (shim, thread, turn) = (self.clone(), thread.to_owned(), id.to_owned());
            self.runtime.spawn(async move { shim.name_thread(&thread, &turn).await });
        }
        let Some(parent) = parent else { return };
        let (answer, error) = answer;
        let mut state_of = match turn.get("status").and_then(Value::as_str) {
            Some("interrupted") => json!({ "state": "idle", "stopReason": "cancelled" }),
            Some("failed") => json!({ "state": "idle", "stopReason": "error" }),
            _ => json!({ "state": "idle", "stopReason": "end_turn" }),
        };
        if let Some(e) = turn.get("error").filter(|e| !e.is_null()).or(error.as_ref()) {
            state_of["error"] = json!({ "code": codes::INTERNAL_ERROR, "message": translate::error_message(e) });
        }
        self.emit(&parent, json!({ "sessionUpdate": "subagent_update", "sessionId": thread, "state": state_of }));
        if !answer.is_empty() {
            self.emit(
                &parent,
                json!({ "sessionUpdate": "session_message", "messageId": format!("{thread}:{id}"),
                    "senderSessionId": thread, "recipientSessionId": parent,
                    "content": [{ "type": "text", "text": answer }] }),
            );
        }
    }

    /// Names a thread from what it holds after `turn`, as codex leaves naming to its
    /// clients; `thread/name/updated` brings the name back. Unnamed, the next turn tries again.
    async fn name_thread(&self, thread: &str, turn: &str) {
        let sample = json!({ "threadId": thread, "expectedTurnId": turn, "prompt": NAME_PROMPT, "effort": "low" });
        let named = match self.call("thread/sample", sample).await {
            Ok(r) => match r.get("text").and_then(Value::as_str).and_then(translate::thread_name) {
                Some(name) => {
                    self.call("thread/name/set", json!({ "threadId": thread, "name": name })).await.map(|_| ())
                }
                None => Err(error(codes::INTERNAL_ERROR, "codex gave no name")),
            },
            Err(e) => Err(e),
        };
        if let Err(e) = &named {
            tracing::debug!("naming codex thread {thread}: {}", e.message);
        }
        if let Some(t) = self.state.lock().threads.get_mut(thread) {
            t.naming = false;
            t.named |= named.is_ok();
        }
    }
}

impl Thread {
    /// A text chunk of `item`; a new item of the same kind right after another starts a
    /// new paragraph.
    pub(super) fn chunk(&mut self, kind: &'static str, item: &str, text: &str) -> Value {
        let text = match &self.last_chunk {
            Some((k, i)) if *k == kind && i != item => format!("\n\n{text}"),
            _ => text.to_owned(),
        };
        self.last_chunk = Some((kind, item.to_owned()));
        translate::chunk(kind, &text)
    }
}

/// The `session/prompt` answer for a turn that ended.
pub(super) fn stop_reason(
    turn: &Value,
    last_error: Option<Value>,
    rate_limits: Option<&Value>,
) -> Result<Value, ResponseError> {
    let stop = match turn.get("status").and_then(Value::as_str) {
        Some("interrupted") => "cancelled",
        Some("failed") => {
            let e = turn.get("error").filter(|e| !e.is_null()).cloned().or(last_error).unwrap_or(json!({}));
            let message = translate::error_message(&e);
            return match translate::classify(&e, rate_limits) {
                Failure::UsageLimit(resets) => Err(ResponseError {
                    code: codes::INTERNAL_ERROR,
                    message,
                    data: Some(json!({ "openidea": { "usageLimit": { "resetsAtMs": resets } } })),
                }),
                Failure::Auth => Err(error(AUTH_REQUIRED, format!("Codex authentication failed: {message}"))),
                Failure::Refusal | Failure::Other => Err(error(codes::INTERNAL_ERROR, message)),
            };
        }
        _ => "end_turn",
    };
    Ok(json!({ "stopReason": stop }))
}
