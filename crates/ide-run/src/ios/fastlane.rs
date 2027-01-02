//! fastlane: where a project's `Fastfile` is, its lanes with those of the files it imports, and how a lane runs.

use super::{bundled, config, read_text, through_bundler};
use crate::RunConfig;
use ide_language::apple::fastlane::{Fastfile, Lane, parse};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

/// A folder that `fastlane` runs in.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FastlaneProject {
    pub dir: PathBuf,
    pub fastfile: PathBuf,
    /// Runs as `bundle exec fastlane`.
    pub bundler: bool,
    pub default_platform: Option<String>,
    /// Each with the file it is in: the `Fastfile` or one it imports.
    pub lanes: Vec<(PathBuf, Lane)>,
}

/// Where fastlane looks for its file, from the folder it runs in.
const PLACES: [&str; 3] = ["fastlane/Fastfile", ".fastlane/Fastfile", "Fastfile"];

/// Imports that go further are not followed.
const MAX_FILES: usize = 32;

fn fastfile(dir: &Path) -> Option<PathBuf> {
    // `fastlane/` itself is run from the folder above it.
    let own = dir.file_name().is_some_and(|n| n == "fastlane" || n == ".fastlane");
    PLACES.iter().filter(|p| !own || p.contains('/')).map(|p| dir.join(p)).find(|p| p.is_file())
}

pub(crate) fn is_project(dir: &Path) -> bool {
    fastfile(dir).is_some()
}

/// Whether an import is written relative to its file. Any other may name a network share, which Windows signs in to as
/// soon as it is asked for a file, and lanes are read before the project is trusted.
fn is_beside(import: &Path) -> bool {
    matches!(import.components().next(), Some(Component::Normal(_) | Component::CurDir | Component::ParentDir))
}

/// The lanes of `file` and of what it imports. A lane that is declared again replaces the earlier one.
pub fn lanes_of(file: &Path) -> (Fastfile, Vec<(PathBuf, Lane)>) {
    let mut lanes: Vec<(PathBuf, Lane)> = Vec::new();
    let mut read: Vec<PathBuf> = Vec::new();
    let mut open = vec![file.to_path_buf()];
    let mut first = None;
    while let Some(path) = open.pop() {
        if read.len() >= MAX_FILES || read.contains(&path) {
            continue;
        }
        let Some(text) = read_text(&path) else { continue };
        let found = parse(&text);
        let dir = path.parent().unwrap_or(Path::new(""));
        let imports = found.imports.iter().rev().map(Path::new).filter(|import| is_beside(import));
        open.extend(imports.map(|import| ide_core::project_roots::resolve(dir, import)));
        for lane in &found.lanes {
            // The importing file is read first, and its own lane wins.
            if !lanes.iter().any(|(_, known)| known.name == lane.name && known.platform == lane.platform) {
                lanes.push((path.clone(), lane.clone()));
            }
        }
        read.push(path);
        first.get_or_insert(found);
    }
    (first.unwrap_or_default(), lanes)
}

pub(super) fn read(dir: &Path, root: &Path) -> Option<FastlaneProject> {
    let fastfile = fastfile(dir)?;
    let (file, lanes) = lanes_of(&fastfile);
    Some(FastlaneProject {
        dir: dir.to_path_buf(),
        bundler: bundled(dir, root, "fastlane"),
        default_platform: file.default_platform,
        fastfile,
        lanes,
    })
}

/// The words of a typed line of options (`version:1.2 notes:"a b"`), as fastlane takes them.
pub fn lane_arguments(line: &str) -> Vec<String> {
    crate::import::split_args(line)
}

/// Runs `lane` with `options` in `dir`.
pub fn lane_config(dir: &Path, bundler: bool, lane: &Lane, options: &[String]) -> RunConfig {
    let path = lane.path();
    let args = path.split(' ').map(str::to_owned).chain(options.iter().cloned()).collect();
    let (command, args) = through_bundler(bundler, "fastlane", args);
    config(format!("fastlane:{path}"), format!("fastlane {path}"), "fastlane", &command, args, dir)
}

/// The lanes the command line can run, as run configurations.
pub(crate) fn detect(dir: &Path, out: &mut Vec<RunConfig>) {
    let Some(fastfile) = fastfile(dir) else { return };
    // Detection knows no project folder: a Gemfile counts up to the top of the repository.
    let top = dir.ancestors().find(|d| d.join(".git").exists()).unwrap_or(dir);
    let bundler = bundled(dir, top, "fastlane");
    for (_, lane) in lanes_of(&fastfile).1.iter().filter(|(_, lane)| !lane.private) {
        out.push(RunConfig { detected: true, cwd: None, ..lane_config(dir, bundler, lane, &[]) });
    }
}
