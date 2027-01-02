//! The main menu in the title bar of Linux and Windows, where no system draws one: a button opens the menus of
//! [`crate::shell::menus`] in place of the toolbar, and they close with the last popup. Help › About is here for all.

use crate::shell::workspace::Workspace;
use crate::ui::prompt::{Choice, Prompt};
use gpui_kit::component::GlobalState;
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::*;

actions!(help, [About, ShowMainMenu]);

/// Whether the window draws the menu itself.
pub const IN_WINDOW: bool = cfg!(not(target_os = "macos"));

#[derive(Default)]
pub struct MainMenu {
    bar: Option<Entity<AppMenuBar>>,
    _closed: Option<Subscription>,
}

impl MainMenu {
    /// The open menu bar.
    pub fn bar(&self) -> Option<&Entity<AppMenuBar>> {
        self.bar.as_ref()
    }
}

impl Workspace {
    /// Opens the first menu, or closes the open one. The menus are read anew: their check marks follow the settings.
    pub fn toggle_main_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !IN_WINDOW || self.main_menu.bar.is_some() {
            self.main_menu = MainMenu::default();
            return cx.notify();
        }
        let menus = crate::shell::menus::menus().into_iter().map(Menu::owned).collect();
        GlobalState::global_mut(cx).set_app_menus(menus);
        let bar = AppMenuBar::new(cx);
        let closed = cx.observe(&bar, |this, bar, cx| {
            if !bar.read(cx).is_open() {
                this.main_menu = MainMenu::default();
                cx.notify();
            }
        });
        bar.update(cx, |bar, cx| bar.open(0, window, cx));
        self.main_menu = MainMenu { bar: Some(bar), _closed: Some(closed) };
        cx.notify();
    }

    pub fn about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = about();
        let copied = text.clone();
        let prompt = Prompt {
            title: crate::app::locale::text("About OpenIDEA").to_string(),
            body: text,
            input: None,
            choices: vec![
                Choice::new("Close", |_, _, _| {}).refusal(),
                Choice::new("Copy and Close", move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(copied));
                })
                .primary(),
            ],
        };
        self.overlay().update(cx, |o, cx| o.ask(prompt, window, cx));
    }
}

/// What a report of a problem needs: the version, the build and the system.
pub fn about() -> String {
    format!("{}\n\n{} {}", crate::shell::entry::commands::version(), std::env::consts::OS, std::env::consts::ARCH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn about_names_the_version_and_the_system() {
        let text = about();
        assert!(text.contains(env!("CARGO_PKG_VERSION")) && text.contains(std::env::consts::ARCH), "{text}");
    }
}
