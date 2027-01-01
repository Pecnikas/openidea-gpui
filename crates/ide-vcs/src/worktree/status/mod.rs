//! Working tree status via gitoxide (parallel index refresh + dirwalk).

mod budget;
mod folding;
mod git;
mod in_process;
mod line_endings;
#[cfg(test)]
mod tests;

use crate::api::Repo;
use crate::model::status::{ChangeKind, FileStatus};
use budget::{STATUS_FLIGHTS, StatusFlightKey};
use folding::{DiskSpelling, fold_into, untracked_folders};
use git::{cli_status_cancellable, cli_status_paths, read_only};
use ide_core::error::ErrorKind;
use ide_core::ignored::IgnoredNames;
use ide_core::{CancellationToken, IdeError, IdeResult};
use in_process::{gix_entries, gix_status_cancellable};
pub(crate) use line_endings::LineEndingCache;
use line_endings::drop_line_ending_only;
use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::Ordering;

#[derive(Default)]
struct Entry {
    staged: Option<ChangeKind>,
    unstaged: Option<ChangeKind>,
    renamed_from: Option<String>,
}

pub(crate) fn status(r: &Repo) -> IdeResult<Vec<FileStatus>> {
    status_cancellable(r, None)
}

pub(crate) fn status_cancellable(r: &Repo, cancel: Option<&CancellationToken>) -> IdeResult<Vec<FileStatus>> {
    r.check_valid()?;
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(IdeError::cancelled());
    }
    let ignored = r.ignored.read().unwrap_or_else(|p| p.into_inner()).clone();
    let cli_mode = r.cli_status.load(Ordering::Acquire);
    let key = StatusFlightKey {
        git_dir: r.git_dir.clone(),
        ignored: ignored.clone(),
        cli_status: cli_mode,
        execution_allowed: crate::cli::execution::execution_allowed(),
    };
    STATUS_FLIGHTS.run(key, cancel, |flight_cancel| status_uncached(r, &ignored, cli_mode, flight_cancel))
}

fn status_uncached(
    r: &Repo,
    ignored: &IgnoredNames,
    cli_mode: bool,
    cancel: Option<&CancellationToken>,
) -> IdeResult<Vec<FileStatus>> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(IdeError::cancelled());
    }
    // gitoxide stops at the first IO error (a directory it may not read), where git warns
    // and lists the rest: git answers then.
    let entries = if cli_mode {
        cli_status_cancellable(r, ignored, cancel)?
    } else {
        gix_status_cancellable(r, ignored, cancel).or_else(|e| {
            if r.is_stale() || e.kind == ErrorKind::Cancelled || cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(if cancel.is_some_and(CancellationToken::is_cancelled) {
                    IdeError::cancelled()
                } else {
                    e
                });
            }
            tracing::debug!("status via gitoxide failed, asking git: {}", e.message);
            cli_status_cancellable(r, ignored, cancel)
        })?
    };
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(IdeError::cancelled());
    }
    *r.untracked_folders.write().unwrap_or_else(|p| p.into_inner()) = untracked_folders(&entries);
    let (map, conflicts) = entries;
    Ok(drop_line_ending_only(r, collect(r, ignored, map, conflicts), cancel))
}

/// Git-ignored working-tree entries, with ignored directories reported as one entry each.
pub(crate) fn ignored_files(r: &Repo) -> IdeResult<Vec<FileStatus>> {
    r.check_valid()?;
    let ignored = r.ignored.read().unwrap_or_else(|p| p.into_inner()).clone();
    let overrides = crate::cli::filter_overrides(r.root(), &ide_core::CancellationToken::new())?;
    let mut args: Vec<&str> = overrides.iter().map(String::as_str).collect();
    args.extend([
        "status",
        "--porcelain=v2",
        "-z",
        "--untracked-files=normal",
        "--ignored=matching",
        "--no-renames",
        "--ignore-submodules=all",
    ]);
    let output = crate::cli::run_env(r.root(), &args, None, &read_only())?;
    Ok(output
        .stdout
        .split(|b| *b == 0)
        .filter_map(|record| std::str::from_utf8(record.strip_prefix(b"! ")?).ok())
        .filter(|rel| !rel.is_empty() && !ignored.is_ignored_path(rel))
        .map(|rel| FileStatus {
            path: r.abs_path(rel).into(),
            rel_path: rel.into(),
            staged: None,
            unstaged: Some(ChangeKind::Ignored),
            renamed_from: None,
            dir: rel.ends_with('/'),
        })
        .collect())
}

/// Status of `paths` only (repository-relative, `/`-separated): the dirty-scope refresh.
///
/// A watcher batch touches a few files, and the full status walks the whole tree; git's own
/// pathspec filtering keeps that batch proportional to what changed. An empty list is the
/// full status, so a caller that lost the paths still gets a correct answer.
///
/// Answered in process like the full read: starting `git` for a handful of paths costs more
/// than the status itself (a process is ~180 ms on Windows, where the walk of one path is
/// under 20 ms). Scoped reads leave the index untouched. Restricted Mode keeps asking git
/// with repository clean/process filters disabled. Git also answers when the in-process
/// read fails, as for the full read.
pub(crate) fn status_paths(r: &Repo, paths: &[String]) -> IdeResult<Vec<FileStatus>> {
    status_paths_cancellable(r, paths, None)
}

pub(crate) fn status_paths_cancellable(
    r: &Repo,
    paths: &[String],
    cancel: Option<&CancellationToken>,
) -> IdeResult<Vec<FileStatus>> {
    r.check_valid()?;
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(IdeError::cancelled());
    }
    // Pathspecs always take `/`, and a path that *is* the repository root names everything: both
    // matter, because `Repo::status_paths` hands over paths as the platform spells them.
    let patterns: Vec<String> =
        paths.iter().map(|path| path.replace('\\', "/")).filter(|path| !path.is_empty()).collect();
    if patterns.is_empty() {
        return status_cancellable(r, cancel);
    }
    let ignored = r.ignored.read().unwrap_or_else(|p| p.into_inner()).clone();
    let mut entries = if !crate::cli::execution::execution_allowed() || r.cli_status.load(Ordering::Acquire) {
        cli_status_paths(r, &ignored, &patterns, cancel)?
    } else {
        gix_entries(r, &ignored, &patterns, cancel).or_else(|e| {
            if r.is_stale() || e.kind == ErrorKind::Cancelled || cancel.is_some_and(CancellationToken::is_cancelled) {
                return Err(if cancel.is_some_and(CancellationToken::is_cancelled) {
                    IdeError::cancelled()
                } else {
                    e
                });
            }
            tracing::debug!("scoped status via gitoxide failed, asking git: {}", e.message);
            cli_status_paths(r, &ignored, &patterns, cancel)
        })?
    };
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(IdeError::cancelled());
    }
    fold_into(&r.untracked_folders.read().unwrap_or_else(|p| p.into_inner()), &mut entries);
    let (map, conflicts) = entries;
    Ok(drop_line_ending_only(r, collect(r, &ignored, map, conflicts), cancel))
}

fn collect(
    r: &Repo,
    ignored: &IgnoredNames,
    map: BTreeMap<String, Entry>,
    conflicts: HashSet<String>,
) -> Vec<FileStatus> {
    let mut disk = r.gix().ok().and_then(|repo| DiskSpelling::new(&repo));
    map.into_iter()
        .filter(|(_, e)| e.staged.is_some() || e.unstaged.is_some())
        // Ignored names mean "the IDE treats these as nonexistent": hide their tracked
        // changes too, not just untracked hits above. Conflicts stay visible so merges
        // cannot stall on a file the user cannot see.
        .filter(|(rel, _)| conflicts.contains(rel) || !ignored.is_ignored_path(rel))
        .map(|(rel, mut e)| {
            if conflicts.contains(&rel) {
                e.staged = None;
                e.renamed_from = None;
                e.unstaged = Some(ChangeKind::Conflicted);
            }
            let untracked = e.unstaged == Some(ChangeKind::Untracked);
            let path = disk.as_mut().and_then(|disk| disk.spell(r.root(), &rel, untracked));
            FileStatus {
                path: r.abs_path(path.as_deref().unwrap_or(&rel)).into(),
                rel_path: rel,
                staged: e.staged,
                unstaged: e.unstaged,
                renamed_from: e.renamed_from,
                dir: false,
            }
        })
        .collect()
}

/// How a staged deletion and addition pair up into the rename status reports as `renamed_from`.
pub(crate) fn staged_renames() -> gix::status::tree_index::TrackRenames {
    gix::status::tree_index::TrackRenames::Given(gix::diff::Rewrites::default())
}
