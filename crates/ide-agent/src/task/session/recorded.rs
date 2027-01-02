//! Loading the history of a session recorded elsewhere, in the background.

use crate::manager::shared::MAX_HISTORY_LOADS;
use crate::task::Task;
use crate::task::session::open::OpenFor;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Below the time a user waits for a conversation to open.
pub(crate) const HISTORY_LOAD_WAIT: Duration = Duration::from_secs(15);

/// Reads this soon after a failed load get its error instead of starting the agent again.
pub(crate) const HISTORY_RETRY_AFTER: Duration = Duration::from_secs(1);

const RESTRICTED_HISTORY: &str =
    "Project is in Restricted Mode. Trust the project to let the agent load this conversation.";

/// Agents whose recorded sessions can become tasks (import, fork).
pub(crate) const RECORDED_SESSION_AGENTS: [&str; 4] = ["claude", "codex", "copilot", "jcode"];

impl Task {
    /// Opens the recorded session in the background, once per run: its replay shows the history
    /// before a first message (#312).
    pub(crate) fn load_recorded_session(self: &Arc<Self>, epoch: u64) {
        let started = self.recorded_load.send_if_modified(|load| {
            let start = *load == RecordedLoad::NotStarted;
            if start {
                *load = RecordedLoad::Running;
            }
            start
        });
        if !started {
            return;
        }
        let task = self.clone();
        let slots = self.shared.history_loads.clone();
        self.shared.runtime.spawn(async move {
            // Every load runs an agent process with its MCP servers: a batch of them takes turns.
            let slot = slots.running.acquire().await;
            // Reading a conversation is allowed in Restricted Mode, starting the agent for it is not. Trust may
            // also have been taken back while this load waited for its turn.
            let loaded = match task.check_dispatch_trust() {
                Ok(()) => task.ensure_session_for(epoch, OpenFor::History).await,
                Err(_) => Err(RESTRICTED_HISTORY.to_owned()),
            };
            let end = match loaded {
                Ok(_) => {
                    task.mark_context_usage_stale();
                    task.refresh_context_usage(epoch);
                    task.release_when_idle();
                    // Kept until their release, the processes of a batch would still pile up.
                    let oldest = {
                        let mut kept = slots.kept.lock();
                        kept.push_back((Arc::downgrade(&task), task.turns.load(Ordering::Acquire)));
                        if kept.len() > MAX_HISTORY_LOADS { kept.pop_front() } else { None }
                    };
                    if let Some((oldest, turn)) = oldest
                        && let Some(oldest) = oldest.upgrade()
                    {
                        oldest.stop_idle_agent(epoch, || oldest.turns.load(Ordering::Acquire) != turn).await;
                    }
                    RecordedLoad::Done
                }
                Err(e) => {
                    tracing::warn!("agent task {}: loading its recorded session failed: {e}", task.id);
                    RecordedLoad::Failed(e, std::time::Instant::now())
                }
            };
            drop(slot);
            task.recorded_load.send_replace(end);
        });
    }

    /// Loads the history of a task that holds a recorded session without it, or joins the load
    /// under way, and waits for it up to `wait`. An earlier failure is tried again, but not the one
    /// that just happened: clearing what it replayed makes the UI read the conversation again.
    pub(crate) async fn load_missing_history(self: &Arc<Self>, epoch: u64, wait: Duration) -> Result<(), String> {
        if !self.adopts_replay() {
            return Ok(());
        }
        if self.lacks_recorded_history() {
            self.recorded_load.send_if_modified(|load| {
                if matches!(load, RecordedLoad::Failed(_, at) if at.elapsed() >= HISTORY_RETRY_AFTER) {
                    *load = RecordedLoad::NotStarted;
                }
                false
            });
            self.load_recorded_session(epoch);
        }
        let mut load = self.recorded_load.subscribe();
        let deadline = tokio::time::Instant::now() + wait;
        while *load.borrow_and_update() == RecordedLoad::Running {
            // A message sent meanwhile shows at once.
            if self.state.lock().busy || tokio::time::Instant::now() >= deadline {
                return Ok(());
            }
            let _ = tokio::time::timeout(Duration::from_millis(200), load.changed()).await;
        }
        let end = load.borrow().clone();
        match end {
            RecordedLoad::Failed(e, _) if self.lacks_recorded_history() => Err(e),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum RecordedLoad {
    NotStarted,
    Running,
    Done,
    Failed(String, std::time::Instant),
}
