//! The editor tab and editing commands that need only the text.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod actions;
pub mod caretmove;
pub mod editor;
pub mod fileusages;
pub mod find;
pub mod indent;
pub mod paint;
pub mod recorder;
pub mod snippets;
pub mod typing;
pub mod vim;
