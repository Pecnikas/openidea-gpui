//! Edits to open documents.

use super::{DocumentPatch, Documents, EditOrigin};
use crate::documents::state::{DocState, read_only_error};
use ide_core::error::ErrorKind;
use ide_core::{ChangeSet, DocId, IdeEvent, IdeResult, TextEdit};
use ide_text::{AppliedChange, ByteEdit, Document};
use std::cell::OnceCell;

impl Documents {
    pub(super) fn set_dirty(&self, doc: DocId, st: &mut DocState, dirty: bool) {
        if st.dirty != dirty {
            st.dirty = dirty;
            self.sink.emit(IdeEvent::DocDirty { doc, dirty, version: st.doc.version() });
        }
    }

    fn text_change(&self, st: &DocState, before: Document, origin: EditOrigin) {
        if !st.observed {
            return;
        }
        let old = OnceCell::<String>::new();
        let new = OnceCell::<String>::new();
        for observer in self.observers.read().iter().filter(|o| o.observes_text(&st.path)) {
            observer.text_changed(
                &st.path,
                origin,
                old.get_or_init(|| before.text()),
                new.get_or_init(|| st.doc.text()),
            );
        }
    }

    fn notify_changed(&self, doc: DocId, st: &DocState, applied: &[AppliedChange], edits: &[ByteEdit]) {
        let mut observers = self.observers();
        if !st.observed {
            observers.retain(|o| st.too_large && o.follows_large());
        }
        // Several observers (language servers, linters) may ask for the whole
        // text of the same edit: convert the rope once and hand out copies.
        let text = OnceCell::new();
        let full_text = || text.get_or_init(|| st.doc.text()).clone();
        for o in observers {
            o.changed(doc, &st.path, st.doc.version(), applied, &full_text);
            o.edited(doc, st.doc.version(), edits);
        }
    }

    /// Applies an edit from the UI. Returns the new version.
    pub fn edit(&self, doc: DocId, base_version: u32, changes: ChangeSet) -> IdeResult<u32> {
        self.edit_past(doc, base_version, changes, false)
    }

    pub(super) fn edit_past(
        &self,
        doc: DocId,
        base_version: u32,
        changes: ChangeSet,
        past_library: bool,
    ) -> IdeResult<u32> {
        self.with_doc(doc, |st| {
            let lifted = past_library
                && st.library
                && st.observed
                && std::fs::metadata(&st.path).map(|m| !m.permissions().readonly()).unwrap_or(true);
            if st.read_only && !lifted {
                tracing::warn!("edit rejected: {} is read-only", st.path.display());
                return Err(read_only_error(&st.path));
            }
            let before = st.doc.clone();
            let (applied, edits) = st.doc.apply_detailed(base_version, &changes).inspect_err(|e| {
                // A stale version is routine (the UI rebases); anything else makes the editor drop the edit.
                if e.kind != ErrorKind::OutOfSync {
                    tracing::warn!("edit of {} rejected: {e}", st.path.display());
                }
            })?;
            let dirty = !st.clean_text.as_ref().is_some_and(|clean| clean.same_text(&st.doc));
            self.set_dirty(doc, st, dirty);
            self.text_change(st, before, EditOrigin::User);
            self.notify_changed(doc, st, &applied, &edits);
            Ok(st.doc.version())
        })
    }

    /// Applies a backend-originated edit and emits `IdeEvent::DocPatched`.
    pub fn apply_edits(&self, doc: DocId, edits: &[TextEdit]) -> IdeResult<u32> {
        self.apply_edits_from(doc, edits, EditOrigin::User)
    }

    pub(super) fn apply_edits_from(&self, doc: DocId, edits: &[TextEdit], origin: EditOrigin) -> IdeResult<u32> {
        self.with_doc(doc, |st| {
            if st.read_only {
                return Err(read_only_error(&st.path));
            }
            if edits.is_empty() {
                return Ok(st.doc.version());
            }
            let base_version = st.doc.version();
            let before = st.doc.clone();
            let (set, applied, bytes) = st.doc.apply_edits_detailed(edits)?;
            self.text_change(st, before, origin);
            self.patched(
                doc,
                st,
                DocumentPatch {
                    base_version,
                    changes: set,
                    applied: &applied,
                    edits: &bytes,
                    workspace_edit: false,
                    from_disk: false,
                },
            );
            self.set_dirty(doc, st, true);
            Ok(st.doc.version())
        })
    }

    /// [`apply_edits`](Self::apply_edits) only if the document is still at
    /// `version` (checked under the document's lock). `Ok(None)` when it
    /// changed since; nothing is applied then.
    pub fn apply_edits_at(&self, doc: DocId, version: u32, edits: &[TextEdit]) -> IdeResult<Option<u32>> {
        self.versioned_edits(doc, version, edits, false)
    }

    /// [`apply_edits_at`](Self::apply_edits_at) for a background caller (a plugin
    /// event, not a command in the editor): the editor gets no Undo entry for it,
    /// and it isn't reported back as a local change.
    pub fn apply_background_edits_at(&self, doc: DocId, version: u32, edits: &[TextEdit]) -> IdeResult<Option<u32>> {
        self.versioned_edits(doc, version, edits, true)
    }

    fn versioned_edits(
        &self,
        doc: DocId,
        version: u32,
        edits: &[TextEdit],
        background: bool,
    ) -> IdeResult<Option<u32>> {
        self.with_doc(doc, |st| {
            if st.doc.version() != version {
                return Ok(None);
            }
            if st.read_only {
                return Err(read_only_error(&st.path));
            }
            if edits.is_empty() {
                return Ok(Some(version));
            }
            let before = st.doc.clone();
            let (set, applied, bytes) = st.doc.apply_edits_detailed(edits)?;
            self.text_change(st, before, EditOrigin::User);
            self.patched(
                doc,
                st,
                DocumentPatch {
                    base_version: version,
                    changes: set,
                    applied: &applied,
                    edits: &bytes,
                    workspace_edit: background,
                    from_disk: false,
                },
            );
            self.set_dirty(doc, st, true);
            Ok(Some(st.doc.version()))
        })
    }

    fn patched(&self, doc: DocId, st: &DocState, patch: DocumentPatch<'_>) {
        self.notify_changed(doc, st, patch.applied, patch.edits);
        self.sink.emit(IdeEvent::DocPatched {
            doc,
            base_version: patch.base_version,
            version: st.doc.version(),
            changes: patch.changes.changes,
            workspace_edit: patch.workspace_edit
                || self.workspace_edit_active.load(std::sync::atomic::Ordering::Relaxed),
            from_disk: patch.from_disk,
            refactoring: match self.refactoring.load(std::sync::atomic::Ordering::Relaxed) {
                0 => None,
                id => Some(id),
            },
        });
    }

    /// Minimal-diff replacement; no event when the text is unchanged.
    pub(super) fn replace_locked(&self, doc: DocId, st: &mut DocState, text: &str) -> IdeResult<bool> {
        self.replace_locked_from(doc, st, text, EditOrigin::Disk)
    }

    pub(super) fn replace_locked_from(
        &self,
        doc: DocId,
        st: &mut DocState,
        text: &str,
        origin: EditOrigin,
    ) -> IdeResult<bool> {
        let set = st.doc.diff(text);
        if set.changes.is_empty() {
            return Ok(false);
        }
        let base_version = st.doc.version();
        let before = st.doc.clone();
        let (applied, edits) = st.doc.apply_detailed(base_version, &set)?;
        self.text_change(st, before, origin);
        self.patched(
            doc,
            st,
            DocumentPatch {
                base_version,
                changes: set,
                applied: &applied,
                edits: &edits,
                workspace_edit: false,
                from_disk: origin == EditOrigin::Disk,
            },
        );
        Ok(true)
    }

    /// Replaces the whole text (minimal diff) and emits `IdeEvent::DocPatched`.
    pub fn replace_all(&self, doc: DocId, text: &str) -> IdeResult<u32> {
        self.with_doc(doc, |st| {
            if st.read_only {
                return Err(read_only_error(&st.path));
            }
            if self.replace_locked_from(doc, st, text, EditOrigin::User)? {
                self.set_dirty(doc, st, true);
            }
            Ok(st.doc.version())
        })
    }
}
