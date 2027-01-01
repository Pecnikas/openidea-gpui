//! Editor features plugins provide: completion and other providers, indexes, diagnostics and hints.

pub(crate) mod diagnostics;
pub(in crate::plugins) mod editor_context;
pub(in crate::plugins) mod hover;
pub mod index_ops;
pub(crate) mod injections;
pub(in crate::plugins) mod inlay_hints;
pub mod language_features;
pub mod navigation;
pub(in crate::plugins) mod providers;
pub(in crate::plugins) mod semantic_tokens;
pub(in crate::plugins) mod snippets;
