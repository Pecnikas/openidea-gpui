//! Task worktrees and the changes made in them.

pub(crate) mod accept;
pub(crate) mod attribution;
pub(crate) mod changes;
pub(crate) mod checkpoint_retention;
pub(crate) mod copies;
mod entry;
mod names;
pub(crate) mod repos;
pub(crate) mod restore;
/// How the task file keeps its turns: each records every file changed or untracked as it began,
/// which in a checkout with thousands of them is nearly the same list each time. A long list is
/// written as its difference from the previous turn's.
pub(crate) mod saved_turns;
#[cfg(test)]
mod tests;
pub(crate) mod turn;

use crate::model::{AgentChange, AgentCommit};
pub(crate) use accept::accept;
pub(crate) use changes::{
    TaskBase, file_at, made_by_task, normalize_lexical, rel_in, text_at_task_start, turn_changes, turn_text,
    without_untouched,
};
pub(crate) use copies::{SAVED_MAX, Stamp, is_regenerated, save_before, snapshot_with_untracked};
use ide_core::{IdeError, IdeResult, IpcPath};
use ide_vcs::{ChangeKind, LogQuery, Repo};
use names::{slugify, unique_slug};
#[cfg(all(test, unix))]
pub(crate) use repos::CLI_STATUS;
pub(crate) use repos::{TurnRepos, checkout_root, head_of};
use repos::{discover, repo_at, spans_repos};
#[cfg(test)]
pub(crate) use restore::saved_copy;
pub(crate) use restore::{check_links, plan_restore, plan_selected};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
pub(crate) use turn::{
    PutBack, TurnStart, WriteWindows, at_turn_start, changed_in_turn, committed_at_turn_start, existed_at_turn_start,
    prune_turn_copies, put_back, rewind, saved_at_turn_start, start_turn,
};

pub(crate) struct Created {
    #[cfg_attr(not(test), allow(dead_code))]
    pub path: PathBuf,
    pub cwd: PathBuf,
    pub branch: String,
    pub base: String,
    pub base_commit: String,
}

const OWNERSHIP_MARKER: &str = "openidea-worktree.json";

const OWNERSHIP_TAG: &str = "openidea-agent";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorktreeOwnership {
    owner: String,
    task_id: String,
    worktree_root: PathBuf,
    repo_root: PathBuf,
}

/// Returns the canonical root of the Git repository containing `project_root`, if any.
pub fn canonical_repo_root(project_root: &Path) -> IdeResult<Option<PathBuf>> {
    match Repo::discover(project_root)? {
        Some(repo) => Ok(Some(dunce::canonicalize(repo.root())?)),
        None => Ok(None),
    }
}

/// `HEAD`'s commit in `cwd`, `None` outside a repository or before its first commit.
pub(crate) fn head_commit(cwd: &Path) -> IdeResult<Option<String>> {
    if spans_repos(cwd) {
        return Ok(Some("HEAD".to_owned()));
    }
    match discover(cwd)? {
        Some(repo) => Ok(repo.head()?.1),
        None => Ok(None),
    }
}

#[cfg(test)]
pub(crate) fn create(project_root: &Path, worktrees_dir: &Path, title: &str, base: Option<&str>) -> IdeResult<Created> {
    create_for_task(project_root, worktrees_dir, "", title, base)
}

/// `git worktree add -b agent/<slug> <dir>/<slug> <base>`.
/// Records an ownership marker in the linked worktree's private `git_dir` and preserves any
/// project-relative subdirectory inside `project_root` when `project_root` is below `repo.root()`.
pub(crate) fn create_for_task(
    project_root: &Path,
    worktrees_dir: &Path,
    task_id: &str,
    title: &str,
    base: Option<&str>,
) -> IdeResult<Created> {
    let repo = repo_at(project_root)?;
    let canon_repo = dunce::canonicalize(repo.root())?;
    let canon_proj = dunce::canonicalize(project_root)?;
    let rel_subdir = if canon_proj != canon_repo {
        canon_proj
            .strip_prefix(&canon_repo)
            .map_err(|_| {
                IdeError::invalid(format!(
                    "{} is outside git repository {}",
                    canon_proj.display(),
                    canon_repo.display()
                ))
            })?
            .to_path_buf()
    } else {
        PathBuf::new()
    };
    let (base, base_commit) = match base.map(str::trim).filter(|b| !b.is_empty()) {
        Some(b) => {
            let commit =
                repo.merge_base(b, b)?.ok_or_else(|| IdeError::not_found(format!("no branch or revision {b}")))?;
            (b.to_owned(), commit)
        }
        None => head_of(project_root)?,
    };
    std::fs::create_dir_all(worktrees_dir).map_err(|e| IdeError::internal(e.to_string()))?;
    let branch_exists = |s: &str| {
        let r = format!("refs/heads/agent/{s}");
        repo.merge_base(&r, &r).ok().flatten().is_some()
    };
    let slug = unique_slug(&slugify(title), |s| worktrees_dir.join(s).exists() || branch_exists(s));
    let path = worktrees_dir.join(&slug);
    let branch = format!("agent/{slug}");
    repo.add_worktree(&path, &base_commit, Some(&branch))?;

    let canon_wt = match dunce::canonicalize(&path) {
        Ok(p) => p,
        Err(e) => {
            let _ = repo.remove_worktree(&path, false);
            return Err(e.into());
        }
    };
    let wt_repo = match repo_at(&canon_wt) {
        Ok(r) => r,
        Err(e) => {
            let _ = repo.remove_worktree(&path, false);
            return Err(e);
        }
    };
    let [git_dir, common_dir] = match wt_repo.metadata_dirs() {
        Ok(dirs) => dirs,
        Err(e) => {
            let _ = repo.remove_worktree(&path, false);
            return Err(e);
        }
    };
    if dunce::canonicalize(&git_dir).ok() == dunce::canonicalize(&common_dir).ok() {
        let _ = repo.remove_worktree(&path, false);
        return Err(IdeError::internal("linked worktree did not receive a separate git metadata directory"));
    }
    let marker = WorktreeOwnership {
        owner: OWNERSHIP_TAG.to_owned(),
        task_id: task_id.to_owned(),
        worktree_root: canon_wt.clone(),
        repo_root: canon_repo,
    };
    if let Err(e) = serde_json::to_vec_pretty(&marker)
        .map_err(|e| IdeError::internal(e.to_string()))
        .and_then(|bytes| ide_vfs::write_atomic(&git_dir.join(OWNERSHIP_MARKER), &bytes))
    {
        let _ = repo.remove_worktree(&path, false);
        return Err(e);
    }

    let raw_cwd = if rel_subdir.as_os_str().is_empty() { canon_wt.clone() } else { canon_wt.join(&rel_subdir) };
    if !raw_cwd.is_dir() {
        let _ = repo.remove_worktree(&path, false);
        return Err(IdeError::invalid(format!(
            "project folder {} does not exist in base revision {}",
            rel_subdir.display(),
            base
        )));
    }
    let canon_cwd = match verify_confined_worktree_subdir(&canon_wt, &raw_cwd) {
        Ok(c) => c,
        Err(e) => {
            let _ = repo.remove_worktree(&path, false);
            return Err(e);
        }
    };
    Ok(Created { path, cwd: canon_cwd, branch, base, base_commit })
}

fn verify_confined_worktree_subdir(canon_wt_root: &Path, target_cwd: &Path) -> IdeResult<PathBuf> {
    let canon_cwd = dunce::canonicalize(target_cwd)?;
    let real_wt = ide_core::real_path::resolve_real(canon_wt_root);
    let real_cwd = ide_core::real_path::resolve_real(target_cwd);
    if !canon_cwd.starts_with(canon_wt_root)
        || !real_cwd.starts_with(&real_wt)
        || ide_core::real_path::reaches_git_dir(&real_wt, &real_cwd)
    {
        return Err(IdeError::invalid(format!(
            "worktree working directory {} resolves outside worktree {}",
            target_cwd.display(),
            canon_wt_root.display()
        )));
    }
    Ok(canon_cwd)
}

/// Canonicalizes `cwd` of an existing `Isolation::Worktree` task and verifies that it still
/// resolves strictly inside its own worktree checkout root under `worktrees_dir` (preventing
/// symlink escapes on reused sessions/turns).
pub(crate) fn verify_confined_worktree_cwd(worktrees_dir: &Path, cwd: &Path) -> IdeResult<PathBuf> {
    let (wt_root, wt_base) = worktree_checkout_root(worktrees_dir, cwd);
    if !wt_root.starts_with(&wt_base) || wt_root == wt_base {
        return Err(IdeError::invalid(format!(
            "worktree working directory {} is outside managed worktrees directory {}",
            cwd.display(),
            worktrees_dir.display()
        )));
    }
    let canon_wt_root = dunce::canonicalize(&wt_root)?;
    let canon_wt_dir = dunce::canonicalize(worktrees_dir)?;
    if !canon_wt_root.starts_with(&canon_wt_dir)
        || canon_wt_root == canon_wt_dir
        || canon_wt_root.parent() != Some(canon_wt_dir.as_path())
    {
        return Err(IdeError::invalid("worktree checkout root escaped managed worktrees directory"));
    }
    verify_confined_worktree_subdir(&canon_wt_root, cwd)
}

fn worktree_checkout_root(worktrees_dir: &Path, path: &Path) -> (PathBuf, PathBuf) {
    if let Ok(rel) = path.strip_prefix(worktrees_dir)
        && let Some(first) = rel.components().next()
    {
        return (worktrees_dir.join(first), worktrees_dir.to_path_buf());
    }
    if let Ok(canon_wt_dir) = dunce::canonicalize(worktrees_dir) {
        if let Ok(rel) = path.strip_prefix(&canon_wt_dir)
            && let Some(first) = rel.components().next()
        {
            return (canon_wt_dir.join(first), canon_wt_dir);
        }
        if let Ok(canon_path) = dunce::canonicalize(path)
            && let Ok(rel) = canon_path.strip_prefix(&canon_wt_dir)
            && let Some(first) = rel.components().next()
        {
            return (canon_wt_dir.join(first), canon_wt_dir);
        }
    }
    (path.to_path_buf(), worktrees_dir.to_path_buf())
}

/// Files a forced removal would discard, including changes made outside the task or its subproject.
pub(crate) fn removal_preview(worktrees_dir: &Path, cwd: &Path) -> IdeResult<Vec<String>> {
    let cwd = verify_confined_worktree_cwd(worktrees_dir, cwd)?;
    let (root, _) = worktree_checkout_root(worktrees_dir, &cwd);
    let repo = repo_at(&root)?;
    if dunce::canonicalize(repo.root())? != root {
        return Err(IdeError::invalid("the task folder is no longer a worktree"));
    }
    repo.set_cli_status(true);
    let mut entries = repo.status()?;
    entries.extend(repo.ignored_files()?);
    entries.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(entries.into_iter().map(|f| f.rel_path).collect())
}

/// The commits on the worktree's branch since `base`, newest first, as `short id  summary`.
pub(crate) fn commits_since(worktrees_dir: &Path, cwd: &Path, base: &str) -> IdeResult<Vec<String>> {
    let cwd = verify_confined_worktree_cwd(worktrees_dir, cwd)?;
    let (root, _) = worktree_checkout_root(worktrees_dir, &cwd);
    let query = LogQuery { range: Some(format!("{base}..HEAD")), limit: 100, ..Default::default() };
    Ok(repo_at(&root)?.log(&query)?.into_iter().map(|c| format!("{}  {}", c.short_id, c.summary)).collect())
}

/// `git worktree remove --force -- <path>`. When git no longer recognizes the
/// worktree (a pruned registration, a moved repository, a deleted `.git` file)
/// it fails with "is not a working tree". A folder under `worktrees_dir` is still
/// ours, so it is removed directly to keep the task deletable (a stale
/// registration prunes later); anything else keeps git's error.
pub(crate) fn remove(project_root: &Path, worktrees_dir: &Path, path: &Path) -> IdeResult<()> {
    let (target, wt_base) = worktree_checkout_root(worktrees_dir, path);
    let repo = repo_at(project_root)?;
    let err = match repo.remove_worktree(&target, true) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    if !target.exists() {
        return Ok(());
    }
    if !target.starts_with(&wt_base) || target == wt_base {
        return Err(err);
    }
    retrying(REMOVE_ATTEMPTS, REMOVE_PAUSE, || std::fs::remove_dir_all(&target))
        .map_err(|e| IdeError::internal(format!("{}: {e}", target.display())))
}

/// Safely removes an automation worktree ONLY after verifying its private `git_dir` ownership
/// marker (`openidea-worktree.json`) matches `task_id` and `worktrees_dir`.
///
/// - When `require_clean` is `true` (zero-diff GC): verifies `HEAD == base_commit` and both the
///   Git index (staged) and working tree (unstaged + untracked) are completely clean right before
///   running **non-forced** `git worktree remove` (`force = false`). Returns `Ok(false)` without
///   modifying disk if the worktree has any commits, staged changes, unstaged edits, or untracked
///   files.
/// - Never falls back to `remove_dir_all` on any ownership or Git error: any error keeps the
///   checkout intact.
pub(crate) fn remove_owned_automation_worktree(
    project_root: &Path,
    worktrees_dir: &Path,
    cwd: &Path,
    task_id: &str,
    base_commit: Option<&str>,
    require_clean: bool,
) -> IdeResult<bool> {
    if !cwd.exists() || !worktrees_dir.exists() {
        return Ok(false);
    }
    let canon_worktrees = dunce::canonicalize(worktrees_dir)?;
    let canon_cwd = dunce::canonicalize(cwd)?;
    if !canon_cwd.starts_with(&canon_worktrees) || canon_cwd == canon_worktrees {
        return Err(IdeError::invalid("refusing to clean worktree outside managed worktrees directory"));
    }
    let main_repo = repo_at(project_root)?;
    let wt_repo = repo_at(&canon_cwd)?;
    let canon_wt_root = dunce::canonicalize(wt_repo.root())?;
    if !canon_wt_root.starts_with(&canon_worktrees)
        || canon_wt_root == canon_worktrees
        || canon_wt_root.parent() != Some(canon_worktrees.as_path())
    {
        return Err(IdeError::invalid("worktree root does not match managed worktrees directory"));
    }
    let [git_dir, wt_common] = wt_repo.metadata_dirs()?;
    let [_, main_common] = main_repo.metadata_dirs()?;
    let canon_git_dir = dunce::canonicalize(&git_dir)?;
    let canon_wt_common = dunce::canonicalize(&wt_common)?;
    let canon_main_common = dunce::canonicalize(&main_common)?;
    if canon_git_dir == canon_wt_common || canon_wt_common != canon_main_common {
        return Err(IdeError::invalid("target checkout is not a linked worktree of this repository"));
    }
    let marker_bytes = std::fs::read(canon_git_dir.join(OWNERSHIP_MARKER))
        .map_err(|_| IdeError::invalid("refusing to remove worktree without OpenIDEA ownership marker"))?;
    let marker: WorktreeOwnership = serde_json::from_slice(&marker_bytes)
        .map_err(|_| IdeError::invalid("corrupt OpenIDEA worktree ownership marker"))?;
    let marker_root = dunce::canonicalize(&marker.worktree_root).unwrap_or(marker.worktree_root);
    if marker.owner != OWNERSHIP_TAG || marker.task_id != task_id || marker_root != canon_wt_root {
        return Err(IdeError::invalid("worktree ownership marker does not match task"));
    }

    if require_clean {
        let Some(base) = base_commit else {
            return Ok(false);
        };
        if wt_repo.head()?.1.as_deref() != Some(base) {
            return Ok(false);
        }
        // `status()` checks BOTH HEAD↔index (staged) and index↔worktree (unstaged + untracked).
        // Even a non-forced Git removal discards ignored entries (e.g. .env and local drafts).
        if !wt_repo.status()?.is_empty() || !wt_repo.ignored_files()?.is_empty() {
            return Ok(false);
        }
        if !wt_repo.diff_with_worktree(base)?.is_empty() {
            return Ok(false);
        }
        return finish_owned_removal(main_repo.remove_worktree(&canon_wt_root, false), &canon_git_dir, &canon_wt_root);
    }

    finish_owned_removal(main_repo.remove_worktree(&canon_wt_root, true), &canon_git_dir, &canon_wt_root)
}

/// Git unregisters a worktree even when it cannot delete all of its folder (a process holds a file
/// open on Windows). The folder was verified as this task's above, so its deletion is retried
/// instead of leaving an unregistered checkout that no later removal can verify.
fn finish_owned_removal(removed: IdeResult<()>, git_dir: &Path, root: &Path) -> IdeResult<bool> {
    match removed {
        Err(e) if git_dir.exists() => Err(e),
        _ => retrying(REMOVE_ATTEMPTS, REMOVE_PAUSE, || std::fs::remove_dir_all(root))
            .map(|()| true)
            .map_err(|e| IdeError::internal(format!("{}: {e}", root.display()))),
    }
}

/// On Windows a folder can't be deleted while a process still has a file in it open
/// (os error 32): an agent's helper that outlived it, an antivirus scan, the search indexer.
/// Those let go within moments, so removing is retried for a few seconds.
const REMOVE_ATTEMPTS: u32 = 10;

const REMOVE_PAUSE: Duration = Duration::from_millis(300);

fn retrying(attempts: u32, pause: Duration, mut op: impl FnMut() -> std::io::Result<()>) -> std::io::Result<()> {
    for _ in 1..attempts {
        match op() {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => std::thread::sleep(pause),
            _ => return Ok(()),
        }
    }
    match op() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Files under `cwd` that differ from `base` (untracked files included), with line counts.
/// Outside a repository there is nothing to compare against: no changes.
pub(crate) fn changes(cwd: &Path, base: &str) -> IdeResult<Vec<AgentChange>> {
    let Some(repo) = discover(cwd)? else { return Ok(Vec::new()) };
    let root = repo.root().to_path_buf();
    let stats: std::collections::HashMap<String, (u32, u32)> =
        repo.numstat_with_worktree(base)?.into_iter().map(|(p, a, r)| (p, (a, r))).collect();
    let stat = |rel: &str| stats.get(rel).copied().unwrap_or((0, 0));
    let mut out: Vec<AgentChange> = repo
        .diff_with_worktree(base)?
        .into_iter()
        .map(|f| {
            let (added, removed) = stat(&f.path);
            AgentChange {
                path: IpcPath(root.join(&f.path)),
                rel_path: f.path,
                kind: f.kind,
                added,
                removed,
                old_path: f.old_path,
                repo: None,
            }
        })
        .collect();
    let tracked: std::collections::HashSet<String> = out.iter().map(|c| c.rel_path.clone()).collect();
    for s in repo.status()? {
        if s.unstaged == Some(ChangeKind::Untracked) && !tracked.contains(&s.rel_path) {
            out.push(added(s.path, s.rel_path));
        }
    }
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(out)
}

/// Files renamed since `rev`, by their new repository-relative path: the old path, as a deletion
/// to roll back along with the rename.
fn rename_sources(cwd: &Path, rev: &str) -> IdeResult<BTreeMap<String, AgentChange>> {
    if spans_repos(cwd) {
        return Ok(BTreeMap::new());
    }
    let Some(repo) = discover(cwd)? else { return Ok(BTreeMap::new()) };
    let root = repo.root().to_path_buf();
    Ok(repo
        .diff_with_worktree(rev)?
        .into_iter()
        .filter_map(|f| {
            let old = f.old_path.filter(|old| *old != f.path)?;
            let source = AgentChange {
                path: IpcPath(root.join(&old)),
                rel_path: old,
                kind: ChangeKind::Deleted,
                added: 0,
                removed: 0,
                old_path: None,
                repo: None,
            };
            Some((f.path, source))
        })
        .collect())
}

fn added(path: IpcPath, rel_path: String) -> AgentChange {
    let added = std::fs::read_to_string(&*path).map_or(0, |t| t.lines().count() as u32);
    AgentChange { path, rel_path, kind: ChangeKind::Added, added, removed: 0, old_path: None, repo: None }
}

/// The commits from `base` (exclusive) to `head` (inclusive) in `cwd`, newest first, each
/// with the files it changed against its first parent and their line counts.
pub(crate) fn commits(cwd: &Path, base: &str, head: &str) -> IdeResult<Vec<AgentCommit>> {
    if base == head {
        return Ok(Vec::new());
    }
    let Some(repo) = discover(cwd)? else { return Ok(Vec::new()) };
    let root = repo.root().to_path_buf();
    let query = LogQuery { range: Some(format!("{base}..{head}")), ..LogQuery::default() };
    let mut out = Vec::new();
    for commit in repo.log(&query)? {
        let parent = commit.parents.first().cloned();
        // A root commit has no parent to count lines against; its files still show.
        let stats: std::collections::HashMap<String, (u32, u32)> = match &parent {
            Some(parent) => repo
                .diff_numstat(parent, &commit.id, &[])?
                .into_iter()
                .map(|s| (s.path, (s.added, s.removed)))
                .collect(),
            None => std::collections::HashMap::new(),
        };
        let mut files: Vec<AgentChange> = repo
            .commit_files(&commit.id)?
            .into_iter()
            .map(|f| {
                let (added, removed) = stats.get(&f.path).copied().unwrap_or((0, 0));
                AgentChange {
                    path: IpcPath(root.join(&f.path)),
                    rel_path: f.path,
                    kind: f.kind,
                    added,
                    removed,
                    old_path: f.old_path,
                    repo: None,
                }
            })
            .collect();
        files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
        out.push(AgentCommit {
            id: commit.id,
            short_id: commit.short_id,
            summary: commit.summary,
            message: commit.message,
            time_ms: commit.time_ms,
            parent,
            files,
        });
    }
    Ok(out)
}
