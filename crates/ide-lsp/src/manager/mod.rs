//! The methods of [`crate::LspManager`], one file per feature.

pub(crate) mod actions;
pub(crate) mod completion;
pub(crate) mod configuration;
pub(crate) mod dart;
pub(crate) mod decorations;
pub(crate) mod documents;
pub(crate) mod file_operations;
pub(crate) mod formatting;
pub(crate) mod hooks;
pub(crate) mod kotlin;
pub(crate) mod lifecycle;
pub(crate) mod lookup;
pub(crate) mod navigation;
pub(crate) mod references;
pub(crate) mod rename;
pub(crate) mod requests;
pub(crate) mod status;
pub(crate) mod symbols;
pub(crate) mod virtual_documents;
pub(crate) mod watched_files;
