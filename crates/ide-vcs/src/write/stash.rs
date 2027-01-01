//! Stashes.

use super::check_rev;
use crate::api::Repo;
use crate::cli;
use crate::cli::run;

use ide_core::{IdeError, IdeResult};

use std::path::PathBuf;

pub(crate) fn stash_push(
    r: &Repo,
    message: Option<&str>,
    include_untracked: bool,
    keep_index: bool,
    paths: &[PathBuf],
) -> IdeResult<()> {
    let rel = r.rel_paths(paths)?;
    // Literal pathspecs only for the chosen files: git's whole-tree stash passes itself `:/`,
    // which a literal pathspec turns into a file of that name.
    let mut args = if rel.is_empty() { vec![] } else { vec!["--literal-pathspecs"] };
    args.extend(["stash", "push", "-q"]);
    if include_untracked {
        args.push("--include-untracked");
    }
    if keep_index {
        args.push("--keep-index");
    }
    if let Some(m) = message.filter(|m| !m.trim().is_empty()) {
        args.extend(["-m", m]);
    }
    if !rel.is_empty() {
        args.push("--");
        args.extend(rel.iter().map(String::as_str));
    }
    run(r.root(), &args, None).map(|_| ())
}

pub(crate) fn stash_apply(
    r: &Repo,
    spec: &str,
    pop: bool,
    reinstate_index: bool,
) -> IdeResult<crate::model::commit::StashApplyOutcome> {
    let spec = check_rev(spec.trim())?;
    let mut args = vec!["stash", if pop { "pop" } else { "apply" }, "-q"];
    if reinstate_index {
        args.push("--index");
    }
    args.push(spec);
    crate::commit::conflict_resolution::run_manual_unstash(r, &args)
}

pub(crate) fn stash_branch(r: &Repo, spec: &str, branch: &str) -> IdeResult<crate::model::commit::StashApplyOutcome> {
    let spec = check_rev(spec.trim())?;
    let branch = branch.trim();
    let valid = !branch.is_empty()
        && !branch.starts_with('-')
        && cli::run_raw(r.root(), &["check-ref-format", "--branch", branch], None)?.code == Some(0);
    if !valid {
        return Err(IdeError::invalid(format!("'{branch}' is not a valid branch name")));
    }
    crate::commit::conflict_resolution::run_manual_unstash(r, &["stash", "branch", branch, spec])
}

pub(crate) fn stash_drop(r: &Repo, index: u32) -> IdeResult<()> {
    let spec = format!("stash@{{{index}}}");
    run(r.root(), &["stash", "drop", "-q", &spec], None).map(|_| ())
}

/// Linked worktrees have different indexes but share this stash reflog.
pub(crate) fn lock_stashes(r: &Repo) -> IdeResult<std::fs::File> {
    let [_, common_dir] = r.metadata_dirs()?;
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(common_dir.join("openidea-stash.lock"))?;
    lock.lock()?;
    Ok(lock)
}

pub(crate) fn selected_stash_index(r: &Repo, selected: &crate::model::commit::Stash) -> IdeResult<Option<u32>> {
    let entries = r.stashes()?;
    let mut matching = entries.iter().filter(|entry| entry.same_entry(selected)).map(|entry| entry.index);
    let index = matching.next();
    if matching.next().is_some() {
        return Err(IdeError::invalid("The selected stash is ambiguous because the stash list changed"));
    }
    Ok(index)
}

fn require_stash_index(r: &Repo, stash: &crate::model::commit::Stash) -> IdeResult<u32> {
    selected_stash_index(r, stash)?.ok_or_else(|| IdeError::invalid("The selected stash is no longer available"))
}

pub(crate) fn drop_selected_stash(r: &Repo, stash: &crate::model::commit::Stash) -> IdeResult<u32> {
    let _stash_lock = lock_stashes(r)?;
    let index = require_stash_index(r, stash)?;
    stash_drop(r, index)?;
    Ok(index)
}

pub(crate) fn drop_restored_stash(r: &Repo, stash: &crate::model::commit::Stash) -> IdeResult<()> {
    let drop_entry = || {
        if let Some(index) = selected_stash_index(r, stash)? {
            stash_drop(r, index)?;
        }
        Ok::<_, IdeError>(())
    };
    drop_entry().map_err(|error| {
        IdeError::invalid(format!("Stash changes were restored, but the stash entry could not be dropped: {error}"))
    })
}

pub(crate) fn unstash_selected(
    r: &Repo,
    stash: &crate::model::commit::Stash,
    pop: bool,
    reinstate_index: bool,
    branch: Option<&str>,
) -> IdeResult<crate::model::commit::StashApplyResult> {
    let _stash_lock = lock_stashes(r)?;
    let index = require_stash_index(r, stash)?;
    // Git resolves an index again when a pop finishes. Use the saved commit for the
    // restore, then look up the entry again before removing it.
    let outcome = match branch {
        Some(name) => stash_branch(r, &stash.id, name),
        None => stash_apply(r, &stash.id, false, reinstate_index),
    }?;
    if outcome == crate::model::commit::StashApplyOutcome::Done && (pop || branch.is_some()) {
        drop_restored_stash(r, stash)?;
    }
    Ok(crate::model::commit::StashApplyResult { index, outcome })
}
