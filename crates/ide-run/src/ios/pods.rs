//! CocoaPods: what a `Podfile` asks for beside what is locked and installed, and the `pod` commands.

use super::{bundled, config, read_text, through_bundler};
use crate::RunConfig;
use ide_language::apple::pods::{PodLock, Podfile, parse_lock, parse_podfile};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodProject {
    pub dir: PathBuf,
    /// Runs as `bundle exec pod`.
    pub bundler: bool,
    pub podfile: Podfile,
    /// `Podfile.lock`, `None` before the first install.
    pub lock: Option<PodLock>,
    /// `Pods/Manifest.lock`: what is installed.
    pub installed: Option<PodLock>,
}

impl PodProject {
    /// Whether `pod install` has something to do: nothing is installed, or not what is locked.
    pub fn stale(&self) -> bool {
        self.installed.is_none() || self.installed != self.lock
    }

    /// The pods that only other pods ask for.
    pub fn transitive(&self) -> Vec<&str> {
        let root = |name: &'_ str| name.split('/').next().unwrap_or_default().to_owned();
        let asked: Vec<String> = self.podfile.pods.iter().map(|p| root(&p.name)).collect();
        let locked = self.lock.iter().flat_map(|l| l.versions().into_keys()).collect::<Vec<_>>();
        locked.into_iter().filter(|name| !asked.contains(&root(name))).collect()
    }
}

pub(super) fn read(dir: &Path, root: &Path) -> Option<PodProject> {
    let podfile = read_text(&dir.join("Podfile"))?;
    let lock = |path: &str| read_text(&dir.join(path)).map(|text| parse_lock(&text));
    Some(PodProject {
        dir: dir.to_path_buf(),
        bundler: bundled(dir, root, "cocoapods"),
        podfile: parse_podfile(&podfile),
        lock: lock("Podfile.lock"),
        installed: lock("Pods/Manifest.lock"),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PodCommand {
    Install,
    Update,
    /// `pod update <name>`.
    UpdateOne(String),
    RepoUpdate,
    Deintegrate,
}

impl PodCommand {
    fn args(&self) -> Vec<String> {
        let words: &[&str] = match self {
            Self::Install => &["install"],
            Self::Update => &["update"],
            // Pods are updated whole: a subspec is not a name `pod update` knows.
            Self::UpdateOne(name) => &["update", name.split('/').next().unwrap_or(name)],
            Self::RepoUpdate => &["repo", "update"],
            Self::Deintegrate => &["deintegrate"],
        };
        words.iter().map(|w| (*w).to_owned()).collect()
    }
}

pub fn pod_config(dir: &Path, bundler: bool, command: &PodCommand) -> RunConfig {
    let args = command.args();
    let name = format!("pod {}", args.join(" "));
    let (command, args) = through_bundler(bundler, "pod", args);
    config(format!("{name}:{}", dir.display()), name, "shell", &command, args, dir)
}

/// The command whose output `parse_outdated` reads.
pub fn pods_outdated_command(bundler: bool) -> (String, Vec<String>) {
    through_bundler(bundler, "pod", vec!["outdated".to_owned(), "--no-ansi".to_owned()])
}
