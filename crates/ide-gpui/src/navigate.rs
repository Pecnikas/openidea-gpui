//! Finding things: Search Everywhere, quick open, Find in Files, usages, hierarchy, structure, bookmarks, TODO and the back/forward history.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod bookmarks;
pub(crate) mod calculator;
pub mod everywhere;
pub mod find_popup;
pub mod findpreview;
pub mod gototest;
pub mod hierarchy;
pub mod markedfiles;
pub mod nav;
pub mod quick;
pub mod search;
pub mod structure;
pub mod swipe;
pub mod todo;
pub mod usagesettings;
