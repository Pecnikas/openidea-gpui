//! The Project view and what it creates or exports: the tree, module roots, new files and projects.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod depupdates;
pub mod exporthtml;
pub mod exportpages;
pub mod filetypes;
pub(crate) mod homepath;
pub mod installdeps;
pub mod librarypath;
pub mod modules;
pub mod newfile;
pub mod newproject;
pub mod scratch;
pub mod tree;
pub mod unlinked;
