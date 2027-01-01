//! Messages to a task, its queue and `!` commands.

use super::AgentManager;
use crate::model::{AgentPrompt, AgentQueued, AgentStatus, ScheduledTurnMeta};
use crate::task::state::AutonomousTurn;
use crate::task::turn::prompt::clean;
use ide_core::{IdeError, IdeResult};
use std::sync::atomic::Ordering;

impl AgentManager {
    /// Sends a message. While the agent works it is queued, or with `now` the current turn
    /// is cancelled and the message goes next.
    pub async fn prompt(&self, id: &str, prompt: AgentPrompt, now: bool) -> IdeResult<()> {
        self.prompt_inner(id, prompt, now, None).await
    }

    /// Sends or queues a scheduled turn (`SameTask`, `Send Later`, or `/loop`), carrying its
    /// provenance through `AgentTask::queue` so trust, worktree confinement, and the interactive
    /// approval ceiling are re-verified right before dispatch.
    pub async fn prompt_scheduled(&self, id: &str, prompt: AgentPrompt, meta: ScheduledTurnMeta) -> IdeResult<()> {
        let task = self.task(id)?;
        task.verify_worktree_cwd_confined()?;
        if !task.state.lock().busy {
            self.enforce_scheduled_turn_permissions(id, meta.permissions, &meta.extra_choices).await?;
        }
        self.prompt_inner(id, prompt, false, Some(meta)).await
    }

    async fn prompt_inner(
        &self,
        id: &str,
        prompt: AgentPrompt,
        now: bool,
        scheduled: Option<ScheduledTurnMeta>,
    ) -> IdeResult<()> {
        let task = self.task(id)?;
        task.verify_worktree_cwd_confined()?;
        let prompt = clean(prompt).ok_or_else(|| IdeError::invalid("empty message"))?;
        // An agent that takes messages mid-turn gets it right away (never for scheduled turns,
        // which must run their own dispatch trust and permission checks).
        let prompt = match now && scheduled.is_none() {
            true => {
                // The agent can't be steered before the turn's own message is sent, and cancelling would drop the turn
                // the user means to steer: the message waits for it.
                let queued = {
                    let mut s = task.state.lock();
                    if s.task.status == AgentStatus::Archived {
                        return Err(IdeError::invalid("the task is archived"));
                    }
                    if s.discovering_model.is_some() {
                        return Err(IdeError::unavailable("Model settings are still loading"));
                    }
                    let preparing = s.busy
                        && !task.prompt_sent.load(Ordering::Acquire)
                        && s.autonomous != AutonomousTurn::Running
                        && s.task.retry.is_none()
                        && task.can_steer_prompt(&s, &prompt);
                    if preparing {
                        let id = uuid::Uuid::new_v4().simple().to_string();
                        s.task.queue.push(AgentQueued { id, prompt: prompt.clone(), scheduled: None });
                    }
                    preparing
                };
                if queued {
                    task.persist();
                    task.emit_task();
                    return Ok(());
                }
                match task.steer(prompt, false).await {
                    Ok(()) => return Ok(()),
                    Err(prompt) => prompt,
                }
            }
            false => prompt,
        };
        let mut queued_id = None;
        let start = {
            let mut s = task.state.lock();
            if s.removing_worktree {
                return Err(IdeError::invalid("the worktree is being removed"));
            }
            if s.task.status == AgentStatus::Archived {
                return Err(IdeError::invalid("the task is archived"));
            }
            if s.discovering_model.is_some() {
                return Err(IdeError::unavailable("Model settings are still loading"));
            }
            if s.busy {
                let item = AgentQueued { id: uuid::Uuid::new_v4().simple().to_string(), prompt, scheduled };
                queued_id = Some(item.id.clone());
                if now {
                    s.task.queue.insert(0, item);
                    // Mark before releasing the lock so a turn finishing during `persist()` still dispatches it.
                    task.send_now.store(true, Ordering::Release);
                } else {
                    s.task.queue.push(item);
                }
                None
            } else {
                let epoch = self.shared.shutdown_epoch();
                s.busy = true;
                s.task.prompt_suggestions.clear();
                s.pending_prompt = Some(prompt.clone());
                s.active_scheduled_turn = scheduled.clone();
                // A run watcher reads the status before the spawned turn shows its prompt, and
                // would take the previous turn's `Ready` for the end of this one.
                if scheduled.is_some() {
                    s.change_status(AgentStatus::Starting, None);
                }
                Some((prompt, scheduled, epoch))
            }
        };
        match start {
            Some((prompt, sched, epoch)) => {
                self.shared.runtime.spawn(async move { task.run_scheduled(prompt, sched, epoch).await });
            }
            None => {
                task.persist();
                task.emit_task();
                // The turn may have ended meanwhile, and the message be the one that runs now.
                if now && task.state.lock().task.queue.iter().any(|item| Some(&item.id) == queued_id.as_ref()) {
                    task.cancel();
                }
            }
        }
        Ok(())
    }

    /// Runs `command` (a composer line starting with `!`) in the task's folder with the user's
    /// shell, without starting a turn: it shows as one entry with its output and exit code,
    /// and goes to the agent with the next message.
    pub async fn run_shell(&self, id: &str, command: &str, cancel: ide_core::CancellationToken) -> IdeResult<()> {
        let task = self.task(id)?;
        let command = command.trim();
        if command.is_empty() {
            return Err(IdeError::invalid("empty command"));
        }
        let cwd = {
            let s = task.state.lock();
            if s.task.status == AgentStatus::Archived {
                return Err(IdeError::invalid("the task is archived"));
            }
            s.task.cwd.0.clone()
        };
        task.shell(command, &cwd, &cancel).await;
        Ok(())
    }

    /// Drops a queued message.
    pub fn unqueue(&self, id: &str, queued: &str) -> IdeResult<AgentQueued> {
        self.task(id)?.take_queued(queued, false).map(|(item, _, _)| item)
    }

    /// Sends queued message `queued` now: into the running turn when the agent takes
    /// messages mid-turn, else next, cancelling the current turn if there is one.
    pub async fn send_queued_now(&self, id: &str, queued: &str) -> IdeResult<()> {
        let task = self.task(id)?;
        if task.state.lock().task.steering.iter().any(|item| item.id == queued) {
            task.steer_now(queued).await;
            return Ok(());
        }
        let (item, busy, epoch) = task.take_queued(queued, true)?;
        let scheduled = item.scheduled;
        if !busy {
            task.state.lock().active_scheduled_turn = scheduled.clone();
            self.shared.runtime.spawn(async move { task.run_scheduled(item.prompt, scheduled, epoch).await });
            return Ok(());
        }
        // Out of the queue while it is steered, so the turn ending meanwhile doesn't send it twice.
        // Scheduled items never steer mid-turn so their dispatch trust & ceiling checks run first.
        let prompt = if scheduled.is_none() {
            match task.steer(item.prompt, true).await {
                Ok(()) => return Ok(()),
                Err(prompt) => prompt,
            }
        } else {
            item.prompt
        };
        let start = {
            let mut s = task.state.lock();
            if s.busy {
                s.task.queue.insert(0, AgentQueued { id: item.id, prompt, scheduled });
                // Mark before releasing the lock so a turn finishing during `persist()` still dispatches it.
                task.send_now.store(true, Ordering::Release);
                None
            } else {
                // The turn ended while steering was tried: nothing is left to interrupt.
                let epoch = self.shared.shutdown_epoch();
                s.busy = true;
                s.task.prompt_suggestions.clear();
                s.active_scheduled_turn = scheduled.clone();
                Some((prompt, scheduled, epoch))
            }
        };
        match start {
            Some((prompt, sched, epoch)) => {
                self.shared.runtime.spawn(async move { task.run_scheduled(prompt, sched, epoch).await });
            }
            None => {
                task.persist();
                task.emit_task();
                // The turn may have ended meanwhile, and the message be the one that runs now.
                if task.state.lock().task.queue.iter().any(|item| item.id == queued) {
                    task.cancel();
                }
            }
        }
        Ok(())
    }
}
