//! Writing the task file: coalesced, in order, and never after a delete.

#[cfg(test)]
use super::TASK_FILE_COPIES;
use super::{History, TaskFile};
use crate::conversation::SavedSubagent;
use crate::model::{AgentEntry, AgentInterrupted, AgentShutdownReason, AgentStatus};
use crate::task::state::AutonomousTurn;
use crate::task::turn::checkout::{running_turn, turn_starts};
use crate::task::turn::prompt::file_name;
use crate::task::{Task, config, now_ms};
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::collections::HashMap;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// A save asked for with `persist_soon` waits this long for others to join it.
pub(crate) const SAVE_DELAY: Duration = Duration::from_millis(250);

/// What the task's file on disk holds.
#[derive(Default)]
pub(crate) struct SavedFile {
    /// Set by `delete`: nothing is written any more.
    pub(crate) deleted: bool,
    /// The saves asked for that the file holds.
    saved: u64,
}

impl Task {
    /// Writes the task file, with everything changed so far, before it returns.
    pub(crate) fn persist(&self) {
        self.saves_asked.fetch_add(1, Ordering::AcqRel);
        self.save();
    }

    pub(crate) fn persist_for_epoch(&self, epoch: u64) {
        let mut file = self.file.lock();
        if self.shared.shut_down_since(epoch) {
            return;
        }
        self.saves_asked.fetch_add(1, Ordering::AcqRel);
        self.save_locked(&mut file);
    }

    /// Has the task file written within `SAVE_DELAY`, once for every change asked for by then:
    /// for what the next `persist` (the turn's next stop, shutdown) saves anyway, and a crash
    /// before it costs at most what changed in this window.
    #[cfg(test)]
    pub(crate) fn persist_soon(self: &Arc<Self>) {
        let epoch = self.shared.shutdown_epoch();
        self.persist_soon_for_epoch(epoch);
    }

    pub(crate) fn persist_soon_for_epoch(self: &Arc<Self>, epoch: u64) {
        if self.shared.shut_down_since(epoch) {
            return;
        }
        self.saves_asked.fetch_add(1, Ordering::AcqRel);
        self.save_full.store(true, Ordering::Release);
        self.schedule_save(epoch);
    }

    /// Like [`Self::persist_soon_for_epoch`], but a save that only has subagent progress
    /// writes the sidecar instead of cloning and rewriting the whole task file.
    pub(in crate::task) fn persist_subagents_soon_for_epoch(self: &Arc<Self>, epoch: u64) {
        if self.shared.shut_down_since(epoch) {
            return;
        }
        self.saves_asked.fetch_add(1, Ordering::AcqRel);
        self.schedule_save(epoch);
    }

    fn schedule_save(self: &Arc<Self>, epoch: u64) {
        if !self.save_scheduled.swap(true, Ordering::AcqRel) {
            let task = self.clone();
            self.shared.runtime.spawn(async move {
                tokio::time::sleep(SAVE_DELAY).await;
                if task.shared.shut_down_since(epoch) {
                    return;
                }
                task.save_scheduled.store(false, Ordering::Release);
                let full = task.save_full.swap(false, Ordering::AcqRel);
                let _ = tokio::task::spawn_blocking(move || {
                    if full {
                        task.save_for_epoch(epoch);
                    } else {
                        task.save_subagents_for_epoch(epoch);
                    }
                })
                .await;
            });
        }
    }

    /// Writes the file unless it holds every save asked for. The state is locked only to copy
    /// it: turning a long transcript into JSON and writing it is no reader's wait.
    fn save(&self) {
        // Held from the copy to the rename, so saves land in order and none follows a delete.
        let mut file = self.file.lock();
        self.save_locked(&mut file);
    }

    fn save_for_epoch(&self, epoch: u64) {
        let mut file = self.file.lock();
        if self.shared.shut_down_since(epoch) {
            return;
        }
        self.save_locked(&mut file);
    }

    fn save_subagents_for_epoch(&self, epoch: u64) {
        let mut file = self.file.lock();
        if self.shared.shut_down_since(epoch) {
            return;
        }
        if self.save_full.load(Ordering::Acquire) {
            self.save_locked(&mut file);
            return;
        }
        self.save_subagents_locked(&mut file);
    }

    pub(in crate::task) fn save_locked(&self, file: &mut SavedFile) {
        // Read before the copy: whatever was asked for up to now is in it.
        let asked = self.saves_asked.load(Ordering::Acquire);
        // A throwaway task is never written: one its caller couldn't delete (a window closed
        // while it ran) is gone after a restart.
        if file.deleted || file.saved >= asked || self.state.lock().ephemeral {
            return;
        }
        let copy = {
            let s = self.state.lock();
            if s.history.unreadable {
                tracing::warn!("not saving agent task {}: its conversation couldn't be read", self.id);
                return;
            }
            #[cfg(test)]
            {
                *TASK_FILE_COPIES.lock().entry(s.task.id.clone()).or_default() += 1;
            }
            TaskFile {
                task: s.task.clone(),
                session_id: s.session_id.clone(),
                entries: s.history.conversation.main.entries.clone(),
                wanted: s.wanted.clone(),
                pending_model: None,
                pending_switch: s.pending_model.clone(),
                before: (*s.before).clone(),
                saved: s.saved.clone(),
                touched: s.touched.as_deref().cloned(),
                ide_saves: s.ide_saves.clone(),
                turn: None,
                turns: s.history.turns.iter().map(|t| t.as_deref().cloned()).collect(),
                unsent_turns: s.history.unsent_turns.clone(),
                subagents: s.history.conversation.saved_subagents(),
                pending_rollback: s.pending_rollback,
                title_renamed: s.title_renamed,
                auto_title: s.auto_title.clone(),
                ephemeral: s.ephemeral,
                pending_native_fork: s.pending_native_fork.clone(),
                context_usage: s.context_usage.clone(),
            }
        };
        let bytes = serde_json::to_vec(&copy);
        drop(copy);
        let path = self.shared.paths.store_dir.join(format!("{}.json", self.id));
        match bytes.map_err(|e| e.to_string()).and_then(|b| write_file(&path, &b)) {
            Ok(()) => {
                file.saved = asked;
                remove_subagent_sidecar(&path);
            }
            Err(e) => tracing::warn!("saving agent task {}: {e}", self.id),
        }
    }

    /// Writes only the subagent conversations and cards, so a long transcript is neither
    /// cloned under the state lock nor rewritten while subagents tick.
    fn save_subagents_locked(&self, file: &mut SavedFile) {
        if file.deleted || self.state.lock().ephemeral {
            return;
        }
        let copy = {
            let s = self.state.lock();
            if s.history.unreadable {
                tracing::warn!("not saving agent task {}: its conversation couldn't be read", self.id);
                return;
            }
            SubagentSidecar {
                subagents: s.history.conversation.saved_subagents(),
                cards: s
                    .history
                    .conversation
                    .saved_subagent_cards()
                    .into_iter()
                    .map(|(owner, entry)| SavedSubagentCard { owner, entry })
                    .collect(),
            }
        };
        let path = subagent_sidecar_path(&self.shared.paths.store_dir.join(format!("{}.json", self.id)));
        match serde_json::to_vec(&copy).map_err(|e| e.to_string()).and_then(|b| write_sidecar(&path, &b)) {
            Ok(()) => {}
            Err(e) => tracing::warn!("saving subagents of agent task {}: {e}", self.id),
        }
    }

    /// Settles any turn interrupted by `shutdown()` and flushes unsaved state without
    /// rewriting untouched or archived tasks.
    pub(crate) fn finish_shutdown(&self, was_live: bool, reason: AgentShutdownReason) {
        let mut file = self.file.lock();
        let auto_resume_once = self.auto_resume_on_close.swap(false, Ordering::AcqRel);
        let settled = {
            let mut s = self.state.lock();
            let archived = s.task.status == AgentStatus::Archived;
            let in_flight = !archived
                && (s.busy
                    || matches!(s.task.status, AgentStatus::Running | AgentStatus::NeedsInput | AgentStatus::Starting));
            if was_live || s.busy || in_flight {
                let was_waiting_for_input = s.task.status == AgentStatus::NeedsInput;
                s.requeue_steering();
                s.turn_ended(&self.shared);
                s.busy = false;
                s.autonomous = AutonomousTurn::Idle;
                let mut pushed_unsent = false;
                if let Some(unsent) = s.pending_prompt.take()
                    && !archived
                {
                    let attachments = unsent
                        .files
                        .iter()
                        .map(|f| file_name(&f.0))
                        .chain(unsent.images.iter().map(|i| i.name.clone().unwrap_or_else(|| "image".into())))
                        .collect();
                    s.history.conversation.main.push(AgentEntry::User {
                        text: unsent.text,
                        attachments,
                        images: unsent.images,
                        sent_ms: Some(now_ms()),
                        done_ms: None,
                        steered: false,
                        recovery: None,
                        retry_attempt: None,
                        turn_summary: None,
                    });
                    pushed_unsent = true;
                }
                if s.history.is_loaded()
                    && (pushed_unsent
                        || (in_flight
                            && !self.prompt_sent.load(Ordering::Acquire)
                            && running_turn(&s.history.conversation.main.entries).is_some()))
                    && let Some(turn_idx) = turn_starts(&s.history.conversation.main.entries).len().checked_sub(1)
                {
                    s.history.unsent_turns.insert(turn_idx as u32);
                }
                if in_flight {
                    let approval_mode = config::approval_fingerprint(&s.task.config);
                    s.task.status = AgentStatus::Ready;
                    s.task.error = None;
                    s.task.unread = true;
                    s.task.interrupted = Some(Box::new(AgentInterrupted {
                        reason: reason.into(),
                        at_ms: now_ms(),
                        was_waiting_for_input,
                        approval_mode,
                        auto_resume_once: auto_resume_once && !was_waiting_for_input,
                    }));
                }
                s.task.retry = None;
                s.task.background.clear();
                s.background_tasks.clear();
                if s.history.is_loaded() {
                    s.history.conversation.settle(now_ms());
                }
                true
            } else {
                false
            }
        };
        if settled {
            self.cancel_pending.store(false, Ordering::Release);
            self.explicit_stop.store(false, Ordering::Release);
            self.send_now.store(false, Ordering::Release);
            self.prompt_sent.store(false, Ordering::Release);
            self.saves_asked.fetch_add(1, Ordering::AcqRel);
        }
        self.save_locked(&mut file);
        self.save_scheduled.store(false, Ordering::Release);
    }
}

/// How many times each file was written, in test builds: lets a test count a task's saves.
#[cfg(test)]
pub(crate) static FILE_WRITES: std::sync::LazyLock<parking_lot::Mutex<HashMap<PathBuf, u32>>> =
    std::sync::LazyLock::new(parking_lot::Mutex::default);

pub(crate) fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        // Without the flush, a power loss can keep the rename but not the data,
        // and this file is the only copy of the conversation.
        ide_vfs::sync(&file, path)?;
        drop(file);
        std::fs::rename(&tmp, path)
    })()
    .map_err(|e| e.to_string())?;
    #[cfg(test)]
    {
        *FILE_WRITES.lock().entry(path.to_owned()).or_default() += 1;
    }
    Ok(())
}

/// Subagent progress saved beside the task file, without rewriting the transcript.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubagentSidecar {
    subagents: Vec<SavedSubagent>,
    cards: Vec<SavedSubagentCard>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedSubagentCard {
    owner: Option<String>,
    entry: AgentEntry,
}

pub(crate) fn subagent_sidecar_path(task_file: &Path) -> PathBuf {
    task_file.with_extension("subagents")
}

pub(super) fn overlay_subagent_sidecar(history: &mut History, task_file: &Path) {
    let path = subagent_sidecar_path(task_file);
    let Ok(bytes) = std::fs::read(&path) else { return };
    match serde_json::from_slice::<SubagentSidecar>(&bytes) {
        Ok(save) => {
            history.conversation.restore_subagents(
                save.subagents,
                save.cards.into_iter().map(|card| (card.owner, card.entry)).collect(),
            );
        }
        Err(e) => tracing::warn!("reading subagents of agent task {}: {e}", path.display()),
    }
}

fn write_sidecar(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("subagents.tmp");
    std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path)).map_err(|e| e.to_string())
}

fn remove_subagent_sidecar(task_file: &Path) {
    let _ = std::fs::remove_file(subagent_sidecar_path(task_file));
}
