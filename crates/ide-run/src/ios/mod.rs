//! What the iOS Tools window shows of a project: the lanes of fastlane, the pods of CocoaPods and the Swift packages,
//! each read from its files, and the configurations that run their commands. Reading runs nothing of the project.

mod fastlane;
mod pods;
mod spm;
#[cfg(test)]
mod tests;

pub use fastlane::{FastlaneProject, lane_arguments, lane_config, lanes_of};
pub(crate) use fastlane::{detect as detect_fastlane, is_project as is_fastlane};
pub use pods::{PodCommand, PodProject, pod_config, pods_outdated_command};
pub use spm::{PackageCommand, PackageProject, package_config, packages_outdated_command};

use crate::RunConfig;
use ide_core::project_roots::{SEARCH_DEPTH, discover_matching};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IosTools {
    pub fastlane: Vec<FastlaneProject>,
    pub pods: Vec<PodProject>,
    pub packages: Vec<PackageProject>,
}

impl IosTools {
    pub fn is_empty(&self) -> bool {
        self.fastlane.is_empty() && self.pods.is_empty() && self.packages.is_empty()
    }
}

/// Reads the project at `root`, and the projects in the folders below it.
pub fn scan(root: &Path) -> IosTools {
    let dirs = |marked: fn(&Path) -> bool| discover_matching(root, SEARCH_DEPTH, false, marked);
    IosTools {
        fastlane: dirs(fastlane::is_project).iter().filter_map(|dir| fastlane::read(dir, root)).collect(),
        pods: dirs(|dir| dir.join("Podfile").is_file()).iter().filter_map(|dir| pods::read(dir, root)).collect(),
        packages: spm::read_all(root),
    }
}

/// Whether a change of `path` changes what [`scan`] reads.
pub fn is_source(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    matches!(
        name,
        "Fastfile"
            | "Gemfile"
            | "Gemfile.lock"
            | "Podfile"
            | "Podfile.lock"
            | "Manifest.lock"
            | "Package.swift"
            | "Package.resolved"
            | "project.pbxproj"
    )
}

fn read_text(path: &Path) -> Option<String> {
    let small = std::fs::metadata(path)
        .is_ok_and(|m| m.is_file() && m.len() <= ide_language::apple::MAX_GENERATED_BYTES as u64);
    small.then(|| std::fs::read_to_string(path).ok()).flatten()
}

/// Whether the nearest `Gemfile` from `dir` up to `root` names `gem`: its command then runs through `bundle exec`, in
/// the version the project asks for.
pub fn bundled(dir: &Path, root: &Path, gem: &str) -> bool {
    let inside = dir.ancestors().take_while(|d| d.starts_with(root));
    let gemfile = inside.map(|d| d.join("Gemfile")).find(|f| f.is_file());
    gemfile.is_some_and(|file| {
        let has =
            |path: PathBuf| read_text(&path).is_some_and(|text| ide_language::apple::fastlane::has_gem(&text, gem));
        has(file.with_file_name("Gemfile.lock")) || has(file)
    })
}

fn config(id: String, name: String, kind: &str, command: &str, args: Vec<String>, dir: &Path) -> RunConfig {
    RunConfig {
        id,
        name,
        kind: kind.to_owned(),
        command: command.to_owned(),
        args,
        cwd: Some(dir.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// `command args`, or `bundle exec command args`.
fn through_bundler(bundler: bool, command: &str, args: Vec<String>) -> (String, Vec<String>) {
    if bundler {
        ("bundle".to_owned(), ["exec", command].map(str::to_owned).into_iter().chain(args).collect())
    } else {
        (command.to_owned(), args)
    }
}
