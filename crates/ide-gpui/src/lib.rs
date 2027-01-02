// Tests open their projects on this machine and may take them from the host; see `clippy.toml`.
#![cfg_attr(not(test), warn(clippy::disallowed_methods))]

pub mod ai;
pub mod app;
pub mod backend;
pub mod code;
pub mod config;
pub mod database;
pub mod debugger;
pub mod edit;
pub mod exec;
pub mod http;
pub mod infra;
pub mod lang;
pub mod navigate;
pub mod plugins;
pub mod project;
pub mod shell;
pub mod terminal;
pub mod testing;
pub mod ui;
pub mod vcs;
