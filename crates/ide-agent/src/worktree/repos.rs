//! The repositories of a checkout: its own and those nested in it.

use super::{added, changes};
use crate::model::AgentChange;
use crate::worktree::turn::TurnStart;
use ide_core::{IdeError, IdeResult, IpcPath};
use ide_vcs::Repo;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The repository of `path`, free to execute: the host runs every agent command that
/// reaches a repository only in a trusted project.
pub(super) fn discover(path: &Path) -> IdeResult<Option<Repo>> {
    let repo = Repo::discover(path)?;
    if let Some(repo) = &repo {
        repo.set_execution_allowed(true);
        #[cfg(test)]
        cli_status(repo);
    }
    Ok(repo)
}

/// Checkouts whose status a test wants read by the manager's git executable.
#[cfg(test)]
pub(crate) static CLI_STATUS: parking_lot::Mutex<Vec<PathBuf>> = parking_lot::Mutex::new(Vec::new());

#[cfg(test)]
fn cli_status(repo: &Repo) {
    if CLI_STATUS.lock().iter().any(|root| root == repo.root()) {
        repo.set_cli_status(true);
        repo.set_execution_allowed(true);
    }
}

/// The repositories of a project with nested ones (an own `.git` under the project root, not a
/// submodule), with the folder their files are named from: the root of the repository holding
/// `cwd`, else `cwd`. `None` when only the repository holding `cwd` (if any) is there.
/// Repositories in folders the outer one ignores are left out, as their files are.
pub(super) fn nested_repos(cwd: &Path) -> IdeResult<Option<(PathBuf, Vec<Repo>)>> {
    let Ok(cwd) = dunce::canonicalize(cwd) else { return Ok(None) };
    let found = ide_vcs::Repos::discover_unignored(&cwd, &|_| false)?;
    if found.all().iter().all(|r| cwd.starts_with(r.root())) {
        return Ok(None);
    }
    let base = found.all().iter().map(|r| r.root()).filter(|r| cwd.starts_with(r)).max().unwrap_or(&cwd).to_path_buf();
    let mut repos = Vec::new();
    for r in found.all() {
        repos.extend(discover(r.root())?);
    }
    Ok(Some((base, repos)))
}

/// Whether the project at `cwd` holds repositories nested in it: its changes are each one's.
pub(crate) fn spans_repos(cwd: &Path) -> bool {
    nested_repos(cwd).is_ok_and(|r| r.is_some())
}

/// The repositories a turn's files are in, and the folder those files are named from.
pub(crate) struct TurnRepos {
    pub base: PathBuf,
    pub repos: Vec<Repo>,
    /// The project holds nested repositories: each one's `HEAD` is recorded on its own.
    pub(super) nested: bool,
}

impl TurnRepos {
    pub(crate) fn of(cwd: &Path) -> IdeResult<Option<Self>> {
        if let Some((base, repos)) = nested_repos(cwd)? {
            return Ok(Some(Self { base, repos, nested: true }));
        }
        Ok(discover(cwd)?.map(|repo| Self { base: repo.root().to_path_buf(), repos: vec![repo], nested: false }))
    }

    /// The innermost repository holding `path`.
    pub(crate) fn owner(&self, path: &Path) -> Option<&Repo> {
        owning_repo(&self.repos, path)
    }

    /// `repo`'s `HEAD` as the turn `start` began.
    pub(super) fn head_then<'a>(&self, start: &'a TurnStart, repo: &Repo) -> Option<&'a str> {
        if self.nested { start.heads.get(&root_key(repo.root())) } else { start.head.as_ref() }.map(String::as_str)
    }
}

/// The canonical folder that names of changed files in `cwd` start from.
pub(crate) fn checkout_root(cwd: &Path) -> PathBuf {
    let base = TurnRepos::of(cwd).ok().flatten().map_or_else(|| cwd.to_path_buf(), |at| at.base);
    dunce::canonicalize(&base).unwrap_or(base)
}

pub(super) fn root_key(root: &Path) -> String {
    root.to_string_lossy().into_owned()
}

fn owning_repo<'a>(repos: &'a [Repo], path: &Path) -> Option<&'a Repo> {
    repos.iter().filter(|r| path.starts_with(r.root())).max_by_key(|r| r.root().as_os_str().len())
}

/// `path` as a task in `base` names it, if it is not in a repository nested below `repo` (that
/// one lists it itself; to `repo` its folder is untracked).
pub(super) fn nested_rel(base: &Path, repo: &Repo, roots: &[PathBuf], path: &Path) -> Option<String> {
    let rel = path.strip_prefix(base).ok()?;
    if path.is_dir()
        || roots.iter().any(|n| n.as_path() != repo.root() && n.starts_with(repo.root()) && path.starts_with(n))
    {
        return None;
    }
    Some(rel.to_string_lossy().replace('\\', "/"))
}

/// The uncommitted changes in every repository of the project, against each one's `HEAD`.
pub(super) fn nested_changes(
    base: &Path,
    repos: &[Repo],
    touched: Option<&BTreeSet<String>>,
) -> IdeResult<Vec<AgentChange>> {
    let roots: Vec<PathBuf> = repos.iter().map(|r| r.root().to_path_buf()).collect();
    // Match deletions too: find the owner by path components, not by opening the file.
    // Display paths use slash separators and lossy Unicode (see nested_rel). If a checkout's
    // name cannot round-trip from that representation, keep the full-read fallback.
    let owners = touched
        .filter(|_| {
            roots.iter().all(|root| {
                root.strip_prefix(base).is_ok_and(|rel| base.join(rel.to_string_lossy().replace('\\', "/")) == *root)
            })
        })
        .map(|paths| {
            paths.iter().filter_map(|rel| owning_repo(repos, &base.join(rel)).map(Repo::root)).collect::<BTreeSet<_>>()
        });
    let mut out: Vec<AgentChange> = Vec::new();
    for repo in repos {
        if owners.as_ref().is_some_and(|owners| !owners.contains(repo.root())) {
            continue;
        }
        let listed = match repo.head()?.1 {
            Some(head) => changes(repo.root(), &head)?,
            None => {
                repo.status()?.into_iter().filter(|s| s.path.is_file()).map(|s| added(s.path, s.rel_path)).collect()
            }
        };
        for mut c in listed {
            let Some(rel) = nested_rel(base, repo, &roots, &c.path.0) else { continue };
            if out.iter().any(|o| o.path == c.path) {
                continue;
            }
            c.rel_path = rel;
            c.old_path = None;
            c.repo = Some(IpcPath(repo.root().to_path_buf()));
            out.push(c);
        }
    }
    out.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(out)
}

pub(super) fn repo_at(path: &Path) -> IdeResult<Repo> {
    discover(path)?.ok_or_else(|| IdeError::unavailable(format!("{} is not in a git repository", path.display())))
}

/// The current branch (or commit when detached) and its commit.
pub(crate) fn head_of(path: &Path) -> IdeResult<(String, String)> {
    let info = repo_at(path)?.branch_info()?;
    let commit = info.head_commit.ok_or_else(|| IdeError::unavailable("the repository has no commits yet"))?;
    Ok((info.head.unwrap_or_else(|| commit.clone()), commit))
}
