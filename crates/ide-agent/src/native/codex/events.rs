//! Notifications of Codex as ACP updates.

use super::{CodexShim, OUTPUT_EVERY, Output, Thread, translate};
use crate::acp::openidea::SESSION_STATE_UPDATE;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Instant;

impl CodexShim {
    pub(super) fn on_codex_notification(self: &Arc<Self>, method: &str, params: &Value) {
        let thread = params.get("threadId").and_then(Value::as_str).unwrap_or_default();
        match method {
            "configWarning" => {
                let Some(summary) = params.get("summary").and_then(Value::as_str).filter(|s| !s.trim().is_empty())
                else {
                    return;
                };
                let mut message = summary.trim().to_owned();
                for key in ["details", "path"] {
                    if let Some(value) = params.get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                        message.push_str("\n\n");
                        message.push_str(value.trim());
                    }
                }
                self.warning(message);
            }
            "warning" | "guardianWarning" => {
                if let Some(message) = params.get("message").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
                    self.warning(message);
                }
            }
            "skills/changed" => {
                let shim = self.clone();
                let sessions: Vec<String> = self
                    .state
                    .lock()
                    .threads
                    .iter()
                    .filter(|(_, t)| t.settings.is_some() && t.parent.is_none())
                    .map(|(id, _)| id.clone())
                    .collect();
                self.runtime.spawn(async move {
                    for session in sessions {
                        shim.publish_skills(&session).await;
                    }
                });
            }
            "turn/started" => {
                let autonomous = self.autonomous_turn(thread);
                if let Some(turn) = params.pointer("/turn/id").and_then(Value::as_str) {
                    self.turn_known(thread, turn, true);
                }
                if autonomous {
                    self.emit(thread, json!({ "sessionUpdate": SESSION_STATE_UPDATE, "state": "running" }));
                }
                self.subagent_state(thread, json!({ "state": "running" }));
            }
            "turn/completed" => self.turn_completed(thread, params.get("turn").unwrap_or(&Value::Null)),
            "item/started" => self.item(thread, params.get("item").unwrap_or(&Value::Null), false),
            "item/completed" => self.item(thread, params.get("item").unwrap_or(&Value::Null), true),
            "item/agentMessage/delta" | "item/plan/delta" => self.text(thread, params, "agent_message_chunk", false),
            "item/reasoning/summaryTextDelta" => self.text(thread, params, "agent_thought_chunk", false),
            "item/reasoning/textDelta" => self.text(thread, params, "agent_thought_chunk", true),
            "item/reasoning/summaryPartAdded" => {
                if params.get("summaryIndex").and_then(Value::as_u64).unwrap_or(0) > 0 {
                    let mut p = params.clone();
                    p["delta"] = json!("\n\n");
                    self.text(thread, &p, "agent_thought_chunk", false);
                }
            }
            "item/commandExecution/outputDelta" => self.command_output(thread, params),
            "item/fileChange/patchUpdated" => {
                let id = params.get("itemId").and_then(Value::as_str).unwrap_or_default();
                let item = json!({ "id": id, "type": "fileChange", "changes": params.get("changes") });
                self.with_thread(thread, |t, cwd| {
                    let mut update = translate::tool_call(&item, true, cwd, None)?;
                    update.as_object_mut()?.remove("status");
                    t.last_chunk = None;
                    Some(update)
                });
            }
            "turn/plan/updated" => self.with_thread(thread, |t, _| {
                t.last_chunk = None;
                Some(translate::plan(params))
            }),
            "thread/tokenUsage/updated" => self.with_thread(thread, |t, _| {
                if let Some(usage) = params.get("tokenUsage") {
                    t.token_usage = Some(usage.clone());
                }
                translate::usage(params)
            }),
            "thread/name/updated" => self.with_thread(thread, |t, _| {
                let title = params.get("threadName").and_then(Value::as_str)?;
                t.named = true;
                Some(json!({ "sessionUpdate": "session_info_update", "title": title }))
            }),
            "thread/started" => self.thread_started(params.get("thread").unwrap_or(&Value::Null)),
            "error" => {
                if params.get("willRetry").and_then(Value::as_bool) != Some(true)
                    && let Some(t) = self.state.lock().threads.get_mut(thread)
                {
                    t.error = params.get("error").cloned();
                }
            }
            "account/rateLimits/updated" => self.state.lock().rate_limits = params.get("rateLimits").cloned(),
            _ => {}
        }
    }

    /// Sends what `f` makes of the known thread `thread` (given its cwd), under the lock so
    /// updates keep their order.
    fn with_thread(&self, thread: &str, f: impl FnOnce(&mut Thread, Option<&str>) -> Option<Value>) {
        let mut state = self.state.lock();
        let Some(t) = state.threads.get_mut(thread) else { return };
        let cwd = t.cwd.clone();
        if let Some(update) = f(t, cwd.as_deref()) {
            self.emit(thread, update);
        }
    }

    /// A streamed piece of a message or reasoning item. `raw` reasoning text is used only
    /// for items without a summary.
    pub(super) fn text(&self, thread: &str, params: &Value, kind: &'static str, raw: bool) {
        let item = params.get("itemId").and_then(Value::as_str).unwrap_or_default();
        let Some(delta) = params.get("delta").and_then(Value::as_str).filter(|d| !d.is_empty()) else { return };
        self.with_thread(thread, |t, _| {
            let summarized = t.streamed.contains(&format!("summary:{item}"));
            if raw && summarized {
                return None;
            }
            if !raw && kind == "agent_thought_chunk" {
                t.streamed.insert(format!("summary:{item}"));
            }
            t.streamed.insert(item.to_owned());
            Some(t.chunk(kind, item, delta))
        });
    }

    fn command_output(&self, thread: &str, params: &Value) {
        let item = params.get("itemId").and_then(Value::as_str).unwrap_or_default();
        let delta = params.get("delta").and_then(Value::as_str).unwrap_or_default();
        self.with_thread(thread, |t, _| {
            let out = t
                .outputs
                .entry(item.to_owned())
                .or_insert_with(|| Output { text: String::new(), sent: Instant::now() - OUTPUT_EVERY });
            out.text.push_str(delta);
            if out.text.len() > 2 * translate::MAX_OUTPUT {
                out.text = translate::tail(&out.text);
            }
            if out.sent.elapsed() < OUTPUT_EVERY {
                return None;
            }
            out.sent = Instant::now();
            t.last_chunk = None;
            Some(translate::command_output(item, &out.text))
        });
    }

    pub(super) fn item(&self, thread: &str, item: &Value, done: bool) {
        let id = item.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        match item.get("type").and_then(Value::as_str).unwrap_or_default() {
            "userMessage" | "hookPrompt" => {}
            ty @ ("agentMessage" | "plan" | "reasoning") => {
                if !done {
                    return;
                }
                let (kind, text) = if ty == "reasoning" {
                    ("agent_thought_chunk", translate::reasoning_text(item))
                } else {
                    ("agent_message_chunk", item.get("text").and_then(Value::as_str).unwrap_or_default().to_owned())
                };
                self.with_thread(thread, |t, _| {
                    if ty == "agentMessage" {
                        t.answer = text.clone();
                    }
                    t.streamed.remove(&format!("summary:{id}"));
                    if t.streamed.remove(&id) || text.is_empty() {
                        return None;
                    }
                    Some(t.chunk(kind, &id, &text))
                });
                if ty == "agentMessage"
                    && let Some(update) = translate::question_update(item)
                {
                    self.emit(thread, update);
                }
            }
            "subAgentActivity" => {
                let child = item.get("agentThreadId").and_then(Value::as_str).unwrap_or_default();
                let name = item.get("agentPath").and_then(Value::as_str).and_then(|p| p.rsplit('/').next());
                if !done && item.get("kind").and_then(Value::as_str) == Some("started") {
                    self.spawned(thread, child, name, None, &id);
                }
            }
            "collabAgentToolCall" if item.get("tool").and_then(Value::as_str) == Some("spawnAgent") => {
                if !done {
                    return;
                }
                let prompt = item.get("prompt").and_then(Value::as_str);
                for child in item.get("receiverThreadIds").and_then(Value::as_array).into_iter().flatten() {
                    if let Some(child) = child.as_str() {
                        self.spawned(thread, child, None, prompt, &id);
                    }
                }
            }
            _ => self.with_thread(thread, |t, cwd| {
                let output = if done { t.outputs.remove(&id).map(|o| o.text) } else { None };
                let update = translate::tool_call(item, done, cwd, output.as_deref())?;
                if done {
                    t.items.remove(&id);
                } else {
                    t.items.insert(id.clone(), item.clone());
                }
                t.last_chunk = None;
                Some(update)
            }),
        }
    }

    /// A subagent thread `child` started by session `parent`: announced on the parent, with
    /// what it was asked.
    fn spawned(&self, parent: &str, child: &str, name: Option<&str>, prompt: Option<&str>, call: &str) {
        if child.is_empty() {
            return;
        }
        let mut state = self.state.lock();
        let Some(p) = state.threads.get(parent) else { return };
        let cwd = p.cwd.clone();
        let stopping = p.stopping;
        let known = state.threads.contains_key(child);
        let t = state.threads.entry(child.to_owned()).or_default();
        t.stopping |= stopping;
        t.parent = Some(parent.to_owned());
        t.cwd = t.cwd.take().or(cwd);
        if !known {
            let mut announce = json!({ "sessionUpdate": "subagent_update", "sessionId": child,
                "state": { "state": "running" }, "capabilities": { "cancel": {} } });
            if let Some(name) = name {
                announce["title"] = json!(name);
            }
            self.emit(parent, announce);
        }
        if let Some(prompt) = prompt.filter(|p| !p.is_empty()) {
            if known {
                self.emit(
                    parent,
                    json!({ "sessionUpdate": "subagent_update", "sessionId": child, "description": prompt }),
                );
            }
            self.emit(
                parent,
                json!({ "sessionUpdate": "session_message", "messageId": call, "senderSessionId": parent,
                    "recipientSessionId": child, "content": [{ "type": "text", "text": prompt }] }),
            );
        }
    }

    /// A thread codex started on its own: a subagent when its parent is a session here.
    fn thread_started(&self, thread: &Value) {
        let (Some(id), Some(parent)) =
            (thread.get("id").and_then(Value::as_str), thread.get("parentThreadId").and_then(Value::as_str))
        else {
            return;
        };
        let name = thread.get("agentNickname").or(thread.get("agentRole")).and_then(Value::as_str);
        let known = self.state.lock().threads.contains_key(id);
        self.spawned(parent, id, name, None, "");
        if known && let Some(name) = name {
            self.emit(parent, json!({ "sessionUpdate": "subagent_update", "sessionId": id, "title": name }));
        }
    }

    /// Reports a subagent thread's state on its parent.
    fn subagent_state(&self, thread: &str, state_of: Value) {
        let parent = self.state.lock().threads.get(thread).and_then(|t| t.parent.clone());
        if let Some(parent) = parent {
            self.emit(
                parent.as_str(),
                json!({ "sessionUpdate": "subagent_update", "sessionId": thread, "state": state_of }),
            );
        }
    }
}

/// The ACP `toolCall` of a permission request.
pub(super) fn tool_call_of(id: &str, title: &str, kind: &str, reason: Option<&str>, raw: Option<Value>) -> Value {
    let mut call = json!({ "toolCallId": id, "title": title, "kind": kind, "status": "pending" });
    if let Some(reason) = reason {
        call["content"] = json!([{ "type": "content", "content": { "type": "text", "text": reason } }]);
    }
    if let Some(raw) = raw {
        call["rawInput"] = raw;
    }
    call
}
