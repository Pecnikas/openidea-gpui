//! The registry of open documents and the state of each.

#[cfg(test)]
use super::tests;
use super::{Documents};
use crate::settings::editorconfig::EditorConfigProps;
use crate::settings::file_defaults::{EncodingSource, FileDefaults};
use ide_core::error::ErrorKind;
use ide_core::{DocId, IdeError, IdeResult, LanguageId};
use ide_text::{Document, LineEnding};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) type Slot = Arc<Mutex<DocState>>;

#[derive(Default)]
pub(super) struct Registry {
    pub(super) docs: HashMap<DocId, RegEntry>,
    /// Both the path as given and its canonical form map to the document.
    pub(super) by_key: HashMap<PathBuf, DocId>,
}

pub(super) struct RegEntry {
    pub(super) slot: Slot,
    pub(super) refs: u32,
    pub(super) keys: Vec<PathBuf>,
    /// Disk path eligible for external sync (`None` for virtual, untitled, binary or archive buffers).
    pub(super) syncable_path: Option<PathBuf>,
}

#[derive(Clone)]
pub(super) struct DocState {
    pub(super) path: PathBuf,
    pub(super) doc: Document,
    pub(super) language: LanguageId,
    pub(super) ui_mode: Option<String>,
    pub(super) encoding: String,
    pub(super) has_bom: bool,
    pub(super) native_to_ascii: bool,
    pub(super) read_only: bool,
    /// The file is in one of the project's external libraries (and so opened read-only).
    pub(super) library: bool,
    /// Analysis observers register when the document opens, so this stays fixed until close.
    pub(super) large: bool,
    pub(super) too_large: bool,
    pub(super) editorconfig: Option<EditorConfigProps>,
    /// Observers were told about this document (not binary / too large).
    pub(super) observed: bool,
    pub(super) binary: bool,
    pub(super) dirty: bool,
    pub(super) can_reload_encoding: bool,
    /// The user picked `encoding`; reloads keep it instead of detecting again.
    pub(super) encoding_chosen: bool,
    /// The user converted the text to `encoding`; it is theirs to keep once a save writes it.
    pub(super) encoding_unsaved: bool,
    /// Disk state we last loaded or wrote; changes matching it are our own.
    pub(super) disk_mtime: f64,
    pub(super) disk_len: u64,
    /// The file changed on disk while this buffer had unsaved changes; autosave leaves it
    /// alone until the user saves explicitly or the buffer is reloaded.
    pub(super) disk_conflict: bool,
    /// External changes seen while the buffer had unsaved changes (each `disk_conflict`), so an
    /// undo of a refactoring can tell a write by another program from the IDE's own saves.
    pub(super) external_writes: u64,
    /// Text as of that disk state: an edit that returns to it (undo) leaves the document clean.
    /// `None` above the fixed snapshot budget, for virtual documents, and once a pending encoding,
    /// line-ending or BOM change makes the buffer differ from the file whatever the text.
    pub(super) clean_text: Option<Document>,
    pub(super) closed: bool,
    /// URI of a virtual document (no file behind it).
    pub(super) uri: Option<String>,
    /// Unix permission bits the file gets when a save creates it (a recovered file that no longer exists).
    pub(super) create_mode: Option<u32>,
}

impl DocState {
    /// The buffer matches the file on disk again, read or written at `mtime`.
    pub(super) fn synced(&mut self, mtime: f64, source_bytes: u64) {
        self.disk_mtime = mtime;
        self.disk_len = source_bytes;
        self.disk_conflict = false;
        self.clean_text = clean_snapshot(&self.doc, source_bytes);
    }

    /// The buffer holds `text` again, its file as just read: a save writes back the line breaks of `text` where their
    /// lines are unchanged. `detect`: the line ending becomes the most common one of `text`, or `.editorconfig`'s
    /// `end_of_line`, which applies to every line. Text without a line break has none to find: the buffer keeps its
    /// own, which for an empty file came from the settings.
    pub(super) fn reread(&mut self, text: &str, detect: bool) {
        match self.editorconfig.as_ref().and_then(|ec| ec.end_of_line) {
            Some(le) if detect => self.doc.set_line_ending(le),
            Some(_) => {}
            None => {
                let detect = detect && text.contains(['\n', '\r']);
                let le = if detect { LineEnding::detect(text) } else { self.doc.line_ending() };
                self.doc.reread(text, le);
            }
        }
    }

    /// The bytes saving `doc` with this document's encoding, BOM and conversion would write.
    pub(super) fn bytes_for_save(&self, doc: &Document) -> IdeResult<Vec<u8>> {
        let text = doc.text_for_save();
        Ok(if self.native_to_ascii {
            ide_vfs::encode_properties_ascii(&text).into_bytes()
        } else {
            ide_vfs::encode(&text, &self.encoding, self.has_bom)?
        })
    }

    /// Whether the file changed on disk since the buffer last matched it. A moved stamp with the
    /// same bytes (touch, a tool rewriting the file unchanged) is no change and its stamp is adopted. Reads the file
    /// only when the mtime moved but the length did not; without a clean text to compare (large
    /// files, a pending encoding, line-ending or BOM change, a reported conflict) a moved stamp counts.
    pub(super) fn changed_on_disk(&mut self, meta: &std::fs::Metadata) -> bool {
        let mtime = ide_vfs::mtime_ms(meta);
        if mtime == self.disk_mtime && meta.len() == self.disk_len {
            return false;
        }
        let same_bytes = meta.len() == self.disk_len
            && self.clean_text.as_ref().is_some_and(|clean| {
                self.bytes_for_save(clean).is_ok_and(|bytes| std::fs::read(&self.path).is_ok_and(|disk| disk == bytes))
            });
        if same_bytes {
            self.disk_mtime = mtime;
        }
        !same_bytes
    }
}

/// A file as a document of it starts out.
pub(super) struct Opened {
    pub(super) loaded: ide_vfs::LoadedText,
    pub(super) encoding_chosen: bool,
    pub(super) editorconfig: Option<EditorConfigProps>,
    pub(super) doc: Document,
    pub(super) encoding: String,
    pub(super) has_bom: bool,
    pub(super) native_to_ascii: bool,
}

const CLEAN_SNAPSHOT_LIMIT: u64 = 5 * 1024 * 1024;

pub(super) fn clean_snapshot(doc: &Document, source_bytes: u64) -> Option<Document> {
    (source_bytes <= CLEAN_SNAPSHOT_LIMIT).then(|| doc.clone())
}

pub(super) fn keys_for(path: &Path) -> Vec<PathBuf> {
    let mut keys = vec![path.to_path_buf()];
    if let Ok(canonical) = dunce::canonicalize(path)
        && canonical != path
    {
        keys.push(canonical);
    }
    keys
}

pub(super) fn canonicalize_document_path(path: &Path) -> std::io::Result<PathBuf> {
    #[cfg(test)]
    tests::before_canonicalize(path);
    dunce::canonicalize(path)
}

pub(super) fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Whether the file became binary under a text buffer. Decoding in a given encoding never reports
/// binary content, so the head is checked as detection does, except for UTF-16 text, which holds
/// NUL bytes; a buffer already holding such bytes was opened as text on purpose.
pub(super) fn turned_binary(st: &DocState, loaded: &ide_vfs::LoadedText) -> IdeResult<bool> {
    Ok(!loaded.binary
        && !loaded.encoding.starts_with("utf-16")
        && ide_vfs::probe(&st.path)?.binary
        && !st.bytes_for_save(&st.doc).is_ok_and(|bytes| ide_vfs::looks_binary(&bytes)))
}

/// Creates the empty file `path` with the permission bits `mode` (on Unix), so the save that fills it keeps them:
/// a recovered private file does not come back readable by everyone through the umask.
pub(super) fn create_with_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        options.mode(mode);
        options.open(path)?.set_permissions(std::fs::Permissions::from_mode(mode))
    }
    #[cfg(not(unix))]
    {
        let _ = mode;
        options.open(path).map(drop)
    }
}

pub(super) fn disk_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// Whether the file holds what saving `doc` would write; a buffer that can't be encoded counts.
pub(super) fn disk_holds(doc: &Document, encoding: &str, has_bom: bool, path: &Path) -> bool {
    ide_vfs::encode(&doc.text_for_save(), encoding, has_bom)
        .map(|bytes| bytes == std::fs::read(path).unwrap_or_default())
        .unwrap_or(true)
}

/// A [`disk_holds`] result taken outside the document lock, with the state it was taken from.
pub(super) struct DiskCheck {
    pub(super) path: PathBuf,
    pub(super) version: u32,
    pub(super) line_ending: LineEnding,
    pub(super) encoding: String,
    pub(super) has_bom: bool,
    pub(super) disk_mtime: f64,
    pub(super) disk_len: u64,
    pub(super) same: bool,
}

impl DiskCheck {
    /// The buffer, its encoding and the disk stamp it was synced with are still the ones checked.
    pub(super) fn still_applies(&self, st: &DocState) -> bool {
        self.path == st.path
            && self.version == st.doc.version()
            && self.line_ending == st.doc.line_ending()
            && self.encoding == st.encoding
            && self.has_bom == st.has_bom
            && self.disk_mtime == st.disk_mtime
            && self.disk_len == st.disk_len
    }
}

/// EditorConfig takes precedence over File Encodings for legacy text and ASCII labels.
/// UTF-16 is detected, not assumed; invalid UTF-8 still uses the File Encodings fallback.
pub(super) fn configured_fallback<'a>(
    defaults: &'a FileDefaults,
    path: &Path,
    editorconfig: Option<&EditorConfigProps>,
) -> Option<ide_vfs::Fallback<'a>> {
    let path = absolute(path);
    let charset = editorconfig.filter(|_| defaults.editorconfig).and_then(EditorConfigProps::encoding);
    let inherited = defaults.inherited_encoding_for(&path);
    let fallback = if inherited.source == EncodingSource::Folder && charset.is_some() {
        defaults.project_encoding_for(&path).fallback()
    } else {
        inherited.fallback()
    };
    match charset {
        Some(("utf-8", _)) => fallback.map(|f| ide_vfs::Fallback { ascii: false, ..f }),
        Some((encoding, _)) if !encoding.starts_with("utf-16") => Some(ide_vfs::Fallback { encoding, ascii: true }),
        _ => fallback,
    }
}

pub(super) fn read_only_error(path: &Path) -> IdeError {
    IdeError::new(ErrorKind::PermissionDenied, format!("{} is read-only", path.display()))
}

/// The synthetic key of an unsaved new-file buffer (`untitled:Untitled-1`);
/// minted by [`Documents::open_untitled`], replaced by a real path on save.
pub(super) fn is_untitled(path: &Path) -> bool {
    path.to_str().is_some_and(|p| p.starts_with("untitled:"))
}

impl Documents {
    pub(super) fn lookup(reg: &Registry, path: &Path) -> Option<DocId> {
        if let Some(id) = reg.by_key.get(path) {
            return Some(*id);
        }
        if reg.docs.is_empty() {
            return None;
        }
        canonicalize_document_path(path).ok().and_then(|c| reg.by_key.get(&c).copied())
    }
}
