//! Widgets and looks every feature shares: the theme, icons, dialogs, popups and pick lists.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod chooser;
pub mod ctxpop;
pub mod dialog;
pub mod editpreview;
pub mod fieldchooser;
pub mod filecolor;
pub mod fuzzy;
pub mod gfx;
pub mod icons;
pub mod look;
pub mod memberchooser;
pub mod prompt;
pub mod quick;
pub mod theme;
pub mod typedlayout;
