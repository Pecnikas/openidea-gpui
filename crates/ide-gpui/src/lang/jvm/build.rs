//! Maven, Gradle and sbt: their tool windows, build files and version catalogs.

pub mod catalog;
pub mod cataloglookup;
pub mod daemons;
pub mod depanalyzer;
pub mod gradle;
pub mod loadchanges;
pub mod maven;
pub mod pomcomplete;
pub mod pomdup;
pub mod pommodel;
pub mod sbt;
mod sync;
pub mod syncoutput;

use std::path::Path;

/// The settings script of a Gradle build, and the build script of each of its projects.
pub(crate) const GRADLE_SETTINGS: [&str; 2] = ["settings.gradle.kts", "settings.gradle"];
pub(crate) const GRADLE_SCRIPTS: [&str; 2] = ["build.gradle.kts", "build.gradle"];

/// Whether `dir` is the top of a Gradle build.
pub(crate) fn is_gradle_root(dir: &Path) -> bool {
    GRADLE_SETTINGS.iter().any(|name| dir.join(name).exists())
}
