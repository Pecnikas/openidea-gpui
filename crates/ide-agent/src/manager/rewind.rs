//! Taking a conversation back to an earlier message, its files included.

use super::AgentManager;
use crate::conversation::Conversation;
use crate::manager::changes::vcs;
use crate::manager::fork::set_openidea_meta;
use crate::model::{AgentEntry, AgentEvent, AgentPrompt};
use crate::providers::provider;
use crate::task::state::{BusyGuard, TaskState};
use crate::task::store::checkpoint_retention;
use crate::task::turn::checkout::{turn_never_ran, turn_starts};
use crate::task::{Task, now_ms};
use crate::worktree;
use ide_core::{IdeError, IdeResult};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

impl AgentManager {
    /// Drops the task's turns after its first `turns`, in the agent's session and in the
    /// conversation; returns the message that started the first dropped turn. With `files`,
    /// the files the dropped turns changed go back as they were when the first of them
    /// started; otherwise they stay as they are.
    pub async fn rollback(&self, id: &str, turns: u32, files: bool) -> IdeResult<Option<AgentPrompt>> {
        let task = self.task(id)?;
        let (starts, cut, sent_dropped) = {
            let mut s = task.state.lock();
            if s.busy {
                return Err(IdeError::invalid("wait until the agent is done"));
            }
            let starts = turn_starts(&s.history.conversation.main.entries);
            let Some(&cut) = starts.get(turns as usize) else { return Ok(None) };
            let sent_dropped =
                (turns as usize..starts.len()).filter(|&t| !turn_never_ran(&s, &starts, t)).count() as u32;
            s.busy = true;
            (starts, cut, sent_dropped)
        };
        let guard = BusyGuard(task.clone());
        // Read and checked before anything changes: a file that can't go back stops it all.
        let (planned, kept_saves) =
            if files { self.plan_rewind(&task, turns as usize, starts.len()).await? } else { Default::default() };
        // The agent's session never saw the dropped turns: nothing to rewind there.
        if turns > 0 && sent_dropped == 0 {
            let restamped = self.write_rewind(&task, planned).await?;
            self.notify_kept_saves(id, kept_saves);
            let (first, dir, kept) = {
                let mut s = task.state.lock();
                let first = match s.history.conversation.main.entries.get(cut) {
                    Some(AgentEntry::User { text, .. }) => {
                        Some(AgentPrompt { text: text.clone(), ..Default::default() })
                    }
                    _ => None,
                };
                s.history.conversation.truncate(cut);
                s.task.updated_ms = now_ms();
                Self::finish_rewind(&mut s, turns as usize, restamped);
                (first, task.turn_dir(), s.history.turns.clone())
            };
            drop(guard);
            task.streamed.lock().clear();
            task.persist();
            self.shared.emit(AgentEvent::Truncated { task: id.to_owned(), length: cut as u32 });
            task.emit_task();
            self.prune_turn_copies(dir, kept).await;
            return Ok(first);
        }
        // Dropping every turn starts the conversation over, which needs no agent-side
        // rewind — and some agents cannot rewind past their first turn (a resumed
        // Claude Code session). A fresh session avoids both.
        if turns == 0 {
            // Commands beyond the reach of `kill` could rewrite the files we're about to restore.
            let claude = task
                .live
                .lock()
                .as_ref()
                .filter(|live| live.driver == provider::Driver::Claude)
                .map(|live| (live.peer.clone(), live.session.clone()));
            if let Some((peer, session)) = claude {
                let stop =
                    peer.request::<_, Value>("_openidea/stop_with_commands", json!({ "sessionId": session }), None);
                match tokio::time::timeout(Duration::from_secs(10), stop).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(e)) => tracing::warn!("stopping Claude commands before rollback: {e}"),
                    Err(_) => tracing::warn!("timed out stopping Claude commands before rollback"),
                }
            }
            task.kill();
            let restamped = self.write_rewind(&task, planned).await?;
            self.notify_kept_saves(id, kept_saves);
            let (first, dir, kept) = {
                let mut s = task.state.lock();
                let first = match s.history.conversation.main.entries.get(cut) {
                    Some(AgentEntry::User { text, .. }) => {
                        Some(AgentPrompt { text: text.clone(), ..Default::default() })
                    }
                    _ => None,
                };
                s.session_id = None;
                s.pending_model = None;
                s.model_choice += 1;
                s.discovering_model = None;
                s.history.conversation = Conversation::default();
                s.settle_stopped_work();
                // The fresh session reports its own usage; nothing carries over.
                s.task.usage = None;
                s.invalidate_context_usage();
                s.pending_rollback = 0;
                s.task.updated_ms = now_ms();
                Self::finish_rewind(&mut s, 0, restamped);
                (first, task.turn_dir(), s.history.turns.clone())
            };
            drop(guard);
            task.streamed.lock().clear();
            task.persist();
            self.shared.emit(AgentEvent::Truncated { task: id.to_owned(), length: 0 });
            task.emit_task();
            self.prune_turn_copies(dir, kept).await;
            return Ok(first);
        }
        let epoch = self.shared.shutdown_epoch();
        let live = task.ensure_session(epoch).await.map_err(IdeError::internal)?;
        if !live.capabilities.rollback {
            return Err(IdeError::invalid("this agent can't undo turns"));
        }
        let drop_turns = sent_dropped;
        let mut params = json!({ "sessionId": live.session, "turns": drop_turns });
        task.add_subagent_links(&mut params, cut);
        if live.driver == provider::Driver::Codex {
            let mut s = task.state.lock();
            let (dropped, resumed) = task.cancel_dropped_requests(&mut s, cut);
            if !dropped.is_empty() {
                set_openidea_meta(&mut params, "droppedSubagents", json!(dropped));
            }
            if resumed {
                drop(s);
                task.emit_task();
            }
        }
        let _: Value = live
            .peer
            .request("_openidea/rollback", params, None)
            .await
            .map_err(|e| IdeError::internal(task.describe(e)))?;
        let restamped = self.write_rewind(&task, planned).await?;
        self.notify_kept_saves(id, kept_saves);
        // Claude replaces its process on rollback; Codex keeps its subagents running.
        let stopped_work = live.driver == provider::Driver::Claude;
        if stopped_work {
            task.cancel_permissions();
        }
        let (first, dir, kept, dirty) = {
            let mut s = task.state.lock();
            let first = match s.history.conversation.main.entries.get(cut) {
                Some(AgentEntry::User { text, .. }) => Some(AgentPrompt { text: text.clone(), ..Default::default() }),
                _ => None,
            };
            if live.driver == provider::Driver::Codex {
                // A request can arrive while the driver waits for the interrupted turns.
                task.cancel_dropped_requests(&mut s, cut);
            }
            let open: Vec<_> = {
                let pending = task.permissions.lock();
                s.history.conversation.main.entries[cut..]
                    .iter()
                    .filter(|entry| {
                        matches!(entry, AgentEntry::Permission { id, chosen: None, .. } if pending.contains_key(id))
                    })
                    .cloned()
                    .collect()
            };
            s.history.conversation.truncate(cut);
            let mut dirty = if stopped_work { s.settle_stopped_work() } else { Vec::new() };
            for card in open {
                dirty.push((None, s.history.conversation.main.push(card)));
            }
            s.invalidate_context_usage();
            s.task.updated_ms = now_ms();
            Self::finish_rewind(&mut s, turns as usize, restamped);
            (first, task.turn_dir(), s.history.turns.clone(), dirty)
        };
        drop(guard);
        task.streamed.lock().clear();
        task.persist();
        self.shared.emit(AgentEvent::Truncated { task: id.to_owned(), length: cut as u32 });
        if !dirty.is_empty() {
            task.mark_dirty(dirty);
        }
        task.emit_task();
        self.prune_turn_copies(dir, kept).await;
        task.refresh_context_usage(epoch);
        // Undoing may have started the agent: it stops again once idle.
        task.release_when_idle();
        Ok(first)
    }

    /// What rolling the task's files back to the start of its turn `turn` writes.
    async fn plan_rewind(
        &self,
        task: &Arc<Task>,
        turn: usize,
        total_turns: usize,
    ) -> IdeResult<(Vec<worktree::PutBack>, Vec<String>)> {
        let (cwd, start, before, saved, touched, dropped_changed, protected, noop_rewind) = {
            let s = task.state.lock();
            let starts = turn_starts(&s.history.conversation.main.entries);
            let start = s.history.turns.get(turn).cloned().flatten();
            if s.task.turn_checkpoint_expired(turn)
                || (turn == 0 && start.is_none() && s.task.baseline_checkpoint_expired())
            {
                return Err(IdeError::unavailable(checkpoint_retention::EXPIRED));
            }
            let noop_rewind = (turn..total_turns).all(|i| turn_never_ran(&s, &starts, i));
            let start = if noop_rewind {
                None
            } else if start.is_some() {
                start
            } else {
                // Skip leading turns that never reached `session/prompt` (their checkpoint was
                // cancelled before any agent work ran); the first turn that actually ran holds
                // the checkout state before any dropped changes.
                let mut first_active = turn;
                while first_active < total_turns
                    && s.history.turns.get(first_active).and_then(Option::as_ref).is_none()
                    && turn_never_ran(&s, &starts, first_active)
                {
                    first_active += 1;
                }
                if first_active > turn { s.history.turns.get(first_active).cloned().flatten() } else { None }
            };
            let protected = s.protected_saves(if start.is_none() { 0 } else { turn + 1 }, None);
            let dropped_changed = (turn..total_turns)
                .all(|i| match s.history.turns.get(i).and_then(Option::as_ref) {
                    Some(t) => t.changed.is_some(),
                    None => turn_never_ran(&s, &starts, i),
                })
                .then(|| {
                    (turn..total_turns)
                        .filter_map(|i| s.history.turns.get(i).and_then(Option::as_ref))
                        .filter_map(|t| t.changed.as_ref())
                        .flatten()
                        .cloned()
                        .collect::<BTreeSet<String>>()
                });
            (
                s.task.cwd.0.clone(),
                start,
                s.before.clone(),
                s.saved.as_ref().map(|name| self.shared.paths.store_dir.join(name)),
                s.touched.clone(),
                dropped_changed,
                protected,
                noop_rewind,
            )
        };
        if noop_rewind {
            return Ok(Default::default());
        }
        let Some(start) = start else {
            // The task's own start is the first turn's.
            if turn == 0 {
                let at = task.base();
                return vcs(&self.shared, move || {
                    let mut plan = worktree::plan_restore(&at, &before, saved.as_deref(), touched.as_deref())?;
                    let kept: Vec<_> =
                        plan.extract_if(.., |file| protected.contains(&file.rel)).map(|file| file.rel).collect();
                    if !kept.is_empty() {
                        worktree::check_links(&plan)?;
                    }
                    Ok((plan, kept))
                })
                .await;
            }
            return Err(IdeError::invalid(
                "the files weren't recorded as this message was sent: roll them back in the Changes view instead",
            ));
        };
        let dir = task.turn_dir();
        vcs(&self.shared, move || {
            let mut changed = worktree::changed_in_turn(&cwd, &start)?.1;
            // In the project's own checkout, only files the rolled-back turns changed are put back.
            if let Some(touched) = &touched {
                let scope = dropped_changed.as_ref().unwrap_or(touched);
                changed.retain(|rel| scope.contains(rel));
            }
            let kept = protected.into_iter().filter(|rel| changed.remove(rel)).collect();
            Ok((worktree::rewind(&cwd, &start, &dir, &changed)?, kept))
        })
        .await
    }

    /// Writes what `plan_rewind` planned on the blocking VCS pool and computes any `before`
    /// restamps off-lock.
    async fn write_rewind(
        &self,
        task: &Arc<Task>,
        planned: Vec<worktree::PutBack>,
    ) -> IdeResult<Vec<(String, worktree::Stamp)>> {
        if planned.is_empty() {
            return Ok(Vec::new());
        }
        let (before, saved) = {
            let s = task.state.lock();
            (s.before.clone(), s.saved.as_ref().map(|name| self.shared.paths.store_dir.join(name)))
        };
        let review = self.shared.clone();
        vcs(&self.shared, move || {
            let paths: Vec<_> = planned.iter().map(|p| p.path.clone()).collect();
            let restamped = worktree::put_back(planned, &before, saved.as_deref())?;
            review.review_rollback(&paths);
            Ok(restamped)
        })
        .await
    }

    /// Drops the records of the turns from `turn` on and applies any restamps to `before`.
    pub(super) fn finish_rewind(s: &mut TaskState, turn: usize, restamped: Vec<(String, worktree::Stamp)>) {
        s.history.turns.truncate(turn);
        s.history.unsent_turns.retain(|&t| (t as usize) < turn);
        // The messages are gone, the user's files are still in the checkout.
        for at in s.ide_saves.values_mut() {
            *at = (*at).min(turn);
        }
        (s.turn_start_seq, s.turn_end_seq) = (0, Some(0));
        s.task.prompt_suggestions.clear();
        if let Some(expired) = &mut s.task.expired_checkpoints {
            expired.turns = expired.turns.min(turn as u32);
        }
        if !restamped.is_empty() {
            let mut before = (*s.before).clone();
            before.extend(restamped);
            s.before = Arc::new(before);
        }
    }

    async fn prune_turn_copies(&self, dir: PathBuf, kept: Vec<Option<Arc<worktree::TurnStart>>>) {
        let _ = vcs(&self.shared, move || {
            worktree::prune_turn_copies(&dir, kept.iter().flatten().map(|t| &**t));
            Ok(())
        })
        .await;
    }
}
