//! What the build and project files of a project say, read from their text and from the folders around them: the
//! Kotlin Multiplatform source set of a file, the Cargo target it belongs to, the package of a Go folder, the services
//! of a Compose file, the assemblies of a Unity project, the names of a Makefile, what a `pom.xml` can hold, the
//! versions of npm packages and the conventions of a Rails application.
//!
//! No UI type and no host: the crate builds beside `ide-host`, and its tests run without the app.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

pub mod cargotargets;
pub mod compose;
pub mod gopackage;
pub mod kmp;
pub mod makefile_names;
pub mod npminstall;
pub mod npmversions;
pub mod pomcomplete;
pub mod rails;
pub mod unitytree;
