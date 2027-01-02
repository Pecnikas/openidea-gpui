//! Loading the GraphQL schema behind an address of a `.graphqlrc` or another configuration: a lens above the address
//! and an entry of Show Context Actions (Alt+Enter) on its line. Nothing is loaded without one of them.

use crate::backend::Backend;
use crate::code::lsp::{Provider, pos_at};
use crate::edit::editor::DocView;
use crate::edit::paint::lens::{self, ServerLens};
use crate::ui::prompt::Level;
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::Pos;
use ide_host::formats::RemoteSchema;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

/// The commands of the lens: to load the schema, and while that goes on.
pub const LOAD: &str = "openidea.graphql.loadSchema";
pub const LOADING: &str = "openidea.graphql.loadingSchema";

pub fn applies(path: &Path) -> bool {
    ide_host::formats::is_graphql_config(path)
}

fn title(loaded: bool) -> SharedString {
    crate::app::locale::text(if loaded { "Update GraphQL schema" } else { "Load GraphQL schema" })
}

/// Call it on the UI thread, which knows the interface language.
pub fn lenses(found: Vec<RemoteSchema>) -> impl Iterator<Item = ServerLens> {
    found.into_iter().map(|remote| ServerLens {
        at: remote.range.start,
        title: title(remote.loaded).to_string(),
        command: LOAD.into(),
        arguments: Vec::new(),
    })
}

/// Loads the schema from the address at `at`.
pub fn load(view: &mut DocView, at: Pos, cx: &mut Context<DocView>) {
    let loading = ServerLens {
        at,
        title: crate::app::locale::text("Loading GraphQL schema…").to_string(),
        command: LOADING.into(),
        arguments: Vec::new(),
    };
    for shown in view.lens.rows.borrow_mut().iter_mut().flat_map(|row| &mut row.server) {
        if shown.command == LOAD && shown.at == at {
            *shown = loading.clone();
        }
    }
    cx.notify();
    let doc = view.doc;
    let task = view.backend.call_trusted(cx, move |host, w| async move {
        ide_host::ops::graphql::graphql_load_schema(&host, &w, doc, at).await
    });
    cx.spawn(async move |this, cx| {
        let loaded = task.await;
        this.update(cx, |view, cx| {
            match loaded {
                Ok(()) => view.say(Level::Info, crate::app::locale::text("GraphQL schema loaded").to_string(), cx),
                // The app is closing.
                Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                Err(e) => {
                    let text =
                        crate::app::locale::message("Cannot load the GraphQL schema: {error}", "error", &e.message);
                    view.say(Level::Error, text, cx);
                }
            }
            lens::recount(view, cx);
            lens::later(view, Duration::ZERO, cx);
        })
        .ok();
    })
    .detach();
}

pub struct Load {
    pub backend: Backend,
    pub provider: Rc<Provider>,
    pub view: WeakEntity<DocView>,
}

impl CodeActionProvider for Load {
    fn id(&self) -> SharedString {
        "graphql-load-schema".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        // The menus of Generate and Refactor ask, too.
        if self.provider.limited.get().is_some() || !range.is_empty() {
            return Task::ready(Ok(Vec::new()));
        }
        let caret = pos_at(state.read(cx).text(), range.start);
        let (view, backend) = (self.view.clone(), self.backend.clone());
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update.
            let Some(doc) = cx.update(|cx| view.upgrade().map(|v| v.read(cx).doc)) else { return Ok(Vec::new()) };
            let found = cx.update(|cx| {
                backend.call_trusted(cx, move |host, w| async move {
                    ide_host::ops::graphql::graphql_remote_schemas(&host, &w, doc).await
                })
            });
            let found = found.await.unwrap_or_default();
            let on_line = |r: &&RemoteSchema| (r.range.start.line..=r.range.end.line).contains(&caret.line);
            let inside = found.iter().find(|r| r.range.start <= caret && caret <= r.range.end);
            let Some(remote) = inside.or_else(|| found.iter().find(on_line)) else { return Ok(Vec::new()) };
            let action = |_: &mut App| lsp_types::CodeAction {
                title: title(remote.loaded).to_string(),
                data: serde_json::to_value(remote.range.start).ok(),
                ..Default::default()
            };
            Ok(vec![cx.update(action)])
        })
    }

    fn perform_code_action(
        &self,
        _: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if let Some(at) = action.data.and_then(|data| serde_json::from_value::<Pos>(data).ok()) {
            let view = self.view.clone();
            // The editor calls this inside its own update.
            cx.defer(move |cx| {
                view.update(cx, |view, cx| load(view, at, cx)).ok();
            });
        }
        Task::ready(Ok(()))
    }
}
