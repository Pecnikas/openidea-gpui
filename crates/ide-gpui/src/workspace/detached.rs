//! The Terminal is rendered by exactly one window. Its PTY, tabs, scrollback and subscriptions
//! remain owned by the project. A normal top-level platform window minimizes independently.
use super::*;

struct DetachedTerminal {
    panel: Entity<TermPanel>,
    _bounds: Subscription,
}

const BOUNDS_KEY: &str = "detached-terminal-bounds";
/// The smallest window that is remembered.
const MIN_SIZE: Size<Pixels> = size(px(200.), px(120.));

/// Where the user left the window: `x`, `y`, `width` and `height`.
type Saved = [f32; 4];

/// The bounds the window opens with: the size it had, and the place it had while that is on a screen.
fn opening_bounds(saved: Option<Saved>, screens: &[Bounds<Pixels>]) -> Bounds<Pixels> {
    let default = Bounds::new(point(px(100.), px(100.)), size(px(960.), px(580.)));
    let Some([x, y, width, height]) = saved else { return default };
    let kept = Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
    if !kept.size.width.as_f32().is_finite() || kept.size.width < MIN_SIZE.width || kept.size.height < MIN_SIZE.height {
        return default;
    }
    let on_screen = screens.iter().any(|s| s.contains(&kept.origin) && s.contains(&kept.bottom_right()));
    if on_screen { kept } else { Bounds::new(default.origin, kept.size) }
}

/// Keeps the bounds of a window that is not maximized or full screen.
fn remember_bounds(data: &Path, window: &Window) {
    let WindowBounds::Windowed(b) = window.window_bounds() else { return };
    if b.size.width >= MIN_SIZE.width && b.size.height >= MIN_SIZE.height {
        let saved: Saved = [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
        crate::session::ui_store(data, BOUNDS_KEY, &saved);
    }
}

impl Render for DetachedTerminal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = *theme::palette(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.frame)
            .text_color(palette.fg)
            .text_sm()
            .key_context("Workspace")
            .on_action(cx.listener(|_, _: &crate::menus::DockTerminal, window, _| window.remove_window()))
            .on_action(cx.listener(|this, _: &crate::menus::ViewTerminal, window, cx| {
                focus(&this.panel, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_2()
                    .py_1()
                    .child(crate::locale::text("Terminal"))
                    .child(
                        Button::new("terminal-dock")
                            .small()
                            .label(crate::locale::text("Dock Terminal"))
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
            .child(div().flex_1().min_h_0().child(self.panel.clone()))
    }
}

fn focus(panel: &Entity<TermPanel>, window: &mut Window, cx: &mut App) {
    if let Some(view) = panel.read(cx).active_view() {
        window.focus(&view.focus_handle(cx), cx);
    }
}

impl Workspace {
    pub fn detached_terminal(&self) -> Option<AnyWindowHandle> {
        self.detached_terminal
    }

    pub(super) fn watch_terminal(&mut self, owner: AnyWindowHandle, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        self._subscriptions.push(cx.on_window_closed(move |cx, closed| {
            let this = this.clone();
            cx.defer(move |cx| {
                if owner.window_id() == closed {
                    this.update(cx, |w, cx| w.close_detached_terminal(cx)).ok();
                } else if this
                    .read_with(cx, |w, _| w.detached_terminal.is_some_and(|h| h.window_id() == closed))
                    .unwrap_or(false)
                {
                    Workspace::update_in_window(&this, cx, |w, window, cx| {
                        w.detached_terminal = None;
                        window.activate_window();
                        w.open_tool(ToolId::Terminal, window, cx);
                    });
                }
            });
        }));
    }

    pub(super) fn focus_detached_terminal(&self, tool: ToolId, cx: &mut App) -> bool {
        let Some(handle) = self.detached_terminal.filter(|_| tool == ToolId::Terminal) else { return false };
        let panel = self.term.clone();
        cx.defer(move |cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    focus(&panel, window, cx);
                })
                .ok();
        });
        true
    }

    pub fn detach_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_detached_terminal(ToolId::Terminal, cx) {
            return;
        }
        let Some(project) = self.project.as_ref() else { return };
        let root = project.root.clone();
        if self.bottom == Some(ToolId::Terminal) {
            self.bottom = None;
        }
        if self.maximized == Some(ToolId::Terminal) {
            self.maximized = None;
        }
        self.options_menu = None;
        self.schedule_session_save(cx);
        window.focus(&self.focus, cx);
        let (this, panel) = (cx.weak_entity(), self.term.clone());
        let data = self.backend.dirs.data.clone();
        // A first render can read its workspace to start the initial tab. Release the workspace
        // borrow first. Recheck the owner in case a second request arrived in this frame.
        window.defer(cx, move |window, cx| {
            if !this
                .read_with(cx, |w, _| w.detached_terminal.is_none() && w.project().is_some_and(|p| p.root == root))
                .unwrap_or(false)
            {
                return;
            }
            let screens: Vec<_> = cx.displays().iter().map(|d| d.bounds()).collect();
            let bounds = opening_bounds(crate::session::ui_load(&data, BOUNDS_KEY), &screens);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                app_id: cfg!(target_os = "linux").then(|| crate::backend::IDENTITY.to_string()),
                ..Default::default()
            };
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title(&format!("Terminal — {}", root.display()));
                focus(&panel, window, cx);
                cx.new(|cx| {
                    let bounds = cx.observe_window_bounds(window, move |_, window, _| remember_bounds(&data, window));
                    DetachedTerminal { panel, _bounds: bounds }
                })
            });
            this.update(cx, |w, cx| {
                match opened {
                    Ok((handle, _)) => {
                        w.detached_terminal = Some(handle);
                        if w.bottom == Some(ToolId::Terminal) {
                            w.bottom = None;
                        }
                    }
                    Err(e) => {
                        w.open_tool(ToolId::Terminal, window, cx);
                        w.notify(Level::Error, format!("Cannot detach Terminal. {e}"), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    /// Called by the project window. Closing the child from the platform or its Dock button
    /// instead runs watch_terminal. Both paths restore focus to the same terminal.
    pub fn dock_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_detached_terminal(cx);
        self.open_tool(ToolId::Terminal, window, cx);
    }

    pub(super) fn close_detached_terminal(&mut self, cx: &mut App) {
        if let Some(handle) = self.detached_terminal.take() {
            handle.update(cx, |_, window, _| window.remove_window()).ok();
        }
    }

    pub(crate) fn in_terminal_window(
        &self,
        window: &mut Window,
        cx: &mut App,
        f: impl FnOnce(&mut TermPanel, &mut Window, &mut Context<TermPanel>) + 'static,
    ) {
        let panel = self.term.clone();
        if let Some(handle) = self.detached_terminal {
            cx.defer(move |cx| {
                handle.update(cx, |_, window, cx| panel.update(cx, |t, cx| f(t, window, cx))).ok();
            });
        } else {
            window.defer(cx, move |window, cx| panel.update(cx, |t, cx| f(t, window, cx)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_terminal_window_opens_where_it_was_while_that_is_on_a_screen() {
        let screen = [Bounds::new(point(px(0.), px(0.)), size(px(1440.), px(900.)))];
        let at = |b: Bounds<Pixels>| [b.origin.x, b.origin.y, b.size.width, b.size.height].map(f32::from);
        assert_eq!(at(opening_bounds(None, &screen)), [100., 100., 960., 580.]);
        assert_eq!(at(opening_bounds(Some([300., 200., 700., 400.]), &screen)), [300., 200., 700., 400.]);
        let gone = opening_bounds(Some([1900., 200., 700., 400.]), &screen);
        assert_eq!(at(gone), [100., 100., 700., 400.], "the screen it was on is gone: only the size stays");
        assert_eq!(at(opening_bounds(Some([0., 0., 20., 10.]), &screen)), [100., 100., 960., 580.]);
    }
}
