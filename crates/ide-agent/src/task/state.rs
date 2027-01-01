//! What a task knows about itself, under one lock.

use super::{Task, config, now_ms};
use crate::acp::openidea::CHILD_SESSION;
use crate::conversation::Session;
use crate::manager::fork::ForkStart;
use crate::model::{
    AgentConfigChoice, AgentConfigOption, AgentConfigValue, AgentContextUsage, AgentEntry, AgentInterrupted,
    AgentPrompt, AgentStatus, AgentTask, InterruptionReason, ScheduledTurnMeta,
};
use crate::task::store::StoredHistory;
use crate::worktree;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PendingModel {
    /// Native Codex intent, including when this model cannot expose a Fast control.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) retained_service_tier: Option<AgentConfigChoice>,
    pub(super) model: AgentConfigChoice,
    pub(super) candidate: Option<AgentConfigValue>,
    pub(crate) options: Vec<AgentConfigOption>,
    pub(crate) choices: Vec<AgentConfigChoice>,
}

impl PendingModel {
    pub(super) fn apply(&self, wanted: &mut Vec<AgentConfigChoice>, confirmed: &[AgentConfigOption]) {
        wanted.retain(|choice| {
            choice.id != self.model.id
                && !self.options.iter().any(|o| o.id == choice.id)
                && !confirmed.iter().any(|o| o.id == choice.id && config::is_per_model_option(o))
        });
        wanted.push(self.model.clone());
        wanted.extend(self.choices.iter().cloned());
        if let Some(choice) = &self.retained_service_tier
            && !wanted.iter().any(|c| c.id == choice.id)
        {
            wanted.push(choice.clone());
        }
    }
}

/// Holds `TaskState::busy` for the duration of an operation so concurrent prompts or rollbacks
/// wait until it finishes.
pub(crate) struct BusyGuard(pub(crate) Arc<Task>);

impl Drop for BusyGuard {
    fn drop(&mut self) {
        let (status, finished) = {
            let mut s = self.0.state.lock();
            s.busy = false;
            let status = s.task.status;
            // A request answered during rollback or checkout can leave the task marked running.
            let finished = status == AgentStatus::Running && self.0.rest(&mut s, None);
            (status, finished)
        };
        if status == AgentStatus::Running {
            self.0.persist();
        }
        if matches!(status, AgentStatus::Running | AgentStatus::NeedsInput) {
            self.0.emit_task();
        }
        if finished {
            self.0.emit_turn_finished();
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ContextUsageTicket {
    pub(super) turns_before: u64,
    pub(super) ctx_epoch: u64,
    pub(super) usage_rev: u64,
    pub(super) request_seq: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AutonomousTurn {
    Idle,
    /// The agent woke before the prompt that preceded it finished settling.
    Pending,
    Running,
}

pub(crate) struct TaskState {
    pub(crate) task: AgentTask,
    pub(crate) session_id: Option<String>,
    /// The conversation and its turns' checkouts, read from the task file on first use.
    pub(crate) history: StoredHistory,
    pub(crate) wanted: Vec<AgentConfigChoice>,
    pub(crate) pending_model: Option<PendingModel>,
    pub(crate) model_choice: u64,
    pub(crate) discovering_model: Option<u64>,
    pub(crate) before: Arc<BTreeMap<String, worktree::Stamp>>,
    pub(crate) saved: Option<String>,
    /// See `TaskFile::touched`.
    pub(crate) touched: Option<Arc<BTreeSet<String>>>,
    /// See `TaskFile::ide_saves`.
    pub(crate) ide_saves: BTreeMap<String, usize>,
    pub(crate) pending_rollback: u32,
    /// The user named the task; see `TaskFile::title_renamed`.
    pub(crate) title_renamed: bool,
    /// See `TaskFile::auto_title`.
    pub(crate) auto_title: Option<String>,
    /// [`NewAgentTask::ephemeral`].
    pub(crate) ephemeral: bool,
    /// See `TaskFile::pending_native_fork`: cleared once a session is established.
    pub(super) pending_native_fork: Option<ForkStart>,
    /// See `TaskFile::context_usage`.
    pub(crate) context_usage: Option<AgentContextUsage>,
    /// Incremented on every invalidation (rollback, session swap, live model / context-tier switch)
    /// so in-flight requests from before it cannot overwrite or resurrect cached context usage.
    pub(super) context_usage_epoch: u64,
    /// Incremented whenever the session's context may have changed since the last breakdown read.
    pub(super) usage_revision: u64,
    /// `usage_revision` covered by `context_usage`.
    pub(super) context_usage_revision: u64,
    /// Monotonic sequence assigned to each outbound `_openidea/context_usage` request.
    pub(super) context_usage_request_seq: u64,
    /// Highest `context_usage_request_seq` already applied to `context_usage`.
    pub(super) context_usage_applied_seq: u64,
    /// A turn is running or about to (prompts arriving now are queued).
    pub(crate) busy: bool,
    pub(crate) removing_worktree: bool,
    pub(crate) autonomous: AutonomousTurn,
    /// Prompt handed to a spawned `run()` before `show_prompt` has appended it to `entries`,
    /// so a shutdown landing in between still preserves it.
    pub(crate) pending_prompt: Option<AgentPrompt>,
    /// Scheduled-turn provenance active during the current turn (checked on `open_session` too).
    pub(crate) active_scheduled_turn: Option<ScheduledTurnMeta>,
    /// Background tasks the agent reported as running (`run_in_background` commands and
    /// the like), as it sent them: unlike a turn they outlive it, so an idle release
    /// waits for the last one. A (re)started process runs nothing yet.
    pub(crate) background_tasks: Vec<Value>,
    /// The output files the agent reported for its background tasks, by task id; finished ones stay readable.
    pub(crate) background_outputs: HashMap<String, PathBuf>,
    /// Set while subagents outlive the turn (see [`Task::rest`]): whether their end finishes the task.
    pub(super) waits: Option<bool>,
    /// Shell commands the user ran with `!` since the last prompt, as the text block that
    /// goes ahead of the next one.
    pub(super) shell_context: Vec<String>,
    /// Steered messages the agent dropped this turn, now first in the queue: that turn's end
    /// leaves them for the user.
    pub(super) steers_requeued: Vec<String>,
    /// Steered messages whose request the agent has not answered yet: that call settles them.
    pub(super) steers_unconfirmed: HashSet<String>,
    /// When its last turn began and ended, in the order of all local turns (`Shared::turn_seq`); 0 for none in this
    /// run, and no end while it runs.
    pub(crate) turn_start_seq: u64,
    pub(crate) turn_end_seq: Option<u64>,
    /// The waiting message the user asked to send now when the agent couldn't take it at once.
    pub(super) steer_sent_now: Option<String>,
    /// When the live session entered idle with no background tasks running, so live changes
    /// to the idle-release timeout measure elapsed idle time accurately.
    pub(crate) idle_since: Option<std::time::Instant>,
}

impl TaskState {
    /// Clears cached context usage and invalidates any in-flight `_openidea/context_usage` RPC.
    pub(crate) fn invalidate_context_usage(&mut self) {
        self.context_usage = None;
        self.context_usage_epoch = self.context_usage_epoch.wrapping_add(1);
        self.usage_revision = self.usage_revision.wrapping_add(1);
    }

    /// Invalidates pre-change in-flight `_openidea/context_usage` RPCs and marks the cache stale
    /// after a live model / context-tier change without dropping the last snapshot.
    pub(crate) fn bump_context_usage_epoch(&mut self) {
        self.context_usage_epoch = self.context_usage_epoch.wrapping_add(1);
        self.usage_revision = self.usage_revision.wrapping_add(1);
    }

    /// Moves waiting message `index` to the queue, after those moved before it this turn.
    pub(super) fn requeue_steered(&mut self, index: usize) {
        let item = self.task.steering.remove(index);
        let at = self.task.queue.iter().take_while(|q| self.steers_requeued.contains(&q.id)).count();
        self.steers_requeued.push(item.id.clone());
        self.task.queue.insert(at, item);
    }

    /// Moves the messages still waiting to the queue at the turn's end. Whether the queue
    /// must wait for the user: it holds messages the agent dropped, unless the user asked to
    /// send one now (it goes first), or that one was taken meanwhile.
    pub(super) fn requeue_steering(&mut self) -> bool {
        let mut index = 0;
        while index < self.task.steering.len() {
            if self.steers_unconfirmed.contains(&self.task.steering[index].id) {
                index += 1;
            } else {
                self.requeue_steered(index);
            }
        }
        let requeued = std::mem::take(&mut self.steers_requeued);
        let Some(sent_now) = self.steer_sent_now.take() else {
            return self.task.queue.iter().any(|q| requeued.contains(&q.id));
        };
        let Some(index) = self.task.queue.iter().position(|q| q.id == sent_now) else { return true };
        let item = self.task.queue.remove(index);
        self.task.queue.insert(0, item);
        false
    }

    pub(super) fn has_child_sessions(&self) -> bool {
        self.background_tasks.iter().any(|task| task[CHILD_SESSION] == true)
    }

    pub(crate) fn settle_stopped_work(&mut self) -> Vec<(Session, usize)> {
        let dirty = self.history.conversation.settle(now_ms());
        self.task.background.clear();
        self.background_tasks.clear();
        // A cancelled permission can resume the task while rollback still holds it busy.
        if matches!(self.task.status, AgentStatus::NeedsInput | AgentStatus::Running) {
            self.change_status(AgentStatus::Ready, None);
        }
        dirty
    }

    pub(crate) fn change_status(&mut self, status: AgentStatus, error: Option<String>) {
        self.task.retry = None;
        if matches!(status, AgentStatus::Starting | AgentStatus::Running | AgentStatus::Archived) {
            self.task.interrupted = None;
            self.task.unread = false;
        } else if matches!(status, AgentStatus::Failed | AgentStatus::Limited | AgentStatus::NeedsInput) {
            self.task.interrupted = None;
        }
        self.task.status = status;
        self.task.error = error;
        self.task.updated_ms = now_ms();
    }

    pub(super) fn check_refresh(&self) -> Result<(), String> {
        if self.busy
            || self.task.status != AgentStatus::Ready
            || !self.background_tasks.is_empty()
            || !self.task.queue.is_empty()
            || self.pending_prompt.is_some()
            || self.autonomous != AutonomousTurn::Idle
        {
            return Err("Wait for the task to finish before refreshing.".into());
        }
        if !self.task.imported
            || self.session_id.is_none()
            || self.pending_native_fork.is_some()
            || self.pending_model.is_some()
            || self.pending_rollback != 0
            || self.history.unreadable
            || !self.history.turns.is_empty()
            || self
                .history
                .conversation
                .main
                .entries
                .iter()
                .any(|e| matches!(e, AgentEntry::User { sent_ms: Some(_), .. }))
        {
            return Err("Only imported sessions without local changes can be refreshed.".into());
        }
        Ok(())
    }

    pub(crate) fn snapshot(&self) -> AgentTask {
        let mut task = self.task.clone();
        task.turn_ended = !self.busy
            && (task.status == AgentStatus::NeedsInput || task.status == AgentStatus::Running && self.waits.is_some());
        if let Some(pending) = &self.pending_model
            && let Some(model) = task.config.iter_mut().find(|o| o.id == pending.model.id)
        {
            model.current = Some(pending.model.value.clone());
            if let Some(candidate) = &pending.candidate
                && !model.values.iter().any(|v| v.value == candidate.value)
            {
                model.values.push(candidate.clone());
            }
            task.config.retain(|o| !config::is_per_model_option(o));
            task.config.extend(pending.options.iter().cloned().map(|mut option| {
                if let Some(choice) = pending
                    .choices
                    .iter()
                    .chain(pending.retained_service_tier.iter())
                    .find(|choice| choice.id == option.id)
                {
                    option.current = Some(choice.value.clone());
                }
                option
            }));
        }
        task
    }
}

pub(super) struct DiscoveringModel<'a> {
    pub(super) state: &'a Mutex<TaskState>,
    pub(super) generation: u64,
}

impl Drop for DiscoveringModel<'_> {
    fn drop(&mut self) {
        let mut s = self.state.lock();
        if s.discovering_model == Some(self.generation) {
            s.discovering_model = None;
        }
    }
}

impl AgentTask {
    pub(crate) fn normalize_after_restart(&mut self, externally_live: bool) {
        // The agent process did not survive the restart unless another live worker owns it.
        if !externally_live {
            if matches!(self.status, AgentStatus::Running | AgentStatus::NeedsInput | AgentStatus::Starting) {
                let was_waiting_for_input = self.status == AgentStatus::NeedsInput;
                let approval_mode = config::approval_fingerprint(&self.config);
                self.status = AgentStatus::Ready;
                self.error = None;
                self.unread = true;
                self.interrupted = Some(Box::new(AgentInterrupted {
                    reason: InterruptionReason::UnexpectedExit,
                    at_ms: self.updated_ms,
                    was_waiting_for_input,
                    approval_mode,
                    auto_resume_once: false,
                }));
            }
            self.retry = None;
            self.background.clear();
            let waiting = std::mem::take(&mut self.steering);
            self.queue.splice(0..0, waiting);
        }
        // Archived tasks' next sessions report their own commands.
        if self.status == AgentStatus::Archived {
            self.commands = Vec::new();
        }
    }

    pub(crate) fn turn_checkpoint_expired(&self, turn: usize) -> bool {
        self.expired_checkpoints.as_ref().is_some_and(|expired| turn < expired.turns as usize)
    }

    pub(crate) fn baseline_checkpoint_expired(&self) -> bool {
        self.expired_checkpoints.as_ref().is_some_and(|expired| expired.baseline)
    }
}

pub(super) fn is_false(b: &bool) -> bool {
    !*b
}

pub(super) fn is_zero(n: &u32) -> bool {
    *n == 0
}
