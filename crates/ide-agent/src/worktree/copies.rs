//! Snapshots of a checkout, and copies of the files Git does not have.

use crate::model::AgentChange;
use crate::worktree::entry::{Entry, at_rev, has_link_copy, keep_copy};
use crate::worktree::repos::{TurnRepos, nested_rel};
use crate::worktree::restore::saved_copy;
use ide_core::{IdeError, IdeResult};
use ide_vcs::{ChangeKind, Repo};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Size and modification time of a file, `None` once it is gone.
pub(crate) type Stamp = Option<(u64, u128)>;

pub(crate) fn stamp(path: &Path) -> Stamp {
    capture_stamp(path).unwrap_or_default()
}

fn capture_stamp(path: &Path) -> Result<Stamp, ()> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let modified = meta.modified().map_err(|_| ())?.duration_since(UNIX_EPOCH).map_err(|_| ())?;
    Ok(Some((meta.len(), modified.as_nanos())))
}

/// The files already changed in `cwd` against `HEAD`, stamped so later edits to them show.
pub(crate) fn snapshot(cwd: &Path) -> IdeResult<BTreeMap<String, Stamp>> {
    Ok(snapshot_with_untracked(cwd)?.before)
}

#[derive(Clone, Default)]
pub(crate) struct CheckoutSnapshot {
    /// The files whose stamp could not be read.
    pub unknown: BTreeSet<String>,
    pub before: BTreeMap<String, Stamp>,
    pub untracked: BTreeSet<String>,
}

pub(crate) fn snapshot_with_untracked(cwd: &Path) -> IdeResult<CheckoutSnapshot> {
    let Some(at) = TurnRepos::of(cwd)? else { return Ok(CheckoutSnapshot::default()) };
    snapshot_files(&at)
}

fn snapshot_files(at: &TurnRepos) -> IdeResult<CheckoutSnapshot> {
    // Status and stamps only: no diffs or line counts, which would read every untracked file.
    let roots: Vec<PathBuf> = at.repos.iter().map(|r| r.root().to_path_buf()).collect();
    let mut before = BTreeMap::new();
    let mut untracked = BTreeSet::new();
    let mut unknown = BTreeSet::new();
    for repo in &at.repos {
        for status in repo.status()? {
            let rel = if at.nested { nested_rel(&at.base, repo, &roots, &status.path) } else { Some(status.rel_path) };
            if let Some(rel) = rel {
                if status.staged.is_none() && status.unstaged == Some(ChangeKind::Untracked) {
                    untracked.insert(rel.clone());
                }
                let stamp = capture_stamp(&status.path);
                if stamp.is_err() {
                    unknown.insert(rel.clone());
                }
                before.insert(rel, stamp.unwrap_or_default());
            }
            if let Some(old) = status.renamed_from {
                let rel =
                    if at.nested { nested_rel(&at.base, repo, &roots, &repo.root().join(old)) } else { Some(old) };
                if let Some(rel) = rel {
                    before.entry(rel).or_insert(None);
                }
            }
        }
    }
    Ok(CheckoutSnapshot { unknown, before, untracked })
}

/// Files larger than this that were changed before the task keep no copy: they can't be rolled back.
pub(crate) const SAVED_MAX: u64 = 8 * 1024 * 1024;

const COPY_PASS_MAX: u64 = 256 * 1024 * 1024;

/// Untracked files a checkpoint keeps copies of. Thousands of small ones fit the byte budget but
/// take minutes to copy, and the agent's first prompt waits for them.
pub(super) const UNTRACKED_COPIES_MAX: usize = 5_000;

/// Folders a package manager or a build tool can fill again: a repository that doesn't ignore them
/// has them in its snapshot, but their files are not worth a copy.
const REGENERATED_DIRS: &[&str] = &["node_modules", ".gradle", ".next", ".venv", "__pycache__"];

pub(crate) fn is_regenerated(rel: &str) -> bool {
    rel.rsplit_once('/').is_some_and(|(folder, _)| folder.split('/').any(|part| REGENERATED_DIRS.contains(&part)))
}

pub(super) fn saved_name(rel: &str) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hash = DefaultHasher::new();
    rel.hash(&mut hash);
    format!("{:016x}", hash.finish())
}

/// Copies the files in `before` (already changed in the checkout at `cwd` when the task started)
/// into `dir`, so rolling back the task's changes to them restores the user's own edits.
/// Whether anything was saved.
pub(crate) fn save_before(cwd: &Path, snapshot: &CheckoutSnapshot, dir: &Path) -> IdeResult<bool> {
    let Some(at) = TurnRepos::of(cwd)? else { return Ok(false) };
    Ok(!save_checkpoint_copies(&at.base, &snapshot.before, &snapshot.untracked, dir, |rel, _, _| saved_name(rel))?
        .0
        .is_empty())
}

/// Copies the files of `before` that can be copied into `dir`, under the names `copy_name` gives
/// (its last argument: whether the file is a link). Returns those saved and, of them, the links.
/// Untracked files that are regenerated or too many are left out; rolling one back is refused.
pub(super) fn save_checkpoint_copies(
    root: &Path,
    before: &BTreeMap<String, Stamp>,
    untracked: &BTreeSet<String>,
    dir: &Path,
    copy_name: impl Fn(&str, &Stamp, bool) -> String,
) -> IdeResult<(BTreeSet<String>, BTreeSet<String>)> {
    let mut saved = BTreeSet::new();
    let mut links = BTreeSet::new();
    let mut candidates = Vec::new();
    let mut untracked_left = UNTRACKED_COPIES_MAX;
    for (rel, stamp) in before {
        let is_untracked = untracked.contains(rel);
        if stamp.is_none() || is_untracked && is_regenerated(rel) {
            continue;
        }
        let path = root.join(rel);
        let meta = std::fs::symlink_metadata(&path).ok();
        let link = meta.as_ref().is_some_and(|m| m.file_type().is_symlink());
        let copy = dir.join(copy_name(rel, stamp, link));
        if link {
            links.insert(rel.clone());
        }
        if if link { has_link_copy(&copy) } else { copy.is_file() } {
            saved.insert(rel.clone());
            untracked_left = untracked_left.saturating_sub(is_untracked.into());
            continue;
        }
        // A link is kept as the target it names, which costs nothing of the budget.
        if let Some(meta) = meta
            && (link || meta.is_file() && meta.len() <= SAVED_MAX)
        {
            let len = if link { 0 } else { meta.len() };
            candidates.push((is_untracked, len, rel, path, copy, link));
        }
    }
    candidates.sort_unstable_by_key(|(untracked, len, rel, ..)| (*untracked, *len, *rel));

    let mut remaining = COPY_PASS_MAX;
    let mut skipped = 0;
    let mut skipped_bytes = 0u64;
    for (is_untracked, len, rel, path, copy, link) in candidates {
        if len > remaining || is_untracked && untracked_left == 0 {
            skipped += 1;
            skipped_bytes = skipped_bytes.saturating_add(len);
            continue;
        }
        std::fs::create_dir_all(dir)?;
        let kept = if link { keep_copy(&path, &copy) } else { copy_checkpoint(&path, &copy, dir, len) };
        if kept.is_ok() {
            remaining -= len;
            untracked_left = untracked_left.saturating_sub(is_untracked.into());
            saved.insert(rel.clone());
        }
    }
    if skipped > 0 {
        tracing::info!(directory = %dir.display(), skipped, skipped_bytes, "agent checkpoint copy budget reached");
    }
    // One that can't be copied is not saved, link or not.
    links.retain(|rel| saved.contains(rel));
    Ok((saved, links))
}

fn copy_checkpoint(path: &Path, copy: &Path, dir: &Path, len: u64) -> io::Result<()> {
    // Bound the read even if a build grows the source after the size check. Publish only
    // complete copies so a later turn cannot reuse a partial file.
    let mut source = std::fs::File::open(path)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    if io::copy(&mut source.by_ref().take(len), &mut temp)? != len || source.read(&mut [0])? != 0 {
        return Err(io::Error::other("checkpoint source changed size while copying"));
    }
    temp.persist(copy)?;
    Ok(())
}

/// The entry of `rel` as the task found it, when it was changed already then (`Some(None)`: there
/// was no file). `None` when it was unchanged, as committed.
pub(crate) fn at_task_start(
    rel: &str,
    before: &BTreeMap<String, Stamp>,
    saved: Option<&Path>,
) -> IdeResult<Option<Option<Entry>>> {
    match before.get(rel) {
        Some(None) => Ok(Some(None)),
        Some(Some(_)) => saved.and_then(|dir| saved_copy(dir, rel)).map(|copy| Some(Some(copy))).ok_or_else(|| {
            IdeError::invalid(format!(
                "{rel} had changes of yours when the task started that weren't saved; roll it back in Git instead"
            ))
        }),
        None => Ok(None),
    }
}

pub(super) fn restore_content(
    cwd: &Path,
    rev: Option<&str>,
    change: &AgentChange,
    before: &BTreeMap<String, Stamp>,
    saved: Option<&Path>,
) -> IdeResult<Option<Entry>> {
    if let Some(entry) = at_task_start(&change.rel_path, before, saved)? {
        return Ok(entry);
    }
    let Some(rev) = rev else { return Ok(None) };
    let at = change.repo.as_ref().map_or(cwd, |r| r.0.as_path());
    let repo = Repo::discover(at)?.ok_or_else(|| IdeError::invalid("not in a git repository"))?;
    at_rev(&repo, &change.path.0, rev)
}

/// The folder the files of nested repositories are named from, once looked up (`Some(None)`:
/// there is none), so a batch of files looks it up once.
pub(super) type NestedBase = Option<Option<PathBuf>>;
