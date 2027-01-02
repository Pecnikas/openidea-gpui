//! The files of the iOS toolchain, read without running any of it: fastlane's `Fastfile`, CocoaPods' `Podfile` and
//! `Podfile.lock`, Swift packages (`Package.swift`, `Package.resolved`) and Xcode's `project.pbxproj`.
//!
//! Everything here is a pure function of texts. Rows are 0-based lines; spans are bytes. A file is read while it is
//! being written, so nothing gives up on a mistake: what cannot be read is left out.

pub mod fastlane;
mod paints;
pub mod pbxproj;
pub mod plist;
pub mod pods;
mod ruby;
pub mod settings;
pub mod spm;
#[cfg(test)]
mod tests;
pub mod uitest;

pub use paints::{Paint, fastfile_paints, podfile_paints};

/// Texts above this are not read.
pub const MAX_BYTES: usize = 1024 * 1024;

/// A lock file or a project file of a large app goes over [`MAX_BYTES`].
pub const MAX_GENERATED_BYTES: usize = 32 * 1024 * 1024;
