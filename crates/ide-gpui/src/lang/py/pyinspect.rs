//! PyCharm's Python inspections in a Python tab (`ide_language`'s `syntax/python_inspections`): their problems, and in
//! Show Context Actions what fixes the problem at the caret or silences it with a `# noinspection` comment.

use crate::app::backend::BackendEvent;
use crate::code::analysis::inspections;
use crate::edit::editor::DocView;
use crate::lang::py::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, LanguageId, Severity};
use ide_language::{PYTHON_INSPECTIONS, PythonFix, PythonProblem};
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

/// How long the text rests before it is checked.
const DELAY: Duration = Duration::from_millis(400);
/// What the Rename element action carries: where the name is, and the stamp of the text.
const RENAME: &str = "renameElement";

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    /// The inspections whose problems of the last check are in those of the file.
    published: BTreeSet<&'static str>,
}

pub fn applies(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "py" || e == "pyi")
}

/// What there is to read of `view`, and the check of it.
fn problems(view: &DocView, cx: &App) -> (String, Task<Vec<PythonProblem>>) {
    let (text, unit) = (view.text(cx), view.indent.unit());
    let profile = inspections::profile_of(&view.backend.effective());
    let (host, checked) = (view.backend.host.clone(), text.clone());
    let task = cx.background_spawn(async move {
        host.syntax().python_problems(
            &LanguageId::new("python"),
            &checked,
            &unit,
            |producer| inspections::is_on(&profile, producer),
            |producer, option| inspections::option(&profile, producer, option),
        )
    });
    (text, task)
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if !applies(&view.path) || view.read_only {
        return;
    }
    view.pyinspect.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let Ok((of, task)) = this.update(cx, |v, cx| problems(v, cx)) else { return };
        let found = task.await;
        this.update(cx, |v, cx| {
            if v.text(cx) != of {
                return;
            }
            let before = std::mem::take(&mut v.pyinspect.published);
            v.pyinspect.published = found.iter().map(|p| p.producer).collect();
            for producer in before.union(&v.pyinspect.published).copied().collect::<Vec<_>>() {
                let of = found.iter().filter(|p| p.producer == producer).map(diagnostic).collect();
                let path = v.path.clone();
                v.intel.clone().update(cx, |i, cx| i.publish_changed(path, producer, of, cx));
            }
        })
        .ok();
    }));
}

fn diagnostic(problem: &PythonProblem) -> Diagnostic {
    Diagnostic {
        range: problem.range,
        severity: Severity::Warning,
        message: crate::code::analysis::langactions::title(&problem.message),
        source: Some("Python".into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    }
}

/// Another inspection profile, or one with other options, is in effect.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    if matches!(event, BackendEvent::Ide(IdeEvent::SettingsChanged { .. })) {
        schedule(view, false, cx);
    }
}

pub struct Fixes {
    view: WeakEntity<DocView>,
}

impl Fixes {
    pub fn install(view: WeakEntity<DocView>, path: &Path, state: &mut EditorState) {
        if applies(path) {
            state.lsp_mut().code_action_providers.push(Rc::new(Fixes { view }));
        }
    }
}

fn action(fix: PythonFix, stamp: u64, fixes: bool) -> lsp_types::CodeAction {
    let select = fix.edits.first().map_or(0, |(r, _)| r.start);
    let edits = fix.edits.into_iter().map(|(r, text)| (r.start, r.end, text)).collect();
    let carried = Carried { stamp, edits, select: (select, select), also: None };
    lsp_types::CodeAction {
        title: fix.title,
        kind: Some(if fixes { lsp_types::CodeActionKind::QUICKFIX } else { lsp_types::CodeActionKind::EMPTY }),
        is_preferred: Some(fixes),
        data: serde_json::to_value(carried).ok(),
        ..Default::default()
    }
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "python-inspections".into()
    }

    fn code_actions(
        &self,
        _: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let view = self.view.clone();
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: it is read once that is over.
            let asked = cx.update(|cx| {
                let v = view.upgrade()?.read(cx);
                (!v.read_only).then(|| (v.backend.host.clone(), problems(v, cx)))
            });
            let Some((host, (text, task))) = asked else { return Ok(Vec::new()) };
            let mut found = task.await;
            found.retain(|p| range.start <= p.bytes.end && p.bytes.start <= range.end);
            let stamp = stamp(&text);
            let actions = cx
                .background_spawn(async move {
                    let mut out: Vec<lsp_types::CodeAction> = Vec::new();
                    for p in &found {
                        out.extend(p.fix.clone().map(|fix| action(fix, stamp, true)));
                        if p.rename {
                            out.push(lsp_types::CodeAction {
                                title: "Rename element".into(),
                                kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                                data: Some(serde_json::json!({ RENAME: [p.bytes.start, stamp.to_string()] })),
                                ..Default::default()
                            });
                        }
                    }
                    out.extend(found.iter().filter_map(|p| p.all.clone()).map(|fix| action(fix, stamp, true)));
                    for p in &found {
                        let python = LanguageId::new("python");
                        let silence = host.syntax().python_suppressions(&python, &text, p.producer, p.bytes.start);
                        out.extend(silence.into_iter().map(|fix| action(fix, stamp, false)));
                    }
                    out
                })
                .await;
            // Titles are put into the interface language here: its catalog belongs to this thread.
            let mut shown: Vec<lsp_types::CodeAction> = Vec::new();
            for mut action in actions {
                action.title = crate::code::analysis::langactions::title(&action.title);
                if !shown.iter().any(|s| s.title == action.title) {
                    shown.push(action);
                }
            }
            Ok(shown)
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
        let rename = action.data.as_ref().and_then(|d| serde_json::from_value(d.get(RENAME)?.clone()).ok());
        let Some((at, asked)): Option<(usize, String)> = rename else {
            crate::lang::py::pyintent::perform(state, action, window, cx);
            return Task::ready(Ok(()));
        };
        let view = self.view.clone();
        window.defer(cx, move |window, cx| {
            view.update(cx, |v, cx| {
                if stamp(&v.text(cx)).to_string() == asked {
                    v.state.update(cx, |s, cx| s.set_selected_range(at..at, cx));
                    crate::code::refactor::rename::start(v, window, cx);
                }
            })
            .ok();
        });
        Task::ready(Ok(()))
    }
}

/// The names of the inspections, which the tab counts its problems by.
pub fn producers() -> impl Iterator<Item = &'static str> {
    PYTHON_INSPECTIONS.iter().map(|i| i.producer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn every_inspection_is_in_the_settings() {
        for producer in producers() {
            let builtin = inspections::BUILTINS.iter().find(|b| b.producer == producer);
            assert_eq!(builtin.map(|b| b.id), Some(format!("builtin:{producer}").as_str()));
        }
    }
}
