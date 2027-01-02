//! One turn: the message, the prompt request, and retries.

pub(crate) mod checkout;
pub(crate) mod failure;
pub(crate) mod prompt;
pub(crate) mod recovery;
mod scheduled;
pub(crate) mod shell;
pub(crate) mod steer;

use super::{Live, Task, config, now_ms};
use crate::model::{
    AgentAttentionReason, AgentEntry, AgentImage, AgentPrompt, AgentStatus, InterruptionReason, ScheduledTurnMeta,
};
use crate::providers::provider;
use crate::task::cancel::TURN_GRACE;
use crate::task::session::open::{OpenFor, is_headless_protocol_error};
use crate::task::state::{AutonomousTurn, TaskState};
use crate::{acp, worktree};
use checkout::turn_starts;
use failure::Failure;
use ide_jsonrpc::RpcError;
use prompt::{PrepareOptions, blocks, file_name, prepare_file};
use recovery::{CURSOR_RETRY_DELAYS, MAX_NETWORK_RESUMES_PER_TURN, NetworkWaitOutcome, cursor_error_line};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl Task {
    /// Runs `prompt`, then the queued messages, until the queue is empty, a turn fails, or
    /// the user stops one. The caller set `busy`.
    pub(crate) async fn run_scheduled(
        self: Arc<Self>,
        prompt: AgentPrompt,
        scheduled: Option<ScheduledTurnMeta>,
        epoch: u64,
    ) {
        self.run_with_recovery(prompt, scheduled, None, epoch).await;
    }

    pub(crate) async fn run_with_recovery(
        self: Arc<Self>,
        mut prompt: AgentPrompt,
        mut scheduled: Option<ScheduledTurnMeta>,
        mut recovery: Option<InterruptionReason>,
        epoch: u64,
    ) {
        self.explicit_stop.store(false, Ordering::Release);
        self.force_resume_now.store(false, Ordering::Release);
        // Not as soon as the last background task ends: the agent may still report on it.
        self.recycle_if_pending();
        let mut network_resumes_this_turn: u32 = 0;
        let mut capacity_retries = 0;
        loop {
            if self.shared.shut_down_since(epoch) {
                return;
            }
            self.state.lock().active_scheduled_turn = scheduled.clone();
            if recovery.is_none() || recovery == Some(InterruptionReason::CursorCapacity) {
                if let Err(err) = self.verify_worktree_cwd_confined() {
                    self.state.lock().active_scheduled_turn = None;
                    return self.fail(Failure::from(err.to_string()), epoch);
                }
                if let Some(ref meta) = scheduled
                    && let Err(reason) = self.check_scheduled_dispatch_guard(meta).await
                {
                    if let Some(on_blocked) = self.shared.scheduled_blocked.read().clone() {
                        on_blocked(meta, &reason);
                    }
                    {
                        let mut s = self.state.lock();
                        s.active_scheduled_turn = None;
                        s.pending_prompt = None;
                        s.task.queue.retain(|q| q.scheduled.is_none());
                    }
                    return self.fail(Failure::from(reason), epoch);
                }
            }
            // The message shows before the checkout is recorded, which can take a while in a large repository.
            let retry_attempt = (recovery == Some(InterruptionReason::CursorCapacity) && capacity_retries > 0)
                .then_some(capacity_retries as u32);
            if !self.show_prompt(&prompt, recovery.take(), retry_attempt, epoch) {
                self.state.lock().active_scheduled_turn = None;
                return;
            }
            self.checkout_before_turn(epoch).await;
            if self.shared.shut_down_since(epoch) {
                return;
            }
            let mut result = self.turn(&prompt, epoch).await;
            if self.shared.shut_down_since(epoch) {
                return;
            }
            if !self.prompt_sent.load(Ordering::Acquire) {
                let mut s = self.state.lock();
                if let Some(turn_idx) = turn_starts(&s.history.conversation.main.entries).len().checked_sub(1) {
                    s.history.unsent_turns.insert(turn_idx as u32);
                    if let Some(Some(turn)) = s.history.turns.get_mut(turn_idx)
                        && turn.changed.is_none()
                    {
                        *turn = Arc::new(worktree::TurnStart { changed: Some(BTreeSet::new()), ..(**turn).clone() });
                    }
                }
            }
            tokio::time::sleep(TURN_GRACE).await;
            if self.shared.shut_down_since(epoch) {
                return;
            }
            self.review_turn(false).await;
            self.record_turn_changes(epoch).await;
            if self.shared.shut_down_since(epoch) {
                return;
            }
            // Cursor ACP ends the turn successfully even when its final response is a
            // capacity error. Check after TURN_GRACE so trailing chunks have arrived.
            if let Some(error) = self.cursor_retriable_error(&result) {
                if self.cancel_pending.load(Ordering::Acquire) || self.send_now.load(Ordering::Acquire) {
                    result = Ok("cancelled".into());
                } else if let Some(&delay) = CURSOR_RETRY_DELAYS.get(capacity_retries) {
                    capacity_retries += 1;
                    if self.wait_for_cursor_retry(capacity_retries, delay, &error, epoch).await {
                        let quiet = self.turn_was_quiet();
                        let changed = self.end_turn(&mut self.state.lock(), Some(now_ms()));
                        self.mark_dirty(changed);
                        recovery = Some(InterruptionReason::CursorCapacity);
                        prompt = retry_prompt(prompt, quiet, InterruptionReason::CursorCapacity);
                        continue;
                    }
                    if self.shared.shut_down_since(epoch) {
                        return;
                    }
                    result = Ok("cancelled".into());
                } else {
                    self.settle_interrupted(InterruptionReason::CursorCapacity, epoch);
                    return;
                }
            }
            if let Err(ref failure) = result
                && failure.network
                && !self.explicit_stop.load(Ordering::Acquire)
            {
                let window_mins = self.effective_recovery_window_mins();
                if window_mins == 0 {
                    self.settle_interrupted(InterruptionReason::NetworkTimeout, epoch);
                    return;
                }
                if network_resumes_this_turn < MAX_NETWORK_RESUMES_PER_TURN {
                    // Kill any broken child session before waiting for network to return.
                    if let Some(live) = self.take_live() {
                        live.peer.kill();
                        self.cancel_permissions();
                    }
                    match self.wait_for_network(&failure.message, now_ms(), epoch).await {
                        NetworkWaitOutcome::ShutDown => return,
                        NetworkWaitOutcome::Cancelled => {
                            result = Ok("cancelled".into());
                        }
                        NetworkWaitOutcome::Expired => {
                            self.settle_interrupted(InterruptionReason::NetworkTimeout, epoch);
                            return;
                        }
                        NetworkWaitOutcome::Recovered { forced } => {
                            if forced || self.record_auto_resume_attempt(now_ms()) {
                                let quiet = self.turn_was_quiet();
                                let changed = self.end_turn(&mut self.state.lock(), Some(now_ms()));
                                self.mark_dirty(changed);
                                network_resumes_this_turn += 1;
                                prompt = retry_prompt(prompt, quiet, InterruptionReason::NetworkTimeout);
                                recovery = Some(InterruptionReason::NetworkTimeout);
                                continue;
                            } else {
                                self.settle_interrupted(InterruptionReason::NetworkTimeout, epoch);
                                return;
                            }
                        }
                    }
                }
            }
            let (changed, next, archived, had_background, turn_at_end, ctx_epoch_at_end) = {
                let mut s = self.state.lock();
                // An agent can return end_turn when Stop cancels a permission request.
                // Take the stop under the same lock as the decision to send the next message.
                let explicit_stop = self.explicit_stop.swap(false, Ordering::AcqRel);
                if explicit_stop {
                    result = Ok("cancelled".into());
                }
                let cancelled = self.cancel_pending.swap(false, Ordering::AcqRel);
                let send_now = self.send_now.swap(false, Ordering::AcqRel);
                // A Stop before the turn began is known only from its cancel.
                let mut stopped = explicit_stop || cancelled && !send_now;
                while s.has_child_sessions() && (stopped || self.explicit_stop.swap(false, Ordering::AcqRel)) {
                    drop(s);
                    stopped = false;
                    self.cancel_pending.store(false, Ordering::Release);
                    if self.end_subagents(true) {
                        result = Ok("cancelled".into());
                    }
                    s = self.state.lock();
                }
                if self.shared.shut_down_since(epoch) {
                    return;
                }
                // A wake during TURN_GRACE already owns any new tools and permissions.
                // Keep the queue and the running status until its idle report.
                if s.autonomous == AutonomousTurn::Pending {
                    if result.is_ok() && s.task.status != AgentStatus::Archived {
                        s.autonomous = AutonomousTurn::Running;
                        s.active_scheduled_turn = None;
                        if explicit_stop {
                            self.explicit_stop.store(true, Ordering::Release);
                        }
                        return;
                    }
                    s.autonomous = AutonomousTurn::Idle;
                }
                let changed = self.end_turn(&mut s, Some(now_ms()));
                let archived = s.task.status == AgentStatus::Archived;
                let held = s.requeue_steering();
                let go_on = !archived
                    && !held
                    && match &result {
                        Ok(stop) => stop != "cancelled" || send_now,
                        Err(_) => false,
                    };
                let next = (go_on && !s.task.queue.is_empty()).then(|| s.task.queue.remove(0));
                s.turn_ended(&self.shared);
                // Read before the task is free: they can end while the turn is being saved.
                let had_background = !s.background_tasks.is_empty();
                let (turn_at_end, ctx_epoch_at_end) = (self.turns.load(Ordering::Acquire), s.context_usage_epoch);
                if next.is_none() {
                    s.busy = false;
                    s.active_scheduled_turn = None;
                }
                (changed, next, archived, had_background, turn_at_end, ctx_epoch_at_end)
            };
            self.mark_dirty(changed);
            // The turn's end goes out ahead of the status that announces it, not one flush later.
            self.flush();
            if archived {
                self.persist_for_epoch(epoch);
                return;
            }
            let stopped_early = match &result {
                Ok(stop) if stop == "refusal" => Some("The agent declined to continue."),
                Ok(stop) if stop == "max_tokens" => {
                    Some("The reply was cut off: the agent reached its output token limit.")
                }
                Ok(stop) if stop == "max_turn_requests" => {
                    Some("The turn stopped: the agent reached its limit of model requests per turn.")
                }
                _ => None,
            };
            if let Some(message) = stopped_early {
                if self.shared.shut_down_since(epoch) {
                    return;
                }
                self.push_entry(AgentEntry::Error { message: message.into(), warning: false });
            }
            match (next, result) {
                (Some(queued), _) => {
                    if self.shared.shut_down_since(epoch) {
                        return;
                    }
                    self.emit_task();
                    network_resumes_this_turn = 0;
                    capacity_retries = 0;
                    prompt = queued.prompt;
                    scheduled = queued.scheduled;
                    recovery = None;
                }
                (None, Ok(stop)) => {
                    if !self.finish_turn(Some(stop != "cancelled"), epoch) {
                        return;
                    }
                    self.mark_context_usage_stale();
                    // With background work the recycle waits for the next turn: a report may still come.
                    if !had_background && self.has_pending_recycle() {
                        let candidate = self
                            .live
                            .lock()
                            .clone()
                            .filter(|l| l.resumable && l.capabilities.context_usage && !l.peer.is_closed());
                        if let Some(candidate) = candidate {
                            self.capture_context_usage(&candidate, epoch).await;
                            if self.shared.shut_down_since(epoch)
                                || self.recycle_if_still_idle(turn_at_end, ctx_epoch_at_end, &candidate.session)
                            {
                                return;
                            }
                            // Another turn took over during the read: it recycles and releases from here.
                            if self.turns.load(Ordering::Acquire) != turn_at_end || self.state.lock().busy {
                                return;
                            }
                        } else if self.recycle_if_pending() {
                            return;
                        }
                    }
                    self.refresh_context_usage(epoch);
                    return self.release_when_idle();
                }
                (None, Err(failure)) => return self.fail(failure, epoch),
            }
        }
    }

    /// Ends a turn that failed: nothing it started stays open.
    fn fail(self: &Arc<Self>, failure: Failure, epoch: u64) {
        if self.shared.shut_down_since(epoch) {
            return;
        }
        self.cancel_permissions();
        let gone = self.live.lock().as_ref().is_none_or(|l| l.peer.is_closed());
        // The next message starts the agent again (loading the session): what failed may
        // be fixed outside it meanwhile (signed in, updated, another model chosen).
        if !gone && let Some(live) = self.take_live() {
            live.peer.kill();
        }
        let mut file = self.file.lock();
        if self.shared.shut_down_since(epoch) {
            return;
        }
        let dirty = {
            let mut s = self.state.lock();
            let mut dirty = if gone { s.history.conversation.settle(now_ms()) } else { Vec::new() };
            let i = s
                .history
                .conversation
                .main
                .push(AgentEntry::Error { message: failure.message.clone(), warning: false });
            dirty.push((None, i));
            s.task.background.clear();
            s.requeue_steering();
            self.prompt_sent.store(false, Ordering::Release);
            s.turn_ended(&self.shared);
            s.busy = false;
            s.active_scheduled_turn = None;
            s.autonomous = AutonomousTurn::Idle;
            match failure.limit {
                Some(resets) => {
                    s.task.resets_ms = resets;
                    s.change_status(AgentStatus::Limited, Some(failure.message));
                }
                None => s.change_status(AgentStatus::Failed, Some(failure.message)),
            }
            s.task.unread = true;
            dirty
        };
        self.saves_asked.fetch_add(1, Ordering::AcqRel);
        self.save_locked(&mut file);
        drop(file);
        self.mark_dirty(dirty);
        self.emit_task();
        self.emit_attention(AgentAttentionReason::Failed);
    }

    /// Adds the user's message to the conversation and shows the task starting.
    fn show_prompt(
        self: &Arc<Self>,
        prompt: &AgentPrompt,
        recovery: Option<InterruptionReason>,
        retry_attempt: Option<u32>,
        epoch: u64,
    ) -> bool {
        let attachments = prompt
            .files
            .iter()
            .map(|f| file_name(&f.0))
            .chain(prompt.images.iter().map(|i| i.name.clone().unwrap_or_else(|| "image".into())))
            .collect();
        // Launching the agent can take a while (`npx` fetches its adapter on first use).
        let starting = self.live.lock().as_ref().is_none_or(|l| l.peer.is_closed());
        let mut file = self.file.lock();
        if self.shared.shut_down_since(epoch) {
            return false;
        }
        let i = {
            let mut s = self.state.lock();
            self.prompt_sent.store(false, Ordering::Release);
            s.pending_prompt = None;
            s.waits = None;
            // Once continued locally the task no longer represents a pure import. Persist
            // this even when history is later unloaded and the list has only task metadata.
            s.task.imported = false;
            let i = s.history.conversation.main.push(AgentEntry::User {
                text: prompt.text.clone(),
                attachments,
                images: prompt.images.clone(),
                sent_ms: Some(now_ms()),
                done_ms: None,
                steered: false,
                recovery,
                retry_attempt,
                turn_summary: None,
            });
            s.change_status(if starting { AgentStatus::Starting } else { AgentStatus::Running }, None);
            i
        };
        self.saves_asked.fetch_add(1, Ordering::AcqRel);
        self.save_locked(&mut file);
        drop(file);
        self.mark_dirty([(None, i)]);
        self.emit_task();
        true
    }

    /// Sends one prompt, starting the agent first if needed; returns the stop reason.
    async fn turn(self: &Arc<Self>, prompt: &AgentPrompt, epoch: u64) -> Result<String, Failure> {
        self.turns.fetch_add(1, Ordering::AcqRel);
        self.turn_started.store(false, Ordering::Release);
        self.prompt_sent.store(false, Ordering::Release);
        {
            let mut s = self.state.lock();
            s.task.resets_ms = None;
            s.idle_since = None;
        }
        let mut live = self.ensure_session(epoch).await.map_err(Failure::from)?;
        if self.shared.shut_down_since(epoch) {
            return Ok("cancelled".into());
        }
        // Stopped while the agent started: the prompt is never sent.
        if self.cancel_pending.load(Ordering::Acquire) {
            return Ok("cancelled".into());
        }
        self.review_turn(true).await;
        if !prompt.images.is_empty() && !live.capabilities.images {
            return Err(Failure::from("This agent can't read images.".to_owned()));
        }
        let shell = std::mem::take(&mut self.state.lock().shell_context);
        let with_shell = |mut content: Vec<Value>| {
            if !shell.is_empty() {
                content.insert(0, json!({ "type": "text", "text": shell.join("\n") }));
            }
            content
        };
        let mut content = with_shell(self.content(&live, prompt).await);
        self.state.lock().history.conversation.main.seal();
        self.prompt_sent.store(true, Ordering::Release);
        self.resume_running(epoch);
        let mut result: Result<Value, RpcError> =
            live.peer.request("session/prompt", json!({ "sessionId": live.session, "prompt": content }), None).await;
        if live.driver == provider::Driver::Copilot
            && !self.shared.shut_down_since(epoch)
            && !self.turn_started.load(Ordering::Acquire)
            && let Err(RpcError::Server { code, ref message, .. }) = result
            && is_headless_protocol_error(code)
            && !acp::auth_required(code, message)
        {
            ide_core::warn_with_output!(
                message,
                "agent task {}: Copilot headless prompt failed; falling back to `copilot --acp`",
                self.id
            );
            let raw_spec = self.shared.spec(&live.provider);
            live.peer.kill();
            *self.live.lock() = None;
            live = self.ensure_session_with_copilot_acp(epoch, OpenFor::Message, true).await.map_err(Failure::from)?;
            if self.shared.shut_down_since(epoch) {
                return Ok("cancelled".into());
            }
            if !prompt.images.is_empty() && !live.capabilities.images {
                return Err(Failure::from("This agent can't read images.".to_owned()));
            }
            content = with_shell(self.content(&live, prompt).await);
            result = live
                .peer
                .request("session/prompt", json!({ "sessionId": live.session, "prompt": content }), None)
                .await;
            if result.is_ok()
                && let Some(raw_spec) = raw_spec
            {
                self.shared.mark_copilot_acp_fallback(&raw_spec);
            }
        }
        if self.shared.shut_down_since(epoch) {
            return Ok("cancelled".into());
        }
        match result {
            Ok(v) => {
                if let Some(tokens) = config::tokens_of(&v) {
                    self.state.lock().task.stats.tokens = Some(tokens);
                    self.emit_task();
                }
                Ok(v.get("stopReason").and_then(Value::as_str).unwrap_or("end_turn").to_owned())
            }
            Err(e) => Err(self.failure(e)),
        }
    }

    /// The prompt as ACP content blocks for `live`'s agent.
    async fn content(&self, live: &Live, prompt: &AgentPrompt) -> Vec<Value> {
        let prepared = if !prompt.files.is_empty() {
            let files: Vec<PathBuf> = prompt.files.iter().map(|f| f.0.clone()).collect();
            let options = PrepareOptions {
                embedded: live.embedded,
                audio: live.capabilities.audio,
                documents: live.capabilities.documents,
            };
            tokio::task::spawn_blocking(move || files.iter().map(|f| prepare_file(f, options)).collect())
                .await
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        blocks(prompt, &prepared, self.editor_note(prompt).await)
    }
}

/// The last prompt's text and images when nothing but failures followed it: no reply, thought,
/// tool call or plan. The agent may not have recorded such a prompt (the session existed, but
/// the request failed before the agent saved the turn), so a retry sends it again instead of
/// asking the agent to continue from a turn it never saw.
pub(crate) fn unanswered_prompt(entries: &[AgentEntry]) -> Option<(String, Vec<AgentImage>)> {
    let i = entries.iter().rposition(|e| matches!(e, AgentEntry::User { steered: false, .. }))?;
    let quiet = entries[i + 1..].iter().all(|e| match e {
        AgentEntry::Agent { text, .. } => text.trim().is_empty() || cursor_error_line(text) == Some(text.trim()),
        AgentEntry::Error { .. } => true,
        _ => false,
    });
    match &entries[i] {
        AgentEntry::User { text, images, .. } if quiet => Some((text.clone(), images.clone())),
        _ => None,
    }
}

/// What an automatic retry sends: the same prompt when its turn produced nothing (`quiet`),
/// otherwise a request to continue the interrupted turn.
fn retry_prompt(prompt: AgentPrompt, quiet: bool, reason: InterruptionReason) -> AgentPrompt {
    if quiet { prompt } else { continuation_prompt_for(reason) }
}

pub(crate) fn continuation_prompt_for(reason: InterruptionReason) -> AgentPrompt {
    let cause = match reason {
        InterruptionReason::WindowClose => "the project window was closed",
        InterruptionReason::Quit => "OpenIDEA quit",
        InterruptionReason::Restart => "OpenIDEA restarted",
        InterruptionReason::BackendUpgrade => "the OpenIDEA backend upgraded",
        InterruptionReason::BackendStop => "the OpenIDEA backend stopped",
        InterruptionReason::UnexpectedExit => "OpenIDEA exited unexpectedly",
        InterruptionReason::NetworkTimeout => "the network connection dropped",
        InterruptionReason::CursorCapacity => "Cursor reported a capacity limit",
    };
    AgentPrompt {
        text: format!(
            "The previous turn was interrupted because {cause}. Inspect the current workspace and git state before repeating any side-effecting commands, then continue from where you left off."
        ),
        files: Vec::new(),
        images: Vec::new(),
        editor: None,
    }
}

/// Title to show once a custom name is cleared: the one captured when the user named the
/// task, else the first question.
pub(crate) fn automatic_title(s: &TaskState) -> Option<String> {
    if let Some(title) = s.auto_title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return Some(title.to_owned());
    }
    let text = s.history.conversation.main.entries.iter().find_map(|entry| match entry {
        AgentEntry::User { text, steered: false, .. } if !text.trim().is_empty() => Some(text.as_str()),
        _ => None,
    })?;
    Some(title_of_text(text))
}

fn title_of_text(text: &str) -> String {
    title_of(&AgentPrompt { text: text.to_owned(), ..Default::default() })
}

/// The title of a task: the first line of the prompt that says something. Text inside a code
/// fence (```` ```text ````) is pasted material, so a line outside the fences wins; a prompt
/// that is all one pasted block still names its task from inside it.
pub(crate) fn title_of(prompt: &AgentPrompt) -> String {
    let is_fence = |l: &str| l.starts_with("```") || l.starts_with("~~~");
    let (mut outside, mut inside, mut fenced) = (None, None, false);
    for l in prompt.text.lines().map(str::trim) {
        if is_fence(l) {
            fenced = !fenced;
        } else if !l.is_empty() {
            let slot = if fenced { &mut inside } else { &mut outside };
            slot.get_or_insert(l);
            if outside.is_some() {
                break;
            }
        }
    }
    let line = outside.or(inside);
    let line = match line {
        Some(l) => l.to_owned(),
        None => prompt.files.first().map(|f| file_name(&f.0)).unwrap_or_else(|| "Image".into()),
    };
    match line.char_indices().nth(60) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}
