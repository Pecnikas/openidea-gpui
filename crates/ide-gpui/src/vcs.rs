//! Version control: Git, the diff viewer and comparisons, and the GitHub and GitLab views.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod blame;
pub mod branchcompare;
pub mod clone;
pub(crate) mod compare;
pub mod difftab;
pub mod dircompare;
pub mod forge;
pub mod git;
pub mod github;
pub mod gitlab;
pub mod ignoredadd;
pub mod issuelinks;
