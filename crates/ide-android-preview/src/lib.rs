//! Android layout and Jetpack Compose preview engine management, JDK resolution,
//! resource merging, PNG caching, and resident JVM worker orchestration.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod cache;
pub mod compose;
pub mod engine;
pub mod jdk;
pub mod res;
pub mod worker;
