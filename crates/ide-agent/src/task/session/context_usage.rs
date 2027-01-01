//! Snapshots of what fills the session's context.

use crate::model::{AgentContextUsage, AgentUsage};
use crate::task::state::ContextUsageTicket;
use crate::task::{Live, Task};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// How long a background or pre-idle-release `_openidea/context_usage` snapshot may wait before
/// giving up so closing an idle agent can never stall indefinitely.
const CONTEXT_USAGE_SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(3);

impl Task {
    pub(in crate::task) fn mark_context_usage_stale(&self) {
        let mut s = self.state.lock();
        s.usage_revision = s.usage_revision.wrapping_add(1);
    }

    pub(crate) fn begin_context_usage_request(&self) -> ContextUsageTicket {
        let turns_before = self.turns.load(Ordering::Acquire);
        let mut s = self.state.lock();
        s.context_usage_request_seq = s.context_usage_request_seq.wrapping_add(1);
        ContextUsageTicket {
            turns_before,
            ctx_epoch: s.context_usage_epoch,
            usage_rev: s.usage_revision,
            request_seq: s.context_usage_request_seq,
        }
    }

    fn needs_context_usage_snapshot(&self) -> bool {
        let s = self.state.lock();
        if s.ephemeral {
            return false;
        }
        let stale = s.context_usage.is_none() || s.context_usage_revision != s.usage_revision;
        if !stale {
            return false;
        }
        s.task.usage.is_some() || (s.history.is_loaded() && !s.history.conversation.main.entries.is_empty())
    }

    pub(crate) fn record_context_usage(
        self: &Arc<Self>,
        usage: AgentContextUsage,
        ticket: ContextUsageTicket,
        session_id: &str,
        epoch: u64,
    ) {
        let (changed, emit_task, can_persist) = {
            let mut s = self.state.lock();
            if self.shared.shut_down_since(epoch)
                || s.session_id.as_deref() != Some(session_id)
                || self.turns.load(Ordering::Acquire) != ticket.turns_before
                || s.context_usage_epoch != ticket.ctx_epoch
                || ticket.request_seq < s.context_usage_applied_seq
            {
                return;
            }
            s.context_usage_applied_seq = ticket.request_seq;
            let same_meter =
                s.task.usage.as_ref().is_none_or(|u| u.used == usage.total_tokens && u.size == usage.max_tokens);
            let next_rev = if !s.busy && same_meter { s.usage_revision } else { ticket.usage_rev };
            s.context_usage_revision = next_rev;
            let mut emit_task = false;
            if usage.max_tokens > 0 && (s.task.usage.is_none() || s.usage_revision == ticket.usage_rev) {
                let prev_cost = s.task.usage.as_ref().and_then(|u| u.cost.clone());
                let updated = AgentUsage { used: usage.total_tokens, size: usage.max_tokens, cost: prev_cost };
                if s.task.usage.as_ref() != Some(&updated) {
                    s.task.usage = Some(updated);
                    emit_task = true;
                }
            }
            let changed = emit_task || s.context_usage.as_ref() != Some(&usage);
            s.context_usage = Some(usage);
            (changed, emit_task, s.history.is_loaded())
        };
        if emit_task {
            self.emit_task();
        }
        if changed && can_persist {
            self.persist_soon_for_epoch(epoch);
        }
    }

    pub(in crate::task) async fn capture_context_usage(self: &Arc<Self>, live: &Live, epoch: u64) {
        if !live.capabilities.context_usage || live.peer.is_closed() || !self.needs_context_usage_snapshot() {
            return;
        }
        let _flight = self.context_usage_flight.lock().await;
        if live.peer.is_closed() || !self.needs_context_usage_snapshot() || self.shared.shut_down_since(epoch) {
            return;
        }
        let ticket = self.begin_context_usage_request();
        let request = live.peer.request::<_, AgentContextUsage>(
            "_openidea/context_usage",
            json!({ "sessionId": live.session }),
            None,
        );
        match tokio::time::timeout(CONTEXT_USAGE_SNAPSHOT_TIMEOUT, request).await {
            Ok(Ok(usage)) => {
                self.record_context_usage(usage, ticket, &live.session, epoch);
            }
            Ok(Err(error)) => {
                tracing::debug!("agent task {}: caching context usage failed: {error}", self.id);
            }
            Err(_) => {
                tracing::debug!("agent task {}: caching context usage timed out", self.id);
            }
        }
    }

    pub(crate) fn refresh_context_usage(self: &Arc<Self>, epoch: u64) {
        let Some(live) = self.live.lock().clone().filter(|l| l.capabilities.context_usage && !l.peer.is_closed())
        else {
            return;
        };
        if !self.needs_context_usage_snapshot() || self.shared.shut_down_since(epoch) {
            return;
        }
        let task = self.clone();
        self.shared.runtime.spawn(async move {
            task.capture_context_usage(&live, epoch).await;
        });
    }
}
