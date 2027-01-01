//! Languages, line endings and encodings of open documents.

use super::{DocumentEncoding, Documents};
use crate::documents::state::{DocState, Slot, is_untitled, read_only_error};
use ide_core::{DocId, IdeError, IdeEvent, IdeResult};
use ide_text::LineEnding;
use std::path::PathBuf;

impl Documents {
    /// Detects the language and UI mode of every open file again (file type
    /// associations changed, a framework's root marker appeared or went). A
    /// document whose language or mode changes is reported as
    /// [`IdeEvent::DocLanguage`]; one whose language changes is also reopened
    /// for the observers, so it moves to the matching language servers and
    /// syntax tree. Returns the changed documents.
    pub fn redetect_languages(&self) -> Vec<DocId> {
        let _operation = self.operations.lock();
        let slots: Vec<(DocId, Slot)> = self.registry.lock().docs.iter().map(|(id, e)| (*id, e.slot.clone())).collect();
        let mut changed = Vec::new();
        for (id, slot) in slots {
            let mut st = slot.lock();
            if st.closed || st.uri.is_some() {
                continue;
            }
            let text = st.doc.text();
            let language = (self.detect_language)(&st.path, Some(&text));
            let ui_mode = (self.detect_ui_mode)(&st.path, &language);
            if language == st.language && ui_mode == st.ui_mode {
                continue;
            }
            st.ui_mode = ui_mode;
            if language != st.language {
                st.language = language.clone();
                if st.observed {
                    let info = Self::info_with_text(id, &st, text);
                    for o in self.observers() {
                        o.closed(id, &st.path);
                        o.opened(&info);
                    }
                }
            }
            self.sink.emit(IdeEvent::DocLanguage { doc: id, language, ui_mode: st.ui_mode.clone() });
            changed.push(id);
        }
        changed
    }

    /// Changes the line ending used on save; marks the document dirty.
    pub fn set_line_ending(&self, doc: DocId, le: LineEnding) -> IdeResult<()> {
        self.with_doc(doc, |st| {
            // Choosing the most common ending of a file with several converts its other line breaks.
            if st.doc.line_ending() == le && !st.doc.has_mixed_line_endings() {
                st.doc.set_line_ending(le);
                return Ok(());
            }
            if st.read_only {
                return Err(read_only_error(&st.path));
            }
            st.doc.set_line_ending(le);
            st.clean_text = None;
            self.set_dirty(doc, st, true);
            Ok(())
        })
    }

    /// Changes the document's encoding. `reload`: re-decode the file on disk with
    /// it (refused while there are unsaved changes); otherwise convert: the text
    /// is kept and the next save writes it in the new encoding.
    pub fn set_encoding(&self, doc: DocId, encoding: &str, reload: bool) -> IdeResult<DocumentEncoding> {
        self.with_doc(doc, |st| {
            if st.uri.is_some() && !is_untitled(&st.path) {
                return Err(read_only_error(&st.path));
            }
            if reload && st.uri.is_some() {
                return Err(IdeError::invalid("save the file before reloading it with another encoding"));
            }
            ide_vfs::encode("", encoding, false)?;
            if reload {
                if st.dirty {
                    return Err(IdeError::invalid("save or revert the unsaved changes before reloading"));
                }
                let defaults = self.file_defaults();
                let enabled = defaults.native_to_ascii_for(&st.path);
                let before = Self::encoding_state(st);
                let loaded = Self::load_as(&st.path, encoding, enabled)?;
                st.native_to_ascii = enabled;
                st.encoding = loaded.encoding.clone();
                st.encoding_chosen = true;
                st.has_bom = loaded.has_bom;
                self.take_disk_text(doc, st, &loaded, before)?;
                return Ok(DocumentEncoding { encoding: st.encoding.clone(), has_bom: st.has_bom });
            }
            if st.read_only {
                return Err(read_only_error(&st.path));
            }
            let utf16 = encoding.starts_with("utf-16");
            let has_bom = utf16 || (st.has_bom && encoding == "utf-8");
            // Fails (with the offending character) when the text is not representable.
            if !st.native_to_ascii {
                ide_vfs::encode(&st.doc.text_for_save(), encoding, has_bom)?;
            }
            st.encoding = encoding.to_owned();
            st.encoding_chosen = true;
            st.has_bom = has_bom;
            st.clean_text = None;
            self.set_dirty(doc, st, true);
            Ok(DocumentEncoding { encoding: st.encoding.clone(), has_bom: st.has_bom })
        })
    }

    /// Whether the encoding the user chose for `doc` is still to reach its file: the text was
    /// converted and not saved. It is then reported by [`Documents::take_saved_encodings`]
    /// once a save has written it.
    pub fn keep_encoding_when_saved(&self, doc: DocId) -> IdeResult<bool> {
        self.with_doc(doc, |st| {
            st.encoding_unsaved = st.dirty;
            Ok(st.dirty)
        })
    }

    /// The files saved in the encoding their text was converted to since
    /// [`Documents::keep_encoding_when_saved`], with that encoding. Each is reported once.
    pub fn take_saved_encodings(&self) -> Vec<(PathBuf, String)> {
        let ids: Vec<DocId> = self.registry.lock().docs.keys().copied().collect();
        let saved = |id| {
            self.with_doc(id, |st| {
                let saved = st.encoding_unsaved && !st.dirty;
                st.encoding_unsaved &= st.dirty;
                Ok(saved.then(|| (st.path.clone(), st.encoding.clone())))
            })
        };
        ids.into_iter().filter_map(|id| saved(id).ok().flatten()).collect()
    }

    /// The encoding, BOM and line ending the editor shows for a document.
    pub(super) fn encoding_state(st: &DocState) -> (String, bool, LineEnding) {
        (st.encoding.clone(), st.has_bom, st.doc.line_ending())
    }

    /// The editor reads these at open; no reply carries a change made by a reload back, so
    /// tell it when `before` no longer holds.
    pub(super) fn announce_encoding(&self, doc: DocId, st: &DocState, before: (String, bool, LineEnding)) {
        if before != Self::encoding_state(st) {
            self.sink.emit(IdeEvent::DocEncoding {
                doc,
                encoding: st.encoding.clone(),
                has_bom: st.has_bom,
                line_ending: st.doc.line_ending().name().to_owned(),
            });
        }
    }

    /// Another program can make the file read-only or writable without touching its text or
    /// stamp (`chmod`, a VCS sync). Binary, too large and archive documents stay read-only, and so do
    /// the external libraries' files, whose lock is not the file's.
    pub(super) fn follow_read_only(&self, doc: DocId, st: &mut DocState, meta: &std::fs::Metadata) {
        let locked = st.library && st.read_only;
        let read_only = locked || !st.observed || meta.permissions().readonly();
        if read_only != st.read_only {
            st.read_only = read_only;
            self.sink.emit(IdeEvent::DocReadOnly { doc, read_only });
        }
    }

    /// Adds or removes the BOM on a UTF-8 document; the change is written on save.
    pub fn set_bom(&self, doc: DocId, has_bom: bool) -> IdeResult<DocumentEncoding> {
        self.with_doc(doc, |st| {
            if st.read_only || (st.uri.is_some() && !is_untitled(&st.path)) {
                return Err(read_only_error(&st.path));
            }
            if st.encoding != "utf-8" || st.native_to_ascii {
                return Err(IdeError::invalid("the BOM can only be changed for UTF-8 documents"));
            }
            if st.has_bom != has_bom {
                st.has_bom = has_bom;
                st.clean_text = None;
                self.set_dirty(doc, st, true);
            }
            Ok(DocumentEncoding { encoding: st.encoding.clone(), has_bom: st.has_bom })
        })
    }
}
