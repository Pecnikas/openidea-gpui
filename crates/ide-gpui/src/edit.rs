//! The editor tab and editing commands that need only the text.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod actions;
pub mod caretmove;
pub mod carets;
pub mod docsync;
pub mod editor;
pub mod fileusages;
pub mod find;
pub mod humps;
pub mod identcase;
pub mod indent;
pub mod literals;
pub mod paint;
pub mod recorder;
pub mod saveclean;
pub mod snippets;
pub mod typing;
pub mod vim;
