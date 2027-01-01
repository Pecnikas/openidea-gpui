//! Stopping an agent that has nothing to do, or whose settings changed.

use crate::model::AgentStatus;
use crate::task::Task;
use crate::task::state::AutonomousTurn;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// An agent idle this long after its turn is stopped when it can reload its session
/// (`session/load`): the next message starts it again where it left off.
pub(crate) const IDLE_RELEASE: Duration = Duration::from_secs(5 * 60);

impl Task {
    /// Whether a settings change queued a recycle that can proceed now.
    pub(in crate::task) fn has_pending_recycle(&self) -> bool {
        let pending = [&self.mcp_reload_pending, &self.skills_reload_pending, &self.memory_reload_pending];
        pending.iter().any(|p| p.load(Ordering::Acquire))
            && self.state.lock().background_tasks.is_empty()
            && self.permissions.lock().is_empty()
    }

    /// Recycles the session for a settings change that came while the agent worked, unless
    /// something of it still does.
    pub(in crate::task) fn recycle_if_pending(&self) -> bool {
        let recycle = self.has_pending_recycle();
        if recycle {
            self.recycle_resumable_session();
        }
        recycle
    }

    /// Recycles `expected_session` only if no new turn, autonomous wake, rollback, archive, or
    /// live config switch took over while an async pre-recycle snapshot awaited on the session.
    pub(in crate::task) fn recycle_if_still_idle(
        &self,
        expected_turn: u64,
        expected_ctx_epoch: u64,
        expected_session: &str,
    ) -> bool {
        let pending = [&self.mcp_reload_pending, &self.skills_reload_pending, &self.memory_reload_pending];
        let live = {
            let mut live = self.live.lock();
            let mut s = self.state.lock();
            if s.busy
                || s.task.status == AgentStatus::Archived
                || s.autonomous != AutonomousTurn::Idle
                || self.turns.load(Ordering::Acquire) != expected_turn
                || s.context_usage_epoch != expected_ctx_epoch
                || !s.background_tasks.is_empty()
                || !self.permissions.lock().is_empty()
                || !pending.iter().any(|p| p.load(Ordering::Acquire))
            {
                return false;
            }
            let matching =
                live.as_ref().is_some_and(|l| l.resumable && !l.peer.is_closed() && l.session == expected_session);
            if !matching {
                return false;
            }
            for flag in pending {
                flag.store(false, Ordering::Release);
            }
            s.idle_since = None;
            live.take()
        };
        if let Some(live) = live {
            tracing::debug!("agent task {}: recycling idle resumable session", self.id);
            live.peer.kill();
            self.cancel_permissions();
            self.clear_shown_background();
        }
        true
    }

    /// Drops an idle resumable live session so the next turn reloads it.
    pub(crate) fn recycle_resumable_session(&self) {
        self.mcp_reload_pending.store(false, Ordering::Release);
        self.skills_reload_pending.store(false, Ordering::Release);
        self.memory_reload_pending.store(false, Ordering::Release);
        let live = {
            let mut live = self.live.lock();
            if live.as_ref().is_some_and(|l| l.resumable && !l.peer.is_closed()) { live.take() } else { None }
        };
        if let Some(live) = live {
            self.state.lock().idle_since = None;
            tracing::debug!("agent task {}: recycling idle resumable session", self.id);
            live.peer.kill();
            self.cancel_permissions();
            self.clear_shown_background();
        }
    }

    /// Stops the agent's process once the task has stayed idle for [`IDLE_RELEASE`], so
    /// finished tasks don't keep an agent (and what it started) running. Only an agent that
    /// reloads its session: the next message starts it again with the conversation intact.
    /// A turn's background tasks outlive it: the release waits for the last one, and the
    /// delay runs again once the agent reports it done.
    pub(crate) fn release_when_idle(self: &Arc<Self>) {
        let since = std::time::Instant::now();
        {
            let mut state = self.state.lock();
            if state.busy || state.task.status == AgentStatus::Archived {
                return;
            }
            state.idle_since = if state.background_tasks.is_empty() { Some(since) } else { None };
        }
        self.schedule_idle_release(false);
    }

    fn schedule_idle_release(self: &Arc<Self>, use_existing_since: bool) {
        if !self.live.lock().as_ref().is_some_and(|l| l.resumable && !l.peer.is_closed()) {
            self.idle_epoch.fetch_add(1, Ordering::AcqRel);
            return;
        }
        let delay = self.shared.idle_release_delay();
        self.schedule_idle_release_with(delay, use_existing_since, None);
    }

    pub(crate) fn schedule_idle_release_with(
        self: &Arc<Self>,
        delay: Option<Duration>,
        use_existing_since: bool,
        expected_epoch: Option<u64>,
    ) {
        let Some(delay) = delay else {
            // Disabling idle release voids any pending timer even if the task is transiently busy.
            self.idle_epoch.fetch_add(1, Ordering::AcqRel);
            return;
        };
        let wait = {
            let state = self.state.lock();
            if state.busy || state.task.status == AgentStatus::Archived {
                // Leave `idle_epoch` untouched while transiently busy (e.g. `checkout_branch`):
                // active turns bump `turns` and reschedule on completion; non-turn guards keep
                // their existing timer, which re-reads the updated delay on wakeup.
                return;
            }
            if !state.background_tasks.is_empty() {
                delay
            } else if use_existing_since {
                match state.idle_since {
                    Some(since) => delay.saturating_sub(since.elapsed()),
                    None => delay,
                }
            } else {
                delay
            }
        };
        if !self.live.lock().as_ref().is_some_and(|l| l.resumable && !l.peer.is_closed()) {
            return;
        }
        let epoch = match expected_epoch {
            Some(prev) => {
                if self.idle_epoch.compare_exchange(prev, prev + 1, Ordering::AcqRel, Ordering::Acquire).is_err() {
                    return;
                }
                prev + 1
            }
            None => self.idle_epoch.fetch_add(1, Ordering::AcqRel) + 1,
        };
        let turn = self.turns.load(Ordering::Acquire);
        let shutdown = self.shared.shutdown_epoch();
        let task = Arc::downgrade(self);
        self.shared.runtime.spawn(async move {
            if !wait.is_zero() {
                tokio::time::sleep(wait).await;
            }
            let Some(task) = task.upgrade() else { return };
            let is_stale = || {
                task.shared.shut_down_since(shutdown)
                    || task.turns.load(Ordering::Acquire) != turn
                    || task.idle_epoch.load(Ordering::Acquire) != epoch
            };
            if is_stale() {
                return;
            }
            let Some(current_delay) = task.shared.idle_release_delay() else { return };
            if is_stale() {
                return;
            }
            let (busy, archived, waiting, since) = {
                let s = task.state.lock();
                (s.busy, s.task.status == AgentStatus::Archived, !s.background_tasks.is_empty(), s.idle_since)
            };
            if busy || archived || !task.permissions.lock().is_empty() || is_stale() {
                return;
            }
            // Stopping now would orphan what the agent still runs in the background: its
            // result would never reach the conversation. Wait for the last task; when it
            // is done, its report voids this schedule and starts the delay over.
            if waiting && task.live.lock().as_ref().is_some_and(|l| l.resumable && !l.peer.is_closed()) {
                tracing::debug!("agent task {}: idle, waiting for its background tasks", task.id);
                task.schedule_idle_release_with(Some(current_delay), false, Some(epoch));
                return;
            }
            if let Some(since) = since {
                let remaining = current_delay.saturating_sub(since.elapsed());
                if !remaining.is_zero() {
                    task.schedule_idle_release_with(Some(current_delay), true, Some(epoch));
                    return;
                }
            }
            task.stop_idle_agent(shutdown, is_stale).await;
        });
    }

    /// Stops the process of an idle agent that reloads its session with the next message.
    pub(super) async fn stop_idle_agent(self: &Arc<Self>, shutdown: u64, is_stale: impl Fn() -> bool) {
        let candidate = {
            let live = self.live.lock();
            let state = self.state.lock();
            if is_stale()
                || state.busy
                || state.task.status == AgentStatus::Archived
                || !state.background_tasks.is_empty()
                || !self.permissions.lock().is_empty()
            {
                None
            } else {
                live.as_ref()
                    .filter(|l| l.resumable && !l.peer.is_closed())
                    .cloned()
                    .map(|l| (l, state.context_usage_epoch))
            }
        };
        let Some((candidate, candidate_ctx_epoch)) = candidate else { return };
        // Read while `self.live` is still published, so a concurrent shutdown, deletion or prompt still sees and owns
        // the live process.
        if candidate.capabilities.context_usage {
            self.capture_context_usage(&candidate, shutdown).await;
        }
        let (live, reschedule) = {
            let mut live = self.live.lock();
            let mut state = self.state.lock();
            if is_stale()
                || state.busy
                || state.task.status == AgentStatus::Archived
                || !state.background_tasks.is_empty()
                || !self.permissions.lock().is_empty()
            {
                (None, false)
            } else if state.context_usage_epoch != candidate_ctx_epoch {
                // A native rollback or live model/context-tier change happened during capture;
                // keep the live session up so its replacement refresh can finish, then release on
                // a fresh idle window.
                (None, true)
            } else if live
                .as_ref()
                .is_some_and(|l| l.resumable && !l.peer.is_closed() && l.session == candidate.session)
            {
                state.idle_since = None;
                (live.take(), false)
            } else {
                (None, false)
            }
        };
        if reschedule {
            self.release_when_idle();
            return;
        }
        if let Some(live) = live {
            tracing::debug!("agent task {}: idle, stopping the agent until the next message", self.id);
            live.peer.end_children();
            live.peer.kill();
            self.clear_shown_background();
        }
    }
}
