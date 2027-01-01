//! The ACP client side of a task's connection.

use super::{Task, now_ms};
use crate::acp::openidea::{STEER_DROPPED_NOTIFICATION, STEER_TAKEN_NOTIFICATION, WARNING_NOTIFICATION};
use crate::conversation::Conversation;
use crate::model::AgentEntry;
use ide_jsonrpc::{Handler, codes};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::Value;

use std::sync::{Arc, Weak};

/// Answers the agent's requests on behalf of one task.
pub(crate) struct Client {
    task: Weak<Task>,
    /// The connection that sent a delayed update may already have been replaced.
    limits_generation: u64,
    epoch: u64,
    pub(super) opening_config: Mutex<Option<OpeningConfig>>,
    /// A manual reread must not publish partial entries or clear the original on failure.
    pub(super) refresh: Mutex<Option<(String, bool, Conversation)>>,
}

/// Config replays belong to the candidate connection until its model and settings are confirmed.
pub(super) struct OpeningConfig {
    session: String,
    pub(super) options: Option<Value>,
}

impl Client {
    pub(crate) fn new(task: &Arc<Task>, epoch: u64, opening_session: Option<&str>) -> Arc<Self> {
        Arc::new(Self {
            task: Arc::downgrade(task),
            limits_generation: task.shared.limits_generation(&task.state.lock().task.provider),
            epoch,
            refresh: Mutex::new(None),
            opening_config: Mutex::new(
                opening_session.map(|id| OpeningConfig { session: id.to_owned(), options: None }),
            ),
        })
    }

    pub(super) fn take_opening_config(&self) -> Option<Value> {
        self.opening_config.lock().as_mut()?.options.take()
    }
}

impl Handler for Client {
    fn on_notification(&self, method: &str, params: Value) {
        if matches!(method, STEER_TAKEN_NOTIFICATION | STEER_DROPPED_NOTIFICATION) {
            if let Some(task) = self.task.upgrade()
                && !task.shared.shut_down_since(self.epoch)
                && let Some(id) = params.get("id").and_then(Value::as_str)
                && task.settle_steer(id, method == STEER_TAKEN_NOTIFICATION)
            {
                task.persist();
            }
            return;
        }
        if method == WARNING_NOTIFICATION {
            if let Some(task) = self.task.upgrade()
                && !task.shared.shut_down_since(self.epoch)
                && let Some(message) = params.get("message").and_then(Value::as_str).filter(|s| !s.trim().is_empty())
            {
                task.push_entry(AgentEntry::Error { message: message.to_owned(), warning: true });
                task.persist_soon_for_epoch(self.epoch);
            }
            return;
        }
        // The agent took a request back: ACP's `$/cancel_request`, or `$/cancelRequest` as a
        // `Peer` sends it (the native drivers' side of their connection).
        let withdrawn = match method {
            "$/cancel_request" => params.get("requestId"),
            "$/cancelRequest" => params.get("id"),
            _ => None,
        };
        if let Some(rpc_id) = withdrawn {
            if let Some(task) = self.task.upgrade() {
                task.withdraw(rpc_id);
            }
            return;
        }
        if method == "session/update"
            && let (Some(task), Some(update)) = (self.task.upgrade(), params.get("update"))
        {
            if task.shared.shut_down_since(self.epoch) {
                return;
            }
            if update.get("sessionUpdate").and_then(Value::as_str) == Some("config_option_update")
                && let Some(opening) = self.opening_config.lock().as_mut()
            {
                if params.get("sessionId").and_then(Value::as_str) == Some(opening.session.as_str()) {
                    opening.options = Some(update.clone());
                }
                return;
            }
            let kind = update["sessionUpdate"].as_str().unwrap_or_default();
            let session = params["sessionId"].as_str();
            if let Some((parent, cursor, history)) = self.refresh.lock().as_mut() {
                let owner = history.owner(session);
                if (session != Some(parent.as_str()) && owner.is_none()) || history.drops_update(session, kind, update)
                {
                    return;
                }
                if *cursor && history.orphan_cursor_update(session, kind, update) {
                    return;
                }
                history.apply_replayed(session, update, now_ms());
                return;
            }
            task.on_update_for_epoch(
                params.get("sessionId").and_then(Value::as_str),
                update,
                self.epoch,
                self.limits_generation,
            );
        }
    }

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        let task = self.task.upgrade().ok_or((codes::INTERNAL_ERROR, "task closed".to_owned()))?;
        match method {
            "session/request_permission" => Ok(task.ask_permission(&params, None, self.epoch)),
            "elicitation/create" => {
                task.elicit(&params, None, None, self.epoch).map_err(|e| (codes::INVALID_PARAMS, e))
            }
            _ => Err((codes::METHOD_NOT_FOUND, format!("unsupported method {method}"))),
        }
    }

    fn on_request_raw(&self, method: &str, params: Value, raw: &[u8]) -> Result<Value, (i64, String, Option<Value>)> {
        if !matches!(method, "session/request_permission" | "elicitation/create") {
            return self.on_request_with_data(method, params);
        }
        let task = self.task.upgrade().ok_or((codes::INTERNAL_ERROR, "task closed".to_owned(), None))?;
        let rpc_id = request_id(raw);
        if method == "session/request_permission" {
            return Ok(task.ask_permission(&params, rpc_id, self.epoch));
        }
        task.elicit(&params, Some(raw), rpc_id, self.epoch).map_err(|e| (codes::INVALID_PARAMS, e, None))
    }
}

/// The JSON-RPC id of request `raw`, as the agent sent it.
fn request_id(raw: &[u8]) -> Option<Value> {
    #[derive(Deserialize)]
    struct Request {
        id: Value,
    }
    serde_json::from_slice::<Request>(raw).ok().map(|request| request.id)
}
