//! Code intelligence shared by all languages: the language-server client, hints, documentation and navigation fallbacks.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod analysis;
pub mod cmdform;
pub mod doclinks;
pub mod edits;
pub mod hints;
pub mod importhint;
pub mod importpaste;
pub mod lsp;
pub mod lspconsole;
pub mod overloads;
pub mod quickdoc;
pub mod refactor;
pub mod reformat;
pub mod syntaxnav;
pub mod toolprompt;
pub mod typeinfo;
