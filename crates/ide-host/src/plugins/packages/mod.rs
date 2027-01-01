//! Plugins as packages: the marketplace, installing, updates and what a package shows about itself.

pub mod docs;
pub(in crate::plugins) mod install;
pub(in crate::plugins) mod install_set;
pub mod intellij;
pub(in crate::plugins) mod linked_watch;
pub(in crate::plugins) mod market;
pub(in crate::plugins) mod pending_updates;
pub(in crate::plugins) mod screenshots;
