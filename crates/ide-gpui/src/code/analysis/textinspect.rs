//! The inspections that need only the text of a file (`ide_language`'s `syntax/inspections`): checked again once the
//! text has rested, with their fixes in Show Context Actions (Alt+Enter).

use crate::backend::{Backend, BackendEvent};
use crate::code::analysis::inspections::{is_on, is_shown, producer_name, profile_of};
use crate::code::lsp::{Intel, pos_at};
use crate::edit::editor::DocView;
use crate::lang::py::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, LanguageId, Severity};
use ide_language::{Finding, Intention, IntentionStyle};
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

const DELAY: Duration = Duration::from_millis(300);
/// Not for files with a JSON schema, whose types are checked against that.
const WITHOUT_SCHEMA: &str = "yaml-incompatible-types";
/// Not for the sources of tests.
pub const KOTLIN_SECRET: &str = "kotlin-hardcoded-secret";

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    /// What the last check found, for the text with this stamp.
    found: (u64, Vec<Finding>),
    /// The producers something is published of.
    published: Vec<&'static str>,
}

fn applies(backend: &Backend, language: &str) -> bool {
    !backend.host.syntax().inspection_rules(&LanguageId::new(language)).is_empty()
}

pub fn install(
    backend: &Backend,
    language: &str,
    path: &Path,
    intel: &Entity<Intel>,
    state: &Entity<EditorState>,
    cx: &mut Context<DocView>,
) {
    if !applies(backend, language) {
        return;
    }
    for rule in backend.host.syntax().inspection_rules(&LanguageId::new(language)) {
        crate::lang::py::pydantic::track(path.to_path_buf(), rule.producer, intel.clone(), cx);
    }
    let fixes = Fixes { view: cx.weak_entity() };
    state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(std::rc::Rc::new(fixes)));
}

fn style_of(unit: String, settings: &ide_core::settings::Settings) -> IntentionStyle {
    let level = &settings.languages.php.language_level;
    IntentionStyle { unit, php_level: Some(level.clone()).filter(|l| !l.is_empty()), ..Default::default() }
}

fn translated(text: &str, values: &[(&'static str, String)]) -> String {
    if values.is_empty() {
        return crate::code::analysis::langactions::title(text);
    }
    let values: Vec<(&str, &str)> = values.iter().map(|(n, v)| (*n, v.as_str())).collect();
    crate::app::locale::messages(text, &values)
}

/// Whether a JSON schema covers the file. `None` while the server that knows is starting.
async fn has_schema(this: &WeakEntity<DocView>, cx: &mut AsyncApp) -> Option<bool> {
    let asked = this.update(cx, |v, cx| {
        let doc = v.doc;
        v.backend.call(cx, move |host, w| async move { ide_host::ops::yaml::schemas(&host, &w, doc, false).await })
    });
    match asked.ok()?.await {
        Ok(Some(schemas)) => Some(!schemas.is_empty()),
        _ => {
            let starting = this.read_with(cx, |v, cx| v.intel.read(cx).is_busy("yaml")).ok()?;
            (!starting).then_some(false)
        }
    }
}

/// Whether the Rust file at `rel` belongs to a target that serves nobody: integration tests, examples, benchmarks and
/// build scripts may block the threads of their runtime.
fn may_block(rel: &str) -> bool {
    let folder = |name: &str| rel.starts_with(&format!("{name}/")) || rel.contains(&format!("/{name}/"));
    rel.ends_with("build.rs") || rel.ends_with("tests.rs") || ["tests", "examples", "benches"].into_iter().any(folder)
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if view.read_only || view.provider().is_none() || !applies(&view.backend, &view.language) {
        return;
    }
    view.text_inspections.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            let text = v.text(cx);
            let of = stamp(&text);
            let (language, unit) = (LanguageId::new(&v.language), v.indent.unit());
            let may_block =
                v.language == "rust" && may_block(&crate::exec::targets::slashes(&v.rel_path().to_string_lossy()));
            let task = v.backend.call(cx, move |host, w| async move {
                let settings = crate::backend::effective_settings(&host, &w);
                let (profile, style) = (profile_of(&settings), style_of(unit, &settings));
                let wanted = |producer: &str| !(may_block && producer.starts_with("rust-blocking"));
                let syntax = host.syntax();
                Ok(syntax.inspections(&language, &text, &style, |r| wanted(r.producer) && is_on(&profile, r.producer)))
            });
            (of, task)
        });
        let Ok((of, task)) = asked else { return };
        let Ok(mut found) = task.await else { return };
        if found.iter().any(|f| f.producer == WITHOUT_SCHEMA) && has_schema(&this, cx).await != Some(false) {
            found.retain(|f| f.producer != WITHOUT_SCHEMA);
        }
        this.update(cx, |v, cx| {
            let state = v.state.read(cx);
            if stamp(&state.text().to_string()) != of {
                return;
            }
            let of_project = v.root.as_deref().and_then(|root| v.path.strip_prefix(root).ok()).unwrap_or(&v.path);
            if ide_language::is_test_source(of_project) {
                found.retain(|f| f.producer != KOTLIN_SECRET);
            }
            let profile = profile_of(&v.backend.effective());
            let text = state.text().clone();
            let mut by_producer: Vec<(&'static str, Vec<Diagnostic>)> =
                v.text_inspections.published.drain(..).map(|p| (p, Vec::new())).collect();
            for f in found.iter().filter(|f| is_shown(&profile, f.producer)) {
                let problem = Diagnostic {
                    range: ide_core::Range::new(pos_at(&text, f.range.start), pos_at(&text, f.range.end)),
                    severity: Severity::Warning,
                    message: translated(&f.message, &f.values),
                    source: producer_name(f.producer).map(Into::into),
                    code: None,
                    unnecessary: false,
                    deprecated: false,
                    server: None,
                };
                match by_producer.iter_mut().find(|(p, _)| *p == f.producer) {
                    Some((_, problems)) => problems.push(problem),
                    None => by_producer.push((f.producer, vec![problem])),
                }
            }
            v.text_inspections.published = by_producer.iter().filter(|(_, p)| !p.is_empty()).map(|(p, _)| *p).collect();
            v.text_inspections.found = (of, found);
            let path = v.path.clone();
            v.intel.clone().update(cx, |i, cx| {
                for (producer, problems) in by_producer {
                    i.publish(path.clone(), producer, problems, cx);
                }
            });
        })
        .ok();
    }));
}

/// The inspection profile changed, or the YAML server came up and knows the file's schema now.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    let stale = match event {
        BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) => true,
        BackendEvent::Ide(IdeEvent::LanguageServer { .. }) => view.language == "yaml",
        _ => false,
    };
    if stale {
        schedule(view, false, cx);
    }
}

struct Fixes {
    view: WeakEntity<DocView>,
}

fn action(fix: Intention, quick: bool, stamp: u64) -> lsp_types::CodeAction {
    let title = translated(&fix.title, &fix.values);
    let edits = fix.edits.into_iter().map(|(r, t)| (r.start, r.end, t)).collect();
    let carried = Carried { stamp, edits, select: (fix.select.start, fix.select.end), also: None };
    let kind = if quick { lsp_types::CodeActionKind::QUICKFIX } else { lsp_types::CodeActionKind::REFACTOR_REWRITE };
    lsp_types::CodeAction {
        title,
        kind: Some(kind),
        is_preferred: quick.then_some(true),
        data: serde_json::to_value(carried).ok(),
        ..Default::default()
    }
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "text-inspections".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().to_string();
        let view = self.view.clone();
        cx.spawn(async move |cx| {
            let of = stamp(&text);
            // Show Quick Fixes asks from inside the view's own update: it is read once that is over.
            let asked = cx.update(|cx| {
                let v = view.upgrade()?.read(cx);
                let limited = v.provider().is_some_and(|p| p.limited.get().is_some());
                if v.read_only || limited {
                    return None;
                }
                let known = if v.text_inspections.found.0 == of { v.text_inspections.found.1.clone() } else { vec![] };
                Some((v.backend.clone(), LanguageId::new(&v.language), v.indent.unit(), known))
            });
            let Some((backend, language, unit, mut found)) = asked else { return Ok(Vec::new()) };
            let task = cx.update(|cx| {
                backend.call(cx, move |host, w| async move {
                    let settings = crate::backend::effective_settings(&host, &w);
                    let (profile, style) = (profile_of(&settings), style_of(unit, &settings));
                    let syntax = host.syntax();
                    found.retain(|f| is_on(&profile, f.producer));
                    // Those with an action at the caret have it while their inspection is off, too.
                    let rules = syntax.inspection_rules(&language);
                    let at_caret = |producer: &str| rules.iter().any(|r| r.at_caret && r.producer == producer);
                    found.retain(|f| !at_caret(f.producer));
                    found.extend(syntax.inspections(&language, &text, &style, |r| r.at_caret));
                    let mut found = ide_language::findings_at(found, &range);
                    // Some fixes are context actions of the language already.
                    if range.is_empty() && !found.is_empty() {
                        let listed = syntax.intentions(&language, &text, range, &style);
                        for f in &mut found {
                            f.fixes.retain(|fix| listed.iter().all(|i| i.title != fix.title));
                        }
                    }
                    let fixes = found.into_iter().flat_map(|f| {
                        let quick = is_on(&profile, f.producer) && is_shown(&profile, f.producer);
                        f.fixes.into_iter().map(move |fix| (fix, quick))
                    });
                    Ok(fixes.collect::<Vec<_>>())
                })
            });
            let fixes = task.await.unwrap_or_default();
            Ok(cx.update(|_| fixes.into_iter().map(|(fix, quick)| action(fix, quick, of)).collect()))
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

    #[test]
    fn rust_tests_and_examples_may_block() {
        for rel in
            ["tests/api.rs", "crates/a/tests/it/main.rs", "examples/a.rs", "src/ops/tests.rs", "src/p2p_tests.rs"]
        {
            assert!(may_block(rel), "{rel}");
        }
        for rel in ["src/main.rs", "src/latest.rs", "crates/attests/src/lib.rs"] {
            assert!(!may_block(rel), "{rel}");
        }
    }
}
