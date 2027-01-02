//! The review as the app asks for it.

use super::{
    AgentReviewFile, AgentReviewHunks, AgentReviewKeep, AgentReviewTarget, Edit, Origin, ReviewUndo, Unheard, read,
};
use crate::manager::AgentManager;
use crate::model::Isolation;
use crate::review::baseline::{inexact, moved};
use crate::review::checkouts::Checkouts;
use crate::review::state::{files_under, known_as};
use crate::worktree;
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult, IpcPath};
use ide_vcs::{Repo, diff_hunks};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl AgentManager {
    /// Asked again right before `plan` is written.
    pub fn review_check_paths(&self, plan: &[ReviewUndo]) -> IdeResult<()> {
        let state = self.shared.review.state.lock();
        match plan.iter().find(|undo| !self.shared.in_place(&state, &undo.path)) {
            Some(undo) => Err(moved(&undo.path)),
            None => Ok(()),
        }
    }

    pub fn set_review_setting_hook(&self, wanted: impl Fn() -> bool + Send + Sync + 'static) {
        *self.shared.review.setting.write() = Some(Arc::new(wanted));
    }

    /// The setting may have changed: turns under way follow it from here on. What their agents
    /// wrote before is compared by the old state first.
    pub fn review_setting_changed(&self) {
        let tasks: Vec<_> = self.tasks.read().values().cloned().collect();
        for task in tasks {
            let next = task.state.lock().snapshot();
            self.shared.review_mode(&next.id, self.shared.reviewed(&next));
        }
    }

    pub fn set_review_documents(&self, sync: impl Fn(bool) -> BTreeSet<PathBuf> + Send + Sync + 'static) {
        *self.shared.review.documents.lock() = Some(Arc::new(sync));
    }

    pub fn set_review_moving_hook(&self, moving: impl Fn() -> bool + Send + Sync + 'static) {
        *self.shared.review.moving.write() = Some(Arc::new(moving));
    }

    pub fn set_review_encoder(&self, encode: impl Fn(&Path, &str) -> Option<Vec<u8>> + Send + Sync + 'static) {
        *self.shared.review.encoder.write() = Some(Arc::new(encode));
    }

    pub fn observing_review(&self) -> bool {
        self.shared.review.active.load(Ordering::Acquire)
    }

    /// Whether what happens to `path` in the editor matters to the queue.
    pub fn watches_review(&self, path: &Path) -> bool {
        if self.observing_review() {
            return true;
        }
        let recall = self.shared.review.recall.read();
        // Asked on every edit of every document: the disk is asked only for a file that shares
        // its name with one remembered, which covers a folder reached through a link.
        recall.contains(path)
            || recall.iter().any(|known| known.file_name() == path.file_name())
                && dunce::canonicalize(path).is_ok_and(|real| recall.contains(&real))
    }

    pub fn review_edit(&self, path: &Path, origin: Origin, before: &str, after: &str) {
        if !self.watches_review(path) || before.len().max(after.len()) as u64 > worktree::SAVED_MAX {
            return;
        }
        let mut edits = self.shared.review.edits.lock();
        let wake = edits.is_empty();
        edits.push(Edit { path: path.to_owned(), origin, absent: false, before: before.into(), after: after.into() });
        drop(edits);
        if wake {
            let shared = self.shared.clone();
            self.shared.runtime.spawn_blocking(move || shared.flush_review());
        }
    }

    /// The IDE made these files for the user (New File, paste, Copy, Save As): what they hold
    /// is no edit of an agent's, even while one of its commands runs.
    pub fn review_ide_created(&self, path: &Path) {
        if !self.observing_review() && self.shared.ide_writes.lock().is_empty() {
            return;
        }
        let files = files_under(path);
        self.shared.record_ide_writes(&files);
        if !self.observing_review() {
            return;
        }
        self.shared.review_update(|s| {
            for path in files {
                s.ide_wrote(path);
            }
        });
    }

    pub fn review_move(&self, from: &Path, to: &Path) {
        if !self.observing_review() {
            return;
        }
        // Walked before the queue is locked.
        let moved = files_under(to);
        // Before returning: a scan that ran first would take the old path for a deleted file.
        self.shared.review_update(|state| {
            let checkout = self.shared.review_checkout(state);
            let paths: Vec<_> = state.files.keys().filter(|p| p.starts_with(from)).cloned().collect();
            for path in paths {
                let target = to.join(path.strip_prefix(from).unwrap_or(&path));
                let target = if path == from { to.to_owned() } else { target };
                if let Some(mut file) = state.files.remove(&path) {
                    state.revision = state.revision.wrapping_add(1);
                    file.revision = state.revision;
                    state.deleted.remove(&path);
                    if target.starts_with(&checkout) {
                        state.files.insert(target, file);
                    }
                }
            }
            let left: Vec<_> = state.left.keys().filter(|p| p.starts_with(from)).cloned().collect();
            for path in left {
                if let (Some(mark), Ok(rest)) = (state.left.remove(&path), path.strip_prefix(from)) {
                    let target = if path == from { to.to_owned() } else { to.join(rest) };
                    state.left.insert(target, mark);
                }
            }
            let left_out: Vec<_> = state.left_out.iter().filter(|p| p.starts_with(from)).cloned().collect();
            for path in left_out {
                state.left_out.remove(&path);
                if let Ok(rest) = path.strip_prefix(from) {
                    state.left_out.insert(if path == from { to.to_owned() } else { to.join(rest) });
                }
            }
            for path in moved {
                if !state.files.contains_key(&path) {
                    state.ide_wrote(path);
                }
            }
        });
    }

    /// The IDE is about to put back what is at or under `roots`: a file read there before
    /// `review_restored` may hold the user's text, which must not pass for an agent's.
    pub fn review_restoring(&self, roots: &[PathBuf]) {
        *self.shared.review.restoring.lock() = roots.to_vec();
    }

    /// The user took a refactoring back or made it again, or it failed: the text each path got
    /// from the copy beside it is theirs. What is there by now may be an agent's again.
    pub fn review_restored(&self, files: &[(PathBuf, PathBuf)]) {
        if !self.observing_review() {
            self.shared.review.restoring.lock().clear();
            return;
        }
        let mut texts = Vec::new();
        for (path, copy) in files {
            let (path, copy) = (known_as(path), known_as(copy));
            for file in files_under(&copy) {
                let Some(text) = read(&file) else { continue };
                let below = file.strip_prefix(&copy).ok().filter(|rel| !rel.as_os_str().is_empty());
                texts.push((below.map_or_else(|| path.clone(), |rel| path.join(rel)), text));
            }
        }
        self.shared.review_update(|state| {
            for (path, after) in &texts {
                let (path, after) = (path.clone(), after.clone());
                state.unwritten.remove(&path);
                if state.deleted.remove(&path) {
                    state.revision = state.revision.wrapping_add(1);
                }
                if state.unsaved.contains_key(&path) {
                    state.written_under(&path);
                } else {
                    state.edit(Edit { path, origin: Origin::Ide, absent: false, before: String::new(), after });
                }
            }
            self.shared.review.restoring.lock().clear();
        });
        // What was written over a file meanwhile may have been reported while it was passed over.
        texts.retain(|(path, put_back)| read(path).is_some_and(|text| text != *put_back));
        if !texts.is_empty() {
            let paths: Vec<_> = texts.into_iter().map(|(path, _)| path).collect();
            self.shared.review_changed(&paths, false);
        }
    }

    /// A save the user asked for wrote `bytes` to `path`.
    pub fn review_user_saved(&self, path: &Path, bytes: &[u8]) {
        let review = self.observing_review() && bytes.len() as u64 <= worktree::SAVED_MAX;
        if !review && self.shared.ide_writes.lock().is_empty() {
            return;
        }
        let path = dunce::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        self.shared.record_ide_writes(std::slice::from_ref(&path));
        if review {
            self.shared.review_update(|state| state.vouch(&path, bytes));
        }
    }

    pub fn review_files(&self) -> Vec<AgentReviewFile> {
        // A commit made while the IDE was closed is read before anything is listed.
        if self.observing_review() {
            self.shared.reconcile(&[], false, |_| {});
        }
        self.shared.review_update(|s| s.list())
    }

    pub fn review_hunks(&self, path: &Path) -> IdeResult<AgentReviewHunks> {
        let canonical = dunce::canonicalize(path).ok();
        let path = canonical.as_deref().unwrap_or(path);
        // The editor undoes a hunk by this answer: a commit not yet reported has to count.
        self.shared.reconcile(&[], false, |_| {});
        let unwatched = !path.starts_with(self.shared.project_root());
        let (mut answer, origin) = self.shared.review_update(|s| {
            if unwatched {
                s.catch_up(path, &mut Unheard::new(&self.shared.review));
            }
            if s.deleted.contains(path) {
                return Err(IdeError::not_found("no pending edits"));
            }
            let file = s.files.get(path).ok_or_else(|| IdeError::not_found("no pending edits"))?;
            let answer = AgentReviewHunks {
                path: IpcPath(path.to_owned()),
                revision: file.revision,
                pending: s.waits(path),
                text: file.text.clone(),
                exact: s.exact(path),
                hunks: diff_hunks(file.base.as_deref().unwrap_or_default(), &file.text),
            };
            Ok((answer, file.base.clone().zip(file.format.clone())))
        })?;
        if let Some((base, format)) = origin {
            answer.exact = answer.exact && self.shared.saves_same(path, &base, &format);
        }
        Ok(answer)
    }

    /// Accepts each target that is still as shown; returns the files that are not, which go on
    /// waiting. No file is written, so an agent at work is no reason to refuse.
    pub fn review_keep(&self, targets: &[AgentReviewKeep]) -> Vec<IpcPath> {
        let refused = self.shared.review_update(|s| {
            targets
                .iter()
                .filter(|t| !s.keep(&t.path.0, t.revision, t.hunk.map(|h| (h.start, h.lines))))
                .map(|t| t.path.clone())
                .collect()
        });
        self.shared.save_review();
        refused
    }

    /// The files to undo, if every one is still as the client saw it.
    pub fn review_undo_plan(&self, targets: &[AgentReviewTarget]) -> IdeResult<Vec<ReviewUndo>> {
        // An agent at work may write a file back from the copy it read before the Undo.
        let working = self.tasks.read().values().any(|task| {
            let state = task.state.lock();
            state.task.isolation == Isolation::Local && (state.busy || !state.background_tasks.is_empty())
        });
        if working {
            return Err(IdeError::invalid("an agent is working in this checkout: stop it before undoing its changes"));
        }
        // What a commit accepted is no longer to be undone, reported by the watcher or not.
        self.shared.reconcile(&[], false, |_| {});
        let plan: Vec<_> = self.shared.review_update(|s| {
            if s.commits.values().any(|gate| gate.is_locked()) {
                return Err(IdeError::new(ErrorKind::OutOfSync, "a commit is running; try again after it"));
            }
            let mut seen = BTreeSet::new();
            targets
                .iter()
                .filter(|target| seen.insert(&target.path.0))
                .map(|target| {
                    let path = &target.path.0;
                    s.files
                        .get(path)
                        .filter(|f| f.revision == target.revision && !s.deleted.contains(path))
                        .filter(|_| !s.waits(path))
                        .ok_or_else(|| {
                            let message = format!("{} has changed; review it again", path.display());
                            IdeError::new(ErrorKind::OutOfSync, message)
                        })
                        .and_then(|f| {
                            if !self.shared.in_place(s, path) {
                                return Err(moved(path));
                            }
                            if !s.exact(path) {
                                return Err(inexact(path));
                            }
                            let undo = ReviewUndo { path: path.clone(), base: f.base.clone(), text: f.text.clone() };
                            Ok((undo, f.format.clone()))
                        })
                })
                .collect::<IdeResult<_>>()
        })?;
        plan.into_iter()
            .map(|(undo, format)| match (&undo.base, format) {
                (Some(base), Some(format)) if !self.shared.saves_same(&undo.path, base, &format) => {
                    Err(inexact(&undo.path))
                }
                _ => Ok(undo),
            })
            .collect()
    }

    /// The files `plan` created by the agent are deleted: no document reports that.
    pub fn review_undone(&self, plan: &[ReviewUndo]) {
        self.shared.review_update(|s| {
            for undone in plan.iter().filter(|u| u.base.is_none()) {
                if s.files.contains_key(&undone.path) {
                    s.forget_deleted(&undone.path);
                    s.deleted.remove(&undone.path);
                    s.revision = s.revision.wrapping_add(1);
                }
            }
        });
        self.shared.save_review();
    }

    pub fn review_commit<T>(&self, repo: &Repo, commit: impl FnOnce() -> IdeResult<T>) -> IdeResult<T> {
        if !self.observing_review() {
            return commit();
        }
        self.shared.reconcile(&[], true, |_| {});
        // Only commits to the same repository need to wait for each other's HEAD pair.
        let gate = self.shared.review.state.lock().commits.entry(repo.root().to_owned()).or_default().clone();
        let guard = gate.lock();
        let before = repo.head();
        if let Ok((_, head)) = &before {
            self.shared.review_update(|state| state.apply_head(repo, head.clone(), false));
        }
        let result = commit();
        let after = repo.head();
        // Asked with the queue free.
        let mut checkouts = Checkouts::default();
        let queued: Vec<_> = {
            let state = self.shared.review.state.lock();
            state.files.keys().filter(|p| p.starts_with(repo.root())).cloned().collect()
        };
        for head in [&before, &after] {
            if let Ok((_, Some(head))) = head {
                checkouts.ask(repo, queued.iter().cloned(), head);
            }
        }
        self.shared.review.state.lock().checkouts.extend(checkouts);
        self.shared.review_update(|state| {
            if let Ok((_, head)) = after {
                state.apply_head(repo, head, before.is_ok() && result.is_ok());
            }
            drop(guard);
            // Watcher notifications during hooks may belong to a later commit.
            state.head(repo);
            state.checkouts = Checkouts::default();
        });
        result
    }
}
