//! What changed between the start of a task or turn and now.

use super::{added, changes, commits, rename_sources};
use crate::model::{AgentChange, AgentChanges};
use crate::worktree::copies::{Stamp, at_task_start, is_regenerated, stamp};
use crate::worktree::entry::{Entry, on_disk};
use crate::worktree::repos::{TurnRepos, discover, nested_changes, nested_repos, spans_repos};
use crate::worktree::turn::{TurnStart, at_turn_start};
use ide_core::{IdeError, IdeResult, IpcPath};
use ide_vcs::{ChangeKind, Repo};
use std::collections::{BTreeMap, BTreeSet};
use std::io;

use std::path::{Path, PathBuf};

/// Whether two paths name one file (a case-insensitive disk resolving both spellings).
pub(super) fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// The bytes of `path` (`Some(None)`: no file there), or `None` when it is there but can't be read.
pub(super) fn existing(path: &Path) -> Option<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Some(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
}

pub(super) fn crlf_to_lf(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for (i, &b) in bytes.iter().enumerate() {
        if !(b == b'\r' && bytes.get(i + 1) == Some(&b'\n')) {
            out.push(b);
        }
    }
    out
}

/// Where a task works and what its changes are measured against.
pub(crate) enum TaskBase {
    /// A worktree of its own: everything since the commit it was created from, the agent's
    /// own commits included.
    Worktree { cwd: PathBuf, base: String },
    /// The project's checkout, where the user works and commits too. `start` is the commit it
    /// started from (`None` in a repository without commits, or an imported session).
    Local { cwd: PathBuf, start: Option<String> },
}

impl TaskBase {
    pub(crate) fn cwd(&self) -> &Path {
        match self {
            Self::Worktree { cwd, .. } | Self::Local { cwd, .. } => cwd,
        }
    }

    /// The files the task changed, less those changed before it started and untouched since. The
    /// ones changed before and by the task are compared with how it found them, their copies in
    /// `saved`: what was uncommitted then is the user's.
    pub(crate) fn changes(
        &self,
        before: &BTreeMap<String, Stamp>,
        saved: Option<&Path>,
        touched: Option<&BTreeSet<String>>,
    ) -> IdeResult<Vec<AgentChange>> {
        if touched.is_some_and(BTreeSet::is_empty) {
            return Ok(Vec::new());
        }
        let listed = self.read_changes(before, touched)?;
        let at = if before.is_empty() { None } else { TurnRepos::of(self.cwd())? };
        let Some(at) = at else { return Ok(made_by_task(without_untouched(listed, before), touched)) };
        let lost = self.lost_changes(&at, &listed, before, touched)?;
        let listed = made_by_task(without_untouched(listed, before), touched);
        Ok(compare_with_start(&at, listed, lost, before, saved))
    }

    /// The files that were changed already as the task started, that it changed and Git doesn't
    /// list in `listed`: it deleted an untracked one, or put one back as committed, and the user's
    /// own changes with it. One that was committed since isn't lost.
    fn lost_changes(
        &self,
        at: &TurnRepos,
        listed: &[AgentChange],
        before: &BTreeMap<String, Stamp>,
        touched: Option<&BTreeSet<String>>,
    ) -> IdeResult<Vec<String>> {
        let names: BTreeSet<&String> =
            listed.iter().flat_map(|c| [Some(&c.rel_path), c.old_path.as_ref()]).flatten().collect();
        // On a case-insensitive disk a file renamed by case alone is still found by its old name.
        let spellings: BTreeMap<String, &String> = names.iter().map(|name| (name.to_lowercase(), *name)).collect();
        let mut lost: Vec<String> = before
            .iter()
            .filter(|(rel, was)| {
                let path = at.base.join(rel);
                touched.is_none_or(|touched| touched.contains(*rel))
                    && !names.contains(rel)
                    && !is_regenerated(rel)
                    && **was != stamp(&path)
                    && !spellings.get(&rel.to_lowercase()).is_some_and(|name| same_file(&at.base.join(name), &path))
            })
            .map(|(rel, _)| rel.clone())
            .collect();
        let Self::Local { start, .. } = self else { return Ok(lost) };
        if lost.is_empty() {
            return Ok(lost);
        }
        let committed = match at.repos.as_slice() {
            [repo] if !at.nested => committed_between(repo, start.as_deref(), repo.head()?.1.as_deref()),
            _ => None,
        };
        lost.retain(|rel| match &committed {
            Some(committed) => !committed.contains(rel),
            // What was committed can't be told: only a file that is nowhere is surely lost.
            None => {
                let path = at.base.join(rel);
                stamp(&path).is_none()
                    && at
                        .owner(&path)
                        .is_some_and(|repo| repo.file_mode_at(&path, Some("HEAD")).map_or(true, |mode| mode.is_none()))
            }
        });
        Ok(lost)
    }

    /// What Git lists as changed, the files changed before the task and untouched since included.
    fn read_changes(
        &self,
        before: &BTreeMap<String, Stamp>,
        touched: Option<&BTreeSet<String>>,
    ) -> IdeResult<Vec<AgentChange>> {
        let (cwd, start) = match self {
            Self::Worktree { cwd, base } => return changes(cwd, base),
            Self::Local { cwd, start } => {
                if let Some((base, repos)) = nested_repos(cwd)? {
                    return nested_changes(&base, &repos, touched);
                }
                (cwd, start.as_deref())
            }
        };
        let Some(repo) = discover(cwd)? else { return Ok(Vec::new()) };
        // What is uncommitted, as the Commit tool window lists it: commits made since the task
        // started drop out.
        let head = repo.branch_info()?.head_commit;
        let listed = match &head {
            Some(head) => changes(cwd, head)?,
            None => {
                let mut all: Vec<AgentChange> = repo
                    .status()?
                    .into_iter()
                    .filter(|s| s.path.is_file())
                    .map(|s| added(s.path, s.rel_path))
                    .collect();
                all.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
                all
            }
        };
        let Some(start) = start.filter(|s| head.as_deref() != Some(*s)) else { return Ok(listed) };
        // HEAD moved (a reset, a checkout, a pull): a file that is as it was when the task
        // started is the user's doing, not the task's. Git compares tracked files, with its
        // line-ending and other filters: the bytes on disk and in the commit differ under
        // `core.autocrlf`.
        let since_start: std::collections::HashSet<String> = repo
            .diff_with_worktree(start)?
            .into_iter()
            .flat_map(|f| [Some(f.path), f.old_path].into_iter().flatten())
            .collect();
        let untracked: std::collections::HashSet<String> = repo
            .status()?
            .into_iter()
            .filter(|s| s.unstaged == Some(ChangeKind::Untracked))
            .map(|s| s.rel_path)
            .collect();
        Ok(listed
            .into_iter()
            .filter(|c| {
                if before.contains_key(&c.rel_path) {
                    return true;
                }
                let Ok(Some(at_start)) = repo.file_bytes_at(&c.path.0, Some(start)) else { return true };
                if !untracked.contains(&c.rel_path) {
                    return since_start.contains(&c.rel_path);
                }
                // Untracked since (a mixed reset): git doesn't diff it, so compare the bytes,
                // CRLF on disk matching LF committed.
                !std::fs::read(&c.path.0).is_ok_and(|now| now == at_start || crlf_to_lf(&now) == at_start)
            })
            .collect())
    }

    /// The task's uncommitted changes and, for a worktree task, the commits made since it
    /// started (newest first). Both read the same `HEAD`, so a commit landing between the two
    /// reads cannot put a file in both lists. A task in the project's checkout has no commits of
    /// its own: these are its [`Self::changes`].
    pub(crate) fn grouped_changes(
        &self,
        before: &BTreeMap<String, Stamp>,
        saved: Option<&Path>,
        touched: Option<&BTreeSet<String>>,
    ) -> IdeResult<AgentChanges> {
        let cwd = self.cwd();
        if matches!(self, Self::Local { .. }) || spans_repos(cwd) {
            return Ok(AgentChanges { uncommitted: self.changes(before, saved, touched)?, commits: Vec::new() });
        }
        let Some(repo) = discover(cwd)? else { return Ok(AgentChanges::default()) };
        let head = repo.head()?.1;
        let uncommitted = match &head {
            Some(head) => without_untouched(changes(cwd, head)?, before),
            None => {
                // No commits yet: every file is new, as in `changes` for a local task.
                let mut all: Vec<AgentChange> = repo
                    .status()?
                    .into_iter()
                    .filter(|s| s.path.is_file())
                    .map(|s| added(s.path, s.rel_path))
                    .collect();
                all.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
                without_untouched(all, before)
            }
        };
        let commits = match (self, &head) {
            (Self::Worktree { cwd, base }, Some(head)) => commits(cwd, base, head)?,
            _ => Vec::new(),
        };
        Ok(AgentChanges { uncommitted, commits })
    }

    /// The revision the task's changed files go back to on rollback, and are compared with:
    /// the commit the task started from, or the current `HEAD` once the user committed on top
    /// of it, so those commits stay. `None` while the repository has no commits.
    pub(crate) fn rev(&self) -> IdeResult<Option<String>> {
        let (cwd, start) = match self {
            Self::Worktree { base, .. } => return Ok(Some(base.clone())),
            // Each repository goes back to its own `HEAD`.
            Self::Local { cwd, .. } if spans_repos(cwd) => return Ok(Some("HEAD".to_owned())),
            Self::Local { cwd, start } => (cwd, start.as_deref()),
        };
        let Some(repo) = discover(cwd)? else { return Ok(None) };
        let head = repo.branch_info()?.head_commit;
        // A start commit git no longer knows (garbage-collected) can't be gone back to.
        let start = start.filter(|s| repo.merge_base(s, s).ok().flatten().is_some());
        Ok(match (start, head) {
            (Some(start), Some(head)) if start != head && repo.merge_base(start, &head)?.as_deref() != Some(start) => {
                Some(start.to_owned())
            }
            (start, head) => head.or_else(|| start.map(str::to_owned)),
        })
    }
}

/// The files whose state changed between two snapshots of a checkout: edited, new, deleted,
/// or back to as committed.
pub(crate) fn changed_between(start: &BTreeMap<String, Stamp>, end: &BTreeMap<String, Stamp>) -> Vec<String> {
    let mut changed: Vec<String> =
        end.iter().filter(|(path, stamp)| start.get(*path) != Some(*stamp)).map(|(path, _)| path.clone()).collect();
    changed.extend(start.keys().filter(|path| !end.contains_key(*path)).cloned());
    changed
}

/// [`changed_between`] for a checkout, without the files that only left Git's status: one that is
/// on disk as it was at the start and in no commit since is ignored now, not changed.
pub(super) fn changed_in_checkout(
    at: &TurnRepos,
    start: &TurnStart,
    end: &BTreeMap<String, Stamp>,
    committed: &BTreeSet<String>,
) -> Vec<String> {
    let mut changed = changed_between(&start.before, end);
    changed.retain(|rel| {
        let Some(was @ Some(_)) = start.before.get(rel) else { return true };
        if end.contains_key(rel) || committed.contains(rel) {
            return true;
        }
        let path = at.base.join(rel);
        // Without a commit at the start, a first one since can't be told from ignoring the file.
        at.owner(&path).is_none_or(|repo| at.head_then(start, repo).is_none()) || stamp(&path) != *was
    });
    changed
}

/// The changes among `changes` that the task made, when it records the files its turns
/// changed (`None`: every change counts).
pub(crate) fn made_by_task(changes: Vec<AgentChange>, touched: Option<&BTreeSet<String>>) -> Vec<AgentChange> {
    let Some(touched) = touched else { return changes };
    changes
        .into_iter()
        .filter(|c| touched.contains(&c.rel_path) || c.old_path.as_ref().is_some_and(|old| touched.contains(old)))
        .collect()
}

/// Drops the changes that were there before the task and haven't been touched since.
pub(crate) fn without_untouched(changes: Vec<AgentChange>, before: &BTreeMap<String, Stamp>) -> Vec<AgentChange> {
    changes.into_iter().filter(|c| before.get(&c.rel_path).is_none_or(|s| *s != stamp(&c.path))).collect()
}

/// The files the commits from `start` to `head` changed. `None` when that can't be told.
fn committed_between(repo: &Repo, start: Option<&str>, head: Option<&str>) -> Option<BTreeSet<String>> {
    if start == head {
        return Some(BTreeSet::new());
    }
    let files = repo.diff_revisions(start?, head?).ok()?;
    Some(files.into_iter().flat_map(|f| [Some(f.path), f.old_path]).flatten().collect())
}

/// `listed` and the files named by `lost`, those that were changed already as the task started
/// compared with how it found them rather than with the commit. One back to that drops out.
fn compare_with_start(
    at: &TurnRepos,
    listed: Vec<AgentChange>,
    lost: Vec<String>,
    before: &BTreeMap<String, Stamp>,
    saved: Option<&Path>,
) -> Vec<AgentChange> {
    let mut out = Vec::new();
    // The files to compare: which one each was at the start, and how Git lists it.
    let mut found: BTreeMap<String, (String, Option<AgentChange>)> =
        lost.into_iter().map(|rel| (rel.clone(), (rel, None))).collect();
    for mut change in listed {
        let was = std::iter::once(&change.rel_path).chain(&change.old_path).find(|rel| before.contains_key(*rel));
        // A folder (a submodule), or a name that doesn't lead back to the file, stays as Git has it.
        let folder = change.path.0.symlink_metadata().is_ok_and(|meta| meta.is_dir());
        let comparable = !folder && at.base.join(&change.rel_path) == change.path.0;
        let Some(was) = was.filter(|_| comparable).cloned() else {
            out.push(change);
            continue;
        };
        // Not moved from a file that was gone before the task.
        change.old_path = change.old_path.filter(|old| before.get(old) != Some(&None));
        found.insert(change.rel_path.clone(), (was, Some(change)));
    }
    let rels = found.keys().cloned().collect();
    let compared = compare_files(
        at,
        &rels,
        |rel| Ok(at_task_start(&found[rel].0, before, saved)?.flatten()),
        |rel| before.get(&found[rel].0).is_some_and(Option::is_some),
        None,
    );
    for mut change in compared {
        match found.remove(&change.rel_path) {
            Some((_, Some(git))) => {
                if git.old_path.is_some() || git.kind == ChangeKind::Conflicted {
                    change.kind = git.kind;
                }
                change.old_path = git.old_path;
                change.repo = git.repo;
            }
            _ if at.nested => change.repo = at.owner(&change.path.0).map(|r| IpcPath(r.root().to_path_buf())),
            _ => {}
        }
        out.push(change);
    }
    // A file that was only moved has the content it had.
    let moved = found.into_values().filter_map(|(_, git)| git).filter(|git| git.old_path.is_some());
    out.extend(moved.map(|git| AgentChange { added: 0, removed: 0, ..git }));
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    out
}

/// Added and removed lines from `old` to `new`; none for binary content.
fn line_stats(old: Option<&[u8]>, new: Option<&[u8]>) -> (u32, u32) {
    if [old, new].iter().flatten().any(|b| b.contains(&0)) {
        return (0, 0);
    }
    let text = |b: Option<&[u8]>| b.map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default();
    ide_vcs::diff_hunks(&text(old), &text(new))
        .iter()
        .fold((0, 0), |(added, removed), h| (added + h.lines, removed + h.old_lines))
}

/// The files a turn's summary reads at most. Past this, or once its byte budget is spent, the rest are listed from
/// their metadata alone, so that a turn that rewrote thousands of files does not stall its end.
pub(super) const MAX_SUMMARY_FILES: usize = 256;

/// The files among `changed` that differ from how they were as the turn `start` began. With `budget`, the bytes that
/// may be compared: the files beyond it are listed without line counts, and unread when they are larger than all of it.
pub(crate) fn turn_changes(
    cwd: &Path,
    start: &TurnStart,
    dir: &Path,
    changed: &BTreeSet<String>,
    budget: Option<usize>,
) -> IdeResult<Vec<AgentChange>> {
    let Some(at) = TurnRepos::of(cwd)? else { return Ok(Vec::new()) };
    let then = |rel: &str| at_turn_start(&at, rel, start, dir);
    Ok(compare_files(&at, changed, then, |rel| !matches!(start.before.get(rel), Some(None)), budget))
}

/// The files among `changed` that differ from what `then` holds for them. `existed` answers for a file too large to
/// read; see [`turn_changes`] for `budget`.
fn compare_files(
    at: &TurnRepos,
    changed: &BTreeSet<String>,
    then: impl Fn(&str) -> IdeResult<Option<Entry>>,
    existed: impl Fn(&str) -> bool,
    budget: Option<usize>,
) -> Vec<AgentChange> {
    let mut out = Vec::new();
    let mut left = budget.unwrap_or(usize::MAX);
    let mut inspected = 0;
    for rel in changed {
        let path = at.base.join(rel);
        let repo = at.nested.then(|| at.owner(&path).map(|r| IpcPath(r.root().to_path_buf()))).flatten();
        if budget.is_some() && (left == 0 || inspected >= MAX_SUMMARY_FILES) {
            let kind = match std::fs::symlink_metadata(&path) {
                Ok(m) if m.is_dir() => continue,
                Ok(_) => ChangeKind::Modified,
                Err(e) if e.kind() == io::ErrorKind::NotFound => ChangeKind::Deleted,
                Err(_) => continue,
            };
            let path = IpcPath(path);
            out.push(AgentChange { rel_path: rel.clone(), kind, added: 0, removed: 0, old_path: None, repo, path });
            continue;
        }
        if budget.is_some_and(|b| std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() > b as u64)) {
            let path = IpcPath(path);
            let kind = if existed(rel) { ChangeKind::Modified } else { ChangeKind::Added };
            out.push(AgentChange { rel_path: rel.clone(), kind, added: 0, removed: 0, old_path: None, repo, path });
            continue;
        }
        // A folder (a submodule, say) or a file that can't be read has nothing to compare.
        let Some(now) = on_disk(&path, rel) else { continue };
        inspected += 1;
        let (kind, (added, removed)) = match then(rel) {
            Ok(then) if then == now => continue,
            Ok(then) => {
                let kind = match (&then, &now) {
                    (None, _) => ChangeKind::Added,
                    (_, None) => ChangeKind::Deleted,
                    _ => ChangeKind::Modified,
                };
                let bytes = [&then, &now].into_iter().flatten().map(|e| e.bytes.len()).sum::<usize>();
                let (old, new) = (then.as_ref(), now.as_ref());
                let counts = if bytes <= left {
                    line_stats(old.map(|e| e.bytes.as_slice()), new.map(|e| e.bytes.as_slice()))
                } else {
                    (0, 0)
                };
                left = left.saturating_sub(bytes);
                (kind, counts)
            }
            // Its start wasn't saved: listed, without counts.
            Err(_) if now.is_none() => (ChangeKind::Deleted, (0, 0)),
            Err(_) => (ChangeKind::Modified, (0, 0)),
        };
        out.push(AgentChange {
            rel_path: rel.clone(),
            kind,
            added,
            removed,
            old_path: None,
            repo,
            path: IpcPath(path),
        });
    }
    out
}

/// The text of `path` as the turn `start` began, `None` when there was no file.
pub(crate) fn turn_text(cwd: &Path, path: &Path, start: &TurnStart, dir: &Path) -> IdeResult<Option<String>> {
    let Some(at) = TurnRepos::of(cwd)? else { return Ok(None) };
    let rel = rel_in(&at.base, path)?;
    if !start.before.contains_key(&rel)
        && let Some(head) = at.owner(&at.base.join(&rel)).and_then(|repo| at.head_then(start, repo))
    {
        return file_at(cwd, path, head);
    }
    let Some(Entry { bytes, .. }) = at_turn_start(&at, &rel, start, dir)? else { return Ok(None) };
    Ok(Some(decode(path, &bytes)))
}

/// The text of `path` as the task found it, when it (or the file it was renamed from) was changed
/// already then (`Some(None)`: there was no file). `None` when it was unchanged, as committed.
/// `rev` is what the file is compared with then.
pub(crate) fn text_at_task_start(
    cwd: &Path,
    path: &Path,
    rev: Option<&str>,
    before: &BTreeMap<String, Stamp>,
    saved: Option<&Path>,
) -> IdeResult<Option<Option<String>>> {
    let at = if before.is_empty() { None } else { TurnRepos::of(cwd)? };
    let Some(at) = at else { return Ok(None) };
    let path = normalize_lexical(path);
    let Ok(mut rel) = rel_in(&at.base, &path) else { return Ok(None) };
    if !before.contains_key(&rel)
        && let Some(rev) = rev
        && let Some(repo) = at.owner(&at.base.join(&rel))
        && repo.file_mode_at(&at.base.join(&rel), Some(rev)).is_ok_and(|mode| mode.is_none())
        && let Some(source) = rename_sources(cwd, rev)?.remove(&rel)
    {
        rel = source.rel_path;
    }
    let entry = at_task_start(&rel, before, saved)?;
    Ok(entry.map(|entry| entry.map(|entry| decode(&path, &entry.bytes))))
}

/// `path` with its `.` and `..` parts resolved, without looking at the disk.
pub(crate) fn normalize_lexical(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir if matches!(out.components().next_back(), Some(Component::Normal(_))) => {
                out.pop();
            }
            Component::ParentDir if out.has_root() => {}
            other => out.push(other),
        }
    }
    out
}

/// An older version of the file at `path` as text, in the encoding the file has now.
fn decode(path: &Path, bytes: &[u8]) -> String {
    let encoding = match ide_vfs::load_text(path) {
        Ok(loaded) => encoding_rs::Encoding::for_label(loaded.encoding.as_bytes()).unwrap_or(encoding_rs::UTF_8),
        Err(_) => ide_vfs::detect_encoding(bytes, None),
    };
    encoding.decode(bytes).0.into_owned()
}

/// `path` relative to the repository at `root`, with `/` separators.
pub(crate) fn rel_in(root: &Path, path: &Path) -> IdeResult<String> {
    let rel = path
        .strip_prefix(root)
        .map(Path::to_path_buf)
        .ok()
        .or_else(|| {
            // Another spelling of the same place (a link, `/var` and `/private/var`); the file may be gone.
            let root = dunce::canonicalize(root).ok()?;
            let parent = dunce::canonicalize(path.parent()?).ok()?;
            Some(parent.strip_prefix(&root).ok()?.join(path.file_name()?))
        })
        .ok_or_else(|| IdeError::invalid(format!("{} is outside the repository", path.display())))?;
    Ok(rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

pub(crate) fn file_at(cwd: &Path, path: &Path, rev: &str) -> IdeResult<Option<String>> {
    // With nested repositories, the file's own one.
    let at = if spans_repos(cwd) { path.parent().unwrap_or(cwd) } else { cwd };
    let Some(repo) = discover(at)? else { return Ok(None) };
    let encoding = match ide_vfs::load_text(path) {
        Ok(loaded) => encoding_rs::Encoding::for_label(loaded.encoding.as_bytes()).unwrap_or(encoding_rs::UTF_8),
        Err(_) => ide_vfs::detect_encoding(&repo.file_bytes_at(path, Some(rev))?.unwrap_or_default(), None),
    };
    repo.file_at(path, Some(rev), encoding)
}
