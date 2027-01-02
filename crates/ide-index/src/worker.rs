//! The background indexing thread: initial load + full scan, then incremental
//! updates queued by the watcher.

use crate::data::{FileRecord, IndexData, NewFile, StoredSymbol, ancestors_within, safe_rel, shortest_len};
use crate::filter::{Found, PathFilter, mtime_of};
use crate::store::{IGNORE_FILES, REPO_MARKERS, STALE, Snapshot, Store, has_ignore_input};
use ide_core::{IdeEvent, SharedSink, TaskId};
use ide_language::{LanguageRegistry, Syntax};
use parking_lot::{Condvar, Mutex, RwLock, RwLockWriteGuard};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{OsStr, OsString};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// Dedicated pool for background indexing and snapshot hydration: queries hold
/// `IndexData::read` while scanning on the global Rayon pool, so indexing work
/// (which may block on channel backpressure while the index thread waits for
/// `IndexData::write`) must never compete for the same workers.
static INDEX_POOL: LazyLock<rayon::ThreadPool> = LazyLock::new(|| {
    rayon::ThreadPoolBuilder::new()
        .thread_name(|i| format!("openidea-index-{i}"))
        .stack_size(crate::INDEX_STACK)
        .build()
        .expect("cannot build index thread pool")
});

/// Files larger than this are listed but not parsed for symbols.
pub const MAX_SYMBOL_FILE: u64 = 2 * 1024 * 1024;
/// Leading bytes checked for NUL to tell a binary file from text.
const BINARY_SNIFF: usize = 8192;
const CHUNK: usize = 512;
/// Changed files in one folder (when reconciling, indexed ones) from which it is listed with a
/// parallel walker of its own: below it, reading the folder directly measured as fast or faster.
const BUSY_DIR: usize = 1_000;
/// Insert/persist batch of the initial scan's streaming pass.
const SCAN_BATCH: usize = 2048;
/// Maximum files mutated under one `self.data.write()` hold during bulk updates so
/// concurrent queries never wait behind an entire multi-thousand-file batch.
const WRITE_SLICE_FILES: usize = 64;
/// Maximum symbols inserted under one `self.data.write()` hold (at least one file is
/// always inserted per slice so large generated files still make progress).
const WRITE_SLICE_SYMBOLS: usize = 2_048;
/// A warm start re-lists up to this many changed folders, however small the project.
const RELIST_MIN: usize = 64;
/// Beyond that, more than one folder in this many changed and the full walk is used instead.
const RELIST_SHARE: usize = 10;
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
#[cfg(not(test))]
const SNAPSHOT_DELAY: Duration = Duration::from_secs(2);
#[cfg(test)]
const SNAPSHOT_DELAY: Duration = Duration::from_millis(50);
/// The shortest gap between two snapshot refreshes. An index write keeps the snapshot and marks
/// the changed folders (see `Store::apply`), so a later refresh only leaves the next startup more
/// to list; a project whose files keep changing (a log written inside it) would otherwise rewrite
/// it every couple of seconds.
#[cfg(not(test))]
const SNAPSHOT_EVERY: Duration = Duration::from_secs(10);
#[cfg(test)]
const SNAPSHOT_EVERY: Duration = Duration::ZERO;
/// A refresh waits this many times as long as the last one took, up to [`SNAPSHOT_EVERY_MAX`]: in
/// a project of 160 000 files a write takes seconds and holds the disk, and a build writing into
/// it would otherwise have it rewritten every few seconds for minutes (#7363).
const SNAPSHOT_COST_FACTOR: u32 = 30;
const SNAPSHOT_EVERY_MAX: Duration = Duration::from_secs(300);

/// The shortest gap after a snapshot write that took `cost` (none in tests, as [`SNAPSHOT_EVERY`]).
fn snapshot_gap(cost: Duration) -> Duration {
    if cfg!(test) { SNAPSHOT_EVERY } else { gap_after(cost, SNAPSHOT_EVERY) }
}

/// Whether `changed` of the snapshot's `folders` are too many to re-list one by one.
fn too_many_to_relist(changed: usize, folders: usize) -> bool {
    changed > RELIST_MIN.max(folders / RELIST_SHARE)
}

/// Whether the folder `rel` (`""` for the root) or one above it is in `dirs`.
fn at_or_below(rel: &str, dirs: &HashSet<&str>) -> bool {
    let above = rel.rmatch_indices('/').map(|(at, _)| &rel[..at]);
    !dirs.is_empty() && std::iter::once(rel).chain(above).chain(std::iter::once("")).any(|dir| dirs.contains(dir))
}

/// The snapshot's folders that no longer read as saved, by their names relative to the root.
#[derive(Default)]
struct ChangedFolders<'a> {
    /// Still folders, to be listed again.
    stale: HashSet<&'a str>,
    /// No longer folders (removed, or replaced by a file or symlink): their files go.
    gone: HashSet<&'a str>,
}

fn gap_after(cost: Duration, every: Duration) -> Duration {
    every.max(cost.saturating_mul(SNAPSHOT_COST_FACTOR).min(SNAPSHOT_EVERY_MAX))
}
/// A subtree scan with fewer files to parse runs without showing "Indexing" (see `scan`).
const QUIET_SCAN_FILES: usize = 200;
pub(crate) const MAX_RECENT: usize = 50;

/// How a snapshot's folder reads at start-up.
enum Folder {
    Same,
    /// With the names in it now, when it could be listed.
    Stale(Option<HashSet<OsString>>),
    Gone,
}

/// What listing one reported folder found for [`Shared::reconcile`]'s scan.
#[derive(Default)]
struct Listing {
    found: Vec<Found>,
    /// Folders whose indexed files the listing covers at every depth.
    trees: Vec<PathBuf>,
    /// The folder itself, when only its direct files were listed.
    shallow: Option<PathBuf>,
}

pub(crate) enum Job {
    Changed(Vec<PathBuf>),
    Removed(Vec<PathBuf>),
    SaveRecent,
    /// The roots or excludes widened: scan again (unchanged files are kept).
    Rescan,
    /// Exclusions only tightened: drop newly excluded entries in place without walking.
    PruneExcluded,
    IgnoreRules(Vec<PathBuf>),
    /// File types changed: re-parse the indexed files whose language under the
    /// previous registry differs from the current one.
    Reparse(std::sync::Arc<LanguageRegistry>),
}

#[derive(Default)]
struct Queue {
    jobs: VecDeque<Job>,
    busy: bool,
    started: bool,
    scan: Option<TaskId>,
}

pub(crate) struct Shared {
    filter: RwLock<std::sync::Arc<PathFilter>>,
    pub languages: std::sync::Arc<LanguageRegistry>,
    pub syntax: std::sync::Arc<Syntax>,
    pub sink: SharedSink,
    pub data: RwLock<IndexData>,
    /// Most recent first.
    pub recent: Mutex<Vec<PathBuf>>,
    pub store: Option<Store>,
    pub indexing: AtomicBool,
    paused: AtomicBool,
    pub cancelled: AtomicBool,
    /// Non-cached content reads, including binary/unsupported files; used by tests.
    pub parsed: std::sync::atomic::AtomicUsize,
    queue: Mutex<Queue>,
    wake: Condvar,
    idle: Condvar,
    /// Coalesced post-update snapshot refresh.
    snapshot_due: Mutex<Option<Instant>>,
    /// Set when the warm start rejected the snapshot, or listed folders of it again, and had
    /// nothing to write: the guard of that start, which the next snapshot write keeps.
    stale_snapshot: Mutex<Option<SystemTime>>,
    /// When the snapshot was last refreshed, and how long the next one waits after it
    /// (see [`snapshot_gap`]).
    snapshot_saved: Mutex<Option<(Instant, Duration)>>,
    /// Directories whose watcher events still need reconciliation before a
    /// refreshed snapshot can be trusted.
    pending_dirs: Mutex<HashSet<PathBuf>>,
    /// Excess directory counts from a pass that removed nothing. A different discrepancy
    /// can signal a later replacement, so only skip repeated identical counts.
    miscounted: Mutex<HashMap<PathBuf, u32>>,
}

impl Shared {
    pub(crate) fn new(
        filter: PathFilter,
        languages: std::sync::Arc<LanguageRegistry>,
        syntax: std::sync::Arc<Syntax>,
        sink: SharedSink,
        store: Option<Store>,
    ) -> Self {
        Self {
            filter: RwLock::new(std::sync::Arc::new(filter)),
            languages,
            syntax,
            sink,
            data: RwLock::default(),
            recent: Mutex::default(),
            store,
            indexing: AtomicBool::new(true),
            paused: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            parsed: Default::default(),
            queue: Mutex::default(),
            wake: Condvar::new(),
            idle: Condvar::new(),
            snapshot_due: Mutex::default(),
            stale_snapshot: Mutex::default(),
            snapshot_saved: Mutex::default(),
            pending_dirs: Mutex::default(),
            miscounted: Mutex::default(),
        }
    }

    pub(crate) fn filter(&self) -> std::sync::Arc<PathFilter> {
        self.filter.read().clone()
    }

    /// Returns the filter it replaced.
    pub(crate) fn replace_filter(&self, filter: std::sync::Arc<PathFilter>) -> std::sync::Arc<PathFilter> {
        let previous = std::mem::replace(&mut *self.filter.write(), filter);
        // Folders may have left the scope; one that stays pays at most one more pass.
        self.miscounted.lock().clear();
        previous
    }

    pub(crate) fn enqueue(&self, job: Job) {
        self.queue.lock().jobs.push_back(job);
        self.wake.notify_one();
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let _q = self.queue.lock();
        self.wake.notify_all();
        self.idle.notify_all();
    }

    /// A request for a finished scan cannot pause a later pass in the same project.
    pub(crate) fn scan_pause(&self, id: TaskId, set: Option<bool>) -> Option<bool> {
        let q = self.queue.lock();
        if q.scan != Some(id) || self.is_cancelled() {
            return None;
        }
        if let Some(pause) = set {
            self.paused.store(pause, Ordering::Release);
            if !pause {
                self.wake.notify_all();
            }
        }
        Some(self.paused.load(Ordering::Acquire))
    }

    /// Wait on the project's worker, never while holding the data lock or a Rayon thread.
    fn checkpoint(&self, finish: bool) {
        let mut q = self.queue.lock();
        while self.paused.load(Ordering::Acquire) && !self.is_cancelled() {
            self.wake.wait(&mut q);
        }
        if finish {
            q.scan = None;
            self.paused.store(false, Ordering::Release);
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Blocks until the initial scan and all queued updates are done.
    pub(crate) fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut q = self.queue.lock();
        while !(q.started && !q.busy && q.jobs.is_empty()) {
            if self.is_cancelled() || self.idle.wait_until(&mut q, deadline).timed_out() {
                return q.started && !q.busy && q.jobs.is_empty();
            }
        }
        true
    }

    fn emit_state(&self) {
        let (files, symbols) = {
            let d = self.data.read();
            (d.file_count, d.symbol_count)
        };
        self.sink.emit(IdeEvent::IndexState { indexing: self.indexing.load(Ordering::SeqCst), files, symbols });
    }

    /// `scan`: load the persisted index and scan the roots before serving updates.
    pub(crate) fn run(&self, scan: bool) {
        {
            let mut q = self.queue.lock();
            q.busy = true;
        }
        if scan {
            let startup_started = Instant::now();
            // A warm start can trust the snapshot when neither the scope nor any
            // directory/file metadata changed. Rebuilding the walk's file list is
            // the expensive part; validate the flat manifest first.
            let snapshot_started = Instant::now();
            let fast = self.try_fast_start();
            let snapshot_elapsed = snapshot_started.elapsed();
            if fast.is_err() && self.is_cancelled() {
                // Closing: the stat loops stopped early, and a fallback walk would only stall the close.
            } else if let Err(reason) = fast {
                let snapshot_guard = SystemTime::now();
                let walk_started = Instant::now();
                let found = self.walk_roots(None);
                let walk_elapsed = walk_started.elapsed();
                let hydration_started = Instant::now();
                self.load_persisted(&found);
                let hydration_elapsed = hydration_started.elapsed();
                let saved = *self.snapshot_saved.lock();
                self.full_scan(Some(found), snapshot_guard);
                // A snapshot rejected as stale stays so when nothing indexed changed (a file created
                // and deleted while the project was closed): replaced after start-up, off its
                // critical path. "index scope changed" is left alone: an extra content root never starts
                // warm, and a changed filter is not handled here. "files left out" is one too: the files
                // may be gone, and while one is still there the scan reads it and writes anyway.
                if matches!(reason, "directory changed" | "ignore files changed" | "files left out")
                    && *self.snapshot_saved.lock() == saved
                    && !self.is_cancelled()
                {
                    *self.stale_snapshot.lock() = Some(snapshot_guard);
                    self.schedule_snapshot();
                }
                if !self.is_cancelled() {
                    tracing::info!(
                        mode = "fallback",
                        reason,
                        snapshot_attempt_ms = snapshot_elapsed.as_millis() as u64,
                        walk_ms = walk_elapsed.as_millis() as u64,
                        hydration_ms = hydration_elapsed.as_millis() as u64,
                        elapsed_ms = startup_started.elapsed().as_millis() as u64,
                        "index startup completed"
                    );
                }
            } else if !self.is_cancelled() {
                tracing::info!(
                    mode = "snapshot",
                    elapsed_ms = startup_started.elapsed().as_millis() as u64,
                    "index startup completed"
                );
            }
        } else {
            self.indexing.store(false, Ordering::SeqCst);
        }
        {
            let mut q = self.queue.lock();
            q.busy = false;
            q.started = true;
            self.idle.notify_all();
        }
        loop {
            let mut save_due = false;
            let jobs: Vec<Job> = {
                let mut q = self.queue.lock();
                loop {
                    if self.is_cancelled() {
                        return;
                    }
                    if !q.jobs.is_empty() {
                        break;
                    }
                    let due = *self.snapshot_due.lock();
                    if let Some(due) = due {
                        if Instant::now() >= due {
                            save_due = true;
                            break;
                        }
                        self.wake.wait_until(&mut q, due);
                    } else {
                        self.wake.wait(&mut q);
                    }
                }
                // Busy for the snapshot pass too: it reconciles the folders reported since the last
                // one, and `wait_idle` must not return halfway through.
                q.busy = true;
                if save_due { Vec::new() } else { q.jobs.drain(..).collect() }
            };
            if save_due {
                self.save_snapshot_now();
            } else {
                self.process(jobs);
            }
            let mut q = self.queue.lock();
            q.busy = false;
            if q.jobs.is_empty() {
                self.idle.notify_all();
            }
        }
    }

    /// Warm start: validate the snapshot's flat directory/file manifest and hydrate
    /// without walking the tree. Folders that changed are then listed again, as the
    /// watcher's rescan does. A changed scope or ignore input outside the project, or
    /// too many changed folders, falls back to the full walk; the error says which,
    /// for the start-up log.
    fn try_fast_start(&self) -> Result<(), &'static str> {
        let started = Instant::now();
        // Taken before anything is read: a change from here on is checked again.
        let guard = SystemTime::now();
        let Some(store) = &self.store else { return Err("no cache") };
        let load_started = Instant::now();
        let Some(snapshot) = store.load_snapshot() else { return Err("no snapshot for this build") };
        let loaded = load_started.elapsed();
        let filter = self.filter();
        if filter.has_extra_roots() || snapshot.filter() != filter.stamp() {
            return Err("index scope changed");
        }
        if snapshot.files_left_out() {
            return Err("files left out");
        }
        // Its own reason, which keeps the fallback from rewriting such a snapshot at every start.
        if snapshot.folders_left_out() {
            return Err("names not valid UTF-8");
        }
        let root = filter.root();
        let validation_started = Instant::now();
        let mut changed = self.changed_folders(&snapshot, root)?;
        let validation_elapsed = validation_started.elapsed();
        let build_started = Instant::now();
        // Files are checked against their folder's listing, one per folder: on Windows the
        // listing carries each entry's metadata, so a share costs a round trip per folder
        // instead of one per file. Elsewhere `DirEntry::metadata` is the same `lstat`.
        let mut by_dir: HashMap<&str, Vec<usize>> = HashMap::new();
        for i in 0..snapshot.len() {
            let rel = snapshot.rel(i);
            if !safe_rel(rel) {
                return Err("file changed");
            }
            let dir = rel.rfind('/').map_or("", |at| &rel[..at]);
            by_dir.entry(dir).or_default().push(i);
        }
        let by_dir: Vec<(&str, Vec<usize>)> = by_dir.into_iter().collect();
        let cancelled = &self.cancelled;
        // Without their symbols, which move from the snapshot into the index below. With each
        // folder's files, whether one of them changed in a folder whose own mtime did not.
        type Checked<'a> = (Vec<(NewFile, usize)>, Option<&'a str>);
        let checked: Option<Vec<Checked<'_>>> = INDEX_POOL.install(|| {
            by_dir
                .par_iter()
                .map(|(dir, files)| {
                    if cancelled.load(Ordering::Relaxed) {
                        return None;
                    }
                    let entries = files.iter().map(|&i| (snapshot.file_entry(i, root), i)).collect();
                    // Listed again below, or dropped.
                    if changed.stale.contains(dir) || at_or_below(dir, &changed.gone) {
                        return Some((entries, None));
                    }
                    let path = if dir.is_empty() { root.to_owned() } else { root.join(dir) };
                    let listed: HashMap<std::ffi::OsString, std::fs::Metadata> = std::fs::read_dir(&path)
                        .into_iter()
                        .flatten()
                        .filter_map(|e| {
                            let e = e.ok()?;
                            Some((e.file_name(), e.metadata().ok()?))
                        })
                        .collect();
                    let same = files.iter().all(|&i| {
                        let rel = snapshot.rel(i);
                        let name = rel.rfind('/').map_or(rel, |at| &rel[at + 1..]);
                        listed.get(std::ffi::OsStr::new(name)).is_some_and(|meta| {
                            meta.is_file() && mtime_of(meta) == snapshot.mtime(i) && meta.len() == snapshot.size(i)
                        })
                    });
                    Some((entries, (!same).then_some(*dir)))
                })
                .collect()
        });
        let built = build_started.elapsed();
        if self.is_cancelled() {
            return Err("cancelled");
        }
        let Some(checked) = checked else { return Err("cancelled") };
        let mut entries: Vec<(NewFile, usize)> = Vec::with_capacity(snapshot.len());
        for (files, changed_in) in checked {
            entries.extend(files);
            changed.stale.extend(changed_in);
        }
        if too_many_to_relist(changed.stale.len() + changed.gone.len(), snapshot.dirs_len()) {
            return Err("directory changed");
        }
        // The folders came out of a hash map; slots follow the snapshot's text instead.
        entries.sort_unstable_by_key(|&(_, file)| file);
        let hydrated = snapshot.len();
        let folder = |rel: &&str| if rel.is_empty() { root.to_owned() } else { root.join(rel) };
        let relist: Vec<PathBuf> = changed.stale.iter().map(folder).collect();
        let gone: HashSet<PathBuf> = changed.gone.iter().map(folder).collect();
        let relisted = relist.len() + gone.len();
        let insert_started = Instant::now();
        // Build and shrink the fresh tables outside the lock so concurrent readers never
        // block while a large snapshot is assembled or compacted.
        let mut data = IndexData::default();
        snapshot.load_into(&mut data, entries, root);
        // Never published: what was below them may now resolve through a symlink.
        let dropped = if gone.is_empty() { Vec::new() } else { data.paths_in_trees(&gone) };
        for path in &dropped {
            data.remove(path);
        }
        data.shrink();
        self.replace_data(data);
        tracing::info!(
            mode = "snapshot",
            snapshot_hydrated = hydrated,
            relisted_folders = relisted,
            load_ms = loaded.as_millis() as u64,
            directory_validation_ms = validation_elapsed.as_millis() as u64,
            file_validation_build_ms = built.as_millis() as u64,
            insert_ms = insert_started.elapsed().as_millis() as u64,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "index snapshot hydrated"
        );
        #[cfg(test)]
        eprintln!(
            "index snapshot: warm start load {loaded:?}, validate/build {built:?}, insert {:?}, total {:?}",
            insert_started.elapsed(),
            started.elapsed()
        );
        let recent = store.load_recent_file().unwrap_or_else(|| {
            let recent = store.load_recent();
            let _ = store.save_recent_file(&recent);
            recent
        });
        let mut r = self.recent.lock();
        for p in recent.into_iter().map(|rel| root.join(rel)) {
            if !r.contains(&p) {
                r.push(p);
            }
        }
        r.truncate(MAX_RECENT);
        drop(r);
        if relisted > 0 {
            self.relist(&relist, &dropped, guard);
        }
        self.indexing.store(false, Ordering::SeqCst);
        self.emit_state();
        // The decoded snapshot is gone; hand its memory back as after a full scan.
        ide_core::memory::release_free_pages();
        Ok(())
    }

    /// Stats the snapshot's folders and ignore inputs. `Err` when only the full walk can answer.
    fn changed_folders<'a>(&self, snapshot: &'a Snapshot, root: &Path) -> Result<ChangedFolders<'a>, &'static str> {
        let cancelled = &self.cancelled;
        let folder = |rel: &str| if rel.is_empty() { root.to_owned() } else { root.join(rel) };
        // In parallel: on a network share each stat is a round trip.
        let states: Vec<Folder> = INDEX_POOL.install(|| {
            (0..snapshot.dirs_len())
                .into_par_iter()
                .map(|i| {
                    if cancelled.load(Ordering::Relaxed) {
                        return Folder::Same;
                    }
                    let path = folder(snapshot.dir(i));
                    match std::fs::symlink_metadata(&path) {
                        Ok(meta) if meta.is_dir() && mtime_of(&meta) == snapshot.dir_mtime(i) => Folder::Same,
                        Ok(meta) if meta.is_dir() => Folder::Stale(
                            std::fs::read_dir(path).ok().map(|dir| dir.flatten().map(|e| e.file_name()).collect()),
                        ),
                        Ok(_) => Folder::Gone,
                        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Folder::Gone,
                        Err(_) => Folder::Stale(None),
                    }
                })
                .collect()
        });
        if self.is_cancelled() {
            return Err("cancelled");
        }
        // A case-insensitive file system still stats a folder by the name it had before a rename,
        // so those in a changed folder are looked up by their exact names in its listing.
        let listed: HashMap<&str, &HashSet<OsString>> = states
            .iter()
            .enumerate()
            .filter_map(|(i, state)| match state {
                Folder::Stale(Some(names)) => Some((snapshot.dir(i), names)),
                _ => None,
            })
            .collect();
        let renamed = |dir: &str| {
            let (parent, name) = dir.rsplit_once('/').unwrap_or(("", dir));
            !dir.is_empty() && listed.get(parent).is_some_and(|names| !names.contains(OsStr::new(name)))
        };
        let mut changed = ChangedFolders::default();
        for (i, state) in states.iter().enumerate() {
            if renamed(snapshot.dir(i)) {
                changed.gone.insert(snapshot.dir(i));
                continue;
            }
            match state {
                Folder::Same => {}
                Folder::Stale(_) => {
                    changed.stale.insert(snapshot.dir(i));
                }
                Folder::Gone => {
                    changed.gone.insert(snapshot.dir(i));
                }
            }
        }
        // A folder below a gone one may still stat, through the symlink that replaced it.
        if !changed.gone.is_empty() {
            for i in 0..snapshot.dirs_len() {
                let dir = snapshot.dir(i);
                if at_or_below(dir, &changed.gone) {
                    changed.stale.remove(dir);
                    changed.gone.insert(dir);
                }
            }
        }
        if changed.gone.contains("") || too_many_to_relist(changed.stale.len() + changed.gone.len(), states.len()) {
            return Err("directory changed");
        }
        let below_rules = self.filter().has_rules_above();
        let repositories = (0..snapshot.ignore_len())
            .filter(|&i| below_rules && !snapshot.ignore_external(i))
            .filter_map(|i| snapshot.ignore_path(i).strip_suffix("/.git"));
        let external = crate::store::external_ignore_candidates(root, repositories.map(|dir| root.join(dir)));
        let saved_external: Vec<&str> = (0..snapshot.ignore_len())
            .filter(|&i| snapshot.ignore_external(i))
            .map(|i| snapshot.ignore_path(i))
            .collect();
        if external.len() != saved_external.len()
            || external.iter().zip(&saved_external).any(|(path, saved)| crate::store::exact_text(path) != **saved)
        {
            return Err("ignore files changed");
        }
        // Folders whose ignore rules changed: everything below them is listed again. A nested one
        // saved as STALE counts, since a removed repository marker leaves nothing to compare.
        let mut rules: HashSet<&str> = (0..snapshot.dirs_len())
            .filter(|&i| snapshot.dir_mtime(i) == STALE)
            .map(|i| snapshot.dir(i))
            .filter(|dir| !dir.is_empty())
            .collect();
        let mut recorded: HashSet<&str> = HashSet::new();
        // External entries are in `external`'s order, and read by its real paths.
        let mut real = external.iter();
        for i in 0..snapshot.ignore_len() {
            let saved = snapshot.ignore_path(i);
            let outside = snapshot.ignore_external(i);
            let path = if outside { real.next().cloned().unwrap_or_default() } else { root.join(saved) };
            let meta = std::fs::metadata(path).ok();
            let marker = !outside && REPO_MARKERS.contains(&saved.rsplit('/').next().unwrap_or(saved));
            let same = meta.is_some() == snapshot.ignore_present(i)
                && (marker
                    || meta.is_none_or(|meta| {
                        mtime_of(&meta) == snapshot.ignore_mtime(i) && meta.len() == snapshot.ignore_size(i)
                    }));
            if outside {
                if !same {
                    return Err("ignore files changed");
                }
                continue;
            }
            recorded.insert(saved);
            if !same {
                rules.insert(saved.rfind('/').map_or("", |at| &saved[..at]));
            }
        }
        // A new ignore file changes its folder's mtime.
        for dir in &changed.stale {
            let path = folder(dir);
            let new = IGNORE_FILES.iter().chain(&REPO_MARKERS).any(|name| {
                let rel = if dir.is_empty() { (*name).to_owned() } else { format!("{dir}/{name}") };
                !recorded.contains(rel.as_str()) && has_ignore_input(&path, name)
            });
            if new {
                rules.insert(dir);
            }
        }
        if !rules.is_empty() {
            for i in 0..snapshot.dirs_len() {
                let dir = snapshot.dir(i);
                if at_or_below(dir, &rules) && !changed.gone.contains(dir) {
                    changed.stale.insert(dir);
                }
            }
            if too_many_to_relist(changed.stale.len() + changed.gone.len(), states.len()) {
                return Err("ignore files changed");
            }
        }
        Ok(changed)
    }

    /// Brings a warm start's changed `folders` up to date, and forgets the `dropped` files.
    fn relist(&self, folders: &[PathBuf], dropped: &[PathBuf], guard: SystemTime) {
        let filter = self.filter();
        let deletes: Vec<String> = dropped.iter().filter_map(|p| filter.store_key(p)).collect();
        if !deletes.is_empty() {
            self.persist(&[], &deletes, true);
        }
        // Start-up does not wait for a snapshot write: it follows on the usual schedule.
        let saved = (Instant::now(), SNAPSHOT_EVERY);
        *self.snapshot_saved.lock() = Some(saved);
        // With the start's guard: the listing may write the snapshot itself.
        self.reconcile(folders, guard);
        // Replaced even if nothing indexed changed, or every start would list these again.
        if *self.snapshot_saved.lock() == Some(saved) && !self.is_cancelled() {
            *self.stale_snapshot.lock() = Some(guard);
            self.schedule_snapshot();
        }
        if let Some(store) = &self.store {
            store.release_db();
        }
    }

    fn load_recent(&self, store: &Store, root: &Path) {
        let recent: Vec<PathBuf> = store.load_recent().into_iter().map(|rel| root.join(rel)).collect();
        let mut r = self.recent.lock();
        for p in recent {
            if !r.contains(&p) {
                r.push(p);
            }
        }
        r.truncate(MAX_RECENT);
    }

    fn load_persisted(&self, found: &[Found]) {
        let Some(store) = &self.store else { return };
        let root = self.filter().root().to_owned();
        let seen: HashSet<&Path> = found.iter().map(|f| f.path.as_path()).collect();
        let started = Instant::now();
        match store.load_snapshot() {
            Some(snapshot) => {
                let entries: Vec<(NewFile, Vec<StoredSymbol>)> = INDEX_POOL.install(|| {
                    (0..snapshot.len())
                        .into_par_iter()
                        .filter_map(|i| {
                            let rel = snapshot.rel(i);
                            if !safe_rel(rel) {
                                return None;
                            }
                            let path = root.join(rel);
                            seen.contains(path.as_path()).then(|| snapshot.entry(i, &root))
                        })
                        .collect()
                });
                let mut built = IndexData::default();
                let symbols = entries.iter().map(|(_, symbols)| symbols.len()).sum();
                built.reserve(entries.len(), symbols, 0);
                for (e, symbols) in entries {
                    built.insert(e, symbols);
                }
                let (file_count, symbol_count) = (built.file_count, built.symbol_count);
                self.replace_data(built);
                tracing::info!(
                    "index snapshot: hydrated {} files, {} symbols in {:?}",
                    file_count,
                    symbol_count,
                    started.elapsed()
                );
                #[cfg(test)]
                eprintln!("index snapshot: hydrated {} files in {:?}", file_count, started.elapsed());
            }
            None => match store.load() {
                Ok(records) => {
                    // Fallback for an index that changed since the snapshot: redb
                    // records are decoded one file at a time and filtered by the walk.
                    let entries: Vec<(NewFile, Vec<StoredSymbol>)> = INDEX_POOL.install(|| {
                        records
                            .into_par_iter()
                            .filter(|(rel, _)| {
                                safe_rel(rel) && {
                                    let path = root.join(rel);
                                    seen.contains(path.as_path())
                                }
                            })
                            .map(|(rel, rec)| NewFile::new(root.join(&rel), rel, rec))
                            .collect()
                    });
                    let mut built = IndexData::default();
                    let symbols = entries.iter().map(|(_, symbols)| symbols.len()).sum();
                    built.reserve(entries.len(), symbols, 0);
                    for (e, symbols) in entries {
                        built.insert(e, symbols);
                    }
                    let (file_count, symbol_count) = (built.file_count, built.symbol_count);
                    self.replace_data(built);
                    tracing::info!(
                        "index cache: hydrated {} files, {} symbols in {:?}",
                        file_count,
                        symbol_count,
                        started.elapsed()
                    );
                }
                Err(e) => tracing::warn!("index cache load failed: {e}"),
            },
        }
        self.load_recent(store, &root);
    }

    /// A cancelled scan (project closed) still ends its progress task and the indexing state.
    fn end_scan(&self, task: Option<TaskId>) {
        let Some(task) = task else { return };
        self.checkpoint(true);
        self.indexing.store(false, Ordering::SeqCst);
        self.sink.emit(IdeEvent::Task {
            id: task,
            title: "Indexing".into(),
            message: None,
            fraction: None,
            done: true,
            cancellable: false,
        });
        self.emit_state();
    }

    fn walk_roots(&self, dirs: Option<&[PathBuf]>) -> Vec<Found> {
        let filter = self.filter();
        let roots: Vec<&Path> = match dirs {
            Some(dirs) => dirs.iter().map(PathBuf::as_path).collect(),
            None => filter.roots().collect(),
        };
        let mut found = Vec::new();
        for root in roots {
            found.extend(filter.walk(root, &self.cancelled));
        }
        found
    }

    /// Acquires `self.data` for writing, runs `f`, and hands off fairly to any waiting readers.
    fn write_fair<R>(&self, f: impl FnOnce(&mut IndexData) -> R) -> R {
        let mut d = self.data.write();
        let out = f(&mut d);
        RwLockWriteGuard::unlock_fair(d);
        out
    }

    /// Swaps in a pre-built `IndexData` under a brief write lock and frees the previous one outside it.
    fn replace_data(&self, built: IndexData) {
        let old = self.write_fair(|d| std::mem::replace(d, built));
        drop(old);
    }

    /// Builds a compacted symbol table under a read lock and swaps it in under a brief
    /// write lock if no mutation intervened, dropping the old table outside the lock.
    /// Returns whether a compaction occurred.
    fn compact_syms_off_lock(&self, threshold: bool, shrink: bool) -> bool {
        for _ in 0..3 {
            let built = {
                let d = self.data.read();
                d.syms_need_compact(threshold).then(|| d.build_compacted_syms(shrink))
            };
            let Some((expected_gen, compacted)) = built else { return false };
            let mut slot = Some(compacted);
            let old = self.write_fair(|d| d.install_compacted_syms(expected_gen, &mut slot));
            drop(slot);
            if let Some(old) = old {
                drop(old);
                return true;
            }
        }
        // Fallback if a concurrent writer kept invalidating the read-built copy.
        self.write_fair(|d| {
            if !d.syms_need_compact(threshold) {
                return false;
            }
            d.compact_syms_if_dead();
            if shrink {
                d.shrink_syms();
            }
            true
        })
    }

    /// Runs deferred arena compaction after a bulk insert/remove batch, building compacted
    /// symbol tables under a read lock instead of stalling queries inside a write slice.
    fn compact_if_needed(&self) {
        self.compact_syms_off_lock(true, false);
        if self.data.read().text_arenas_need_compact() {
            self.write_fair(IndexData::compact_text_arenas_if_needed);
        }
    }

    /// Inserts entries in small fair-handed write slices bounded by both file and symbol counts.
    fn insert_chunked(&self, inserts: Vec<(NewFile, Vec<StoredSymbol>)>) {
        let mut iter = inserts.into_iter().peekable();
        while iter.peek().is_some() {
            self.write_fair(|d| {
                let mut files = 0usize;
                let mut symbols = 0usize;
                for (e, syms) in iter.by_ref() {
                    symbols += syms.len();
                    files += 1;
                    d.insert_without_compact(e, syms);
                    if files >= WRITE_SLICE_FILES || symbols >= WRITE_SLICE_SYMBOLS {
                        break;
                    }
                }
            });
        }
        self.compact_if_needed();
    }

    /// Removes `paths` in small fair-handed write slices.
    fn remove_paths_chunked(&self, paths: &[PathBuf]) {
        for chunk in paths.chunks(WRITE_SLICE_FILES) {
            self.write_fair(|d| {
                for path in chunk {
                    d.remove_without_compact(path);
                }
            });
        }
        self.compact_if_needed();
    }

    /// Removes owned `paths` in small fair-handed write slices and returns those that were indexed.
    fn remove_owned_paths_chunked(&self, paths: Vec<PathBuf>) -> Vec<PathBuf> {
        let mut removed = Vec::with_capacity(paths.len());
        let mut iter = paths.into_iter().peekable();
        while iter.peek().is_some() {
            self.write_fair(|d| {
                for path in iter.by_ref().take(WRITE_SLICE_FILES) {
                    if d.remove_without_compact(&path).is_some() {
                        removed.push(path);
                    }
                }
            });
        }
        if !removed.is_empty() {
            self.compact_if_needed();
        }
        removed
    }

    /// Collects files under `dirs` under a read lock, then removes them in bounded write slices.
    pub(crate) fn remove_trees(&self, dirs: &HashSet<PathBuf>) -> Vec<PathBuf> {
        let doomed = self.data.read().paths_in_trees(dirs);
        self.remove_owned_paths_chunked(doomed)
    }

    /// Collects stale files below `dirs` under a read lock, then removes them in bounded write slices.
    fn remove_stale_below(&self, dirs: &HashMap<&Path, u32>, stale: impl Fn(&Path, &Path) -> bool) -> Vec<PathBuf> {
        let doomed = self.data.read().stale_paths_below(dirs, stale);
        self.remove_owned_paths_chunked(doomed)
    }

    /// Releases spare capacity in independent steps, handing off fairly to waiting readers between them.
    pub(crate) fn shrink_data(&self) {
        self.write_fair(IndexData::shrink_file_slots);
        self.write_fair(IndexData::shrink_hot_files);
        self.write_fair(IndexData::shrink_dirs);
        if !self.compact_syms_off_lock(false, true) {
            self.write_fair(IndexData::shrink_syms);
        }
        self.write_fair(IndexData::shrink_by_path);
        self.write_fair(IndexData::shrink_by_name);
    }

    fn full_scan(&self, found: Option<Vec<Found>>, guard: SystemTime) {
        self.scan(None, &[], found, guard);
        self.shrink_data();
        if let Some(store) = &self.store {
            store.release_db();
        }
        // Parsing every file churns through far more memory than the index keeps.
        ide_core::memory::release_free_pages();
    }

    /// Shows "Indexing" (the status flag and a background task) for a scan.
    fn start_scan(&self) -> TaskId {
        self.indexing.store(true, Ordering::SeqCst);
        self.emit_state();
        let task = TaskId::next();
        self.queue.lock().scan = Some(task);
        self.sink.emit(IdeEvent::Task {
            id: task,
            title: "Indexing".into(),
            message: Some("Scanning files…".into()),
            fraction: None,
            done: false,
            cancellable: false,
        });
        task
    }

    /// A full scan shows "Indexing" from the start. A subtree scan (folders the watcher reported,
    /// reconciled after each burst of changes) shows it only once it has
    /// [`QUIET_SCAN_FILES`] or more files to parse: a program writing its log inside the project
    /// would otherwise keep "Indexing" in the status bar for as long as it runs.
    ///
    /// Indexed files the walk didn't see are dropped when they are below one of `dirs` (all of
    /// them for a full scan) or directly in one of `shallow`.
    fn scan(
        &self,
        dirs: Option<&[PathBuf]>,
        shallow: &[PathBuf],
        prewalked: Option<Vec<Found>>,
        guard: SystemTime,
    ) -> Option<ScanCounts> {
        let started = Instant::now();
        let mut task = dirs.is_none().then(|| self.start_scan());
        self.checkpoint(false);

        let filter = self.filter();
        let walk_started = Instant::now();
        let was_prewalked = prewalked.is_some();
        let found = prewalked.unwrap_or_else(|| self.walk_roots(dirs));
        let walk = walk_started.elapsed();
        if self.is_cancelled() {
            self.end_scan(task);
            return None;
        }
        let classify_started = Instant::now();
        let seen: HashSet<&Path> = found.iter().map(|f| f.path.as_path()).collect();
        let stale_roots = ScanStaleRoots::new(dirs, shallow);
        // Walking a folder leaves out the content roots nested below it: their files are not gone.
        let nested: Vec<&Path> = dirs
            .into_iter()
            .flatten()
            .flat_map(|dir| filter.roots_below(dir).map(|(_, root)| root))
            .filter(|root| root.is_dir())
            .collect();
        let left_out = |p: &Path| {
            nested.iter().any(|root| p.starts_with(root))
                && !dirs.into_iter().flatten().any(|dir| p.starts_with(dir) && filter.root_of(dir) == filter.root_of(p))
        };
        let (todo, stale) = {
            let d = self.data.read();
            let todo: Vec<(&Found, Option<ContentHash>)> =
                found.iter().filter_map(|f| prev_hash_if_stale(&d, f).map(|h| (f, h))).collect();
            let stale: Vec<PathBuf> = d
                .paths()
                .filter(|p| stale_roots.contains(p))
                .filter(|p| !seen.contains(p) && !left_out(p))
                .map(Path::to_path_buf)
                .collect();
            (todo, stale)
        };
        let classify = classify_started.elapsed();
        if !stale.is_empty() {
            self.remove_paths_chunked(&stale);
        }
        let index_changed = !stale.is_empty() || !todo.is_empty();
        let stale: Vec<String> = stale.iter().filter_map(|p| filter.store_key(p)).collect();
        if !stale.is_empty() {
            self.persist(&[], &stale, false);
        }

        let total = todo.len();
        if task.is_none() && total >= QUIET_SCAN_FILES {
            task = Some(self.start_scan());
        }
        let update_started = Instant::now();
        let mut laps = ChunkLaps::default();
        {
            let filter = self.filter();
            let mut done = 0usize;
            let mut last_progress = Instant::now();
            let pass_started = Instant::now();
            let mut todo = todo;
            while !todo.is_empty() && !self.is_cancelled() {
                self.checkpoint(false);
                // Stream a pass without per-chunk joins. On pause, let other projects keep
                // using the pool: defer unstarted files and drain just the bounded in-flight
                // records before parking the consumer.
                let (tx, rx) = std::sync::mpsc::sync_channel::<ParsedFile>(2 * SCAN_BATCH);
                let pending = Mutex::new(Vec::new());
                let mut batch: Vec<ParsedFile> = Vec::with_capacity(SCAN_BATCH);
                std::thread::scope(|scope| {
                    let pending = &pending;
                    let filter = &filter;
                    let todo = &todo;
                    scope.spawn(move || {
                        INDEX_POOL.install(|| {
                            todo.par_iter().for_each(|&(f, prev_hash)| {
                                if self.is_cancelled() {
                                    return;
                                }
                                if self.paused.load(Ordering::Acquire) {
                                    pending.lock().push((f, prev_hash));
                                    return;
                                }
                                let Some(out) = self.parse_found(f, prev_hash, filter) else { return };
                                let _ = tx.send(out);
                            });
                        });
                    });
                    for out in rx {
                        if self.is_cancelled() {
                            break;
                        }
                        batch.push(out);
                        if batch.len() < SCAN_BATCH || self.paused.load(Ordering::Acquire) {
                            continue;
                        }
                        done += batch.len();
                        laps.add(self.publish(batch.drain(..)));
                        if let Some(task) = task
                            && last_progress.elapsed() >= PROGRESS_EVERY
                        {
                            last_progress = Instant::now();
                            self.sink.emit(IdeEvent::Task {
                                id: task,
                                title: "Indexing".into(),
                                message: Some(format!("{done} / {total} files")),
                                fraction: Some(done as f32 / total.max(1) as f32),
                                done: false,
                                cancellable: false,
                            });
                        }
                    }
                });
                self.checkpoint(false);
                if !batch.is_empty() && !self.is_cancelled() {
                    done += batch.len();
                    laps.add(self.publish(batch.drain(..)));
                }
                todo = pending.into_inner();
            }
            laps.extract = pass_started.elapsed();
        }
        if self.is_cancelled() {
            self.end_scan(task);
            return None;
        }
        let durable_started = Instant::now();
        if index_changed {
            self.persist(&[], &[], true);
        }
        let durable = durable_started.elapsed();
        let update_elapsed = update_started.elapsed();
        let snapshot_started = Instant::now();
        let mut deferred_snapshot = false;
        if let Some(store) = &self.store {
            let recent: Vec<String> = self.recent.lock().iter().filter_map(|p| filter.recent_key(p)).collect();
            // process() may already have applied the change and marked the snapshot;
            // a follow-up reconcile scan can have scheduled=0 and still need to write it.
            // Respect the refresh backoff for both full and subtree scans so rapid
            // rescans don't rewrite a multi-second snapshot back-to-back.
            if index_changed
                || !store.snapshot_exists()
                || store.snapshot_outdated()
                || self.stale_snapshot.lock().is_some()
            {
                if self.snapshot_may_refresh() {
                    self.write_snapshot(store, &filter, guard);
                } else {
                    deferred_snapshot = true;
                }
            }
            if let Err(e) = store.save_recent_file(&recent) {
                tracing::warn!("index recent snapshot: {e}");
            }
        }
        let snapshot_elapsed = snapshot_started.elapsed();
        *self.snapshot_due.lock() = None;
        if deferred_snapshot {
            self.schedule_snapshot();
        }
        if let Some(task) = task {
            self.checkpoint(true);
            self.indexing.store(false, Ordering::SeqCst);
            self.sink.emit(IdeEvent::Task {
                id: task,
                title: "Indexing".into(),
                message: None,
                fraction: Some(1.0),
                done: true,
                cancellable: false,
            });
        }
        // The counts may have changed either way.
        self.emit_state();
        if self.is_cancelled() {
            return None;
        }
        laps.outcomes.not_processed += total - laps.outcomes.total();
        let counts = ScanCounts {
            discovered: found.len(),
            metadata_reused: found.len() - total,
            scheduled: total,
            outcomes: laps.outcomes,
        };
        let outcomes = &counts.outcomes;
        let d = self.data.read();
        tracing::info!(
            scope = if dirs.is_some() { "subtree" } else { "full" },
            files = d.file_count,
            symbols = d.symbol_count,
            discovered = counts.discovered,
            metadata_reused = counts.metadata_reused,
            scheduled = counts.scheduled,
            hash_reused = outcomes.hash_reused,
            symbol_extractions = outcomes.symbol_extractions,
            ignored = outcomes.ignored,
            oversized = outcomes.oversized,
            binary = outcomes.binary,
            unsupported = outcomes.unsupported,
            read_failed = outcomes.read_failed,
            not_processed = outcomes.not_processed,
            prewalked = was_prewalked,
            walk_ms = walk.as_millis() as u64,
            classify_ms = classify.as_millis() as u64,
            // Pipeline and update wall times overlap insert/persist; do not sum these fields.
            extract_pipeline_ms = laps.extract.as_millis() as u64,
            insert_ms = laps.insert.as_millis() as u64,
            persist_ms = laps.persist.as_millis() as u64,
            durable_ms = durable.as_millis() as u64,
            update_ms = update_elapsed.as_millis() as u64,
            snapshot_write_ms = snapshot_elapsed.as_millis() as u64,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "index scan completed"
        );
        Some(counts)
    }

    /// Extracts records in parallel, then publishes them to memory and disk.
    fn index_files(&self, files: &[(Found, Option<ContentHash>)]) -> ChunkLaps {
        let mut laps = ChunkLaps::default();
        let filter = self.filter();
        let started = Instant::now();
        let extracted: Vec<ParsedFile> = INDEX_POOL.install(|| {
            files.par_iter().filter_map(|(f, prev_hash)| self.parse_found(f, *prev_hash, &filter)).collect()
        });
        laps.extract = started.elapsed();
        laps.outcomes.not_processed = files.len() - extracted.len();
        if extracted.is_empty() {
            return laps;
        }
        laps.add(self.publish(extracted.into_iter()));
        laps
    }

    /// Reads and parses one file on `INDEX_POOL` without locking `self.data`,
    /// serializing new records for the cache alongside the parse. `None` when
    /// the file is outside the scope or the scan was cancelled.
    fn parse_found(
        &self,
        f: &Found,
        prev_hash: Option<ContentHash>,
        filter: &std::sync::Arc<PathFilter>,
    ) -> Option<ParsedFile> {
        if self.is_cancelled() {
            return None;
        }
        let (rel, stored) = filter.relative(&f.path)?;
        let key = stored.then(|| rel.to_string());
        let outcome = match self.extract(f, prev_hash) {
            Extracted::Unchanged => ParsedOutcome::Unchanged { mtime: f.mtime, size: f.size, ignored: f.ignored },
            Extracted::New(rec, extraction) => {
                let bytes = key.as_ref().and_then(|_| postcard::to_allocvec(&rec).ok());
                ParsedOutcome::New { rec, bytes, extraction }
            }
        };
        Some(ParsedFile { rel: rel.into_owned(), key, outcome, path: f.path.clone() })
    }

    /// Inserts a parsed batch into the in-memory index and persists the records.
    fn publish(&self, batch: impl Iterator<Item = ParsedFile>) -> ChunkLaps {
        let mut laps = ChunkLaps::default();
        let started = Instant::now();
        let mut inserts: Vec<(NewFile, Vec<StoredSymbol>)> = Vec::new();
        let mut refreshes: Vec<MetadataRefresh> = Vec::new();
        let mut puts: Vec<(String, Vec<u8>)> = Vec::new();
        for out in batch {
            let ParsedFile { rel, key, outcome, path } = out;
            match outcome {
                ParsedOutcome::New { rec, bytes, extraction } => {
                    laps.outcomes.record(extraction);
                    if let (Some(key), Some(bytes)) = (key, bytes) {
                        puts.push((key, bytes));
                    }
                    inserts.push(NewFile::new(path, rel, rec));
                }
                ParsedOutcome::Unchanged { mtime, size, ignored } => {
                    refreshes.push(MetadataRefresh { path, key, mtime, size, ignored });
                }
            }
        }
        self.insert_chunked(inserts);
        let mut refreshed_keys: Vec<(PathBuf, String)> = Vec::new();
        let mut refresh_iter = refreshes.into_iter().peekable();
        while refresh_iter.peek().is_some() {
            self.write_fair(|d| {
                for r in refresh_iter.by_ref().take(WRITE_SLICE_FILES) {
                    if d.refresh_metadata_in_place(&r.path, r.mtime, r.size, r.ignored) {
                        laps.outcomes.record(Extraction::HashReused);
                        if let Some(key) = r.key {
                            refreshed_keys.push((r.path, key));
                        }
                    } else {
                        laps.outcomes.not_processed += 1;
                    }
                }
            });
        }
        // Rebuilding persisted FileRecords only reads `self.data`, so keep it off the write lock.
        let mut key_iter = refreshed_keys.into_iter().peekable();
        while key_iter.peek().is_some() {
            let records: Vec<(String, FileRecord)> = {
                let d = self.data.read();
                key_iter
                    .by_ref()
                    .take(WRITE_SLICE_FILES)
                    .filter_map(|(path, key)| Some((key, d.record(d.slot(&path)?))))
                    .collect()
            };
            for (key, rec) in records {
                if let Ok(bytes) = postcard::to_allocvec(&rec) {
                    puts.push((key, bytes));
                }
            }
        }
        laps.insert = started.elapsed();
        let started = Instant::now();
        self.persist_raw(&puts, &[], false);
        laps.persist = started.elapsed();
        laps
    }

    fn schedule_snapshot(&self) {
        if self.store.is_none() {
            return;
        }
        let mut due = self.snapshot_due.lock();
        if due.is_none() {
            let soonest = self.snapshot_saved.lock().map(|(saved, gap)| saved + gap);
            *due = Some((Instant::now() + SNAPSHOT_DELAY).max(soonest.unwrap_or(Instant::now())));
        }
    }

    /// Whether the gap after the last snapshot write has passed.
    fn snapshot_may_refresh(&self) -> bool {
        self.snapshot_saved.lock().is_none_or(|(saved, gap)| saved.elapsed() >= gap)
    }

    fn write_snapshot(&self, store: &Store, filter: &PathFilter, guard: SystemTime) {
        // The first write after such a start keeps its guard, also when an index write has marked
        // the snapshot since: a change no watcher event reported is not blessed into the new one.
        let guard = self.stale_snapshot.lock().take().map_or(guard, |start| start.min(guard));
        let d = self.data.read();
        let started = Instant::now();
        let outcome = store.save_snapshot(&d, filter, guard);
        let cost = started.elapsed();
        match outcome {
            Ok(stale) => tracing::info!("index snapshot: written in {cost:?}, {stale} stale folders"),
            Err(e) => tracing::warn!("index snapshot: {e}"),
        }
        *self.snapshot_saved.lock() = Some((Instant::now(), snapshot_gap(cost)));
        if store.release_db() {
            ide_core::memory::release_free_pages_soon();
        }
    }

    /// Reconciles the folders the watcher reported since the last snapshot, then refreshes it.
    /// A folder the index has subfolders of is listed one level deep: its own files, plus any
    /// subfolder that appeared (walked whole) or is gone (its files dropped). Walking it whole
    /// would re-read the entire project after every change to a file at its root. A folder without
    /// known subfolders is walked whole, unless listing its few files gives the same.
    ///
    /// `guard` is taken before any folder is listed: one changing after it is not recorded as
    /// seen by a snapshot write made here.
    fn reconcile(&self, dirs: &[PathBuf], guard: SystemTime) {
        let filter = self.filter();
        // For each reported folder: its subfolders with indexed files, and how many indexed files
        // are directly in it.
        let mut known: Vec<(HashSet<PathBuf>, usize)> = vec![Default::default(); dirs.len()];
        {
            let d = self.data.read();
            // Match each path against the reported folders on its ancestor chain: a watcher
            // burst reporting many folders no longer multiplies against every indexed path.
            let reported: HashMap<&Path, usize> = dirs.iter().enumerate().map(|(i, d)| (d.as_path(), i)).collect();
            let shortest = shortest_len(dirs);
            for path in d.paths() {
                for (depth, ancestor) in ancestors_within(path, shortest).skip(1).enumerate() {
                    let Some(&at) = reported.get(ancestor) else { continue };
                    if depth == 0 {
                        known[at].1 += 1;
                    } else if let Ok(rest) = path.strip_prefix(ancestor)
                        && let Some(first) = rest.components().next()
                    {
                        known[at].0.insert(dirs[at].join(first));
                    }
                }
            }
        }
        // Listed on several threads: one after another, a few hundred folders take longer than
        // walking the whole project does.
        let listings: Vec<Listing> = INDEX_POOL.install(|| {
            dirs.par_iter()
                .zip(&known)
                .map(|(dir, (indexed, files))| self.list_reported(&filter, dir, indexed, *files))
                .collect()
        });
        if self.is_cancelled() {
            return;
        }
        let mut found = Vec::new();
        let mut trees = Vec::new();
        let mut shallow = Vec::new();
        for listing in listings {
            found.extend(listing.found);
            trees.extend(listing.trees);
            shallow.extend(listing.shallow);
        }
        // Reported folders may nest; parse each file once.
        let mut unique = HashSet::new();
        found.retain(|f| unique.insert(f.path.clone()));
        self.scan(Some(&trees), &shallow, Some(found), guard);
    }

    /// [`Self::reconcile`]'s listing of one folder, of which the index has `files` files directly
    /// and the subfolders `indexed`.
    fn list_reported(&self, filter: &PathFilter, dir: &Path, indexed: &HashSet<PathBuf>, files: usize) -> Listing {
        let mut listing = Listing::default();
        if self.is_cancelled() {
            return listing;
        }
        // A branch switch touches thousands of folders with a few files each. One replaced by a
        // file is left to the walker, which finds that file.
        let few = files < BUSY_DIR && dir.is_dir();
        if indexed.is_empty() {
            // Whether it has subfolders is checked up to the first one: it may have thousands.
            let listed = (few && files > 0).then(|| filter.list_files([dir], |_| true)).filter(|_| {
                !std::fs::read_dir(dir)
                    .is_ok_and(|entries| entries.flatten().any(|e| e.file_type().is_ok_and(|t| t.is_dir())))
            });
            listing.found = listed.unwrap_or_else(|| filter.walk(dir, &self.cancelled));
            listing.trees.push(dir.to_owned());
            return listing;
        }
        listing.found = if few { filter.list_files([dir], |_| true) } else { filter.list_dir(dir) };
        listing.shallow = Some(dir.to_owned());
        for sub in filter.child_dirs(dir) {
            if !indexed.contains(&sub) {
                listing.found.extend(filter.walk(&sub, &self.cancelled));
                listing.trees.push(sub);
            }
        }
        // Gone from disk; a subfolder only hidden from the listing (an extra content root
        // or a newly excluded folder) is handled by its own root or the rule-change rescan.
        listing.trees.extend(indexed.iter().filter(|sub| std::fs::symlink_metadata(sub).is_err()).cloned());
        listing
    }

    fn save_snapshot_now(&self) {
        let dirs: Vec<PathBuf> = self.pending_dirs.lock().drain().collect();
        if !dirs.is_empty() {
            // Reconcile the directories touched since the last scan before
            // recording their mtimes; otherwise a missed watcher event could be
            // blessed into the manifest.
            self.reconcile(&dirs, SystemTime::now());
            return;
        }
        if let Some(store) = &self.store {
            self.write_snapshot(store, &self.filter(), SystemTime::now());
        }
        *self.snapshot_due.lock() = None;
    }

    fn persist(&self, puts: &[(String, FileRecord)], deletes: &[String], durable: bool) {
        if let Some(store) = &self.store
            && let Err(e) = store.apply(puts, deletes, durable)
        {
            tracing::warn!("index cache write failed: {e}");
        }
    }

    /// [`Self::persist`] for records already serialized by the parse pool.
    fn persist_raw(&self, puts: &[(String, Vec<u8>)], deletes: &[String], durable: bool) {
        if let Some(store) = &self.store
            && let Err(e) = store.apply_raw(puts, deletes, durable)
        {
            tracing::warn!("index cache write failed: {e}");
        }
    }

    fn extract(&self, f: &Found, prev_hash: Option<[u8; 32]>) -> Extracted {
        let mut rec = FileRecord { mtime: f.mtime, size: f.size, ignored: f.ignored, ..Default::default() };
        if f.ignored {
            return Extracted::New(rec, Extraction::Ignored);
        }
        if f.size > MAX_SYMBOL_FILE {
            return Extracted::New(rec, Extraction::Oversized);
        }
        // Sniff the head first: a binary file is classified from its first
        // `BINARY_SNIFF` bytes alone, so it is never read whole or hashed.
        // The language comes from the same bytes, so files whose language has no
        // symbols are never read whole or hashed either.
        let mut bytes = Vec::with_capacity(f.size as usize);
        let mut file = match std::fs::File::open(&f.path) {
            Ok(file) => file,
            Err(e) => {
                tracing::debug!("index: cannot read {}: {e}", f.path.display());
                return Extracted::New(rec, Extraction::ReadFailed);
            }
        };
        if let Err(e) = (&mut file).take(BINARY_SNIFF as u64).read_to_end(&mut bytes) {
            tracing::debug!("index: cannot read {}: {e}", f.path.display());
            return Extracted::New(rec, Extraction::ReadFailed);
        }
        if bytes.contains(&0) {
            self.parsed.fetch_add(1, Ordering::Relaxed);
            return Extracted::New(rec, Extraction::Binary);
        }
        // `BINARY_SNIFF` lies well past `first_line`'s 256-byte cap, so a character
        // cut at the head's end cannot change the detected first line.
        let lang = {
            let head = String::from_utf8_lossy(&bytes);
            self.languages.detect(&f.path, Some(first_line(&head)))
        };
        if !self.syntax.has_symbols(&lang) {
            // Like binary and ignored records, keep the default zero hash: no
            // symbols were stored to look up by content.
            self.parsed.fetch_add(1, Ordering::Relaxed);
            return Extracted::New(rec, Extraction::Unsupported);
        }
        if let Err(e) = file.read_to_end(&mut bytes) {
            tracing::debug!("index: cannot read {}: {e}", f.path.display());
            return Extracted::New(rec, Extraction::ReadFailed);
        }
        rec.hash = *blake3::hash(&bytes).as_bytes();
        if prev_hash == Some(rec.hash) {
            return Extracted::Unchanged;
        }
        self.parsed.fetch_add(1, Ordering::Relaxed);
        let text = String::from_utf8_lossy(&bytes);
        rec.symbols = self
            .syntax
            .tags(&lang, &text)
            .into_iter()
            .map(|t| StoredSymbol {
                name: t.name,
                kind: t.kind,
                container: t.container,
                range: t.range,
                definition: t.definition,
                bases: t.bases,
            })
            .collect();
        Extracted::New(rec, Extraction::Symbols)
    }

    fn prune_excluded(&self, filter: &PathFilter) {
        self.pending_dirs.lock().retain(|d| !filter.is_excluded(d));
        let excluded: Vec<PathBuf> = {
            let d = self.data.read();
            d.paths().filter(|p| filter.is_excluded(p)).map(Path::to_path_buf).collect()
        };
        if !excluded.is_empty() {
            self.remove_paths_chunked(&excluded);
            let deletes: Vec<String> = excluded.iter().filter_map(|p| filter.store_key(p)).collect();
            if !deletes.is_empty() {
                self.persist(&[], &deletes, true);
            }
            self.emit_state();
        }
        self.schedule_snapshot();
    }

    /// The walked folders that were replaced (renamed away and created again, or another folder
    /// moved into place), which the watcher reports as a change to the folder alone. `known`
    /// counts, per walked folder, the files its walk found that are indexed; a folder whose walk
    /// read every entry yet found fewer than the index has below it (less the content roots
    /// nested in it, walked with their own root) has stale entries. Where the count can't be
    /// trusted to cover this folder alone, the entries are kept.
    fn replaced_folders<'a>(
        &self,
        filter: &PathFilter,
        walked: &'a [(PathBuf, std::ops::Range<usize>, bool)],
        known: &[u32],
    ) -> HashMap<&'a Path, u32> {
        let d = self.data.read();
        // Files indexed below a display path, when they are this folder's; `None` when not.
        let below = |rel: &str, abs: &Path| match d.dirs.get(format!("{rel}/").as_str()) {
            Some((path, count, _)) => (path == abs).then_some(*count),
            None => Some(0),
        };
        let mut replaced = HashMap::new();
        for ((dir, _, complete), &known) in walked.iter().zip(known) {
            let Some(rel) = filter.rel(dir).filter(|_| *complete) else { continue };
            let Some(all) = below(&rel, dir).filter(|&all| known < all) else { continue };
            if filter.display_shared(dir, &rel) {
                continue;
            }
            let nested: Option<u32> = filter.roots_below(dir).map(|(name, path)| below(name, path)).sum();
            let Some(nested) = nested else { continue };
            let missing = all.saturating_sub(nested).saturating_sub(known);
            if missing > 0 && self.miscounted.lock().get(dir.as_path()) != Some(&missing) {
                replaced.insert(dir.as_path(), missing);
            }
        }
        replaced
    }

    fn process(&self, jobs: Vec<Job>) {
        let mut changed: Vec<PathBuf> = Vec::new();
        let mut removed: Vec<PathBuf> = Vec::new();
        let mut save_recent = false;
        let mut rescan = false;
        let mut prune_excluded = false;
        let mut rule_dirs = Vec::new();
        let mut reparse: Vec<std::sync::Arc<LanguageRegistry>> = Vec::new();
        for job in jobs {
            match job {
                Job::Changed(p) => changed.extend(p),
                Job::Removed(p) => removed.extend(p),
                Job::SaveRecent => save_recent = true,
                Job::Rescan => rescan = true,
                Job::PruneExcluded => prune_excluded = true,
                Job::IgnoreRules(dirs) => rule_dirs.extend(dirs),
                Job::Reparse(before) => reparse.push(before),
            }
        }
        {
            let mut pending = self.pending_dirs.lock();
            for path in changed.iter().chain(removed.iter()) {
                let dir = if path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                    path.clone()
                } else {
                    path.parent().map_or_else(|| path.clone(), Path::to_owned)
                };
                pending.insert(dir);
            }
        }
        if !rule_dirs.is_empty() {
            // Reload ignore files outside the filter write lock; retry only if `set_scope`
            // concurrently swapped the filter while ignore files were being read from disk.
            loop {
                let current = self.filter();
                let reloaded = std::sync::Arc::new(current.reload());
                let mut filter = self.filter.write();
                if !std::sync::Arc::ptr_eq(&*filter, &current) {
                    RwLockWriteGuard::unlock_fair(filter);
                    continue;
                }
                // New ignore rules can change which folders are walked as roots of their own.
                rescan |= filter.reopened(&reloaded).is_none();
                *filter = reloaded;
                RwLockWriteGuard::unlock_fair(filter);
                break;
            }
            let filter = self.filter();
            rule_dirs.sort();
            rule_dirs.dedup();
            let mut roots: Vec<PathBuf> = Vec::new();
            for dir in rule_dirs {
                // A content root nested below another folder is walked on its own.
                if !roots.iter().any(|root| dir.starts_with(root) && filter.root_of(&dir) == filter.root_of(root)) {
                    roots.push(dir);
                }
            }
            if !rescan {
                self.scan(Some(&roots), &[], None, SystemTime::now());
                // That scan leaves out content roots nested below the folders: paths there stay queued.
                let covered = |p: &PathBuf| {
                    roots.iter().any(|root| {
                        p.starts_with(root) && !filter.roots_below(root).any(|(_, nested)| p.starts_with(nested))
                    })
                };
                changed.retain(|p| !covered(p));
                removed.retain(|p| !covered(p));
            }
        }
        if rescan {
            // The scan also picks up whatever `changed` / `removed` reported.
            self.full_scan(None, SystemTime::now());
            changed.clear();
            removed.clear();
        }
        let filter = self.filter();
        if prune_excluded && !rescan {
            self.prune_excluded(&filter);
        }
        let mut touched = false;

        // Removals first; a path removed then re-created shows up in `changed` too.
        let mut deletes = Vec::new();
        // Paths that are not indexed files: removed directories (or files that were never indexed).
        let mut gone_dirs = HashSet::new();
        let mut missing = Vec::new();
        for path in removed {
            if path.exists() {
                changed.push(path);
            } else {
                missing.push(path);
            }
        }
        let mut removed_any = false;
        let mut missing_iter = missing.into_iter().peekable();
        while missing_iter.peek().is_some() {
            self.write_fair(|d| {
                for path in missing_iter.by_ref().take(WRITE_SLICE_FILES) {
                    if d.remove_without_compact(&path).is_some() {
                        touched = true;
                        removed_any = true;
                        deletes.extend(filter.store_key(&path));
                    } else {
                        gone_dirs.insert(path);
                    }
                }
            });
        }
        if removed_any {
            self.compact_if_needed();
        }
        let mut files: Vec<Found> = Vec::new();
        let mut seen = HashSet::new();
        let mut by_dir: HashMap<PathBuf, HashSet<PathBuf>> = HashMap::new();
        // Each walked folder and the range of `files` its walk produced.
        let mut walked: Vec<(PathBuf, std::ops::Range<usize>, bool)> = Vec::new();
        for path in changed {
            // A file or symlink replacing a directory has no walk to reconcile. Check the
            // original path before canonicalization redirects a symlink to its target.
            if let Some(rel) = filter.rel(&path)
                && self.data.read().dirs.contains_key(format!("{rel}/").as_str())
                && path.symlink_metadata().is_ok_and(|m| !m.is_dir())
            {
                gone_dirs.insert(path.clone());
            }
            // A watcher path may have a symlink ancestor even when its spelling
            // is inside the root. Resolve it on the worker before reading it.
            let Ok(path) = dunce::canonicalize(&path) else { continue };
            if !filter.contains(&path) || !seen.insert(path.clone()) {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if filter.is_excluded(&path) {
                continue;
            }
            if meta.is_dir() {
                if self.data.read().slot(&path).is_some() && self.write_fair(|d| d.remove(&path).is_some()) {
                    touched = true;
                    deletes.extend(filter.store_key(&path));
                }
                let start = files.len();
                let (found, complete) = filter.walk_checked(&path, &self.cancelled);
                files.extend(found);
                walked.push((path, start..files.len(), complete));
            } else if meta.is_file()
                && let Some(dir) = path.parent()
            {
                by_dir.entry(dir.to_owned()).or_default().insert(path);
            }
        }
        if !gone_dirs.is_empty() {
            let gone = self.remove_trees(&gone_dirs);
            touched |= !gone.is_empty();
            deletes.extend(gone.iter().filter_map(|p| filter.store_key(p)));
        }
        if !deletes.is_empty() {
            self.persist(&[], &deletes, false);
        }

        // Listing the folder applies every ignore file (nested, global) to tell ignored files apart.
        let wanted = |path: &Path| path.parent().and_then(|dir| by_dir.get(dir)).is_some_and(|w| w.contains(path));
        // Folders with few changed files are read one after another; a folder
        // with many reads their metadata faster with a parallel walker of its own.
        let (busy, quiet): (Vec<&Path>, Vec<&Path>) =
            by_dir.keys().map(PathBuf::as_path).partition(|dir| by_dir[*dir].len() >= BUSY_DIR);
        for dir in busy {
            let named = &by_dir[dir];
            files.extend(filter.list_dir(dir).into_iter().filter(|f| named.contains(&f.path)));
        }
        files.extend(filter.list_files(quiet, wanted));
        let files: Vec<(Found, Option<ContentHash>)> = if walked.is_empty() {
            let d = self.data.read();
            files.into_iter().filter_map(|f| prev_hash_if_stale(&d, &f).map(|h| (f, h))).collect()
        } else {
            let d = self.data.read();
            let mut known = vec![0u32; walked.len()];
            let mut range = walked.iter().map(|(_, r, _)| r).enumerate().peekable();
            let prev: Vec<Option<Option<ContentHash>>> = files
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    while range.next_if(|(_, r)| r.end <= i).is_some() {}
                    let entry = d.get(&f.path);
                    if entry.is_some()
                        && let Some(&(w, r)) = range.peek()
                        && r.contains(&i)
                    {
                        known[w] += 1;
                    }
                    prev_hash_of(&d, &f.path, f)
                })
                .collect();
            drop(d);
            let replaced = self.replaced_folders(&filter, &walked, &known);
            if !replaced.is_empty() {
                // Anything this batch found stays, whichever walk or listing found it.
                let seen: HashSet<&Path> = files.iter().map(|f| f.path.as_path()).collect();
                let gone = self.remove_stale_below(&replaced, |path, dir| {
                    !seen.contains(path) && filter.root_of(path) == filter.root_of(dir)
                });
                let mut futile = replaced;
                for path in &gone {
                    for dir in path.ancestors().skip(1) {
                        futile.remove(dir);
                    }
                }
                self.miscounted.lock().extend(futile.into_iter().map(|(dir, n)| (dir.to_owned(), n)));
                if !gone.is_empty() {
                    touched = true;
                    let keys: Vec<String> = gone.iter().filter_map(|p| filter.store_key(p)).collect();
                    self.persist(&[], &keys, false);
                }
            }
            files.into_iter().zip(prev).filter_map(|(f, h)| h.map(|h| (f, h))).collect()
        };
        if !files.is_empty() {
            touched = true;
            for chunk in files.chunks(CHUNK) {
                if self.is_cancelled() {
                    return;
                }
                self.index_files(chunk);
            }
        }
        for before in reparse {
            let affected: Vec<(Found, Option<ContentHash>)> = {
                let d = self.data.read();
                d.paths()
                    .filter(|p| before.detect(p, None) != self.languages.detect(p, None))
                    .filter_map(|p| {
                        let slot = d.slot(p)?;
                        let e = d.files[slot as usize].as_ref()?;
                        Some((
                            Found { path: p.to_path_buf(), mtime: e.mtime, size: e.size, ignored: d.ignored_of(slot) },
                            None,
                        ))
                    })
                    .collect()
            };
            if !affected.is_empty() {
                touched = true;
                // The files read the same, so a warm start would keep their old symbols.
                if let Some(store) = &self.store {
                    store.remove_snapshot();
                }
                for chunk in affected.chunks(CHUNK) {
                    if self.is_cancelled() {
                        return;
                    }
                    self.index_files(chunk);
                }
            }
        }
        if save_recent && let Some(store) = &self.store {
            let rels: Vec<String> = self.recent.lock().iter().filter_map(|p| filter.recent_key(p)).collect();
            if let Err(e) = store.save_recent(&rels) {
                tracing::warn!("index cache: saving recent files failed: {e}");
            }
        }
        if touched {
            self.persist(&[], &[], true);
            self.emit_state();
            self.schedule_snapshot();
        }
    }
}

type ContentHash = [u8; 32];

/// Reported reconcile folders used to drop indexed paths the walk did not revisit.
struct ScanStaleRoots<'a> {
    full_scan: bool,
    single_tree: Option<&'a Path>,
    trees: HashSet<&'a Path>,
    shallow: HashSet<&'a Path>,
    /// [`shortest_len`] of `trees`.
    shortest: usize,
}

impl<'a> ScanStaleRoots<'a> {
    fn new(trees: Option<&'a [PathBuf]>, shallow: &'a [PathBuf]) -> Self {
        let shallow: HashSet<&Path> = shallow.iter().map(PathBuf::as_path).collect();
        let shortest = shortest_len(trees.unwrap_or_default());
        match trees {
            None => Self { full_scan: true, single_tree: None, trees: HashSet::new(), shallow, shortest },
            Some([]) => Self { full_scan: false, single_tree: None, trees: HashSet::new(), shallow, shortest },
            Some([one]) => {
                let single_tree = Some(one.as_path());
                Self { full_scan: false, single_tree, trees: HashSet::new(), shallow, shortest }
            }
            Some(many) => Self {
                full_scan: false,
                single_tree: None,
                trees: many.iter().map(PathBuf::as_path).collect(),
                shallow,
                shortest,
            },
        }
    }

    fn contains(&self, p: &Path) -> bool {
        if self.full_scan {
            return true;
        }
        if self.single_tree.is_some_and(|dir| p.starts_with(dir)) {
            return true;
        }
        if !self.trees.is_empty() && ancestors_within(p, self.shortest).any(|a| self.trees.contains(a)) {
            return true;
        }
        p.parent().is_some_and(|parent| self.shallow.contains(parent))
    }

    #[cfg(test)]
    fn contains_with_comparisons(&self, p: &Path) -> (bool, usize) {
        let mut comparisons = 0;
        if self.full_scan {
            return (true, comparisons);
        }
        if self.single_tree.is_some_and(|dir| {
            comparisons += 1;
            p.starts_with(dir)
        }) {
            return (true, comparisons);
        }
        if !self.trees.is_empty()
            && ancestors_within(p, self.shortest).any(|a| {
                comparisons += 1;
                self.trees.contains(a)
            })
        {
            return (true, comparisons);
        }
        let hit = p.parent().is_some_and(|parent| {
            comparisons += 1;
            self.shallow.contains(parent)
        });
        (hit, comparisons)
    }
}

/// `Some(prev_hash)` when `f` is missing or stale in `d` (`None` inner hash when
/// the file must be parsed fresh); `None` when `d` is already current for `f`.
fn prev_hash_if_stale(d: &IndexData, f: &Found) -> Option<Option<ContentHash>> {
    prev_hash_of(d, &f.path, f)
}

fn prev_hash_of(d: &IndexData, path: &Path, f: &Found) -> Option<Option<ContentHash>> {
    let Some(slot) = d.slot(path) else {
        return Some(None); // not indexed: parse fresh
    };
    let Some(e) = d.files[slot as usize].as_ref() else {
        return Some(None);
    };
    if e.stale_for(f, d.ignored_of(slot)) { Some((!d.ignored_of(slot)).then_some(e.hash)) } else { None }
}

/// The first line, capped at 256 bytes (for shebang / `<?xml` detection).
fn first_line(text: &str) -> &str {
    let line = text.lines().next().unwrap_or_default();
    let mut end = line.len().min(256);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

enum Extracted {
    /// Content hash matches the indexed version.
    Unchanged,
    New(FileRecord, Extraction),
}

/// Wall-time laps of one `index_files` chunk, accumulated by the scan.
#[derive(Default)]
struct ChunkLaps {
    extract: Duration,
    insert: Duration,
    persist: Duration,
    outcomes: ExtractionCounts,
}

impl ChunkLaps {
    fn add(&mut self, other: ChunkLaps) {
        self.extract += other.extract;
        self.insert += other.insert;
        self.persist += other.persist;
        self.outcomes.add(other.outcomes);
    }
}

struct MetadataRefresh {
    path: PathBuf,
    key: Option<String>,
    mtime: u64,
    size: u64,
    ignored: bool,
}

enum ParsedOutcome {
    Unchanged { mtime: u64, size: u64, ignored: bool },
    New { rec: FileRecord, bytes: Option<Vec<u8>>, extraction: Extraction },
}

/// One file parsed off the index thread: its outcome ready to publish, with new
/// records already serialized for the cache in parallel with the parse.
struct ParsedFile {
    rel: String,
    /// Cache key; `None` when outside the persisted root.
    key: Option<String>,
    outcome: ParsedOutcome,
    path: PathBuf,
}

/// Mutually exclusive outcomes for this batch, not all files in the index. "Symbols"
/// means tags() was called, even when no symbols were found.
#[derive(Clone, Copy)]
enum Extraction {
    HashReused,
    Symbols,
    Ignored,
    Oversized,
    Binary,
    Unsupported,
    ReadFailed,
}

#[derive(Default, Debug, PartialEq, Eq)]
struct ExtractionCounts {
    hash_reused: usize,
    symbol_extractions: usize,
    ignored: usize,
    oversized: usize,
    binary: usize,
    unsupported: usize,
    read_failed: usize,
    /// Cancellation, a changed root configuration, or a concurrently removed entry.
    not_processed: usize,
}

impl ExtractionCounts {
    fn total(&self) -> usize {
        self.hash_reused
            + self.symbol_extractions
            + self.ignored
            + self.oversized
            + self.binary
            + self.unsupported
            + self.read_failed
            + self.not_processed
    }

    fn record(&mut self, outcome: Extraction) {
        *match outcome {
            Extraction::HashReused => &mut self.hash_reused,
            Extraction::Symbols => &mut self.symbol_extractions,
            Extraction::Ignored => &mut self.ignored,
            Extraction::Oversized => &mut self.oversized,
            Extraction::Binary => &mut self.binary,
            Extraction::Unsupported => &mut self.unsupported,
            Extraction::ReadFailed => &mut self.read_failed,
        } += 1;
    }

    fn add(&mut self, other: Self) {
        self.hash_reused += other.hash_reused;
        self.symbol_extractions += other.symbol_extractions;
        self.ignored += other.ignored;
        self.oversized += other.oversized;
        self.binary += other.binary;
        self.unsupported += other.unsupported;
        self.read_failed += other.read_failed;
        self.not_processed += other.not_processed;
    }
}

struct ScanCounts {
    /// Files yielded by the filtered walker, not every file on disk.
    discovered: usize,
    /// Metadata matched an in-memory entry (possibly loaded from disk cache).
    metadata_reused: usize,
    scheduled: usize,
    outcomes: ExtractionCounts,
}

#[cfg(test)]
mod metric_tests;

#[cfg(test)]
mod tests {
    #[test]
    fn a_costly_snapshot_waits_longer_before_the_next() {
        use super::{SNAPSHOT_EVERY_MAX, gap_after};
        use std::time::Duration;
        let every = Duration::from_secs(10);
        assert_eq!(gap_after(Duration::from_millis(120), every), every);
        assert_eq!(gap_after(Duration::from_secs(4), every), Duration::from_secs(120));
        assert_eq!(gap_after(Duration::from_secs(11), every), SNAPSHOT_EVERY_MAX);
    }

    use crate::data::safe_rel;

    #[test]
    fn cache_keys_stay_below_the_root() {
        assert!(safe_rel("src/main.rs"));
        assert!(safe_rel("a/b/c.rs"));
        for bad in ["", "/etc/passwd", "../out.rs", "a/../../b.rs", "./a.rs"] {
            assert!(!safe_rel(bad), "{bad:?}");
        }
    }
}
