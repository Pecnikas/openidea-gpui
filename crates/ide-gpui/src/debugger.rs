//! The debugger: sessions, breakpoints and the views of the Debug window.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod attachdlg;
pub mod bpdialog;
pub mod breakpoints;
pub mod dbgdata;
pub mod debug;
pub mod exprfield;
pub mod memview;
