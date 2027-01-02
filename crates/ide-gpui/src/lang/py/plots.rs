//! The Plots tool window (PyCharm's SciView): matplotlib figures that
//! Python runs, debug sessions and the Python Console show with `plt.show()`. The host points matplotlib at
//! its backend (`ide_run::plots`), which saves each figure as a PNG and reports it as `PlotAdded`; the
//! selected figure shows large beside a column of thumbnails. A new figure selects itself and brings the
//! window up without taking the focus.

use crate::backend::{Backend, BackendEvent};
use crate::shell::workspace::{ToolId, Workspace};
use crate::ui::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeEvent;
use std::path::PathBuf;

actions!(plots, [ShowPlots]);

/// The window keeps this many figures; a run that shows more drops (and deletes) the oldest.
pub const MAX_PLOTS: usize = 100;

pub struct PlotsPanel {
    backend: Backend,
    workspace: WeakEntity<Workspace>,
    pub plots: Vec<PathBuf>,
    pub selected: Option<PathBuf>,
    focus: FocusHandle,
    _events: Subscription,
}

impl PlotsPanel {
    pub fn new(backend: Backend, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| {
            if let BackendEvent::Ide(IdeEvent::PlotAdded { path }) = event
                && this.add(PathBuf::from(path), cx)
            {
                // PyCharm brings the window up, without focus, when a figure arrives.
                this.workspace.update(cx, |w, cx| w.show_tool(ToolId::Plots, cx)).ok();
            }
        });
        Self { backend, workspace, plots: Vec::new(), selected: None, focus: cx.focus_handle(), _events: events }
    }

    /// Lists and selects a new figure; false when it is already listed (the watcher reports a file more than once).
    pub fn add(&mut self, path: PathBuf, cx: &mut Context<Self>) -> bool {
        // By name, which is unique: on macOS the watcher reports the real path of a folder behind a link.
        if self.plots.iter().any(|known| known.file_name() == path.file_name()) {
            return false;
        }
        self.plots.push(path.clone());
        let over = self.plots.len().saturating_sub(MAX_PLOTS);
        let dropped: Vec<PathBuf> = self.plots.drain(..over).collect();
        self.selected = Some(path);
        self.delete_files(dropped, cx);
        cx.notify();
        true
    }

    /// Deletes the selected figure and selects its neighbour.
    pub fn remove_selected(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected.take() else { return };
        let at = self.plots.iter().position(|p| *p == path).unwrap_or(0);
        self.plots.retain(|p| *p != path);
        self.selected = self.plots.get(at.min(self.plots.len().saturating_sub(1))).cloned();
        self.delete_files(vec![path], cx);
        cx.notify();
    }

    /// Another project opened in the window: the last one's figures are no longer listed. Their files stay
    /// in that project's cache, which the next Python run there empties.
    pub fn project_changed(&mut self, cx: &mut Context<Self>) {
        self.plots.clear();
        self.selected = None;
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let all = std::mem::take(&mut self.plots);
        self.selected = None;
        self.delete_files(all, cx);
        cx.notify();
    }

    /// The files of figures the window no longer lists; a failure only leaves a file in the cache.
    fn delete_files(&self, paths: Vec<PathBuf>, cx: &App) {
        if paths.is_empty() {
            return;
        }
        self.backend
            .call(cx, move |host, w| async move { ide_host::ops::plots::plots_delete(&host, &w, paths).await })
            .detach();
    }

    fn select_by(&mut self, step: isize, cx: &mut Context<Self>) {
        let at = self.selected.as_ref().and_then(|s| self.plots.iter().position(|p| p == s));
        let next = match at {
            Some(at) => at.saturating_add_signed(step).min(self.plots.len().saturating_sub(1)),
            None => 0,
        };
        self.selected = self.plots.get(next).cloned();
        cx.notify();
    }

    /// Asks where to save the selected figure, then copies it there.
    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected.clone() else { return };
        let dir = dirs_home();
        let asked = cx.prompt_for_new_path(&dir, Some("plot.png"));
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(to))) = asked.await else { return };
            // Read whole first: `to` can be the figure itself.
            let copied = std::fs::read(&path).map_err(Into::into).and_then(|b| ide_vfs::replace_file_bytes(&to, &b));
            if let Err(e) = copied {
                let text = format!("Cannot save the plot: {}", e.message);
                workspace.update(cx, |w, cx| w.notify(crate::ui::prompt::Level::Error, text, cx)).ok();
            }
        })
        .detach();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(bytes) = self.selected.as_ref().and_then(|p| std::fs::read(p).ok()) else { return };
        cx.write_to_clipboard(ClipboardItem::new_image(&Image::from_bytes(ImageFormat::Png, bytes)));
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "up" | "left" => self.select_by(-1, cx),
            "down" | "right" => self.select_by(1, cx),
            "delete" | "backspace" => self.remove_selected(cx),
            _ => return,
        }
        cx.stop_propagation();
    }
}

fn dirs_home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

impl Focusable for PlotsPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PlotsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        if self.plots.is_empty() {
            return div()
                .id("plots-empty")
                .debug_selector(|| "plots-empty".to_owned())
                .size_full()
                .p(px(16.))
                .flex()
                .justify_center()
                .text_color(p.fg_muted)
                // Without a width of its own the sentence would run out of a narrow window instead of wrapping.
                .child(
                    div()
                        .min_w_0()
                        .text_center()
                        .child(crate::app::locale::text("Figures that Python code shows with plt.show() appear here.")),
                )
                .into_any_element();
        }
        let selected = self.selected.is_some();
        let button = crate::lang::py::pyconsole::icon_button;
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1()
            .h(px(28.))
            .flex_none()
            .child(
                button("plots-save", "download", "Save as PNG", selected, cx)
                    .when(selected, |d| d.on_click(cx.listener(|this, _, _, cx| this.save(cx)))),
            )
            .child(
                button("plots-copy", "copy", "Copy to Clipboard", selected, cx)
                    .when(selected, |d| d.on_click(cx.listener(|this, _, _, cx| this.copy(cx)))),
            )
            .child(
                button("plots-delete", "close", "Delete Plot", selected, cx)
                    .when(selected, |d| d.on_click(cx.listener(|this, _, _, cx| this.remove_selected(cx)))),
            )
            .child(
                button("plots-delete-all", "trash", "Delete All Plots", true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
            );
        let viewer = div()
            .id("plots-viewer")
            .flex_1()
            .min_w_0()
            .h_full()
            .p(px(8.))
            .bg(p.island)
            .when_some(self.selected.clone(), |d, path| d.child(img(path).size_full().object_fit(ObjectFit::Contain)));
        let thumbnails = self.plots.iter().enumerate().map(|(i, path)| {
            let on = self.selected.as_ref() == Some(path);
            let pick = path.clone();
            div()
                .id(("plot", i))
                .debug_selector(move || format!("plots-thumbnail-{i}"))
                .flex_none()
                .h(px(72.))
                .p(px(4.))
                .border_1()
                .border_color(if on { p.accent } else { p.border })
                .rounded(metrics::control_radius())
                .bg(p.island)
                .cursor_pointer()
                .tooltip(theme::tooltip(format!("Plot {}", i + 1)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.selected = Some(pick.clone());
                    this.focus.focus(window, cx);
                    cx.notify();
                }))
                .child(img(path.clone()).size_full().object_fit(ObjectFit::Contain))
        });
        let column = div()
            .id("plots-thumbnails")
            .flex_none()
            .w(px(104.))
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .border_l_1()
            .border_color(p.border)
            .children(thumbnails);
        div()
            .id("plots")
            .key_context("Plots")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(div().flex_1().min_h_0().flex().flex_row().child(viewer).child(column))
            .into_any_element()
    }
}
