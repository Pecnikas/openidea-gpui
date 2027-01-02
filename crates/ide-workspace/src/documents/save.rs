//! Saving, and conflicts with the file on disk.

use super::{DocumentInfo, Documents};
use crate::documents::state::{DocState, Slot, absolute, create_with_mode, disk_len, is_untitled, keys_for};
use ide_core::error::ErrorKind;
use ide_core::{DocId, IdeError, IdeEvent, IdeResult};
use ide_text::LineEnding;
use std::path::Path;

impl Documents {
    /// Writes the document with its original encoding, BOM and line ending.
    /// A clean document is not rewritten.
    pub fn save(&self, doc: DocId) -> IdeResult<()> {
        self.save_document(doc, false).map(|_| ())
    }

    /// [`save`](Self::save), or [`autosave`](Self::autosave) with `autosave`, giving the bytes
    /// written; `None` when nothing was.
    pub fn save_written(&self, doc: DocId, autosave: bool) -> IdeResult<(bool, Option<Vec<u8>>)> {
        self.save_document(doc, autosave)
    }

    /// An automatic save (switching tabs, the window losing focus): `false` when the file changed
    /// on disk after this buffer was edited, which only an explicit save may overwrite.
    pub fn autosave(&self, doc: DocId) -> IdeResult<bool> {
        Ok(self.save_document(doc, true)?.0)
    }

    /// Checks under `operations`, then writes, records the save and notifies observers holding only
    /// the document lock, so edits of other documents can proceed meanwhile.
    fn save_document(&self, doc: DocId, autosave: bool) -> IdeResult<(bool, Option<Vec<u8>>)> {
        let slot;
        let mut st;
        {
            let _operation = self.operations.lock();
            slot = self.slot(doc)?;
            st = slot.lock();
            if st.closed {
                return Err(IdeError::not_found(format!("document {doc} is not open")));
            }
            if autosave {
                self.check_disk_conflict(doc, &mut st);
                if st.dirty && st.disk_conflict {
                    return Ok((false, None));
                }
            } else if !st.dirty && st.disk_conflict && st.uri.is_none() && !st.path.exists() {
                // An explicit save writes a deleted file's buffer again even when it holds the text the buffer was
                // opened with: recovered empty text of a missing file is still a file to create.
                st.dirty = true;
            }
            if !st.dirty || st.uri.is_some() {
                return Ok((true, None));
            }
        }
        self.wait_save_io_block();
        let written = self.write(doc, &mut st)?;
        Ok((true, written))
    }

    /// An unsaved buffer whose file another program wrote or deleted: the watcher event may not
    /// have arrived yet, so check the file now. A deletion is only noticed here (the watcher
    /// passes documents created and modified paths only), and must not be recreated by autosave.
    pub(super) fn check_disk_conflict(&self, doc: DocId, st: &mut DocState) {
        if st.dirty && !st.disk_conflict && st.uri.is_none() {
            match std::fs::metadata(&st.path) {
                Ok(meta) if st.changed_on_disk(&meta) => self.disk_conflict(doc, st, Some(&meta)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.disk_conflict(doc, st, None),
                _ => {}
            }
        }
    }

    /// `meta`: the file's new state, `None` when it no longer exists.
    pub(super) fn disk_conflict(&self, doc: DocId, st: &mut DocState, meta: Option<&std::fs::Metadata>) {
        if let Some(meta) = meta {
            st.disk_mtime = ide_vfs::mtime_ms(meta);
            st.disk_len = meta.len();
        }
        st.disk_conflict = true;
        st.external_writes += 1;
        // The text read before no longer matches the file: undoing back to it is not clean.
        st.clean_text = None;
        self.sink.emit(IdeEvent::DocDiskConflict {
            doc,
            path: st.path.to_string_lossy().into_owned(),
            deleted: meta.is_none(),
        });
    }

    /// The bytes written, `None` when the document needed no save.
    pub(super) fn write(&self, doc: DocId, st: &mut DocState) -> IdeResult<Option<Vec<u8>>> {
        {
            if !st.dirty || st.uri.is_some() {
                return Ok(None);
            }
            // A buffer kept over a deleted folder (or recovered after one was deleted) writes the folder again.
            if let Some(parent) = st.path.parent().filter(|p| !p.as_os_str().is_empty() && !p.exists()) {
                std::fs::create_dir_all(parent)?;
            }
            let text = st.doc.text_for_save();
            if let Some(mode) = st.create_mode.take()
                && !st.path.exists()
            {
                create_with_mode(&st.path, mode)?;
            }
            let (mtime, bytes) = Self::save_buffer(st, &st.path, &text)?;
            st.doc.saved(&text);
            st.synced(mtime, disk_len(&st.path));
            self.set_dirty(doc, st, false);
            if st.observed {
                let text = st.doc.text();
                for o in self.observers() {
                    o.saved(doc, &st.path, &text, &bytes);
                }
            }
            Ok(Some(bytes))
        }
    }

    /// Writes `text`, the buffer's as a save writes it, with the document's encoding, BOM, line ending and file-type conversion.
    /// Returns the new mtime and the bytes the file holds after the save.
    fn save_buffer(st: &DocState, target: &Path, text: &str) -> IdeResult<(f64, Vec<u8>)> {
        if st.native_to_ascii {
            ide_vfs::save_properties_text(target, text)
        } else {
            let bytes = ide_vfs::encode(text, &st.encoding, st.has_bom)?;
            Ok((ide_vfs::save_file(target, &bytes)?, bytes))
        }
    }

    /// [`save_buffer`](Self::save_buffer), creating missing parent folders.
    fn write_to(st: &DocState, target: &Path) -> IdeResult<(f64, Vec<u8>)> {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::save_buffer(st, target, &st.doc.text_for_save())
    }

    /// Writes `text` to `target` the way saving `doc` would (line ending, encoding, properties escapes) and
    /// leaves the document as it is. Refuses a target that is open as another document, and without `replace` one that
    /// exists by the time it is written.
    pub fn save_copy(&self, doc: DocId, target: &Path, text: &str, replace: bool) -> IdeResult<()> {
        let _operation = self.operations.lock();
        if is_untitled(target) {
            return Err(IdeError::invalid("cannot save over an untitled buffer"));
        }
        let target = absolute(target);
        if Self::lookup(&self.registry.lock(), &target).is_some_and(|other| other != doc) {
            return Err(IdeError::invalid(format!("{} is already open", target.display())));
        }
        self.with_doc(doc, |st| {
            // From the document: the copy keeps the line breaks a save writes for the lines `text` shares with it.
            let mut copy = st.doc.clone();
            copy.replace_all(text);
            if !replace {
                return ide_vfs::create_file_bytes(&target, &st.bytes_for_save(&copy)?);
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            Self::save_buffer(st, &target, &copy.text_for_save()).map(drop)
        })
    }

    /// Save As for an untitled buffer: writes it to `target` (creating missing
    /// parent folders) and turns it into a regular file document — the buffer
    /// keeps its identity (undo history, version), the registry is re-keyed and
    /// the language is re-detected from the new path. The target path must not
    /// be open as another document.
    pub fn save_as(&self, doc: DocId, target: &Path) -> IdeResult<DocumentInfo> {
        let _operation = self.operations.lock();
        // The caller picks a real file path; an `untitled:` key is never one
        // (and must not be resolved against the working directory either).
        if is_untitled(target) {
            return Err(IdeError::invalid("cannot save over an untitled buffer"));
        }
        let target = absolute(target);
        {
            let reg = self.registry.lock();
            if let Some(other) = Self::lookup(&reg, &target)
                && other != doc
            {
                return Err(IdeError::invalid(format!("{} is already open", target.display())));
            }
        }
        self.with_doc(doc, |st| {
            if st.uri.is_none() || !is_untitled(&st.path) {
                return Err(IdeError::invalid("only an untitled document can be saved to a new path"));
            }
            let (mtime, bytes) = Self::write_to(st, &target)?;
            // Re-key the registry before anyone opens the new path in parallel.
            let keys = keys_for(&target);
            {
                let mut reg = self.registry.lock();
                let old_keys = match reg.docs.get_mut(&doc) {
                    Some(entry) => std::mem::take(&mut entry.keys),
                    None => return Err(IdeError::not_found("document closed while saving")),
                };
                for k in &old_keys {
                    if reg.by_key.get(k) == Some(&doc) {
                        reg.by_key.remove(k);
                    }
                }
                for k in &keys {
                    reg.by_key.insert(k.clone(), doc);
                }
                if let Some(entry) = reg.docs.get_mut(&doc) {
                    entry.keys = keys;
                    entry.syncable_path = (!ide_vfs::is_archive_path(&target)).then(|| target.clone());
                }
            }
            let old_path = std::mem::replace(&mut st.path, target.clone());
            st.uri = None;
            let defaults = self.file_defaults();
            let language = (self.detect_language)(&st.path, Some(&st.doc.text()));
            let ui_mode = (self.detect_ui_mode)(&st.path, &language);
            let language_changed = language != st.language;
            st.language = language.clone();
            st.ui_mode = ui_mode;
            st.editorconfig = if defaults.editorconfig { self.editorconfig.resolve(&st.path) } else { None };
            st.native_to_ascii = defaults.native_to_ascii_for(&st.path);
            st.synced(mtime, disk_len(&st.path));
            self.set_dirty(doc, st, false);
            let info = Self::info(doc, st);
            if st.observed {
                for o in self.observers() {
                    o.closed(doc, &old_path);
                    o.opened(&info);
                    o.saved(doc, &st.path, &st.doc.text(), &bytes);
                }
            }
            if language_changed {
                self.sink.emit(IdeEvent::DocLanguage { doc, language, ui_mode: st.ui_mode.clone() });
            }
            Ok(info)
        })
    }

    /// Copies the document without changing the source: an unmodified one as its file's bytes, as a
    /// closed file is copied, one with unsaved changes as its buffer. An existing target is never overwritten.
    pub fn copy_as(&self, doc: DocId, target: &Path) -> IdeResult<bool> {
        // Keep the operation lock across the target check and write so opening cannot race the copy.
        let _operation = self.operations.lock();
        if is_untitled(target) {
            return Err(IdeError::invalid("cannot copy over an untitled buffer"));
        }
        let target = absolute(target);
        {
            let reg = self.registry.lock();
            match Self::lookup(&reg, &target) {
                Some(other) if other != doc => {
                    return Err(IdeError::invalid(format!("{} is already open", target.display())));
                }
                Some(_) => return Ok(false),
                None => {}
            }
        }
        let slot = self.slot(doc)?;
        let st = slot.lock();
        if st.closed {
            return Err(IdeError::not_found(format!("document {doc} is not open")));
        }
        if st.uri.is_some() || ide_vfs::is_archive_path(&st.path) {
            return Err(IdeError::invalid("only a file document can be copied to a new path"));
        }
        // Claims the name, so whatever exists there is refused; `write_to` would replace it.
        ide_vfs::create_file(&target)?;
        // Re-encoding a clean buffer would unify mixed line endings and empty a binary file opened as text.
        let copied = if st.dirty || st.disk_conflict || !st.path.is_file() {
            Self::write_to(&st, &target).map(|_| ())
        } else {
            std::fs::copy(&st.path, &target).map(|_| ()).map_err(IdeError::from)
        };
        copied.inspect_err(|_| {
            let _ = std::fs::remove_file(&target);
        })?;
        Ok(true)
    }

    /// Whether any open document still has unsaved edits.
    ///
    /// Slots are locked only after the registry lock is dropped. `save_as` holds a slot and then
    /// locks the registry, so the opposite order deadlocks.
    pub fn has_unsaved_changes(&self) -> bool {
        let slots: Vec<Slot> = {
            let reg = self.registry.lock();
            reg.docs.values().map(|e| e.slot.clone()).collect()
        };
        slots.iter().any(|slot| slot.lock().dirty)
    }

    /// Saves every dirty document; reports the first failure after trying all.
    pub fn save_all(&self) -> IdeResult<()> {
        let ids: Vec<DocId> = self.registry.lock().docs.keys().copied().collect();
        let mut first_err = None;
        for id in ids {
            match self.save(id) {
                Ok(()) => {}
                Err(e) if e.kind == ErrorKind::NotFound && self.slot(id).is_err() => {} // closed meanwhile
                Err(e) => {
                    tracing::warn!("save {id}: {e}");
                    first_err.get_or_insert(e);
                }
            }
        }
        first_err.map_or(Ok(()), Err)
    }

    /// The bytes saving `text`, with `\n` line breaks, would put in the file of `path`: in the
    /// encoding, with the BOM and the line endings its document has, or would open with. `None`
    /// when that cannot be told. Only reads: no document is opened, referenced or closed.
    pub fn bytes_as_saved(&self, path: &Path, text: &str) -> Option<Vec<u8>> {
        if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
            return None;
        }
        let encode = |line_ending: LineEnding, encoding: &str, has_bom: bool, native_to_ascii: bool| {
            let text = text.replace('\n', line_ending.as_str());
            Ok(if native_to_ascii {
                ide_vfs::encode_properties_ascii(&text).into_bytes()
            } else {
                ide_vfs::encode(&text, encoding, has_bom)?
            })
        };
        let bytes: IdeResult<Vec<u8>> = match self.by_path(path) {
            Some(id) => {
                self.with_doc(id, |st| encode(st.doc.line_ending(), &st.encoding, st.has_bom, st.native_to_ascii))
            }
            None => self.as_opened(path).and_then(|opened| {
                if opened.loaded.binary {
                    return Err(IdeError::invalid("binary file"));
                }
                encode(opened.doc.line_ending(), &opened.encoding, opened.has_bom, opened.native_to_ascii)
            }),
        };
        bytes.ok()
    }
}
