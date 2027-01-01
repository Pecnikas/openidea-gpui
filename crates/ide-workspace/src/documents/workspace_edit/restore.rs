//! Snapshots, and putting files back in place.

use super::{Record, SNAPSHOT_PREFIX, SavedPath, stale};
use crate::documents::Documents;
use crate::documents::workspace_edit::checks::differs_from_disk;
use crate::documents::workspace_edit::paths::{
    FileIdentity, Written, file_identity, identity_of, linked_file, links, text_path,
};
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// A locked owner file distinguishes live snapshots from abandoned undo/staging
/// data. Unknown legacy directories may contain recovery data, so leave them alone.
pub(super) fn cleanup_abandoned(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_name().to_string_lossy().starts_with(SNAPSHOT_PREFIX)
            || !entry.file_type().is_ok_and(|kind| kind.is_dir())
            || path.join("recovery").exists()
        {
            continue;
        }
        let Ok(owner) = fs::OpenOptions::new().read(true).write(true).open(path.join("owner.lock")) else { continue };
        if owner.try_lock().is_ok() && !path.join("recovery").exists() {
            // Windows cannot remove an open file. Once unlocked the abandoned
            // directory cannot be acquired by a new transaction (names are unique).
            drop(owner);
            let _ = fs::remove_dir_all(path);
        }
    }
}

pub(super) fn snapshot_bytes(path: &Path) -> IdeResult<u64> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::read_dir(path)?.try_fold(0u64, |bytes, entry| Ok(bytes.saturating_add(snapshot_bytes(&entry?.path())?)))
    } else {
        Ok(meta.len())
    }
}

impl Documents {
    /// `scratch` is a folder a crash leaves alone (it holds a `recovery` marker). Paths in `left`
    /// are skipped, and a failure that left a file as it was adds its path (with whether another
    /// file replaced it), so a rollback after it leaves that file alone too. Only the `last` pass
    /// marks the buffers of replaced files as conflicting.
    pub(super) fn restore(
        &self,
        record: &Record,
        scratch: &Path,
        left: &mut Vec<Left>,
        last: bool,
        written: &mut Written,
    ) -> IdeResult<()> {
        let roots: Vec<_> = record.paths.iter().map(|saved| saved.path.clone()).collect();
        for observer in self.observers() {
            observer.restoring(&roots);
        }
        let mut errors = Vec::new();
        let mut out_of_sync = false;
        let mut failed_paths = Vec::new();
        // Two roots may name one entry (`spelled_elsewhere`): clear the spelling without a
        // snapshot first, so recreating the other one is not deleted again.
        let (absent, kept): (Vec<_>, Vec<_>) =
            record.paths.iter().enumerate().partition(|(_, saved)| saved.backup.is_none());
        let skipped: Vec<PathBuf> = left.iter().filter(|left| !left.repair).map(|left| left.path.clone()).collect();
        let replace = |saved: &SavedPath| -> IdeResult<()> {
            match fs::symlink_metadata(&saved.path) {
                Ok(_) => ide_vfs::delete_permanently(&saved.path)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
            if let Some(backup) = &saved.backup {
                copy_snapshot(backup, &saved.path)?;
            }
            Ok(())
        };
        let mut in_place_paths = Vec::new();
        for (index, saved) in absent.into_iter().chain(kept) {
            if skipped.contains(&saved.path) {
                continue;
            }
            // Edits write files in place, so a file's other hard links share the change: put it
            // back the same way when it still holds what was written. A file with one link,
            // another file now at the path, or other bytes in the file is replaced.
            let in_place = match (&saved.backup, saved.file) {
                (Some(backup), Some(file)) if linked_file(&saved.path) == Some(file) => {
                    restore_in_place(&saved.path, file, backup, scratch, index, written)
                }
                _ => Ok(false),
            };
            if matches!(in_place, Ok(true)) {
                left.retain(|left| !(left.repair && left.path == saved.path));
            }
            let result = match in_place {
                Ok(true) => {
                    in_place_paths.push(saved);
                    Ok(())
                }
                Err(InPlaceError { error, untouched, replaced }) => {
                    match (saved.file, untouched || replaced || last) {
                        // The opened file holds part of this restore's write, and its bytes are in
                        // the copy: the rollback after it may write it in place again.
                        (Some(file), false) if written.contains_key(&file) => {
                            left.push(Left { path: saved.path.clone(), repair: true, replaced, damaged: true });
                        }
                        // A file found at the path is never replaced, and one the rollback could not
                        // put back keeps the copy, which recover keeps and names.
                        _ => left.push(Left { path: saved.path.clone(), repair: false, replaced, damaged: !untouched }),
                    }
                    Err(error)
                }
                Ok(false) => replace(saved),
            };
            if let Err(error) = result {
                out_of_sync |= error.kind == ErrorKind::OutOfSync;
                failed_paths.push(saved.path.clone());
                errors.push(format!("{}: {error}", saved.path.display()));
            }
        }
        // Another program may have written a file restored in place, through any of its links, while
        // later paths were restored: replace it as main does, which leaves those bytes to the links.
        for saved in in_place_paths {
            let (Some(backup), Some(file)) = (&saved.backup, saved.file) else { continue };
            if file_identity(&saved.path) != Some(file) || fs::read(&saved.path).ok() == fs::read(backup).ok() {
                continue;
            }
            written.remove(&file);
            if let Err(error) = replace(saved) {
                failed_paths.push(saved.path.clone());
                errors.push(format!("{}: {error}", saved.path.display()));
            }
        }
        for (id, before, file) in &record.documents {
            if self.slot(*id).is_err() {
                continue;
            }
            let result = self.with_doc(*id, |state| {
                self.replace_locked_from(*id, state, &before.doc.text(), crate::documents::EditOrigin::Ide)?;
                state.encoding = before.encoding.clone();
                state.encoding_chosen = before.encoding_chosen;
                state.has_bom = before.has_bom;
                state.doc.take_line_breaks(&before.doc);
                let (mtime, len) =
                    fs::metadata(&state.path).map(|m| (ide_vfs::mtime_ms(&m), m.len())).unwrap_or_default();
                let disk_failed =
                    text_path(&state.path).is_ok_and(|path| failed_paths.iter().any(|failed| path.starts_with(failed)));
                // A restore that a rollback follows leaves the buffers of files it left alone to it.
                // The file the path named when backed up is matched too: another file at it now may be
                // a symlink, and the path may reach its folder through a link (/var on macOS).
                let replaced = last
                    && left.iter().any(|Left { path: left, replaced, .. }| {
                        *replaced
                            && (file.as_ref().is_some_and(|file| file.starts_with(left))
                                || state.path.starts_with(left)
                                || dunce::canonicalize(&state.path).is_ok_and(|path| path.starts_with(left)))
                    });
                let dirty = disk_failed || ((before.dirty || replaced) && differs_from_disk(state)?);
                let disk_conflict = state.disk_conflict;
                state.synced(mtime, len);
                if dirty {
                    // The restored buffer differs from the file: no text of it is known to be clean,
                    // and a warned external change must still stop autosave.
                    state.clean_text = None;
                    state.disk_conflict = disk_conflict;
                }
                self.set_dirty(*id, state, dirty);
                if dirty && replaced {
                    // Another file may be at the path now: autosave must not write the buffer over it.
                    self.disk_conflict(*id, state, fs::metadata(&state.path).ok().as_ref());
                }
                Ok(())
            });
            if let Err(error) = result {
                errors.push(error.to_string());
            }
        }
        // A file may have been opened after the refactoring; its clean buffer must follow undo too.
        let paths: Vec<PathBuf> = self
            .open_documents()
            .into_iter()
            .filter(|id| !record.documents.iter().any(|(saved, _, _)| saved == id))
            .filter_map(|id| self.with_doc(id, |state| Ok(state.path.clone())).ok())
            .filter(|path| {
                text_path(path).is_ok_and(|path| record.paths.iter().any(|saved| path.starts_with(&saved.path)))
            })
            .collect();
        if let Err(error) = self.reload_resource_buffers(&paths) {
            errors.push(error.to_string());
        }
        match errors.is_empty() {
            true => Ok(()),
            false if out_of_sync => Err(IdeError::new(ErrorKind::OutOfSync, errors.join("; "))),
            false => Err(IdeError::internal(errors.join("; "))),
        }
    }

    pub(super) fn reload_resource_buffers(&self, paths: &[PathBuf]) -> IdeResult<()> {
        for path in paths {
            let Some(id) = self.by_path(path) else { continue };
            if !path.is_file() {
                continue;
            }
            self.with_doc(id, |state| {
                if state.dirty {
                    return Err(stale(path));
                }
                let defaults = self.file_defaults();
                let native_to_ascii = defaults.native_to_ascii_for(path);
                let loaded = if state.encoding_chosen {
                    Self::load_as(path, &state.encoding, native_to_ascii)?
                } else {
                    Self::load_with_defaults(path, &defaults, state.editorconfig.as_ref())?.0
                };
                state.native_to_ascii = native_to_ascii;
                self.replace_locked_from(id, state, &loaded.text, crate::documents::EditOrigin::Ide)?;
                state.reread(&loaded.text, false);
                state.encoding = loaded.encoding;
                state.has_bom = loaded.has_bom;
                state.synced(loaded.mtime_ms, loaded.source_bytes);
                Ok(())
            })?;
        }
        Ok(())
    }

    pub(super) fn recover(&self, mut record: Record, error: IdeError, mut left: Vec<Left>) -> IdeError {
        let mut written = std::mem::take(&mut record.written);
        let rollback = self.restore(&record, record.directory.path(), &mut left, true, &mut written);
        // Of a rollback that failed it is not known which files it put back.
        let left_alone = |path: &PathBuf| rollback.is_err() || left.iter().any(|left| left.path == *path);
        self.notify_restored(&record, |path| !left_alone(path));
        if rollback.is_ok() && !left.iter().any(|left| left.damaged) {
            return error;
        }
        let directory = record.directory.keep();
        let rollback = rollback.err().map(|rollback| format!("; rollback failed: {rollback}")).unwrap_or_default();
        IdeError::new(error.kind, format!("{error}{rollback}. Recovery files: {}", directory.display()))
    }
}

/// A path a restore left alone, so the rollback after it does too.
pub(super) struct Left {
    path: PathBuf,
    /// The rollback may write it in place again; it stays damaged unless that succeeds.
    repair: bool,
    /// Another file was found at the path.
    replaced: bool,
    /// The opened file could not be put back; its bytes are in the snapshot folder.
    damaged: bool,
}

pub(super) struct InPlaceError {
    error: IdeError,
    /// The file is as it was: nothing was written, or what was written was put back.
    untouched: bool,
    /// Another file was found at the path.
    replaced: bool,
}

impl<E: Into<IdeError>> From<E> for InPlaceError {
    fn from(error: E) -> Self {
        Self { error: error.into(), untouched: true, replaced: false }
    }
}

/// The file at `path`, read through a handle that is `file`, holds the bytes of `backup`.
pub(super) fn holds(path: &Path, file: FileIdentity, backup: &Path) -> bool {
    let Ok(mut handle) = fs::File::open(path) else { return false };
    let mut bytes = Vec::new();
    handle.metadata().is_ok_and(|meta| identity_of(&meta) == Some(file))
        && handle.read_to_end(&mut bytes).is_ok()
        && fs::read(backup).is_ok_and(|backup| backup == bytes)
        && file_identity(path) == Some(file)
}

#[cfg(test)]
pub(super) type InPlaceHook = Box<dyn FnMut(&str, &Path) -> std::io::Result<()>>;

#[cfg(test)]
thread_local! {
    pub(super) static IN_PLACE_HOOK: std::cell::RefCell<Option<InPlaceHook>> =
        const { std::cell::RefCell::new(None) };
}

pub(super) fn in_place_hook(stage: &str, scratch: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    return IN_PLACE_HOOK.with(|hook| hook.borrow_mut().as_mut().map_or(Ok(()), |hook| hook(stage, scratch)));
    #[cfg(not(test))]
    {
        let _ = (stage, scratch);
        Ok(())
    }
}

/// Writes `backup` into `file`, the hard-linked file at `path`, so its other links follow.
/// `false` when the opened file has no other link left, for the caller to replace it. The bytes
/// it held are read through the same handle and kept on disk in `scratch`, named after the path's
/// `index` in `paths.json`, before the truncate:
/// a failed write is put back from them, and after a crash they stay there. Another file found
/// at the path is refused and left as it is. Not `ide_vfs::save_file`: the write must use the
/// handle whose identity was checked and the copy belongs in the crash-safe snapshot folder.
pub(super) fn restore_in_place(
    path: &Path,
    file: FileIdentity,
    backup: &Path,
    scratch: &Path,
    index: usize,
    written: &mut Written,
) -> Result<bool, InPlaceError> {
    use std::io::{Seek, Write};

    let expected = written.remove(&file);

    let replaced = || InPlaceError {
        error: IdeError::new(
            ErrorKind::OutOfSync,
            format!("{} was replaced while it was being restored; it was left as it is", path.display()),
        ),
        untouched: true,
        replaced: true,
    };
    let before = fs::read(backup)?;
    // Nothing to write: a file that can't be opened for writing is not a failure here.
    if file_identity(path) == Some(file) && fs::read(path).is_ok_and(|now| now == before) {
        written.insert(file, blake3::hash(&before));
        return Ok(true);
    }
    // Only a file that still holds what the operation wrote is written in place.
    let Some(expected) = expected else { return Ok(false) };
    in_place_hook("open", scratch)?;
    // Once restoring a shared file, falling back to replacement on error would split its links.
    let mut handle = fs::OpenOptions::new().read(true).write(true).open(path)?;
    in_place_hook("opened", scratch)?;
    let meta = handle.metadata()?;
    // The path is checked too: a file moved onto it after the open leaves the opened one with
    // fewer links, and must not be replaced as if that one had a single link.
    if identity_of(&meta) != Some(file) || file_identity(path) != Some(file) {
        return Err(replaced());
    }
    if links(&meta) < 2 {
        return Ok(false);
    }
    in_place_hook("checked", scratch)?;
    let mut now = Vec::new();
    handle.read_to_end(&mut now)?;
    if now == before {
        written.insert(file, blake3::hash(&before));
        return Ok(true);
    }
    // Another program wrote the file, through any of its links: main's delete-and-copy leaves
    // those bytes to the other links, so this does too.
    if blake3::hash(&now) != expected {
        return Ok(false);
    }
    let copy = {
        let mut copy = tempfile::Builder::new().prefix(&format!("in-place-{index}-")).tempfile_in(scratch)?;
        copy.write_all(&now)?;
        ide_vfs::sync(copy.as_file(), copy.path())?;
        copy.keep().map_err(|error| error.error)?.1
    };
    // Persists the manifest that maps the copy to its path, the copy's name, the folder's recovery
    // marker and the folder's own name. A temp dir we may not open (mode 0300) only loses the
    // last one's durability.
    let kept = ide_vfs::sync_file(&scratch.join("paths.json"))
        .and_then(|()| ide_vfs::sync_file(scratch))
        .and_then(|()| match scratch.parent().map_or(Ok(()), ide_vfs::sync_file) {
            Err(error) if error.kind == ErrorKind::PermissionDenied => Ok(()),
            synced => synced,
        })
        .map_err(InPlaceError::from)
        .and_then(|()| Ok(in_place_hook("copied", scratch)?))
        .and_then(|()| if file_identity(path) == Some(file) { Ok(()) } else { Err(replaced()) });
    if let Err(error) = kept {
        let _ = fs::remove_file(&copy);
        return Err(error);
    }
    // Read again after the copy was synced: a write in that time is left to the other links too.
    // shortcut: a write between this read and the truncate is lost, as in ide_vfs::save_file.
    let mut again = Vec::new();
    let unchanged = handle.seek(std::io::SeekFrom::Start(0)).and_then(|_| handle.read_to_end(&mut again));
    if unchanged.is_err() || again != now {
        let _ = fs::remove_file(&copy);
        return unchanged.map(|_| false).map_err(InPlaceError::from);
    }
    let mut put = |bytes: &[u8]| -> std::io::Result<()> {
        handle.set_len(0)?;
        in_place_hook("truncated", scratch)?;
        handle.seek(std::io::SeekFrom::Start(0))?;
        handle.write_all(bytes)?;
        ide_vfs::sync(&handle, path)
    };
    // Another file moved onto the path during the write is reported like one found before it, and
    // the opened file gets its bytes back: Undo must not record that other file as restored.
    let result = put(&before).map_err(InPlaceError::from).and_then(|()| {
        in_place_hook("written", scratch)?;
        if file_identity(path) == Some(file) { Ok(()) } else { Err(replaced()) }
    });
    if let Err(error) = result {
        // When putting the bytes back fails too, the copy stays; a failed rollback keeps the
        // folder and names it.
        if put(&now).is_err() {
            // The rollback may write it in place again only while it holds nothing but part of
            // what was written here: a write through another link since is left to recover.
            let mut held = Vec::new();
            let read = handle.seek(std::io::SeekFrom::Start(0)).and_then(|_| handle.read_to_end(&mut held));
            if read.is_ok() && (before.starts_with(&held) || now.starts_with(&held)) {
                written.insert(file, blake3::hash(&held));
            }
            return Err(InPlaceError { untouched: false, ..error });
        }
        let _ = fs::remove_file(&copy);
        return Err(error);
    }
    let _ = fs::remove_file(&copy);
    written.insert(file, blake3::hash(&before));
    Ok(true)
}

/// Snapshot links themselves, including dangling links, instead of their targets.
pub(super) fn copy_snapshot(from: &Path, to: &Path) -> IdeResult<()> {
    let metadata = fs::symlink_metadata(from)?;
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    if metadata.file_type().is_symlink() {
        let target = fs::read_link(from)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, to)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileTypeExt;
            if metadata.file_type().is_symlink_dir() {
                std::os::windows::fs::symlink_dir(target, to)?;
            } else {
                std::os::windows::fs::symlink_file(target, to)?;
            }
        }
    } else if metadata.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_snapshot(&entry.path(), &to.join(entry.file_name()))?;
        }
        fs::set_permissions(to, metadata.permissions())?;
    } else if metadata.is_file() {
        fs::copy(from, to)?;
    } else {
        return Err(IdeError::invalid("cannot snapshot a special file"));
    }
    Ok(())
}
