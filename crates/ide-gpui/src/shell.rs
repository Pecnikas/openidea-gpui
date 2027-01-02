//! The window around the editors: the workspace root view, menus, key bindings, title bar, status bar and view modes.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod ctxmenu;
pub mod entry;
pub mod groups;
pub mod keymap;
pub mod look;
pub mod mainmenu;
pub mod memory;
pub mod menus;
pub mod modes;
pub mod quicklists;
pub mod statusbar;
pub mod tbdialog;
pub mod titlebar;
pub mod toolbar;
pub mod viewopts;
pub mod welcome;
pub mod whatsnew;
pub mod wintabs;
pub mod workspace;
