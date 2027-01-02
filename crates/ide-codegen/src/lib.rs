//! Code the IDE writes from text alone: what Generate adds to a C or C++ class, and the types a JSON sample
//! stands for, with their Rust declarations.
//!
//! No UI type and no host: the crate builds beside `ide-host`, and its tests run without the app.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod cppgen;
pub mod jsonrust;
pub mod jsontypes;
