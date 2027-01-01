//! Optimize Imports and the source actions of a language server.

use super::*;

pub(crate) fn optimize_imports(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let script = crate::edit::editor::is_script_language(&view.language);
    // Rustc diagnostics carry no document version. A later edit can make an import
    // necessary without touching its line, even after saving. Use the quick fix
    // only for the unedited document. Native organize actions remain available.
    let rust = (view.language == "rust"
        && view.sync_version() == 0
        && view.decor.rev == 0
        && !view.is_dirty()
        && !view.has_stale_reports())
    .then(|| view.intel.read(cx).diagnostics_for(&view.path));
    view.ask(
        move |host, w, _, doc, _| async move {
            // TypeScript and JavaScript: unused imports go first, as the web version does.
            let removed =
                script && apply_source_actions(&host, &w, doc, &["source.removeUnusedImports"], false).await? > 0;
            let at = ide_core::Pos::new(0, 0);
            let kinds = vec!["source.organizeImports".to_owned()];
            let found =
                ide_host::ops::lsp::lsp_code_actions(&host, &w, doc, ide_core::Range { start: at, end: at }, kinds)
                    .await?;
            // Keep this fallback exclusive to the explicit command. Never run quick fixes on save.
            let action = if let Some(diagnostics) = rust
                && let [fix] = found.as_slice()
                && fix.kind.as_deref() == Some("quickfix")
            {
                let snapshot = ide_host::ops::doc::doc_snapshot(&host, &w, doc).await?;
                let servers = ide_host::ops::lsp::lsp_servers(&host, &w)?;
                if snapshot.language.0 != "rust"
                    || snapshot.version != 0
                    || snapshot.dirty
                    || snapshot.read_only
                    || !servers.iter().any(|s| s.id == fix.server && s.name == "rust-analyzer")
                    || !rust_imports::unused_import(&found, &diagnostics, &snapshot.path.0, &snapshot.text)
                {
                    return Ok(false);
                }
                fix.clone()
            } else if let Some(action) = crate::edit::editor::organize_imports_action(found) {
                action
            } else {
                return Ok(removed);
            };
            ide_host::ops::lsp::lsp_apply_code_action(&host, &w, doc, action).await?;
            Ok(true)
        },
        |this, done, _, cx| {
            if !done {
                this.say(Level::Info, "Nothing to optimize".into(), cx);
            }
        },
        window,
        cx,
    );
}

/// Applies the source actions of `kinds` (`source.fixAll`, `source.removeUnusedImports`…) to the file: with
/// `each_server` the first one of every server in turn (vtsls, then ESLint), asked again after each edit; otherwise
/// the first one found.
pub(crate) fn source_actions(
    view: &mut DocView,
    kinds: &'static [&'static str],
    each_server: bool,
    nothing: &'static str,
    window: &mut Window,
    cx: &mut Context<DocView>,
) {
    view.ask(
        move |host, w, _, doc, _| async move { apply_source_actions(&host, &w, doc, kinds, each_server).await },
        move |this, applied, _, cx| {
            if applied == 0 {
                this.say(Level::Info, nothing.into(), cx);
            }
        },
        window,
        cx,
    );
}

/// Fix ESLint Problems; without a running ESLint server for the file, an empty answer says so instead of "clean".
fn fix_eslint_problems(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    view.ask(
        move |host, w, _, doc, _| async move {
            match apply_source_actions(&host, &w, doc, &["source.fixAll.eslint"], false).await {
                Ok(0) => {}
                Ok(_) => return Ok(None),
                Err(e) if e.kind == ide_core::error::ErrorKind::Unavailable => {}
                Err(e) => return Err(e),
            }
            let attached = ide_host::ops::lsp::lsp_document_servers(&host, &w, doc)?;
            let status = ide_host::ops::lsp::lsp_servers(&host, &w)?
                .into_iter()
                .find(|s| s.name == "eslint" && attached.contains(&s.id))
                .map(|s| s.status);
            Ok(Some(match status {
                Some(ide_core::event::ServerStatus::Ready | ide_core::event::ServerStatus::Busy) => {
                    "No ESLint problems to fix"
                }
                Some(ide_core::event::ServerStatus::Missing) => {
                    "ESLint is not running: its language server is not installed"
                }
                Some(ide_core::event::ServerStatus::Starting) => "ESLint is still starting",
                _ => "ESLint is not running for this file",
            }))
        },
        |this, text, _, cx| {
            if let Some(text) = text {
                this.say(Level::Info, text.into(), cx);
            }
        },
        window,
        cx,
    );
}

/// The number of actions applied; see [`source_actions`].
pub async fn apply_source_actions(
    host: &ide_host::Host,
    w: &str,
    doc: ide_core::DocId,
    kinds: &[&str],
    each_server: bool,
) -> ide_core::IdeResult<usize> {
    let at = ide_core::Pos::new(0, 0);
    let only: Vec<String> = kinds.iter().map(|k| (*k).to_owned()).collect();
    let mut done = Vec::new();
    loop {
        let found =
            ide_host::ops::lsp::lsp_code_actions(host, w, doc, ide_core::Range { start: at, end: at }, only.clone())
                .await?;
        let next = found.into_iter().find(|a| {
            a.disabled_reason.is_none()
                && !done.contains(&a.server)
                && a.kind
                    .as_deref()
                    .is_some_and(|k| kinds.iter().any(|want| k == *want || k.starts_with(&format!("{want}."))))
        });
        let Some(action) = next else { break };
        done.push(action.server);
        ide_host::ops::lsp::lsp_apply_code_action(host, w, doc, action).await?;
        if !each_server {
            break;
        }
    }
    Ok(done.len())
}

/// The handlers of the editing commands, on the view that holds the editor.
/// Remove Unused Imports, Add Missing Imports and the Fix All actions: the file's source actions of that kind.
pub(super) fn attach_source_actions(root: Div, cx: &mut Context<DocView>) -> Div {
    root.on_action(cx.listener(|this, _: &RemoveUnusedImports, w, cx| {
        source_actions(this, &["source.removeUnusedImports"], false, "No unused imports", w, cx)
    }))
    .on_action(cx.listener(|this, _: &AddMissingImports, w, cx| {
        source_actions(this, &["source.addMissingImports"], false, "No missing imports to add", w, cx)
    }))
    .on_action(cx.listener(|this, _: &FixAllProblems, w, cx| {
        source_actions(this, &["source.fixAll"], true, "Nothing to fix", w, cx)
    }))
    .on_action(cx.listener(|this, _: &FixEslintProblems, w, cx| fix_eslint_problems(this, w, cx)))
    .on_action(cx.listener(|this, _: &ReformatWithPrettier, w, cx| {
        this.format_with(Some(ide_core::settings::ExternalFormatter::Prettier), w, cx)
    }))
}
