//! The process and its project session: start-up, single instance, log file, recovery and translations.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

#[cfg(unix)]
pub mod instance;
#[cfg(windows)]
#[path = "app/instance_windows.rs"]
pub mod instance;
pub mod locale;
pub mod log;
pub mod recovery;
pub mod serial;
pub mod session;
#[cfg(unix)]
pub mod signals;
pub mod startup;
