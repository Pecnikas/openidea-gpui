//! Proofreading › Typo: misspelt words in comments, strings, names and prose, checked by the host once the text has
//! rested. Show Context Actions (Alt+Enter) offers the words that come closest and the dictionaries.

use crate::backend::BackendEvent;
use crate::code::analysis::CHECK_DELAY;
use crate::code::analysis::inspections::{is_on, is_shown, profile_of};
use crate::code::edits::{Carried, perform, stamp};
use crate::code::lsp::{Intel, offset_of};
use crate::edit::editor::DocView;
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, IdeResult, RequestId, Severity};
use ide_host::Host;
use ide_workspace::settings::SettingsScope;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

pub const PRODUCER: &str = "spelling";
/// Words offered in place of a misspelt one.
const SUGGESTIONS: usize = 5;
const SAVE: &str = "saveToDictionary";

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    request: Option<RequestId>,
    published: bool,
    /// What the last check found, for the text with this stamp.
    found: (u64, Vec<ide_spell::Typo>),
}

pub fn install(path: &Path, intel: &Entity<Intel>, state: &Entity<EditorState>, cx: &mut Context<DocView>) {
    // The typos go with the editor.
    crate::lang::py::pydantic::track(path.to_path_buf(), PRODUCER, intel.clone(), cx);
    let fixes = Fixes { view: cx.weak_entity() };
    state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(std::rc::Rc::new(fixes)));
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if view.read_only || view.provider().is_none() {
        return;
    }
    // The answer for an older text is of no use.
    if let Some(request) = view.spelling.request.take() {
        view.backend.host.cancel_request(request);
    }
    view.spelling.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(CHECK_DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            let of = stamp(&v.text(cx));
            if !is_on(&profile_of(&v.backend.effective()), PRODUCER) {
                return (of, None);
            }
            let (doc, request) = (v.doc, RequestId::next());
            v.spelling.request = Some(request);
            let task = v.backend.call(cx, move |host, w| async move {
                ide_host::ops::spell::spell_check(&host, &w, doc, Default::default(), request).await
            });
            (of, Some(task))
        });
        let Ok((of, task)) = asked else { return };
        let typos = match task {
            Some(task) => match task.await {
                Ok(typos) => typos,
                Err(_) => return,
            },
            None => Vec::new(),
        };
        this.update(cx, |v, cx| {
            v.spelling.request = None;
            if stamp(&v.text(cx)) != of || typos.is_empty() && !v.spelling.published {
                return;
            }
            let shown = is_shown(&profile_of(&v.backend.effective()), PRODUCER);
            let problems: Vec<Diagnostic> = typos.iter().filter(|_| shown).map(problem).collect();
            v.spelling.published = !problems.is_empty();
            v.spelling.found = (of, typos);
            let path = v.path.clone();
            v.intel.clone().update(cx, |i, cx| i.publish(path, PRODUCER, problems, cx));
        })
        .ok();
    }));
}

fn problem(typo: &ide_spell::Typo) -> Diagnostic {
    Diagnostic {
        range: typo.range,
        severity: Severity::Info,
        message: crate::app::locale::message("Typo: In word '{word}'", "word", &typo.word),
        source: Some(PRODUCER.into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    }
}

/// The profile or a dictionary changed.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    if matches!(event, BackendEvent::Ide(IdeEvent::SettingsChanged { .. })) {
        schedule(view, false, cx);
    }
}

/// Adds `word` to the project's dictionary, or to that of the application when no project is open.
async fn save(host: Arc<Host>, window: Arc<str>, word: String) -> IdeResult<()> {
    const PROJECT_WORDS: &str = "spelling.projectWords";
    let project = crate::backend::local_project(&host, &window).filter(|p| !p.light);
    let (scope, key, mut words) = match &project {
        // The dictionary of a project on another machine is there.
        None if host.remote_link().is_some() => {
            let words = crate::backend::project_setting(&host, &window, PROJECT_WORDS).await?;
            (SettingsScope::Project, PROJECT_WORDS, words)
        }
        Some(p) => (SettingsScope::Project, PROJECT_WORDS, p.settings.effective().spelling.project_words),
        None => (SettingsScope::Global, "spelling.ideWords", host.global_settings.effective().spelling.ide_words),
    };
    let word = word.to_lowercase();
    if words.contains(&word) {
        return Ok(());
    }
    words.push(word);
    words.sort();
    let value = serde_json::to_string(&words).map_err(|e| ide_core::IdeError::internal(e.to_string()))?;
    ide_host::ops::project::settings_set(&host, &window, scope, key.into(), value).map(drop)
}

struct Fixes {
    view: WeakEntity<DocView>,
}

/// The misspelt word at `range` of the text with the stamp `of`, and its bytes.
fn word_at(view: &DocView, of: u64, range: &Range<usize>, cx: &App) -> Option<(Range<usize>, String)> {
    let (checked, typos) = &view.spelling.found;
    if *checked != of || view.read_only {
        return None;
    }
    let text = view.state.read(cx).text();
    typos.iter().find_map(|typo| {
        let own = offset_of(text, typo.range.start)..offset_of(text, typo.range.end);
        (own.start <= range.end && range.start <= own.end).then(|| (own, typo.word.clone()))
    })
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        PRODUCER.into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let of = stamp(&state.read(cx).text().to_string());
        let view = self.view.clone();
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: it is read once that is over.
            let asked = cx.update(|cx| {
                let v = view.upgrade()?;
                let v = v.read(cx);
                let (bytes, word) = word_at(v, of, &range, cx)?;
                let asked = word.clone();
                let task = v.backend.call(cx, move |host, w| async move {
                    ide_host::ops::spell::spell_suggest(&host, &w, asked).await
                });
                Some((bytes, word, task))
            });
            let Some((bytes, word, task)) = asked else { return Ok(Vec::new()) };
            let suggested = task.await.unwrap_or_default();
            let mut actions: Vec<lsp_types::CodeAction> = suggested
                .into_iter()
                .take(SUGGESTIONS)
                .map(|new| {
                    let end = bytes.start + new.len();
                    let edits = vec![(bytes.start, bytes.end, new.clone())];
                    let carried = Carried { stamp: of, edits, select: (end, end), also: None };
                    lsp_types::CodeAction {
                        title: crate::app::locale::message("Typo: Change to '{word}'", "word", &new),
                        kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                        data: serde_json::to_value(carried).ok(),
                        ..Default::default()
                    }
                })
                .collect();
            actions.push(lsp_types::CodeAction {
                title: crate::app::locale::message("Typo: Save '{word}' to Dictionary", "word", &word),
                kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                data: Some(serde_json::json!({ SAVE: word })),
                ..Default::default()
            });
            Ok(actions)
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
        let word = action.data.as_ref().and_then(|d| d.get(SAVE)?.as_str().map(str::to_owned));
        let Some(word) = word else {
            perform(state, action, window, cx);
            return Task::ready(Ok(()));
        };
        let Some(backend) = self.view.read_with(cx, |v, _| v.backend.clone()).ok() else { return Task::ready(Ok(())) };
        let saved = backend.call(cx, move |host, w| save(host, w, word));
        cx.spawn(async move |_| {
            if let Err(e) = saved.await {
                tracing::warn!("saving a word to the dictionary: {}", e.message);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use gpui_kit::component::input::Rope;

    #[test]
    fn a_typo_is_shown_at_its_own_level() {
        let text = Rope::from("// a mispeled word");
        let range = ide_core::Range::new(crate::code::lsp::pos_at(&text, 5), crate::code::lsp::pos_at(&text, 13));
        let context = serde_json::from_value(serde_json::json!("comment")).unwrap();
        let shown = problem(&ide_spell::Typo { range, word: "mispeled".into(), context });
        assert!(crate::code::lsp::is_typo(&shown));
        assert_eq!(shown.message, "Typo: In word 'mispeled'");
    }
}
