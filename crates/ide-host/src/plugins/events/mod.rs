//! Events to plugins: what is delivered, filtered and watched.

pub(in crate::plugins) mod event_paths;
pub(in crate::plugins) mod event_wake;
pub(in crate::plugins) mod external_watch;
pub(in crate::plugins) mod files_changed;
pub(in crate::plugins) mod problems_changed;
