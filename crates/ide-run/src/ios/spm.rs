//! Swift packages, of a `Package.swift` and of an Xcode project: what is asked for, what is pinned, and what the
//! packages that were fetched ask for themselves.

use super::{config, read_text};
use crate::RunConfig;
use ide_core::project_roots::{SEARCH_DEPTH, children, discover_matching};
use ide_language::apple::pbxproj;
use ide_language::apple::spm::{PackageRequest, Pin, identity_of, manifest_name, parse_manifest, parse_resolved};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageProject {
    pub dir: PathBuf,
    pub name: String,
    /// The `Package.swift`, or the `.xcodeproj` that lists the packages.
    pub manifest: PathBuf,
    /// `-project` or `-workspace` and its bundle, for an Xcode project.
    pub container: Option<(String, PathBuf)>,
    pub requests: Vec<PackageRequest>,
    pub pins: Vec<Pin>,
    /// `Package.resolved`, where it is or would be.
    pub resolved: PathBuf,
    /// What each fetched package depends on, by identity. Known for `Package.swift` only: Xcode keeps its packages in
    /// DerivedData.
    pub needs: BTreeMap<String, Vec<String>>,
}

impl PackageProject {
    pub fn pin(&self, identity: &str) -> Option<&Pin> {
        self.pins.iter().find(|p| p.identity == identity)
    }

    /// The pins that only other packages ask for.
    pub fn transitive(&self) -> Vec<&Pin> {
        self.pins.iter().filter(|p| !self.requests.iter().any(|r| r.identity == p.identity)).collect()
    }
}

/// Where SwiftPM puts the packages it fetches.
const CHECKOUTS: &str = ".build/checkouts";

fn of_manifest(dir: &Path) -> Option<PackageProject> {
    let manifest = dir.join("Package.swift");
    let text = read_text(&manifest)?;
    let resolved = dir.join("Package.resolved");
    let pins = read_text(&resolved).map(|text| parse_resolved(&text)).unwrap_or_default();
    let mut needs = BTreeMap::new();
    for checkout in std::fs::read_dir(dir.join(CHECKOUTS)).into_iter().flatten().flatten() {
        let Some(text) = read_text(&checkout.path().join("Package.swift")) else { continue };
        // Packages that only the tests of a dependency use are not fetched, and not pinned.
        let pinned = |r: &PackageRequest| pins.iter().any(|p| p.identity == r.identity);
        let asked = parse_manifest(&text).into_iter().filter(pinned).map(|r| r.identity).collect();
        needs.insert(identity_of(&checkout.file_name().to_string_lossy()), asked);
    }
    let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    Some(PackageProject {
        dir: dir.to_path_buf(),
        name: manifest_name(&text).unwrap_or(folder),
        manifest,
        container: None,
        requests: parse_manifest(&text),
        pins,
        resolved,
        needs,
    })
}

fn of_xcode(dir: &Path, project: &Path) -> Option<PackageProject> {
    let text = read_text(&project.join("project.pbxproj"))?;
    // Most projects have no package: the file is read whole only for those that do.
    if !text.contains("SwiftPackageReference") {
        return None;
    }
    let requests = pbxproj::parse(&text).packages;
    if requests.is_empty() {
        return None;
    }
    let workspace = crate::xcode::root_workspace(dir);
    let (flag, container, inner) = match workspace {
        Some(workspace) => ("-workspace", workspace.clone(), workspace),
        None => ("-project", project.to_path_buf(), project.join("project.xcworkspace")),
    };
    let resolved = inner.join("xcshareddata/swiftpm/Package.resolved");
    Some(PackageProject {
        dir: dir.to_path_buf(),
        name: project.file_stem()?.to_string_lossy().into_owned(),
        manifest: project.to_path_buf(),
        container: Some((flag.to_owned(), container)),
        requests,
        pins: read_text(&resolved).map(|text| parse_resolved(&text)).unwrap_or_default(),
        resolved,
        needs: BTreeMap::new(),
    })
}

fn is_xcodeproj(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "xcodeproj")
}

pub(super) fn read_all(root: &Path) -> Vec<PackageProject> {
    let marked = |dir: &Path| dir.join("Package.swift").is_file() || children(dir).iter().any(|p| is_xcodeproj(p));
    let mut out = Vec::new();
    for dir in discover_matching(root, SEARCH_DEPTH, false, marked) {
        if crate::xcode::is_pods_dir(&dir) || is_xcodeproj(&dir) {
            continue;
        }
        out.extend(of_manifest(&dir));
        out.extend(children(&dir).iter().filter(|p| is_xcodeproj(p)).filter_map(|p| of_xcode(&dir, p)));
    }
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageCommand {
    Resolve,
    Update,
    UpdateOne(String),
    /// Deletes `.build` with everything fetched and built.
    Reset,
}

/// The configuration that runs `command`; an Xcode project resolves with `xcodebuild`, which has no command for the
/// others.
pub fn package_config(project: &PackageProject, command: &PackageCommand) -> Option<RunConfig> {
    let (name, program, args) = match (&project.container, command) {
        (Some((flag, container)), PackageCommand::Resolve) => {
            let bundle = container.file_name()?.to_string_lossy().into_owned();
            let args = vec!["-resolvePackageDependencies".to_owned(), flag.clone(), bundle];
            ("xcodebuild -resolvePackageDependencies".to_owned(), "xcodebuild", args)
        }
        (Some(_), _) => return None,
        (None, command) => {
            let words: &[&str] = match command {
                PackageCommand::Resolve => &["package", "resolve"],
                PackageCommand::Update => &["package", "update"],
                PackageCommand::UpdateOne(identity) => &["package", "update", identity],
                PackageCommand::Reset => &["package", "reset"],
            };
            (format!("swift {}", words.join(" ")), "swift", words.iter().map(|w| (*w).to_owned()).collect())
        }
    };
    Some(config(format!("{name}:{}", project.manifest.display()), name, "shell", program, args, &project.dir))
}

/// The command whose output `parse_dry_run` reads.
pub fn packages_outdated_command() -> (String, Vec<String>) {
    ("swift".to_owned(), ["package", "update", "--dry-run"].map(str::to_owned).to_vec())
}
