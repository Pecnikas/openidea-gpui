//! Opening and closing documents.

use super::{DocumentEncoding, DocumentInfo, Documents};
use crate::documents::state::{
    DocState, Opened, RegEntry, Slot, absolute, clean_snapshot, is_untitled, keys_for,
};
use crate::settings::file_defaults::EncodingSource;
use ide_core::{DocId, IdeError, IdeResult, LanguageId};
use ide_text::{Document, LineEnding};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;

impl Documents {
    /// What opening `path` would make of the file, without registering a document.
    pub(super) fn as_opened(&self, path: &Path) -> IdeResult<Opened> {
        let defaults = self.file_defaults();
        let editorconfig = self.editorconfig_for(path, &defaults);
        let (loaded, encoding_chosen) = Self::load_with_defaults(path, &defaults, editorconfig.as_ref())?;
        let editorconfig = editorconfig.filter(|_| !loaded.binary);
        let empty_file = !ide_vfs::is_archive_path(path) && std::fs::metadata(path).is_ok_and(|m| m.len() == 0);
        let mut doc = Document::new(&loaded.text);
        let (mut encoding, mut has_bom) = (loaded.encoding.clone(), loaded.has_bom);
        // An empty file has nothing to detect: Code Style / File Encodings defaults apply.
        if empty_file && !loaded.binary {
            doc.set_line_ending(defaults.line_ending);
            if !encoding_chosen {
                let configured = defaults.configured_encoding_for(&absolute(path));
                encoding = match configured.source {
                    EncodingSource::Folder => configured.label.to_owned(),
                    _ => defaults.encoding.clone(),
                };
                has_bom = encoding == "utf-8" && defaults.utf8_bom;
            }
        }
        if let Some(ec) = &editorconfig {
            if let Some(le) = ec.end_of_line {
                doc.set_line_ending(le);
            }
            if let Some((enc, bom)) = ec.encoding()
                && empty_file
                && !encoding_chosen
            {
                (encoding, has_bom) = (enc.to_owned(), bom);
            }
        }
        let native_to_ascii = !loaded.binary && defaults.native_to_ascii_for(path);
        Ok(Opened { loaded, encoding_chosen, editorconfig, doc, encoding, has_bom, native_to_ascii })
    }

    /// Opens (or re-references) the document at `path`.
    pub fn open(&self, path: &Path) -> IdeResult<DocumentInfo> {
        let _operation = self.operations.lock();
        if let Some(info) = self.reopen(path) {
            return Ok(info);
        }
        let Opened { loaded, encoding_chosen, editorconfig, doc, encoding, has_bom, native_to_ascii } =
            self.as_opened(path)?;
        let language = (self.detect_language)(path, Some(&loaded.text));
        let ui_mode = (self.detect_ui_mode)(path, &language);
        // Archive entries (`<jar>!/<entry>`) are read-only and kept from language
        // servers and Local History, which only know real files.
        let in_archive = ide_vfs::is_archive_path(path);
        let meta = if in_archive { None } else { std::fs::metadata(path).ok() };
        let writable = !in_archive && meta.as_ref().map(|m| !m.permissions().readonly()).unwrap_or(true);
        let library = !in_archive && self.libraries.read().1.contains(path);
        let observed = !(loaded.binary || loaded.too_large || in_archive);
        // The loaded text doubles as the IPC copy when normalization had nothing
        // to do, so a huge file is held at most twice (rope + response).
        let ipc_text = (!loaded.text.contains('\r')).then_some(loaded.text);
        let clean_text = clean_snapshot(&doc, loaded.source_bytes);
        let state = DocState {
            path: path.to_path_buf(),
            doc,
            language,
            ui_mode,
            encoding,
            has_bom,
            native_to_ascii,
            read_only: !observed || !writable || library,
            library,
            large: loaded.large,
            too_large: loaded.too_large,
            editorconfig,
            observed,
            binary: loaded.binary,
            dirty: false,
            can_reload_encoding: true,
            encoding_chosen,
            encoding_unsaved: false,
            disk_mtime: loaded.mtime_ms,
            disk_len: loaded.source_bytes,
            disk_conflict: false,
            external_writes: 0,
            clean_text,
            closed: false,
            create_mode: None,
            uri: None,
        };
        let slot: Slot = Arc::new(Mutex::new(state));
        let st = slot.lock();
        let id = {
            let mut reg = self.registry.lock();
            if Self::lookup(&reg, path).is_some() {
                // Lost a race with a concurrent open of the same file.
                drop(reg);
                drop(st);
                return self.reopen(path).ok_or_else(|| IdeError::internal("document vanished while opening"));
            }
            let id = DocId::next();
            let keys = keys_for(path);
            for k in &keys {
                reg.by_key.insert(k.clone(), id);
            }
            let syncable_path = (!loaded.binary && !in_archive).then(|| path.to_path_buf());
            reg.docs.insert(id, RegEntry { slot: slot.clone(), refs: 1, keys, syncable_path });
            id
        };
        let info = match ipc_text {
            Some(text) => Self::info_with_text(id, &st, text),
            None => Self::info(id, &st),
        };
        if st.observed {
            for o in self.observers() {
                o.opened(&info);
            }
        }
        Ok(info)
    }

    /// Opens (or re-references) an empty buffer for a file that no longer exists, to put recovered unsaved
    /// text into. It starts in conflict with the disk as a file deleted under its buffer: an explicit save
    /// writes the file again, an automatic one does not. Fails when the file exists; open it then.
    ///
    /// `mode`: the permission bits the file had (Unix); the save that creates it again gives it those, or owner-only
    /// access when they are not known.
    pub fn open_missing(&self, path: &Path, mode: Option<u32>) -> IdeResult<DocumentInfo> {
        let _operation = self.operations.lock();
        if let Some(info) = self.reopen(path) {
            return Ok(info);
        }
        if path.exists() {
            return Err(IdeError::invalid(format!("{} exists", path.display())));
        }
        let defaults = self.file_defaults();
        let editorconfig = self.editorconfig_for(path, &defaults);
        let language = (self.detect_language)(path, None);
        let ui_mode = (self.detect_ui_mode)(path, &language);
        let mut doc = Document::new("");
        doc.set_line_ending(defaults.line_ending);
        let configured = defaults.configured_encoding_for(&absolute(path));
        let chosen = matches!(configured.source, EncodingSource::File | EncodingSource::Folder);
        let encoding = if chosen { configured.label.to_owned() } else { defaults.encoding.clone() };
        let (mut encoding, mut has_bom) = (encoding.clone(), encoding == "utf-8" && defaults.utf8_bom);
        if let Some(ec) = &editorconfig {
            if let Some(le) = ec.end_of_line {
                doc.set_line_ending(le);
            }
            if let Some((enc, bom)) = ec.encoding()
                && configured.source != EncodingSource::File
            {
                (encoding, has_bom) = (enc.to_owned(), bom);
            }
        }
        let state = DocState {
            path: path.to_path_buf(),
            doc,
            language,
            ui_mode,
            encoding,
            has_bom,
            native_to_ascii: defaults.native_to_ascii_for(path),
            read_only: false,
            library: false,
            large: false,
            too_large: false,
            editorconfig,
            observed: true,
            binary: false,
            dirty: false,
            can_reload_encoding: false,
            encoding_chosen: false,
            encoding_unsaved: false,
            disk_mtime: 0.0,
            disk_len: 0,
            disk_conflict: true,
            external_writes: 0,
            clean_text: None,
            closed: false,
            create_mode: Some(mode.unwrap_or(0o600) & 0o7777),
            uri: None,
        };
        let slot: Slot = Arc::new(Mutex::new(state));
        let st = slot.lock();
        let id = {
            let mut reg = self.registry.lock();
            if Self::lookup(&reg, path).is_some() {
                drop(reg);
                drop(st);
                return self.reopen(path).ok_or_else(|| IdeError::internal("document vanished while opening"));
            }
            let id = DocId::next();
            let keys = keys_for(path);
            for k in &keys {
                reg.by_key.insert(k.clone(), id);
            }
            reg.docs
                .insert(id, RegEntry { slot: slot.clone(), refs: 1, keys, syncable_path: Some(path.to_path_buf()) });
            id
        };
        let info = Self::info(id, &st);
        for o in self.observers() {
            o.opened(&info);
        }
        Ok(info)
    }

    /// Opens (or re-references) a read-only virtual document: contents a
    /// language server provides for a non-`file:` URI. It is keyed by the URI,
    /// never touches the disk and cannot be edited or saved. `encoding` /
    /// `has_bom` describe how the content was decoded (not a guess);
    /// `can_reload_encoding` tells whether [`Documents::replace_virtual`] can
    /// re-decode it ("Reload with Encoding").
    pub fn open_virtual(
        &self,
        uri: &str,
        language: LanguageId,
        text: &str,
        encoding: &str,
        has_bom: bool,
        can_reload_encoding: bool,
    ) -> IdeResult<DocumentInfo> {
        let _operation = self.operations.lock();
        let key = PathBuf::from(uri);
        if let Some(info) = self.reopen(&key) {
            return Ok(info);
        }
        let max_code_insight_bytes = self.max_code_insight_bytes();
        let state = DocState {
            path: key.clone(),
            doc: Document::new(text),
            language,
            ui_mode: None,
            encoding: encoding.into(),
            has_bom,
            native_to_ascii: false,
            read_only: true,
            library: false,
            large: text.len() as u64 > max_code_insight_bytes,
            too_large: false,
            editorconfig: None,
            observed: true,
            binary: false,
            dirty: false,
            can_reload_encoding,
            encoding_chosen: false,
            encoding_unsaved: false,
            disk_mtime: 0.0,
            disk_len: 0,
            disk_conflict: false,
            external_writes: 0,
            clean_text: None,
            closed: false,
            create_mode: None,
            uri: Some(uri.to_owned()),
        };
        let slot: Slot = Arc::new(Mutex::new(state));
        let st = slot.lock();
        let id = {
            let mut reg = self.registry.lock();
            if reg.by_key.contains_key(&key) {
                drop(reg);
                drop(st);
                return self.reopen(&key).ok_or_else(|| IdeError::internal("document vanished while opening"));
            }
            let id = DocId::next();
            reg.by_key.insert(key.clone(), id);
            reg.docs.insert(id, RegEntry { slot: slot.clone(), refs: 1, keys: vec![key], syncable_path: None });
            id
        };
        let info = Self::info(id, &st);
        for o in self.observers() {
            o.opened(&info);
        }
        Ok(info)
    }

    /// Opens (or re-references) an editable buffer without a file behind it:
    /// a new-file tab ("Untitled-1"). Keyed by an `untitled:` URI like virtual
    /// documents, so it never touches the disk until [`Documents::save_as`]
    /// gives it a path (which also re-detects the language). Encoding, BOM and
    /// line ending come from the file defaults. `name` re-references an
    /// existing buffer (`Some("untitled:Untitled-1")`); `None` mints the
    /// first free one.
    pub fn open_untitled(&self, name: Option<&str>) -> IdeResult<DocumentInfo> {
        let _operation = self.operations.lock();
        let key = name.map(PathBuf::from).unwrap_or_else(|| self.next_untitled_key());
        if let Some(info) = self.reopen(&key) {
            return Ok(info);
        }
        let defaults = self.file_defaults();
        let mut doc = Document::new("");
        doc.set_line_ending(defaults.line_ending);
        let state = DocState {
            path: key.clone(),
            doc,
            language: LanguageId::plain_text(),
            ui_mode: None,
            encoding: defaults.encoding.clone(),
            has_bom: defaults.encoding == "utf-8" && defaults.utf8_bom,
            native_to_ascii: false,
            read_only: false,
            library: false,
            large: false,
            too_large: false,
            editorconfig: None,
            observed: true,
            binary: false,
            dirty: false,
            can_reload_encoding: false,
            encoding_chosen: false,
            encoding_unsaved: false,
            disk_mtime: 0.0,
            disk_len: 0,
            disk_conflict: false,
            external_writes: 0,
            clean_text: None,
            closed: false,
            create_mode: None,
            uri: Some(key.to_string_lossy().into_owned()),
        };
        let slot: Slot = Arc::new(Mutex::new(state));
        let st = slot.lock();
        let id = {
            let mut reg = self.registry.lock();
            if reg.by_key.contains_key(&key) {
                // Lost a race with a concurrent open of the same untitled buffer.
                drop(reg);
                drop(st);
                return self.reopen(&key).ok_or_else(|| IdeError::internal("document vanished while opening"));
            }
            let id = DocId::next();
            reg.by_key.insert(key.clone(), id);
            reg.docs.insert(id, RegEntry { slot: slot.clone(), refs: 1, keys: vec![key], syncable_path: None });
            id
        };
        let info = Self::info(id, &st);
        for o in self.observers() {
            o.opened(&info);
        }
        Ok(info)
    }

    /// The first free `untitled:Untitled-N` key.
    fn next_untitled_key(&self) -> PathBuf {
        let reg = self.registry.lock();
        let mut n = 1;
        while reg.by_key.contains_key(&PathBuf::from(format!("untitled:Untitled-{n}"))) {
            n += 1;
        }
        PathBuf::from(format!("untitled:Untitled-{n}"))
    }

    fn reopen(&self, path: &Path) -> Option<DocumentInfo> {
        let slot = {
            let mut reg = self.registry.lock();
            let id = Self::lookup(&reg, path)?;
            let entry = reg.docs.get_mut(&id)?;
            entry.refs += 1;
            (id, entry.slot.clone())
        };
        let st = slot.1.lock();
        Some(Self::info(slot.0, &st))
    }

    pub fn close(&self, doc: DocId) {
        let _operation = self.operations.lock();
        let slot = {
            let mut reg = self.registry.lock();
            let Some(entry) = reg.docs.get_mut(&doc) else { return };
            entry.refs = entry.refs.saturating_sub(1);
            if entry.refs > 0 {
                return;
            }
            let entry = reg.docs.remove(&doc).expect("present");
            for k in &entry.keys {
                if reg.by_key.get(k) == Some(&doc) {
                    reg.by_key.remove(k);
                }
            }
            entry.slot
        };
        let mut st = slot.lock();
        st.closed = true;
        // A buffer closed with changes (Don't Save) has nothing left to save.
        self.set_dirty(doc, &mut st, false);
        for o in self.observers() {
            if st.observed || st.too_large && o.follows_large() {
                o.closed(doc, &st.path);
            }
        }
    }

    /// Releases client-held document references when a remote window disconnects:
    /// clean documents close so external changes on disk are picked up cleanly on
    /// reopen, while dirty buffers remain registered (`refs = 0`) so reconnecting
    /// after a dropped connection keeps unsaved edits without leaking refcounts.
    pub fn release_client_refs(&self) {
        let _operation = self.operations.lock();
        let mut to_close = Vec::new();
        {
            let mut reg = self.registry.lock();
            let ids: Vec<DocId> = reg.docs.keys().copied().collect();
            for id in ids {
                let dirty = reg.docs.get(&id).is_some_and(|e| e.slot.lock().dirty);
                if dirty {
                    if let Some(entry) = reg.docs.get_mut(&id) {
                        entry.refs = 0;
                    }
                } else if let Some(entry) = reg.docs.remove(&id) {
                    for k in &entry.keys {
                        if reg.by_key.get(k) == Some(&id) {
                            reg.by_key.remove(k);
                        }
                    }
                    to_close.push((id, entry.slot));
                }
            }
        }
        let observers = self.observers();
        for (doc, slot) in to_close {
            let mut st = slot.lock();
            st.closed = true;
            if st.observed {
                for o in &observers {
                    o.closed(doc, &st.path);
                }
            }
        }
    }

    /// The open untitled buffers: `(key, text, dirty)` — they belong to the
    /// window rather than a project, and [`Documents::restore_untitled_buffer`]
    /// carries them into a project's fresh document registry.
    pub fn untitled_buffers(&self) -> Vec<(String, String, bool)> {
        let slots: Vec<Slot> = self.registry.lock().docs.values().map(|e| e.slot.clone()).collect();
        let mut out = Vec::new();
        for slot in slots {
            let st = slot.lock();
            if !st.closed && is_untitled(&st.path) {
                out.push((st.path.to_string_lossy().into_owned(), st.doc.text(), st.dirty));
            }
        }
        out
    }

    /// Recreates an untitled buffer carried over from the window's previous
    /// project: same key, same text, same dirty flag.
    pub fn restore_untitled_buffer(&self, key: &str, text: &str, dirty: bool) -> IdeResult<()> {
        let info = self.open_untitled(Some(key))?;
        if info.text != text {
            self.replace_all(info.id, text)?;
        }
        // `replace_all` marks the buffer dirty; the carried flag is authoritative.
        self.with_doc(info.id, |st| {
            self.set_dirty(info.id, st, dirty);
            Ok(())
        })?;
        Ok(())
    }

    /// Re-decoded content of a virtual document ("Reload with Encoding"):
    /// replaces the text and the encoding label, keeping the document
    /// read-only and clean. The caller re-reads the origin (archive entry,
    /// language server, Git blob) with the chosen encoding first.
    pub fn replace_virtual(
        &self,
        doc: DocId,
        text: &str,
        encoding: &str,
        has_bom: bool,
    ) -> IdeResult<DocumentEncoding> {
        self.with_doc(doc, |st| {
            if st.uri.is_none() {
                return Err(IdeError::invalid("not a virtual document"));
            }
            ide_vfs::encode("", encoding, false)?;
            st.doc.set_line_ending(LineEnding::detect(text));
            self.replace_locked(doc, st, text)?;
            st.encoding = encoding.to_owned();
            st.has_bom = has_bom;
            // Reloading is not an edit: the buffer matches its source again.
            self.set_dirty(doc, st, false);
            Ok(DocumentEncoding { encoding: st.encoding.clone(), has_bom: st.has_bom })
        })
    }
}
