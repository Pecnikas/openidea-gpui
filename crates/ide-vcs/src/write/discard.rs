//! Throwing local changes away.

use crate::api::Repo;
use crate::repo::gx;
use crate::worktree::case_rename;
use crate::write::blame::run_paths;
use crate::write::index::unmerged_paths;
use gix::bstr::BStr;
use ide_core::IdeResult;
use std::path::PathBuf;

/// Rolls conflicted files back to HEAD (index and working tree), which also resolves
/// them; files absent from HEAD (added by the other side) are removed.
fn discard_unmerged(r: &Repo, rel: &[String]) -> IdeResult<()> {
    let unmerged = unmerged_paths(r)?;
    let hit: Vec<String> = unmerged
        .into_iter()
        .filter(|u| rel.iter().any(|p| p == "." || p == u || u.starts_with(&format!("{}/", p.trim_end_matches('/')))))
        .collect();
    if hit.is_empty() {
        return Ok(());
    }
    let (in_head, added): (Vec<String>, Vec<String>) = {
        let repo = r.gix()?;
        let mut in_head = Vec::new();
        let mut added = Vec::new();
        for p in hit {
            if r.has_head()? && crate::repo::blob_at(&repo, &p, "HEAD")?.is_some() {
                in_head.push(p);
            } else {
                added.push(p);
            }
        }
        (in_head, added)
    };
    run_paths(r, &["restore", "--source=HEAD", "--staged", "--worktree"], &in_head)?;
    run_paths(r, &["rm", "--cached", "-f", "-q", "--ignore-unmatch"], &added)?;
    for p in &added {
        let abs = r.abs_path(p);
        if abs.is_file() || abs.is_symlink() {
            std::fs::remove_file(&abs)?;
        }
    }
    Ok(())
}

pub(crate) fn discard(r: &Repo, paths: &[PathBuf]) -> IdeResult<()> {
    let rel = r.rel_paths(paths)?;
    // `git restore --worktree` refuses unmerged paths: roll those back to HEAD first.
    discard_unmerged(r, &rel)?;
    let (mut tracked, mut untracked, mut submodules) = (Vec::new(), Vec::new(), Vec::new());
    {
        let repo = r.gix()?;
        let index = repo.index_or_empty().map_err(gx)?;
        for p in rel {
            let exact = index.entry_index_by_path(BStr::new(p.as_bytes())).ok().map(|i| &index.entries()[i]);
            let dir_prefix = if p == "." { String::new() } else { format!("{}/", p.trim_end_matches('/')) };
            let children = index.prefixed_entries(BStr::new(dir_prefix.as_bytes()));
            if let Some(entry) = exact {
                if entry.mode.is_submodule() {
                    submodules.push(p);
                } else {
                    tracked.push(p);
                }
            } else if r.abs_path(&p).is_dir() {
                if let Some(children) = children {
                    submodules
                        .extend(children.iter().filter(|e| e.mode.is_submodule()).map(|e| e.path(&index).to_string()));
                    tracked.push(p.clone());
                }
                untracked.push(p);
            } else {
                untracked.push(p);
            }
        }
    }
    // Git leaves a file that has its content alone, so its old name would not come back.
    for rename in case_rename::unstaged(r, paths)? {
        let file = r.abs_path(&rename.new);
        if tracked.contains(&rename.old) && (file.is_file() || file.is_symlink()) {
            rename.remove_file(r)?;
        }
    }
    run_paths(r, &["restore", "--worktree"], &tracked)?;
    // A plain restore leaves a submodule alone. This one checks out the commit the index
    // records there and restores its tracked files, keeping its untracked ones.
    if crate::cli::execution::execution_allowed() {
        run_paths(r, &["restore", "--recurse-submodules", "--worktree"], &submodules)?;
    }
    if !untracked.is_empty() {
        // `git clean` keeps ignored files and refuses paths outside the worktree.
        run_paths(r, &["clean", "-f", "-d", "-q"], &untracked)?;
        // An explicitly named untracked file that clean skipped (e.g. ignored) is still removed.
        for p in &untracked {
            let abs = r.abs_path(p);
            if abs.is_file() || abs.is_symlink() {
                std::fs::remove_file(&abs)?;
            }
        }
    }
    Ok(())
}
