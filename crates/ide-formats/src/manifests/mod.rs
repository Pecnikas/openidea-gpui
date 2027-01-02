//! Dependency and build files: what the parts of a declaration are, so that a package, its version or a command looks the
//! same in all of them. The colours of the file's own language stay; these are laid over them.
//!
//! pip's requirements files have a reader of their own, `ide_language::conf::lines`, which uses the same colours.
//!
//! A file is read on every keystroke, and most of the time while it is being written: nothing here gives up on a
//! mistake. A string that is not closed ends with its line.

mod apple;
mod golang;
mod gradle;
mod gradle_kotlin;
mod gradle_words;
pub mod links;
#[cfg(test)]
mod links_tests;
pub mod npm;
mod scan;
mod shell;
#[cfg(test)]
mod tests;
mod versions;

use crate::value::Span;
use std::path::Path;

/// What a part of a declaration is. One role has one colour in every file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The name of a package, module, crate, plugin or script.
    Package,
    /// What a package's name is under: `com.squareup.okhttp3`, `@scope/`, `github.com/owner/`.
    Group,
    /// What joins a group, a name and a version.
    Joint,
    /// Plain values.
    Text,
    Version,
    /// What limits a version: `^`, `~>`, `>=`.
    Range,
    /// An optional part of a package: `standard` in `uvicorn[standard]`.
    Extra,
    /// A folder, a URL or a repository that a package comes from.
    Source,
    /// Details nobody reads: hashes, the time and commit in a pseudo-version, a module that is named again.
    Muted,
    Keyword,
    Separator,
    Comment,
    Annotation,
    /// A variable of a template or the environment.
    Variable,
    /// The name of a distribution in a requirement, and what joins two markers.
    Distribution,
    /// The version in a requirement.
    Release,
    /// What a marker asks of the environment: `python_version`.
    Marker,
    /// What a command runs, and a function an entry point leads to.
    Program,
    Flag,
    /// A call whose class has a DSL marker: `plugins { … }`, `id("…")`.
    Marked,
    /// A call of an extension function, or of one that is in no class: `dependencies { … }`, `println(…)`.
    Extension,
    /// An extension property, or what Kotlin makes of a getter: `tasks`, `mainClass`.
    Property,
    /// Such a property that can be set: `group`, `version`.
    Mutable,
    /// Any property in Groovy.
    Field,
    /// A static method in Groovy: `JavaLanguageVersion.of`.
    Static,
    /// The name of an argument: `group = "…"` between the brackets of a call.
    Argument,
}

/// Parts of a text, in order and apart from each other. Bytes.
pub type Paints = Vec<(Span, Role)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manifest {
    PackageJson,
    Cargo,
    Pyproject,
    /// Gradle's `libs.versions.toml`.
    Catalog,
    GradleKotlin,
    GradleGroovy,
    /// `go.mod` and `go.work`.
    GoMod,
    GoSum,
    /// `Podfile`, a podspec, and fastlane's `Pluginfile`, whose lines read the same.
    Podfile,
    Fastfile,
    /// An option of a fastlane action on each line: `Appfile`, `Gymfile`.
    FastlaneSettings,
    PackageSwift,
    /// The `Package.resolved` of a Swift package.
    PackageResolved,
}

impl Manifest {
    pub fn of(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        Some(match name {
            "package.json" => Self::PackageJson,
            "Cargo.toml" => Self::Cargo,
            "pyproject.toml" => Self::Pyproject,
            "go.mod" | "go.work" => Self::GoMod,
            "go.sum" | "go.work.sum" => Self::GoSum,
            "Podfile" | "Pluginfile" => Self::Podfile,
            "Fastfile" => Self::Fastfile,
            "Appfile" | "Matchfile" | "Gymfile" | "Scanfile" | "Deliverfile" | "Snapfile" | "Precheckfile"
            | "Trainerfile" | "Screengrabfile" | "Supplyfile" => Self::FastlaneSettings,
            "Package.swift" => Self::PackageSwift,
            "Package.resolved" => Self::PackageResolved,
            _ if name.ends_with(".podspec") => Self::Podfile,
            _ if name.ends_with(".versions.toml") => Self::Catalog,
            _ if name.ends_with(".gradle.kts") => Self::GradleKotlin,
            _ if name.ends_with(".gradle") => Self::GradleGroovy,
            _ => return None,
        })
    }

    /// Longer texts keep the colours of their language only. A `go.sum` has nothing else, and is read in one go.
    fn max_bytes(self) -> usize {
        if self == Self::GoSum { 8 << 20 } else { 1 << 20 }
    }

    /// The parts of `text`; empty when it is too long to be read on every keystroke.
    pub fn paints(self, text: &str) -> Paints {
        if text.len() > self.max_bytes() {
            return Vec::new();
        }
        let mut out = Vec::new();
        match self {
            Self::PackageJson => npm::paint(text, &mut out),
            Self::Cargo => scan::toml(text, &mut |at| versions::cargo(text, &at, &mut out)),
            Self::Pyproject => scan::toml(text, &mut |at| versions::pyproject(text, &at, &mut out)),
            Self::Catalog => scan::toml(text, &mut |at| versions::catalog(text, &at, &mut out)),
            Self::GradleKotlin => gradle_kotlin::paint(text, &mut out),
            Self::GradleGroovy => gradle::paint(text, &mut out),
            Self::GoMod => golang::module(text, &mut out),
            Self::GoSum => golang::sums(text, &mut out),
            Self::Podfile => apple::ruby(ide_language::apple::podfile_paints(text), text, &mut out),
            Self::Fastfile => apple::ruby(ide_language::apple::fastfile_paints(text, false), text, &mut out),
            Self::FastlaneSettings => apple::ruby(ide_language::apple::fastfile_paints(text, true), text, &mut out),
            Self::PackageSwift => apple::package_swift(text, &mut out),
            Self::PackageResolved => scan::json(text, &mut |at| apple::resolved(text, &at, &mut out)),
        }
        out.retain(|(span, _)| !span.is_empty());
        debug_assert!(out.windows(2).all(|w| w[0].0.end <= w[1].0.start), "{out:?}");
        out
    }
}
