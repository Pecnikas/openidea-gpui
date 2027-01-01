//! What a task changed, kept or put back.

use super::{AgentManager, blocking};
use crate::manager::shared::Shared;
use crate::model::{AgentAcceptOutcome, AgentChange, AgentChanges, AgentChangesView, AgentEvent, Isolation};
use crate::task::Task;
use crate::task::store::checkpoint_retention;
use crate::task::turn::checkout::turn_starts;
use crate::worktree;
use ide_core::{IdeError, IdeResult};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Change lists can each open several Git pipes; leave room for interactive VCS operations.
pub(super) const MAX_CHANGE_READS: usize = 4;

impl AgentManager {
    /// Files the task changed since it started.
    pub async fn changes(&self, id: &str) -> IdeResult<Vec<AgentChange>> {
        self.shared
            .change_flights
            .read(id, async {
                let task = self.task(id)?;
                let at = task.base();
                let (before, touched) = task.attribution();
                let saved = task.saved_dir();
                read_changes(&self.shared, move || at.changes(&before, saved.as_deref(), touched.as_deref())).await
            })
            .await
    }

    /// The task's uncommitted changes and, for a worktree task, the commits made since it
    /// started (newest first). Both are read against the same `HEAD`.
    pub async fn grouped_changes(&self, id: &str) -> IdeResult<AgentChanges> {
        self.shared
            .grouped_flights
            .read(id, async {
                let task = self.task(id)?;
                let at = task.base();
                let (before, touched) = task.attribution();
                let saved = task.saved_dir();
                read_changes(&self.shared, move || {
                    let mut grouped = at.grouped_changes(&before, saved.as_deref(), touched.as_deref())?;
                    grouped.uncommitted = worktree::made_by_task(grouped.uncommitted, touched.as_deref());
                    Ok(grouped)
                })
                .await
            })
            .await
    }

    /// The files the task's last turn changed, against the checkout as it started (while a
    /// turn runs: that turn's so far). None before the task's first turn.
    pub async fn turn_changes(&self, id: &str) -> IdeResult<Vec<AgentChange>> {
        self.shared
            .turn_flights
            .read(id, async {
                let task = self.task(id)?;
                let (cwd, turn, dir) = task.last_turn();
                let Some(turn) = turn else { return Ok(Vec::new()) };
                read_changes(&self.shared, move || {
                    let changed = match &turn.changed {
                        Some(changed) => changed.clone(),
                        None => task.own_changes(&cwd, worktree::changed_in_turn(&cwd, &turn)?.1, false),
                    };
                    worktree::turn_changes(&cwd, &turn, &dir, &changed, None)
                })
                .await
            })
            .await
    }

    /// Content of `path` (in the task's directory) as `view` compares it: when the task
    /// started, in `HEAD`, or when the last turn started.
    pub async fn base_text(&self, id: &str, path: PathBuf, view: AgentChangesView) -> IdeResult<Option<String>> {
        let task = self.task(id)?;
        if view == AgentChangesView::LastTurn {
            let (cwd, turn, dir) = task.last_turn();
            let Some(turn) = turn else { return Ok(None) };
            return vcs(&self.shared, move || worktree::turn_text(&cwd, &path, &turn, &dir)).await;
        }
        let at = task.base();
        let (before, _) = task.attribution();
        let saved = task.saved_dir();
        vcs(&self.shared, move || {
            let rev = match view {
                AgentChangesView::Group => worktree::head_commit(at.cwd())?,
                _ => at.rev()?,
            };
            if view == AgentChangesView::SinceStart
                && let Some(text) =
                    worktree::text_at_task_start(at.cwd(), &path, rev.as_deref(), &before, saved.as_deref())?
            {
                return Ok(text);
            }
            match rev {
                Some(rev) => worktree::file_at(at.cwd(), &path, &rev),
                None => Ok(None),
            }
        })
        .await
    }

    /// The other tasks of the same checkout that changed one of the files `rel_paths` too: rolling those back for task
    /// `id` loses their edits. One whose changes can't be read counts.
    pub async fn also_changed(&self, id: &str, rel_paths: &[String]) -> IdeResult<Vec<String>> {
        let root = |task: &Task| {
            let cwd = task.state.lock().task.cwd.0.clone();
            dunce::canonicalize(&cwd).unwrap_or(cwd)
        };
        let own = root(&*self.task(id)?);
        let mut others: Vec<Arc<Task>> = self.tasks.read().values().filter(|t| t.id != id).cloned().collect();
        others.retain(|t| {
            let touched = t.state.lock().touched.clone();
            touched.is_none_or(|touched| rel_paths.iter().any(|rel| touched.contains(rel))) && root(t) == own
        });
        let mut out = Vec::new();
        for other in others {
            let changed = self.changes(&other.id).await;
            let hit = |c: &AgentChange| {
                rel_paths.contains(&c.rel_path) || c.old_path.as_ref().is_some_and(|p| rel_paths.contains(p))
            };
            if changed.map_or(true, |changes| changes.iter().any(hit)) {
                out.push(other.id.clone());
            }
        }
        Ok(out)
    }

    pub(super) fn notify_kept_saves(&self, id: &str, kept: Vec<String>) {
        if !kept.is_empty() {
            self.shared.emit(AgentEvent::SavesKept { task: id.to_owned(), files: kept });
        }
    }

    /// Rollback: puts the task's changed files among `rel_paths` (all with `None`) back as
    /// `view` compares them: as they were when it started, as they are in `HEAD`, or as they
    /// were when its last turn started. Files the user saved in the IDE stay, except a single chosen one.
    pub async fn rollback_changes(
        &self,
        id: &str,
        rel_paths: Option<Vec<String>>,
        view: AgentChangesView,
    ) -> IdeResult<()> {
        let keep_saves = !matches!(rel_paths.as_deref(), Some([_]));
        self.rollback_files(id, rel_paths, view, keep_saves).await
    }

    /// [`Self::rollback_changes`] of all files a view `listed`: one that is alone there was not chosen either.
    pub async fn rollback_all_changes(&self, id: &str, listed: Vec<String>, view: AgentChangesView) -> IdeResult<()> {
        self.rollback_files(id, Some(listed), view, true).await
    }

    async fn rollback_files(
        &self,
        id: &str,
        rel_paths: Option<Vec<String>>,
        view: AgentChangesView,
        keep_saves: bool,
    ) -> IdeResult<()> {
        let task = self.task(id)?;
        if task.state.lock().busy {
            return Err(IdeError::invalid("the agent is working: stop it before rolling back its changes"));
        }
        if view == AgentChangesView::LastTurn {
            return self.rollback_turn(&task, rel_paths, keep_saves).await;
        }
        if task.state.lock().task.baseline_checkpoint_expired() {
            return Err(IdeError::unavailable(checkpoint_retention::EXPIRED));
        }
        let at = task.base();
        let (before, saved, touched, protected) = {
            let s = task.state.lock();
            (
                s.before.clone(),
                s.saved.as_ref().map(|name| self.shared.paths.store_dir.join(name)),
                s.touched.clone(),
                if keep_saves { s.protected_saves(0, rel_paths.as_deref()) } else { Default::default() },
            )
        };
        let cwd = at.cwd().to_path_buf();
        let review = self.shared.clone();
        let (restamped, restored, kept) = vcs(&self.shared, move || {
            let (changes, rev) = match view {
                AgentChangesView::Group => (
                    at.grouped_changes(&before, saved.as_deref(), touched.as_deref())?.uncommitted,
                    worktree::head_commit(at.cwd())?,
                ),
                AgentChangesView::SinceStart | AgentChangesView::LastTurn => {
                    (at.changes(&before, saved.as_deref(), touched.as_deref())?, at.rev()?)
                }
            };
            let changes = worktree::made_by_task(changes, touched.as_deref());
            let mut kept = Vec::new();
            let selected = changes.iter().filter(|c| {
                if rel_paths.as_ref().is_some_and(|p| !p.contains(&c.rel_path)) {
                    return false;
                }
                let keep =
                    protected.contains(&c.rel_path) || c.old_path.as_ref().is_some_and(|p| protected.contains(p));
                if keep {
                    kept.push(c.rel_path.clone());
                }
                !keep
            });
            let plan = worktree::plan_selected(at.cwd(), rev.as_deref(), selected, &before, saved.as_deref())?;
            let restored: Vec<_> = plan.iter().map(|file| file.rel.clone()).collect();
            let paths: Vec<_> = plan.iter().map(|p| p.path.clone()).collect();
            let restamped = worktree::put_back(plan, &before, saved.as_deref())?;
            review.review_rollback(&paths);
            Ok((restamped, restored, kept))
        })
        .await?;
        self.shared.release_claims(id, &worktree::checkout_root(&cwd), &restored);
        self.notify_kept_saves(id, kept);
        {
            let mut s = task.state.lock();
            for rel in &restored {
                s.ide_saves.remove(rel);
            }
            if !restamped.is_empty() {
                let mut before = (*s.before).clone();
                before.extend(restamped);
                s.before = Arc::new(before);
            }
            // Rolled back further than the last turn: what it changed there is gone, not the turn's to list.
            if let Some(Some(turn)) = s.history.turns.last_mut()
                && let Some(changed) = &turn.changed
                && restored.iter().any(|rel| changed.contains(rel))
            {
                let changed = changed.iter().filter(|rel| !restored.contains(rel)).cloned().collect();
                *turn = Arc::new(worktree::TurnStart { changed: Some(changed), ..(**turn).clone() });
            }
        }
        task.persist();
        Ok(())
    }

    /// Puts the last turn's changed files among `rel_paths` (all with `None`) back as they
    /// were when it started.
    async fn rollback_turn(&self, task: &Arc<Task>, rel_paths: Option<Vec<String>>, keep_saves: bool) -> IdeResult<()> {
        let (cwd, turn, before, saved, protected) = {
            let s = task.state.lock();
            if s.task.expired_checkpoints.is_some()
                && turn_starts(&s.history.conversation.main.entries)
                    .len()
                    .checked_sub(1)
                    .is_some_and(|index| s.task.turn_checkpoint_expired(index))
            {
                return Err(IdeError::unavailable(checkpoint_retention::EXPIRED));
            }
            let Some(turn) = s.history.turns.last().cloned().flatten() else { return Ok(()) };
            (
                s.task.cwd.0.clone(),
                turn,
                s.before.clone(),
                s.saved.as_ref().map(|name| self.shared.paths.store_dir.join(name)),
                if keep_saves {
                    s.protected_saves(s.history.turns.len(), rel_paths.as_deref())
                } else {
                    Default::default()
                },
            )
        };
        let dir = task.turn_dir();
        let own = task.clone();
        let (restamped, kept) = vcs(&self.shared, move || {
            let mut changed = match &turn.changed {
                Some(changed) => changed.clone(),
                None => own.own_changes(&cwd, worktree::changed_in_turn(&cwd, &turn)?.1, false),
            };
            if let Some(rel_paths) = rel_paths {
                changed.retain(|rel| rel_paths.contains(rel));
            }
            let kept: Vec<_> = protected.into_iter().filter(|rel| changed.remove(rel)).collect();
            let planned = worktree::rewind(&cwd, &turn, &dir, &changed)?;
            let paths: Vec<_> = planned.iter().map(|p| p.path.clone()).collect();
            let restamped = worktree::put_back(planned, &before, saved.as_deref())?;
            own.shared.review_rollback(&paths);
            let restored: Vec<String> = changed.into_iter().collect();
            own.shared.release_claims(&own.id, &worktree::checkout_root(&cwd), &restored);
            Ok((restamped, kept))
        })
        .await?;
        self.notify_kept_saves(&task.id, kept);
        if !restamped.is_empty() {
            let mut s = task.state.lock();
            let mut before = (*s.before).clone();
            before.extend(restamped);
            s.before = Arc::new(before);
        }
        task.persist();
        Ok(())
    }

    /// Accept: copies the task's changed files among `rel_paths` (all with `None`) from its
    /// worktree into the local checkout, uncommitted, for the user to review and commit.
    /// Files the checkout changed itself are left alone and reported. Only worktree tasks
    /// have anything to accept.
    pub async fn accept_changes(&self, id: &str, rel_paths: Option<Vec<String>>) -> IdeResult<AgentAcceptOutcome> {
        let task = self.task(id)?;
        if task.state.lock().busy {
            return Err(IdeError::invalid("the agent is working: stop it before accepting its changes"));
        }
        let (isolation, cwd, base, root, before) = {
            let s = task.state.lock();
            (
                s.task.isolation,
                s.task.cwd.0.clone(),
                s.task.base_commit.clone(),
                s.task.project_root.clone().map(|p| p.0).unwrap_or_else(|| self.shared.paths.project_root.clone()),
                (*s.before).clone(),
            )
        };
        if isolation != Isolation::Worktree {
            return Err(IdeError::invalid("the task works in the local checkout: there is nothing to accept"));
        }
        let Some(base) = base else {
            return Err(IdeError::invalid("the task has no base revision to accept from"));
        };
        vcs(&self.shared, move || {
            let wanted: Vec<AgentChange> = worktree::without_untouched(worktree::changes(&cwd, &base)?, &before)
                .into_iter()
                .filter(|c| rel_paths.as_ref().is_none_or(|p| p.contains(&c.rel_path)))
                .collect();
            worktree::accept(&root, &cwd, &base, &wanted)
        })
        .await
    }
}

pub(crate) fn git_enabled(shared: &Shared) -> bool {
    shared.git_enabled.read().as_ref().is_none_or(|hook| hook())
}

/// [`blocking`] for work that runs git: the repositories it opens run the project's git.
/// Fails without running it while Git integration is off.
pub(crate) async fn vcs<T: Send + 'static>(
    shared: &Shared,
    f: impl FnOnce() -> IdeResult<T> + Send + 'static,
) -> IdeResult<T> {
    if !git_enabled(shared) {
        return Err(IdeError::unavailable("Git integration is disabled"));
    }
    let git = shared.git_executable.read().as_ref().and_then(|hook| hook());
    blocking(move || ide_vcs::with_git_executable(git.as_deref(), f)).await
}

/// Reads of one kind (a task's changes, say) keyed by task. Reading a large project's
/// repositories takes a while, and the panels showing a task's changes ask again as events
/// arrive: the reads of one task run one at a time, and a request that waited for one to
/// finish takes the result of a read that started after it was made rather than reading again.
/// So a burst of requests costs at most two reads, and none gets a result older than itself.
pub(crate) struct ReadFlights<T> {
    started: AtomicU64,
    pub(crate) flights: Mutex<HashMap<String, Arc<Flight<T>>>>,
}

/// The last read of one key, with the number it started as.
type Flight<T> = tokio::sync::Mutex<Option<(u64, IdeResult<T>)>>;

impl<T> Default for ReadFlights<T> {
    fn default() -> Self {
        Self { started: AtomicU64::new(0), flights: Mutex::new(HashMap::new()) }
    }
}

impl<T: Clone> ReadFlights<T> {
    pub(crate) async fn read(&self, key: &str, read: impl std::future::Future<Output = IdeResult<T>>) -> IdeResult<T> {
        let asked = self.started.load(Ordering::SeqCst);
        let flight = self.flights.lock().entry(key.to_owned()).or_default().clone();
        let mut last = flight.lock().await;
        let out = match &*last {
            Some((started, result)) if *started > asked => result.clone(),
            _ => {
                let started = self.started.fetch_add(1, Ordering::SeqCst) + 1;
                let result = read.await;
                *last = Some((started, result.clone()));
                result
            }
        };
        drop(last);
        // Nobody else waits on it: drop the kept result with the entry.
        let mut flights = self.flights.lock();
        if flights.get(key).is_some_and(|f| Arc::ptr_eq(f, &flight) && Arc::strong_count(f) == 2) {
            flights.remove(key);
        }
        out
    }
}

pub(crate) async fn read_changes<T: Send + 'static>(
    shared: &Shared,
    f: impl FnOnce() -> IdeResult<T> + Send + 'static,
) -> IdeResult<T> {
    let permit = shared.change_reads.clone().acquire_owned().await.map_err(|e| IdeError::internal(e.to_string()))?;
    vcs(shared, move || {
        // Dropping the caller doesn't cancel a blocking job. Keep the slot with the work.
        let _permit = permit;
        f()
    })
    .await
}
