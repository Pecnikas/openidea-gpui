//! Tasks that a restart or an outage interrupted.

use super::AgentManager;
use crate::model::{
    AgentEntry, AgentEvent, AgentInterrupted, AgentPrompt, AgentRecoveryReport, AgentStatus, InterruptionReason,
    Isolation,
};
use crate::task::turn::recovery::MAX_CONCURRENT_AUTO_RESUMES;
use crate::task::turn::{continuation_prompt_for, unanswered_prompt};
use crate::task::{Task, config, now_ms};
use ide_core::{IdeError, IdeResult};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl AgentManager {
    /// Resumes an interrupted task with a continuation turn (or immediately wakes a task
    /// waiting in the transient network outage loop).
    pub fn resume(&self, id: &str) -> IdeResult<()> {
        let task = self.task(id)?;
        enum Action {
            WakeNetwork,
            Run { prompt: AgentPrompt, recovery: Option<InterruptionReason>, truncated: bool, epoch: u64 },
        }
        let action = {
            let mut s = task.state.lock();
            if s.task.status == AgentStatus::Archived {
                return Err(IdeError::invalid("the task is archived"));
            }
            if s.discovering_model.is_some() {
                return Err(IdeError::unavailable("Model settings are still loading"));
            }
            if s.busy {
                if s.task.retry.as_ref().is_some_and(|r| r.deadline_ms.is_some()) {
                    Action::WakeNetwork
                } else {
                    return Err(IdeError::invalid("the agent is already running"));
                }
            } else {
                let Some(interrupted) = s.task.interrupted.take() else {
                    return Err(IdeError::invalid("the task is not interrupted"));
                };
                s.task.unread = false;
                let unsent_initial = s.session_id.is_none()
                    && s.history.conversation.main.entries.len() == 1
                    && matches!(&s.history.conversation.main.entries[0], AgentEntry::User { steered: false, .. });
                // A turn that failed (rather than one stopped by a window close or quit) before any
                // output may never have reached the agent's history.
                let failed = matches!(
                    interrupted.reason,
                    InterruptionReason::NetworkTimeout | InterruptionReason::CursorCapacity
                );
                let unanswered = unanswered_prompt(&s.history.conversation.main.entries).filter(|_| failed);
                let (prompt, recovery, truncated) = if unsent_initial {
                    let popped = s.history.conversation.main.entries.pop();
                    s.history.conversation.truncate(0);
                    Self::finish_rewind(&mut s, 0, Vec::new());
                    match popped {
                        Some(AgentEntry::User { text, images, .. }) => {
                            (AgentPrompt { text, images, ..Default::default() }, None, true)
                        }
                        _ => (continuation_prompt_for(interrupted.reason), Some(interrupted.reason), false),
                    }
                } else if let Some((text, images)) = unanswered {
                    // The agent may never have recorded that prompt: send it again.
                    (AgentPrompt { text, images, ..Default::default() }, Some(interrupted.reason), false)
                } else {
                    (continuation_prompt_for(interrupted.reason), Some(interrupted.reason), false)
                };
                let epoch = self.shared.shutdown_epoch();
                s.busy = true;
                s.task.prompt_suggestions.clear();
                Action::Run { prompt, recovery, truncated, epoch }
            }
        };
        match action {
            Action::WakeNetwork => {
                task.force_resume_now.store(true, Ordering::Release);
                task.network_poke.notify_waiters();
            }
            Action::Run { prompt, recovery, truncated, epoch } => {
                if truncated {
                    task.streamed.lock().clear();
                    self.shared.emit(AgentEvent::Truncated { task: id.to_owned(), length: 0 });
                }
                self.shared.runtime.spawn(async move { task.run_with_recovery(prompt, None, recovery, epoch).await });
            }
        }
        Ok(())
    }

    /// Resumes every currently interrupted task and returns their IDs.
    pub fn resume_all_interrupted(&self) -> IdeResult<Vec<String>> {
        let mut candidates: Vec<(String, f64)> = self
            .tasks
            .read()
            .values()
            .filter_map(|task| {
                let s = task.state.lock();
                if s.task.status == AgentStatus::Archived || s.busy {
                    return None;
                }
                Some((task.id.clone(), s.task.interrupted.as_ref()?.at_ms))
            })
            .collect();
        candidates.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut resumed = Vec::new();
        for (id, _) in candidates {
            if self.resume(&id).is_ok() {
                resumed.push(id);
            }
        }
        Ok(resumed)
    }

    /// Clears a task's interrupted state without sending a continuation prompt.
    pub fn dismiss_interrupted(&self, id: &str) -> IdeResult<()> {
        let task = self.task(id)?;
        let changed = {
            let mut s = task.state.lock();
            let had_interrupted = s.task.interrupted.take().is_some();
            let had_unread = std::mem::replace(&mut s.task.unread, false);
            had_interrupted || had_unread
        };
        if changed {
            task.persist();
            task.emit_task();
        }
        Ok(())
    }

    /// Overrides the recovery / network auto-retry window (`None` = global default,
    /// `Some(0)` = Off / Ask, `Some(m)` = `m` minutes) for task `id`.
    pub fn set_recovery_window(&self, id: &str, minutes: Option<u32>) -> IdeResult<()> {
        if let Some(m) = minutes
            && m > 7 * 24 * 60
        {
            return Err(IdeError::invalid("recovery window exceeds maximum"));
        }
        let task = self.task(id)?;
        let changed = {
            let mut s = task.state.lock();
            if s.task.recovery_window_mins == minutes {
                false
            } else {
                s.task.recovery_window_mins = minutes;
                true
            }
        };
        if changed {
            task.persist();
            task.emit_task();
            task.network_poke.notify_waiters();
        }
        Ok(())
    }

    /// Arms or clears the one-shot auto-resume flag on active/interrupted tasks before
    /// closing the project window or quitting OpenIDEA.
    pub fn set_auto_resume_once(&self, ids: &[String], enabled: bool) {
        for id in ids {
            let Ok(task) = self.task(id) else { continue };
            task.auto_resume_on_close.store(enabled, Ordering::Release);
            let changed = {
                let mut s = task.state.lock();
                if let Some(intr) = s.task.interrupted.as_deref_mut()
                    && intr.auto_resume_once != enabled
                {
                    intr.auto_resume_once = enabled && !intr.was_waiting_for_input;
                    true
                } else {
                    false
                }
            };
            if changed {
                task.persist();
                task.emit_task();
            }
        }
    }

    /// Wakes any task waiting in the transient network outage retry loop (e.g. when the
    /// frontend receives a browser `online` event) so reachability is probed immediately.
    pub fn poke_network(&self) {
        let tasks: Vec<Arc<Task>> = self.tasks.read().values().cloned().collect();
        for task in tasks {
            task.network_poke.notify_waiters();
        }
    }

    /// Reconciles interrupted tasks once per `AgentManager` incarnation according to the
    /// user's recovery policy and safety guardrails, returning what was auto-resumed vs left
    /// waiting for manual confirmation.
    pub fn reconcile_interrupted(&self) -> AgentRecoveryReport {
        let first_reconcile = !self.shared.reconciled.swap(true, Ordering::AcqRel);
        let (default_window, policy) = self.shared.recovery_settings();
        let now = now_ms();

        struct ReconcileCandidate {
            handle: Arc<Task>,
            intr: AgentInterrupted,
            isolation: Isolation,
            cwd: PathBuf,
            override_mins: Option<u32>,
            safe_session: bool,
            current_fp: Option<String>,
        }

        let handles: Vec<Arc<Task>> = self.tasks.read().values().cloned().collect();
        let mut active_local_cwds: HashSet<PathBuf> = HashSet::new();
        let mut interrupted_local_counts: HashMap<PathBuf, usize> = HashMap::new();
        let mut candidates: Vec<ReconcileCandidate> = Vec::new();

        let canon = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        for handle in &handles {
            let s = handle.state.lock();
            if s.task.status == AgentStatus::Archived {
                continue;
            }
            let cwd = canon(&s.task.cwd.0);
            if s.busy || matches!(s.task.status, AgentStatus::Starting | AgentStatus::Running | AgentStatus::NeedsInput)
            {
                if s.task.isolation == Isolation::Local {
                    active_local_cwds.insert(cwd);
                }
                continue;
            }
            if let Some(intr) = s.task.interrupted.as_deref() {
                if s.task.isolation == Isolation::Local {
                    *interrupted_local_counts.entry(cwd.clone()).or_insert(0) += 1;
                }
                let current_fp = config::approval_fingerprint(&s.task.config);
                let safe_session = !s.ephemeral;
                candidates.push(ReconcileCandidate {
                    handle: handle.clone(),
                    intr: intr.clone(),
                    isolation: s.task.isolation,
                    cwd,
                    override_mins: s.task.recovery_window_mins,
                    safe_session,
                    current_fp,
                });
            }
        }

        candidates.sort_by(|a, b| b.intr.at_ms.total_cmp(&a.intr.at_ms));

        let mut auto_resumed = Vec::new();
        let mut remaining = Vec::new();

        for ReconcileCandidate { handle, intr, isolation, cwd, override_mins, safe_session, current_fp } in candidates {
            let window_mins = override_mins.unwrap_or_else(|| default_window.minutes());
            let within_window = window_mins > 0 && (now - intr.at_ms) <= (window_mins as f64) * 60_000.0;
            let policy_allows = if intr.auto_resume_once {
                true
            } else {
                match policy {
                    ide_core::settings::ResumeInterruptedPolicy::Off
                    | ide_core::settings::ResumeInterruptedPolicy::Ask => false,
                    ide_core::settings::ResumeInterruptedPolicy::Restart => {
                        matches!(intr.reason, InterruptionReason::Restart | InterruptionReason::BackendUpgrade)
                    }
                    ide_core::settings::ResumeInterruptedPolicy::Window => within_window,
                }
            };
            let local_conflict = isolation == Isolation::Local
                && (active_local_cwds.contains(&cwd) || interrupted_local_counts.get(&cwd).copied().unwrap_or(0) > 1);
            let approval_drifted = intr.approval_mode != current_fp;
            let eligible = first_reconcile
                && policy_allows
                && intr.reason != InterruptionReason::CursorCapacity
                && safe_session
                && !intr.was_waiting_for_input
                && !approval_drifted
                && !local_conflict
                && auto_resumed.len() < MAX_CONCURRENT_AUTO_RESUMES
                && handle.record_auto_resume_attempt(now);

            if eligible && self.resume(&handle.id).is_ok() {
                if isolation == Isolation::Local {
                    active_local_cwds.insert(cwd);
                }
                auto_resumed.push(handle.id.clone());
            } else {
                if first_reconcile && intr.auto_resume_once {
                    let cleared = {
                        let mut s = handle.state.lock();
                        if let Some(cur) = s.task.interrupted.as_deref_mut()
                            && cur.auto_resume_once
                        {
                            cur.auto_resume_once = false;
                            true
                        } else {
                            false
                        }
                    };
                    if cleared {
                        handle.persist();
                        handle.emit_task();
                    }
                }
                remaining.push(handle.id.clone());
            }
        }

        AgentRecoveryReport {
            instance_id: self.shared.instance_id.clone(),
            first_reconcile,
            auto_resumed,
            interrupted: remaining,
        }
    }
}
