//! Axum routes that compile and panic when the program starts (`ide_host::ops::routes`): marked while typing, without
//! the language server. The path that is meant is offered in Show Context Actions.

use crate::app::backend::BackendEvent;
use crate::app::locale::{messages, text as tr};
use crate::edit::editor::DocView;
use crate::lang::py::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, Severity};
use ide_host::ops::routes::{self, RouteMistake, RouteProblem};
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

/// The other files are read again after an edit, so it waits longer than the checks of the text alone.
const DELAY: Duration = Duration::from_millis(500);
/// The producer of the problems, as the inspection profile names it.
pub const PRODUCER: &str = "axum-routes";

#[derive(Default)]
pub struct Check {
    task: Option<Task<()>>,
    /// What replaces the path at each place, for the text with this stamp.
    fixes: (u64, Vec<(Range<usize>, String)>),
    marked: bool,
}

/// Whether the file may register routes: most Rust files are not worth a look at the others.
fn applies(view: &DocView, text: &str) -> bool {
    let library = view.path.to_str().is_some_and(ide_core::is_virtual_uri);
    let registers = [".route(", ".nest(", ".nest_service(", ".route_service(", ".api_route(", ".merge("];
    view.language == "rust" && !view.read_only && !library && registers.iter().any(|r| text.contains(r))
}

fn message(mistake: &RouteMistake, root: Option<&Path>) -> String {
    match mistake {
        RouteMistake::NoSlash => tr("Axum panics at startup: a path must start with '/'").to_string(),
        RouteMistake::OldCapture => {
            tr("Axum 0.8 panics at startup: parameters are written '{name}' and '{*rest}'").to_string()
        }
        RouteMistake::NestAtRoot => tr("Axum 0.8 panics at startup: use 'merge' to nest at the root").to_string(),
        RouteMistake::Captures { path, handler } => messages(
            "Axum fails every request: the path has {path} parameters, and the handler's 'Path' takes {handler}",
            &[("path", &path.to_string()), ("handler", &handler.to_string())],
        ),
        RouteMistake::Overlap { route, path, line } => {
            let path = root.and_then(|root| path.0.strip_prefix(root).ok()).unwrap_or(&path.0);
            let place = format!("{}:{}", path.to_string_lossy().replace('\\', "/"), line + 1);
            messages(
                "Axum panics at startup: conflicts with {route} at {place}",
                &[("route", route), ("place", &place)],
            )
        }
    }
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if view.language != "rust" {
        return;
    }
    view.axumroutes.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            let text = v.text(cx);
            let (of, path) = (stamp(&text), v.path.clone());
            let found = applies(v, &text).then(|| {
                v.backend.call_trusted(cx, move |host, w| async move {
                    routes::routes_problems(&host, &w, path.into(), text).await
                })
            });
            (of, found)
        });
        let Ok((of, asked)) = asked else { return };
        let found = match asked {
            Some(asked) => asked.await.unwrap_or_default(),
            None => Vec::new(),
        };
        this.update(cx, |v, cx| {
            if stamp(&v.text(cx)) == of && (v.axumroutes.marked || !found.is_empty()) {
                publish(v, of, found, cx);
            }
        })
        .ok();
    }));
}

fn publish(view: &mut DocView, of: u64, found: Vec<RouteProblem>, cx: &mut Context<DocView>) {
    let root = view.backend.host.project_root(&view.backend.window).ok();
    let text = view.state.read(cx).text().clone();
    view.axumroutes.marked = !found.is_empty();
    let at = |pos| crate::code::lsp::offset_of(&text, pos);
    // The quotes stay.
    let inside = |p: &RouteProblem| at(p.range.start) + 1..at(p.range.end).saturating_sub(1);
    let fixes = found.iter().filter_map(|p| Some((inside(p), p.fix.clone()?))).collect();
    view.axumroutes.fixes = (of, fixes);
    let problem = |p: &RouteProblem| Diagnostic {
        range: p.range,
        severity: Severity::Error,
        message: message(&p.mistake, root.as_deref()),
        source: Some("Axum".into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let problems = found.iter().map(problem).collect();
    let path = view.path.clone();
    view.intel.clone().update(cx, |i, cx| i.publish(path, PRODUCER, problems, cx));
}

/// Another file of the project changed, which can have the route this one's conflicts with, or the project became
/// trusted.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    let stale = match event {
        BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
            let rust = |p: &Path| p.extension().is_some_and(|e| e == "rs" || e == "toml");
            [created, modified, removed].into_iter().flatten().any(|p| rust(p))
        }
        BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) => true,
        _ => false,
    };
    if stale {
        schedule(view, false, cx);
    }
}

pub struct Fix {
    pub view: WeakEntity<DocView>,
}

impl CodeActionProvider for Fix {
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
        let text = state.read(cx).text().to_string();
        let view = self.view.clone();
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: it is read once that is over.
            let found = cx.update(|cx| {
                let v = view.upgrade()?.read(cx);
                let on = crate::code::analysis::inspections::is_on(
                    &crate::code::analysis::inspections::profile_of(&v.backend.effective()),
                    PRODUCER,
                );
                (on && v.axumroutes.fixes.0 == stamp(&text)).then(|| v.axumroutes.fixes.1.clone())
            });
            let here = found.unwrap_or_default().into_iter();
            let here = here.filter(|(at, _)| at.start <= range.end + 1 && range.start <= at.end + 1);
            let actions = here.map(|(at, insert)| {
                let caret = at.start + insert.len();
                let title = crate::app::locale::message("Replace with '{new}'", "new", &insert);
                let edits = vec![(at.start, at.end, insert)];
                let carried = Carried { stamp: stamp(&text), edits, select: (caret, caret), also: None };
                lsp_types::CodeAction {
                    title,
                    kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                    is_preferred: Some(true),
                    data: serde_json::to_value(carried).ok(),
                    ..Default::default()
                }
            });
            Ok(actions.collect())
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
