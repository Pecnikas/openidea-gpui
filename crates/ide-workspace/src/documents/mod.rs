//! Open documents: their text, versions and files.

mod disk;
mod edit;
mod encoding;
mod load;
mod open;
mod save;
mod state;
#[cfg(test)]
mod tests;
mod workspace_edit;

use crate::files::libraries::LibraryRoots;
use crate::settings::editorconfig::{EditorConfig, EditorConfigProps};
use crate::settings::file_defaults::FileDefaults;
use ide_core::error::ErrorKind;
use ide_core::{ChangeSet, DocId, IdeError, IdeResult, LanguageId, SharedSink};
use ide_text::{AppliedChange, ByteEdit, Document, LineEnding};
use load::head_on_disk;
use parking_lot::{Mutex, ReentrantMutex, RwLock};
use serde::{Deserialize, Serialize};
use state::{DocState, Registry, Slot, canonicalize_document_path, is_untitled, read_only_error};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the UI needs to show an opened document.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentInfo {
    pub id: DocId,
    pub path: ide_core::IpcPath,
    pub text: String,
    pub version: u32,
    pub language: LanguageId,
    pub encoding: String,
    pub has_bom: bool,
    pub line_ending: LineEnding,
    pub read_only: bool,
    pub dirty: bool,
    /// Whether "Reload with Encoding" can re-decode this document's source
    /// bytes: true for files and virtual documents the backend can re-read
    /// (archive entries, JDT sources with an editable attachment encoding,
    /// Git revisions); false for server-generated content (decompiled code).
    pub can_reload_encoding: bool,
    /// Marks files above the editor's code insight size limit for reduced editor
    /// features such as disabling language servers and folding.
    pub large: bool,
    /// File exceeds the hard editing limit independently of the code insight preference.
    #[serde(default)]
    pub too_large: bool,
    /// Effective `.editorconfig` properties, when any section applies.
    pub editorconfig: Option<EditorConfigProps>,
    /// Set for read-only virtual documents (library classes a language server
    /// provides, e.g. `jdt://…`); `path` then holds the same URI.
    pub uri: Option<String>,
    /// Editor mode replacing the language's own one (an Angular project's
    /// HTML templates).
    pub ui_mode: Option<String>,
    /// Unix permission bits of the file when this was made, or those a missing one gets when it is saved: what a window
    /// on another machine keeps with unsaved text, for a recovery that has to make the file again.
    #[serde(default)]
    pub mode: Option<u32>,
}

/// The language and editor mode a file is shown with, like `DocumentInfo`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentLanguage {
    pub language: LanguageId,
    /// Editor mode replacing the language's own one (`DocumentInfo::ui_mode`).
    pub ui_mode: Option<String>,
}

/// Encoding and BOM currently applied to an open document.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentEncoding {
    pub encoding: String,
    pub has_bom: bool,
}

/// Current text and identity of a document, for analyses (outline, folding).
#[derive(Clone, Debug)]
pub struct TextSnapshot {
    pub version: u32,
    pub language: LanguageId,
    pub large: bool,
    pub text: String,
}

/// Language of a file from its path and its text, or the beginning of it: at least the first line (hashbangs).
pub type DetectLanguage = dyn Fn(&Path, Option<&str>) -> LanguageId + Send + Sync;

/// Editor mode of a file replacing its language's own one; `None` keeps it.
pub type DetectUiMode = dyn Fn(&Path, &LanguageId) -> Option<String> + Send + Sync;

struct DocumentPatch<'a> {
    base_version: u32,
    changes: ChangeSet,
    applied: &'a [AppliedChange],
    edits: &'a [ByteEdit],
    workspace_edit: bool,
    from_disk: bool,
}

/// Registry of open documents keyed by path, with ref-counting so split
/// editors on the same file share one buffer.
///
/// Every document has its own lock; operations on one document are serialized
/// and observers see them in version order.
pub struct Documents {
    /// Workspace transactions hold this across preflight/commit/rollback; ordinary
    /// operations re-enter it while accessing the individual document locks.
    operations: ReentrantMutex<()>,
    workspace_edits: Arc<Mutex<workspace_edit::History>>,
    workspace_edit_active: std::sync::atomic::AtomicBool,
    /// The workspace edit that changes the documents right now, by its id in the history; 0 for none.
    refactoring: std::sync::atomic::AtomicU32,
    /// Holds the report of the next workspace edit until it gets a message, for tests.
    report_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    file_move_active: std::sync::atomic::AtomicBool,
    registry: Mutex<Registry>,
    observers: RwLock<Vec<Arc<dyn DocumentObserver>>>,
    sink: SharedSink,
    detect_language: Box<DetectLanguage>,
    detect_ui_mode: Box<DetectUiMode>,
    editorconfig: EditorConfig,
    /// Shared so readers get a cheap snapshot; writers copy it only when a reader still holds it.
    defaults: RwLock<Arc<FileDefaults>>,
    /// The project's external libraries: their files open read-only. Kept with the number of the scan
    /// that found them, so an older scan finishing late changes nothing.
    libraries: RwLock<(u64, LibraryRoots)>,

    /// Integration-test stall of the next save's disk write. Empty in production.
    save_io_block: Mutex<Option<SaveIoBlock>>,
}

/// Holds the next [`Documents::save`] in its disk write until `release` delivers a message.
#[doc(hidden)]
pub struct SaveIoBlock {
    pub entered: std::sync::mpsc::Sender<()>,
    pub release: std::sync::mpsc::Receiver<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOrigin {
    User,
    Disk,
    AgentTool,
    Ide,
}

/// Hook so other subsystems (LSP sync, local history) observe document life-cycle
/// without `ide-workspace` depending on them.
///
/// Callbacks run synchronously while the document is locked (which keeps them
/// in version order); they must be quick and must not call back into
/// [`Documents`]: `saved` may run without the project-wide operations lock, and a
/// thread holding that lock may be waiting for this document. Callbacks for
/// different documents may run concurrently. Binary and too-large documents are
/// not reported to observers.
pub trait DocumentObserver: Send + Sync {
    fn moved(&self, _from: &Path, _to: &Path) {}
    /// Undo or redo of a workspace edit, or the rollback of a failed one, is about to write what
    /// is at or under `roots`. `restored` follows, whatever comes of it.
    fn restoring(&self, _roots: &[PathBuf]) {}
    /// Each path of `files` was put back from the copy beside it, after any `moved`. Closed files
    /// among them are not reported otherwise.
    fn restored(&self, _files: &[(PathBuf, PathBuf)]) {}
    /// Only observers needing both versions should pay for materializing the two ropes.
    fn observes_text(&self, _path: &Path) -> bool {
        false
    }
    fn text_changed(&self, _path: &Path, _origin: EditOrigin, _before: &str, _after: &str) {}
    /// Whether it also hears that a document over the read-only limit, which the others never see, changed on disk or
    /// was closed.
    fn follows_large(&self) -> bool {
        false
    }
    fn opened(&self, _info: &DocumentInfo) {}
    fn changed(
        &self,
        _doc: DocId,
        _path: &Path,
        _version: u32,
        _changes: &[AppliedChange],
        _full_text: &dyn Fn() -> String,
    ) {
    }
    /// The same changes as the preceding [`DocumentObserver::changed`] call, in
    /// byte coordinates of the `\n`-normalized text (incremental re-parsing).
    fn edited(&self, _doc: DocId, _version: u32, _edits: &[ByteEdit]) {}
    /// `bytes`: the file as the save left it.
    fn saved(&self, _doc: DocId, _path: &Path, _text: &str, _bytes: &[u8]) {}
    fn closed(&self, _doc: DocId, _path: &Path) {}
}

impl Documents {
    pub fn new(sink: SharedSink, detect_language: Box<DetectLanguage>) -> Self {
        Self {
            operations: ReentrantMutex::new(()),
            workspace_edits: Arc::default(),
            workspace_edit_active: std::sync::atomic::AtomicBool::new(false),
            refactoring: std::sync::atomic::AtomicU32::new(0),
            report_gate: Mutex::new(None),
            file_move_active: std::sync::atomic::AtomicBool::new(false),
            registry: Mutex::default(),
            observers: RwLock::default(),
            sink,
            detect_language,
            detect_ui_mode: Box::new(|_, _| None),
            editorconfig: EditorConfig::new(),
            defaults: RwLock::default(),
            libraries: RwLock::default(),
            save_io_block: Mutex::new(None),
        }
    }

    /// Stalls the next save's disk write. For integration tests only.
    #[doc(hidden)]
    pub fn test_block_save_io(&self, block: SaveIoBlock) {
        *self.save_io_block.lock() = Some(block);
    }

    fn wait_save_io_block(&self) {
        let block = self.save_io_block.lock().take();
        if let Some(block) = block {
            let _ = block.entered.send(());
            let _ = block.release.recv();
        }
    }

    /// Detects per-file editor modes (framework templates) besides languages.
    pub fn with_ui_mode_detection(mut self, detect_ui_mode: Box<DetectUiMode>) -> Self {
        self.detect_ui_mode = detect_ui_mode;
        self
    }

    /// The language and mode `path` gets when opened, without opening it (previews, diffs
    /// of other revisions), detected from `text` (at least its first line) or, without one,
    /// its open buffer or the beginning of the file on disk.
    pub fn language_of(&self, path: &Path, text: Option<&str>) -> DocumentLanguage {
        let current = match text {
            Some(_) => None,
            None => self.text_of(path).or_else(|| head_on_disk(path)),
        };
        let language = (self.detect_language)(path, text.or(current.as_deref()));
        let ui_mode = (self.detect_ui_mode)(path, &language);
        DocumentLanguage { language, ui_mode }
    }

    /// Settings-derived defaults for new files, fallback decoding and EditorConfig support.
    pub fn set_file_defaults(&self, defaults: FileDefaults) {
        *self.defaults.write() = Arc::new(defaults);
    }

    /// The settings changed: `defaults` replace the current ones, except for what the build
    /// model contributed.
    pub fn set_settings_defaults(&self, defaults: FileDefaults) {
        let mut current = self.defaults.write();
        let pom_encodings = std::mem::take(&mut Arc::make_mut(&mut current).pom_encodings);
        *current = Arc::new(FileDefaults { pom_encodings, ..defaults });
    }

    pub fn native_to_ascii_for(&self, path: &Path) -> bool {
        if let Some(id) = self.by_path(path)
            && let Ok(enabled) = self.with_doc(id, |st| Ok(st.native_to_ascii))
        {
            return enabled;
        }
        self.file_defaults().native_to_ascii_for(path)
    }

    /// The current defaults, as a cheap shared snapshot: later settings changes do not
    /// alter it, and readers must not hold it to keep settings fresh.
    pub fn file_defaults(&self) -> Arc<FileDefaults> {
        self.defaults.read().clone()
    }

    /// Maximum source bytes for analysis of a disk file or an in-memory snapshot.
    pub fn max_code_insight_bytes(&self) -> u64 {
        self.defaults.read().max_code_insight_bytes
    }

    pub fn add_observer(&self, observer: std::sync::Arc<dyn DocumentObserver>) {
        self.observers.write().push(observer);
    }

    fn observers(&self) -> Vec<Arc<dyn DocumentObserver>> {
        self.observers.read().clone()
    }

    fn slot(&self, doc: DocId) -> IdeResult<Slot> {
        self.registry
            .lock()
            .docs
            .get(&doc)
            .map(|e| e.slot.clone())
            .ok_or_else(|| IdeError::not_found(format!("document {doc} is not open")))
    }

    /// Locks a document, failing if it was closed concurrently.
    fn with_doc<T>(&self, doc: DocId, f: impl FnOnce(&mut DocState) -> IdeResult<T>) -> IdeResult<T> {
        let _operation = self.operations.lock();
        let slot = self.slot(doc)?;
        let mut st = slot.lock();
        if st.closed {
            return Err(IdeError::not_found(format!("document {doc} is not open")));
        }
        f(&mut st)
    }

    /// EditorConfig resolver shared by every document of the project.
    pub fn editorconfig(&self) -> &EditorConfig {
        &self.editorconfig
    }

    fn info(id: DocId, st: &DocState) -> DocumentInfo {
        Self::info_with_text(id, st, st.doc.text())
    }

    fn info_with_text(id: DocId, st: &DocState, text: String) -> DocumentInfo {
        DocumentInfo {
            id,
            path: st.path.clone().into(),
            text,
            version: st.doc.version(),
            language: st.language.clone(),
            encoding: st.encoding.clone(),
            has_bom: st.has_bom,
            line_ending: st.doc.line_ending(),
            read_only: st.read_only,
            dirty: st.dirty,
            can_reload_encoding: st.can_reload_encoding,
            large: st.large,
            too_large: st.too_large,
            editorconfig: st.editorconfig.clone(),
            uri: st.uri.clone(),
            ui_mode: st.ui_mode.clone(),
            mode: st.create_mode.or_else(|| st.uri.is_none().then(|| ide_vfs::file_mode(&st.path)).flatten()),
        }
    }

    /// Full snapshot for resync after `OutOfSync`.
    /// Its `.editorconfig` properties are those of now, not of when the file was opened.
    pub fn snapshot(&self, doc: DocId) -> IdeResult<DocumentInfo> {
        let mut info = self.with_doc(doc, |st| Ok(Self::info(doc, st)))?;
        if info.uri.is_none() {
            info.editorconfig = self.editorconfig_for(&info.path, &self.file_defaults());
        }
        Ok(info)
    }

    /// Text, version and language only (cheaper than [`Documents::snapshot`]).
    pub fn text_snapshot(&self, doc: DocId) -> IdeResult<TextSnapshot> {
        self.with_doc(doc, |st| {
            Ok(TextSnapshot {
                version: st.doc.version(),
                language: st.language.clone(),
                large: st.large,
                text: st.doc.text(),
            })
        })
    }

    /// The document as it is now, without a copy of its text.
    pub fn document(&self, doc: DocId) -> IdeResult<Document> {
        self.with_doc(doc, |st| Ok(st.doc.clone()))
    }

    pub fn by_path(&self, path: &Path) -> Option<DocId> {
        {
            let reg = self.registry.lock();
            if let Some(id) = reg.by_key.get(path) {
                return Some(*id);
            }
            if reg.docs.is_empty() {
                return None;
            }
        }
        let canonical = canonicalize_document_path(path);
        let reg = self.registry.lock();
        if let Some(id) = reg.by_key.get(path) {
            return Some(*id);
        }
        canonical.ok().and_then(|c| (c != path).then(|| reg.by_key.get(&c).copied()).flatten())
    }

    /// Current text of an open document; `None` if not open (callers read disk).
    pub fn text_of(&self, path: &Path) -> Option<String> {
        let id = self.by_path(path)?;
        self.with_doc(id, |st| Ok(st.doc.text())).ok()
    }

    /// The files with unsaved changes whose path `accepts` takes, each with its text.
    pub fn unsaved_texts(&self, accepts: impl Fn(&Path) -> bool) -> Vec<(PathBuf, String)> {
        let text =
            |id| self.with_doc(id, |st| Ok((st.dirty && accepts(&st.path)).then(|| (st.path.clone(), st.doc.text()))));
        self.open_documents().into_iter().filter_map(|id| text(id).ok()?).collect()
    }

    /// Search overlays include closed properties files when their disk spelling
    /// differs from the text that opening the document would display.
    pub fn search_text_of(&self, path: &Path) -> Option<String> {
        if let Some(id) = self.by_path(path)
            && let Ok(text) = self.with_doc(id, |st| Ok(st.doc.text()))
        {
            return Some(text);
        }
        // Closed files skip a second `by_path`; conversion comes from defaults.
        if !self.file_defaults().native_to_ascii_for(path) {
            return None;
        }
        let loaded = self.load_file(path).ok()?;
        (!loaded.binary && !loaded.too_large).then(|| ide_text::normalize_line_endings(&loaded.text).into_owned())
    }

    /// Toggle Read-only Attribute: sets the file's writable bit and, when the
    /// file is open, whether its document accepts edits. Returns the resulting
    /// read-only state.
    pub fn set_writable(&self, path: &Path, writable: bool) -> IdeResult<bool> {
        let open = self.by_path(path);
        if let Some(id) = open
            && self.with_doc(id, |st| Ok(st.uri.is_some()))?
        {
            return Err(IdeError::invalid("library documents are always read-only"));
        }
        ide_vfs::set_writable(path, writable)?;
        match open {
            Some(id) => self.with_doc(id, |st| {
                st.read_only = !st.observed || !writable;
                Ok(st.read_only)
            }),
            None => Ok(!writable),
        }
    }

    /// Sets the project's external libraries as found by scan `request`: their files open read-only from
    /// now on, and so do the open documents of them without unsaved changes. A document of a library
    /// that is gone is writable again unless its file is read-only on disk. Returns the documents whose
    /// read-only state changed (read it with [`Documents::is_read_only`]). A document the user made
    /// writable (`set_writable`) stays so. A scan older than the last applied one changes nothing.
    pub fn set_libraries(&self, request: u64, libraries: LibraryRoots) -> Vec<DocId> {
        let _operation = self.operations.lock();
        {
            let mut current = self.libraries.write();
            if request < current.0 {
                return Vec::new();
            }
            *current = (request, libraries.clone());
        }
        let slots: Vec<(DocId, Slot)> = self.registry.lock().docs.iter().map(|(id, e)| (*id, e.slot.clone())).collect();
        let mut changed = Vec::new();
        for (id, slot) in slots {
            let mut st = slot.lock();
            if st.closed || st.uri.is_some() || ide_vfs::is_archive_path(&st.path) {
                continue;
            }
            if libraries.contains(&st.path) {
                if !st.dirty && !st.library {
                    st.library = true;
                    if !st.read_only {
                        st.read_only = true;
                        changed.push(id);
                    }
                }
            } else if st.library && st.read_only {
                st.library = false;
                let writable = std::fs::metadata(&st.path).map(|m| !m.permissions().readonly()).unwrap_or(true);
                if st.read_only && st.observed && writable {
                    st.read_only = false;
                    changed.push(id);
                }
            }
        }
        changed
    }

    /// Fails when `path` is in an archive or an external library, which no refactoring moves or deletes files of.
    pub fn check_not_library(&self, path: &Path) -> IdeResult<()> {
        if ide_vfs::is_archive_path(path) || self.libraries.read().1.contains(path) {
            return Err(read_only_error(path));
        }
        Ok(())
    }

    /// Whether the document refuses edits. Reads the document's own lock only, so a workspace edit
    /// in progress does not hold it up.
    pub fn is_read_only(&self, doc: DocId) -> IdeResult<bool> {
        let slot = self.slot(doc)?;
        let st = slot.lock();
        if st.closed {
            return Err(IdeError::not_found(format!("document {doc} is not open")));
        }
        Ok(st.read_only)
    }

    /// [`Documents::edit`] for a write the user asked for on a library file (resolving a merge): the
    /// library lock gives way, a file permission or an unobserved document does not.
    pub fn edit_library(&self, doc: DocId, base_version: u32, changes: ChangeSet) -> IdeResult<u32> {
        self.edit_past(doc, base_version, changes, true)
    }

    /// The text an edit of the file at `path` starts from: its unsaved buffer's, else the
    /// file's. Fails for anything but a regular file, and for an unsaved buffer whose file
    /// changed underneath, which has no single current text.
    pub fn current_text(&self, path: &Path) -> IdeResult<String> {
        let stale = || IdeError::new(ErrorKind::OutOfSync, format!("{} changed on disk", path.display()));
        if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
            return Err(stale());
        }
        // Read without opening or closing anything: a buffer kept for a disconnected client has
        // no reference, and closing after a read would drop it with its unsaved text.
        match self.by_path(path) {
            Some(id) => self.with_doc(id, |state| {
                self.check_disk_conflict(id, state);
                if state.dirty && state.disk_conflict {
                    return Err(stale());
                }
                Ok(state.doc.text())
            }),
            None => Ok(self.as_opened(path)?.doc.text()),
        }
    }

    /// Whether the document has unsaved changes.
    pub fn is_dirty(&self, doc: DocId) -> IdeResult<bool> {
        self.with_doc(doc, |st| Ok(st.dirty))
    }

    /// Path and version for navigation queries, without copying document text.
    pub fn identity(&self, doc: DocId) -> IdeResult<(PathBuf, u32)> {
        self.with_doc(doc, |st| Ok((st.path.clone(), st.doc.version())))
    }

    /// Current generation without copying the document text.
    pub fn version(&self, doc: DocId) -> IdeResult<u32> {
        self.with_doc(doc, |st| Ok(st.doc.version()))
    }

    /// Language of an open document, without copying its text.
    pub fn language(&self, doc: DocId) -> IdeResult<LanguageId> {
        self.with_doc(doc, |st| Ok(st.language.clone()))
    }

    /// One line of an open document, without copying its text.
    pub fn line(&self, doc: DocId, line: u32) -> IdeResult<Option<String>> {
        self.with_doc(doc, |st| Ok(st.doc.line(line)))
    }

    /// Ids of all open documents.
    pub fn open_documents(&self) -> Vec<DocId> {
        self.registry.lock().docs.keys().copied().collect()
    }

    /// Whether this is an untitled (new-file) buffer: editable, no file behind
    /// it until [`Documents::save_as`].
    pub fn is_untitled(&self, doc: DocId) -> IdeResult<bool> {
        self.with_doc(doc, |st| Ok(is_untitled(&st.path)))
    }
}
