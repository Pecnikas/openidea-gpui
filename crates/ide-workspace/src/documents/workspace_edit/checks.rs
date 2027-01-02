//! What must hold before an edit may start.

use super::{MAX_HISTORY_BYTES, Record, SNAPSHOT_PREFIX, SavedPath, stale};
use crate::documents::Documents;
use crate::documents::state::{DocState, RegEntry, keys_for};
use crate::documents::workspace_edit::paths::{Written, linked_file, spelled_elsewhere, text_path};
use crate::documents::workspace_edit::restore::{copy_snapshot, holds, in_place_hook, snapshot_bytes};
use ide_core::{DocId, FileEdit, IdeError, IdeResult, NullSink, WorkspaceEdit, WorkspaceEditPrecondition};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

fn hash_bytes(hash: &mut blake3::Hasher, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

/// Hashes `path` (recursively for a directory). A file in `unsaved` contributes the bytes its
/// buffer would save, not its disk bytes, so saving a buffer leaves the hash unchanged.
fn hash_disk(hash: &mut blake3::Hasher, path: &Path, unsaved: &HashMap<PathBuf, Vec<u8>>) -> IdeResult<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            hash.update(b"missing");
            return Ok(());
        }
        Err(e) => return Err(e.into()),
    };
    hash.update(&[u8::from(meta.permissions().readonly())]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        hash.update(&meta.permissions().mode().to_le_bytes());
    }
    if meta.file_type().is_symlink() {
        hash.update(b"link");
        hash_bytes(hash, fs::read_link(path)?.as_os_str().as_encoded_bytes());
    } else if let Some(bytes) = unsaved.get(path).filter(|_| meta.is_file()) {
        hash.update(b"file");
        hash.update(&(bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    } else if meta.is_file() {
        hash.update(b"file");
        hash.update(&meta.len().to_le_bytes());
        let mut file = fs::File::open(path)?;
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            hash.update(&buffer[..count]);
        }
    } else if meta.is_dir() {
        hash.update(b"directory");
        let mut entries = fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            hash_bytes(hash, entry.file_name().as_encoded_bytes());
            hash_disk(hash, &entry.path(), unsaved)?;
        }
    } else {
        return Err(IdeError::invalid(format!("{} is not a regular file or directory", path.display())));
    }
    Ok(())
}

/// The bytes saving `state` would write.
fn saved_bytes(state: &DocState) -> IdeResult<Vec<u8>> {
    state.bytes_for_save(&state.doc)
}

/// A reverted edit may leave the dirty flag set even when all saved bytes match.
pub(super) fn differs_from_disk(state: &DocState) -> IdeResult<bool> {
    let bytes = saved_bytes(state)?;
    match fs::read(&state.path) {
        Ok(disk) => Ok(disk != bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

impl Documents {
    /// What each path holds: disk contents, with unsaved buffers in place of their files. Saving
    /// a buffer doesn't change it; edits, external writes and file operations do.
    pub(super) fn fingerprints(&self, paths: &[PathBuf]) -> IdeResult<Vec<WorkspaceEditPrecondition>> {
        let mut unsaved = HashMap::new();
        for id in self.open_documents() {
            self.with_doc(id, |state| {
                let file = text_path(&state.path)?;
                if state.dirty && paths.iter().any(|path| file.starts_with(path)) && differs_from_disk(state)? {
                    unsaved.insert(file, saved_bytes(state)?);
                }
                Ok(())
            })?;
        }
        paths
            .iter()
            .map(|path| {
                let mut hash = blake3::Hasher::new();
                hash_disk(&mut hash, path, &unsaved)?;
                // Unsaved files not on disk (yet) or outside what the walk above reached.
                let mut extra: Vec<_> =
                    unsaved.iter().filter(|(file, _)| file.starts_with(path) && !file.exists()).collect();
                extra.sort_by(|a, b| a.0.cmp(b.0));
                for (file, bytes) in extra {
                    hash_bytes(&mut hash, file.as_os_str().as_encoded_bytes());
                    hash_bytes(&mut hash, bytes);
                }
                Ok(WorkspaceEditPrecondition { path: path.clone().into(), hash: hash.finalize().to_hex().to_string() })
            })
            .collect()
    }

    /// How many external writes each open document under `roots` has seen, with its path. An
    /// unsaved buffer's file is checked first, for a write the watcher hasn't reported yet.
    pub(super) fn external_writes(&self, roots: &[PathBuf]) -> IdeResult<Vec<(DocId, u64, PathBuf)>> {
        let mut writes = Vec::new();
        for id in self.open_documents() {
            self.with_doc(id, |state| {
                if roots.iter().any(|p| text_path(&state.path).is_ok_and(|file| file.starts_with(p))) {
                    self.check_disk_conflict(id, state);
                    writes.push((id, state.external_writes, state.path.clone()));
                }
                Ok(())
            })?;
        }
        Ok(writes)
    }

    /// Fingerprints see an unsaved buffer in place of its file, so another program writing that
    /// file since the record was made shows only as a disk conflict. The IDE's own saves don't count.
    pub(super) fn validate_external_writes(&self, record: &Record, roots: &[PathBuf]) -> IdeResult<()> {
        for (id, writes, path) in self.external_writes(roots)? {
            // A document opened since then starts at zero.
            let before = record.writes.iter().find(|(doc, _)| *doc == id).map_or(0, |(_, writes)| *writes);
            if writes != before {
                return Err(stale(&path));
            }
        }
        Ok(())
    }

    pub(super) fn validate_preconditions(&self, expected: &[WorkspaceEditPrecondition]) -> IdeResult<()> {
        let current = self.fingerprints(&expected.iter().map(|p| p.path.to_path_buf()).collect::<Vec<_>>())?;
        for (before, after) in expected.iter().zip(current) {
            if before.hash != after.hash {
                return Err(stale(&before.path));
            }
        }
        Ok(())
    }

    pub(super) fn backup(&self, roots: &[PathBuf]) -> IdeResult<Record> {
        let bytes = roots.iter().try_fold(0u64, |bytes, path| {
            let size = if fs::symlink_metadata(path).is_ok() { snapshot_bytes(path)? } else { 0 };
            Ok::<_, IdeError>(bytes.saturating_add(size))
        })?;
        if bytes > MAX_HISTORY_BYTES {
            return Err(IdeError::invalid("workspace edit exceeds the 256 MiB recovery snapshot limit"));
        }
        let directory = tempfile::Builder::new().prefix(SNAPSHOT_PREFIX).tempdir()?;
        // Publish the owner path only after acquiring its lock, so another
        // starting process cannot mistake a new snapshot for an abandoned one.
        let owner = tempfile::NamedTempFile::new_in(directory.path())?;
        owner.as_file().lock()?;
        let owner = owner
            .persist_noclobber(directory.path().join("owner.lock"))
            .map_err(|error| IdeError::from(error.error))?;
        let mut paths = Vec::new();
        let keys: Vec<String> = roots.iter().map(|path| path.to_string_lossy().to_lowercase()).collect();
        for (index, path) in roots.iter().enumerate() {
            let named = linked_file(path);
            let backup = match fs::symlink_metadata(path) {
                Ok(_) if spelled_elsewhere(index, roots, &keys) => None,
                Ok(_) => {
                    let backup = directory.path().join(format!("before-{index}"));
                    in_place_hook("backing up", directory.path())?;
                    copy_snapshot(path, &backup)?;
                    in_place_hook("backed up", directory.path())?;
                    Some(backup)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            // Undo may write a hard-linked file in place, and only with bytes that are that file's.
            let file = match (&backup, named) {
                (Some(backup), Some(named)) if holds(path, named, backup) => Some(named),
                _ => None,
            };
            paths.push(SavedPath { path: path.clone(), backup, file });
        }
        let mut documents = Vec::new();
        for id in self.open_documents() {
            self.with_doc(id, |state| {
                if roots.iter().any(|p| text_path(&state.path).is_ok_and(|file| file.starts_with(p))) {
                    documents.push((id, state.clone(), dunce::canonicalize(&state.path).ok()));
                }
                Ok(())
            })?;
        }
        let manifest: Vec<_> = paths
            .iter()
            .map(|saved| {
                (
                    ide_core::IpcPath::from(saved.path.clone()),
                    saved.backup.as_ref().map(|path| ide_core::IpcPath::from(path.clone())),
                )
            })
            .collect();
        fs::write(
            directory.path().join("paths.json"),
            serde_json::to_vec(&manifest).map_err(|error| IdeError::internal(error.to_string()))?,
        )?;
        let bytes = snapshot_bytes(directory.path())?
            .saturating_add(documents.iter().map(|(_, state, _)| u64::from(state.doc.len_utf16()) * 2).sum::<u64>());
        if bytes > MAX_HISTORY_BYTES {
            return Err(IdeError::invalid("workspace edit exceeds the 256 MiB recovery snapshot limit"));
        }
        Ok(Record {
            _owner: owner,
            directory,
            created: SystemTime::now(),
            bytes,
            undone: false,
            moves: Vec::new(),
            paths,
            documents,
            written: Written::new(),
            after: Vec::new(),
            writes: Vec::new(),
        })
    }

    pub(super) fn preflight(&self, record: &Record, edit: &WorkspaceEdit) -> IdeResult<()> {
        let stage = dunce::canonicalize(record.directory.path())?.join("stage");
        let map = |path: &Path| -> PathBuf {
            let volume = path.ancestors().last().expect("absolute path");
            let key = blake3::hash(volume.as_os_str().as_encoded_bytes()).to_hex();
            stage.join(key.as_str()).join(path.strip_prefix(volume).expect("inside volume"))
        };
        for root in &record.paths {
            if let Some(backup) = &root.backup {
                let target = map(&root.path);
                if fs::symlink_metadata(&target).is_err() {
                    copy_snapshot(backup, &target)?;
                }
            }
        }
        let staged = Documents::new(Arc::new(NullSink), Box::new(|_, _| ide_core::LanguageId::plain_text()));
        staged.set_file_defaults(Arc::unwrap_or_clone(self.file_defaults()));
        let mut seed: Vec<_> = record.documents.iter().map(|(id, state, _)| (*id, state.clone())).collect();
        // Closed files need the original path's encoding/EditorConfig too, not
        // the settings of the temporary staging directory.
        for file in &edit.files {
            if let FileEdit::Edit { path, .. } = file
                && path.is_file()
                && self.by_path(path).is_none()
            {
                let info = self.open(path)?;
                let state = self.with_doc(info.id, |state| Ok(state.clone()));
                self.close(info.id);
                seed.push((info.id, state?));
            }
        }
        for (id, state) in &seed {
            let mut state = state.clone();
            state.path = map(&text_path(&state.path)?);
            state.observed = false;
            let keys = keys_for(&state.path);
            let mut registry = staged.registry.lock();
            for key in &keys {
                registry.by_key.insert(key.clone(), *id);
            }
            let syncable_path = (state.uri.is_none() && !state.binary && !ide_vfs::is_archive_path(&state.path))
                .then(|| state.path.clone());
            registry.docs.insert(*id, RegEntry { slot: Arc::new(Mutex::new(state)), refs: 1, keys, syncable_path });
        }
        let files = edit
            .files
            .iter()
            .map(|file| match file {
                FileEdit::Edit { path, edits, version } => {
                    FileEdit::Edit { path: map(path).into(), edits: edits.clone(), version: *version }
                }
                FileEdit::Create { path, overwrite } => {
                    FileEdit::Create { path: map(path).into(), overwrite: *overwrite }
                }
                FileEdit::Rename { from, to } => FileEdit::Rename { from: map(from).into(), to: map(to).into() },
                FileEdit::Delete { path, recursive } => {
                    FileEdit::Delete { path: map(path).into(), recursive: *recursive }
                }
            })
            .collect();
        staged
            .apply_sequence(
                &WorkspaceEdit { files, preconditions: Vec::new() },
                &[],
                &mut |_| Ok(()),
                &mut Written::new(),
                false,
            )
            .map_err(|mut error| {
                for root in &record.paths {
                    error.message = error
                        .message
                        .replace(&map(&root.path).to_string_lossy().to_string(), &root.path.to_string_lossy());
                }
                error
            })
    }

    pub(super) fn check_resource_buffers(&self, path: &Path) -> IdeResult<()> {
        for id in self.open_documents() {
            self.with_doc(id, |state| {
                if state.dirty && text_path(&state.path)?.starts_with(path) {
                    return Err(IdeError::invalid(format!(
                        "save the unsaved changes in {} before changing its file",
                        state.path.display()
                    )));
                }
                Ok(())
            })?;
        }
        Ok(())
    }
}
