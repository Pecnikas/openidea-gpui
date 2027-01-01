//! Names in GitLab CI pipelines and GitHub workflows that stand for nothing, as `ide_formats::ci` finds them, with the
//! name that was probably meant in Show Context Actions (Alt+Enter). They need no language server, and
//! yaml-language-server says nothing of them: it checks a file against its schema.

use crate::backend::{Backend, BackendEvent};
use crate::editor::DocView;
use crate::locale::{message, messages};
use crate::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, Pos, Severity};
use ide_formats::ci::{self, Fix, Problem, github, gitlab};
use ide_formats::{DiskFiles, Entry, Files};
use ide_workspace::Documents;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub const PRODUCERS: [&str; 6] = ci::INSPECTIONS;
const DELAY: Duration = Duration::from_millis(300);
/// Longer files are not checked while typing.
const MAX_TEXT: usize = 1 << 20;

/// Any YAML file can be a part of a GitLab pipeline.
pub fn applies(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "yml" || e == "yaml") && !path.to_str().is_some_and(ide_core::is_virtual_uri)
}

/// The files of a repository, those open in the editor with their unsaved text.
struct Repository {
    disk: DiskFiles,
    documents: Option<Arc<Documents>>,
}

impl Files for Repository {
    fn entry(&self, path: &str) -> Option<Entry> {
        self.disk.entry(path)
    }

    fn list(&self, folder: &str) -> Vec<(String, Entry)> {
        self.disk.list(folder)
    }

    fn read(&self, path: &str) -> Option<String> {
        let open = self.documents.as_ref().and_then(|d| d.text_of(&self.disk.root.join(path)));
        open.or_else(|| self.disk.read(path))
    }

    fn generated(&self, path: &str) -> bool {
        self.disk.generated(path)
    }
}

/// What a check needs besides the text, to be taken to another thread.
struct Checked {
    path: PathBuf,
    /// The project folder: the repository's when Git does not say.
    project: Option<PathBuf>,
    documents: Option<Arc<Documents>>,
}

impl Checked {
    fn new(backend: &Backend, path: &Path) -> Self {
        let project = backend.host.project(&backend.window).ok();
        Self {
            path: path.to_path_buf(),
            project: project.as_ref().map(|p| p.root.clone()).filter(|root| path.starts_with(root)),
            documents: project.map(|p| p.documents.clone()),
        }
    }

    fn problems(&self, text: &str) -> Vec<Problem> {
        if text.len() > MAX_TEXT {
            return Vec::new();
        }
        let kind = github::kind(&self.path);
        let root = match kind {
            Some(github::Kind::Workflow) => self.path.ancestors().nth(3),
            _ => self.path.ancestors().skip(1).find(|d| d.join(".git").exists()).or(self.project.as_deref()),
        };
        let Some(root) = root.or(self.path.parent()) else { return Vec::new() };
        let files = Repository { disk: DiskFiles { root: root.to_path_buf() }, documents: self.documents.clone() };
        if let Some(kind) = kind {
            return github::check(text, kind, &files);
        }
        let parts = self.path.strip_prefix(root).ok().map(|p| p.iter().map(|part| part.to_str()).collect());
        let Some(Some(parts)) = parts.map(|parts: Option<Vec<&str>>| parts) else { return Vec::new() };
        gitlab::check(text, &parts.join("/"), &files).unwrap_or_default()
    }

    /// The fixes of the problems at `at`, of the inspections `on` keeps.
    fn fixes(&self, text: &str, at: Range<usize>, on: impl Fn(&str) -> bool) -> Vec<Fix> {
        let own = self.problems(text).into_iter().filter(|p| on(p.inspection)).filter_map(|p| p.fix);
        let workflow = github::kind(&self.path) == Some(github::Kind::Workflow) && text.len() <= MAX_TEXT;
        let needs = (workflow && on(crate::workflowneeds::UNDEFINED)).then(|| github::needs_fixes(text));
        let here = |fix: &Fix| fix.span.start <= at.end && at.start <= fix.span.end;
        own.chain(needs.into_iter().flatten()).filter(here).collect()
    }
}

fn diagnostic(text: &str, problem: &Problem) -> Diagnostic {
    let pos = |at: usize| {
        let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
        Pos { line: text[..line].matches('\n').count() as u32, col: text[line..at].encode_utf16().count() as u32 }
    };
    let values: Vec<(&str, &str)> = problem.values.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let github = [github::MISSING_USES, github::UNDEFINED_PROPERTY].contains(&problem.inspection);
    Diagnostic {
        range: ide_core::Range { start: pos(problem.span.start), end: pos(problem.span.end) },
        // An unknown property is an empty text to GitHub; the rest stops the pipeline.
        severity: if problem.inspection == github::UNDEFINED_PROPERTY { Severity::Warning } else { Severity::Error },
        message: messages(problem.message, &values),
        source: Some(if github { "GitHub Actions" } else { "GitLab CI" }.into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    }
}

/// Checks the file again once the text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if !applies(&view.path) {
        return;
    }
    view.ci_names = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| (v.text(cx), Checked::new(&v.backend, &v.path)));
        let Ok((text, checked)) = asked else { return };
        let of = text.clone();
        let found = cx.background_executor().spawn(async move { checked.problems(&of) }).await;
        this.update(cx, |v, cx| {
            if v.text(cx) != text {
                return;
            }
            for producer in PRODUCERS {
                let items = found.iter().filter(|p| p.inspection == producer).map(|p| diagnostic(&text, p)).collect();
                let path = v.path.clone();
                v.intel.clone().update(cx, |i, cx| i.publish(path, producer, items, cx));
            }
        })
        .ok();
    }));
}

/// Another YAML file changed in an editor or on disk, or an action came or went: a pipeline is made of all of them.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    if !applies(&view.path) {
        return;
    }
    let read = |path: &Path| path != view.path && (applies(path) || path.ends_with("Dockerfile"));
    let stale = match event {
        BackendEvent::Edited { doc, .. } => {
            let project = view.backend.host.project(&view.backend.window).ok();
            project.and_then(|p| p.documents.identity(*doc).ok()).is_some_and(|(path, _)| read(&path))
        }
        // A folder that went takes its files along without naming them.
        BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
            modified.iter().any(|p| read(p))
                || created.iter().chain(removed).any(|p| read(p) || p.extension().is_none())
        }
        _ => false,
    };
    if stale {
        schedule(view, false, cx);
    }
}

/// The quick fixes in Show Context Actions (Alt+Enter).
pub struct Fixes {
    pub backend: Backend,
    pub path: PathBuf,
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "ci-name-fixes".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().to_string();
        let all = PRODUCERS.into_iter().chain([crate::workflowneeds::UNDEFINED]);
        let on: Vec<&str> = all.filter(|p| crate::inspections::is_on_in(&self.backend, p)).collect();
        let checked = Checked::new(&self.backend, &self.path);
        cx.background_executor().spawn(async move {
            let action = |fix: Fix| {
                let caret = fix.span.start + fix.text.len();
                let edits = vec![(fix.span.start, fix.span.end, fix.text)];
                let carried = Carried { stamp: stamp(&text), edits, select: (caret, caret), also: None };
                lsp_types::CodeAction {
                    title: message("Change to \"{name}\"", "name", &fix.name),
                    kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                    data: serde_json::to_value(carried).ok(),
                    ..Default::default()
                }
            };
            Ok(checked.fixes(&text, range, |p| on.contains(&p)).into_iter().map(action).collect())
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        crate::pyintent::perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn checked(root: &Path, path: &str) -> Checked {
        Checked { path: root.join(path), project: Some(root.to_path_buf()), documents: None }
    }

    #[test]
    fn a_file_is_checked_with_the_repository_around_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (file, text) in [
            (".gitlab-ci.yml", "include: [ci/jobs.yml]\nстадия: {script: x}\n"),
            ("sub/.github/actions/a/action.yml", ""),
        ] {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), text).unwrap();
        }
        let of = |path: &str, text: &str| {
            let found = checked(root, path).problems(text);
            found.iter().map(|p| diagnostic(text, p)).map(|d| (d.message, d.range)).collect::<Vec<_>>()
        };
        let text = "a:\r\n  needs: [\"😀 стадия\", стадии]\r\n";
        let at = |line, start, end| ide_core::Range { start: Pos { line, col: start }, end: Pos { line, col: end } };
        let gone = |name: &str| format!("The pipeline has no job '{name}'");
        assert_eq!(of("ci/jobs.yml", text), [(gone("😀 стадия"), at(1, 11, 20)), (gone("стадии"), at(1, 23, 29))]);
        assert_eq!(of("other.yml", text), []);
        let workflow =
            "on: push\njobs:\n  a:\n    steps:\n      - uses: ./.github/actions/a\n      - uses: ./.github/actions/b\n";
        let found = of("sub/.github/workflows/ci.yml", workflow);
        assert_eq!(found, [("The repository has no action './.github/actions/b'".into(), at(5, 14, 33))]);
    }

    #[test]
    fn the_fix_at_the_caret_keeps_line_ends() {
        let dir = tempfile::tempdir().unwrap();
        let text = "сборка: {script: x}\r\nтест:\r\n  needs: [сброка]\r\n  extends: .нет\r\n";
        let gitlab = checked(dir.path(), ".gitlab-ci.yml");
        let fixed = |at: usize| {
            let fix = gitlab.fixes(text, at..at, |_| true).pop()?;
            Some(crate::actions::splice(text, &[(fix.span, fix.text)]))
        };
        let found = fixed(text.find("сброка").unwrap() + 2).unwrap();
        assert_eq!(found, text.replace("сброка", "сборка"));
        assert_eq!(fixed(text.find(".нет").unwrap()), None, "nothing like it");
        assert_eq!(gitlab.fixes(text, 0..text.len(), |p| p != gitlab::UNDEFINED_JOB), [], "turned off");
        let workflow = checked(dir.path(), ".github/workflows/ci.yml");
        let text = "on: push\njobs:\n  build: {}\n  a: {needs: biuld}\n";
        assert_eq!(workflow.fixes(text, 0..text.len(), |_| true).len(), 1, "what `needs` names has one too");
    }

    #[test]
    fn every_check_is_an_inspection_and_its_texts_are_translated() {
        for producer in PRODUCERS {
            assert!(crate::inspections::BUILTINS.iter().any(|b| b.producer == producer), "{producer}");
        }
        let translations: serde_json::Value = serde_json::from_str(include_str!("../data/ru.json")).unwrap();
        for text in MESSAGES {
            assert!(translations.get(text).is_some(), "{text}");
        }
    }

    const MESSAGES: [&str; 9] = [
        "The pipeline has no stage '{name}'",
        "The pipeline has no job '{name}'",
        "'{object}' has no key '{name}'",
        "Cyclic 'extends': {cycle}",
        "Cyclic job dependency: {cycle}",
        "The repository has no action '{name}'",
        "The repository has no workflow '{name}'",
        "'{object}' has no '{name}'",
        "Job '{name}' is not in the 'needs' of this job",
    ];
}
