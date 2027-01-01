//! Status runs at a time, and callers that share one.

use crate::model::status::FileStatus;
use ide_core::ignored::IgnoredNames;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, Weak};
use std::time::Duration;

const CANCEL_POLL: Duration = Duration::from_millis(10);

/// Process-wide worker-slot budget for full-tree `gix` status scans.
///
/// On local macOS volumes, parallel `lstat` calls beyond six workers saturate the VFS lock
/// and worsen both CPU and wall time; on other platforms oversubscribing beyond the CPU count
/// causes the same contention when multi-repo snapshots and `vcs_status` overlap.
pub(super) struct StatusBudget {
    total: usize,
    pub(super) state: Mutex<BudgetState>,
    available: Condvar,
}

pub(super) struct BudgetState {
    pub(super) free: usize,
    waiters: usize,
}

pub(super) struct StatusLease<'a> {
    budget: &'a StatusBudget,
    pub(super) slots: usize,
    pub(super) stat_workers: usize,
}

impl Drop for StatusLease<'_> {
    fn drop(&mut self) {
        let mut state = self.budget.state.lock().unwrap_or_else(|p| p.into_inner());
        state.free += self.slots;
        self.budget.available.notify_all();
    }
}

impl StatusBudget {
    fn new() -> Self {
        let cores = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
        #[cfg(target_os = "macos")]
        let total = cores.clamp(1, 6);
        #[cfg(not(target_os = "macos"))]
        let total = cores.clamp(1, 12);
        Self::with_total(total)
    }

    pub(super) fn with_total(total: usize) -> Self {
        let total = total.max(1);
        Self { total, state: Mutex::new(BudgetState { free: total, waiters: 0 }), available: Condvar::new() }
    }

    /// Leases worker slots for a full-tree `gix` status scan.
    ///
    /// Each full scan runs one `dirwalk` thread alongside its `index_as_worktree` stat workers,
    /// so at least `min(total, 2)` slots are held per concurrent scan when `total >= 2`. A solo
    /// caller receives the full budget (preserving single-repo interactive speed); overlapping
    /// scans split slots fairly so total active VFS threads stay bounded by `total`.
    pub(super) fn acquire(
        &self,
        desired_stat_workers: usize,
        cancel: Option<&CancellationToken>,
    ) -> IdeResult<StatusLease<'_>> {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(IdeError::cancelled());
        }
        let min_slots = self.total.min(2);
        // Reserve 1 slot for `dirwalk` plus `desired_stat_workers` when sharing, capped at `total`.
        let desired_slots = desired_stat_workers.saturating_add(1).clamp(min_slots, self.total);
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.waiters += 1;
        while state.free < min_slots {
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                state.waiters -= 1;
                return Err(IdeError::cancelled());
            }
            state = if cancel.is_some() {
                self.available.wait_timeout(state, CANCEL_POLL).unwrap_or_else(|p| p.into_inner()).0
            } else {
                self.available.wait(state).unwrap_or_else(|p| p.into_inner())
            };
        }
        state.waiters -= 1;
        let share = (state.free / (state.waiters + 1)).max(min_slots);
        let slots = desired_slots.min(share).clamp(min_slots, state.free);
        state.free -= slots;
        // A solo caller holding the entire budget keeps the full `total` stat worker limit
        // (matching the single-repo 6-worker cap on macOS); shared callers account for their
        // `dirwalk` thread (`slots - 1`, at least 1).
        let stat_workers = if slots == self.total {
            desired_stat_workers.clamp(1, self.total)
        } else {
            slots.saturating_sub(1).max(1)
        };
        Ok(StatusLease { budget: self, slots, stat_workers })
    }
}

pub(super) static STATUS_BUDGET: LazyLock<StatusBudget> = LazyLock::new(StatusBudget::new);

enum CancelAction {
    Flag(Weak<AtomicBool>),
    ReleaseRun { active: Weak<AtomicBool>, run: Weak<ActiveRun> },
}

/// Bridges `CancellationToken`s to `gix::status` interrupt flags and shared flight waiters.
/// One lazy background thread sleeps indefinitely when no cancellable scans are active.
pub(super) struct CancelBridge {
    entries: Mutex<Vec<(CancellationToken, CancelAction)>>,
    wake: Condvar,
}

impl CancelBridge {
    fn get() -> &'static Arc<Self> {
        static BRIDGE: LazyLock<Arc<CancelBridge>> = LazyLock::new(|| {
            let bridge = Arc::new(CancelBridge { entries: Mutex::new(Vec::new()), wake: Condvar::new() });
            let worker = bridge.clone();
            let _ = std::thread::Builder::new().name("openidea-vcs-cancel".into()).spawn(move || {
                loop {
                    let mut list = worker.entries.lock().unwrap_or_else(|p| p.into_inner());
                    while list.is_empty() {
                        list = worker.wake.wait(list).unwrap_or_else(|p| p.into_inner());
                    }
                    list.retain(|(token, action)| match action {
                        CancelAction::Flag(weak) => match weak.upgrade() {
                            Some(flag) => {
                                if token.is_cancelled() {
                                    flag.store(true, Ordering::Release);
                                    false
                                } else {
                                    true
                                }
                            }
                            None => false,
                        },
                        CancelAction::ReleaseRun { active, run } => match (active.upgrade(), run.upgrade()) {
                            (Some(_), Some(run)) => {
                                if token.is_cancelled() {
                                    run.release_waiter();
                                    false
                                } else {
                                    true
                                }
                            }
                            _ => false,
                        },
                    });
                    if list.is_empty() {
                        continue;
                    }
                    let _ = worker.wake.wait_timeout(list, CANCEL_POLL).unwrap_or_else(|p| p.into_inner());
                }
            });
            bridge
        });
        &BRIDGE
    }

    pub(super) fn register_flag(token: &CancellationToken) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(token.is_cancelled()));
        if !token.is_cancelled() {
            let bridge = Self::get();
            let mut list = bridge.entries.lock().unwrap_or_else(|p| p.into_inner());
            list.push((token.clone(), CancelAction::Flag(Arc::downgrade(&flag))));
            bridge.wake.notify_one();
        }
        flag
    }

    fn register_leader(token: &CancellationToken, run: &Arc<ActiveRun>) -> Arc<AtomicBool> {
        let active = Arc::new(AtomicBool::new(true));
        if token.is_cancelled() {
            run.release_waiter();
        } else {
            let bridge = Self::get();
            let mut list = bridge.entries.lock().unwrap_or_else(|p| p.into_inner());
            list.push((
                token.clone(),
                CancelAction::ReleaseRun { active: Arc::downgrade(&active), run: Arc::downgrade(run) },
            ));
            bridge.wake.notify_one();
        }
        active
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct StatusFlightKey {
    pub(super) git_dir: PathBuf,
    pub(super) ignored: IgnoredNames,
    pub(super) cli_status: bool,
    pub(super) execution_allowed: bool,
}

struct ActiveRun {
    live_waiters: AtomicUsize,
    cancellable: bool,
    cancel: CancellationToken,
    result: Mutex<Option<IdeResult<Vec<FileStatus>>>>,
}

impl ActiveRun {
    fn new(waiters: usize, cancellable: bool) -> Arc<Self> {
        Arc::new(Self {
            live_waiters: AtomicUsize::new(waiters),
            cancellable,
            cancel: CancellationToken::new(),
            result: Mutex::new(None),
        })
    }

    fn release_waiter(&self) {
        if self.live_waiters.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.cancel.cancel();
        }
    }
}

struct QueuedBatch {
    waiters: usize,
    all_cancellable: bool,
    promoted: Option<Arc<ActiveRun>>,
}

struct RepoFlightState {
    active: Option<Arc<ActiveRun>>,
    queued: Option<Arc<Mutex<QueuedBatch>>>,
}

struct RepoFlight {
    state: Mutex<RepoFlightState>,
    changed: Condvar,
}

impl RepoFlight {
    fn new() -> Self {
        Self { state: Mutex::new(RepoFlightState { active: None, queued: None }), changed: Condvar::new() }
    }
}

struct LeaderGuard<'a> {
    flight: &'a RepoFlight,
    run: &'a Arc<ActiveRun>,
    finished: bool,
}

impl Drop for LeaderGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut res = self.run.result.lock().unwrap_or_else(|p| p.into_inner());
            if res.is_none() {
                *res = Some(Err(IdeError::internal("git status aborted unexpectedly")));
            }
        }
        let mut state = self.flight.state.lock().unwrap_or_else(|p| p.into_inner());
        if state.active.as_ref().is_some_and(|a| Arc::ptr_eq(a, self.run)) {
            state.active = None;
        }
        self.flight.changed.notify_all();
    }
}

/// Linearizable per-repository coalescing for full `status()` scans.
///
/// A caller arriving while a scan is already in flight never joins the older scan (which may
/// have started before recent edits). Instead, overlapping arrivals coalesce into a single
/// queued follow-up scan that begins strictly after all of them entered `status()`, keeping
/// every result linearizable while collapsing bursts from concurrent agent tasks and VCS views.
#[derive(Default)]
pub(super) struct StatusFlights {
    repos: Mutex<HashMap<StatusFlightKey, Weak<RepoFlight>>>,
}

impl StatusFlights {
    fn slot(&self, key: StatusFlightKey) -> Arc<RepoFlight> {
        let mut map = self.repos.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(flight) = map.get(&key).and_then(Weak::upgrade) {
            return flight;
        }
        if map.len() >= 64 {
            map.retain(|_, v| v.strong_count() > 0);
        }
        let flight = Arc::new(RepoFlight::new());
        map.insert(key, Arc::downgrade(&flight));
        flight
    }

    pub(super) fn run(
        &self,
        key: StatusFlightKey,
        cancel: Option<&CancellationToken>,
        f: impl FnOnce(Option<&CancellationToken>) -> IdeResult<Vec<FileStatus>>,
    ) -> IdeResult<Vec<FileStatus>> {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(IdeError::cancelled());
        }
        let flight = self.slot(key);
        let run = {
            let mut state = flight.state.lock().unwrap_or_else(|p| p.into_inner());
            if state.active.is_none() {
                let run = ActiveRun::new(1, cancel.is_some());
                state.active = Some(run.clone());
                drop(state);
                return Self::execute_leader(&flight, &run, cancel, f);
            }
            // Join (or create) the single queued batch that will start after `active` finishes.
            let batch = state
                .queued
                .get_or_insert_with(|| {
                    Arc::new(Mutex::new(QueuedBatch { waiters: 0, all_cancellable: true, promoted: None }))
                })
                .clone();
            {
                let mut b = batch.lock().unwrap_or_else(|p| p.into_inner());
                b.waiters += 1;
                b.all_cancellable &= cancel.is_some();
            }

            loop {
                if let Some(promoted) = batch.lock().unwrap_or_else(|p| p.into_inner()).promoted.clone() {
                    break promoted;
                }
                if cancel.is_some_and(CancellationToken::is_cancelled) {
                    let mut b = batch.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(promoted) = b.promoted.clone() {
                        drop(b);
                        promoted.release_waiter();
                        return Err(IdeError::cancelled());
                    }
                    b.waiters -= 1;
                    if b.waiters == 0 && state.queued.as_ref().is_some_and(|q| Arc::ptr_eq(q, &batch)) {
                        state.queued = None;
                    }
                    return Err(IdeError::cancelled());
                }
                if state.active.is_none() {
                    let mut b = batch.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(promoted) = b.promoted.clone() {
                        break promoted;
                    }
                    let run = ActiveRun::new(b.waiters, b.all_cancellable);
                    b.promoted = Some(run.clone());
                    drop(b);
                    if state.queued.as_ref().is_some_and(|q| Arc::ptr_eq(q, &batch)) {
                        state.queued = None;
                    }
                    state.active = Some(run.clone());
                    flight.changed.notify_all();
                    drop(state);
                    return Self::execute_leader(&flight, &run, cancel, f);
                }
                state = if cancel.is_some() {
                    flight.changed.wait_timeout(state, CANCEL_POLL).unwrap_or_else(|p| p.into_inner()).0
                } else {
                    flight.changed.wait(state).unwrap_or_else(|p| p.into_inner())
                };
            }
        };

        // Wait for our promoted batch's leader to finish.
        let mut state = flight.state.lock().unwrap_or_else(|p| p.into_inner());
        loop {
            if let Some(result) = run.result.lock().unwrap_or_else(|p| p.into_inner()).clone() {
                if cancel.is_some_and(CancellationToken::is_cancelled) {
                    return Err(IdeError::cancelled());
                }
                return result;
            }
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                run.release_waiter();
                return Err(IdeError::cancelled());
            }
            state = if cancel.is_some() {
                flight.changed.wait_timeout(state, CANCEL_POLL).unwrap_or_else(|p| p.into_inner()).0
            } else {
                flight.changed.wait(state).unwrap_or_else(|p| p.into_inner())
            };
        }
    }

    fn execute_leader(
        flight: &RepoFlight,
        run: &Arc<ActiveRun>,
        caller_cancel: Option<&CancellationToken>,
        f: impl FnOnce(Option<&CancellationToken>) -> IdeResult<Vec<FileStatus>>,
    ) -> IdeResult<Vec<FileStatus>> {
        let _leader_alive =
            if run.cancellable { caller_cancel.map(|token| CancelBridge::register_leader(token, run)) } else { None };
        let mut guard = LeaderGuard { flight, run, finished: false };
        let result = f(run.cancellable.then_some(&run.cancel));
        *run.result.lock().unwrap_or_else(|p| p.into_inner()) = Some(result.clone());
        guard.finished = true;
        drop(guard);
        if caller_cancel.is_some_and(CancellationToken::is_cancelled) { Err(IdeError::cancelled()) } else { result }
    }
}

pub(super) static STATUS_FLIGHTS: LazyLock<StatusFlights> = LazyLock::new(StatusFlights::default);
