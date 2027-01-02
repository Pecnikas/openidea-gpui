//! Archiving, renaming, reloading and deleting tasks with their worktrees.

use super::AgentManager;
use crate::extensions::{memory, skills};
use crate::manager::changes::{read_changes, vcs};
use crate::model::{AgentEvent, AgentStatus, AgentTask, Isolation};
use crate::task::cancel::EXIT_WAIT;
use crate::task::store::read_head;
use crate::task::turn::automatic_title;
use crate::task::{Task, now_ms};
use crate::{automation, worktree};
use ide_core::{IdeError, IdeResult, IpcPath};

use std::path::Path;
use std::sync::Arc;

impl AgentManager {
    /// Marks a task as read (`unread = false`) when the user opens or focuses it.
    pub fn mark_read(&self, id: &str) -> IdeResult<()> {
        let task = self.task(id)?;
        let changed = {
            let mut s = task.state.lock();
            std::mem::replace(&mut s.task.unread, false)
        };
        if changed {
            task.persist_soon_for_epoch(self.shared.shutdown_epoch());
            task.emit_task();
        }
        Ok(())
    }

    /// Stops the agent and moves the task to Archived; its worktree stays.
    pub fn archive(&self, id: &str) -> IdeResult<()> {
        let task = self.task(id)?;
        task.retire_subagents();
        task.kill();
        // Not kept while archived; see `AgentManager::new`.
        task.state.lock().task.commands = Vec::new();
        task.set_status(AgentStatus::Archived, None);
        Ok(())
    }

    /// Returns an archived task to the active list without starting the agent.
    pub fn unarchive(&self, id: &str) -> IdeResult<()> {
        let task = self.task(id)?;
        {
            let mut s = task.state.lock();
            if s.task.status != AgentStatus::Archived {
                return Ok(());
            }
            if s.busy {
                return Err(IdeError::invalid("the task is still stopping"));
            }
            s.task.status = AgentStatus::Ready;
            s.task.error = None;
            s.task.updated_ms = now_ms();
        }
        task.persist();
        task.emit_task();
        Ok(())
    }

    /// The agent's own id for task `id`'s session (what its CLI resumes), once it has one.
    pub fn session_id(&self, id: &str) -> IdeResult<Option<String>> {
        Ok(self.task(id)?.state.lock().session_id.clone())
    }

    /// Renames the task. A blank title clears the custom name: the title from before
    /// the user named it comes back, and the agent's own later titles apply again.
    pub fn rename(&self, id: &str, title: &str) -> IdeResult<()> {
        let title = title.trim();
        let task = self.task(id)?;
        if title.is_empty() {
            let changed = {
                let mut s = task.state.lock();
                if !s.title_renamed {
                    false
                } else if let Some(restored) = automatic_title(&s) {
                    let changed = s.task.title != restored || s.title_renamed;
                    s.task.title = restored;
                    s.title_renamed = false;
                    s.auto_title = None;
                    changed
                } else {
                    false
                }
            };
            if changed {
                task.persist();
                task.emit_task();
            }
            return Ok(());
        }
        let title: String = title.chars().take(200).collect();
        {
            let mut s = task.state.lock();
            if s.task.title == title && s.title_renamed {
                return Ok(());
            }
            // The title on screen is the automatic one until the user names the task.
            if !s.title_renamed {
                s.auto_title = Some(s.task.title.clone());
            }
            s.task.title = title;
            s.title_renamed = true;
        }
        task.persist();
        task.emit_task();
        Ok(())
    }

    /// Mirrors a live task snapshot received from an external worker process into this manager
    /// without persisting over the worker's own task file.
    pub fn sync_external_task(&self, snap: AgentTask) {
        self.shared.externally_live_tasks.lock().insert(snap.id.clone());
        if let Some(existing) = self.tasks.read().get(&snap.id).cloned() {
            existing.state.lock().task = snap;
            existing.emit_task();
            return;
        }
        let path = self.shared.paths.store_dir.join(format!("{}.json", snap.id));
        if let Ok(bytes) = std::fs::read(&path)
            && let Ok((mut f, entries)) = read_head(&bytes)
        {
            f.task = snap;
            let restored = Task::restore_saved(f, entries, path, self.shared.clone());
            let emit = restored.clone();
            self.tasks.write().insert(restored.id.clone(), restored);
            emit.emit_task();
        }
    }

    /// Reloads task `id`'s persisted `TaskFile` from disk after an external worker run finishes
    /// so subsequent interactive turns in this process see the latest `session_id` and history.
    pub fn reload_task_from_disk(&self, id: &str) {
        self.shared.externally_live_tasks.lock().remove(id);
        let path = self.shared.paths.store_dir.join(format!("{id}.json"));
        let Ok(bytes) = std::fs::read(&path) else { return };
        let Ok((f, entries)) = read_head(&bytes) else { return };
        if self.has_live_session_or_permission(id) {
            return;
        }
        let restored = Task::restore_saved(f, entries, path, self.shared.clone());
        let emit = restored.clone();
        self.tasks.write().insert(id.to_owned(), restored);
        emit.emit_task();
    }

    /// Updates the automation provenance recorded on task `id` (e.g. when `SameTask` starts a new scheduled run).
    pub fn set_task_automation(&self, id: &str, meta: Option<automation::AgentTaskAutomation>) -> IdeResult<()> {
        let task = self.task(id)?;
        {
            let mut s = task.state.lock();
            s.task.automation = meta.map(Box::new);
            s.task.updated_ms = now_ms();
        }
        task.persist();
        task.emit_task();
        Ok(())
    }

    /// Removes an idle automation worktree task's temporary Git worktree directory while
    /// preserving the task and its conversation history.
    ///
    /// Verifies the worktree's private `git_dir` ownership marker first, checks index + working
    /// tree + commit cleanliness right before non-forced `git worktree remove` when `require_clean`
    /// is `true`, and keeps the checkout untouched on any ownership or Git error.
    pub async fn clean_task_worktree(&self, id: &str, require_clean: bool) -> IdeResult<bool> {
        let task = self.task(id)?;
        self.remove_idle_worktree(&task, require_clean, false).await
    }

    async fn remove_idle_worktree(&self, task: &Arc<Task>, require_clean: bool, deleting: bool) -> IdeResult<bool> {
        // A prompt must not start between checking the idle state and Git's final clean check.
        struct Removing<'a>(&'a Task);
        impl Drop for Removing<'_> {
            fn drop(&mut self) {
                self.0.state.lock().removing_worktree = false;
            }
        }
        let id = task.id.as_str();
        let (cwd, root, base_commit, require_clean) = {
            let mut s = task.state.lock();
            if s.task.isolation != Isolation::Worktree
                || s.removing_worktree
                || s.busy
                || !s.background_tasks.is_empty()
                || matches!(s.task.status, AgentStatus::Starting | AgentStatus::Running | AgentStatus::NeedsInput)
            {
                return Ok(false);
            }
            s.removing_worktree = true;
            (
                s.task.cwd.0.clone(),
                s.task.project_root.clone().map(|p| p.0).unwrap_or_else(|| self.shared.paths.project_root.clone()),
                s.task.base_commit.clone(),
                require_clean || s.task.comparison.is_some(),
            )
        };
        let _removing = Removing(task);
        if !cwd.exists() {
            return Ok(false);
        }
        let shared = self.tasks.read().values().any(|t| t.id != id && t.state.lock().task.cwd.0 == cwd);
        if shared {
            return Ok(false);
        }
        let live = task.kill();
        if let Some(peer) = live {
            let _ = tokio::time::timeout(EXIT_WAIT, peer.exited()).await;
        }
        let worktrees = self.shared.paths.worktrees_dir.clone();
        let root_clone = root.clone();
        let cwd_clone = cwd.clone();
        let task_id = id.to_owned();
        let removed = vcs(&self.shared, move || {
            worktree::remove_owned_automation_worktree(
                &root_clone,
                &worktrees,
                &cwd_clone,
                &task_id,
                base_commit.as_deref(),
                require_clean,
            )
        })
        .await?;
        if !removed || deleting {
            return Ok(removed);
        }
        {
            let mut s = task.state.lock();
            s.task.isolation = Isolation::Local;
            s.task.cwd = IpcPath(root);
        }
        task.persist();
        task.emit_task();
        Ok(true)
    }

    /// The entire worktree's staged, unstaged and untracked files, regardless of who changed them.
    pub async fn worktree_removal_preview(&self, id: &str) -> IdeResult<Vec<String>> {
        let task = self.task(id)?;
        let cwd = {
            let state = task.state.lock();
            if state.task.isolation != Isolation::Worktree {
                return Err(IdeError::invalid("this task has no worktree"));
            }
            state.task.cwd.0.clone()
        };
        let worktrees = self.shared.paths.worktrees_dir.clone();
        read_changes(&self.shared, move || worktree::removal_preview(&worktrees, &cwd)).await
    }

    /// Commits the task's worktree branch has gained since its base; removing the worktree keeps them.
    pub async fn worktree_commits(&self, id: &str) -> IdeResult<Vec<String>> {
        let task = self.task(id)?;
        let (cwd, base) = {
            let state = task.state.lock();
            if state.task.isolation != Isolation::Worktree {
                return Err(IdeError::invalid("this task has no worktree"));
            }
            (state.task.cwd.0.clone(), state.task.base_commit.clone())
        };
        let Some(base) = base else { return Ok(Vec::new()) };
        let worktrees = self.shared.paths.worktrees_dir.clone();
        read_changes(&self.shared, move || worktree::commits_since(&worktrees, &cwd, &base)).await
    }

    /// Forgets the task; with `remove_worktree`, the files [`Self::worktree_removal_preview`] listed,
    /// also deletes its worktree (the branch stays), unless the worktree's files changed since then.
    /// With `delete_session`, what the agent's own CLI keeps of the session (Claude Code, Codex and Copilot
    /// transcripts) goes to the trash too, unless another task holds the same session.
    pub async fn delete(&self, id: &str, remove_worktree: Option<Vec<String>>, delete_session: bool) -> IdeResult<()> {
        if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) {
            return Err(IdeError::invalid("invalid agent task id"));
        }
        // A store file `restore` skipped (unreadable, or written by a newer build) leaves its id in
        // the views with no task behind it. Deleting it is the only way out, so it succeeds and drops
        // the record: nothing is left to kill or to unwatch, and there is no worktree to remove.
        let existing = self.tasks.read().get(id).cloned();
        let Some(task) = existing else {
            self.forget(id);
            return Ok(());
        };
        let comparison = task.state.lock().task.comparison.is_some();
        // The preview may be stale by confirmation. Revalidate ownership, HEAD, index and files
        // before forgetting the task. A clean comparison never uses force or recursive fallback removal.
        let mut clean = comparison && remove_worktree.as_ref().is_some_and(Vec::is_empty);
        if clean {
            // An attempt whose agent committed is clean but no longer at its base: its folder goes
            // the checked way below, and the branch keeps the commits.
            let (cwd, base) = {
                let s = task.state.lock();
                (s.task.cwd.0.clone(), s.task.base_commit.clone())
            };
            let head = read_changes(&self.shared, move || worktree::head_of(&cwd)).await.ok().map(|(_, commit)| commit);
            clean = head.is_none() || head == base;
        }
        if clean && !self.remove_idle_worktree(&task, true, true).await? {
            return Err(IdeError::invalid(
                "Cannot remove this comparison worktree. Stop the agent and check for changes or keep the folder.",
            ));
        }
        let (isolation, cwd, root, provider, session) = {
            let mut s = task.state.lock();
            if remove_worktree.is_some() && !clean {
                // Discarding an attempt's listed edits needs it idle; no prompt may start meanwhile.
                let idle = !s.busy
                    && s.background_tasks.is_empty()
                    && !matches!(s.task.status, AgentStatus::Starting | AgentStatus::Running | AgentStatus::NeedsInput);
                if s.removing_worktree || comparison && !idle {
                    return Err(IdeError::invalid("Stop the agent before removing this worktree."));
                }
                s.removing_worktree = true;
            }
            (
                s.task.isolation,
                s.task.cwd.0.clone(),
                s.task.project_root.clone().map(|p| p.0).unwrap_or_else(|| self.shared.paths.project_root.clone()),
                s.task.provider.clone(),
                s.session_id.clone(),
            )
        };
        // Invalidate queued opens before closing the connecting peer. Refresh publication
        // holds this same lock through its task event, so Removed always comes last.
        task.file.lock().deleted = true;
        task.retire_subagents();
        let mut live = task.kill();
        // A copy of the task (a fork) may work in the same worktree.
        let shared = self.tasks.read().values().any(|t| t.id != id && t.state.lock().task.cwd.0 == cwd);
        let forced = remove_worktree.filter(|_| !clean && !shared && isolation == Isolation::Worktree && cwd.exists());
        if let Some(previewed) = &forced {
            // On Windows the agent's processes lock the folder (their working directory,
            // open files) until they have exited; until then they may also still write.
            if let Some(peer) = live.take() {
                let _ = tokio::time::timeout(EXIT_WAIT, peer.exited()).await;
            }
            let (worktrees, at) = (self.shared.paths.worktrees_dir.clone(), cwd.clone());
            let now = read_changes(&self.shared, move || worktree::removal_preview(&worktrees, &at)).await;
            if !matches!(&now, Ok(files) if files == previewed) {
                task.state.lock().removing_worktree = false;
                task.file.lock().deleted = false;
                now?;
                return Err(IdeError::invalid(
                    "The worktree's files changed after they were listed. Delete the task again to review them.",
                ));
            }
        }
        self.tasks.write().remove(id);
        let saved = task.state.lock().saved.clone();
        if let Some(saved) = saved
            && !self.tasks.read().values().any(|t| t.state.lock().saved.as_ref() == Some(&saved))
            && let Ok(store) = dunce::canonicalize(&self.shared.paths.store_dir)
        {
            let path = store.join(saved);
            if Self::store_contains(&store, &path) {
                let _ = std::fs::remove_dir_all(path);
            }
        }
        self.forget(id);
        if forced.is_some() {
            let worktrees = self.shared.paths.worktrees_dir.clone();
            let at = cwd.clone();
            vcs(&self.shared, move || worktree::remove(&root, &worktrees, &at)).await?;
        }
        let held = |s: &String| self.imported_session_ids().iter().any(|(_, id)| id == s);
        if let Some(session) = session.filter(|s| delete_session && !held(s)) {
            // A CLI still running would write its transcript again.
            if let Some(peer) = live.take() {
                let _ = tokio::time::timeout(EXIT_WAIT, peer.exited()).await;
            }
            let files = self.agent_session_files(&provider, &session, &cwd);
            let trashed = tokio::task::spawn_blocking(move || {
                // To the trash: the CLI's history can be brought back from there.
                let remove = if cfg!(test) { ide_vfs::delete_permanently } else { ide_vfs::delete };
                files.iter().try_for_each(|file| remove(file))
            })
            .await;
            match trashed {
                Ok(result) => result?,
                Err(e) => return Err(IdeError::internal(format!("deleting the agent's session: {e}"))),
            }
        }
        Ok(())
    }

    /// Drops what the store keeps for `id` and tells the views: the record, its turn directory and
    /// the skills farm it was given. Only the id is needed, so it also clears a task that
    /// [`Self::delete`] was handed without a task behind it.
    fn forget(&self, id: &str) {
        if let Ok(store) = dunce::canonicalize(&self.shared.paths.store_dir) {
            let record = store.join(format!("{id}.json"));
            if Self::store_contains(&store, &record) {
                let _ = std::fs::remove_file(record);
            }
            let subagents = store.join(format!("{id}.subagents"));
            if Self::store_contains(&store, &subagents) {
                let _ = std::fs::remove_file(subagents);
            }
            let turn = store.join(format!("{id}.turn"));
            if Self::store_contains(&store, &turn) {
                let _ = std::fs::remove_dir_all(turn);
            }
            if Self::store_contains(&store, &skills::farm_dir(&store, id)) {
                skills::remove_farm(&store, id);
            }
            if Self::store_contains(&store, &memory::farm_dir(&store, id)) {
                memory::remove_farm(&store, id);
            }
        }
        // The list drops the task now; removing a large worktree's folder can take a while.
        self.shared.emit(AgentEvent::Removed { id: id.to_owned() });
        self.shared.claims.lock().retain(|_, claim| claim.task != id);
    }

    fn store_contains(store: &Path, path: &Path) -> bool {
        dunce::canonicalize(path).is_ok_and(|resolved| resolved != store && resolved.starts_with(store))
    }
}
