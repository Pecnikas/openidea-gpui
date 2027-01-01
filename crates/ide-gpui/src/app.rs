//! The process and its project session: the host bridge, start-up, single instance, recovery and translations.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod backend;
pub mod commands;
pub mod filelinks;
#[cfg(unix)]
pub mod instance;
pub mod locale;
pub mod recovery;
pub mod serial;
pub mod session;
#[cfg(unix)]
pub mod signals;
pub mod startup;
pub mod trust;
