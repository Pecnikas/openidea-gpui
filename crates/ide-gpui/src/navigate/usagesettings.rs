//! Find Usages Settings… (Ctrl+Alt+Shift+F7): the options of a search for usages, which Find then runs. Cancel and
//! Escape neither save nor search.

use crate::app::backend::Backend;
use crate::edit::editor::DocView;
use crate::navigate::search::{USAGE_SCOPES, UsageScope};
use crate::shell::workspace::Workspace;
use crate::ui::dialog;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::*;
use ide_core::{IdeResult, Location, Pos, RequestId};
use ide_host::Host;
use ide_host::ops::search::SearchEvent;
use ide_lsp::types::References;
use ide_search::{SearchContext, SearchQuery, SearchScope};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

actions!(find, [FindUsagesSettings]);

/// The last answers, kept between sessions in the UI state file under `find-usages`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Options {
    /// The usages of another symbol leave those listed in a tab of their own.
    pub new_tab: bool,
    /// Whole-word matches in comments, strings and files of other languages are usages too.
    pub text_occurrences: bool,
    /// Goes to the only usage instead of listing it.
    pub skip_single: bool,
    pub scope: UsageScope,
}

impl Default for Options {
    fn default() -> Self {
        Self { new_tab: true, text_occurrences: false, skip_single: false, scope: UsageScope::All }
    }
}

pub fn options(backend: &Backend) -> Options {
    crate::app::session::ui_load(&backend.dirs.data, "find-usages").unwrap_or_default()
}

fn store(backend: &Backend, options: &Options) {
    crate::app::session::ui_store(&backend.dirs.data, "find-usages", options);
}

/// The places of `word` in the project's files, as a whole word.
async fn places(
    host: &Host,
    window: &str,
    id: RequestId,
    word: &str,
    context: SearchContext,
) -> IdeResult<Vec<Location>> {
    let query = SearchQuery {
        pattern: word.to_owned(),
        is_regex: false,
        case_sensitive: true,
        whole_word: true,
        include: Vec::new(),
        exclude: Vec::new(),
        scope: SearchScope::Project,
        max_matches: 0,
        context,
        include_excluded: false,
        skip_large_files: true,
    };
    let found: Arc<Mutex<Vec<Location>>> = Arc::default();
    let into = found.clone();
    let sink = ide_host::ops::Channel::new(move |event| {
        let SearchEvent::File { file } = event else { return };
        let mut found = into.lock().unwrap_or_else(|e| e.into_inner());
        for m in &file.matches {
            let at = |col: u32| Pos::new(m.line, m.text_offset + col);
            let place = |r: &(u32, u32)| Location {
                path: file.path.clone(),
                range: ide_core::Range::new(at(r.0), at(r.1)),
                uri: None,
            };
            found.extend(m.ranges.iter().map(place));
        }
    });
    ide_host::ops::search::search_start(host, window, id, query, sink).await?;
    Ok(std::mem::take(&mut *found.lock().unwrap_or_else(|e| e.into_inner())))
}

/// Adds the places of `word` that are not code the server answers for: in comments, in strings and in files of other
/// languages than those of `found` and of the file at `asked`.
pub async fn with_text(
    host: &Host,
    window: &str,
    id: RequestId,
    asked: &Path,
    word: &str,
    mut found: References,
) -> IdeResult<References> {
    let extension = |p: &Path| p.extension().map(|e| e.to_ascii_lowercase());
    let key = |l: &Location| (l.path.to_path_buf(), l.range.start);
    let all = places(host, window, id, word, SearchContext::Any).await?;
    let code = places(host, window, id, word, SearchContext::ExceptCommentsAndStringLiterals).await?;
    let code: HashSet<_> = code.iter().map(key).collect();
    let searched: HashSet<_> = found.locations.iter().map(|l| extension(&l.path)).chain([extension(asked)]).collect();
    let mut seen: HashSet<_> = found.locations.iter().map(key).collect();
    let outside = |l: &Location| !searched.contains(&extension(&l.path)) || !code.contains(&key(l));
    found.locations.extend(all.into_iter().filter(outside).filter(|l| seen.insert(key(l))));
    Ok(found)
}

impl DocView {
    pub(crate) fn usages_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        window.defer(cx, move |window, cx| {
            let Some(ws) = Workspace::of_window(window, cx) else { return };
            let backend = view.read(cx).backend.clone();
            // The scope chosen in the window's header since then counts.
            let scope = ws.read(cx).search_panel().read(cx).usage_scope();
            let options = Options { scope, ..options(&backend) };
            let dialog = cx.new(|cx| UsagesDialog { options, focus: cx.focus_handle() });
            ws.update(cx, |ws, cx| {
                cx.subscribe_in(&dialog, window, move |ws, dialog, event: &DialogEvent, window, cx| {
                    ws.close_dialog(window, cx);
                    if *event == DialogEvent::Find {
                        let options = dialog.read(cx).options;
                        store(&backend, &options);
                        ws.search_panel().update(cx, |p, cx| p.set_usage_scope(options.scope, cx));
                        view.update(cx, |v, cx| v.find_references(window, cx));
                    }
                })
                .detach();
                let focus = dialog.read(cx).focus.clone();
                ws.show_dialog(dialog.into(), Some(focus), window, cx);
            });
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DialogEvent {
    Find,
    Close,
}

impl EventEmitter<DialogEvent> for UsagesDialog {}

struct UsagesDialog {
    options: Options,
    focus: FocusHandle,
}

impl UsagesDialog {
    /// Enter finds, Up and Down go through the scopes.
    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = USAGE_SCOPES.iter().position(|(s, _)| *s == self.options.scope).unwrap_or_default();
        let next = match e.keystroke.key.as_str() {
            "down" => at + 1,
            "up" => at.wrapping_sub(1),
            // On a button Enter presses the button.
            "enter" if self.focus.is_focused(window) => {
                cx.stop_propagation();
                return cx.emit(DialogEvent::Find);
            }
            _ => return,
        };
        cx.stop_propagation();
        if let Some((scope, _)) = USAGE_SCOPES.get(next) {
            self.options.scope = *scope;
            cx.notify();
        }
    }
}

impl Render for UsagesDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = |s: &str| crate::app::locale::text(s);
        let check = |id: &'static str, label: &str, on: bool, set: fn(&mut Options, bool)| {
            let toggle = cx.listener(move |this: &mut Self, on: &bool, _, cx| {
                set(&mut this.options, *on);
                cx.notify();
            });
            let check = Checkbox::new(id).label(text(label)).checked(on).on_click(toggle);
            div().debug_selector(move || id.into()).child(check)
        };
        let o = self.options;
        let scopes = RadioGroup::vertical("usages-settings-scope")
            .children(USAGE_SCOPES.iter().enumerate().map(|(i, (_, l))| Radio::new(("usages-scope", i)).label(text(l))))
            .selected_index(USAGE_SCOPES.iter().position(|(s, _)| *s == o.scope))
            .on_click(cx.listener(|this, i: &usize, _, cx| {
                this.options.scope = USAGE_SCOPES[*i].0;
                cx.notify();
            }));
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(dialog::heading("Scope", cx))
            .child(scopes)
            .child(dialog::heading("Options", cx))
            .child(check("usages-new-tab", "Open results in new tab", o.new_tab, |o, on| o.new_tab = on))
            .child(check("usages-text", "Search for text occurrences", o.text_occurrences, |o, on| {
                o.text_occurrences = on
            }))
            .child(check("usages-skip", "Skip results tab with one usage", o.skip_single, |o, on| o.skip_single = on));
        let buttons = vec![
            Button::new("usages-cancel")
                .small()
                .label(text("Cancel"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Close)))
                .into_any_element(),
            Button::new("usages-find")
                .small()
                .primary()
                .label(text("Find"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DialogEvent::Find)))
                .into_any_element(),
        ];
        let weak = cx.entity().downgrade();
        dialog::modal(
            "usages-settings",
            "Find Usages",
            px(400.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                weak.update(cx, |_, cx| cx.emit(DialogEvent::Close)).ok();
            },
            cx,
        )
        .on_key_down(cx.listener(Self::on_key))
    }
}
