//! Stopping the turn, its subagents and the agent process.

use super::{Live, Task};
use crate::acp;
use crate::conversation::Session;
use crate::model::AgentStatus;
use crate::task::state::TaskState;
use serde_json::json;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Notifications are delivered on their own thread: the last `session/update`s of a turn
/// can trail its `session/prompt` response by this much.
pub(crate) const TURN_GRACE: Duration = Duration::from_millis(100);

/// How long deleting a task waits for its agent to exit before removing the worktree.
pub(crate) const EXIT_WAIT: Duration = Duration::from_secs(5);

impl Task {
    /// Settles what the task's ended turn left open (see [`Conversation::end_turn`]). Its own
    /// requests are answered as cancelled; a subagent's stay open while the subagent works.
    pub(super) fn end_turn(&self, s: &mut TaskState, done: Option<f64>) -> Vec<(Session, usize)> {
        let mut pending = self.permissions.lock();
        for (_, request) in pending.extract_if(|_, r| r.session.is_none()) {
            let _ = request.reply.send(None);
        }
        let open: HashSet<u32> = pending.keys().copied().collect();
        drop(pending);
        self.prompt_sent.store(false, Ordering::Release);
        s.history.conversation.end_turn(done, &open)
    }

    pub(crate) fn cancel_explicit(self: &Arc<Self>) {
        let in_turn = {
            let s = self.state.lock();
            if s.busy {
                // Under the lock: the turn's end takes it there before it releases the task.
                self.explicit_stop.store(true, Ordering::Release);
                self.send_now.store(false, Ordering::Release);
            }
            s.busy
        };
        if in_turn || !self.end_subagents(false) {
            self.cancel();
        }
    }

    /// Ends the subagents that go on after the turn, which `session/cancel` leaves at work, with
    /// their session: the next message loads it again. False when there are none, or when the
    /// agent can't load a session.
    pub(super) fn end_subagents(self: &Arc<Self>, in_turn: bool) -> bool {
        let live = {
            let mut live = self.live.lock();
            let mut s = self.state.lock();
            if s.busy != in_turn || !s.has_child_sessions() {
                return false;
            }
            let Some(live) = live.take_if(|live| live.resumable) else { return false };
            s.waits = None;
            s.idle_since = None;
            if !in_turn {
                self.explicit_stop.store(true, Ordering::Release);
                s.change_status(AgentStatus::Ready, None);
            }
            live
        };
        live.peer.end_children();
        live.peer.kill();
        self.clear_shown_background();
        if !in_turn {
            self.persist();
            self.emit_task();
        }
        true
    }

    pub(crate) fn cancel(&self) {
        // Also before the turn has started; nothing to stop when idle.
        if self.state.lock().busy {
            self.cancel_pending.store(true, Ordering::Release);
        }
        self.network_poke.notify_waiters();
        // A subagent that works on keeps its requests until it stops.
        self.cancel_requests_of(&None);
        if let Some(live) = self.live.lock().clone() {
            let _ = live.peer.notify("session/cancel", json!({ "sessionId": live.session }));
        }
    }

    /// Archives a task with subagents at work before they end, so that nothing reports it `Ready`.
    pub(crate) fn retire_subagents(&self) {
        let mut s = self.state.lock();
        if s.has_child_sessions() {
            s.change_status(AgentStatus::Archived, None);
        }
    }

    /// Detaches the live session; its subagents end here.
    pub(super) fn take_live(&self) -> Option<Live> {
        let live = self.live.lock().take()?;
        live.peer.end_children();
        Some(live)
    }

    /// Stops the agent; returns its connection, to wait for its process to exit.
    pub(crate) fn kill(&self) -> Option<acp::Conn> {
        self.cancel_permissions();
        if let Some(peer) = self.connecting_peer.lock().take() {
            peer.kill();
        }
        let live = self.take_live()?;
        self.state.lock().idle_since = None;
        live.peer.kill();
        self.clear_shown_background();
        Some(live.peer)
    }
}
