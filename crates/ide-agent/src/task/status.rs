//! The status of a task and the events that announce it.

use super::{Task, now_ms};
use crate::acp::openidea::OUTPUT_PATH;
use crate::model::{
    AgentAttentionReason, AgentBackgroundTask, AgentEntry, AgentEvent, AgentQueued, AgentRetry, AgentStatus,
};
use crate::task::state::{AutonomousTurn, TaskState};
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl Task {
    pub(crate) fn emit_task(&self) {
        // Read and sent under one lock: a view keeps the last state it gets, so an older one must not overtake it.
        let _order = self.emitting.lock();
        let task = self.state.lock().snapshot();
        self.shared.emit(AgentEvent::Task { task: Box::new(task) });
    }

    /// Takes the item and, for Send now, claims an idle turn under the same lock.
    pub(crate) fn take_queued(&self, id: &str, for_send: bool) -> IdeResult<(AgentQueued, bool, u64)> {
        let mut s = self.state.lock();
        let Some(index) = s.task.queue.iter().position(|item| item.id == id) else {
            drop(s);
            self.emit_task();
            return Err(IdeError::new(ErrorKind::OutOfSync, "Message is no longer queued"));
        };
        let item = s.task.queue.remove(index);
        s.steers_requeued.retain(|requeued| requeued != id);
        let was_busy = s.busy;
        let epoch = self.shared.shutdown_epoch();
        s.busy |= for_send;
        drop(s);
        self.persist();
        self.emit_task();
        Ok((item, was_busy, epoch))
    }

    /// Shows (or clears) the agent's pending retry; emitted only when it changes.
    pub(super) fn set_retry(&self, retry: Option<AgentRetry>) {
        {
            let mut s = self.state.lock();
            if s.task.retry == retry {
                return;
            }
            s.task.retry = retry;
        }
        self.emit_task();
    }

    /// Keeps the agent's background tasks that outlive its turn. Returns whether the last
    /// one just finished, so the idle release starts over from this report.
    pub(super) fn set_background_tasks(&self, tasks: Vec<Value>) -> bool {
        let (emptied, shown) = {
            let mut state = self.state.lock();
            if state.background_tasks == tasks {
                return false;
            }
            let emptied = !state.background_tasks.is_empty() && tasks.is_empty();
            let background = shown_background(&tasks, &state.task.background);
            let shown = background != *state.task.background;
            *state.task.background = background;
            for task in &tasks {
                if let (Some(id), Some(path)) = (task["task_id"].as_str(), task[OUTPUT_PATH].as_str()) {
                    state.background_outputs.insert(id.to_owned(), path.into());
                }
            }
            state.background_tasks = tasks;
            if emptied {
                // Void a release scheduled while the tasks still ran: it would stop the
                // agent sooner than the usual delay after this one.
                self.idle_epoch.fetch_add(1, Ordering::AcqRel);
            }
            (emptied, shown)
        };
        if shown {
            self.review_background();
            self.emit_task();
        }
        emptied
    }

    pub(super) fn clear_shown_background(&self) {
        let cleared = !std::mem::take(&mut self.state.lock().task.background).is_empty();
        if cleared {
            self.review_background();
            self.emit_task();
        }
    }

    /// Starts or ends an autonomous turn: one the agent began itself, such as when a
    /// background task woke it. It is busy like a prompted turn, so messages sent now queue
    /// and Stop cancels it; the agent's own idle report ends it.
    pub(super) fn set_autonomous(self: &Arc<Self>, running: bool, epoch: u64) {
        if running {
            {
                let mut s = self.state.lock();
                if self.shared.shut_down_since(epoch) || s.autonomous != AutonomousTurn::Idle {
                    return;
                }
                if s.busy {
                    if s.task.status == AgentStatus::Running {
                        s.autonomous = AutonomousTurn::Pending;
                    }
                    return;
                }
                if !matches!(s.task.status, AgentStatus::Ready | AgentStatus::Running) {
                    return;
                }
                s.autonomous = AutonomousTurn::Running;
                s.turn_began(&self.shared);
                s.busy = true;
                s.task.prompt_suggestions.clear();
                s.active_scheduled_turn = None;
                s.change_status(AgentStatus::Running, None);
            }
            self.persist_for_epoch(epoch);
            self.emit_task();
            return;
        }
        let (dirty, stopped, next) = {
            let mut s = self.state.lock();
            if self.shared.shut_down_since(epoch) {
                return;
            }
            let previous = std::mem::replace(&mut s.autonomous, AutonomousTurn::Idle);
            if previous != AutonomousTurn::Running {
                return;
            }
            if s.task.status == AgentStatus::Archived {
                s.busy = false;
                return;
            }
            let stopped = self.explicit_stop.swap(false, Ordering::AcqRel);
            self.cancel_pending.store(false, Ordering::Release);
            self.send_now.store(false, Ordering::Release);
            let dirty = self.end_turn(&mut s, Some(now_ms()));
            s.turn_ended(&self.shared);
            s.busy = false;
            s.active_scheduled_turn = None;
            let next = if stopped || s.task.queue.is_empty() {
                s.change_status(AgentStatus::Ready, None);
                if !stopped {
                    s.task.unread = true;
                }
                None
            } else {
                let item = s.task.queue.remove(0);
                s.busy = true;
                s.task.prompt_suggestions.clear();
                s.pending_prompt = Some(item.prompt.clone());
                s.active_scheduled_turn = item.scheduled.clone();
                s.change_status(AgentStatus::Running, None);
                Some((item.prompt, item.scheduled))
            };
            (dirty, stopped, next)
        };
        self.mark_dirty(dirty);
        self.persist_for_epoch(epoch);
        self.emit_task();
        if !stopped && next.is_none() {
            self.emit_turn_finished();
        }
        if let Some((prompt, scheduled)) = next {
            let task = self.clone();
            self.shared.runtime.spawn(async move { task.run_scheduled(prompt, scheduled, epoch).await });
        } else {
            self.state.lock().bump_context_usage_epoch();
            self.refresh_context_usage(epoch);
            self.release_when_idle();
        }
    }

    pub(crate) fn set_status(&self, status: AgentStatus, error: Option<String>) {
        self.state.lock().change_status(status, error);
        // Saved first: whoever reacts to the status change finds it on disk.
        self.persist();
        self.emit_task();
    }

    /// The status of a task without a turn: `Ready`, or while subagents of an agent that reports
    /// their end still work, `Running` (`NeedsInput` when one asks). `completed` is how the turn
    /// ended, `None` for the one before. Returns whether that finishes the task.
    pub(super) fn rest(&self, s: &mut TaskState, completed: Option<bool>) -> bool {
        let completed = completed.or(s.waits).unwrap_or(false);
        let works = s.has_child_sessions();
        let finished = completed && !works;
        let unread = s.task.unread || finished;
        s.waits = works.then_some(completed);
        let status = match works {
            false => AgentStatus::Ready,
            true if self.permissions.lock().is_empty() => AgentStatus::Running,
            true => AgentStatus::NeedsInput,
        };
        s.change_status(status, None);
        s.task.unread = unread;
        finished
    }

    /// Lets the task rest once its turn ended (`completed`: not stopped), or once the subagents
    /// at work changed (`None`). Returns false when a new turn or `shutdown()` since `epoch` took over.
    pub(super) fn finish_turn(self: &Arc<Self>, completed: Option<bool>, epoch: u64) -> bool {
        let mut file = self.file.lock();
        if self.shared.shut_down_since(epoch) {
            return false;
        }
        let finished = {
            let mut s = self.state.lock();
            if s.busy {
                // A new turn already took over after the previous one released the task.
                return false;
            }
            let completed = match (completed, s.task.status, s.has_child_sessions()) {
                // Stop ended the subagents since the turn released the task.
                (Some(completed), ..) => completed && !self.explicit_stop.swap(false, Ordering::AcqRel),
                (None, AgentStatus::Ready, true) => true,
                (None, AgentStatus::Running | AgentStatus::NeedsInput, false)
                    if s.waits.is_some() && self.permissions.lock().is_empty() =>
                {
                    s.waits == Some(true)
                }
                _ => return true,
            };
            self.rest(&mut s, Some(completed))
        };
        // Saved first: whoever reacts to the status change finds it on disk.
        self.saves_asked.fetch_add(1, Ordering::AcqRel);
        self.save_locked(&mut file);
        drop(file);
        self.emit_task();
        if finished {
            self.emit_turn_finished();
        }
        true
    }

    /// `Running` again after the agent started or a request was answered: the turn's next stop
    /// saves what changed, and the turn start saved the message that began it.
    pub(super) fn resume_running(self: &Arc<Self>, epoch: u64) {
        {
            let mut s = self.state.lock();
            if self.shared.shut_down_since(epoch) {
                return;
            }
            s.change_status(AgentStatus::Running, None);
        }
        self.persist_soon_for_epoch(epoch);
        self.emit_task();
    }

    pub(super) fn emit_attention(&self, reason: AgentAttentionReason) {
        let n = self.shared.attention_seq.fetch_add(1, Ordering::Relaxed);
        let tag = match reason {
            AgentAttentionReason::Finished => "finished",
            AgentAttentionReason::Input => "input",
            AgentAttentionReason::Failed => "failed",
        };
        self.shared.emit(AgentEvent::Attention {
            task: self.id.clone(),
            event_id: format!("{}:{tag}:{n}", self.id),
            reason,
        });
    }

    /// A completed turn asks for the user's answer while a question it asked is still open.
    pub(crate) fn emit_turn_finished(&self) {
        let open_question = self
            .state
            .lock()
            .history
            .conversation
            .main
            .entries
            .iter()
            .rev()
            .take_while(|entry| !matches!(entry, AgentEntry::User { .. }))
            .any(|entry| matches!(entry, AgentEntry::Question { chosen: None, .. }));
        self.emit_attention(if open_question { AgentAttentionReason::Input } else { AgentAttentionReason::Finished });
    }

    /// After NeedsInput + optional auto-approve: notify only when the user must still answer.
    pub(super) fn emit_attention_if_input_pending(self: &Arc<Self>, epoch: u64) {
        // One lock at a time: `approve_pending` takes state then permissions, so holding the
        // permissions guard (a temporary that lives to the end of the statement) while taking
        // state could deadlock against it.
        let pending = !self.permissions.lock().is_empty();
        let (waiting, marked_unread) = {
            let mut s = self.state.lock();
            let waiting = pending && s.task.status == AgentStatus::NeedsInput;
            let marked_unread = if waiting && !s.task.unread {
                s.task.unread = true;
                true
            } else {
                false
            };
            (waiting, marked_unread)
        };
        if marked_unread {
            self.persist_soon_for_epoch(epoch);
            self.emit_task();
        }
        if waiting {
            self.emit_attention(AgentAttentionReason::Input);
        }
    }
}

/// What the agent said it can do, and whether it takes embedded files.
fn shown_background(tasks: &[Value], known: &[AgentBackgroundTask]) -> Vec<AgentBackgroundTask> {
    let now = now_ms();
    tasks
        .iter()
        .filter_map(|task| {
            let id = task.get("task_id")?.as_str()?.to_owned();
            let started_ms = known.iter().find(|seen| seen.id == id).map_or(now, |seen| seen.started_ms);
            let text = |key: &str| task.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            Some(AgentBackgroundTask {
                id,
                kind: text("task_type"),
                description: text("description"),
                started_ms,
                has_output: task.get(OUTPUT_PATH).is_some(),
            })
        })
        .collect()
}
