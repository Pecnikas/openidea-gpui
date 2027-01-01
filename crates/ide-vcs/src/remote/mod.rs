//! Cloning, remotes and what a push would do.

pub(crate) mod clone;
#[cfg(test)]
mod clone_tests;
pub(crate) mod github_credential;
pub(crate) mod incoming;
pub(crate) mod push_preview;
pub(crate) mod push_report;
pub(crate) mod remotes;
