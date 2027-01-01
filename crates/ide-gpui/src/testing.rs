//! Test results shared by all frameworks: the results tree, comparison, import, export and test creation.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod cucumber;
pub(crate) mod testcompare;
pub mod testcreate;
pub mod testexport;
pub(crate) mod testimport;
pub mod testtree;
