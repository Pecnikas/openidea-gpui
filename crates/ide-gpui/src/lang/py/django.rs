//! Django and Jinja2 templates: completion and Go to Declaration of what they refer to in the project, the inspections of their
//! tags and references, and the quick fixes of those. `ide_language`'s `django` and `jinja` read the
//! templates.

use crate::backend::BackendEvent;
use crate::code::analysis::inspections;
use crate::edit::actions::line_start;
use crate::edit::editor::DocView;
use crate::lang::py::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState, Rope, RopeExt as _};
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, IdeResult, IpcPath, Location, Pos, Severity};
use ide_host::Host;
use ide_host::ops::django as ops;
use ide_language::django::{
    Completion, Named, OptionKind, Place, empty_block, endpoint_at, load_edit, meta_options, setting_at,
    structure_problems, wrap_for_translation,
};
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

/// How long the text rests before it is checked, and the length from which it is not.
const DELAY: Duration = Duration::from_millis(300);
const MAX_LENGTH: usize = 200_000;
/// What the Create template action carries: the file.
const CREATE: &str = "createTemplate";

pub const PRODUCERS: [&str; 14] = [
    "django-close-tag",
    "django-broken-line-comment",
    "django-duplicated-block-names",
    "django-end-block-names",
    "django-extends-tag-position",
    "django-comparison-whitespace",
    "django-missing-template",
    "django-unresolved-url",
    "django-url-arguments",
    "django-unresolved-static-reference",
    "django-unresolved-partial",
    "django-unloaded-tag",
    "django-unloaded-filter",
    "jinja-missing-template",
];

pub fn applies(language: &str) -> bool {
    language == "django-html" || is_jinja(language)
}

fn is_jinja(language: &str) -> bool {
    matches!(language, "jinja" | "jinja-html")
}

/// The options at byte `at` and where what they replace starts; `None` where Django has none.
pub async fn complete(
    host: &Host,
    window: &str,
    path: PathBuf,
    text: String,
    at: usize,
    language: &str,
) -> Option<(usize, Vec<Completion>)> {
    let found = ops::django_complete(host, window, path.into(), text, at as u32, is_jinja(language)).await.ok()??;
    Some((found.from as usize, found.options))
}

/// Where the name at byte `at` of a template, or the setting or Flask endpoint there in a Python file, is declared,
/// and its bytes; for the path of an HTTP client's call in a Python file, the route that answers it.
pub async fn definition(
    host: &Host,
    window: &str,
    path: PathBuf,
    text: String,
    at: usize,
    language: &str,
) -> Option<(Vec<Location>, Range<usize>)> {
    if !applies(language) {
        if let Some(word) = endpoint_at(&text, at) {
            let all = ops::flask_endpoints(host, window).await.ok()?;
            let found = all.into_iter().filter(|e| e.name == text[word.clone()]);
            let found: Vec<Location> = found.map(|e| location(e.place)).collect();
            return (!found.is_empty()).then_some((found, word));
        }
        let Some(word) = setting_at(&text, at) else {
            let call = ide_host::ops::routes::routes_python_call(host, window, text, at as u32).await.ok()??;
            let found = call.endpoints.into_iter().map(|e| {
                let start = Pos { line: e.line, col: e.col };
                Location { path: e.path, range: ide_core::Range { start, end: start }, uri: None }
            });
            return Some((found.collect(), call.from as usize..call.to as usize));
        };
        return setting(host, window, &text[word.clone()]).await.map(|found| (found, word));
    }
    let found =
        ops::django_declaration(host, window, path.into(), text, at as u32, is_jinja(language)).await.ok()??;
    Some((found.targets.into_iter().map(location).collect(), found.from as usize..found.to as usize))
}

fn location(place: Place) -> Location {
    let at = Pos { line: place.line, col: place.col };
    Location { path: place.path, range: ide_core::Range { start: at, end: at }, uri: None }
}

/// The assignments of the settings constant `name`; `None` leaves it to the language server.
async fn setting(host: &Host, window: &str, name: &str) -> Option<Vec<Location>> {
    let all = ops::django_settings(host, window).await.ok()?;
    let found: Vec<Location> = all.into_iter().filter(|s| s.name == name).map(|s| location(s.place)).collect();
    (!found.is_empty()).then_some(found)
}

/// Whether the name at `offset` of a Python file is one of Django's `settings`, a Flask endpoint or the path of an HTTP
/// client's call.
pub fn on_name(text: &Rope, offset: usize) -> bool {
    let line = text.slice_line(text.offset_to_point(offset).row).to_string();
    (line.contains('.') || line.contains(['"', '\''])) && {
        let whole = text.to_string();
        endpoint_at(&whole, offset).is_some()
            || setting_at(&whole, offset).is_some()
            || ide_host::ops::routes::is_python_call(&whole, offset)
    }
}

/// Where the Flask endpoint starts that `offset` is in.
pub fn endpoint_start(text: &str, offset: usize) -> Option<usize> {
    endpoint_at(text, offset).map(|name| name.start)
}

/// Whether the name being typed after `before` may be one of [`python_names`]: after a dot, or alone on an indented line.
pub fn maybe_name(before: &str) -> bool {
    let rest = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
    let line = rest.rsplit('\n').next().unwrap_or(rest);
    rest.ends_with(['.', '"', '\'', '-']) || !line.is_empty() && line.trim().is_empty()
}

/// The first of each name, and its file.
fn named(host: &Host, window: &str, all: IdeResult<Vec<Named>>) -> Vec<(String, String)> {
    let root = host.project(window).ok().map(|p| p.root.clone());
    let mut out: Vec<(String, String)> = Vec::new();
    for one in all.unwrap_or_default() {
        if out.iter().all(|(name, _)| *name != one.name) {
            out.push((one.name, crate::lang::py::python::fixture_where(&one.place.path.0, root.as_deref())));
        }
    }
    out
}

/// Whether the name being typed at the end of `before` is a pytest marker's: `@pytest.mark.sl`.
fn after_mark(before: &str) -> bool {
    let before = before.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_');
    before.ends_with("pytest.mark.")
}

/// The pytest markers the project registers after `pytest.mark.`, the constants of the project's settings after
/// `settings.`, the options of a model's `Meta` or the Flask endpoints in
/// `url_for("…")`: each name and where it is from, or its type.
pub async fn python_names(host: &Host, window: &str, path: PathBuf, text: String, at: usize) -> Vec<(String, String)> {
    if after_mark(&text[..at]) {
        let markers = ide_host::ops::nav::nav_pytest_markers(host, window).await.unwrap_or_default();
        return markers.into_iter().map(|m| (m.name, m.description)).collect();
    }
    if endpoint_at(&text, at).is_some() {
        return named(host, window, ops::flask_endpoints(host, window).await);
    }
    let (file, whole) = (path, text);
    let found = tokio::task::spawn_blocking(move || {
        (setting_at(&whole, at).is_some(), meta_options(&whole, &file, at).map(|(_, options)| options))
    });
    match found.await {
        Ok((_, Some(options))) => options.into_iter().map(|(name, of)| (name.into(), of.into())).collect(),
        Ok((true, _)) => named(host, window, ops::django_settings(host, window).await),
        _ => Vec::new(),
    }
}

pub fn kind(kind: OptionKind) -> ide_lsp::types::CompletionKind {
    use ide_lsp::types::CompletionKind as K;
    match kind {
        OptionKind::File => K::File,
        OptionKind::Folder => K::Folder,
        OptionKind::Tag => K::Keyword,
        OptionKind::Filter => K::Function,
        OptionKind::Variable => K::Variable,
        OptionKind::Name | OptionKind::Property | OptionKind::Block => K::Property,
    }
}

/// Enter between a block's tags: a line of its own for the caret, one step in, and the end tag below it.
pub fn enter(text: &str, caret: usize, unit: &str) -> Option<ide_language::Change> {
    let open = empty_block(text, caret)?;
    let line = &text[line_start(text, open)..];
    let indent = &line[..line.find(|c| c != ' ' && c != '\t').unwrap_or(line.len())];
    let inner = format!("\n{indent}{unit}");
    let after = caret + inner.len();
    Some(ide_language::Change { edits: vec![(caret..caret, format!("{inner}\n{indent}"))], caret: after })
}

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    published: BTreeSet<String>,
}

/// The text of `view`, and the check of it.
fn problems(view: &DocView, cx: &App) -> (String, Task<Vec<ops::DjangoProblem>>) {
    let text = view.text(cx);
    let profile = inspections::profile_of(&view.backend.effective());
    let jinja = is_jinja(&view.language);
    let of_language = PRODUCERS.into_iter().filter(|p| p.starts_with("jinja") == jinja);
    let on: Vec<String> = of_language.filter(|p| inspections::is_on(&profile, p)).map(str::to_owned).collect();
    if text.len() > MAX_LENGTH || on.is_empty() {
        return (text, Task::ready(Vec::new()));
    }
    let (path, whole, wanted) = (IpcPath::from(view.path.clone()), text.clone(), on.clone());
    // An untrusted project is not read: only the template itself is checked.
    let references = view.backend.call_trusted(cx, move |host, w| async move {
        ops::django_problems(&host, &w, path, whole, wanted, jinja).await
    });
    let own = text.clone();
    let task = cx.background_spawn(async move {
        let structure = if jinja { Vec::new() } else { structure_problems(&own) };
        let mut out: Vec<ops::DjangoProblem> = structure
            .into_iter()
            .filter(|p| on.iter().any(|o| o == p.producer))
            .map(|p| ops::DjangoProblem {
                producer: p.producer.into(),
                from: p.bytes.start as u32,
                to: p.bytes.end as u32,
                message: p.message,
                libraries: Vec::new(),
                create: None,
            })
            .collect();
        out.extend(references.await.unwrap_or_default());
        out
    });
    (text, task)
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if !applies(&view.language) || view.read_only {
        return;
    }
    view.django.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let Ok((of, task)) = this.update(cx, |v, cx| problems(v, cx)) else { return };
        let found = task.await;
        this.update(cx, |v, cx| {
            if v.text(cx) != of {
                return;
            }
            let before = std::mem::take(&mut v.django.published);
            v.django.published = found.iter().map(|p| p.producer.clone()).collect();
            for producer in before.union(&v.django.published).cloned().collect::<Vec<_>>() {
                let of = found.iter().filter(|p| p.producer == producer).map(|p| diagnostic(p, &of)).collect();
                let path = v.path.clone();
                v.intel.clone().update(cx, |i, cx| i.publish(path, &producer, of, cx));
            }
        })
        .ok();
    }));
}

fn diagnostic(problem: &ops::DjangoProblem, text: &str) -> Diagnostic {
    let at = |byte: u32| {
        let (line, col) = ide_language::django::line_col(text, byte as usize);
        Pos { line, col }
    };
    Diagnostic {
        range: ide_core::Range { start: at(problem.from), end: at(problem.to) },
        severity: Severity::Warning,
        message: crate::code::analysis::langactions::title(&problem.message),
        source: Some(if problem.producer.starts_with("jinja") { "Jinja2" } else { "Django" }.into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    }
}

/// Files came or went, or other inspections are on.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    if matches!(event, BackendEvent::Ide(IdeEvent::SettingsChanged { .. } | IdeEvent::FsChanged { .. })) {
        schedule(view, false, cx);
    }
}

pub struct Fixes {
    view: WeakEntity<DocView>,
}

impl Fixes {
    pub fn install(view: WeakEntity<DocView>, language: &str, state: &mut EditorState) {
        if applies(language) {
            state.lsp_mut().code_action_providers.push(Rc::new(Fixes { view }));
        }
    }
}

fn fix(title: String, data: serde_json::Value) -> lsp_types::CodeAction {
    lsp_types::CodeAction {
        title: crate::code::analysis::langactions::title(&title),
        kind: Some(lsp_types::CodeActionKind::QUICKFIX),
        data: Some(data),
        ..Default::default()
    }
}

async fn create(host: &Host, window: &str, path: PathBuf) -> IdeResult<PathBuf> {
    let missing = path.parent().filter(|dir| !dir.is_dir()).map(Path::to_path_buf);
    if let Some(dir) = missing {
        ide_host::ops::fs::fs_create_dir(dir).await?;
    }
    ide_host::ops::fs::fs_create_file(host, window, path.clone())?;
    Ok(path)
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "django-inspections".into()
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
                (!v.read_only).then(|| problems(v, cx))
            });
            let Some((text, task)) = asked else { return Ok(Vec::new()) };
            let found = task.await;
            let mut out = Vec::new();
            let django = cx.update(|cx| view.upgrade().is_some_and(|v| !is_jinja(&v.read(cx).language)));
            if django
                && !range.is_empty()
                && let Some(edits) = wrap_for_translation(&text, range.clone())
            {
                let select = ide_language::moved(range.end, &edits);
                let edits = edits.into_iter().map(|(r, t)| (r.start, r.end, t)).collect();
                let carried = Carried { stamp: stamp(&text), edits, select: (select, select), also: None };
                let data = serde_json::to_value(carried).unwrap_or_default();
                let kind = Some(lsp_types::CodeActionKind::REFACTOR_REWRITE);
                out.push(lsp_types::CodeAction { kind, ..fix("Wrap with 'trans' tag".into(), data) });
            }
            for p in found.into_iter().filter(|p| range.start <= p.to as usize && p.from as usize <= range.end) {
                if let Some(path) = p.create {
                    let name = text[p.from as usize..p.to as usize].split('#').next().unwrap_or_default();
                    out.push(fix(format!("Create template '{name}'"), serde_json::json!({ CREATE: path })));
                }
                for library in &p.libraries {
                    let (at, load) = load_edit(&text, library);
                    let select = range.start + if at <= range.start { load.len() } else { 0 };
                    let edits = vec![(at, at, load)];
                    let carried = Carried { stamp: stamp(&text), edits, select: (select, select), also: None };
                    let data = serde_json::to_value(carried).unwrap_or_default();
                    out.push(fix(format!("Load from '{library}'"), data));
                }
            }
            Ok(out)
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
        let path = action.data.as_ref().and_then(|d| serde_json::from_value::<PathBuf>(d.get(CREATE)?.clone()).ok());
        let Some(path) = path else {
            crate::lang::py::pyintent::perform(state, action, window, cx);
            return Task::ready(Ok(()));
        };
        let view = self.view.clone();
        window.defer(cx, move |_, cx| {
            view.update(cx, |v, cx| {
                let created = v.backend.call_trusted(cx, move |host, w| async move { create(&host, &w, path).await });
                cx.spawn(async move |this, cx| {
                    let created = created.await;
                    this.update(cx, |v, cx| match created {
                        Ok(path) => v.intel.clone().update(cx, |i, cx| i.open(path, None, cx)),
                        Err(e) => v.say(crate::ui::prompt::Level::Error, e.message, cx),
                    })
                    .ok();
                })
                .detach();
            })
            .ok();
        });
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn every_inspection_is_in_the_settings() {
        for producer in PRODUCERS {
            let builtin = inspections::BUILTINS.iter().find(|b| b.producer == producer);
            assert_eq!(builtin.map(|b| b.id), Some(format!("builtin:{producer}").as_str()));
        }
    }
}
