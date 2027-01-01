//! Moving a worktree's changes into the project's checkout.

use crate::model::AgentChange;
use crate::worktree::changes::{crlf_to_lf, existing, same_file};
use crate::worktree::repos::{discover, repo_at};
use ide_core::IdeResult;
use ide_vcs::Repo;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One side of an Accept (the task's worktree or the checkout): where its files really are, and
/// git's own folders for it.
pub(super) struct Confined {
    root: PathBuf,
    metadata: Vec<PathBuf>,
}

impl Confined {
    pub(super) fn new(root: &Path, repo: Option<&Repo>) -> IdeResult<Self> {
        let metadata = match repo {
            Some(repo) => repo.metadata_dirs()?.iter().map(|d| ide_core::real_path::resolve_real(d)).collect(),
            None => Vec::new(),
        };
        Ok(Self { root: dunce::canonicalize(root)?, metadata })
    }

    /// Whether `rel` may be read or written here: it doesn't name git's metadata under any
    /// spelling (case, trailing dots or spaces, stream suffixes, short names), stays in the tree
    /// once links are followed, and isn't a link itself.
    pub(super) fn allows(&self, rel: &str) -> bool {
        use ide_core::real_path::{names_git_dir, reaches_git_dir, resolve_real};
        let path = self.root.join(rel);
        if names_git_dir(Path::new(rel)) || path.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
            return false;
        }
        let real = resolve_real(&path);
        real.starts_with(&self.root)
            && !reaches_git_dir(&self.root, &real)
            && !self.metadata.iter().any(|dir| real.starts_with(dir))
    }
}

/// Copies the task's `changes` (against `base`) from the worktree `cwd` into the
/// local checkout `root`, uncommitted: the user reviews and commits them with the
/// VCS tools. Files the checkout changed itself are left alone and reported, so
/// accepting never destroys the user's own edits. Returns accepted and skipped paths.
pub(crate) fn accept(
    root: &Path,
    cwd: &Path,
    base: &str,
    changes: &[AgentChange],
) -> IdeResult<crate::AgentAcceptOutcome> {
    let repo = repo_at(cwd)?;
    // Change paths are repository-relative, and the task's project may be a folder inside it.
    let local = discover(root)?;
    let local_root = local.as_ref().map_or_else(|| root.to_path_buf(), |r| r.root().to_path_buf());
    // Paths come from what the agent left in its worktree: neither side may lead into git's own
    // files or out through a link.
    let task_side = Confined::new(repo.root(), Some(&repo))?;
    let checkout_side = Confined::new(&local_root, local.as_ref())?;
    let copyable = |rel: &str| task_side.allows(rel) && checkout_side.allows(rel);
    let renamed_from: BTreeMap<String, String> =
        repo.diff_with_worktree(base)?.into_iter().filter_map(|f| Some((f.path, f.old_path?))).collect();
    // The task's version of one path of the checkout (`Some(None)`: absent there), or `None` when
    // the checkout changed it itself.
    let target = |rel: &str| -> IdeResult<Option<Option<Vec<u8>>>> {
        let in_task = repo.root().join(rel);
        let current = std::fs::read(&in_task).ok();
        // A file there that can't be read is the checkout's own: never written over.
        let Some(local_bytes) = existing(&local_root.join(rel)) else { return Ok(None) };
        if local_bytes == current {
            return Ok(Some(current));
        }
        let base_bytes = repo.file_bytes_at(&in_task, Some(base))?;
        // The checkout may hold the committed LF text with CRLF line ends (`core.autocrlf`).
        let unchanged = match (&local_bytes, &base_bytes) {
            (Some(now), Some(at_base)) => now == at_base || crlf_to_lf(now) == *at_base,
            (now, at_base) => now == at_base,
        };
        Ok(unchanged.then_some(current))
    };
    // Puts `bytes` (`None`: nothing) at `rel` of the checkout.
    let write = |rel: &str, bytes: Option<Vec<u8>>| -> IdeResult<()> {
        let local = local_root.join(rel);
        if std::fs::read(&local).ok() == bytes {
            return Ok(());
        }
        match bytes {
            Some(bytes) => {
                if let Some(parent) = local.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&local, bytes)?;
            }
            None => match std::fs::remove_file(&local) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            },
        }
        Ok(())
    };
    // Brings one path of the checkout to the task's version, unless the checkout changed it itself.
    let apply = |rel: &str| -> IdeResult<bool> {
        let Some(bytes) = target(rel)? else { return Ok(false) };
        write(rel, bytes)?;
        Ok(true)
    };
    let mut accepted = Vec::with_capacity(changes.len());
    let mut skipped = Vec::new();
    let skip = |path: &str| crate::AgentAcceptSkipped {
        path: path.to_owned(),
        reason: "the checkout has changes of its own to it; accept it by hand".to_owned(),
    };
    let refuse = |path: &str| crate::AgentAcceptSkipped {
        path: path.to_owned(),
        reason: "it leads into git's own files or through a link, so it is not copied".to_owned(),
    };
    for change in changes {
        let old = renamed_from.get(&change.rel_path);
        if !copyable(&change.rel_path) {
            skipped.push(refuse(&change.rel_path));
            continue;
        }
        if let Some(old) = old.filter(|old| !copyable(old)) {
            skipped.push(refuse(old));
            continue;
        }
        // A case-only rename (`a.txt` → `A.txt`). Where the disk resolves both
        // spellings to one file it is renamed in place and `apply` then refreshes
        // the content. On a case-sensitive disk the two names are different files:
        // both are checked before either changes — the old one must be the file the
        // checkout had, the new one absent or already the task's — then the task's
        // version lands at the new name before the old one goes.
        let case_only =
            old.is_some_and(|o| o != &change.rel_path && o.to_lowercase() == change.rel_path.to_lowercase());
        if case_only {
            let old = old.expect("case_only implies a rename source");
            let (old_path, new_path) = (local_root.join(old), local_root.join(&change.rel_path));
            if same_file(&old_path, &new_path) {
                std::fs::rename(&old_path, &new_path)?;
            } else {
                let Some(old_target) = target(old)? else {
                    skipped.push(skip(old));
                    continue;
                };
                let task_bytes = std::fs::read(repo.root().join(&change.rel_path)).ok();
                let at_new = existing(&new_path);
                if at_new.as_ref().is_none_or(|at_new| at_new.is_some() && *at_new != task_bytes) {
                    skipped.push(skip(&change.rel_path));
                    continue;
                }
                write(&change.rel_path, task_bytes)?;
                write(old, old_target)?;
                accepted.push(change.rel_path.clone());
                continue;
            }
        }
        if !apply(&change.rel_path)? {
            skipped.push(skip(&change.rel_path));
            continue;
        }
        accepted.push(change.rel_path.clone());
        // A rename also takes the file away from its old path (a case-only rename
        // is handled above).
        if !case_only
            && let Some(old) = old
            && !apply(old)?
        {
            skipped.push(skip(old));
        }
    }
    Ok(crate::AgentAcceptOutcome { accepted, skipped })
}
