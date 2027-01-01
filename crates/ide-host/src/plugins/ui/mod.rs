//! What plugins add to the windows: menus, views, web views, search and version control actions.

pub mod commit;
pub(in crate::plugins) mod console_rules;
pub(in crate::plugins) mod diff_review;
pub(in crate::plugins) mod git_actions;
pub mod search;
pub mod ui_points;
pub mod views;
pub mod web;
