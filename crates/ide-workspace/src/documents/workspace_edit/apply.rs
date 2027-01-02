//! Carrying out the steps of an edit.

use crate::documents::Documents;
use crate::documents::workspace_edit::checks::differs_from_disk;
use crate::documents::workspace_edit::paths::{Written, check_link_parents, file_identity};
use ide_core::error::ErrorKind;
use ide_core::{FileEdit, IdeError, IdeResult, WorkspaceEdit};
use std::fs;

impl Documents {
    /// `contents` is what the files that `edit` creates hold, in their order; without one a file starts empty.
    pub(super) fn apply_sequence(
        &self,
        edit: &WorkspaceEdit,
        contents: &[Vec<u8>],
        before_operation: &mut dyn FnMut(usize) -> IdeResult<()>,
        written: &mut Written,
        by_agent: bool,
    ) -> IdeResult<()> {
        let mut contents = contents.iter();
        for (index, file) in edit.files.iter().enumerate() {
            before_operation(index)?;
            match file {
                FileEdit::Edit { path, .. } | FileEdit::Create { path, .. } | FileEdit::Delete { path, .. } => {
                    check_link_parents(path)?;
                }
                FileEdit::Rename { from, to } => {
                    check_link_parents(from)?;
                    check_link_parents(to)?;
                }
            }
            match file {
                FileEdit::Edit { path, edits, .. } => {
                    if fs::symlink_metadata(path)?.file_type().is_symlink() {
                        return Err(IdeError::invalid("cannot edit a symbolic link introduced by a workspace edit"));
                    }
                    // A registered document is edited as it is, its references left alone: one
                    // kept for a disconnected client has none, and closing would drop it.
                    let held = self.by_path(path);
                    let id = match held {
                        Some(id) => id,
                        None => self.open(path)?.id,
                    };
                    let result: IdeResult<()> = (|| {
                        // In-place rename restores its temporary typing before the
                        // server request. A dirty flag alone can therefore describe
                        // a buffer whose encoded bytes already match the saved file.
                        let unsaved = self.with_doc(id, |state| Ok(state.dirty && differs_from_disk(state)?))?;
                        let origin = if by_agent {
                            crate::documents::EditOrigin::AgentTool
                        } else {
                            crate::documents::EditOrigin::Ide
                        };
                        self.apply_edits_from(id, edits, origin)?;
                        // Do not save unrelated unsaved work as a side effect of a refactoring.
                        if !unsaved {
                            let bytes = self.with_doc(id, |state| self.write(id, state))?;
                            if let (Some(bytes), Some(file)) = (bytes, file_identity(path)) {
                                written.insert(file, blake3::hash(&bytes));
                            }
                        } else {
                            self.with_doc(id, |state| {
                                ide_vfs::encode(&state.doc.text_for_save(), &state.encoding, state.has_bom).map(|_| ())
                            })?;
                        }
                        Ok(())
                    })();
                    if held.is_none() {
                        self.close(id);
                    }
                    result?;
                }
                FileEdit::Create { path, overwrite } => {
                    let bytes = contents.next().map_or(&[][..], Vec::as_slice);
                    if path.exists() {
                        if !overwrite {
                            return Err(IdeError::new(
                                ErrorKind::AlreadyExists,
                                format!("{} already exists", path.display()),
                            ));
                        }
                        self.check_resource_buffers(path)?;
                        if fs::symlink_metadata(path)?.file_type().is_symlink() {
                            return Err(IdeError::invalid("cannot overwrite a symbolic link in a workspace edit"));
                        }
                        if !path.is_file() {
                            return Err(IdeError::invalid("cannot overwrite a directory"));
                        }
                        ide_vfs::save_file(path, bytes)?;
                        if let Some(file) = file_identity(path) {
                            written.insert(file, blake3::hash(bytes));
                        }
                    } else {
                        ide_vfs::create_file_bytes(path, bytes)?;
                    }
                    self.reload_resource_buffers(&[path.to_path_buf()])?;
                }
                FileEdit::Rename { from, to } => {
                    self.check_resource_buffers(from)?;
                    ide_vfs::rename(from, to)?;
                }
                FileEdit::Delete { path, recursive } => {
                    self.check_resource_buffers(path)?;
                    if fs::symlink_metadata(path)?.is_dir() && !recursive && fs::read_dir(path)?.next().is_some() {
                        return Err(IdeError::invalid("recursive deletion was not requested"));
                    }
                    ide_vfs::delete_permanently(path)?;
                }
            }
        }
        Ok(())
    }
}
