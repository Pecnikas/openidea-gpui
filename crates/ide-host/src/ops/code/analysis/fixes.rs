//! Apply Fix of the Inspection Results: the quick fix of every problem the user selected, file after file.

use crate::Host;
use crate::ops;
use ide_command::command;
use ide_core::{Diagnostic, IdeResult, IpcPath, Pos, Range};
use ide_lsp::types::CodeAction;
use serde::{Deserialize, Serialize};
use specta::Type;

/// The problems of one file to fix.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct FileProblems {
    pub path: IpcPath,
    pub diagnostics: Vec<Diagnostic>,
}

/// What [`inspect_fix`] did; the problems in neither count have no quick fix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InspectFixes {
    pub fixed: u32,
    /// Problems the language server did not report for the file as it is, whether gone or late.
    pub unreported: u32,
}

/// The inspection a problem belongs to: `source(code)` (`kotlin(UNUSED_VARIABLE)`), or the source alone.
pub fn kind_of(d: &Diagnostic) -> String {
    let source = d.source.as_deref().or(d.server.as_deref()).unwrap_or("Language server");
    match &d.code {
        Some(code) => format!("{source}({code})"),
        None => source.to_owned(),
    }
}

/// Whether a quick fix only hides the problem ("Ignore compiler problem(s)", "Add @SuppressWarnings", "Disable … for
/// this line"): Apply Fix never chooses one.
fn suppresses(title: &str) -> bool {
    let t = title.to_lowercase();
    t.starts_with("ignore ")
        || t.starts_with("suppress")
        || t.starts_with("disable ")
        || t.contains("@suppresswarnings")
}

/// The quick fix Apply Fix uses for `d`: one that names the problem and does not just suppress it, the server's
/// preferred one first, then one for this problem alone ("Remove unused import" before "Remove all unused imports"),
/// then in the server's order.
fn fix_for<'a>(actions: &'a [CodeAction], d: &Diagnostic) -> Option<&'a CodeAction> {
    let batch = |a: &CodeAction| a.title.to_lowercase().split_whitespace().any(|w| w == "all");
    let mut usable: Vec<&CodeAction> = actions
        .iter()
        .filter(|a| a.disabled_reason.is_none() && !suppresses(&a.title))
        .filter(|a| a.kind.as_deref().is_none_or(|k| k == "quickfix" || k.starts_with("quickfix.")))
        .filter(|a| a.diagnostics.iter().any(|x| x.range == d.range && x.message == d.message))
        .collect();
    usable.sort_by_key(|a| (!a.is_preferred, batch(a)));
    usable.first().copied()
}

/// The problem to fix next: the last current one still wanted. A single selected problem is only the one at its
/// range, never another with the same message; a fix that moved the others falls back to kind and message.
fn next_target<'a>(
    current: &'a [Diagnostic],
    left: &[(String, String, Range)],
    no_fix: &[(String, String, Pos)],
    single: bool,
) -> Option<&'a Diagnostic> {
    let named = |d: &&Diagnostic| {
        left.iter().any(|k| k.0 == kind_of(d) && k.1 == d.message)
            && !no_fix.contains(&(kind_of(d), d.message.clone(), d.range.start))
    };
    let exact: Vec<&Diagnostic> =
        current.iter().filter(named).filter(|d| left.iter().any(|k| k.2 == d.range)).collect();
    let pool: Vec<&Diagnostic> = if !exact.is_empty() {
        exact
    } else {
        let named: Vec<_> = current.iter().filter(named).collect();
        if single && named.len() > 1 { Vec::new() } else { named }
    };
    pool.into_iter().max_by_key(|d| (d.range.start, d.range.end))
}

/// Applies the quick fix of every problem in `files`. A fix can move the problems after it, so each step takes the
/// file's current problems and fixes the last one still wanted. A file no editor had open is saved and closed again.
/// For a trusted project: the quick fixes come from its language servers, which run its code.
#[command(trust = trusted)]
pub async fn inspect_fix(host: &Host, window: &str, files: Vec<FileProblems>) -> IdeResult<InspectFixes> {
    let project = host.project(window)?;
    let mut fixes = InspectFixes::default();
    for FileProblems { path, diagnostics: wanted } in files {
        let was_open = project.documents.by_path(&path).is_some();
        let opened = std::time::Instant::now();
        let doc = ops::doc::doc_open(host, window, path.to_path_buf()).await?.id;
        let mut left: Vec<(String, String, Range)> =
            wanted.iter().map(|d| (kind_of(d), d.message.clone(), d.range)).collect();
        let single = wanted.len() == 1;
        let mut no_fix: Vec<(String, String, Pos)> = Vec::new();
        let mut since = (!was_open).then_some(opened);
        // The state of the file whose problems the servers were given time to report.
        let mut waited = None;
        let mut result = Ok(());
        while !left.is_empty() {
            let options = ide_lsp::InspectOptions::default();
            let asked = std::time::Instant::now();
            let current = match project
                .lsp
                .document_diagnostics(doc, since, options, &ide_core::CancellationToken::new())
                .await
            {
                Ok(Some(current)) => current,
                Ok(None) => {
                    fixes.unreported += left.len() as u32;
                    break;
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            };
            let Some(d) = next_target(&current, &left, &no_fix, single).cloned() else {
                let changed = project.lsp.document_changed(doc);
                if waited == changed || asked.elapsed() >= options.timeout {
                    fixes.unreported += left.len() as u32;
                    break;
                }
                // The answer may be about the text before an edit: ask once more for one about this text.
                (waited, since) = (changed, changed);
                continue;
            };
            let at = left
                .iter()
                .position(|k| k.0 == kind_of(&d) && k.1 == d.message && k.2 == d.range)
                .or_else(|| left.iter().position(|k| k.0 == kind_of(&d) && k.1 == d.message))
                .expect("wanted");
            left.remove(at);
            let actions =
                match ops::lsp::lsp_code_actions(host, window, doc, d.range, vec!["quickfix".to_owned()]).await {
                    Ok(actions) => actions,
                    Err(e) => {
                        result = Err(e);
                        break;
                    }
                };
            let Some(action) = fix_for(&actions, &d).cloned() else {
                no_fix.push((kind_of(&d), d.message.clone(), d.range.start));
                continue;
            };
            let before = std::time::Instant::now();
            if let Err(e) = ops::lsp::lsp_apply_code_action(host, window, doc, action).await {
                result = Err(e);
                break;
            }
            fixes.fixed += 1;
            since = Some(before);
        }
        if !was_open && result.is_ok() {
            result = ops::doc::doc_save(host, window, doc).await;
        }
        ops::doc::doc_close(host, window, doc).await.ok();
        result?;
    }
    Ok(fixes)
}

ide_command::domain!(inspect_fixes: inspect_fix);

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::Severity;

    fn diag(line: u32, severity: Severity, code: &str, message: &str) -> Diagnostic {
        Diagnostic {
            range: Range { start: Pos::new(line, 4), end: Pos::new(line, 9) },
            severity,
            message: message.to_owned(),
            source: Some("kotlin".to_owned()),
            code: Some(code.to_owned()),
            unnecessary: false,
            deprecated: false,
            server: None,
        }
    }

    #[test]
    fn a_single_fix_keeps_to_the_selected_range() {
        let (first, second) =
            (diag(2, Severity::Warning, "UNUSED_VARIABLE", "x"), diag(9, Severity::Warning, "UNUSED_VARIABLE", "x"));
        let left = vec![(kind_of(&first), first.message.clone(), first.range)];
        let current = [first.clone(), second];
        assert_eq!(next_target(&current, &left, &[], true), Some(&first));
        assert_eq!(next_target(&current, &left, &[], false), Some(&first));
        let moved = [diag(5, Severity::Warning, "UNUSED_VARIABLE", "x")];
        assert_eq!(next_target(&moved, &left, &[], true), moved.first());
        assert!(next_target(&moved, &left, &[], false).is_some());
        let two =
            [diag(5, Severity::Warning, "UNUSED_VARIABLE", "x"), diag(7, Severity::Warning, "UNUSED_VARIABLE", "x")];
        assert_eq!(next_target(&two, &left, &[], true), None);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn fixing_an_open_file_keeps_its_reference_count() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let file = project.join("A.java");
        std::fs::write(&file, "class A {}\n").unwrap();
        let host = std::sync::Arc::new(Host::new(crate::HostConfig {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
            local_data_dir: dir.path().join("data"),
            languages: std::sync::Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Default::default(),
            sink_for: Box::new(|_| std::sync::Arc::new(|_| {})),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        ops::project::open_project(&host, "main", project.clone()).await.unwrap();
        let doc = ops::doc::doc_open(&host, "main", file.clone()).await.unwrap().id;
        let wanted =
            vec![FileProblems { path: file.clone().into(), diagnostics: vec![diag(0, Severity::Warning, "X", "x")] }];
        let fixes = inspect_fix(&host, "main", wanted).await.unwrap();
        assert_eq!(fixes, InspectFixes { fixed: 0, unreported: 1 }, "no server reports it");
        ops::doc::doc_close(&host, "main", doc).await.unwrap();
        assert!(host.project("main").unwrap().documents.by_path(&file).is_none());
    }

    #[test]
    fn the_fix_names_the_problem_and_is_not_a_suppression() {
        let d = diag(3, Severity::Warning, "U", "unused");
        let action = |title: &str, names: bool, preferred: bool| CodeAction {
            title: title.to_owned(),
            diagnostics: if names { vec![d.clone()] } else { Vec::new() },
            original_diagnostics: None,
            kind: Some("quickfix".to_owned()),
            is_preferred: preferred,
            disabled_reason: None,
            edit: None,
            command: None,
            data: None,
            server: ide_core::ServerId(1),
        };
        // jdtls on an unused import, in its order.
        let jdtls = [
            action("Remove all unused imports", true, false),
            action("Remove unused import", true, false),
            action("Ignore compiler problem(s)", true, false),
            action("Add @SuppressWarnings 'unused' to 'Prices'", true, false),
        ];
        assert_eq!(fix_for(&jdtls, &d).unwrap().title, "Remove unused import");
        let list = [action("other", false, true), action("remove", true, false), action("best", true, true)];
        assert_eq!(fix_for(&list, &d).unwrap().title, "best");
        assert!(fix_for(&[action("Prefix with underscore", false, true)], &d).is_none(), "it must name the problem");
        assert!(fix_for(&[action("Ignore compiler problem(s)", true, true)], &d).is_none());
    }
}
