//! What the build and project files of a project say, read from their text and from the folders around them: the
//! Kotlin Multiplatform source set of a file, the Cargo target it belongs to, the package of a Go folder, the services
//! of a Compose file, the assemblies of a Unity project.
//!
//! No UI type and no host: the crate builds beside `ide-host`, and its tests run without the app.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod cargotargets;
pub mod compose;
pub mod gopackage;
pub mod kmp;
pub mod unitytree;
