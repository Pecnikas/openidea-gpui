//! The user's review of what the agents changed.

mod baseline;
mod checkouts;
mod compat;
mod files;
mod format;
mod keep;
mod manager;
mod restored;
mod state;
mod store;
#[cfg(test)]
mod tests;
mod tracking;

use crate::manager::shared::Shared;
use crate::model::{AgentTask, Isolation};
use crate::task::{Task, config};
use crate::worktree;
use checkouts::Checkouts;
use ide_core::IpcPath;
use ide_vcs::{CheckoutRecord, LineHunk, Repo, diff_hunks};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Weak};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq)]
enum Author {
    Agent,
    Other,
}

fn advance(base: Option<&str>, before: &str, after: &str, author: Author) -> Option<String> {
    let base = base?;
    if author == Author::Agent || before == after {
        return Some(base.to_owned());
    }
    if before == base {
        return Some(after.to_owned());
    }
    let pending = diff_hunks(base, before);
    let mut lines: Vec<_> = base.split_inclusive('\n').collect();
    let new: Vec<_> = after.split_inclusive('\n').collect();
    for edit in diff_hunks(before, after).into_iter().rev() {
        let start = edit.old_start;
        let end = start + edit.old_lines;
        // Edits are in buffer coordinates. Only earlier hunks shift their position in the base.
        let mut offset = 0i64;
        let touches = pending.iter().any(|h| {
            let right = h.start + h.lines;
            if h.lines == 0 && start == end && start == h.start {
                return true;
            }
            if right <= start {
                offset += i64::from(h.old_lines) - i64::from(h.lines);
                return false;
            }
            start < right && end > h.start
        });
        if !touches {
            let from = (i64::from(start) + offset) as usize;
            let to = from.saturating_add(edit.old_lines as usize);
            let replacement = &new[edit.start as usize..(edit.start + edit.lines) as usize];
            if to <= lines.len() {
                lines.splice(from..to, replacement.iter().copied());
            }
        }
    }
    Some(lines.concat())
}

fn hunk_count(base: Option<&str>, current: &str) -> usize {
    diff_hunks(base.unwrap_or_default(), current).len()
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentReviewFile {
    pub path: IpcPath,
    pub revision: u32,
    pub hunks: u32,
    pub new_file: bool,
    /// A change still waits to learn who made it: the file cannot be decided on meanwhile.
    pub pending: bool,
    /// A new file no edit of the agent names: a command of the agent's likely made it, but
    /// someone else may have. Deleting it is confirmed apart.
    pub unconfirmed: bool,
}

/// A file as the client saw it when asking to change its queue entry.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct AgentReviewTarget {
    pub path: IpcPath,
    pub revision: u32,
}

/// What Keep accepts: a file as the client saw it, one hunk of it or all of them.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentReviewKeep {
    pub path: IpcPath,
    pub revision: u32,
    /// The hunk's first line and length, as `AgentReviewHunks` of `revision` gave them;
    /// `None`: every hunk of the file.
    pub hunk: Option<AgentReviewLines>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, Type)]
pub struct AgentReviewLines {
    pub start: u32,
    pub lines: u32,
}

/// What Undo does to one file: `text` is what it expects there, `base` what it leaves (`None`:
/// the agent created the file, Undo deletes it).
pub struct ReviewUndo {
    pub path: PathBuf,
    pub base: Option<String>,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
pub struct AgentReviewHunks {
    /// The queued file the asked path leads to now.
    pub path: IpcPath,
    pub revision: u32,
    pub pending: bool,
    /// The text `hunks` were computed from.
    pub text: String,
    /// Whether Undo can put back the file as it was before the agent, byte for byte.
    pub exact: bool,
    pub hunks: Vec<LineHunk>,
}

struct File {
    /// An edit of the agent names it, or the IDE's own tool wrote it for the agent.
    confirmed: bool,
    hunks: u32,
    base: Option<String>,
    text: String,
    revision: u32,
    /// How the bytes `base` stands for were written on disk before the agent first changed
    /// them. Set only as the file enters the queue (`take_format`) and carried with the base
    /// from then on; `None` when that is not known to the byte, and Undo refuses.
    format: Option<format::Format>,
}

/// The base of a file that left the queue as its text came back: what a later turn finds on
/// disk may still be written the agent's way.
/// What the user put on disk, or accepted there, while turns ran: a later base with this text
/// was written so.
struct Vouched {
    text: String,
    /// `None`: another program has written the file since.
    format: Option<format::Format>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Left {
    /// The hash of the base's text.
    text: String,
    format: Option<format::Format>,
}

fn text_hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex().to_string()
}

#[derive(Clone, Copy, PartialEq)]
pub enum Origin {
    User,
    Disk,
    AgentTool,
    Ide,
    Save,
    /// The document was closed: a buffer not saved by then was thrown away.
    Closed,
}

struct Edit {
    absent: bool,
    path: PathBuf,
    origin: Origin,
    before: String,
    after: String,
}

/// The edits documents reported that the update under way has not taken in. A document reports
/// an edit before its file is written, so a text read from disk may already hold one of these.
struct Unheard<'a> {
    queue: &'a Queue,
    looked_at: usize,
    before: BTreeMap<PathBuf, String>,
}

impl<'a> Unheard<'a> {
    /// Only with the queue locked: its `edits` can grow meanwhile, but are not taken, and what is
    /// `restoring` stays so.
    fn new(queue: &'a Queue) -> Self {
        Self { queue, looked_at: 0, before: BTreeMap::new() }
    }

    /// What is on disk at `path` apart from these edits, which the queue is about to hear of.
    /// `None` also while the IDE puts the file back: `review_restored` tells what it wrote.
    fn read(&mut self, path: &Path) -> Option<String> {
        // The disk first: an edit whose text is read here has been reported by then.
        let text = read(path)?;
        if self.queue.restoring.lock().iter().any(|root| path.starts_with(root)) {
            return None;
        }
        let new: Vec<_> = {
            let edits = self.queue.edits.lock();
            let new = &edits[self.looked_at..];
            self.looked_at = edits.len();
            new.iter()
                .filter(|e| !matches!(e.origin, Origin::Save | Origin::Closed))
                .map(|e| (e.path.clone(), e.before.clone()))
                .collect()
        };
        for (path, before) in new {
            self.before.entry(dunce::canonicalize(&path).unwrap_or(path)).or_insert(before);
        }
        Some(self.before.get(path).cloned().unwrap_or(text))
    }
}

struct Turn {
    task: Weak<Task>,
    start: Arc<worktree::TurnStart>,
    dir: PathBuf,
    enabled: bool,
    /// Its prompt is not sent yet: what changes meanwhile is not its agent's.
    starting: bool,
    seen: BTreeMap<PathBuf, String>,
    ignored_changed: bool,
    /// Which turn started later: its record of the files is the newer one.
    order: u64,
    /// The task's repositories: `start` names files relative to their base, which is not the
    /// project's for a task of a workspace member or of a repository below it.
    at: Option<Arc<worktree::TurnRepos>>,
    /// Each repository's ignore rules kept outside the working tree, by its root.
    rules: BTreeMap<PathBuf, IgnoreRules>,
    /// The checked-out files as the turn began, by repository root. Empty for a record made
    /// after the agent may have written.
    index: BTreeMap<PathBuf, CheckoutRecord>,
}

/// The ignore files and what each held (`None`: the rules could not be read).
type IgnoreRules = Option<Vec<(PathBuf, Option<Vec<u8>>)>>;

fn ignore_rules(repo: &Repo) -> IgnoreRules {
    let files = repo.ignore_rule_files().ok()?;
    Some(files.into_iter().map(|file| (std::fs::read(&file).ok(), file)).map(|(text, file)| (file, text)).collect())
}

impl Turn {
    fn new(
        task: Weak<Task>,
        cwd: &Path,
        start: Arc<worktree::TurnStart>,
        dir: PathBuf,
        enabled: bool,
        order: u64,
    ) -> Self {
        let at = crate::worktree::repos::TurnRepos::of(cwd).ok().flatten().map(Arc::new);
        let rules =
            at.iter().flat_map(|at| &at.repos).map(|repo| (repo.root().to_owned(), ignore_rules(repo))).collect();
        let index = BTreeMap::new();
        let (starting, seen, ignored_changed) = (false, BTreeMap::new(), false);
        Self { task, start, dir, enabled, starting, seen, ignored_changed, order, at, rules, index }
    }

    /// Whether what changes now may be its agent's on review.
    fn reviewed(&self) -> bool {
        self.enabled && !self.starting
    }

    /// Only before the turn's prompt is sent.
    fn record_checkout(&mut self) {
        for repo in self.at.iter().flat_map(|at| &at.repos) {
            if let Ok(record) = repo.checkout_record() {
                self.index.insert(repo.root().to_owned(), record);
            }
        }
    }

    fn filtered(&self, repo: &Repo, path: &Path) -> bool {
        let rel = path.strip_prefix(repo.root()).ok().and_then(Path::to_str);
        rel.is_some_and(|rel| self.index.get(repo.root()).is_some_and(|record| record.filtered.contains(rel)))
    }

    /// The path as this turn's record names it.
    fn rel(&self, path: &Path) -> Option<String> {
        worktree::rel_in(&self.at.as_ref()?.base, path).ok()
    }
}

struct Pending {
    modified: Option<f64>,
    edit: Edit,
    since: Instant,
    enabled: BTreeSet<String>,
}

/// An open buffer with unsaved changes, as it last matched its file.
struct Unsaved {
    disk: String,
    /// The queue's base then; `None`: the file was not queued.
    base: Option<Option<String>>,
    /// What another writer put in the file since, and who it was: the buffer and the file
    /// differ until the user keeps one of them.
    outside: Option<(String, Option<Author>)>,
}

#[derive(Default)]
struct State {
    files: files::Files,
    turns: BTreeMap<String, Turn>,
    /// Files an agent changed in the turns under way that the queue had no room for. They stay
    /// out until the turns end, room or not: by then the text before the agent would be a guess.
    left_out: BTreeSet<PathBuf>,
    /// The client was told of `left_out`.
    told: bool,
    background: BTreeSet<String>,
    commits: BTreeMap<PathBuf, Arc<Mutex<()>>>,
    heads: BTreeMap<PathBuf, Option<String>>,
    /// How each repository is known again after a restart. Not dropped with `heads` after a
    /// broken turn: the next write must still carry it.
    repos: BTreeMap<PathBuf, store::Mark>,
    pending: Vec<Pending>,
    deleted: BTreeSet<PathBuf>,
    unsaved: BTreeMap<PathBuf, Unsaved>,
    /// Files with an edit of the IDE's that their document has not saved yet: until then the disk
    /// shows the text before it, or a part of the new one.
    unwritten: BTreeSet<PathBuf>,
    revision: u32,
    removed: restored::Memory,
    started: u64,
    /// The working copy the turns' files are in: what is under it can be in the queue. It is
    /// above the project when that is a folder of its repository.
    checkout: Option<PathBuf>,
    left: BTreeMap<PathBuf, Left>,
    vouched: BTreeMap<PathBuf, Vouched>,
    /// What was asked of Git ahead of the update under way.
    checkouts: Checkouts,
    /// What the store was last asked to write for.
    stamp: Stamp,
}

/// Changes of the queue worth writing down show in one of these.
type Stamp = (u32, bool, BTreeMap<PathBuf, Option<String>>, usize);

/// What changed since each turn began, by the turn's order.
type Changed = BTreeMap<u64, BTreeSet<String>>;

type Setting = Arc<dyn Fn() -> bool + Send + Sync>;

type Encoder = Arc<dyn Fn(&Path, &str) -> Option<Vec<u8>> + Send + Sync>;

type DocumentHook = Arc<dyn Fn(bool) -> BTreeSet<PathBuf> + Send + Sync>;

#[derive(Default)]
pub(crate) struct Queue {
    active: AtomicBool,
    timer: AtomicBool,
    documents: Mutex<Option<DocumentHook>>,
    /// What the document of a file would write for a text.
    encoder: RwLock<Option<Encoder>>,
    /// Files with nothing queued whose undone changes may come back: all that is watched while
    /// the queue is not active.
    recall: RwLock<BTreeSet<PathBuf>>,
    /// Settings › Agents › "Review edits in the editor"; off until the host says where to read it.
    setting: RwLock<Option<Setting>>,
    edits: Mutex<Vec<Edit>>,
    /// Changed files no read has started for yet (`true`: the whole checkout). While there are some,
    /// a read waits for its turn and takes what is added until then.
    changed: Mutex<Option<(BTreeSet<PathBuf>, bool)>>,
    /// Held by the one read of changed files that runs: each asks Git.
    reading: Mutex<()>,
    /// What undo or redo of a refactoring is writing at or under right now. Emptied with the
    /// queue locked.
    restoring: Mutex<Vec<PathBuf>>,
    state: Mutex<State>,
    emitting: Mutex<()>,
    /// Whether the IDE is moving files right now.
    moving: RwLock<Option<Setting>>,
    /// `None` until the queue of the project's store is read.
    store: Mutex<Option<store::Store>>,
    save_due: AtomicBool,
    /// Runs once a turn found under way is about to be recorded.
    #[cfg(test)]
    joining: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

fn read(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > worktree::SAVED_MAX {
        return None;
    }
    let loaded = ide_vfs::load_text_bounded(path, None, worktree::SAVED_MAX as usize).ok()?;
    (!loaded.binary && !loaded.too_large).then(|| loaded.text.replace("\r\n", "\n"))
}

impl Shared {
    /// The user's "Review edits in the editor".
    pub(super) fn review_option(&self) -> bool {
        let wanted = self.review.setting.read().clone();
        wanted.is_some_and(|wanted| wanted())
    }

    /// Whether what the task's agent writes now goes to review: the user's setting, the task's
    /// mode and its checkout, all as they are at this moment.
    pub(super) fn reviewed(&self, task: &AgentTask) -> bool {
        task.isolation == Isolation::Local
            && self.review_option()
            && config::reviewable(&self.base_id(&task.provider), &task.config)
    }
}

#[cfg(test)]
impl Queue {
    pub(super) fn on_join(&self, run: impl FnOnce() + Send + 'static) {
        *self.joining.lock() = Some(Box::new(run));
    }

    fn before_join(&self) {
        let run = self.joining.lock().take();
        if let Some(run) = run {
            run();
        }
    }

    pub(super) fn records(&self) -> usize {
        self.state.lock().turns.len()
    }
}
