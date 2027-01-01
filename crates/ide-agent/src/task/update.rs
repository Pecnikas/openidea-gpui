//! Folding the agent's `session/update` notifications into the task.

use super::{Task, config, now_ms};
use crate::acp::openidea::{BACKGROUND_TASKS_UPDATE, LIMITS_UPDATE, RETRY_UPDATE, SESSION_STATE_UPDATE};
use crate::conversation::suggestions::prompt_suggestions_of;
use crate::manager::config::model_of;
use crate::manager::fork::set_openidea_meta;
use crate::model::{AgentAttentionReason, AgentRetry, AgentTask};
use crate::task::session::open::SESSION_STATE;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// Updates that arrive this late after `session/load` returns are still replayed history.
pub(super) const REPLAY_GRACE: Duration = Duration::from_millis(300);

impl Task {
    /// Applies a `session/update` of session `session` (the task's, or one of its subagents').
    #[cfg(test)]
    pub(crate) fn on_update(self: &Arc<Self>, session: Option<&str>, update: &Value) {
        let provider = self.state.lock().task.provider.clone();
        self.on_update_for_epoch(
            session,
            update,
            self.shared.shutdown_epoch(),
            self.shared.limits_generation(&provider),
        );
    }

    pub(super) fn on_update_for_epoch(
        self: &Arc<Self>,
        session: Option<&str>,
        update: &Value,
        epoch: u64,
        limits_generation: u64,
    ) {
        if self.shared.shut_down_since(epoch) {
            return;
        }
        let kind = update.get("sessionUpdate").and_then(Value::as_str).unwrap_or_default();
        let (provider, is_child) = {
            let s = self.state.lock();
            if s.history.conversation.drops_update(session, kind, update) {
                return;
            }
            (s.task.provider.clone(), s.history.conversation.owner(session).is_some())
        };
        if provider == "cursor" {
            if !is_child && session.is_some_and(|id| self.is_foreign_session(id)) {
                return;
            }
            if self.state.lock().history.conversation.orphan_cursor_update(session, kind, update) {
                return;
            }
        }
        // A subagent's title, settings and usage are its own, not the task's.
        if is_child {
            if !SESSION_STATE.contains(&kind) && (!self.replaying.load(Ordering::Acquire) || self.adopts_replay()) {
                self.apply(session, kind, update, epoch);
            }
            return;
        }
        if kind == RETRY_UPDATE {
            if !self.replaying.load(Ordering::Acquire) {
                self.set_retry(retry_of(update, now_ms()));
            }
            return;
        }
        if kind == LIMITS_UPDATE {
            if !self.replaying.load(Ordering::Acquire) {
                let provider = self.state.lock().task.provider.clone();
                if update["signedOut"] == true {
                    if self.shared.clear_limits_if_current(&provider, Some(limits_generation)) {
                        self.shared.paths.catalogs.clear_peer_limits(&self.shared, &provider);
                    }
                } else {
                    self.shared.record_limits(provider, config::limits_of(update), limits_generation);
                }
            }
            return;
        }
        if kind == BACKGROUND_TASKS_UPDATE {
            if !self.replaying.load(Ordering::Acquire) {
                let tasks = update.get("tasks").and_then(Value::as_array).cloned().unwrap_or_default();
                let emptied = self.set_background_tasks(tasks);
                self.finish_turn(None, epoch);
                // The last one finished while the agent is up: the usual delay starts over.
                if emptied {
                    self.release_when_idle();
                }
            }
            return;
        }
        if kind == SESSION_STATE_UPDATE {
            if !self.replaying.load(Ordering::Acquire) && self.state.lock().session_id.as_deref() == session {
                match update.get("state").and_then(Value::as_str) {
                    Some("running") => self.set_autonomous(true, epoch),
                    Some("idle") => self.set_autonomous(false, epoch),
                    _ => {}
                }
            }
            return;
        }
        if kind == "session_info_update" {
            let depth = update.pointer("/_meta/hermes/sessionProvenance/compressionDepth").and_then(Value::as_u64);
            if let Some(depth) = depth.and_then(|d| u32::try_from(d).ok()) {
                let changed = {
                    let mut s = self.state.lock();
                    std::mem::replace(&mut s.task.stats.compressions, depth) != depth
                };
                if changed {
                    self.persist_soon_for_epoch(epoch);
                    self.emit_task();
                }
            }
            // The agent's own title for the session replaces the first line of the prompt,
            // unless the user named the task.
            let title = update.get("title").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty());
            if let Some(title) = title {
                // Check and write under one lock: a rename landing between them would be lost.
                let mut s = self.state.lock();
                let user_named = update.get("userNamed").and_then(Value::as_bool) == Some(true);
                let flag_changed = user_named && !s.title_renamed;
                // `/rename` names the task the same way the tab does: keep what was showing.
                if user_named && !s.title_renamed && s.auto_title.is_none() {
                    s.auto_title = Some(s.task.title.clone());
                }
                if user_named {
                    s.title_renamed = true;
                }
                if (user_named || !s.title_renamed) && s.task.title != title {
                    s.task.title = title.to_owned();
                    drop(s);
                    self.persist_soon_for_epoch(epoch);
                    self.emit_task();
                } else if flag_changed {
                    drop(s);
                    self.persist_soon_for_epoch(epoch);
                    self.emit_task();
                }
            }
            return;
        }
        // Session state (also while `session/load` replays history).
        let provider = self.state.lock().task.provider.clone();
        let base = self.shared.base_id(&provider);
        let driver = self.live.lock().as_ref().map(|live| live.driver);
        let mut usage_changed = false;
        let task_changed = {
            let mut s = self.state.lock();
            match kind {
                "config_option_update" => {
                    if let Some(options) = update.get("configOptions") {
                        self.merge_session_config(&mut s, options, driver);
                        s.task.model = model_of(&s.task.config).or(s.task.model.take());
                    }
                    true
                }
                "current_mode_update" => {
                    if let Some(mode) = update.get("currentModeId").and_then(Value::as_str) {
                        config::set_mode(&mut s.task.config, mode);
                    }
                    true
                }
                "available_commands_update" => {
                    s.task.commands = config::commands_of(update, &base);
                    true
                }
                "usage_update" => {
                    let next = config::usage_of(update).map(|mut u| {
                        if u.cost.is_none() {
                            u.cost = s.task.usage.as_ref().and_then(|prev| prev.cost.clone());
                        }
                        u
                    });
                    if let Some(next) = next
                        && s.task.usage.as_ref() != Some(&next)
                    {
                        s.task.usage = Some(next);
                        s.usage_revision = s.usage_revision.wrapping_add(1);
                        usage_changed = true;
                    }
                    true
                }
                "prompt_suggestions_update" => {
                    if self.replaying.load(Ordering::Acquire) {
                        return;
                    }
                    let next = prompt_suggestions_of(update);
                    let changed = *s.task.prompt_suggestions != next;
                    *s.task.prompt_suggestions = next;
                    changed
                }
                _ => false,
            }
        };
        if kind == "prompt_suggestions_update" {
            if task_changed {
                self.emit_task();
            }
            return;
        }
        if task_changed {
            if matches!(kind, "config_option_update" | "current_mode_update") {
                let next = self.state.lock().snapshot();
                self.shared.review_mode(&self.id, self.shared.reviewed(&next));
            }
            let (config, commands, model, busy, history_loaded) = {
                let s = self.state.lock();
                (
                    s.task.config.clone(),
                    s.task.commands.clone(),
                    s.task.model.clone().filter(|_| kind == "config_option_update"),
                    s.busy,
                    s.history.is_loaded(),
                )
            };
            self.shared.remember(&provider, Some(&config), Some(&commands), model.as_deref());
            if kind != "usage_update"
                || (usage_changed && !busy && history_loaded && !self.replaying.load(Ordering::Acquire))
            {
                self.persist_soon_for_epoch(epoch);
            }
            self.emit_task();
            if kind == "config_option_update" && !self.replaying.load(Ordering::Acquire) {
                self.apply_late_choices();
            }
            if !self.replaying.load(Ordering::Acquire) && kind == "current_mode_update" {
                self.approve_pending();
            }
            return;
        }
        if self.replaying.load(Ordering::Acquire) {
            if self.adopts_replay() {
                self.apply(session, kind, update, epoch);
            }
            return;
        }
        // Ephemeral one-shot tasks (commit message, prompt optimization) read the last agent
        // entry after the prompt; drop startup banners sent before `session/prompt` (such as
        // pi-acp's context notice) so a failed or empty turn cannot return them as the reply.
        if !self.prompt_sent.load(Ordering::Acquire) && self.state.lock().ephemeral {
            return;
        }
        // The first sign that the agent took the prompt: a stop sent before it is repeated.
        if !self.turn_started.swap(true, Ordering::AcqRel)
            && self.cancel_pending.load(Ordering::Acquire)
            && let Some(live) = self.live.lock().clone()
        {
            let _ = live.peer.notify("session/cancel", json!({ "sessionId": live.session }));
        }
        self.apply(session, kind, update, epoch);
    }

    pub(crate) fn add_subagent_links(&self, params: &mut Value, len: usize) {
        let links = self.state.lock().history.conversation.agent_links(len);
        if !links.is_empty() {
            set_openidea_meta(params, "subagents", Value::Array(links));
        }
    }

    pub(crate) fn adopts_replay(&self) -> bool {
        self.adopting_replay.load(Ordering::Acquire)
    }

    fn apply(self: &Arc<Self>, session: Option<&str>, kind: &str, update: &Value, epoch: u64) {
        // Output again: the retried request went through.
        self.set_retry(None);
        let applied = {
            let mut s = self.state.lock();
            if s.history.conversation.drops_update(session, kind, update) {
                return;
            }
            // A replayed message has no time of its own.
            if self.replaying.load(Ordering::Acquire) {
                s.history.conversation.apply_replayed(session, update, now_ms())
            } else {
                s.history.conversation.apply(session, update, now_ms())
            }
        };
        let asked = kind == "user_question" && !applied.is_empty() && !self.replaying.load(Ordering::Acquire);
        self.mark_dirty(applied);
        // A subagent that stopped working no longer waits for what it asked.
        if kind == "subagent_update"
            && update.pointer("/state/state").and_then(Value::as_str) == Some("idle")
            && let Some(child) = update.get("sessionId").and_then(Value::as_str)
        {
            self.cancel_requests_of(&Some(child.to_owned()));
        }
        // A subagent can start or finish after the turn that started it: nothing else saves it then.
        if kind == "subagent_update" {
            self.persist_subagents_soon_for_epoch(epoch);
        } else if kind == "user_question" {
            self.persist_soon_for_epoch(epoch);
        }
        // The turn goes on without an answer, so the status never says that one is waited for.
        if asked {
            let marked_unread = !std::mem::replace(&mut self.state.lock().task.unread, true);
            if marked_unread {
                self.emit_task();
            }
            self.emit_attention(AgentAttentionReason::Input);
        }
    }
}

/// The retry a [`RETRY_UPDATE`] announces, timed from `now`.
pub(crate) fn retry_of(update: &Value, now: f64) -> Option<AgentRetry> {
    let n = |k: &str| update.get(k).and_then(Value::as_u64);
    Some(AgentRetry {
        attempt: u32::try_from(n("attempt")?).unwrap_or(u32::MAX),
        max_retries: n("maxRetries").and_then(|m| u32::try_from(m).ok()),
        retry_at_ms: now + n("retryDelayMs").unwrap_or(0) as f64,
        error: update.get("error").and_then(Value::as_str).filter(|e| !e.is_empty()).map(str::to_owned),
        deadline_ms: None,
    })
}

/// Keeps `task.usage.size` aligned with the active model and `context_tier` when pricing
/// metadata reports the selected tier's token limit.
pub(crate) fn sync_usage_context_size(task: &mut AgentTask) {
    let Some(usage) = task.usage.as_mut() else { return };
    let Some(model_opt) = task.config.iter().find(|o| o.category.as_deref() == Some("model")) else { return };
    let Some(model_id) = model_opt.current.as_deref() else { return };
    let Some(pricing) = model_opt.values.iter().find(|v| v.value == model_id).and_then(|v| v.pricing.as_deref()) else {
        return;
    };
    let tier = task
        .config
        .iter()
        .find(|o| config::is_context_option(&o.id))
        .and_then(|o| o.current.as_deref())
        .unwrap_or("default");
    if let Some(tokens) = pricing
        .tiers
        .get(tier)
        .or_else(|| pricing.tiers.get("default"))
        .or_else(|| pricing.tiers.get("long_context"))
        .and_then(|t| t.context_tokens)
        .filter(|&n| n > 0)
    {
        usage.size = tokens;
    }
}
