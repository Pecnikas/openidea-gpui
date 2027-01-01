//! Names in GitLab CI pipelines and GitHub workflows that stand for nothing, as `ide_formats::ci` finds them, with the
//! name that was probably meant in Show Context Actions (Alt+Enter). They need no language server, and
//! yaml-language-server says nothing of them: it checks a file against its schema.

use crate::app::locale::{message, messages};
use crate::backend::{Backend, BackendEvent};
use crate::edit::editor::DocView;
use crate::lang::py::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent};
use ide_formats::ci::{self, Fix, Problem, github};
use ide_host::formats::ci::MAX_TEXT;
use ide_workspace::Documents;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

pub const PRODUCERS: [&str; 6] = ci::INSPECTIONS;
const DELAY: Duration = Duration::from_millis(300);

pub use ide_host::formats::ci::applies;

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
        ide_host::formats::ci::problems(&self.path, self.project.as_deref(), self.documents.clone(), text)
    }

    /// The fixes of the problems at `at`, of the inspections `on` keeps.
    fn fixes(&self, text: &str, at: Range<usize>, on: impl Fn(&str) -> bool) -> Vec<Fix> {
        let own = self.problems(text).into_iter().filter(|p| on(p.inspection)).filter_map(|p| p.fix);
        let workflow = github::kind(&self.path) == Some(github::Kind::Workflow) && text.len() <= MAX_TEXT;
        let needs = (workflow && on(crate::lang::config::workflowneeds::UNDEFINED)).then(|| github::needs_fixes(text));
        let here = |fix: &Fix| fix.span.start <= at.end && at.start <= fix.span.end;
        own.chain(needs.into_iter().flatten()).filter(here).collect()
    }
}

fn diagnostic(text: &str, problem: &Problem) -> Diagnostic {
    let values: Vec<(&str, &str)> = problem.values.iter().map(|(k, v)| (*k, v.as_str())).collect();
    ide_host::formats::ci::diagnostic(text, problem, messages(problem.message, &values))
}

/// Checks the file again once the text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    // The check reads the files the pipeline names from this machine's disk, which has others at their paths.
    if !applies(&view.path) || view.backend.is_remote() {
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
        BackendEvent::Edited { doc, .. } => view.backend.doc_path(*doc).is_some_and(|path| read(&path)),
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
        if self.backend.is_remote() {
            return Task::ready(Ok(Vec::new()));
        }
        let text = state.read(cx).text().to_string();
        let all = PRODUCERS.into_iter().chain([crate::lang::config::workflowneeds::UNDEFINED]);
        let on: Vec<&str> = all.filter(|p| crate::code::analysis::inspections::is_on_in(&self.backend, p)).collect();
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
        crate::lang::py::pyintent::perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_core::Pos;
    use ide_formats::ci::gitlab;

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
            Some(crate::edit::actions::splice(text, &[(fix.span, fix.text)]))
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
            assert!(crate::code::analysis::inspections::BUILTINS.iter().any(|b| b.producer == producer), "{producer}");
        }
        let translations: serde_json::Value = serde_json::from_str(include_str!("../../../data/ru.json")).unwrap();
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
