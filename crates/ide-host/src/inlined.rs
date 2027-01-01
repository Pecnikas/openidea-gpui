//! What Inline leaves undone in the edits of gopls and rust-analyzer: a Go variable nobody uses any more, which does
//! not compile, and a Rust call replaced without the brackets its value needs, which means something else.
use crate::{Host, Project};
use ide_core::{CancellationToken, DocId, FileEdit, IdeError, IdeResult, Pos};
use ide_language::RustInlined;
use ide_lsp::types::CodeAction;
use std::sync::Arc;

pub async fn complete(host: &Host, window: &str, doc: DocId, mut action: CodeAction) -> IdeResult<CodeAction> {
    let project = host.project(window)?;
    let server = project.lsp.server_names(doc, Some(action.server)).into_iter().next();
    match (server.as_deref(), action.kind.as_deref()) {
        (Some("gopls"), Some("refactor.inline.variable")) => go_variable(host, project, doc, &mut action).await,
        (Some("rust-analyzer"), Some("refactor.inline")) => rust_function(host, project, doc, &mut action).await?,
        _ => {}
    }
    Ok(action)
}

/// gopls replaces the use at the caret only: with the last use the declaration goes too.
async fn go_variable(host: &Host, project: Arc<Project>, doc: DocId, action: &mut CodeAction) {
    let Some([FileEdit::Edit { edits, .. }]) = action.edit.as_mut().map(|e| e.files.as_mut_slice()) else { return };
    let [edit] = edits.as_slice() else { return };
    let (used, syntax, documents) = (edit.clone(), host.syntax(), project.documents.clone());
    let found = crate::ops::blocking(move || Ok(syntax.go_inlined(&documents.snapshot(doc)?.text, &used))).await;
    let Ok(Some(found)) = found else { return };
    let uses =
        project.lsp.references_streaming(doc, found.declared, true, false, false, CancellationToken::new(), None).await;
    let Ok(uses) = uses else { return };
    let mut uses: Vec<Pos> = uses.locations.iter().map(|l| l.range.start).collect();
    uses.sort_unstable();
    if uses == [found.declared, edit.range.start] {
        edits.extend(found.removal);
        edits.sort_by_key(|e| e.range.start);
    }
}

async fn rust_function(host: &Host, project: Arc<Project>, doc: DocId, action: &mut CodeAction) -> IdeResult<()> {
    let data = action.data.as_ref();
    let id = data.and_then(|d| d["id"].as_str()).unwrap_or_default();
    let all = id.starts_with("inline_into_callers");
    // The title is "Inline `name`" or "Inline `Type::name`".
    let called = action.title.split('`').nth(1).filter(|_| id.starts_with("inline_call"));
    let called = called.and_then(|path| path.rsplit("::").next()).map(RustInlined::named);
    if !all && called.is_none() {
        return Ok(());
    }
    let at = data.map(|d| &d["codeActionParams"]["range"]["start"]);
    let at = at.and_then(|p| Some(Pos::new(p["line"].as_u64()? as u32, p["character"].as_u64()? as u32)));
    let Some(mut edit) = action.edit.take() else { return Ok(()) };
    let (syntax, documents) = (host.syntax(), project.documents.clone());
    let edit = crate::ops::blocking(move || {
        let unclear = || IdeError::invalid("the calls cannot all be inlined safely; inline them one by one");
        let function = match called {
            Some(called) => called,
            None => at
                .and_then(|at| syntax.rust_inlined_function(&documents.snapshot(doc).ok()?.text, at))
                .ok_or_else(unclear)?,
        };
        for file in &mut edit.files {
            let FileEdit::Edit { path, edits, .. } = file else { continue };
            match syntax.rust_inlined(&documents.current_text(path)?, edits, &function, all) {
                Some(completed) => *edits = completed,
                None if all => return Err(unclear()),
                None => {}
            }
        }
        Ok(edit)
    })
    .await?;
    action.edit = Some(edit);
    Ok(())
}
