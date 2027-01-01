//! Native notebook documents and owned Jupyter kernel sessions.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod document;
#[cfg(any(test, feature = "fuzzing"))]
pub mod fuzz;
pub mod kernel;

pub use document::{NotebookCell, NotebookDocument, NotebookEdit, NotebookSnapshot};
