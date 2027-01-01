//! Permissions, questions and forms that wait for the user.

use super::{Task, config};
use crate::conversation::shell_script::{shell_script, shown_command};
use crate::conversation::{Session, elicitation};
use crate::model::{AgentEntry, AgentPermissionOption, AgentQuestion, AgentStatus};
use crate::security;
use crate::task::state::TaskState;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// A request of the agent that waits for the user.
pub(crate) struct PendingRequest {
    /// The session it was asked for: the task's own (`None`) or a subagent's.
    pub(crate) session: Session,
    /// Its JSON-RPC id, which the agent names to withdraw it.
    pub(crate) rpc_id: Option<Value>,
    /// Only the user may answer it, whatever mode the task is in (see [`security::EXPLICIT_ASK`]).
    pub(crate) explicit: bool,
    /// Where to send the chosen option id; `None` cancels the request.
    pub(crate) reply: std::sync::mpsc::Sender<Option<String>>,
}

impl Task {
    /// Blocks the calling (blocking-pool) thread until the user answers. `rpc_id` is the
    /// request's JSON-RPC id.
    pub(crate) fn ask_permission(self: &Arc<Self>, params: &Value, rpc_id: Option<Value>, epoch: u64) -> Value {
        // Reject before consulting command policies or the session's automatic approvals.
        if self.shared.shut_down_since(epoch)
            || self.state.lock().history.conversation.is_dropped(params["sessionId"].as_str())
        {
            return json!({ "outcome": { "outcome": "cancelled" } });
        }
        let id = self.next_permission.fetch_add(1, Ordering::Relaxed);
        let (questions, by_index) = asked_questions(params);
        let title = permission_title(params);
        // An agent that answers by index titles its request "Ask user N question(s)"; its
        // first question says what it wants, as the Claude Code adapter titles its own.
        let title =
            if by_index { questions.first().map(|question| question.question.clone()).unwrap_or(title) } else { title };
        let title = self.labelled(params, title);
        let options: Vec<AgentPermissionOption> = params
            .get("options")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|o| {
                        Some(AgentPermissionOption {
                            id: o.get("optionId")?.as_str()?.to_owned(),
                            name: o.get("name").and_then(Value::as_str).unwrap_or_default().to_owned(),
                            kind: o.get("kind").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let asked: Vec<String> = questions
            .iter()
            .map(|question| question.answer_key.clone().unwrap_or_else(|| question.question.clone()))
            .collect();
        let command = security::extract_command(params);
        // What the card names as the command: not for a request that grants more than running it.
        let shown = command.as_deref().filter(|_| !security::widens_access(params)).map(shown_command);
        let asked_for = security::explicit_ask(params);
        let explicit = asked_for.is_some();
        let reason =
            asked_for.and_then(|ask| ask["reason"].as_str()).filter(|r| !r.trim().is_empty()).map(str::to_owned);
        if let Some(hook) = self.shared.security.read().clone()
            && let Some(command) = command.as_deref()
        {
            match security::evaluate_command(command, &hook()) {
                security::PolicyDecision::Blocked(pattern) => {
                    let reject = options.iter().find(|o| o.kind.starts_with("reject")).cloned();
                    let _ = self.push_entry(AgentEntry::Permission {
                        id,
                        title,
                        command: shown.clone(),
                        reason,
                        options,
                        questions: Vec::new(),
                        form: None,
                        chosen: Some(format!("Blocked by policy ({pattern})")),
                    });
                    return match reject {
                        Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option.id } }),
                        None => json!({ "outcome": { "outcome": "cancelled" } }),
                    };
                }
                security::PolicyDecision::Allowed if !explicit && !security::widens_access(params) => {
                    if let Some(allow) = options
                        .iter()
                        .find(|o| o.kind == "allow_once")
                        .or_else(|| options.iter().find(|o| o.kind.starts_with("allow")))
                    {
                        return json!({ "outcome": { "outcome": "selected", "optionId": allow.id } });
                    }
                }
                security::PolicyDecision::Allowed | security::PolicyDecision::AskUser => {}
            }
        }
        // Short-circuit bypass approvals without recording a permission entry, flashing NeedsInput, or persisting.
        if !self.cancel_pending.load(Ordering::Acquire)
            && !explicit
            && questions.is_empty()
            && let Some(option) = options.iter().find(|o| o.kind == "allow_once")
            && config::bypass_approvals(&self.state.lock().task.config)
        {
            return json!({ "outcome": { "outcome": "selected", "optionId": option.id } });
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let entry = {
            let mut file = self.file.lock();
            if self.shared.shut_down_since(epoch) {
                return json!({ "outcome": { "outcome": "cancelled" } });
            }
            let entry = {
                let mut s = self.state.lock();
                let entry = s.history.conversation.main.push(AgentEntry::Permission {
                    id,
                    title,
                    command: shown,
                    reason,
                    options: options.clone(),
                    questions,
                    form: None,
                    chosen: None,
                });
                let session = s.history.conversation.owner(params.get("sessionId").and_then(Value::as_str));
                self.permissions.lock().insert(id, PendingRequest { session, rpc_id, explicit, reply: tx });
                s.change_status(AgentStatus::NeedsInput, None);
                entry
            };
            self.saves_asked.fetch_add(1, Ordering::AcqRel);
            self.save_locked(&mut file);
            entry
        };
        self.mark_dirty([(None, entry)]);
        self.emit_task();
        self.approve_pending();
        self.emit_attention_if_input_pending(epoch);

        let answer = rx.recv().ok().flatten();
        if self.shared.shut_down_since(epoch) {
            return json!({ "outcome": { "outcome": "cancelled" } });
        }
        let answers = answer
            .as_deref()
            .filter(|_| !asked.is_empty())
            .and_then(|reply| serde_json::from_str::<serde_json::Map<String, Value>>(reply).ok());
        let name = match &answers {
            Some(answers) => asked
                .iter()
                .filter_map(|question| answers.get(question))
                .map(|items| match items {
                    Value::Array(items) => items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "),
                    item => item.as_str().unwrap_or_default().to_owned(),
                })
                .collect::<Vec<_>>()
                .join("; "),
            None => answer
                .as_ref()
                .and_then(|reply| options.iter().find(|option| &option.id == reply))
                .map_or_else(|| "Cancelled".to_owned(), |option| option.name.clone()),
        };
        self.settle(id, name, epoch);
        // An agent that answers by index reads the answers beside the outcome, keyed by
        // question index, with its Submit option chosen; anything less cancels the request.
        if by_index {
            let submit = options.iter().find(|option| option.kind == "allow_once").or_else(|| options.first());
            return match (answers.as_ref(), submit) {
                (Some(answers), Some(submit)) => {
                    let picked: serde_json::Map<String, Value> = asked
                        .iter()
                        .enumerate()
                        .filter_map(|(index, question)| {
                            let items = answers.get(question)?;
                            let answer = match items {
                                Value::Array(items) => {
                                    items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")
                                }
                                item => item.as_str().unwrap_or_default().to_owned(),
                            };
                            Some((index.to_string(), json!(answer)))
                        })
                        .collect();
                    json!({ "outcome": { "outcome": "selected", "optionId": submit.id }, "answers": picked })
                }
                _ => json!({ "outcome": { "outcome": "cancelled" } }),
            };
        }
        match answer {
            Some(option) => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        }
    }

    /// A request from a subagent is answered in the task's conversation, named after the subagent.
    fn labelled(&self, params: &Value, title: String) -> String {
        let session = params.get("sessionId").and_then(Value::as_str);
        match session.and_then(|s| self.state.lock().history.conversation.label(s)) {
            Some(label) => format!("{label}: {title}"),
            None => title,
        }
    }

    /// An agent's form (`elicitation/create`): asked in the conversation like a permission
    /// request, and answered with its values, declined or cancelled. Blocks like `ask_permission`.
    pub(super) fn elicit(
        self: &Arc<Self>,
        params: &Value,
        raw: Option<&[u8]>,
        rpc_id: Option<Value>,
        epoch: u64,
    ) -> Result<Value, String> {
        let mut form = elicitation::form_of(params)?;
        if let Some(raw) = raw {
            elicitation::in_schema_order(&mut form, raw);
        }
        if self.shared.shut_down_since(epoch)
            || self.state.lock().history.conversation.is_dropped(params["sessionId"].as_str())
        {
            return Ok(elicitation::answer(&form, None).0);
        }
        let id = self.next_permission.fetch_add(1, Ordering::Relaxed);
        let message = params.get("message").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
        let questions = elicitation::questions_of(&form, params, &message);
        let (tx, rx) = std::sync::mpsc::channel();
        let entry = {
            let mut file = self.file.lock();
            if self.shared.shut_down_since(epoch) {
                return Ok(elicitation::answer(&form, None).0);
            }
            let title = self.labelled(params, message);
            let entry = {
                let mut s = self.state.lock();
                let entry = s.history.conversation.main.push(AgentEntry::Permission {
                    id,
                    title,
                    command: None,
                    reason: None,
                    options: elicitation::options(),
                    questions: questions.clone().unwrap_or_default(),
                    form: if questions.is_some() { None } else { Some(form.clone()) },
                    chosen: None,
                });
                let session = s.history.conversation.owner(params.get("sessionId").and_then(Value::as_str));
                self.permissions.lock().insert(id, PendingRequest { session, rpc_id, explicit: false, reply: tx });
                s.change_status(AgentStatus::NeedsInput, None);
                entry
            };
            self.saves_asked.fetch_add(1, Ordering::AcqRel);
            self.save_locked(&mut file);
            entry
        };
        self.mark_dirty([(None, entry)]);
        self.emit_task();
        self.emit_attention_if_input_pending(epoch);
        let mut reply = rx.recv().ok().flatten();
        if questions.is_some() {
            reply = elicitation::answer_questions(&form, params, reply.as_deref());
        }
        let (response, chosen) = elicitation::answer(&form, reply.as_deref());
        if self.shared.shut_down_since(epoch) {
            return Ok(response);
        }
        self.settle(id, chosen, epoch);
        Ok(response)
    }

    /// Records the answer to the request; the turn runs on once nothing else waits.
    /// Saved before it returns, which is before the agent is told: a restart after that keeps the answer.
    fn settle(self: &Arc<Self>, request: u32, chosen: String, epoch: u64) {
        let mut file = self.file.lock();
        if self.shared.shut_down_since(epoch) {
            return;
        }
        let (entry, resumed, finished) = {
            let mut s = self.state.lock();
            let mut entry = None;
            let mut finished = false;
            for (i, card) in s.history.conversation.main.entries.iter_mut().enumerate().rev() {
                if let AgentEntry::Permission { id, chosen: answer, .. } = card
                    && *id == request
                {
                    *answer = Some(chosen);
                    entry = Some(i);
                    break;
                }
            }
            let resumed = s.task.status == AgentStatus::NeedsInput && self.permissions.lock().is_empty();
            if resumed {
                // A subagent can still ask after the turn that started it ended.
                if s.busy {
                    s.change_status(AgentStatus::Running, None);
                } else {
                    finished = self.rest(&mut s, None);
                }
            }
            (entry, resumed, finished)
        };
        self.saves_asked.fetch_add(1, Ordering::AcqRel);
        self.save_locked(&mut file);
        drop(file);
        if let Some(entry) = entry {
            self.mark_dirty([(None, entry)]);
        }
        if resumed {
            self.emit_task();
        }
        if finished {
            self.emit_turn_finished();
        }
    }

    pub(crate) fn approve_pending(&self) {
        let s = self.state.lock();
        if self.cancel_pending.load(Ordering::Acquire) || !config::bypass_approvals(&s.task.config) {
            return;
        }
        let mut pending = self.permissions.lock();
        for entry in s.history.conversation.main.entries.iter().rev() {
            // A request with questions is never satisfied by a bypass: its Submit option
            // would answer with no answers.
            if let AgentEntry::Permission { id, options, questions, chosen: None, .. } = entry
                && questions.is_empty()
                && let Some(option) = options.iter().find(|o| o.kind == "allow_once")
                && pending.get(id).is_some_and(|request| !request.explicit)
                && let Some(request) = pending.remove(id)
            {
                let _ = request.reply.send(Some(option.id.clone()));
            }
        }
    }

    pub(crate) fn cancel_permissions(&self) {
        for (_, request) in self.permissions.lock().drain() {
            let _ = request.reply.send(None);
        }
    }

    /// Answers the open requests of session `session` as cancelled: its work was stopped or ended.
    pub(crate) fn cancel_requests_of(&self, session: &Session) {
        for (_, request) in self.permissions.lock().extract_if(|_, r| &r.session == session) {
            let _ = request.reply.send(None);
        }
    }

    /// Set Ready here because a cancelled request would otherwise set Running while rollback holds the task busy.
    pub(crate) fn cancel_dropped_requests(&self, s: &mut TaskState, cut: usize) -> (HashSet<String>, bool) {
        let dropped = s.history.conversation.subagents_after(cut);
        let mut pending = self.permissions.lock();
        let before = pending.len();
        for (_, request) in pending.extract_if(|_, r| r.session.as_ref().is_some_and(|id| dropped.contains(id))) {
            let _ = request.reply.send(None);
        }
        let resumed = before != 0 && pending.is_empty() && s.task.status == AgentStatus::NeedsInput;
        if resumed {
            s.change_status(AgentStatus::Ready, None);
        }
        (dropped, resumed)
    }

    /// Answers the open request the agent sent with JSON-RPC id `rpc_id` as cancelled: the agent withdrew it.
    pub(super) fn withdraw(&self, rpc_id: &Value) {
        for (_, request) in self.permissions.lock().extract_if(|_, r| r.rpc_id.as_ref() == Some(rpc_id)) {
            let _ = request.reply.send(None);
        }
    }
}

pub(crate) fn permission_title(params: &Value) -> String {
    let call = &params["toolCall"];
    let title = call.get("title").and_then(Value::as_str).filter(|t| !t.is_empty());
    if call.get("kind").and_then(Value::as_str) == Some("execute") {
        if let Some(command) = call.pointer("/rawInput/command").and_then(Value::as_str).filter(|c| !c.is_empty()) {
            // Network approvals describe the host rather than approving command execution.
            if !title.is_some_and(|t| t.starts_with("Allow network access to ")) {
                return format!("Run {}", shell_script(command).unwrap_or_else(|| command.to_owned()));
            }
        }
        if title.is_none()
            && let Some(content) = call.get("content").and_then(Value::as_array)
            && let Some(text) = content.iter().find_map(|c| c.pointer("/content/text").and_then(Value::as_str))
        {
            return format!("Run {text}");
        }
    }
    title.unwrap_or("The agent asks for permission").to_owned()
}

/// The questions a permission request asks, and whether they answer by question index.
/// The Claude Code adapter carries them as `_meta.questions`, answered as the option id;
/// Qwen Code (ACP) as `_meta.qwenQuestions`, answered with `answers` keyed by index beside
/// the id of its Submit option.
fn asked_questions(params: &Value) -> (Vec<AgentQuestion>, bool) {
    for (pointer, by_index) in [("/toolCall/_meta/questions", false), ("/toolCall/_meta/qwenQuestions", true)] {
        if let Some(questions) = params
            .pointer(pointer)
            .and_then(|questions| serde_json::from_value::<Vec<AgentQuestion>>(questions.clone()).ok())
            .filter(|questions| !questions.is_empty())
        {
            return (questions, by_index);
        }
    }
    (Vec::new(), false)
}
