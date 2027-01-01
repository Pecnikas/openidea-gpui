//! Background terminals.

use super::{CodexShim, ResponseError, TERMINAL_CLEAN, TERMINAL_POLL, str_param, translate};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

impl CodexShim {
    /// Follows the background terminals of `session` and its subagents until none runs:
    /// codex keeps them running after the turn that started them.
    pub(super) fn watch_terminals(self: &Arc<Self>, session: &str) {
        {
            let mut state = self.state.lock();
            if state.gone {
                return;
            }
            let Some(t) = state.threads.get_mut(session) else { return };
            if t.watching {
                t.relist = true;
                return;
            }
            t.watching = true;
        }
        let (shim, session) = (self.clone(), session.to_owned());
        self.runtime.spawn(async move {
            loop {
                let running = shim.list_terminals(&session).await;
                let relist = {
                    let mut state = shim.state.lock();
                    let Some(t) = state.threads.get_mut(&session) else { return };
                    let relist = std::mem::take(&mut t.relist);
                    if !relist && !running {
                        t.watching = false;
                        return;
                    }
                    relist
                };
                if !relist {
                    tokio::time::sleep(TERMINAL_POLL).await;
                }
            }
        });
    }

    /// Reports the running background terminals of `session` and its subagents as the
    /// session's background tasks; whether any runs. A codex without the (experimental)
    /// listing has none to report.
    async fn list_terminals(&self, session: &str) -> bool {
        let threads: Vec<String> = {
            let state = self.state.lock();
            let children = state.threads.iter().filter(|(_, t)| t.parent.as_deref() == Some(session));
            std::iter::once(session.to_owned()).chain(children.map(|(id, _)| id.clone())).collect()
        };
        let mut terminals = HashMap::new();
        let mut tasks = Vec::new();
        for thread in &threads {
            let listed = match self.terminals_of(thread).await {
                Ok(listed) => listed,
                Err(e) => {
                    tracing::debug!("codex: listing the background terminals of {thread}: {}", e.message);
                    continue;
                }
            };
            for (process, description) in listed {
                let id = if thread == session { process.clone() } else { format!("{thread}:{process}") };
                tasks.push(json!({ "task_id": id, "task_type": "local_bash", "description": description }));
                terminals.insert(id, (thread.clone(), process));
            }
        }
        let running = !tasks.is_empty();
        let changed = {
            let mut state = self.state.lock();
            let Some(t) = state.threads.get_mut(session) else { return false };
            t.terminals = terminals;
            let changed = t.shown_tasks != tasks;
            if changed {
                t.shown_tasks = tasks.clone();
            }
            changed
        };
        if changed {
            self.emit(
                session,
                json!({ "sessionUpdate": crate::acp::openidea::BACKGROUND_TASKS_UPDATE, "tasks": tasks }),
            );
        }
        running
    }

    /// The running background terminals of `thread`, as `(processId, description)`.
    async fn terminals_of(&self, thread: &str) -> Result<Vec<(String, String)>, ResponseError> {
        let mut all = Vec::new();
        let mut cursor = Value::Null;
        let mut seen = HashSet::new();
        loop {
            let page =
                self.call("thread/backgroundTerminals/list", json!({ "threadId": thread, "cursor": cursor })).await?;
            all.extend(translate::background_terminals(&page));
            match page.get("nextCursor").and_then(Value::as_str) {
                Some(next) if !next.is_empty() && seen.insert(next.to_owned()) => cursor = json!(next),
                _ => return Ok(all),
            }
        }
    }

    /// `_openidea/stop_task`: stops one background terminal.
    pub(super) async fn stop_task(&self, params: &Value) -> Result<Value, ResponseError> {
        let session = str_param(params, "sessionId")?;
        let task = str_param(params, "taskId")?;
        let known = self.state.lock().threads.get(session).and_then(|t| t.terminals.get(task).cloned());
        let (thread, process) = known.unwrap_or_else(|| (session.to_owned(), task.to_owned()));
        self.call("thread/backgroundTerminals/terminate", json!({ "threadId": thread, "processId": process })).await?;
        self.list_terminals(session).await;
        Ok(json!({}))
    }

    /// Stops the background terminals of `threads`; a codex without the (experimental)
    /// method has none.
    pub(super) async fn clean_terminals(&self, threads: &[String]) {
        if threads.is_empty() || self.state.lock().gone {
            return;
        }
        let clean = async {
            for thread in threads {
                if let Err(e) = self.call("thread/backgroundTerminals/clean", json!({ "threadId": thread })).await {
                    tracing::debug!("codex: stopping the background terminals of {thread}: {}", e.message);
                }
            }
        };
        if tokio::time::timeout(TERMINAL_CLEAN, clean).await.is_err() {
            tracing::warn!("codex: stopping the background terminals timed out");
        }
    }
}
