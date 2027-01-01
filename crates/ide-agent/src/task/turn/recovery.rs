//! Waiting out a lost network or an agent without capacity.

use super::unanswered_prompt;
use crate::model::{AgentAttentionReason, AgentEntry, AgentInterrupted, AgentRetry, AgentStatus, InterruptionReason};
use crate::task::state::AutonomousTurn;
use crate::task::turn::failure::Failure;
use crate::task::{Task, config, now_ms};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub(crate) type NetworkProbeFn = dyn Fn(&str) -> bool + Send + Sync;

pub(crate) const NETWORK_PROBE_INITIAL_MS: u64 = 5_000;

pub(crate) const NETWORK_PROBE_MAX_MS: u64 = 60_000;

pub(super) const MAX_NETWORK_RESUMES_PER_TURN: u32 = 2;

const MAX_AUTO_RESUMES_PER_WINDOW: usize = 3;

const AUTO_RESUME_SLIDING_WINDOW_MS: f64 = 5.0 * 60_000.0;

pub(crate) const MAX_CONCURRENT_AUTO_RESUMES: usize = 3;

/// Cursor ACP streams a failed model request as the turn's last reply line and ends the turn
/// normally: `Error: RetriableError: [resource_exhausted] Error`, `… Connection stalled`, ….
const CURSOR_RETRIABLE_ERROR: &str = "Error: RetriableError:";

pub(super) const CURSOR_RETRY_DELAYS: [Duration; 3] =
    [Duration::from_secs(5), Duration::from_secs(15), Duration::from_secs(30)];

impl Task {
    pub(super) fn effective_recovery_window_mins(&self) -> u32 {
        let override_mins = self.state.lock().task.recovery_window_mins;
        override_mins.unwrap_or_else(|| self.shared.recovery_settings().0.minutes())
    }

    pub(crate) fn record_auto_resume_attempt(&self, now: f64) -> bool {
        let mut times = self.auto_resume_times.lock();
        while times.front().is_some_and(|&t| now - t > AUTO_RESUME_SLIDING_WINDOW_MS) {
            times.pop_front();
        }
        if times.len() >= MAX_AUTO_RESUMES_PER_WINDOW {
            return false;
        }
        times.push_back(now);
        true
    }

    pub(super) async fn wait_for_network(
        &self,
        error_msg: &str,
        outage_started_ms: f64,
        epoch: u64,
    ) -> NetworkWaitOutcome {
        // Ensure status shows Running while holding the outage retry state.
        {
            let mut s = self.state.lock();
            if self.shared.shut_down_since(epoch) {
                return NetworkWaitOutcome::ShutDown;
            }
            if s.task.status == AgentStatus::Starting {
                s.task.status = AgentStatus::Running;
            }
        }
        let provider = self.state.lock().task.provider.clone();
        let mut attempt: u32 = 1;
        let mut delay_ms = self.shared.network_probe_initial_ms.load(Ordering::Relaxed).max(10);
        let max_delay_ms = self.shared.network_probe_max_ms.load(Ordering::Relaxed).max(delay_ms);

        loop {
            if self.shared.shut_down_since(epoch) {
                return NetworkWaitOutcome::ShutDown;
            }
            if self.cancel_pending.load(Ordering::Acquire)
                || self.explicit_stop.load(Ordering::Acquire)
                || self.send_now.load(Ordering::Acquire)
            {
                self.set_retry(None);
                return NetworkWaitOutcome::Cancelled;
            }
            if self.force_resume_now.swap(false, Ordering::AcqRel) {
                self.set_retry(None);
                return NetworkWaitOutcome::Recovered { forced: true };
            }
            let window_mins = self.effective_recovery_window_mins();
            let deadline_ms = outage_started_ms + (window_mins as f64) * 60_000.0;
            let now = now_ms();
            if window_mins == 0 || now >= deadline_ms {
                self.set_retry(None);
                return NetworkWaitOutcome::Expired;
            }
            let wait_ms = delay_ms.min((deadline_ms - now).ceil().max(1.0) as u64);
            self.set_retry(Some(AgentRetry {
                attempt,
                max_retries: None,
                retry_at_ms: now + wait_ms as f64,
                error: Some(error_msg.to_owned()),
                deadline_ms: Some(deadline_ms),
            }));

            let notified = self.network_poke.notified();
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(wait_ms)) => {}
                _ = notified => {}
            }

            if self.shared.shut_down_since(epoch) {
                return NetworkWaitOutcome::ShutDown;
            }
            if self.cancel_pending.load(Ordering::Acquire)
                || self.explicit_stop.load(Ordering::Acquire)
                || self.send_now.load(Ordering::Acquire)
            {
                self.set_retry(None);
                return NetworkWaitOutcome::Cancelled;
            }
            if self.force_resume_now.swap(false, Ordering::AcqRel) {
                self.set_retry(None);
                return NetworkWaitOutcome::Recovered { forced: true };
            }
            let window_mins = self.effective_recovery_window_mins();
            let deadline_ms = outage_started_ms + (window_mins as f64) * 60_000.0;
            if window_mins == 0 || now_ms() >= deadline_ms {
                self.set_retry(None);
                return NetworkWaitOutcome::Expired;
            }
            if self.shared.probe_network(&provider).await {
                self.set_retry(None);
                return NetworkWaitOutcome::Recovered { forced: false };
            }
            attempt = attempt.saturating_add(1);
            delay_ms = (delay_ms.saturating_mul(2)).min(max_delay_ms);
        }
    }

    /// Cursor's streamed request failure that ended this turn (see `CURSOR_RETRIABLE_ERROR`).
    pub(super) fn cursor_retriable_error(&self, result: &Result<String, Failure>) -> Option<String> {
        let provider = self.state.lock().task.provider.clone();
        if self.shared.base_id(&provider) != "cursor" || !matches!(result, Ok(stop) if stop == "end_turn") {
            return None;
        }
        let s = self.state.lock();
        match s.history.conversation.main.entries.last() {
            Some(AgentEntry::Agent { text, .. }) => cursor_error_line(text).map(str::to_owned),
            _ => None,
        }
    }

    /// Whether the turn just ended produced nothing but failures (see `unanswered_prompt`).
    pub(super) fn turn_was_quiet(&self) -> bool {
        unanswered_prompt(&self.state.lock().history.conversation.main.entries).is_some()
    }

    pub(super) async fn wait_for_cursor_retry(&self, attempt: usize, delay: Duration, error: &str, epoch: u64) -> bool {
        #[cfg(test)]
        let delay = delay.min(Duration::from_millis(150));
        let until = tokio::time::Instant::now() + delay;
        self.set_retry(Some(AgentRetry {
            attempt: attempt as u32,
            max_retries: Some(CURSOR_RETRY_DELAYS.len() as u32),
            retry_at_ms: now_ms() + delay.as_secs_f64() * 1000.0,
            error: Some(error.to_owned()),
            deadline_ms: None,
        }));
        loop {
            let notified = self.network_poke.notified();
            if self.shared.shut_down_since(epoch)
                || self.cancel_pending.load(Ordering::Acquire)
                || self.explicit_stop.load(Ordering::Acquire)
                || self.send_now.load(Ordering::Acquire)
            {
                return false;
            }
            if tokio::time::Instant::now() >= until {
                return true;
            }
            tokio::select! {
                _ = tokio::time::sleep_until(until) => {}
                _ = notified => {}
            }
        }
    }

    pub(super) fn settle_interrupted(self: &Arc<Self>, reason: InterruptionReason, epoch: u64) {
        self.cancel_permissions();
        if reason == InterruptionReason::NetworkTimeout
            && let Some(live) = self.take_live()
        {
            live.peer.kill();
        }
        let mut file = self.file.lock();
        if self.shared.shut_down_since(epoch) {
            return;
        }
        let dirty = {
            let mut s = self.state.lock();
            let now = now_ms();
            let dirty = s.history.conversation.settle(now);
            let approval_mode = config::approval_fingerprint(&s.task.config);
            s.requeue_steering();
            // Meant for this turn: left set, the next message would be taken for a stopped one.
            self.explicit_stop.store(false, Ordering::Release);
            self.cancel_pending.store(false, Ordering::Release);
            self.send_now.store(false, Ordering::Release);
            self.prompt_sent.store(false, Ordering::Release);
            s.turn_ended(&self.shared);
            s.busy = false;
            s.autonomous = AutonomousTurn::Idle;
            s.active_scheduled_turn = None;
            if reason == InterruptionReason::NetworkTimeout {
                s.task.background.clear();
                s.background_tasks.clear();
            }
            s.change_status(AgentStatus::Ready, None);
            s.task.unread = true;
            s.task.interrupted = Some(Box::new(AgentInterrupted {
                reason,
                at_ms: now,
                was_waiting_for_input: false,
                approval_mode,
                auto_resume_once: false,
            }));
            dirty
        };
        self.saves_asked.fetch_add(1, Ordering::AcqRel);
        self.save_locked(&mut file);
        drop(file);
        self.mark_dirty(dirty);
        self.emit_task();
        self.emit_attention(AgentAttentionReason::Failed);
        if reason == InterruptionReason::CursorCapacity {
            self.release_when_idle();
        }
    }
}

pub(super) enum NetworkWaitOutcome {
    Recovered { forced: bool },
    Expired,
    Cancelled,
    ShutDown,
}

pub(crate) fn default_network_probe(provider: &str) -> bool {
    use std::net::{TcpStream, ToSocketAddrs};

    let timeout = Duration::from_secs(3);
    for key in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy", "HTTP_PROXY", "http_proxy"] {
        if let Ok(raw) = std::env::var(key)
            && let Some(host_port) = proxy_host_port(&raw)
        {
            return tcp_reachable(&host_port, timeout);
        }
    }
    let targets: &[&str] = match provider {
        "copilot" => &["api.githubcopilot.com:443", "github.com:443"],
        "claude" | "claude-acp" => &["api.anthropic.com:443"],
        "codex" | "codex-acp" => &["api.openai.com:443"],
        _ => &["github.com:443", "1.1.1.1:443"],
    };
    fn tcp_reachable(target: &str, timeout: Duration) -> bool {
        let Ok(addrs) = target.to_socket_addrs() else { return false };
        for addr in addrs.take(3) {
            if TcpStream::connect_timeout(&addr, timeout).is_ok() {
                return true;
            }
        }
        false
    }
    targets.iter().any(|t| tcp_reachable(t, timeout))
}

fn proxy_host_port(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let authority = without_scheme.split('/').next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if host_port.is_empty() {
        return None;
    }
    if host_port.contains(':') { Some(host_port.to_owned()) } else { Some(format!("{host_port}:80")) }
}

/// The `Error: RetriableError: …` line Cursor streamed at the end of `text`, if any.
pub(super) fn cursor_error_line(text: &str) -> Option<&str> {
    let text = text.trim();
    let start = text.rfind(CURSOR_RETRIABLE_ERROR)?;
    let line = &text[start..];
    ((start == 0 || text[..start].ends_with('\n')) && !line.contains('\n')).then_some(line)
}
