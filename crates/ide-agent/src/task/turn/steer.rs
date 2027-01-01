//! Messages sent into a running turn.

use crate::acp;
use crate::acp::openidea::STEER_NOW_METHOD;
use crate::model::{AgentEntry, AgentPrompt, AgentQueued, AgentStatus};
use crate::task::state::{AutonomousTurn, TaskState};
use crate::task::turn::prompt::file_name;
use crate::task::{Task, now_ms};
use ide_jsonrpc::RpcError;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl Task {
    /// Whether this task's live session supports mid-turn steering for `prompt` (matching when
    /// the composer presents the action as "Steer" rather than "Send now").
    pub(crate) fn can_steer_prompt(&self, s: &TaskState, prompt: &AgentPrompt) -> bool {
        if s.task.status != AgentStatus::Running {
            return false;
        }
        let Some(live) = self.live.lock().clone().filter(|l| l.capabilities.steer && !l.peer.is_closed()) else {
            return false;
        };
        (prompt.images.is_empty() || live.capabilities.images) && steer_method(&live.init).is_some()
    }

    /// Adds `prompt` to the running turn when the agent takes that; gives it back otherwise.
    /// `now` asks the agent to take it at once instead of at its next step. An agent that
    /// says the message waits for it keeps it in `steering` until it reports taking it.
    pub(crate) async fn steer(self: &Arc<Self>, prompt: AgentPrompt, now: bool) -> Result<(), AgentPrompt> {
        let live = self.live.lock().clone().filter(|l| l.capabilities.steer && !l.peer.is_closed());
        let provider = self.state.lock().task.provider.clone();
        let cursor = self.shared.base_id(&provider) == "cursor";
        let running = {
            let s = self.state.lock();
            let turn_active = self.prompt_sent.load(Ordering::Acquire) || s.autonomous == AutonomousTurn::Running;
            // During Cursor backoff the ACP turn has already ended. Send Now must
            // cancel the wait and dispatch the new prompt as a turn of its own.
            s.busy && s.task.status == AgentStatus::Running && turn_active && !(cursor && s.task.retry.is_some())
        };
        let Some((live, method)) = live
            .filter(|l| running && (prompt.images.is_empty() || l.capabilities.images))
            .and_then(|l| steer_method(&l.init).map(|m| (l, m)))
        else {
            return Err(prompt);
        };
        let content = self.content(&live, &prompt).await;
        let mut params = json!({ "sessionId": live.session, "prompt": content });
        // In `steering` before the request: the agent may report taking it before it answers.
        let id = steer_waits(&live.init).then(|| {
            let item =
                AgentQueued { id: uuid::Uuid::new_v4().simple().to_string(), prompt: prompt.clone(), scheduled: None };
            params["id"] = json!(item.id);
            let id = item.id.clone();
            let mut s = self.state.lock();
            s.steers_unconfirmed.insert(id.clone());
            s.task.steering.push(item);
            id
        });
        if now {
            params["now"] = json!(true);
        }
        let sent: Result<Value, RpcError> = live.peer.request(method, params, None).await;
        // `_session/steering` answers with an outcome: only `injected` joined the turn
        // (`promptRequired`: no turn is running any more).
        let sent = match sent {
            Ok(reply) => match reply.get("outcome").and_then(Value::as_str) {
                None | Some("injected") => Ok(reply.get("waits").and_then(Value::as_bool) == Some(true)),
                Some(outcome) => Err(reply.get("reason").and_then(Value::as_str).unwrap_or(outcome).to_owned()),
            },
            Err(e) => Err(e.to_string()),
        };
        let Some(id) = id else {
            return match sent {
                Ok(_) => {
                    self.push_steered(prompt);
                    Ok(())
                }
                Err(e) => {
                    // The turn ended meanwhile: the message waits for the next one instead.
                    tracing::debug!("agent task {}: steering failed: {e}", self.id);
                    Err(prompt)
                }
            };
        };
        {
            let mut s = self.state.lock();
            s.steers_unconfirmed.remove(&id);
            // Settled meanwhile: taken, or dropped into the queue.
            let Some(index) = s.task.steering.iter().position(|item| item.id == id) else { return Ok(()) };
            if sent == Ok(true) {
                drop(s);
                self.persist();
                self.emit_task();
                return Ok(());
            }
            s.task.steering.remove(index);
        }
        match sent {
            Ok(_) => {
                self.push_steered(prompt);
                Ok(())
            }
            Err(e) => {
                tracing::debug!("agent task {}: steering failed: {e}", self.id);
                Err(prompt)
            }
        }
    }

    /// Asks the agent to take waiting message `id` at once. An agent that can't is stopped,
    /// and the message is sent next unless the agent took it meanwhile.
    pub(crate) async fn steer_now(self: &Arc<Self>, id: &str) {
        let live = self.live.lock().clone().filter(|l| !l.peer.is_closed());
        let taken: Result<Value, String> = match live {
            Some(live) => live
                .peer
                .request(STEER_NOW_METHOD, json!({ "sessionId": live.session, "id": id }), None)
                .await
                .map_err(|e| e.to_string()),
            None => Err("the agent is not running".into()),
        };
        let Err(e) = taken else { return };
        {
            let mut s = self.state.lock();
            // Taken or dropped meanwhile.
            if !s.task.steering.iter().any(|item| item.id == id) {
                return;
            }
            tracing::debug!("agent task {}: sending a steered message now failed: {e}", self.id);
            s.steer_sent_now = Some(id.to_owned());
        }
        self.send_now.store(true, Ordering::Release);
        self.cancel();
    }

    /// Settles waiting message `id`: taken, it joins the conversation here; dropped, it
    /// waits in the queue for the user.
    pub(in crate::task) fn settle_steer(self: &Arc<Self>, id: &str, taken: bool) -> bool {
        let prompt = {
            let mut s = self.state.lock();
            let Some(index) = s.task.steering.iter().position(|item| item.id == id) else { return false };
            if taken {
                Some(s.task.steering.remove(index).prompt)
            } else {
                s.requeue_steered(index);
                None
            }
        };
        if let Some(prompt) = prompt {
            self.push_steered(prompt);
        }
        self.emit_task();
        true
    }

    /// Adds a message the agent took into its running turn to the conversation.
    fn push_steered(self: &Arc<Self>, prompt: AgentPrompt) {
        let attachments = prompt
            .files
            .iter()
            .map(|f| file_name(&f.0))
            .chain(prompt.images.iter().map(|i| i.name.clone().unwrap_or_else(|| "image".into())))
            .collect();
        self.push_entry(AgentEntry::User {
            text: prompt.text,
            attachments,
            images: prompt.images,
            sent_ms: Some(now_ms()),
            done_ms: None,
            steered: true,
            recovery: None,
            retry_attempt: None,
            turn_summary: None,
        });
    }
}

/// Whether the agent's steer reply may say the message waits for it, with `_openidea/steer_taken`
/// or `_openidea/steer_dropped` naming the request's `id` later.
pub(crate) fn steer_waits(init: &acp::Negotiated) -> bool {
    init.meta("/openidea/steerWaits").and_then(Value::as_bool) == Some(true)
}

/// The method that adds a message to the running turn: OpenIDEA's own, or the
/// `_session/steering` extension an agent advertises in the response's top-level `_meta`
/// (OMP).
pub(in crate::task) fn steer_method(init: &acp::Negotiated) -> Option<&'static str> {
    let supported = |v: Option<&Value>| v.and_then(Value::as_bool) == Some(true);
    if supported(init.meta("/openidea/steer")) {
        Some("_openidea/steer")
    } else if supported(init.meta.as_ref().and_then(|m| m.pointer("/steering/supported"))) {
        Some("_session/steering")
    } else {
        None
    }
}
