//! Dependency and build files: what the parts of a declaration are, so that a package, its version or a command looks the
//! same in all of them. The colours of the file's own language stay; these are laid over them.
//!
//! pip's requirements files have a reader of their own, `ide_language::conf::lines`, which uses the same colours.
//!
//! A file is read on every keystroke, and most of the time while it is being written: nothing here gives up on a
//! mistake. A string that is not closed ends with its line.

mod golang;
mod gradle;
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
    /// What a package's name is under (`com.squareup.okhttp3`), and other plain values.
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
    /// A variable of a template or the environment.
    Variable,
    /// What a marker asks of the environment: `python_version`.
    Marker,
    /// What a command runs, and a function an entry point leads to.
    Program,
    Flag,
    /// A block of a build script: `dependencies { … }`.
    Block,
    /// A call in a build script, and the words between its parts: `id("…") version "…"`.
    Call,
    /// What a build script assigns: `group = "…"`.
    Property,
    /// What a dependency is for: `implementation`.
    Scope,
    /// A dependency that is passed on to the users of the module: `api`.
    ScopeApi,
    /// A dependency of tests: `testImplementation`.
    ScopeTest,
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
            Self::GradleKotlin => gradle::paint(text, false, &mut out),
            Self::GradleGroovy => gradle::paint(text, true, &mut out),
            Self::GoMod => golang::module(text, &mut out),
            Self::GoSum => golang::sums(text, &mut out),
        }
        out.retain(|(span, _)| !span.is_empty());
        debug_assert!(out.windows(2).all(|w| w[0].0.end <= w[1].0.start), "{out:?}");
        out
    }
}
