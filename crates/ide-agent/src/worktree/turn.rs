//! The checkout as a turn started, and going back to it.

use crate::worktree::changes::{changed_between, changed_in_checkout, rel_in};
use crate::worktree::copies::{
    CheckoutSnapshot, Stamp, save_checkpoint_copies, saved_name, snapshot, snapshot_with_untracked, stamp,
};
use crate::worktree::entry::{Entry, at_rev, on_disk, read_copy, read_file_copy, read_link_copy};
use crate::worktree::repos::{TurnRepos, root_key};
#[cfg(windows)]
use crate::worktree::restore::hold_root;
use crate::worktree::restore::{check_links, planned_root, put_at, saved_copy};
#[cfg(unix)]
use crate::worktree::restore::{io_err, open_dir};
use ide_core::{IdeError, IdeResult};
use ide_vcs::Repo;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use std::path::{Path, PathBuf};

/// The checkout as one of the task's turns started: what that turn's changes are compared with
/// and rolled back to. Recorded like the task's own start: `HEAD`, the files already changed,
/// and copies of those.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnStart {
    /// An absent stamp alone cannot prove it is safe to remove a file on Undo.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub unknown: BTreeSet<String>,
    /// `HEAD` then (`None` outside a repository or before its first commit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    /// With nested repositories, each one's `HEAD` then, by its root.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub heads: BTreeMap<String, String>,
    /// The files already changed then, stamped.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub before: BTreeMap<String, Stamp>,
    /// The files among `before` with a copy in the task's turn folder.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub saved: BTreeSet<String>,
    /// The files among `saved` that were links, kept as such: a link and a file can be stamped
    /// alike, so their copies are named apart.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub links: BTreeSet<String>,
    /// The files that changed while the turn ran, recorded as it ended (`None` while it runs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<BTreeSet<String>>,
    /// The copies are named by file and stamp, so the turns share them; the turn recorded
    /// before that named them by file alone.
    #[serde(default, skip_serializing_if = "is_false")]
    pub stamped: bool,
    /// Only in the task file, see [`saved_turns`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_previous: Option<SincePrevious>,
}

/// What a turn saved as its difference from the one before it no longer has.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct SincePrevious {
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) before: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(super) saved: BTreeSet<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The name of the copy of `rel` as stamped `stamp`: the same while the file is unchanged.
fn turn_copy_name(rel: &str, stamp: &Stamp, link: bool) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(rel.as_bytes());
    // A link and a file can be stamped alike.
    hasher.update(&[if link { 2 } else { 0 }]);
    if let Some((len, modified)) = stamp {
        hasher.update(&[1]);
        hasher.update(&len.to_le_bytes());
        hasher.update(&modified.to_le_bytes());
    }
    let hex = hasher.finalize().to_hex();
    format!("t{}", &hex[..16])
}

impl TurnStart {
    /// The name of the copy saved of `rel` as the turn began.
    pub(super) fn copy_name(&self, rel: &str) -> Option<String> {
        if !self.stamped {
            return Some(saved_name(rel));
        }
        Some(turn_copy_name(rel, self.before.get(rel)?, self.links.contains(rel)))
    }

    /// The copy saved of `rel` as the turn began.
    pub(super) fn saved_copy(&self, rel: &str, dir: &Path) -> Option<Entry> {
        self.saved.contains(rel).then_some(())?;
        let copy = dir.join(self.copy_name(rel)?);
        // What was saved is the kind it was: a file's copy isn't read as a link kept under the same name.
        match (self.stamped, self.links.contains(rel)) {
            (true, true) => read_link_copy(&copy),
            (true, false) => read_file_copy(&copy),
            (false, _) => read_copy(&copy),
        }
    }
}

/// Records the checkout at `cwd` as a turn starts, with copies of its changed files in `dir`.
/// A copy an earlier turn saved of a file unchanged since is used rather than made again, so
/// starting a turn copies little more than what the turn before it changed.
pub(crate) fn start_turn(cwd: &Path, dir: &Path) -> IdeResult<TurnStart> {
    let Some(at) = TurnRepos::of(cwd)? else { return Ok(TurnStart { stamped: true, ..Default::default() }) };
    let mut heads = BTreeMap::new();
    let head = if at.nested {
        for repo in &at.repos {
            heads.extend(repo.head()?.1.map(|h| (root_key(repo.root()), h)));
        }
        None
    } else {
        at.repos[0].head()?.1
    };
    // Read status with the same repository settings as at the turn's end.
    let CheckoutSnapshot { unknown, before, untracked } = snapshot_with_untracked(cwd)?;
    let (saved, links) = save_checkpoint_copies(&at.base, &before, &untracked, dir, turn_copy_name)?;
    Ok(TurnStart { unknown, head, heads, before, saved, links, changed: None, stamped: true, since_previous: None })
}

/// Removes the copies in `dir` that none of `turns` uses any more.
pub(crate) fn prune_turn_copies<'a>(dir: &Path, turns: impl IntoIterator<Item = &'a TurnStart>) {
    let used: BTreeSet<String> =
        turns.into_iter().flat_map(|t| t.saved.iter().filter_map(move |rel| t.copy_name(rel))).collect();
    let Ok(read) = std::fs::read_dir(dir) else { return };
    for entry in read.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let kept = name.strip_suffix(".link").or_else(|| name.strip_suffix(".dirlink")).unwrap_or(&name);
        if !used.contains(kept) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// A file to put back as it was.
pub(crate) struct PutBack {
    /// Relative to the checkout, as the task names it.
    pub rel: String,
    /// The same path as it is on disk below the checkout (`rel` writes a folder separator for
    /// a `\` that is part of a name).
    pub native: PathBuf,
    pub path: PathBuf,
    /// `None`: there was no file.
    pub content: Option<Entry>,
}

/// The files among `rels` that differ from how they were as the turn `start` began, with what
/// to put back. Fails, changing nothing, when one can't be put back.
pub(crate) fn rewind(cwd: &Path, start: &TurnStart, dir: &Path, rels: &BTreeSet<String>) -> IdeResult<Vec<PutBack>> {
    let Some(at) = TurnRepos::of(cwd)? else { return Ok(Vec::new()) };
    let mut lower_counts: BTreeMap<String, usize> = BTreeMap::new();
    for rel in rels {
        *lower_counts.entry(rel.to_lowercase()).or_default() += 1;
    }
    let mut out = Vec::new();
    for rel in rels {
        let path = at.base.join(rel);
        // A folder (a submodule, say) has nothing to put back.
        if path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let then = at_turn_start(&at, rel, start, dir)?;
        // On a case-insensitive disk, `on_disk(&path, rel)` can read a case-only rename's new name;
        // keep the write so `put_back` deletes the new name and recreates the old one.
        let case_collision = lower_counts.get(&rel.to_lowercase()).is_some_and(|&n| n > 1);
        if !case_collision && on_disk(&path, rel).is_some_and(|now| now == then) {
            continue;
        }
        out.push(PutBack { rel: rel.clone(), native: PathBuf::from(rel), path, content: then });
    }
    check_links(&out)?;
    Ok(out)
}

/// Writes what `rewind` or `plan_restore` planned, returning the files back to their saved
/// pre-task copy so `before` can be restamped.
pub(crate) fn put_back(
    mut planned: Vec<PutBack>,
    before: &BTreeMap<String, Stamp>,
    saved: Option<&Path>,
) -> IdeResult<Vec<(String, Stamp)>> {
    if planned.is_empty() {
        return Ok(Vec::new());
    }
    let root = planned_root(&planned)?;
    #[cfg(unix)]
    let root = open_dir(None, &root).map_err(io_err)?;
    #[cfg(windows)]
    let _anchor = hold_root(&root)?;
    // Removals first so a case-only rename on a case-insensitive disk ends at its old name, and
    // links last: Windows makes a link to a folder a folder link only when the folder is there.
    planned.sort_by_key(|f| (f.content.is_some(), f.content.as_ref().is_some_and(|entry| entry.link)));
    let mut restamped = Vec::new();
    for file in planned {
        let should_restamp = matches!(before.get(&file.rel), Some(Some(_)))
            && file.content.is_some()
            && saved.and_then(|d| saved_copy(d, &file.rel)) == file.content;
        put_at(&root, &file.native, &file.rel, file.content)?;
        if should_restamp {
            restamped.push((file.rel, stamp(&file.path)));
        }
    }
    Ok(restamped)
}

/// The files that changed in `cwd` since the turn `start` began: in the working tree (as
/// `changed_between` sees them), and in the commits made since.
pub(crate) fn changed_in_turn(cwd: &Path, start: &TurnStart) -> IdeResult<(Vec<String>, BTreeSet<String>)> {
    let end = snapshot(cwd)?;
    let Some(at) = TurnRepos::of(cwd)? else {
        let worktree = changed_between(&start.before, &end);
        let all = worktree.iter().cloned().collect();
        return Ok((worktree, all));
    };
    let mut committed = BTreeSet::new();
    for repo in &at.repos {
        let (Some(from), Some(to)) = (at.head_then(start, repo), repo.head()?.1) else { continue };
        if from == to {
            continue;
        }
        // Named from the base, as the working tree's files are.
        let prefix = rel_in(&at.base, repo.root())?;
        let named = |rel: String| if prefix.is_empty() { rel } else { format!("{prefix}/{rel}") };
        for f in repo.diff_revisions(from, &to)? {
            committed.extend(f.old_path.map(named));
            committed.insert(named(f.path));
        }
    }
    let worktree = changed_in_checkout(&at, start, &end, &committed);
    let all = worktree.iter().chain(&committed).cloned().collect();
    Ok((worktree, all))
}

/// The entry of `rel` as the turn `start` began (`None`: no file), its copies in `dir`.
pub(crate) fn at_turn_start(at: &TurnRepos, rel: &str, start: &TurnStart, dir: &Path) -> IdeResult<Option<Entry>> {
    if let Some(entry) = saved_at_turn_start(rel, start, dir)? {
        return Ok(entry);
    }
    let path = at.base.join(rel);
    match at.owner(&path).and_then(|repo| Some((repo, at.head_then(start, repo)?))) {
        Some((repo, head)) => at_rev(repo, &path, head),
        None => Ok(None),
    }
}

/// Where `rel` was committed as the turn `start` began, if it was unchanged then: the
/// repository, its `HEAD` and the file's path.
pub(crate) fn committed_at_turn_start<'a>(
    at: &'a TurnRepos,
    rel: &str,
    start: &'a TurnStart,
) -> Option<(&'a Repo, &'a str, PathBuf)> {
    if start.before.contains_key(rel) {
        return None;
    }
    let path = at.base.join(rel);
    let repo = at.owner(&path)?;
    Some((repo, at.head_then(start, repo)?, path))
}

/// The entry of `rel` as the turn `start` began, when it was changed then (`Some(None)`: there
/// was no file). `None` when it was unchanged, as committed.
pub(crate) fn saved_at_turn_start(rel: &str, start: &TurnStart, dir: &Path) -> IdeResult<Option<Option<Entry>>> {
    match start.before.get(rel) {
        Some(None) => Ok(Some(None)),
        Some(Some(_)) => match start.saved_copy(rel, dir) {
            Some(entry) => Ok(Some(Some(entry))),
            None => Err(IdeError::invalid(format!(
                "{rel} had changes when the turn started that weren't saved; roll it back in Git instead"
            ))),
        },
        None => Ok(None),
    }
}

/// Whether `rel` existed as the turn `start` began, without reading its content: files a
/// summary cannot afford to diff still need the right `Added` / `Modified` kind.
pub(crate) fn existed_at_turn_start(at: &TurnRepos, rel: &str, start: &TurnStart) -> IdeResult<bool> {
    match start.before.get(rel) {
        Some(stamp) => Ok(stamp.is_some()),
        None => {
            let path = at.base.join(rel);
            match at.owner(&path).and_then(|repo| Some((repo, at.head_then(start, repo)?))) {
                Some((repo, head)) => Ok(repo.file_mode_at(&path, Some(head)).is_ok_and(|m| m.is_some())),
                None => Ok(false),
            }
        }
    }
}

/// When a turn's tool calls that can write files without reporting them ran (ms since the
/// epoch). A file last modified during the turn but outside all of them was written by someone
/// else: the user saving it, or another task in the same checkout.
pub(crate) struct WriteWindows {
    pub turn_start: f64,
    pub windows: Vec<(f64, f64)>,
}

impl WriteWindows {
    /// Leeway around each call for the time its start and end take to be reported.
    const SLACK_MS: f64 = 2000.0;

    /// Whether a file modified at `modified_ms` was written by someone else. A time outside the
    /// turn (a file system whose clock differs) can't be told and stays the turn's.
    pub(crate) fn written_by_others(&self, modified_ms: f64, now: f64) -> bool {
        modified_ms >= self.turn_start
            && modified_ms <= now
            && !self
                .windows
                .iter()
                .any(|&(from, to)| modified_ms >= from - Self::SLACK_MS && modified_ms <= to + Self::SLACK_MS)
    }
}
