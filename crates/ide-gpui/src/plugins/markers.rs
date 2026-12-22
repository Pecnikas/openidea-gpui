//! The gutter icons plugins' `line-markers` providers put on a file: asked for when it opens, after an edit, after a
//! save of a file that can change them, and when a plugin asks. They keep their lines in between.

use crate::backend::BackendEvent;
use crate::decor::{self, Mark, MarkKind};
use crate::editor::DocView;
use crate::theme::{self, metrics};
use gpui_kit::component::input::{GutterColumn, InputHitArea, RopeExt as _};
use gpui_kit::*;
use ide_core::Pos;
use ide_host::plugins::{LineMarkerInfo, LineMarkers, PluginEvent};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const AFTER: Duration = Duration::from_millis(400);

/// One icon: the markers of a line that look alike.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginMark {
    icon: String,
    /// Every marker answered here, by plugin: one that answers too late keeps its own.
    answered: Vec<LineMarkerInfo>,
}

impl PluginMark {
    pub fn look(&self, cx: &App) -> (SharedString, Hsla) {
        let p = theme::palette(cx);
        let icon = match self.icon.as_str() {
            "run" => return (crate::icons::GUTTER_RUN.into(), p.success),
            "implemented" | "overridden" => crate::icons::GUTTER_IMPLEMENTED,
            "implementing" | "overriding" => crate::icons::GUTTER_OVERRIDING,
            name => return (crate::icons::path(name).map_or(crate::icons::GUTTER_STUB.into(), Into::into), p.fg_icon),
        };
        (icon.into(), p.fg_icon)
    }

    /// The distinct places the icon leads to, with what the plugin says of each.
    pub fn places(&self) -> Vec<(String, PathBuf, Pos)> {
        let mut out: Vec<(String, PathBuf, Pos)> = Vec::new();
        for m in &self.answered {
            let Some(to) = &m.target else { continue };
            let (path, at) = (to.path.to_path_buf(), to.range.start);
            if !out.iter().any(|(_, p, a)| (p, a) == (&path, &at)) {
                out.push((m.tooltip.clone(), path, at));
            }
        }
        out
    }

    pub fn tooltip(&self) -> String {
        let mut lines: Vec<&str> = Vec::new();
        for m in self.answered.iter().filter(|m| !m.tooltip.is_empty()) {
            if !lines.contains(&m.tooltip.as_str()) {
                lines.push(&m.tooltip);
            }
        }
        lines.truncate(5);
        lines.join("\n")
    }
}

/// `markers` as icons, sorted by row: one per line and look. A name the app has no icon for draws the usual arrow.
fn placed(markers: Vec<LineMarkerInfo>, lines: usize) -> Vec<Mark> {
    let mut out: Vec<(u32, PluginMark)> = Vec::new();
    for m in markers.into_iter().filter(|m| (m.line as usize) < lines) {
        let icon = m.icon.clone().unwrap_or_else(|| "navigate".to_owned());
        match out.iter_mut().find(|(row, mark)| *row == m.line && mark.icon == icon) {
            Some((_, mark)) if mark.answered.contains(&m) => {}
            Some((_, mark)) => mark.answered.push(m),
            None => out.push((m.line, PluginMark { icon, answered: vec![m] })),
        }
    }
    out.sort_by_key(|(row, _)| *row);
    out.into_iter().map(|(row, mark)| Mark { row, kind: MarkKind::Plugin(Arc::new(mark)) }).collect()
}

/// The markers shown from the plugins of `late`, at the lines they have moved to.
fn kept(shown: &[Mark], late: &[String]) -> Vec<LineMarkerInfo> {
    let of = |mark: &Mark| match &mark.kind {
        MarkKind::Plugin(p) => p
            .answered
            .iter()
            .filter(|m| late.contains(&m.plugin_id))
            .map(|m| LineMarkerInfo { line: mark.row, ..m.clone() })
            .collect(),
        _ => Vec::new(),
    };
    shown.iter().flat_map(of).collect()
}

pub fn later(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let task = decor::fetch(
        cx,
        delay,
        true,
        |_, _| (),
        |host, w, doc, ()| async move { ide_host::ops::lsp::plugin_line_markers(&host, &w, doc).await },
        |v, found: Option<LineMarkers>, cx| {
            let Some(LineMarkers { mut markers, late }) = found else { return };
            let lines = v.state.read(cx).text().lines_len();
            let shown = v.decor.marks.plugins();
            markers.extend(kept(&shown, &late));
            let marks = placed(markers, lines);
            if marks.is_empty() && shown.is_empty() {
                return;
            }
            v.decor.marks.set_plugins(marks);
            v.marker_tip = None;
            v.state.clone().update(cx, |_, cx| cx.notify());
        },
    );
    view.decor.put_plugins(task);
}

pub fn edited(view: &mut DocView, cx: &mut Context<DocView>) {
    view.marker_tip = None;
    later(view, AFTER, cx);
}

pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    match event {
        BackendEvent::Saved { doc, result: Ok(()) } => after_save(view, *doc, cx),
        BackendEvent::Plugin(event) => match &**event {
            PluginEvent::LineMarkersChanged { root, path, languages, .. } => {
                let here = path.as_ref().map_or(view.path.starts_with(&**root), |p| **p == *view.path);
                if here && declared(languages, &view.language) {
                    later(view, AFTER, cx);
                }
            }
            PluginEvent::DocumentIndexesChanged | PluginEvent::CommandsChanged => later(view, AFTER, cx),
            _ => {}
        },
        _ => {}
    }
}

fn declared(languages: &[String], language: &str) -> bool {
    languages.iter().any(|l| l == "*" || l == language)
}

/// Providers read other files too: a saved one asks again where a plugin declares this language along with its own.
fn after_save(view: &DocView, saved: ide_core::DocId, cx: &mut Context<DocView>) {
    let task = view.backend.call_trusted(cx, move |host, w| async move {
        let path = host.project(&w)?.documents.identity(saved)?.0;
        ide_host::ops::lsp::plugin_line_marker_languages(&host, &w, path).await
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

/// The pointer moved over the editor: says what the plugin's icon under it means.
pub fn hovered(view: &mut DocView, event: &MouseMoveEvent, cx: &mut Context<DocView>) {
    if view.marker_tip.is_none() && view.decor.marks.plugins_empty() {
        return;
    }
    let state = view.state.read(cx);
    let tip = state.hit_test(event.position).and_then(|hit| match (hit.area, hit.row) {
        (InputHitArea::Gutter { column: Some(GutterColumn::Icons), .. }, Some(row)) => {
            let slot = state.gutter_icon_slot_at(event.position)?;
            match view.decor.marks.nth(row as u32, slot)?.kind {
                MarkKind::Plugin(mark) => Some((row, slot, mark.tooltip())).filter(|t| !t.2.is_empty()),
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
            vec![
                marker("a", 4, None, "Mapper", Some(("/p/A.java", 1))),
                marker("b", 1, Some("run"), "Run", None),
                marker("b", 4, Some("navigate"), "Query", Some(("/p/B.java", 2))),
                marker("c", 4, Some("navigate"), "Again", Some(("/p/B.java", 2))),
                marker("a", 99, None, "Past the end", None),
            ],
            6,
        );
        assert_eq!(marks.iter().map(|m| m.row).collect::<Vec<_>>(), [1, 4]);
        assert_eq!(of(&marks[1]).places().len(), 2);
        assert_eq!(of(&marks[1]).tooltip(), "Mapper\nQuery\nAgain");
    }

    #[test]
    fn a_late_plugin_keeps_its_markers_where_they_moved() {
        let mut shown = placed(vec![marker("slow", 1, None, "S", None), marker("quick", 1, None, "Q", None)], 9);
        shown[0].row = 3;
        let kept = kept(&shown, &["slow".to_owned()]);
        assert_eq!(kept, [marker("slow", 3, None, "S", None)]);
    }
}
