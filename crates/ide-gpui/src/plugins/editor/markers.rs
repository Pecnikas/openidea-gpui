//! The gutter icons plugins' `line-markers` providers put on a file: asked for when it opens, after an edit, after a
//! save of a file that can change them, and when a plugin asks. They keep their lines in between.

use crate::backend::BackendEvent;
use crate::edit::editor::DocView;
use crate::edit::paint::decor::{self, Mark, MarkKind, Slot};
use crate::ui::theme::{self, metrics};
use gpui_kit::component::input::{GutterColumn, InputHitArea, RopeExt as _};
use gpui_kit::*;
use ide_core::Pos;
use ide_host::plugins::index_ops;
use ide_host::plugins::navigation::IndexedMarker;
use ide_host::plugins::{LineMarkerInfo, LineMarkers, PluginEvent};
use ide_plugin::language_features::GutterAction;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const AFTER: Duration = Duration::from_millis(400);

/// Who said there is a marker: a `line-markers` provider about the file, or the index of the project's documents.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Source {
    Provider,
    Index,
}

/// One icon: the markers of a line that look alike.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginMark {
    icon: String,
    /// Every marker answered here, by plugin: one that answers too late keeps its own.
    answered: Vec<(Source, LineMarkerInfo)>,
    /// A button of a `gutter-actions` provider, alone in its icon.
    action: Option<Action>,
}

/// A gutter button: it runs a command of its plugin.
#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    plugin: String,
    tooltip: String,
    command: String,
    argument: Option<String>,
    /// Placed for older text: it may mean another line now, so it does nothing until the plugin answers again.
    stale: bool,
}

impl PluginMark {
    pub fn look(&self, cx: &App) -> (SharedString, Hsla) {
        let (icon, color) = self.fresh_look(cx);
        (icon, if self.action.as_ref().is_some_and(|a| a.stale) { color.opacity(0.5) } else { color })
    }

    fn fresh_look(&self, cx: &App) -> (SharedString, Hsla) {
        let p = theme::palette(cx);
        let icon = match self.icon.as_str() {
            "run" => return (crate::ui::icons::GUTTER_RUN.into(), p.success),
            "implemented" | "overridden" => crate::ui::icons::GUTTER_IMPLEMENTED,
            "implementing" | "overriding" => crate::ui::icons::GUTTER_OVERRIDING,
            name => {
                return (
                    crate::ui::icons::path(name).map_or(crate::ui::icons::GUTTER_STUB.into(), Into::into),
                    p.fg_icon,
                );
            }
        };
        (icon.into(), p.fg_icon)
    }

    pub fn action(&self) -> Option<&Action> {
        self.action.as_ref()
    }

    /// Whether a line marker of `plugin` in this icon has a place to go to.
    fn leads_for(&self, plugin: &str) -> bool {
        self.answered.iter().any(|(s, m)| *s == Source::Provider && m.plugin_id == plugin && m.target.is_some())
    }

    /// Whether the plugin's own line marker already leads to `to`: its index points at the name only.
    fn led_to(&self, plugin: &str, to: &ide_core::Location) -> bool {
        self.answered.iter().filter(|(s, m)| *s == Source::Provider && m.plugin_id == plugin).any(|(_, m)| {
            m.target.as_ref().is_some_and(|t| {
                t.path == to.path && t.range.start.line <= to.range.end.line && to.range.start.line <= t.range.end.line
            })
        })
    }

    /// The distinct places the icon leads to, with what the plugin says of each.
    pub fn places(&self) -> Vec<(String, PathBuf, Pos)> {
        let mut out: Vec<(String, PathBuf, Pos)> = Vec::new();
        for (source, m) in &self.answered {
            let Some(to) = &m.target else { continue };
            let (path, at) = (to.path.to_path_buf(), to.range.start);
            let known = *source == Source::Index && self.led_to(&m.plugin_id, to);
            if !known && !out.iter().any(|(_, p, a)| (p, a) == (&path, &at)) {
                let label = match m.tooltip.is_empty() {
                    true => format!("{}:{}", path.display(), at.line + 1),
                    false => m.tooltip.clone(),
                };
                out.push((label, path, at));
            }
        }
        out
    }

    pub fn tooltip(&self) -> String {
        if let Some(action) = &self.action {
            return action.tooltip.clone();
        }
        let mut lines: Vec<&str> = Vec::new();
        for (_, m) in self.answered.iter().filter(|(_, m)| !m.tooltip.is_empty()) {
            if !lines.contains(&m.tooltip.as_str()) {
                lines.push(&m.tooltip);
            }
        }
        lines.truncate(5);
        lines.join("\n")
    }
}

/// `markers` as icons, sorted by row: one per line and look. A name the app has no icon for draws the usual arrow.
fn placed(markers: Vec<(Source, LineMarkerInfo)>, lines: usize) -> Vec<Mark> {
    let mut out: Vec<(u32, PluginMark)> = Vec::new();
    let (own, indexed): (Vec<_>, Vec<_>) =
        markers.into_iter().filter(|(_, m)| (m.line as usize) < lines).partition(|(s, _)| *s == Source::Provider);
    for (source, m) in own.into_iter().chain(indexed) {
        // The icon that leads somewhere takes over what the same plugin's index knows about its line.
        let own = (source == Source::Index).then(|| {
            out.iter_mut().find(|(row, mark)| *row == m.line && mark.leads_for(&m.plugin_id)).map(|(_, mark)| mark)
        });
        if let Some(mark) = own.flatten() {
            mark.answered.push((source, m));
            continue;
        }
        let icon = m.icon.clone().unwrap_or_else(|| "navigate".to_owned());
        match out.iter_mut().find(|(row, mark)| *row == m.line && mark.icon == icon) {
            Some((_, mark)) if mark.answered.contains(&(source, m.clone())) => {}
            Some((_, mark)) => mark.answered.push((source, m)),
            None => out.push((m.line, PluginMark { icon, answered: vec![(source, m)], action: None })),
        }
    }
    out.sort_by_key(|(row, _)| *row);
    out.into_iter().map(|(row, mark)| Mark { row, kind: MarkKind::Plugin(Arc::new(mark)) }).collect()
}

/// The markers shown that `stay` picks, at the lines they have moved to.
fn kept(shown: &[Mark], stay: impl Fn(Source, &LineMarkerInfo) -> bool) -> Vec<(Source, LineMarkerInfo)> {
    let of = |mark: &Mark| match &mark.kind {
        MarkKind::Plugin(p) => p
            .answered
            .iter()
            .filter(|(source, m)| stay(*source, m))
            .map(|(source, m)| (*source, LineMarkerInfo { line: mark.row, ..m.clone() }))
            .collect(),
        _ => Vec::new(),
    };
    shown.iter().flat_map(of).collect()
}

/// A gutter icon of a plugin's index: it leads to every place its key is defined or used.
fn indexed(marker: IndexedMarker) -> Vec<LineMarkerInfo> {
    let (plugin_id, line) = (marker.plugin_id, marker.range.start.line);
    let place = |target: ide_core::Location| LineMarkerInfo {
        plugin_id: plugin_id.clone(),
        line,
        icon: None,
        tooltip: String::new(),
        target: Some(target),
    };
    marker.targets.into_iter().map(place).collect()
}

fn actions(shown: &[Mark]) -> Vec<Mark> {
    let is = |m: &&Mark| matches!(&m.kind, MarkKind::Plugin(p) if p.action.is_some());
    shown.iter().filter(is).cloned().collect()
}

/// The buttons for the current text: the answered ones, and those of the plugins too `late` to answer as they were.
fn buttons(shown: &[Mark], found: Vec<(String, GutterAction)>, late: &[String], lines: usize) -> Vec<Mark> {
    let mut out: Vec<Mark> = actions(shown);
    out.retain(
        |m| matches!(&m.kind, MarkKind::Plugin(p) if p.action.as_ref().is_some_and(|a| late.contains(&a.plugin))),
    );
    for (plugin, a) in found.into_iter().filter(|(_, a)| (a.line as usize) < lines) {
        let icon = a.icon.unwrap_or_else(|| "navigate".to_owned());
        let action = Action { plugin, tooltip: a.tooltip, command: a.command, argument: a.argument, stale: false };
        let mark = PluginMark { icon, answered: Vec::new(), action: Some(action) };
        out.push(Mark { row: a.line, kind: MarkKind::Plugin(Arc::new(mark)) });
    }
    out.sort_by_key(|m| m.row);
    out
}

fn put(view: &mut DocView, mut marks: Vec<Mark>, cx: &mut Context<DocView>) {
    if marks.is_empty() && view.decor.marks.plugins_empty() {
        return;
    }
    marks.sort_by_key(|m| m.row);
    view.decor.marks.set_plugins(marks);
    view.marker_tip = None;
    view.state.clone().update(cx, |_, cx| cx.notify());
}

/// A plugin over its time is asked again this many times, once the cut call no longer holds it.
const LATE_RETRIES: u8 = 3;
const LATE_AFTER: Duration = Duration::from_secs(1);

/// Asks the `gutter-actions` providers.
fn actions_later(view: &mut DocView, delay: Duration, retries: u8, cx: &mut Context<DocView>) {
    let task = decor::fetch(
        cx,
        delay,
        true,
        |_, _| (),
        |host, w, doc, ()| async move { ide_host::ops::lsp::plugin_gutter_actions(&host, &w, doc).await },
        move |v, found, cx| {
            let Some(found) = found else { return };
            let shown = v.decor.marks.plugins();
            let lines = v.state.read(cx).text().lines_len();
            let mut all = kept_marks(&shown);
            all.extend(buttons(&shown, found.actions, &found.late, lines));
            put(v, all, cx);
            if !found.late.is_empty() && retries > 0 {
                // Not from here: the task that runs this is the one to replace.
                let view = cx.entity();
                cx.defer(move |cx| view.update(cx, |v, cx| actions_later(v, LATE_AFTER, retries - 1, cx)));
            }
        },
    );
    view.decor.put(Slot::Actions, task);
}

fn kept_marks(shown: &[Mark]) -> Vec<Mark> {
    let is = |m: &&Mark| matches!(&m.kind, MarkKind::Plugin(p) if p.action.is_none());
    shown.iter().filter(is).cloned().collect()
}

/// A click on a plugin's button.
pub fn run(view: &mut DocView, action: &Action, cx: &mut Context<DocView>) {
    if action.stale {
        let text = crate::app::locale::text("Plugin actions are updating for the edited text");
        return view.say(crate::ui::prompt::Level::Info, text.to_string(), cx);
    }
    let command = ide_lsp::types::Command {
        title: action.tooltip.clone(),
        command: format!("openidea.plugin-language:{}:{}", action.plugin, action.command),
        arguments: vec![serde_json::to_string(&action.argument).unwrap_or_default().into()],
    };
    let (doc, title) = (view.doc, action.tooltip.clone());
    let task = view.backend.call_trusted(cx, move |host, w| async move {
        ide_host::ops::lsp::lsp_execute_command(&host, &w, doc, command).await
    });
    cx.spawn(async move |this, cx| {
        let result = task.await;
        this.update(cx, |v, cx| {
            if let Err(e) = result {
                let said = crate::app::locale::messages(
                    "'{title}' failed: {reason}",
                    &[("title", &title), ("reason", &e.message)],
                );
                v.say(crate::ui::prompt::Level::Error, said, cx);
            }
            actions_later(v, Duration::ZERO, LATE_RETRIES, cx);
        })
        .ok();
    })
    .detach();
}

/// Shows what `source` says now; the other's markers stay.
fn show(view: &mut DocView, source: Source, found: Option<LineMarkers>, cx: &mut Context<DocView>) {
    let Some(LineMarkers { markers, late }) = found else { return };
    let lines = view.state.read(cx).text().lines_len();
    let shown = view.decor.marks.plugins();
    let mut all = kept(&shown, |s, m| s != source || late.contains(&m.plugin_id));
    all.extend(markers.into_iter().map(|m| (source, m)));
    let mut marks = placed(all, lines);
    marks.extend(actions(&shown));
    put(view, marks, cx);
}

/// Asks the `line-markers` providers.
fn later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let task = decor::fetch(
        cx,
        delay,
        true,
        |_, _| (),
        |host, w, doc, ()| async move { ide_host::ops::lsp::plugin_line_markers(&host, &w, doc).await },
        |v, found, cx| show(v, Source::Provider, found, cx),
    );
    view.decor.put(Slot::Plugins, task);
}

/// Asks the plugins' indexes, which have changed.
pub fn from_indexes(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let Some(plugins) = view.backend.plugins() else { return };
    let path = view.path.clone();
    let task = decor::fetch(
        cx,
        delay,
        true,
        |_, _| (),
        move |host, w, _, ()| async move {
            let found = index_ops::plugin_navigation_markers(&host, &plugins, &w, vec![path]).await?;
            let markers = found.into_iter().flat_map(|f| f.markers).flat_map(indexed).collect();
            Ok(LineMarkers { markers, late: Vec::new() })
        },
        |v, found, cx| show(v, Source::Index, found, cx),
    );
    view.decor.put(Slot::Indexed, task);
}

/// Has the text indexed once the host holds it.
fn index_later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let task = decor::fetch(
        cx,
        delay,
        true,
        |_, _| (),
        |_, _, _, ()| async { Ok(()) },
        |v, _, cx| crate::plugins::navigation::edited(&v.backend, &v.path, cx),
    );
    view.decor.put(Slot::Indexing, task);
}

pub fn open(view: &mut DocView, cx: &mut Context<DocView>) {
    later(view, Duration::ZERO, cx);
    actions_later(view, Duration::ZERO, LATE_RETRIES, cx);
    index_later(view, Duration::ZERO, cx);
    // Edits that were dropped with the tab are not in the file.
    cx.on_release(|v, cx| crate::plugins::navigation::edited(&v.backend, &v.path, cx)).detach();
}

pub fn edited(view: &mut DocView, cx: &mut Context<DocView>) {
    view.marker_tip = None;
    let mut marks = view.decor.marks.plugins();
    for mark in &mut marks {
        if let MarkKind::Plugin(p) = &mut mark.kind
            && p.action.is_some()
            && let Some(action) = &mut Arc::make_mut(p).action
        {
            action.stale = true;
        }
    }
    view.decor.marks.set_plugins(marks);
    later(view, AFTER, cx);
    actions_later(view, AFTER, LATE_RETRIES, cx);
    index_later(view, AFTER, cx);
}

pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    match event {
        BackendEvent::Saved { doc, result: Ok(()) } => after_save(view, *doc, cx),
        BackendEvent::Plugin(event) => match &**event {
            PluginEvent::LineMarkersChanged { root, path, languages, .. } => {
                if covers(view, root, path.as_deref(), languages) {
                    later(view, AFTER, cx);
                }
            }
            PluginEvent::DocumentIndexesChanged | PluginEvent::CommandsChanged => {
                later(view, AFTER, cx);
                actions_later(view, AFTER, LATE_RETRIES, cx);
                from_indexes(view, AFTER, cx);
            }
            _ => {}
        },
        _ => {}
    }
}

/// Whether a plugin's request to ask again, for `path` or for all of `root`, means this editor.
pub fn covers(view: &DocView, root: &Path, path: Option<&Path>, languages: &[String]) -> bool {
    path.map_or_else(|| view.path.starts_with(root), |p| p == view.path) && declared(languages, &view.language)
}

fn declared(languages: &[String], language: &str) -> bool {
    languages.iter().any(|l| l == "*" || l == language)
}

/// Providers read other files too: a saved one asks again where a plugin declares this language along with its own.
fn after_save(view: &DocView, saved: ide_core::DocId, cx: &mut Context<DocView>) {
    let task = view.backend.call_trusted(cx, move |host, w| async move {
        let path = ide_host::ops::doc::doc_path(&host, &w, saved).await?;
        ide_host::ops::lsp::plugin_line_marker_languages(&host, &w, path.0).await
    });
    cx.spawn(async move |this, cx| {
        let Ok(languages) = task.await else { return };
        this.update(cx, |v, cx| {
            if declared(&languages, &v.language) {
                later(v, AFTER, cx);
            }
        })
        .ok();
    })
    .detach();
}

/// The pointer moved over the editor: says what the icon under it means, where that is not plain from its look.
pub fn hovered(view: &mut DocView, event: &MouseMoveEvent, cx: &mut Context<DocView>) {
    let marks = &view.decor.marks;
    if view.marker_tip.is_none() && marks.plugins_empty() && marks.suspend_rows().is_empty() && marks.koin().is_empty()
    {
        return;
    }
    let state = view.state.read(cx);
    let tip = state.hit_test(event.position).and_then(|hit| match (hit.area, hit.row) {
        (InputHitArea::Gutter { column: Some(GutterColumn::Icons), .. }, Some(row)) => {
            let slot = state.gutter_icon_slot_at(event.position)?;
            match view.decor.marks.nth(row as u32, slot)?.kind {
                MarkKind::Plugin(mark) => Some((row, slot, mark.tooltip())).filter(|t| !t.2.is_empty()),
                MarkKind::Suspend => Some((row, slot, crate::app::locale::text("Suspend function call").to_string())),
                MarkKind::Koin { defines, .. } => {
                    let text = if defines { "Go to the places that ask for it" } else { "Go to the Koin definition" };
                    Some((row, slot, crate::app::locale::text(text).to_string()))
                }
                _ => None,
            }
        }
        _ => None,
    });
    let same = match (&view.marker_tip, &tip) {
        (Some((_, row, slot, _)), Some((r, s, _))) => (row, slot) == (r, s),
        (None, None) => true,
        _ => false,
    };
    if !same {
        view.marker_tip = tip.map(|(row, slot, text)| (event.position, row, slot, text));
        cx.notify();
    }
}

pub fn tip(view: &DocView, cx: &App) -> Option<AnyElement> {
    let (at, _, _, text) = view.marker_tip.as_ref()?;
    let p = theme::palette(cx);
    let card = div()
        .debug_selector(|| "plugin-marker-tip".to_owned())
        .px_2()
        .py_1()
        .bg(p.tooltip_bg)
        .text_color(p.tooltip_fg)
        .text_size(metrics::fs_small())
        .border_1()
        .border_color(p.tooltip_border)
        .rounded(metrics::TOOLTIP_RADIUS)
        .child(text.clone());
    let at = point(at.x, at.y + px(18.));
    Some(deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(card)).into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn marker(plugin: &str, line: u32, icon: Option<&str>, tip: &str, target: Option<(&str, u32)>) -> LineMarkerInfo {
        let target = target.map(|(path, row)| ide_core::Location {
            path: PathBuf::from(path).into(),
            range: ide_core::Range { start: Pos::new(row, 0), end: Pos::new(row, 1) },
            uri: None,
        });
        LineMarkerInfo { plugin_id: plugin.into(), line, icon: icon.map(Into::into), tooltip: tip.into(), target }
    }

    fn of(mark: &Mark) -> &PluginMark {
        let MarkKind::Plugin(mark) = &mark.kind else { panic!("{mark:?}") };
        mark
    }

    #[test]
    fn markers_that_look_alike_share_an_icon_and_keep_every_place() {
        let marks = placed(
            [
                marker("a", 4, None, "Mapper", Some(("/p/A.java", 1))),
                marker("b", 1, Some("run"), "Run", None),
                marker("b", 4, Some("navigate"), "Query", Some(("/p/B.java", 2))),
                marker("c", 4, Some("navigate"), "Again", Some(("/p/B.java", 2))),
                marker("a", 99, None, "Past the end", None),
            ]
            .map(|m| (Source::Provider, m))
            .to_vec(),
            6,
        );
        assert_eq!(marks.iter().map(|m| m.row).collect::<Vec<_>>(), [1, 4]);
        assert_eq!(of(&marks[1]).places().len(), 2);
        assert_eq!(of(&marks[1]).tooltip(), "Mapper\nQuery\nAgain");
    }

    #[test]
    fn a_plugin_with_a_line_marker_and_an_index_gets_one_icon_on_a_line() {
        let own = (Source::Provider, marker("a", 1, Some("run"), "Statement", Some(("/p/A.xml", 1))));
        let index = |plugin, path| (Source::Index, marker(plugin, 1, None, "", Some((path, 1))));
        let all = vec![index("a", "/p/A.xml"), index("a", "/p/B.xml"), index("b", "/p/C.xml"), own.clone()];
        let marks = placed(all, 9);
        assert_eq!(marks.len(), 2, "the other plugin keeps its own: {marks:?}");
        let paths = |mark| of(mark).places().into_iter().map(|(_, p, _)| p).collect::<Vec<_>>();
        assert_eq!(paths(&marks[0]), [PathBuf::from("/p/A.xml"), "/p/B.xml".into()]);
        assert_eq!(paths(&marks[1]), [PathBuf::from("/p/C.xml")]);
        // Without its provider the index shows on its own again.
        let left = placed(kept(&marks, |s, _| s == Source::Index), 9);
        assert_eq!((left.len(), of(&left[0]).places().len()), (1, 3));

        let nowhere = (Source::Provider, marker("a", 1, Some("run"), "Hint", None));
        assert_eq!(placed(vec![nowhere, index("a", "/p/A.xml")], 9).len(), 2, "an icon without a place takes none");
    }

    #[test]
    fn a_late_plugin_keeps_its_buttons_and_the_others_are_replaced() {
        let button = |plugin: &str, line, command: &str| {
            let action = GutterAction { line, icon: None, tooltip: "".into(), command: command.into(), argument: None };
            (plugin.to_owned(), action)
        };
        let shown = buttons(&[], vec![button("slow", 2, "a"), button("quick", 1, "b")], &[], 5);
        let now = buttons(&shown, vec![button("quick", 0, "c"), button("quick", 9, "d")], &["slow".into()], 5);
        let of = |m: &Mark| (m.row, of(m).action().unwrap().command.clone());
        assert_eq!(now.iter().map(of).collect::<Vec<_>>(), [(0, "c".to_owned()), (2, "a".to_owned())]);
    }

    #[test]
    fn what_is_kept_stands_where_it_moved() {
        let own = |plugin| (Source::Provider, marker(plugin, 1, None, plugin, None));
        let index = (Source::Index, marker("quick", 1, None, "", Some(("/p/A.idx", 1))));
        let mut shown = placed(vec![own("slow"), own("quick"), index], 9);
        shown[0].row = 3;
        let kept = kept(&shown, |s, m| s == Source::Index || m.plugin_id == "slow");
        let moved = [
            (Source::Provider, marker("slow", 3, None, "slow", None)),
            (Source::Index, marker("quick", 3, None, "", Some(("/p/A.idx", 1)))),
        ];
        assert_eq!(kept, moved);
    }
}
