//! Status read in-process.

use super::{Entry, staged_renames};
use crate::api::Repo;
use crate::model::status::ChangeKind;
use crate::repo::{gx, to_string};
use crate::worktree::status::budget::{CancelBridge, STATUS_BUDGET};
use crate::worktree::status::folding::{Entries, UNTRACKED_LIMIT};
use crate::worktree::status::git::cli_entries;
#[cfg(windows)]
use crate::worktree::status::git::cli_status_paths;
#[cfg(test)]
use crate::worktree::status::line_endings::{BETWEEN_CHECK_AND_WRITE, BETWEEN_READ_AND_WRITE};
use gix::lock::acquire::Fail;
use gix::status::index_worktree::Item as WtItem;
use gix::status::plumbing::index_as_worktree::{Change as WtChange, EntryStatus};
use ide_core::ignored::IgnoredNames;
use ide_core::{CancellationToken, IdeError, IdeResult};
#[cfg(windows)]
use std::collections::HashMap;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

/// Stat checks for a work tree on a network share: mtime and size only.
///
/// A share's index is usually written by git on the server too, whose inode, owner and change
/// time never match what Windows reports for the same file (inode 0, creation time). Every
/// tracked file would then fail the stat check and be read in full to compare its content,
/// over the network, on each status; and the index written back would fail the same way for
/// git on the server.
pub(super) const NETWORK_STAT_CONFIG: [(&str, &str); 2] = [("core.checkStat", "minimal"), ("core.trustCTime", "false")];

pub(super) fn on_network(r: &Repo) -> bool {
    ide_core::network_path::is_network_path(r.root())
}

// The path alone cannot distinguish a mounted share from a local volume on macOS.
#[cfg(target_os = "macos")]
fn local_volume(root: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(root.as_os_str().as_bytes()) else { return false };
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: path is NUL-terminated and statfs initializes info on success.
    unsafe {
        libc::statfs(path.as_ptr(), info.as_mut_ptr()) == 0 && info.assume_init().f_flags & libc::MNT_LOCAL as u32 != 0
    }
}

#[cfg(test)]
pub(super) fn gix_status(r: &Repo, ignored: &IgnoredNames) -> IdeResult<Entries> {
    gix_status_cancellable(r, ignored, None)
}

pub(super) fn gix_status_cancellable(
    r: &Repo,
    ignored: &IgnoredNames,
    cancel: Option<&CancellationToken>,
) -> IdeResult<Entries> {
    gix_entries(r, ignored, &[], cancel)
}

/// Index↔working tree and tree↔index changes, limited to `patterns` (all paths when empty).
pub(super) fn gix_entries(
    r: &Repo,
    ignored: &IgnoredNames,
    patterns: &[String],
    cancel: Option<&CancellationToken>,
) -> IdeResult<Entries> {
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(IdeError::cancelled());
    }
    let mut repo = r.gix()?;
    if on_network(r) {
        use gix::config::tree::{Core, Key};
        let mut config = repo.config_snapshot_mut();
        let keys: [&'static dyn Key; 2] = [&Core::CHECK_STAT, &Core::TRUST_C_TIME];
        for (key, (_, value)) in keys.into_iter().zip(NETWORK_STAT_CONFIG) {
            if let Err(e) = config.set_value(key, value) {
                tracing::debug!("{}: {e}", key.logical_name());
            }
        }
        config.commit().map_err(gx)?;
    }
    let mut map: BTreeMap<String, Entry> = BTreeMap::new();
    let mut conflicts: HashSet<String> = HashSet::new();
    let mut untracked = 0;
    #[cfg(windows)]
    let mut junctions = behind_junctions(r, patterns);

    // Stamp before status can read the index: stamping after the load could capture
    // an external `git switch`, `add` or commit's new index and allow the stale
    // snapshot to overwrite it. A change between the stamp and the read only skips
    // one stat refresh, which is safe.
    let index_path = repo.index_path();
    let writeback_stamp = patterns.is_empty().then(|| crate::worktree::index_writes::stamp(&index_path));
    let index = current_index(&repo, &index_path)?;
    let mut platform = repo
        .status(gix::progress::Discard)
        .map_err(gx)?
        .untracked_files(gix::status::UntrackedFiles::Files)
        .index_worktree_rewrites(None)
        .index_worktree_submodules(gix::status::Submodule::AsConfigured { check_dirty: true })
        .tree_index_track_renames(staged_renames());

    // Keep the interrupt flag alive for the whole `iter` lifetime so `CancelBridge` can stop
    // in-flight `gix_status::dirwalk` and `gitoxide.in_parallel` threads promptly.
    let _interrupt_flag = cancel.map(CancelBridge::register_flag);
    if let Some(flag) = &_interrupt_flag {
        platform = platform.should_interrupt_owned(flag.clone());
    }

    // Bound total full-tree `gix` stat workers across the entire process so overlapping
    // multi-repo snapshots and `vcs_status` scans do not saturate the OS VFS lock.
    // Scoped pathspec reads stay fast and never queue behind a full-tree scan.
    let _budget_lease = if patterns.is_empty() {
        let index = match index {
            Some(index) => index,
            None => gix::worktree::IndexPersistedOrInMemory::Persisted(repo.index_or_empty().map_err(gx)?),
        };
        let entries = index.entries().len();
        let available = std::thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get);
        // `gix-status` chunks work at 500 entries per worker; small repos only need 1 slot.
        let desired = entries.div_ceil(500).max(1);
        let lease = STATUS_BUDGET.acquire(desired, cancel)?;
        #[cfg(target_os = "macos")]
        let apply_limit = (lease.stat_workers == 1 || entries > available.min(11)) && local_volume(r.root());
        #[cfg(not(target_os = "macos"))]
        let apply_limit = lease.stat_workers == 1 || entries > available.min(11);
        platform = platform.index(index).index_worktree_options_mut(|opts| {
            if apply_limit {
                opts.thread_limit = Some(lease.stat_workers);
            }
        });
        Some(lease)
    } else {
        if let Some(index) = index {
            platform = platform.index(index);
        }
        None
    };

    // Literal pathspecs, as the Git command line runs these with `--literal-pathspecs`: a `*`
    // or `[` in a file name names that file, not a pattern. A path naming a folder still
    // covers what is below it (gitoxide matches the prefix at a `/`).
    let pathspec: Vec<gix::bstr::BString> =
        patterns.iter().map(|pattern| format!(":(literal){pattern}").into()).collect();
    let mut iter = platform
        .into_iter(pathspec)
        .map_err(|e| if cancel.is_some_and(CancellationToken::is_cancelled) { IdeError::cancelled() } else { gx(e) })?;
    for item in iter.by_ref() {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(IdeError::cancelled());
        }
        let item = item.map_err(|e| {
            if cancel.is_some_and(CancellationToken::is_cancelled) { IdeError::cancelled() } else { gx(e) }
        })?;
        match item {
            gix::status::Item::IndexWorktree(wt) => match wt {
                WtItem::Modification { rela_path, status, .. } => {
                    let path = to_string(rela_path.as_ref());
                    let kind = match status {
                        EntryStatus::Conflict { .. } => {
                            conflicts.insert(path.clone());
                            ChangeKind::Conflicted
                        }
                        EntryStatus::Change(WtChange::Removed) => ChangeKind::Deleted,
                        EntryStatus::Change(WtChange::SubmoduleModification(sub))
                            if untracked_only(&repo, &rela_path, &sub)? =>
                        {
                            continue;
                        }
                        // `content_change` is `None` when only the executable bit changed:
                        // still a modification `git status` lists and `git commit` records.
                        EntryStatus::Change(_) => ChangeKind::Modified,
                        EntryStatus::IntentToAdd => ChangeKind::Added,
                        EntryStatus::NeedsUpdate(_) => continue,
                    };
                    map.entry(path).or_default().unstaged = Some(kind);
                }
                WtItem::DirectoryContents { entry, .. } => {
                    if entry.status != gix::dir::entry::Status::Untracked {
                        continue;
                    }
                    let mut path = to_string(entry.rela_path.as_ref());
                    if ignored.is_ignored_path(&path) {
                        continue;
                    }
                    #[cfg(windows)]
                    if entry.disk_kind == Some(gix::dir::entry::Kind::Symlink) && is_junction(&r.abs_path(&path)) {
                        if !ignored_as_directory(&repo, entry.rela_path.as_ref())? {
                            junctions.push(path);
                        }
                        continue;
                    }
                    if entry.disk_kind.is_some_and(|k| k.is_dir()) && !path.ends_with('/') {
                        path.push('/');
                    }
                    map.entry(path).or_default().unstaged = Some(ChangeKind::Untracked);
                    untracked += 1;
                    if untracked > UNTRACKED_LIMIT {
                        // Gitoxide walks an untracked folder to the end to name it, git only to its first file.
                        drop(iter);
                        return cli_entries(r, ignored, patterns, "normal", cancel);
                    }
                }
                WtItem::Rewrite { dirwalk_entry, .. } => {
                    // Rewrites are disabled for index↔worktree, but stay correct if git config enables them.
                    let path = to_string(dirwalk_entry.rela_path.as_ref());
                    map.entry(path).or_default().unstaged = Some(ChangeKind::Untracked);
                }
            },
            gix::status::Item::TreeIndex(change) => {
                use gix::diff::index::ChangeRef;
                match change {
                    ChangeRef::Addition { location, .. } => {
                        map.entry(to_string(location.as_ref())).or_default().staged = Some(ChangeKind::Added);
                    }
                    ChangeRef::Deletion { location, .. } => {
                        map.entry(to_string(location.as_ref())).or_default().staged = Some(ChangeKind::Deleted);
                    }
                    ChangeRef::Modification { location, .. } => {
                        map.entry(to_string(location.as_ref())).or_default().staged = Some(ChangeKind::Modified);
                    }
                    ChangeRef::Rewrite { source_location, location, copy, .. } => {
                        let e = map.entry(to_string(location.as_ref())).or_default();
                        if copy {
                            e.staged = Some(ChangeKind::Added);
                        } else {
                            e.staged = Some(ChangeKind::Renamed);
                            e.renamed_from = Some(to_string(source_location.as_ref()));
                        }
                    }
                }
            }
        }
    }
    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return Err(IdeError::cancelled());
    }
    // A scoped scan cannot detect same-size edits outside its pathspec whose mtimes match the
    // index's clock tick. Rewriting the index now would make those entries look clean.
    // Gitoxide's index writer omits resolve-undo data. Keep those saved conflicts.
    // Serialize write-back and identity capture with watcher queries.
    if let Some(opened) = writeback_stamp
        && let Some(mut outcome) = iter.into_outcome()
        && outcome.has_changes()
        && outcome.worktree_index.resolve_undo().is_none()
    {
        let mut writes = crate::worktree::index_writes::lock();
        // Another process rewrote the index while this status run was reading it
        // (a branch switch rewriting thousands of worktree files is the usual case).
        // Writing the stale snapshot back would restore the previous branch's tree,
        // so drop the refresh and let the next status re-read the current index.
        #[cfg(test)]
        run_between_read_and_write();
        // The identity alone misses a rewrite within the same clock tick that kept the length. The
        // check is made again once `index.lock` is held until the write, so that no `git add` can end
        // in between. An index without a checksum (`index.skipHash`) cannot be compared: no write-back.
        let read = outcome.worktree_index.checksum();
        let unchanged =
            || read.is_some() && opened.still_holds(&index_path) && checksum_on_disk(&index_path, &repo) == read;
        let write_back = crate::worktree::index_writes::WriteBack::begin(&index_path);
        let lock = (write_back.is_some() && unchanged())
            .then(|| gix::lock::File::acquire_to_update_resource(&index_path, Fail::Immediately, None, 0).ok())
            .flatten();
        match lock {
            Some(lock) if unchanged() => {
                #[cfg(test)]
                run_between_check_and_write();
                // Gitoxide takes the lock to write the index itself: it writes a copy, published under ours.
                let scratch = crate::cli::TempIndex::new(r);
                let mut copy = gix::index::File::clone(&outcome.worktree_index);
                copy.set_path(scratch.path());
                outcome.worktree_index = copy.into();
                let written = outcome.write_changes().map(|written| {
                    written.map_err(gx).and_then(|()| publish_refreshed_index(lock, &index_path, &scratch))
                });
                match written {
                    Some(Ok(())) => writes.record(&index_path),
                    Some(Err(e)) => tracing::debug!("could not write refreshed index: {e}"),
                    None => {}
                }
            }
            _ => tracing::debug!("index locked or changed during status; skipping the stat refresh write-back"),
        }
    }

    // Git enters a junction as any folder and gitoxide does not: ask git about these paths alone.
    #[cfg(windows)]
    if !junctions.is_empty() {
        let below = |path: &str| {
            junctions.iter().any(|j| path.strip_prefix(j.as_str()).is_some_and(|p| p.is_empty() || p.starts_with('/')))
        };
        map.retain(|path, _| !below(path));
        conflicts.retain(|path| !below(path));
        let (inside, conflicted) = cli_status_paths(r, ignored, &junctions, cancel)?;
        map.extend(inside);
        conflicts.extend(conflicted);
    }

    Ok((map, conflicts))
}

/// The index as it is on disk now. Gitoxide reuses its loaded index until the file's modification
/// time is newer, but Linux stamps files from a coarse clock: an index rewritten within the same
/// tick (`git add` right after another git command) would be taken for the old one. `None` leaves
/// the choice to gitoxide, which also covers a missing index.
fn current_index(repo: &gix::Repository, path: &Path) -> IdeResult<Option<gix::worktree::IndexPersistedOrInMemory>> {
    let Some(loaded) = repo.try_index().map_err(gx)? else { return Ok(None) };
    match loaded.checksum() {
        Some(read) if checksum_on_disk(path, repo) == Some(read) => Ok(None),
        // An index without a checksum (`index.skipHash`) can't be compared: read it again.
        _ => Ok(Some(repo.open_index().map_err(gx)?.into())),
    }
}

/// Puts the refreshed copy in `scratch` in place of the index under `lock`. Not synced to disk, as git writes
/// the index by default (`core.fsync`): `index.lock` is held meanwhile, and a git command started then fails.
fn publish_refreshed_index(mut lock: gix::lock::File, path: &Path, scratch: &crate::cli::TempIndex) -> IdeResult<()> {
    let permissions = std::fs::metadata(path)?.permissions();
    let mut copy = std::fs::File::open(scratch.path())?;
    lock.with_mut(|out| {
        std::io::copy(&mut copy, out)?;
        out.set_permissions(permissions)
    })?;
    lock.commit().map_err(gx)?;
    Ok(())
}

/// The hash git writes at the end of the index over everything before it.
fn checksum_on_disk(path: &Path, repo: &gix::Repository) -> Option<gix::ObjectId> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let len = repo.object_hash().len_in_bytes();
    let mut file = std::fs::File::open(path).ok()?;
    file.seek(SeekFrom::End(-(len as i64))).ok()?;
    let mut hash = vec![0; len];
    file.read_exact(&mut hash).ok()?;
    gix::ObjectId::try_from(hash.as_slice()).ok()
}

/// Those of `patterns` that lie in a junction.
#[cfg(windows)]
fn behind_junctions(r: &Repo, patterns: &[String]) -> Vec<String> {
    // Files of one refresh mostly share their folders.
    let mut known: HashMap<&str, bool> = HashMap::new();
    let mut inside = Vec::new();
    for path in patterns {
        let mut folders = path.match_indices('/').map(|(end, _)| &path[..end]);
        if folders.any(|dir| *known.entry(dir).or_insert_with(|| is_junction(&r.abs_path(dir)))) {
            inside.push(path.clone());
        }
    }
    inside
}

/// Git takes a junction for a directory, so a `build/` rule ignores it, and a symlink for a file.
/// Gitoxide (like `std`) reports both as symlinks: only the reparse tag tells them apart.
#[cfg(windows)]
fn is_junction(path: &Path) -> bool {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FileAttributeTagInfo,
        GetFileInformationByHandleEx,
    };
    const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
    let Ok(file) = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    else {
        return false;
    };
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: the handle stays open for the call, and `info` is as large as the size passed.
    let read = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut info).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    read != 0 && info.ReparseTag == IO_REPARSE_TAG_MOUNT_POINT
}

/// Whether the ignore rules match `path` as a directory. Its parents are not ignored: the walk
/// got to it.
#[cfg(windows)]
fn ignored_as_directory(repo: &gix::Repository, path: &gix::bstr::BStr) -> IdeResult<bool> {
    let index = repo.index_or_empty().map_err(gx)?;
    let source = gix::worktree::stack::state::ignore::Source::WorktreeThenIdMappingIfNotSkipped;
    let mut excludes = repo.excludes(&index, None, source).map_err(gx)?;
    Ok(excludes.at_entry(path, Some(gix::index::entry::Mode::DIR)).map_err(gx)?.is_excluded())
}

/// A submodule's untracked files belong to its own changes, not the parent's gitlink (#9092).
/// `check_dirty` stops at the first hit. If that's untracked, check for tracked edits too,
/// without walking untracked files again or collecting a full diff for every submodule.
fn untracked_only(repo: &gix::Repository, path: &gix::bstr::BString, sub: &gix::submodule::Status) -> IdeResult<bool> {
    if sub.checked_out_head_id != sub.index_id
        || !matches!(sub.changes.as_deref(),
            Some([gix::status::Item::IndexWorktree(WtItem::DirectoryContents { entry, .. })])
                if entry.status == gix::dir::entry::Status::Untracked)
    {
        return Ok(false);
    }
    let Some(mut modules) = repo.submodules().map_err(gx)? else { return Ok(false) };
    let Some(module) = modules.find(|m| m.path().is_ok_and(|p| p == *path)) else { return Ok(false) };
    let tracked = module.status(gix::submodule::config::Ignore::Untracked, true).map_err(gx)?;
    Ok(tracked.is_dirty() == Some(false))
}

/// Lets a test land an external index write in the window between the status run
/// reading the index and its write-back — the interleaving issue #471 describes.
#[cfg(test)]
fn run_between_read_and_write() {
    let mut hook = BETWEEN_READ_AND_WRITE.with(|h| h.borrow_mut().take());
    if let Some(hook) = hook.take() {
        hook();
    }
}

/// Lets a test land an external index write after the status run found the index unchanged.
#[cfg(test)]
fn run_between_check_and_write() {
    if let Some(hook) = BETWEEN_CHECK_AND_WRITE.with(|h| h.borrow_mut().take()) {
        hook();
    }
}
