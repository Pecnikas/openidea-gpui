//! Loading a saved session: sign-in, a slow start and a second writer.

use crate::acp;
use crate::providers::provider;
use crate::task::Task;
use crate::task::session::recorded::{RECORDED_SESSION_AGENTS, RecordedLoad};
use ide_jsonrpc::RpcError;
use serde_json::{Value, json};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// A session open can arrive before the agent finishes activating its plugins and MCP
/// servers (OpenCode: "Location plugins did not finish activating"). That is a transient
/// startup race. The window bounds the session-open requests and the waits between them.
pub(crate) const WARMUP_WINDOW: Duration = Duration::from_secs(30);

/// First wait before retrying a session open the agent answered with "still starting up".
pub(crate) const WARMUP_DELAY: Duration = Duration::from_millis(500);

/// Backoff cap between those startup retries.
const WARMUP_MAX_DELAY: Duration = Duration::from_secs(4);

/// Backoff delays before retrying a Codex `session/load` that failed with
/// `already has an active writer` (for example while a previous `codex app-server`
/// is still shutting down or another idle local task just released the thread).
pub(crate) const WRITER_CONFLICT_RETRY_DELAYS: [Duration; 3] =
    [Duration::from_millis(150), Duration::from_millis(300), Duration::from_millis(600)];

impl Task {
    /// Runs `method` and, on an auth error, tries the agent's own ACP `authenticate` once before retrying.
    /// A session open that lands while the agent is still activating its plugins fails with a
    /// retryable "service unavailable" (see [`acp::service_warming_up`]); waits that out with
    /// backoff rather than failing the task over a startup race.
    pub(super) async fn request_with_auth(
        &self,
        peer: &acp::Conn,
        init: &acp::Negotiated,
        tried_auth: &mut bool,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        let mut deadline = tokio::time::Instant::now() + WARMUP_WINDOW;
        let mut delay = WARMUP_DELAY;
        loop {
            let result = tokio::time::timeout_at(deadline, peer.request(method, &params, None))
                .await
                .unwrap_or(Err(RpcError::Timeout));
            let Err(error) = &result else {
                return result;
            };
            if !*tried_auth
                && let RpcError::Server { code, message, .. } = error
                && acp::auth_required(*code, message)
                && let Some(method_id) = init.agent_auth_method()
            {
                *tried_auth = true;
                let auth = peer.request::<_, Value>("authenticate", json!({ "methodId": method_id }), None);
                match tokio::time::timeout(WARMUP_WINDOW, auth).await.unwrap_or(Err(RpcError::Timeout)) {
                    Ok(_) => {
                        deadline = tokio::time::Instant::now() + WARMUP_WINDOW;
                        delay = WARMUP_DELAY;
                        continue;
                    }
                    Err(e) => tracing::debug!(task = %self.id, method_id, error = %e, "agent authenticate failed"),
                }
                return result;
            }
            if !acp::service_warming_up(error) || peer.is_closed() || tokio::time::Instant::now() + delay >= deadline {
                return result;
            }
            tracing::info!(task = %self.id, method, "agent still starting up; retrying session open in {delay:?}");
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(WARMUP_MAX_DELAY);
        }
    }

    /// Releases any idle local Codex peer in this manager that still holds `session_id`
    /// (for example another task whose idle-release timer has not fired yet), so this
    /// task can take over the thread's writer lock without disturbing busy tasks.
    pub(crate) fn release_idle_codex_writer(&self, session_id: &str) -> usize {
        let Some(tasks_map) = self.shared.all_tasks.get().and_then(Weak::upgrade) else {
            return 0;
        };
        let others: Vec<Arc<Task>> = {
            let map = tasks_map.read();
            map.values().filter(|t| t.id != self.id).cloned().collect()
        };
        let mut released = 0;
        for other in others {
            let stale = {
                let mut live = other.live.lock();
                let state = other.state.lock();
                if state.busy
                    || !state.background_tasks.is_empty()
                    || !other.permissions.lock().is_empty()
                    || !live.as_ref().is_some_and(|l| {
                        l.driver == provider::Driver::Codex
                            && l.session == session_id
                            && l.resumable
                            && !l.peer.is_closed()
                    })
                {
                    None
                } else {
                    live.take()
                }
            };
            if let Some(live) = stale {
                tracing::info!(
                    "agent task {}: releasing idle Codex session {} held by task {} before retrying session/load",
                    self.id,
                    session_id,
                    other.id
                );
                live.peer.kill();
                other.clear_shown_background();
                released += 1;
            }
        }
        released
    }

    /// Loads a saved session, recovering from transient Codex `already has an active writer`
    /// conflicts by releasing any idle local task holding the same thread and retrying with
    /// bounded backoff while an exiting `codex app-server` releases its lock.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn load_session_with_recovery(
        self: &Arc<Self>,
        peer: &acp::Conn,
        init: &acp::Negotiated,
        tried_auth: &mut bool,
        driver: provider::Driver,
        session_id: &str,
        params: Value,
        clear_replayed: bool,
        epoch: u64,
    ) -> Result<Value, RpcError> {
        let mut result = self.request_with_auth(peer, init, tried_auth, "session/load", params.clone()).await;
        let Err(ref error) = result else {
            return result;
        };
        if !is_codex_writer_conflict(driver, error) {
            return result;
        }
        for (attempt, delay) in WRITER_CONFLICT_RETRY_DELAYS.iter().copied().enumerate() {
            let released = self.release_idle_codex_writer(session_id);
            if self.shared.shut_down_since(epoch) || peer.is_closed() {
                return result;
            }
            tracing::info!(
                task = %self.id,
                session = session_id,
                attempt = attempt + 1,
                released,
                "Codex session/load hit active writer conflict; retrying in {delay:?}"
            );
            tokio::time::sleep(delay).await;
            if self.shared.shut_down_since(epoch) || peer.is_closed() {
                return result;
            }
            if clear_replayed {
                self.take_entries();
            }
            result = self.request_with_auth(peer, init, tried_auth, "session/load", params.clone()).await;
            match &result {
                Ok(_) => {
                    tracing::info!(
                        task = %self.id,
                        session = session_id,
                        attempt = attempt + 1,
                        "Codex session/load recovered after active writer conflict"
                    );
                    return result;
                }
                Err(err) if !is_codex_writer_conflict(driver, err) => return result,
                Err(_) => {}
            }
        }
        result
    }

    /// A task holding a recorded session but none of its history (an import whose load failed or
    /// was cut short) that is idle and not yet loading it in this run.
    pub(crate) fn awaits_recorded_history(&self) -> bool {
        *self.recorded_load.borrow() == RecordedLoad::NotStarted && self.lacks_recorded_history()
    }

    pub(super) fn lacks_recorded_history(&self) -> bool {
        if !self.adopts_replay() || self.live.lock().is_some() {
            return false;
        }
        let provider = self.state.lock().task.provider.clone();
        let base = self.shared.base_id(&provider);
        let s = self.state.lock();
        !s.busy
            && s.session_id.is_some()
            && s.pending_native_fork.is_none()
            // An import from an agent's own list keeps the title it had there.
            && (RECORDED_SESSION_AGENTS.contains(&base.as_str()) || s.title_renamed)
    }
}

pub(crate) fn is_codex_writer_conflict(driver: provider::Driver, error: &RpcError) -> bool {
    driver == provider::Driver::Codex
        && matches!(error, RpcError::Server { message, .. } if message.contains("already has an active writer"))
}
