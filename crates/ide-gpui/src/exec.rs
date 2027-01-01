//! Running programs: run configurations and their forms, gutter targets, launch, builds, console links, coverage and profiling.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod build;
pub mod buildtargets;
pub mod coverage;
pub mod envdialog;
pub mod exttools;
pub mod launch;
pub mod links;
pub(crate) mod logcalls;
pub(crate) mod loggerlinks;
pub mod profiler;
pub mod run;
pub mod runany;
pub mod runtypes;
pub mod targets;
