//! The rows of the iOS Tools window: what its tree shows of the lanes, pods and packages of a project.

use ide_language::apple::fastlane::Lane;
use ide_language::apple::pods::Outdated;
use ide_run::ios::{FastlaneProject, IosTools, PackageProject, PodProject};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// What a row stands for; the numbers index [`IosTools`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Fastlane(usize),
    Lane(usize, usize),
    Pods(usize),
    /// A pod of a project, by name.
    Pod(usize, String),
    Packages(usize),
    /// A package of a project, by identity.
    Package(usize, String),
    /// A platform, a target, or a group of its own.
    Folder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Stays the same across reloads.
    pub key: String,
    pub depth: usize,
    pub node: Node,
    pub label: String,
    /// The label is a word of the window, and not a name from the project.
    pub own_word: bool,
    /// A version, or what a lane does.
    pub detail: String,
    /// The newer version there is.
    pub update: Option<String>,
    /// Something to do about it, as a word of the window.
    pub warning: Option<&'static str>,
    pub icon: &'static str,
    /// Whether it shows what is below it; `None` when there is nothing.
    pub open: Option<bool>,
}

/// What the tools said about newer versions, by the folder they ran in.
pub type Updates = HashMap<PathBuf, Vec<Outdated>>;

pub const NOT_INSTALLED: &str = "not installed";
pub const OUT_OF_DATE: &str = "needs pod install";
pub const NOT_RESOLVED: &str = "not resolved";

struct Tree<'a> {
    root: &'a Path,
    updates: &'a Updates,
    /// The rows that are not as they are at first: most are open, and what is indirect is folded.
    toggled: &'a HashSet<String>,
    out: Vec<Row>,
}

impl Tree<'_> {
    fn push(&mut self, key: &str, depth: usize, node: Node, label: &str, icon: &'static str) -> &mut Row {
        self.out.push(Row {
            key: key.to_owned(),
            depth,
            node,
            label: label.to_owned(),
            own_word: false,
            detail: String::new(),
            update: None,
            warning: None,
            icon,
            open: None,
        });
        let last = self.out.len() - 1;
        &mut self.out[last]
    }

    /// Gives the last row something below it; whether that shows.
    fn holds(&mut self, open_at_first: bool) -> bool {
        let Some(row) = self.out.last_mut() else { return false };
        let open = open_at_first != self.toggled.contains(&row.key);
        row.open = Some(open);
        open
    }

    /// A group with a name of ours.
    fn group(&mut self, key: &str, depth: usize, label: &'static str) -> bool {
        self.push(key, depth, Node::Folder, label, "folder").own_word = true;
        self.holds(false)
    }

    /// `name`, with the folder when it is not the project's own.
    fn title(&self, name: &str, dir: &Path) -> String {
        match dir.strip_prefix(self.root) {
            Ok(rel) if !rel.as_os_str().is_empty() => format!("{name} \u{b7} {}", ide_core::ipc_path::to_ipc(rel)),
            _ => name.to_owned(),
        }
    }

    fn update_of(&self, dir: &Path, name: &str) -> Option<String> {
        let found = self.updates.get(dir)?.iter().find(|o| o.name == name)?;
        Some(match found.allowed == found.latest || found.latest.is_empty() {
            true => found.latest.clone(),
            // The newest one is beyond what the Podfile allows.
            false if found.allowed == found.current => format!("({})", found.latest),
            false => format!("{} ({})", found.allowed, found.latest),
        })
    }

    fn fastlane(&mut self, at: usize, project: &FastlaneProject) {
        let key = format!("fastlane:{}", project.dir.display());
        let title = self.title("fastlane", &project.dir);
        self.push(&key, 0, Node::Fastlane(at), &title, "file-ruby").detail =
            if project.bundler { "bundle exec".into() } else { String::new() };
        if !self.holds(true) {
            return;
        }
        let of = |platform: Option<&str>, private: bool| {
            let lanes = project.lanes.iter().enumerate();
            let lanes = lanes.filter(|(_, (_, l))| l.private == private);
            let lanes = lanes.filter(|(_, (_, l))| l.platform.as_deref() == platform);
            lanes.map(|(i, (_, l))| (i, l)).collect::<Vec<_>>()
        };
        let platforms: BTreeSet<&str> = project.lanes.iter().filter_map(|(_, l)| l.platform.as_deref()).collect();
        // The platform that runs when none is named comes first.
        let default = project.default_platform.as_deref();
        let first = platforms.iter().copied().filter(|p| Some(*p) == default);
        let rest = platforms.iter().copied().filter(|p| Some(*p) != default);
        for platform in first.chain(rest) {
            if of(Some(platform), false).is_empty() {
                continue;
            }
            self.push(&format!("{key}:{platform}"), 1, Node::Folder, platform, "folder");
            if self.holds(true) {
                for (i, lane) in of(Some(platform), false) {
                    self.lane(&key, 2, at, i, lane);
                }
            }
        }
        for (i, lane) in of(None, false) {
            self.lane(&key, 1, at, i, lane);
        }
        let private: Vec<(usize, &Lane)> =
            project.lanes.iter().enumerate().filter(|(_, (_, l))| l.private).map(|(i, (_, l))| (i, l)).collect();
        if !private.is_empty() && self.group(&format!("{key}:private"), 1, "Private Lanes") {
            for (i, lane) in private {
                self.lane(&key, 2, at, i, lane);
            }
        }
    }

    fn lane(&mut self, key: &str, depth: usize, at: usize, index: usize, lane: &Lane) {
        let label = if lane.private { lane.path() } else { lane.name.clone() };
        let icon = if lane.private { "file-lock" } else { "build-task" };
        self.push(&format!("{key}:lane:{}", lane.path()), depth, Node::Lane(at, index), &label, icon).detail =
            lane.summary().to_owned();
    }

    fn pods(&mut self, at: usize, project: &PodProject) {
        let key = format!("pods:{}", project.dir.display());
        let title = self.title("CocoaPods", &project.dir);
        let version = project.lock.as_ref().and_then(|l| l.cocoapods.clone()).unwrap_or_default();
        let row = self.push(&key, 0, Node::Pods(at), &title, "folder-library");
        row.detail = version;
        row.warning = match (&project.installed, project.stale()) {
            (None, _) => Some(NOT_INSTALLED),
            (_, true) => Some(OUT_OF_DATE),
            _ => None,
        };
        if !self.holds(true) {
            return;
        }
        let mut targets: Vec<Option<&str>> = Vec::new();
        for pod in &project.podfile.pods {
            if !targets.contains(&pod.target.as_deref()) {
                targets.push(pod.target.as_deref());
            }
        }
        // One target needs no level of its own.
        let flat = targets.len() <= 1;
        for target in targets {
            let depth = if flat { 1 } else { 2 };
            if let Some(name) = target.filter(|_| !flat) {
                self.push(&format!("{key}:{name}"), 1, Node::Folder, name, "module");
                if !self.holds(true) {
                    continue;
                }
            }
            let own = project.podfile.pods.iter().filter(|p| p.target.as_deref() == target);
            for pod in own {
                let depth = if target.is_none() { 1 } else { depth };
                self.pod(&format!("{key}:{}", target.unwrap_or_default()), depth, at, project, &pod.name, &[]);
                if let Some(row) = self.out.iter_mut().rev().find(|r| r.node == Node::Pod(at, pod.name.clone())) {
                    let asked = match &pod.source {
                        Some((kind, _)) => kind.clone(),
                        None => pod.requirement.clone(),
                    };
                    row.detail = [std::mem::take(&mut row.detail), asked].join("  ").trim().to_owned();
                }
            }
        }
        let others = project.transitive();
        if !others.is_empty() && self.group(&format!("{key}:others"), 1, "Transitive Dependencies") {
            for name in others {
                self.pod(&format!("{key}:others"), 2, at, project, name, &[]);
            }
        }
    }

    /// A pod with those it needs; `above`: the pods it is listed under, which it is not listed again in.
    fn pod(&mut self, parent: &str, depth: usize, at: usize, project: &PodProject, name: &str, above: &[&str]) {
        let key = format!("{parent}/{name}");
        let root = name.split('/').next().unwrap_or(name);
        let update = self.update_of(&project.dir, root);
        let lock = project.lock.as_ref();
        let locked = lock.and_then(|l| l.version(name)).unwrap_or_default();
        let installed = project.installed.as_ref().and_then(|l| l.version(name));
        let row = self.push(&key, depth, Node::Pod(at, name.to_owned()), name, "package");
        row.update = update;
        row.detail = match installed {
            Some(installed) if installed != locked && !locked.is_empty() => format!("{installed} \u{2192} {locked}"),
            _ => locked.to_owned(),
        };
        let needs: Vec<&str> = lock
            .and_then(|l| l.pods.iter().find(|p| p.name == name))
            .map(|p| p.dependencies.iter().map(String::as_str).filter(|d| !above.contains(d) && *d != name).collect())
            .unwrap_or_default();
        if !needs.is_empty() && self.holds(false) {
            let above: Vec<&str> = above.iter().copied().chain([name]).collect();
            for need in needs {
                self.pod(&key, depth + 1, at, project, need, &above);
            }
        }
    }

    fn packages(&mut self, at: usize, project: &PackageProject) {
        let key = format!("spm:{}", project.manifest.display());
        let title = self.title("Swift Packages", &project.dir);
        let row = self.push(&key, 0, Node::Packages(at), &title, "file-swift");
        row.detail = project.name.clone();
        let remote = project.requests.iter().any(|r| !r.local);
        row.warning = (remote && project.pins.is_empty()).then_some(NOT_RESOLVED);
        if project.requests.is_empty() || !self.holds(true) {
            return;
        }
        for request in &project.requests {
            self.package(&key, 1, at, project, &request.identity, &[]);
            let node = Node::Package(at, request.identity.clone());
            if let Some(row) = self.out.iter_mut().rev().find(|r| r.node == node) {
                let asked = if request.local { request.location.clone() } else { request.requirement.clone() };
                row.detail = [std::mem::take(&mut row.detail), asked].join("  ").trim().to_owned();
            }
        }
        let others = project.transitive();
        if !others.is_empty() && self.group(&format!("{key}:others"), 1, "Transitive Dependencies") {
            for pin in others {
                self.package(&format!("{key}:others"), 2, at, project, &pin.identity, &[]);
            }
        }
    }

    fn package(
        &mut self,
        parent: &str,
        depth: usize,
        at: usize,
        project: &PackageProject,
        identity: &str,
        above: &[&str],
    ) {
        let key = format!("{parent}/{identity}");
        let update = self.update_of(&project.dir, identity).filter(|_| project.container.is_none());
        let pin = project.pin(identity);
        let row = self.push(&key, depth, Node::Package(at, identity.to_owned()), identity, "package");
        row.update = update;
        row.detail = pin.map(|p| p.label()).unwrap_or_default();
        let needs = project.needs.get(identity).into_iter().flatten().map(String::as_str);
        let needs: Vec<&str> = needs.filter(|n| !above.contains(n) && *n != identity).collect();
        if !needs.is_empty() && self.holds(false) {
            let above: Vec<&str> = above.iter().copied().chain([identity]).collect();
            for need in needs {
                self.package(&key, depth + 1, at, project, need, &above);
            }
        }
    }
}

pub fn rows(tools: &IosTools, updates: &Updates, root: &Path, toggled: &HashSet<String>) -> Vec<Row> {
    let mut tree = Tree { root, updates, toggled, out: Vec::new() };
    tools.fastlane.iter().enumerate().for_each(|(i, p)| tree.fastlane(i, p));
    tools.pods.iter().enumerate().for_each(|(i, p)| tree.pods(i, p));
    tools.packages.iter().enumerate().for_each(|(i, p)| tree.packages(i, p));
    tree.out
}
