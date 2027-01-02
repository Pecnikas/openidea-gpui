//! Preflight, rollback and grouped undo for edits spanning documents and files.

mod apply;
mod checks;
mod paths;
mod restore;
#[cfg(test)]
mod tests;

use super::Documents;
use crate::documents::state::DocState;
use crate::files::file_moves::reversed;
use ide_core::error::ErrorKind;
use ide_core::{DocId, FileEdit, FileMove, IdeError, IdeEvent, IdeResult, WorkspaceEdit, WorkspaceEditPrecondition};
use paths::{FileIdentity, Written, normalize_edit, paths, text_path};
use restore::cleanup_abandoned;
use std::collections::VecDeque;
use std::fs;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::time::{Duration, SystemTime};

const MAX_HISTORY_BYTES: u64 = 256 * 1024 * 1024;

const MAX_HISTORY_AGE: Duration = Duration::from_secs(24 * 60 * 60);

const SNAPSHOT_PREFIX: &str = "openidea-workspace-edit-";

struct ActiveEdit<'a>(&'a AtomicBool);

impl<'a> ActiveEdit<'a> {
    fn new(active: &'a AtomicBool) -> Self {
        active.store(true, Ordering::Relaxed);
        Self(active)
    }
}

impl Drop for ActiveEdit<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

pub(super) struct History {
    next: u32,
    reaper: bool,
    records: VecDeque<(u32, Record)>,
}

impl Default for History {
    fn default() -> Self {
        static CLEANUP: Once = Once::new();
        CLEANUP.call_once(|| cleanup_abandoned(&std::env::temp_dir()));
        Self { next: 0, reaper: false, records: VecDeque::new() }
    }
}

impl History {
    fn prune(&mut self, now: SystemTime, max_bytes: u64, max_age: Duration) {
        self.records.retain(|(_, record)| now.duration_since(record.created).unwrap_or_default() < max_age);
        let mut bytes: u64 = self.records.iter().map(|(_, record)| record.bytes).sum();
        while self.records.len() > 20 || bytes > max_bytes {
            let Some((_, record)) = self.records.pop_front() else { break };
            bytes = bytes.saturating_sub(record.bytes);
        }
    }
}

struct SavedPath {
    path: PathBuf,
    backup: Option<PathBuf>,
    /// The regular file `path` named when backed up, where the platform can tell.
    file: Option<FileIdentity>,
}

struct Record {
    // Drop the lock before TempDir removes the directory on Windows.
    _owner: fs::File,
    directory: tempfile::TempDir,
    created: SystemTime,
    bytes: u64,
    undone: bool,
    /// What the edit renamed, in order and as it named them.
    moves: Vec<FileMove>,
    paths: Vec<SavedPath>,
    /// Each document's state, and the file its path named then when that could be resolved.
    documents: Vec<(DocId, DocState, Option<PathBuf>)>,
    /// What the operation that followed this snapshot wrote into each file (see [`Written`]).
    written: Written,
    after: Vec<WorkspaceEditPrecondition>,
    /// External writes seen by each open document as of `after` (see [`Documents::external_writes`]).
    writes: Vec<(DocId, u64)>,
}

fn stale(path: &Path) -> IdeError {
    IdeError::new(ErrorKind::OutOfSync, format!("{} changed; request the refactoring again", path.display()))
}

impl Documents {
    /// Capture disk and unsaved-buffer contents before returning an edit for preview.
    /// Existing preconditions must survive preview filtering and code-action resolution.
    pub fn prepare_workspace_edit(&self, edit: &mut WorkspaceEdit) -> IdeResult<()> {
        let _operation = self.operations.lock();
        if edit.preconditions.is_empty() {
            edit.preconditions = self.fingerprints(&paths(&normalize_edit(edit)?)?)?;
        }
        Ok(())
    }

    /// Preflight every operation on a private copy, then apply with rollback and grouped undo.
    pub fn apply_workspace_edit(&self, edit: &WorkspaceEdit) -> IdeResult<()> {
        self.apply_workspace_edit_inner(edit, true, &mut |_| Ok(()))
    }

    /// [`Self::apply_workspace_edit`] for an agent's edit (the MCP server's tools): undoable the
    /// same way, announced as an agent's (`by_agent`) rather than as a refactoring.
    pub fn apply_agent_workspace_edit(&self, edit: &WorkspaceEdit) -> IdeResult<()> {
        self.apply_workspace_edit_as(edit, &[], true, true, false, &mut |_| Ok(())).map(drop)
    }

    /// [`Self::apply_workspace_edit`] for a command that says itself what it did: announced
    /// like an agent's edit, so no "Refactoring applied" offer. The id is what undoes it.
    pub fn apply_workspace_edit_quietly(&self, edit: &WorkspaceEdit) -> IdeResult<Option<u32>> {
        self.apply_workspace_edit_as(edit, &[], true, false, true, &mut |_| Ok(()))
    }

    /// [`Self::apply_workspace_edit_quietly`] for an edit that creates files with `contents`, one for each `Create` in
    /// their order. They are written byte by byte, whatever encoding and line ends the project gives new files.
    pub fn apply_workspace_edit_with(&self, edit: &WorkspaceEdit, contents: &[Vec<u8>]) -> IdeResult<Option<u32>> {
        self.apply_workspace_edit_as(edit, contents, true, false, true, &mut |_| Ok(()))
    }

    /// [`Self::apply_workspace_edit`] for an edit a language server sends (`workspace/applyEdit`).
    /// It comes without a preview, so it is checked against what its files hold when it arrives:
    /// a server versions files the editor never opened too (gopls with `0`). An open document
    /// must still be at the version the server names.
    pub fn apply_server_edit(&self, mut edit: WorkspaceEdit) -> IdeResult<()> {
        self.prepare_workspace_edit(&mut edit)?;
        self.apply_workspace_edit(&edit)
    }

    /// File moves already own a combined move/reference undo record.
    pub fn apply_file_move_edits(&self, edit: &WorkspaceEdit) -> IdeResult<()> {
        self.apply_workspace_edit_inner(edit, false, &mut |_| Ok(()))
    }

    fn apply_workspace_edit_inner(
        &self,
        edit: &WorkspaceEdit,
        remember: bool,
        before_operation: &mut dyn FnMut(usize) -> IdeResult<()>,
    ) -> IdeResult<()> {
        self.apply_workspace_edit_as(edit, &[], remember, false, false, before_operation).map(drop)
    }

    fn apply_workspace_edit_as(
        &self,
        edit: &WorkspaceEdit,
        contents: &[Vec<u8>],
        remember: bool,
        by_agent: bool,
        quiet: bool,
        before_operation: &mut dyn FnMut(usize) -> IdeResult<()>,
    ) -> IdeResult<Option<u32>> {
        let _operation = self.operations.lock();
        if edit.files.is_empty() {
            return Ok(None);
        }
        // Validate project rules before path resolution can erase linked components.
        crate::files::file_ops::validate_workspace_edit_paths(edit)?;
        // Editors know the paths as the edit named them, before link resolution.
        let moves = edit.moves();
        let mut edit = normalize_edit(edit)?;
        let captured = !edit.preconditions.is_empty();
        // A parent directory may have become a link since preview. Its new target can
        // have exactly the same bytes, so fingerprints alone do not identify the file.
        // Text-only edits have no resource operations that could legitimately move it.
        if captured && edit.files.iter().all(|file| matches!(file, FileEdit::Edit { .. })) {
            for file in &edit.files {
                if let FileEdit::Edit { path, .. } = file
                    && !edit.preconditions.iter().any(|before| path.starts_with(&*before.path))
                {
                    return Err(stale(path));
                }
            }
        }
        crate::files::file_ops::expand_workspace_edit(&mut edit)?;
        self.prepare_workspace_edit(&mut edit)?;
        self.validate_preconditions(&edit.preconditions)?;
        // The paths that hold a file this edit created, as its operations run in order.
        let mut created: Vec<PathBuf> = Vec::new();
        for file in &edit.files {
            match file {
                FileEdit::Edit { path, version: Some(version), .. } => match self.by_path(path) {
                    Some(doc) if i64::from(self.version(doc)?) != i64::from(*version) => return Err(stale(path)),
                    Some(_) => {}
                    // Servers version files the editor never opened (gopls renames). The
                    // preconditions captured with the edit already cover its disk contents.
                    None if captured => {}
                    // A file this edit created before (gopls' Add test for) has no earlier contents to go stale.
                    None if created.iter().any(|c| c.as_path() == &**path) => {}
                    None => return Err(stale(path)),
                },
                FileEdit::Edit { .. } => {}
                FileEdit::Create { path, .. } => created.push(path.to_path_buf()),
                FileEdit::Rename { from, to } => {
                    created.retain(|c| !c.starts_with(&**to));
                    for c in &mut created {
                        if let Ok(rest) = c.strip_prefix(&**from) {
                            *c = to.join(rest);
                        }
                    }
                }
                FileEdit::Delete { path, .. } => created.retain(|c| !c.starts_with(&**path)),
            }
        }
        edit.deduplicate();
        let roots = paths(&edit)?;
        // The watcher may not have delivered an external write yet. Never save
        // an edit over disk contents that differ from a supposedly clean buffer.
        for id in self.open_documents() {
            self.with_doc(id, |state| {
                if !state.dirty
                    && roots.iter().any(|root| text_path(&state.path).is_ok_and(|path| path.starts_with(root)))
                {
                    let loaded = Self::load_as(&state.path, &state.encoding, state.native_to_ascii)?;
                    if ide_text::normalize_line_endings(&loaded.text) != state.doc.text() {
                        return Err(stale(&state.path));
                    }
                }
                Ok(())
            })?;
        }
        self.workspace_edits.lock().prune(SystemTime::now(), MAX_HISTORY_BYTES, MAX_HISTORY_AGE);
        let mut record = self.backup(&roots)?;
        self.preflight(&record, &edit)?;
        fs::remove_dir_all(record.directory.path().join("stage"))?;
        self.validate_preconditions(&edit.preconditions)?;
        // A crash during commit can still need these files. Only a completed
        // commit turns this into an expendable undo snapshot.
        fs::write(record.directory.path().join("recovery"), b"commit in progress")?;
        let _active = ActiveEdit::new(&self.workspace_edit_active);
        let id = remember.then(|| {
            let mut history = self.workspace_edits.lock();
            history.next += 1;
            history.next
        });
        self.refactoring.store(id.unwrap_or_default(), Ordering::Relaxed);
        let applied = self.apply_sequence(&edit, contents, before_operation, &mut record.written, by_agent);
        // What a failure puts back is no part of it.
        self.refactoring.store(0, Ordering::Relaxed);
        if let Err(error) = applied {
            return Err(self.recover(record, error, Vec::new()));
        }
        record.after = match self.fingerprints(&roots) {
            Ok(after) => after,
            Err(error) => return Err(self.recover(record, error, Vec::new())),
        };
        record.writes = match self.external_writes(&roots) {
            Ok(writes) => writes.into_iter().map(|(id, writes, _)| (id, writes)).collect(),
            Err(error) => return Err(self.recover(record, error, Vec::new())),
        };
        if let Err(error) = fs::remove_file(record.directory.path().join("recovery")) {
            return Err(self.recover(record, error.into(), Vec::new()));
        }
        let mut remembered = None;
        if let Some(id) = id {
            let changed: Vec<DocId> = record
                .documents
                .iter()
                .filter(|(id, before, _)| {
                    self.with_doc(*id, |now| Ok(now.doc.text() != before.doc.text())).unwrap_or(true)
                })
                .map(|(id, _, _)| *id)
                .collect();
            let mut history = self.workspace_edits.lock();
            let mut affected: Vec<ide_core::IpcPath> = roots.into_iter().map(Into::into).collect();
            affected.extend(record.documents.iter().map(|(_, state, _)| state.path.clone().into()));
            affected.sort();
            affected.dedup();
            record.moves.clone_from(&moves);
            history.records.push_back((id, record));
            if !history.reaper {
                history.reaper = true;
                let weak = Arc::downgrade(&self.workspace_edits);
                std::thread::spawn(move || {
                    loop {
                        std::thread::sleep(Duration::from_secs(60));
                        let Some(history) = weak.upgrade() else { break };
                        let mut history = history.lock();
                        history.prune(SystemTime::now(), MAX_HISTORY_BYTES, MAX_HISTORY_AGE);
                        if history.records.is_empty() {
                            history.reaper = false;
                            break;
                        }
                    }
                });
            }
            history.prune(SystemTime::now(), MAX_HISTORY_BYTES, MAX_HISTORY_AGE);
            self.notify_moved(&moves);
            remembered = Some(id);
            let by_agent = by_agent || quiet;
            self.hold_report();
            self.sink.emit(IdeEvent::WorkspaceEditApplied {
                id,
                paths: affected,
                moves,
                by_agent,
                changed: Some(changed),
            });
        } else {
            self.hold_report();
        }
        Ok(remembered)
    }

    /// Explicitly release disposable snapshots before an exit that bypasses Drop.
    /// Failed-rollback recovery directories are detached and remain untouched.
    pub fn clear_workspace_edit_history(&self) {
        let _operation = self.operations.lock();
        self.workspace_edits.lock().records.clear();
    }

    /// Holds the workspace `operations` lock until `release` delivers a message.
    /// For `ide-host` integration tests only.
    #[doc(hidden)]
    pub fn test_hold_operations_until(
        &self,
        ready: &std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
    ) {
        let _operation = self.operations.lock();
        let _ = ready.send(());
        let _ = release.recv();
    }

    fn hold_report(&self) {
        let gate = self.report_gate.lock().take();
        if let Some(gate) = gate {
            gate.recv().ok();
        }
    }

    /// Holds the next workspace edit, or the file move whose references it updates, once its files are written and
    /// before it is reported, until `release` delivers a message. For the integration tests of `ide-gpui` only.
    #[doc(hidden)]
    pub fn test_hold_report_until(&self, release: std::sync::mpsc::Receiver<()>) {
        *self.report_gate.lock() = Some(release);
    }

    /// Refuse to overwrite work made after the refactoring; keep the undo record on failure.
    pub fn undo_workspace_edit(&self, id: u32) -> IdeResult<()> {
        self.workspace_edit_history(id, false)
    }

    pub fn redo_workspace_edit(&self, id: u32) -> IdeResult<()> {
        self.workspace_edit_history(id, true)
    }

    fn workspace_edit_history(&self, id: u32, redo: bool) -> IdeResult<()> {
        let _operation = self.operations.lock();
        let mut history = self.workspace_edits.lock();
        history.prune(SystemTime::now(), MAX_HISTORY_BYTES, MAX_HISTORY_AGE);
        let index = history
            .records
            .iter()
            .position(|(key, _)| *key == id)
            .ok_or_else(|| IdeError::not_found("the refactoring can no longer be undone"))?;
        let record = &history.records[index].1;
        if record.undone != redo {
            return Err(IdeError::invalid("the refactoring is already in the requested history state"));
        }
        let roots = record.paths.iter().map(|p| p.path.clone()).collect::<Vec<_>>();
        self.validate_external_writes(record, &roots)?;
        self.validate_preconditions(&record.after)?;
        let mut current = self.backup(&roots)?;
        fs::write(current.directory.path().join("recovery"), b"history restore in progress")?;
        let _active = ActiveEdit::new(&self.workspace_edit_active);
        let mut left = Vec::new();
        // What this restore writes in place is what the snapshot taken before it may put back.
        current.written = record.written.clone();
        let restored = self.restore(record, current.directory.path(), &mut left, false, &mut current.written);
        if let Err(error) = restored {
            return Err(self.recover(current, error, left));
        }
        current.after = match self.fingerprints(&roots) {
            Ok(after) => after,
            Err(error) => return Err(self.recover(current, error, Vec::new())),
        };
        current.writes = match self.external_writes(&roots) {
            Ok(writes) => writes.into_iter().map(|(id, writes, _)| (id, writes)).collect(),
            Err(error) => return Err(self.recover(current, error, Vec::new())),
        };
        current.undone = !redo;
        current.created = record.created;
        current.moves.clone_from(&record.moves);
        let moves = if redo { record.moves.clone() } else { reversed(&record.moves) };
        if let Err(error) = fs::remove_file(current.directory.path().join("recovery")) {
            return Err(self.recover(current, error.into(), Vec::new()));
        }
        self.notify_moved(&moves);
        // Before the copies go with the record.
        self.notify_restored(record, |_| true);
        history.records[index].1 = current;
        history.prune(SystemTime::now(), MAX_HISTORY_BYTES, MAX_HISTORY_AGE);
        Ok(())
    }

    /// Whether a workspace edit or a file move is under way: until its observers have heard, a
    /// file that is gone may only have moved.
    pub fn moving_files(&self) -> bool {
        self.workspace_edit_active.load(Ordering::Relaxed) || self.file_move_active.load(Ordering::Relaxed)
    }

    /// Runs a file move with [`Self::moving_files`] set. `run` tells the observers itself.
    pub fn while_moving<T>(&self, run: impl FnOnce() -> T) -> T {
        let _active = ActiveEdit::new(&self.file_move_active);
        run()
    }

    fn notify_restored(&self, record: &Record, put_back: impl Fn(&PathBuf) -> bool) {
        let files: Vec<_> = record
            .paths
            .iter()
            .filter(|saved| put_back(&saved.path))
            .filter_map(|saved| Some((saved.path.clone(), saved.backup.clone()?)))
            .collect();
        for observer in self.observers() {
            observer.restored(&files);
        }
    }

    pub(crate) fn notify_moved(&self, moves: &[FileMove]) {
        for observer in self.observers() {
            for movement in moves {
                observer.moved(&movement.from, &movement.to);
            }
        }
    }
}
