//! View › Appearance modes: Distraction Free Mode hides the tool windows, stripes, toolbar and status bar and
//! centres the editor (the web's `distractionFree.ts`); Zen Mode is that in full screen (`zenMode.ts`);
//! Presentation Mode adds a larger editor font and the Presentation Assistant, which shows the name and
//! shortcut of each action run (`PresentationAssistant.tsx`). Leaving a mode restores what it hid.

use crate::shell::workspace::Workspace;
use crate::ui::theme::{self, metrics};
use gpui_kit::*;
use std::time::Duration;

actions!(view, [ToggleDistractionFreeMode, TogglePresentationMode, ToggleZenMode, TogglePresentationAssistant]);

/// How much larger the editor font is in presentation mode, in points over the current size (13 → 24).
pub const PRESENTATION_STEP: i32 = 11;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Normal,
    DistractionFree,
    Presentation,
    Zen,
}

impl Mode {
    /// Whether the chrome (tool windows, stripes, toolbar, status bar) is hidden.
    pub fn hides_chrome(self) -> bool {
        self != Mode::Normal
    }
}

/// What the Presentation Assistant shows for one action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Presented {
    pub title: String,
    pub shortcut: Option<String>,
}

/// `viewopts::ToggleSoftWrap` → `Toggle Soft Wrap`, for actions that have no menu title.
pub fn humanize(name: &str) -> String {
    let base = name.rsplit("::").next().unwrap_or(name);
    let mut out = String::new();
    for (i, c) in base.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push(' ');
        }
        out.push(if c == '_' { ' ' } else { c });
    }
    out
}

/// The title of an action: its menu label, else its name in words.
pub fn title_of(name: &str) -> String {
    crate::navigate::everywhere::action_titles()
        .into_iter()
        .find(|(_, n)| *n == name)
        .map_or_else(|| humanize(name), |(t, _)| t)
}

/// The text width of the centred column: `columns` characters of the code font and the gutter.
pub fn column_width(columns: u32) -> Pixels {
    px(columns.clamp(20, 500) as f32 * f32::from(crate::shell::viewopts::code_size()) * 0.6 + 72.)
}

impl Workspace {
    pub fn view_mode(&self) -> Mode {
        self.view_mode
    }

    /// This window came to the front: the app menu shows its mode and assistant state.
    pub fn sync_mode_menus(&self, cx: &mut App) {
        if MODE.get() != self.view_mode || ASSISTANT.get() != self.assistant_on {
            MODE.set(self.view_mode);
            ASSISTANT.set(self.assistant_on);
            cx.set_menus(crate::shell::menus::menus());
        }
    }

    /// Enters `mode`, or leaves it (back to the normal layout) when it is on.
    pub fn toggle_view_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let next = if self.view_mode == mode { Mode::Normal } else { mode };
        let before = self.view_mode;
        self.view_mode = next;
        // Presentation mode's larger font goes back to the size from before.
        if before == Mode::Presentation && self.presentation_zoom.take().is_some() {
            leave_presentation();
        }
        if next == Mode::Presentation {
            self.presentation_zoom = Some(enter_presentation());
        }
        let full = next == Mode::Zen || next == Mode::Presentation;
        if full != (before == Mode::Zen || before == Mode::Presentation) && full != window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        if next == Mode::DistractionFree {
            self.notify(
                crate::ui::prompt::Level::Info,
                "To exit Distraction Free Mode, use View | Exit Distraction Free Mode.",
                cx,
            );
        }
        MODE.set(next);
        cx.set_menus(crate::shell::menus::menus());
        cx.refresh_windows();
    }

    /// Presentation Assistant on or off outside presentation mode (`appearance.presentationAssistant.enabled`).
    pub fn toggle_presentation_assistant(&mut self, cx: &mut Context<Self>) {
        self.assistant_on = !self.assistant_on;
        ASSISTANT.set(self.assistant_on);
        let on = self.assistant_on.to_string();
        self.backend()
            .call(cx, move |host, w| async move {
                use ide_workspace::SettingsScope::Global;
                ide_host::ops::project::settings_set(
                    &host,
                    &w,
                    Global,
                    "appearance.presentationAssistant.enabled".into(),
                    on,
                )
                .map(drop)
            })
            .detach();
        cx.set_menus(crate::shell::menus::menus());
        cx.notify();
    }

    /// Whether the assistant shows the actions run now.
    pub fn assistant_active(&self) -> bool {
        self.assistant_on || self.view_mode == Mode::Presentation
    }

    /// The action the assistant shows, if any.
    pub fn presented(&self) -> Option<&Presented> {
        self.presented.as_ref().map(|(p, _)| p)
    }

    /// A keystroke ran `action`: the assistant shows it for a few seconds.
    pub fn present(&mut self, action: &dyn Action, keystroke: Option<String>, cx: &mut Context<Self>) {
        if !self.assistant_active() {
            return;
        }
        let presented = Presented { title: title_of(action.name()), shortcut: keystroke };
        self.presented_count += 1;
        let count = self.presented_count;
        let linger = Duration::from_secs(u64::from(self.assistant_seconds.clamp(1, 30)));
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(linger).await;
            this.update(cx, |this, cx| {
                if this.presented_count == count {
                    this.presented = None;
                    cx.notify();
                }
            })
            .ok();
        });
        self.presented = Some((presented, task));
        cx.notify();
    }

    /// The assistant's popup at the bottom of the window.
    pub(crate) fn assistant_popup(&self, cx: &App) -> Option<AnyElement> {
        let (shown, _) = self.presented.as_ref()?;
        let p = theme::palette(cx);
        Some(
            div()
                .absolute()
                .bottom(px(48.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .debug_selector(|| "presentation-assistant".into())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(16.))
                        .px(px(20.))
                        .py(px(10.))
                        .rounded(metrics::POPUP_RADIUS)
                        .border_1()
                        .border_color(p.border_popup)
                        .bg(p.popup)
                        .shadow(theme::popup_shadow(theme::is_dark(cx)))
                        .text_size(metrics::fs_ui() + px(7.))
                        .text_color(p.fg_strong)
                        .child(shown.title.clone())
                        .children(
                            shown
                                .shortcut
                                .clone()
                                .map(|s| div().text_color(p.fg_secondary).font_family(theme::UI_FONT).child(s)),
                        ),
                )
                .into_any_element(),
        )
    }
}

/// Whether a window is in Presentation mode.
pub(crate) fn presenting() -> bool {
    PRESENTING.get().0 > 0
}

fn enter_presentation() -> i32 {
    let (windows, saved) = PRESENTING.get();
    let saved = if windows == 0 { crate::shell::viewopts::editor_zoom() } else { saved };
    if windows == 0 {
        crate::shell::viewopts::set_editor_zoom(saved + PRESENTATION_STEP);
    }
    PRESENTING.set((windows + 1, saved));
    saved
}

pub(crate) fn leave_presentation() {
    let (windows, saved) = PRESENTING.get();
    PRESENTING.set((windows.saturating_sub(1), saved));
    if windows == 1 {
        crate::shell::viewopts::set_editor_zoom(saved);
    }
}

thread_local! {
    /// Windows in Presentation mode and the zoom from before the first one entered.
    static PRESENTING: std::cell::Cell<(usize, i32)> = const { std::cell::Cell::new((0, 0)) };
    static MODE: std::cell::Cell<Mode> = const { std::cell::Cell::new(Mode::Normal) };
    static ASSISTANT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The mode of the window that set it last, for the menu titles; UI thread only.
pub fn mode() -> Mode {
    MODE.get()
}

pub fn assistant() -> bool {
    ASSISTANT.get()
}

pub fn set_assistant(on: bool) {
    ASSISTANT.set(on);
}

/// The View menu items of the modes; their titles say whether they enter or exit.
pub fn menu_items() -> Vec<MenuItem> {
    let m = mode();
    let title = |mode: Mode, name: &str| format!("{} {name}", if m == mode { "Exit" } else { "Enter" });
    vec![
        MenuItem::action(title(Mode::DistractionFree, "Distraction Free Mode"), ToggleDistractionFreeMode),
        MenuItem::action(title(Mode::Presentation, "Presentation Mode"), TogglePresentationMode),
        MenuItem::action(title(Mode::Zen, "Zen Mode"), ToggleZenMode),
        MenuItem::action("Presentation Assistant", TogglePresentationAssistant).checked(assistant()),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn action_names_read_as_words() {
        assert_eq!(humanize("viewopts::ToggleSoftWrap"), "Toggle Soft Wrap");
        assert_eq!(humanize("Save"), "Save");
    }

    #[test]
    fn the_zoom_comes_back_after_the_last_presenting_window_leaves() {
        crate::shell::viewopts::set_editor_zoom(0);
        enter_presentation();
        enter_presentation();
        assert_eq!(crate::shell::viewopts::editor_zoom(), PRESENTATION_STEP);
        leave_presentation();
        assert_eq!(crate::shell::viewopts::editor_zoom(), PRESENTATION_STEP);
        leave_presentation();
        assert_eq!(crate::shell::viewopts::editor_zoom(), 0);
    }

    #[test]
    fn the_column_follows_the_width_setting() {
        assert!(column_width(120) > column_width(80));
        assert_eq!(column_width(1), column_width(20));
    }
}
