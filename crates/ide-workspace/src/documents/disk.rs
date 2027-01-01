//! Following the files as others change them.

use super::{Documents};
use crate::documents::state::{DiskCheck, DocState, Slot, disk_holds, disk_len, turned_binary};
use ide_core::{DocId, IdeError, IdeResult};
use ide_text::LineEnding;
use std::path::{Path, PathBuf};

impl Documents {
    /// The buffer takes its file's text, just read from disk again, with the line separator found
    /// in it (`.editorconfig`'s when it sets one) and the file's read-only state. `before`: what
    /// the editor shows, for `announce_encoding`.
    pub(super) fn take_disk_text(
        &self,
        doc: DocId,
        st: &mut DocState,
        loaded: &ide_vfs::LoadedText,
        before: (String, bool, LineEnding),
    ) -> IdeResult<()> {
        self.replace_locked(doc, st, &loaded.text)?;
        st.reread(&loaded.text, true);
        st.synced(loaded.mtime_ms, loaded.source_bytes);
        // Reloading is not an edit: the buffer matches the file again.
        self.set_dirty(doc, st, false);
        self.announce_encoding(doc, st, before);
        if let Ok(meta) = std::fs::metadata(&st.path) {
            self.follow_read_only(doc, st, &meta);
        }
        Ok(())
    }

    /// Load Changes from Disk: drops the buffer's unsaved changes and reads its file again in
    /// the buffer's encoding, with the file's line endings, after the file changed on disk
    /// (`IdeEvent::DocDiskConflict`).
    pub fn discard_and_reload(&self, doc: DocId) -> IdeResult<()> {
        self.with_doc(doc, |st| {
            if st.uri.is_some() || st.binary {
                return Err(IdeError::invalid("only a file's text can be reloaded from disk"));
            }
            let before = Self::encoding_state(st);
            let loaded = Self::load_as(&st.path, &st.encoding, st.native_to_ascii)?;
            st.has_bom = loaded.has_bom;
            st.encoding_unsaved = false;
            self.take_disk_text(doc, st, &loaded, before)
        })
    }

    /// The URI of a virtual document, or `None` for a file-backed one.
    pub fn virtual_uri(&self, doc: DocId) -> IdeResult<Option<String>> {
        self.with_doc(doc, |st| Ok(st.uri.clone()))
    }

    /// Re-checks open file buffers, including files outside the watched roots.
    /// Call from a blocking worker; unchanged files only need their metadata.
    pub fn sync_from_disk(&self) {
        self.sync_open_documents(false, |_| true);
    }

    /// Refreshes clean buffers after an IDE operation rewrites files. Such an
    /// operation can preserve both file length and the timestamp's millisecond.
    /// The open document's selected codec is retained.
    pub fn sync_after_disk_change(&self) {
        self.sync_open_documents(true, |_| true);
    }

    /// Whether any open disk-backed text document is outside `is_watched`.
    /// In-memory check only: locks the registry, never individual document slots or disk.
    pub fn has_unwatched_documents(&self, is_watched: impl Fn(&Path) -> bool) -> bool {
        self.registry
            .lock()
            .docs
            .values()
            .filter_map(|entry| entry.syncable_path.as_deref())
            .any(|path| !is_watched(path))
    }

    /// Checks only open files not covered by a document watcher, for example
    /// dependency sources or generated files in excluded build folders.
    pub fn sync_unwatched_from_disk(&self, is_watched: impl Fn(&Path) -> bool) {
        self.sync_open_documents(false, |path| !is_watched(path));
    }

    /// A file watcher dropped events: re-checks the open files it covers (under the path they
    /// were opened with or its canonical form) the way their own events would have, so a
    /// matching `(mtime, length)` stamp is not trusted.
    pub fn on_events_dropped(&self, covers: impl Fn(&Path) -> bool) {
        let paths: Vec<PathBuf> = self
            .registry
            .lock()
            .docs
            .values()
            .filter(|entry| entry.keys.iter().any(|key| covers(key)))
            .filter_map(|entry| entry.syncable_path.clone())
            .collect();
        self.reload_from_disk(&paths, false, false);
    }

    fn sync_open_documents(&self, force_clean: bool, include: impl Fn(&Path) -> bool) {
        let slots: Vec<Slot> = self.registry.lock().docs.values().map(|e| e.slot.clone()).collect();
        let paths: Vec<PathBuf> = slots
            .iter()
            .filter_map(|slot| {
                let st = slot.lock();
                (!st.closed && st.uri.is_none() && !st.binary && !ide_vfs::is_archive_path(&st.path))
                    .then(|| st.path.clone())
            })
            .filter(|path| include(path))
            .collect();
        self.reload_from_disk(&paths, force_clean, true);
    }

    /// Re-reads from disk after an external change. Clean documents reload
    /// silently; dirty ones are left alone and reported via `IdeEvent::DocDiskConflict`.
    /// Changes matching our own last save are ignored.
    pub fn on_disk_changed(&self, paths: &[PathBuf]) {
        self.reload_from_disk(paths, false, false);
    }

    /// The byte comparison `reload_from_disk` makes for a clean document whose stamp still
    /// matches, done without holding the locks: encoding the buffer and reading the file take
    /// time proportional to its size. `None` when that comparison won't be needed.
    fn check_disk_bytes(&self, id: DocId) -> Option<DiskCheck> {
        let (doc, mut check) = self
            .with_doc(id, |st| {
                let needed = !st.dirty
                    && !st.disk_conflict
                    && !st.native_to_ascii
                    && !st.binary
                    && st.uri.is_none()
                    && !ide_vfs::is_archive_path(&st.path)
                    && st.disk_len != 0;
                Ok(needed.then(|| {
                    let check = DiskCheck {
                        path: st.path.clone(),
                        version: st.doc.version(),
                        line_ending: st.doc.line_ending(),
                        encoding: st.encoding.clone(),
                        has_bom: st.has_bom,
                        disk_mtime: st.disk_mtime,
                        disk_len: st.disk_len,
                        same: false,
                    };
                    (st.doc.clone(), check)
                }))
            })
            .ok()
            .flatten()?;
        let meta = std::fs::metadata(&check.path).ok()?;
        if ide_vfs::mtime_ms(&meta) != check.disk_mtime || meta.len() != check.disk_len {
            return None;
        }
        check.same = disk_holds(&doc, &check.encoding, check.has_bom, &check.path);
        Some(check)
    }

    /// `dedup`: blind scans skip files whose `(mtime, length)` stamp still matches.
    fn reload_from_disk(&self, paths: &[PathBuf], force_clean: bool, dedup: bool) {
        for path in paths {
            let Some(id) = self.by_path(path) else { continue };
            let checked = (!dedup && !force_clean).then(|| self.check_disk_bytes(id)).flatten();
            let result = self.with_doc(id, |st| {
                if st.uri.is_some() || st.binary || ide_vfs::is_archive_path(&st.path) {
                    return Ok(());
                }
                let Ok(meta) = std::fs::metadata(&st.path) else { return Ok(()) };
                // Before the stamp checks below: a permission change alone does not move it.
                self.follow_read_only(id, st, &meta);
                let mtime = ide_vfs::mtime_ms(&meta);
                let unchanged = mtime == st.disk_mtime && meta.len() == st.disk_len;
                // Blind scans trust the stamp. OS events are authoritative, but they also
                // echo our own saves: a clean document whose stamp matches is re-checked by
                // bytes — an external write that preserved both length and mtime differs
                // from what saving this buffer would write, our own save's echo does not.
                // That comparison was made before taking the lock, unless the buffer changed since.
                // Native-to-ascii properties documents and dirty documents keep the stamp
                // dedup: the former's disk bytes legitimately differ from the buffer text,
                // the latter, and a reported conflict, warn once per disk state.
                // An unchanged empty file has nothing to compare; re-decoding it would drop the
                // encoding and BOM that opening chose from the file defaults.
                if unchanged
                    && (meta.len() == 0
                        || st.disk_conflict
                        || ((!force_clean || st.dirty)
                            && (dedup
                                || st.dirty
                                || st.native_to_ascii
                                || match &checked {
                                    Some(check) if check.still_applies(st) => check.same,
                                    _ => disk_holds(&st.doc, &st.encoding, st.has_bom, &st.path),
                                })))
                {
                    return Ok(());
                }
                if st.dirty {
                    if !st.changed_on_disk(&meta) {
                        return Ok(());
                    }
                    self.disk_conflict(id, st, Some(&meta));
                    return Ok(());
                }
                let defaults = self.file_defaults();
                let loaded = if force_clean {
                    Self::load_as(&st.path, &st.encoding, st.native_to_ascii)?
                } else {
                    let native_to_ascii = defaults.native_to_ascii_for(&st.path);
                    let loaded = if st.encoding_chosen {
                        Self::load_as(&st.path, &st.encoding, native_to_ascii)?
                    } else {
                        Self::load_with_defaults(&st.path, &defaults, st.editorconfig.as_ref())?.0
                    };
                    st.native_to_ascii = native_to_ascii;
                    loaded
                };
                if st.binary {
                    st.disk_mtime = loaded.mtime_ms;
                    st.disk_len = disk_len(&st.path);
                    st.disk_conflict = false;
                    return Ok(());
                }
                // Keep the text, and keep autosave from writing it over the binary file.
                if loaded.binary || turned_binary(st, &loaded)? {
                    self.disk_conflict(id, st, Some(&meta));
                    return Ok(());
                }
                let before = Self::encoding_state(st);
                st.encoding = loaded.encoding.clone();
                st.has_bom = loaded.has_bom;
                self.take_disk_text(id, st, &loaded, before)
            });
            if let Err(e) = result {
                tracing::warn!("reload {}: {e}", path.display());
            }
        }
    }
}
