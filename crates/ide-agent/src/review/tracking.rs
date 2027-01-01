//! Following turns, edits and commits while a review is open.

use super::{Changed, Edit, Origin, State, Turn, Unheard, format, read, store};
use crate::manager::shared::Shared;
use crate::model::{AgentEvent, Isolation};
use crate::review::checkouts::Checkouts;
use crate::review::state::ordered_update;
use crate::task::Task;
use crate::worktree;
use ide_core::IdeResult;
use ide_vcs::{Checkout, Repo};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;

impl Shared {
    pub(super) fn project_root(&self) -> PathBuf {
        let root = &self.paths.project_root;
        dunce::canonicalize(root).unwrap_or_else(|_| root.clone())
    }

    pub(super) fn review_checkout(&self, state: &State) -> PathBuf {
        state.checkout.clone().unwrap_or_else(|| self.project_root())
    }

    pub(super) fn flush_review(self: &Arc<Self>) {
        self.review_update(|_| {});
    }

    pub(super) fn review_update<T>(self: &Arc<Self>, action: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.review.state.lock();
        let (revision, waiting) = (state.revision, state.waiting());
        let edits = std::mem::take(&mut *self.review.edits.lock());
        let checkout = self.review_checkout(&state);
        for mut edit in edits {
            // A document keeps the path it was opened by; the queue knows files by their real
            // one. Resolved here: the observer runs under the document's lock.
            if let Ok(real) = dunce::canonicalize(&edit.path) {
                edit.path = real;
            }
            if edit.path.starts_with(&checkout) {
                match edit.origin {
                    Origin::Ide | Origin::AgentTool => {
                        state.unwritten.insert(edit.path.clone());
                    }
                    Origin::Disk | Origin::Save | Origin::Closed => {
                        state.unwritten.remove(&edit.path);
                    }
                    Origin::User => {}
                }
                state.edit(edit);
            }
        }
        state.flush(false);
        let result = action(&mut state);
        state.confirm_reported();
        if let Some(first) = state.pending.first()
            && !self.review.timer.swap(true, Ordering::AcqRel)
        {
            let wait = Duration::from_secs(2).saturating_sub(first.since.elapsed());
            let weak = Arc::downgrade(self);
            self.runtime.spawn(async move {
                tokio::time::sleep(wait).await;
                if let Some(shared) = weak.upgrade() {
                    shared.review.timer.store(false, Ordering::Release);
                    let runtime = shared.runtime.clone();
                    runtime.spawn_blocking(move || shared.flush_review());
                }
            });
        }
        // Waiting for an author changes what can be done with a file, not its revision.
        let left_out = !state.left_out.is_empty() && !std::mem::replace(&mut state.told, true);
        let dirty = left_out || revision != state.revision || waiting != state.waiting();
        if state.turns.is_empty() && state.files.is_empty() && !state.commits.values().any(|gate| gate.is_locked()) {
            state.unsaved.retain(|_, u| u.outside.is_some());
            state.unwritten.clear();
            state.heads.clear();
            state.repos.clear();
        }
        if state.turns.is_empty() {
            state.vouched.clear();
            state.left_out.clear();
            state.told = false;
        }
        let active = state.active();
        self.review.active.store(active, Ordering::Release);
        if !state.removed.paths().eq(self.review.recall.read().iter()) {
            *self.review.recall.write() = state.removed.paths().cloned().collect();
        }
        let stamp = state.stamp();
        let unwritten = stamp != state.stamp;
        state.stamp = stamp;
        drop(state);
        if unwritten && !self.review.save_due.swap(true, Ordering::AcqRel) {
            let weak = Arc::downgrade(self);
            self.runtime.spawn(async move {
                tokio::time::sleep(Duration::from_millis(500)).await;
                if let Some(shared) = weak.upgrade() {
                    shared.review.save_due.store(false, Ordering::Release);
                    let runtime = shared.runtime.clone();
                    runtime.spawn_blocking(move || shared.save_review());
                }
            });
        }
        if dirty {
            // Read and sent under one lock: a view keeps the last queue it gets, so an older one must not overtake it.
            let _order = self.review.emitting.lock();
            let files = self.review.state.lock().list();
            self.emit(AgentEvent::Review { files, left_out });
        }
        result
    }

    /// Writes the queue down now: at a turn's ends and after a decision nothing may be lost.
    pub(super) fn save_review(&self) {
        // Held across the snapshot: a later one must not be written first.
        let mut store = self.review.store.lock();
        let Some(store) = store.as_mut() else { return };
        let saved = self.review.state.lock().saved();
        if let Err(error) = store.write(&saved) {
            tracing::warn!(%error, "cannot save the review queue");
        }
    }

    /// Takes back the queue the project's store holds.
    pub(crate) fn load_review(&self) {
        let root = self.project_root();
        let mut store = store::Store::new(self.paths.store_dir.join("review"), root);
        if let Some(saved) = store.read() {
            let mut state = self.review.state.lock();
            state.restore(saved);
            state.stamp = state.stamp();
            self.review.active.store(state.active(), Ordering::Release);
        }
        *self.review.store.lock() = Some(store);
    }

    pub(super) fn reconcile(self: &Arc<Self>, paths: &[PathBuf], full: bool, action: impl FnOnce(&mut State)) {
        if !crate::manager::changes::git_enabled(self) || !self.review_trusted() {
            return;
        }
        let root = &self.paths.project_root;
        let git = self.git_executable.read().as_ref().and_then(|hook| hook());
        ide_vcs::with_git_executable(git.as_deref(), || {
            let Ok(Some(at)) = crate::worktree::repos::TurnRepos::of(root) else { return };
            let checkout = dunce::canonicalize(&at.base).unwrap_or_else(|_| at.base.clone());
            self.review.state.lock().checkout = Some(checkout);
            let (checkouts, changed) = self.review_prefetch(&at, paths, full);
            self.review.state.lock().checkouts.extend(checkouts);
            // Listed after asking Git, which takes a while: a file opened meanwhile must
            // not pass for closed.
            let documents = self.review.documents.lock().clone();
            let open = documents.filter(|_| full || !paths.is_empty()).map(|sync| sync(full)).unwrap_or_default();
            self.review_update(|state| {
                for repo in &at.repos {
                    state.head(repo);
                }
                if full || !paths.is_empty() {
                    state.scan(&at, paths, full, &open, &changed, &mut Unheard::new(&self.review));
                }
                // The turn that ends here is the one whose cards name the files.
                state.confirm_reported();
                action(state);
                // A file the IDE is moving is not deleted: `review_move` waits for this update.
                let moving = self.review.moving.read().as_ref().is_some_and(|moving| moving());
                if state.turns.is_empty() && !moving {
                    for path in std::mem::take(&mut state.deleted) {
                        state.forget_deleted(&path);
                    }
                }
                state.checkouts = Checkouts::default();
            });
        });
    }

    /// Asks Git, with the queue free, for what the update to come is going to read: which files
    /// changed in the turns, what they held, and the queued ones when `HEAD` has moved.
    fn review_prefetch(&self, at: &worktree::TurnRepos, paths: &[PathBuf], full: bool) -> (Checkouts, Changed) {
        let (turns, queued, heads) = {
            let state = self.review.state.lock();
            let turns: Vec<_> =
                state.turns.values().map(|t| (t.order, t.task.clone(), t.start.clone(), t.at.clone())).collect();
            (turns, state.files.keys().cloned().collect::<BTreeSet<_>>(), state.heads.clone())
        };
        let mut checkouts = Checkouts::default();
        for repo in &at.repos {
            let under = || queued.iter().filter(|p| p.starts_with(repo.root())).cloned();
            if let Some(Some(old)) = heads.get(repo.root())
                && let Ok((_, Some(new))) = repo.head()
                && *old != new
            {
                checkouts.ask(repo, under(), &new);
                checkouts.ask(repo, under(), old);
            }
        }
        let mut all_changed = Changed::new();
        if !full && paths.is_empty() {
            return (checkouts, all_changed);
        }
        for (order, task, start, own) in turns {
            let (Some(task), Some(own)) = (task.upgrade(), own) else { continue };
            let (cwd, _, _) = task.last_turn();
            let changed = worktree::changed_in_turn(&cwd, &start);
            let Ok((_, changed)) = changed else { continue };
            let mut wanted: BTreeMap<(&Path, &str), (&Repo, Vec<PathBuf>)> = BTreeMap::new();
            for path in changed.iter().map(|rel| own.base.join(rel)).filter(|p| !queued.contains(p)) {
                let Ok(rel) = worktree::rel_in(&own.base, &path) else { continue };
                if let Some((repo, head, path)) = worktree::committed_at_turn_start(&own, &rel, &start) {
                    wanted.entry((repo.root(), head)).or_insert_with(|| (repo, Vec::new())).1.push(path);
                }
            }
            for ((_, head), (repo, files)) in wanted {
                // Those the commit lacks are new, unless ignored.
                checkouts.ask(repo, files.iter().cloned(), head);
                let new: Vec<_> =
                    files.into_iter().filter(|p| checkouts.get(repo, p, head) == Checkout::Absent).collect();
                checkouts.ask_ignored(repo, &new);
            }
            all_changed.insert(order, changed);
        }
        (checkouts, all_changed)
    }

    /// Ends the start of a turn. The checkout is read with the queue free: what is saved
    /// meanwhile finds the turn `starting`.
    fn review_before_prompt(self: &Arc<Self>, id: &str, cwd: &Path) {
        let start = {
            let state = self.review.state.lock();
            state.turns.get(id).filter(|_| state.alone(id)).map(|turn| turn.start.clone())
        };
        let start = start.filter(|_| crate::manager::changes::git_enabled(self) && self.review_trusted());
        let changed = start.and_then(|start| {
            let git = self.git_executable.read().as_ref().and_then(|hook| hook());
            let read = || worktree::changed_in_turn(cwd, &start);
            Some(ide_vcs::with_git_executable(git.as_deref(), read).ok()?.1)
        });
        self.review_update(|state| {
            if let Some(changed) = changed {
                state.take_as_before_prompt(id, changed);
            }
            if let Some(turn) = state.turns.get_mut(id) {
                turn.starting = false;
            }
        });
    }

    pub(crate) fn review_changed(self: &Arc<Self>, paths: &[PathBuf], full: bool) {
        let shared = self.clone();
        if !self.review.active.load(Ordering::Acquire) {
            // Nothing but what was undone is followed, and without asking Git.
            let recall = self.review.recall.read();
            let back: Vec<_> = paths.iter().filter(|p| recall.contains(*p)).cloned().collect();
            if !back.is_empty() {
                self.runtime.spawn_blocking(move || {
                    shared.review_update(|state| back.iter().for_each(|path| state.recall(path)));
                });
            }
            return;
        }
        {
            let mut changed = self.review.changed.lock();
            let waits = changed.is_some();
            let (files, all) = changed.get_or_insert_default();
            files.extend(paths.iter().cloned());
            *all |= full;
            if waits {
                return;
            }
        }
        self.runtime.spawn_blocking(move || {
            let _reading = shared.review.reading.lock();
            let Some((files, full)) = shared.review.changed.lock().take() else { return };
            shared.reconcile(&files.into_iter().collect::<Vec<_>>(), full, |_| {});
        });
    }

    pub(crate) fn review_mode(self: &Arc<Self>, id: &str, on: bool) {
        if !on && !self.review.active.load(Ordering::Acquire) {
            return;
        }
        ordered_update(|| {
            let joined = on && !self.review.state.lock().turns.contains_key(id) && self.review_join(None);
            if joined || self.review.state.lock().turns.get(id).is_some_and(|t| t.enabled != on) {
                self.reconcile(&[], true, |state| {
                    if let Some(turn) = state.turns.get_mut(id) {
                        turn.enabled = on;
                    }
                });
            }
        });
    }

    /// Records, not yet on review, the turns under way that began while there was nothing to
    /// review; returns whether there were any. The full comparison that must follow takes what
    /// their agents wrote until now as seen.
    fn review_join(self: &Arc<Self>, except: Option<&str>) -> bool {
        let Some(tasks) = self.all_tasks.get().and_then(Weak::upgrade) else { return false };
        let tasks: Vec<_> = tasks.read().values().cloned().collect();
        let mut joined = false;
        for task in tasks {
            if except == Some(task.id.as_str()) || self.review.state.lock().turns.contains_key(&task.id) {
                continue;
            }
            let under_way = {
                let s = task.state.lock();
                let turns = crate::task::turn::checkout::turn_starts(&s.history.conversation.main.entries).len();
                // Before its start is recorded, the last record is the previous turn's.
                s.task.isolation == Isolation::Local && s.busy && s.history.turns.len() == turns
            };
            let (cwd, Some(checkpoint), dir) = task.last_turn() else { continue };
            if !under_way {
                continue;
            }
            let order = {
                let mut state = self.review.state.lock();
                state.started += 1;
                state.started
            };
            let turn = Turn::new(Arc::downgrade(&task), &cwd, checkpoint, dir, false, order);
            #[cfg(test)]
            self.review.before_join();
            joined |= self.review.state.lock().join(&task.id, turn);
        }
        joined
    }

    /// Whether what changes in the checkout now may be an agent's on review.
    pub(crate) fn review_under_way(&self) -> bool {
        let state = self.review.state.lock();
        // A turn only starting counts: an exit now has to end it, or it is saved as under way.
        state.active() && (!state.background.is_empty() || state.turns.values().any(|t| t.enabled))
    }

    /// The agents are stopped by an orderly exit: what they wrote is compared now and their
    /// turns end here, so that what changes before the next start is not taken for theirs.
    fn review_trusted(&self) -> bool {
        let trust = self.repo_trust.read().clone();
        trust.is_none_or(|trusted| trusted(&self.project_root()))
    }

    /// Revoking trust stops the agents too, and no Git may run for them then: without the
    /// turns' records nothing that follows looks into the repository.
    pub(crate) fn review_distrust(&self) {
        let nothing = {
            let state = self.review.state.lock();
            state.turns.is_empty() && state.background.is_empty() && !state.active()
        };
        if !nothing && !self.review_trusted() {
            let mut state = self.review.state.lock();
            state.turns.clear();
            state.background.clear();
        }
    }

    pub(crate) fn review_finish(self: &Arc<Self>, under_way: bool) {
        if under_way {
            self.review_update(State::give_up_buffers);
            self.reconcile(&[], true, |_| {});
            self.review_update(|state| {
                state.flush(true);
                state.turns.clear();
                state.background.clear();
            });
        }
        self.save_review();
    }

    pub(crate) fn review_rollback(self: &Arc<Self>, paths: &[PathBuf]) {
        if !self.review.active.load(Ordering::Acquire) {
            return;
        }
        self.review_update(|state| {
            for path in paths {
                if state.unsaved.contains_key(path) {
                    state.written_under(path);
                } else if let Some(text) = read(path) {
                    state.edit(Edit {
                        path: path.clone(),
                        origin: Origin::Ide,
                        absent: false,
                        before: String::new(),
                        after: text,
                    });
                } else if matches!(path.try_exists(), Ok(false)) && state.files.remove(path).is_some() {
                    state.revision = state.revision.wrapping_add(1);
                }
            }
        });
    }
}

impl Task {
    /// The files the turn's edit cards name, its subagents' included, relative to the checkout at
    /// `cwd`. The paths stay as reported: the queue is keyed by them, not by claim keys.
    pub(super) fn reported_turn_files(&self, cwd: &Path, base_root: &Path) -> BTreeSet<String> {
        let state = self.state.lock();
        let conversation = &state.history.conversation;
        let mut reported = BTreeSet::new();
        let Some(start) = crate::task::turn::checkout::turn_starts(&conversation.main.entries).last().copied() else {
            return reported;
        };
        crate::task::turn::checkout::walk_turn_entries(conversation, start, |entry| {
            let crate::AgentEntry::Tool { kind, locations, diffs, status, .. } = entry else { return };
            if *status == crate::AgentToolStatus::Failed {
                return;
            }
            let locations =
                if crate::task::turn::checkout::is_edit_tool_kind(kind) { locations.as_slice() } else { &[] };
            for path in diffs.iter().map(|d| &d.path.0).chain(locations.iter().map(|l| &l.0)) {
                if let Ok(rel) = worktree::rel_in(base_root, &worktree::normalize_lexical(&cwd.join(path))) {
                    reported.insert(rel);
                }
            }
        });
        reported
    }

    pub(crate) async fn sync_review_mode(&self) -> IdeResult<()> {
        let shared = self.shared.clone();
        if !shared.review_option() && !shared.review.active.load(Ordering::Acquire) {
            return Ok(());
        }
        let next = self.state.lock().snapshot();
        crate::manager::blocking(move || {
            shared.review_mode(&next.id, shared.reviewed(&next));
            Ok(())
        })
        .await
    }

    pub(crate) async fn review_turn(self: &Arc<Self>, start: bool) {
        if self.state.lock().task.isolation != Isolation::Local {
            return;
        }
        let task = self.clone();
        let _ = crate::manager::blocking(move || {
            let (cwd, checkpoint, dir) = task.last_turn();
            let active = task.shared.review.active.load(Ordering::Acquire);
            let next = task.state.lock().snapshot();
            let enabled = start && task.shared.reviewed(&next);
            // Nothing to review and nothing waiting: the turn does no work for it, and is
            // recorded by `review_join` if that changes.
            // With the option off and nothing waiting the turn does no work for review, and is
            // recorded by `review_join` if that changes. With it on, the checkout is recorded
            // now even in a mode not reviewed: the mode may change mid-turn.
            if start && !active && !task.shared.review_option() {
                return Ok(());
            }
            if !start && !active && !task.shared.review.state.lock().turns.contains_key(&task.id) {
                return Ok(());
            }
            if start && (active || enabled) {
                task.shared.review_join(Some(&task.id));
            }
            let turn = checkpoint.filter(|_| start).map(|checkpoint| {
                let git = task.shared.git_executable.read().as_ref().and_then(|hook| hook());
                ide_vcs::with_git_executable(git.as_deref(), || {
                    let mut turn = Turn::new(Arc::downgrade(&task), &cwd, checkpoint, dir, enabled, 0);
                    if task.shared.review_option()
                        && crate::manager::changes::git_enabled(&task.shared)
                        && task.shared.review_trusted()
                    {
                        turn.record_checkout();
                    }
                    turn
                })
            });
            let update = |state: &mut State| {
                if start {
                    if let Some(mut turn) = turn {
                        state.started += 1;
                        turn.order = state.started;
                        turn.starting = true;
                        state.turns.insert(task.id.clone(), turn);
                    }
                } else {
                    state.flush(true);
                    state.turns.remove(&task.id);
                }
            };
            // Even a disabled turn may switch mode later or overlap another task.
            if active || enabled {
                // In full at the start too: what waits is read before the prompt is sent.
                task.shared.reconcile(&[], true, update);
            } else {
                let git = task.shared.git_executable.read().as_ref().and_then(|hook| hook());
                ide_vcs::with_git_executable(git.as_deref(), || task.shared.review_update(update));
            }
            if start {
                task.shared.review_before_prompt(&task.id, &cwd);
            }
            task.shared.save_review();
            Ok(())
        })
        .await;
    }

    pub(crate) fn review_background(&self) {
        let task = self.state.lock();
        if task.task.isolation != Isolation::Local {
            return;
        }
        let background = !task.task.background.is_empty();
        drop(task);
        let wanted = self.shared.review.active.load(Ordering::Acquire) || self.shared.review_option();
        if !wanted && !self.shared.review.state.lock().background.contains(&self.id) {
            return;
        }
        let update = |state: &mut State| {
            if background && wanted {
                state.background.insert(self.id.clone());
            } else {
                state.background.remove(&self.id);
            }
        };
        ordered_update(|| {
            if self.shared.review.active.load(Ordering::Acquire) {
                self.shared.reconcile(&[], false, update);
            } else {
                self.shared.review_update(update);
            }
        });
    }
}

impl Shared {
    /// Whether the document of `path` writes `base` back to the very bytes it had: the one
    /// question every write of the text before the agent is asked. The document may save
    /// otherwise than the file reads now, by a setting or a choice made for it. Asks the
    /// documents, so never with the queue locked.
    pub(super) fn saves_same(&self, path: &Path, base: &str, format: &format::Format) -> bool {
        // Only a manager without a project has no documents, and it writes nothing.
        let Some(encode) = self.review.encoder.read().clone() else { return true };
        let original = format.encode(base);
        original.is_some() && encode(path, base) == original
    }

    /// Whether `path` still leads to the queued file itself: a folder above it replaced by a
    /// link would send a write or a delete elsewhere.
    pub(super) fn in_place(&self, state: &State, path: &Path) -> bool {
        dunce::canonicalize(path).is_ok_and(|real| real == path && real.starts_with(self.review_checkout(state)))
    }
}
