//! Editing logic of the app that needs only the text: no UI type and no host, so it builds beside `ide-host`
//! and its tests run without the app.
//!
//! Coordinates are 0-based lines and UTF-16 columns, as everywhere (`ide-core::text`).

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod carets;
pub mod command;
pub mod docsync;
pub mod humps;
pub mod identcase;
pub mod jsxtags;
pub mod literals;
pub mod marktags;
pub mod saveclean;
pub mod shorthand;
pub mod snippet;
pub mod vim;
