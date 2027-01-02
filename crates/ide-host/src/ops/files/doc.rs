use crate::Host;
use crate::ops::blocking;
use ide_command::command;
use ide_core::{ChangeSet, DocId, IdeResult};
use ide_workspace::DocumentInfo;
use std::path::PathBuf;

/// Opens a document. Async: reading and decoding a large file must not block
/// the main thread (synchronous commands run on it).
#[command(trust = always)]
pub async fn doc_open(host: &Host, window: &str, path: PathBuf) -> IdeResult<DocumentInfo> {
    let project = host.project(window)?;
    host.blocking(move || {
        // Language servers and the index know the project's files by its canonical root.
        let path = ide_core::real_path::from_root(&project.root, path);
        let info = project.documents.open(&path)?;
        project.index.mark_recent(&path);
        if let Some(dir) = path.parent().filter(|_| project.light) {
            project.watch_light_dir(dir);
        }
        Ok(info)
    })
    .await
}

/// An editor shows the document for the first time. A restored tab nobody looks at never gets here, so what
/// only starts for a file on screen can wait for it.
#[command(trust = always)]
pub async fn doc_shown(host: &Host, window: &str, doc: DocId) -> IdeResult<()> {
    let project = host.project(window)?;
    blocking(move || {
        project.formats.shown(doc);
        Ok(())
    })
    .await
}

#[command(trust = always)]
pub async fn doc_close(host: &Host, window: &str, doc: DocId) -> IdeResult<()> {
    let project = host.project(window)?;
    blocking(move || {
        project.documents.close(doc);
        ide_core::memory::release_free_pages_soon();
        Ok(())
    })
    .await
}

/// Opens an editable untitled buffer (a new-file tab); it reaches the disk
/// through `doc_save_as`, which turns it into a regular file document.
#[command(trust = always)]
pub async fn doc_open_untitled(host: &Host, window: &str, name: Option<String>) -> IdeResult<DocumentInfo> {
    // `name` re-references an already minted buffer instead of creating one.
    let project = host.project(window)?;
    host.blocking(move || project.documents.open_untitled(name.as_deref())).await
}

/// Save As for an untitled buffer: writes it to `path` and re-keys the buffer
/// (undo history and version are kept; the language is re-detected).
#[command(trust = always)]
pub async fn doc_save_as(host: &Host, window: &str, doc: DocId, path: PathBuf) -> IdeResult<DocumentInfo> {
    // LightEdit windows start watching the saved file's folder.
    let project = host.project(window)?;
    host.blocking(move || {
        let info = project.documents.save_as(doc, &path)?;
        project.agents.review_ide_created(&path);
        if let Some(dir) = path.parent().filter(|_| project.light) {
            project.watch_light_dir(dir);
        }
        Ok(info)
    })
    .await
}

/// Copies the current buffer, including unsaved edits, without changing the source; false for the source itself.
#[command(trust = always)]
pub async fn doc_copy_as(host: &Host, window: &str, doc: DocId, path: PathBuf) -> IdeResult<bool> {
    let project = host.project(window)?;
    let open = project.documents.snapshot(doc)?;
    let copies = [ide_workspace::FileMove { from: open.path.clone(), to: path.clone().into() }];
    let edit = crate::ops::refactor::copy_edits(&project, &copies, Some(open)).await;
    let sink = host.window_sink(window);
    host.blocking(move || {
        let copied = project.documents.copy_as(doc, &path)?;
        if copied {
            crate::ops::refactor::update_copies(edit, &sink);
            project.agents.review_ide_created(&path);
        }
        if let Some(dir) = path.parent().filter(|_| project.light) {
            project.watch_light_dir(dir);
        }
        Ok(copied)
    })
    .await
}

/// Writes `text` to `path` as saving the document would (encoding, line breaks) and leaves the document as it is.
/// Refuses a file that is open as another document, and one that exists unless the user agreed to `replace` it. Allowed
/// in Restricted Mode as every save is: the user names the file, and nothing of the project runs.
#[command(trust = always)]
pub async fn doc_save_copy(
    host: &Host,
    window: &str,
    doc: DocId,
    path: PathBuf,
    text: String,
    replace: bool,
) -> IdeResult<()> {
    let project = host.project(window)?;
    host.blocking(move || project.documents.save_copy(doc, &path, &text, replace)).await
}

/// Opens an empty document for a file that does not exist, to hold its recovered text; saving it makes the file, with
/// the permissions `mode`. Allowed in Restricted Mode as `doc_open` is.
#[command(trust = always)]
pub async fn doc_open_missing(host: &Host, window: &str, path: PathBuf, mode: Option<u32>) -> IdeResult<DocumentInfo> {
    let project = host.project(window)?;
    host.blocking(move || {
        let path = ide_core::real_path::from_root(&project.root, path);
        project.documents.open_missing(&path, mode)
    })
    .await
}

/// The file of an open document, without its text. Allowed in Restricted Mode: it reads nothing but the open tabs.
#[command(trust = always)]
pub async fn doc_path(host: &Host, window: &str, doc: DocId) -> IdeResult<ide_core::IpcPath> {
    Ok(host.project(window)?.documents.identity(doc)?.0.into())
}

/// Applies a change set; returns the new version. Rejects with
/// `outOfSync` when `base_version` is stale; the UI then calls `doc_snapshot`.
#[command(trust = always)]
pub async fn doc_edit(host: &Host, window: &str, doc: DocId, base_version: u32, changes: ChangeSet) -> IdeResult<u32> {
    let project = host.project(window)?;
    blocking(move || project.documents.edit(doc, base_version, changes)).await
}

#[command(trust = always)]
pub async fn doc_save(host: &Host, window: &str, doc: DocId) -> IdeResult<()> {
    let project = host.project(window)?;
    host.blocking(move || {
        let (_, written) = project.documents.save_written(doc, false)?;
        user_saved(&project, doc, written);
        remember_saved_encodings(&project);
        Ok(())
    })
    .await?;
    host.debugger.refresh_source_mirrors(host.owner_window(window)).await
}

/// Load Changes from Disk: discards the buffer's unsaved changes and reads its file again.
#[command(trust = always)]
pub async fn doc_reload_from_disk(host: &Host, window: &str, doc: DocId) -> IdeResult<()> {
    let project = host.project(window)?;
    host.blocking(move || project.documents.discard_and_reload(doc)).await
}

/// Tells review what a save asked for in the editor put on disk. Saves made for an agent's
/// tools do not come this way.
fn user_saved(project: &crate::project::Project, doc: DocId, written: Option<Vec<u8>>) {
    if let Some(bytes) = written
        && let Ok((path, _)) = project.documents.identity(doc)
    {
        project.agents.review_user_saved(&path, &bytes);
    }
}

/// An automatic save: `false` (nothing written) when the file changed on disk after the
/// buffer was edited, which only an explicit save overwrites.
#[command(trust = always)]
pub async fn doc_autosave(host: &Host, window: &str, doc: DocId) -> IdeResult<bool> {
    let project = host.project(window)?;
    let saved = host
        .blocking(move || {
            let (saved, written) = project.documents.save_written(doc, true)?;
            user_saved(&project, doc, written);
            remember_saved_encodings(&project);
            Ok(saved)
        })
        .await?;
    if saved {
        host.debugger.refresh_source_mirrors(host.owner_window(window)).await?;
    }
    Ok(saved)
}

#[command(trust = always)]
pub async fn doc_save_all(host: &Host, window: &str) -> IdeResult<()> {
    let project = host.project(window)?;
    host.blocking(move || {
        let saved = project.documents.save_all();
        remember_saved_encodings(&project);
        saved
    })
    .await?;
    host.debugger.refresh_source_mirrors(host.owner_window(window)).await
}

#[command(trust = always)]
pub async fn doc_sync_from_disk(host: &Host, window: &str) -> IdeResult<()> {
    // Recovers external changes missed by the project's file watchers.
    let project = host.project(window)?;
    host.blocking(move || {
        if project.settings.effective().files.sync_on_focus {
            project.documents.sync_from_disk();
        }
        Ok(())
    })
    .await
}

#[command(trust = always)]
pub async fn doc_snapshot(host: &Host, window: &str, doc: DocId) -> IdeResult<DocumentInfo> {
    let project = host.project(window)?;
    host.blocking(move || project.documents.snapshot(doc)).await
}

pub mod commands;
pub use commands::*;

#[cfg(test)]
mod tests;

ide_command::domain!(
    doc:
    doc_close,
    doc_copy_as,
    doc_edit,
    doc_open,
    doc_open_missing,
    doc_open_untitled,
    doc_path,
    doc_reload_from_disk,
    doc_save,
    doc_autosave,
    doc_save_all,
    doc_save_as,
    doc_save_copy,
    doc_shown,
    doc_snapshot,
    doc_sync_from_disk,
);
