//! What Inline leaves undone in the edits of gopls: a variable nobody uses any more, which does not compile.
use crate::{Host, Project};
use ide_core::{CancellationToken, DocId, FileEdit, IdeResult, Pos};
use ide_lsp::types::CodeAction;
use std::sync::Arc;

pub async fn complete(host: &Host, window: &str, doc: DocId, mut action: CodeAction) -> IdeResult<CodeAction> {
    let project = host.project(window)?;
    let server = project.lsp.server_names(doc, Some(action.server)).into_iter().next();
    match (server.as_deref(), action.kind.as_deref()) {
        (Some("gopls"), Some("refactor.inline.variable")) => go_variable(host, project, doc, &mut action).await,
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
