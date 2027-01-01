//! Other machines and containers: remote projects, deployment, Docker services and credential prompts.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod askpass;
pub mod compose;
pub mod deploy;
pub mod remote;
pub mod services;
