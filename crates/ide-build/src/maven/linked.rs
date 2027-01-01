//! POMs linked or unlinked by hand.

use super::{MavenModel, MavenProject};
use crate::maven::model::activation::ProfileActivation;
use crate::maven::reactor::{is_pom_file, reactor, top_level_poms};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The Maven POMs explicitly named in `linked`, including alternate `pom-*.xml` files.
/// Each path is canonicalized. Missing files are skipped without scanning directories.
pub(super) fn linked_poms(root: &Path, linked: &[String]) -> Vec<PathBuf> {
    let base = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut out: Vec<PathBuf> = Vec::new();
    for pom in linked {
        let Some(path) = dunce::canonicalize(base.join(pom.trim())).ok() else { continue };
        if is_linked_pom_file(&path) && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

fn is_linked_pom_file(path: &Path) -> bool {
    path.is_file() && path.file_name().and_then(|name| name.to_str()).is_some_and(pom_name_ok)
}

/// Identity of `path` (both canonical) within `root`: project-relative inside it,
/// otherwise the absolute path with forward slashes.
pub(super) fn project_rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// Canonical POM paths named by `linked`, keyed by the spelling to store and to
/// show so unlink removes the same entry settings hold. The first spelling wins.
pub(super) fn linked_identities(root: &Path, linked: &[String]) -> HashMap<PathBuf, String> {
    let mut out = HashMap::new();
    for entry in linked {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let Some(path) = dunce::canonicalize(root.join(entry)).ok() else { continue };
        if is_linked_pom_file(&path) {
            out.entry(path).or_insert_with(|| entry.replace('\\', "/"));
        }
    }
    out
}

/// Stable, deduplicated form of `poms` for `languages.java.maven.linkedProjects`.
/// An existing POM inside `root` is project-relative; one outside it is the canonical
/// absolute path. Spellings of the same file collapse to one entry. Unresolved POM
/// paths are kept, so a link survives an offline volume.
pub fn normalize_linked_poms(root: &Path, poms: &[String]) -> Vec<String> {
    let Some(root) = dunce::canonicalize(root).ok() else {
        let mut out = Vec::new();
        for pom in poms {
            let pom = normalized_pom(pom);
            if !pom.is_empty() && pom_name_ok(&pom) && !out.contains(&pom) {
                out.push(pom);
            }
        }
        return out;
    };
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for pom in poms {
        let pom = pom.trim();
        if pom.is_empty() {
            continue;
        }
        let key = match dunce::canonicalize(root.join(pom)) {
            Ok(path) if is_linked_pom_file(&path) => project_rel(&root, &path),
            Ok(_) => continue,
            Err(_) => {
                let fallback = normalized_pom(pom);
                let joined = root.join(pom);
                if !pom_name_ok(&fallback) || (joined.exists() && !is_linked_pom_file(&joined)) {
                    continue;
                }
                fallback
            }
        };
        if key.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        out.push(key);
    }
    out
}

/// Whether `path` is named as a POM that can be linked: `pom.xml` or `pom-*.xml`.
pub fn pom_name_ok(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lowercase;
    let name = if cfg!(windows) {
        lowercase = name.to_ascii_lowercase();
        lowercase.as_str()
    } else {
        name
    };
    name == "pom.xml"
        || name.strip_prefix("pom-").and_then(|name| name.strip_suffix(".xml")).is_some_and(|stem| !stem.is_empty())
}

/// Directories of linked `pom.xml` files inside `root` (canonical), each Maven project the
/// user linked in the opened folder.
pub fn internal_pom_dirs(root: &Path, linked: &[String]) -> Vec<PathBuf> {
    let base = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let linked: Vec<String> =
        linked.iter().filter(|pom| crate::may_be_inside(&base, &base.join(pom.trim()))).cloned().collect();
    let mut out = Vec::new();
    for pom in linked_poms(root, &linked) {
        let Some(dir) = pom.parent() else { continue };
        if dir.starts_with(&base) && !out.iter().any(|have| have == dir) {
            out.push(dir.to_path_buf());
        }
    }
    out
}

/// Directories of the Maven projects inside `root` (canonical): the linked ones and the
/// top-level ones found in it that are not unlinked. Exclusions (`skip_dir`) apply only to
/// discovery.
pub fn internal_build_dirs(
    root: &Path,
    settings: &ide_core::settings::MavenSettings,
    skip_dir: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let mut out = internal_pom_dirs(root, &settings.linked_projects);
    let base = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let unlinked: Vec<String> = settings.unlinked_projects.iter().map(|pom| normalized_pom(pom)).collect();
    for pom in top_level_poms(root, skip_dir) {
        let Ok(pom) = dunce::canonicalize(&pom) else { continue };
        let Some(dir) = pom.parent() else { continue };
        if !dir.starts_with(&base)
            || out.iter().any(|have| have == dir)
            || unlinked.contains(&normalized_pom(&project_rel(&base, &pom)))
            || unlinked.contains(&normalized_pom(&pom.to_string_lossy()))
        {
            continue;
        }
        out.push(dir.to_path_buf());
    }
    out
}

/// Directories of linked `pom.xml` files that sit outside `root` (the opened project
/// stays the root). Callers keep the outermost directory only. Modules a POM declares
/// outside its own directory are not included: a linked file cannot widen the indexed
/// tree to an arbitrary path.
pub fn external_pom_dirs(root: &Path, linked: &[String]) -> Vec<PathBuf> {
    let base = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut out = Vec::new();
    for pom in linked_poms(root, linked) {
        let Some(dir) = pom.parent() else { continue };
        if dir.starts_with(&base) || out.iter().any(|have| have == dir) {
            continue;
        }
        out.push(dir.to_path_buf());
    }
    out
}

/// Linked POMs inside the opened root that a folder scan doesn't reach: it stops at the
/// first folder with a `pom.xml` and follows only that project's modules, so a POM linked
/// below another Maven project's folder (a deployable module its parent doesn't list) is
/// never found. jdtls imports this way.
pub fn linked_poms_below_projects(root: &Path, linked: &[String]) -> Vec<PathBuf> {
    let base = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    linked_poms(root, linked)
        .into_iter()
        .filter(|pom| {
            let Some(dir) = pom.parent() else { return false };
            dir.starts_with(&base)
                && dir.ancestors().skip(1).take_while(|d| d.starts_with(&base)).any(|d| is_pom_file(&d.join("pom.xml")))
        })
        .collect()
}

/// Shared linkage decision for every Maven consumer, including modules outside a reactor directory.
#[derive(Default)]
pub struct UnlinkedProjects {
    poms: std::collections::BTreeSet<String>,
}

impl UnlinkedProjects {
    /// Reads only the unlinked POMs and their modules, not every POM of the project: the roots of a
    /// project need them on hot paths (every Find in Files).
    pub fn load(root: &Path, settings: &ide_core::settings::MavenSettings) -> Self {
        let mut result = Self::default();
        if settings.unlinked_projects.is_empty() {
            return result;
        }
        let activation = ProfileActivation::new(root, settings, &[], None);
        let canonical_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        for pom in &settings.unlinked_projects {
            let pom = normalized_pom(pom);
            let modules = reactor(root, &canonical_root.join(&pom), &activation, &[]).poms;
            result.poms.extend(modules.iter().map(|pom| normalized_pom(&project_rel(&canonical_root, pom))));
            result.poms.insert(pom);
        }
        result
    }

    pub fn from_model(model: &MavenModel, settings: &ide_core::settings::MavenSettings) -> Self {
        let mut result = Self::default();
        let mut pending = settings.unlinked_projects.clone();
        while let Some(pom) = pending.pop() {
            let pom = normalized_pom(&pom);
            if !result.poms.insert(pom.clone()) {
                continue;
            }
            if let Some(project) = model.projects.iter().find(|p| normalized_pom(&p.pom) == pom) {
                pending.extend(project.modules.iter().cloned());
            }
        }
        result
    }

    pub fn contains(&self, pom: &str) -> bool {
        self.poms.contains(&normalized_pom(pom))
    }

    pub fn poms(&self) -> impl Iterator<Item = &str> {
        self.poms.iter().map(String::as_str)
    }

    /// The POMs the Java language server should import when an unlinked POM is a module of a
    /// linked reactor, else `None` (excluding the unlinked directories is enough then).
    ///
    /// jdtls imports an aggregator together with all of its modules, whatever its import
    /// exclusions say, so a reactor keeping an unlinked module is left out; its other linked
    /// modules are listed on their own. Such an aggregator (`pom` packaging) has no sources.
    pub fn import_poms(&self, model: &MavenModel) -> Option<Vec<String>> {
        let linked: Vec<&MavenProject> = model.projects.iter().filter(|p| !self.contains(&p.pom)).collect();
        if !linked.iter().any(|p| p.modules.iter().any(|m| self.contains(m))) {
            return None;
        }
        let by_pom: std::collections::HashMap<String, &MavenProject> =
            model.projects.iter().map(|p| (normalized_pom(&p.pom), p)).collect();
        // Whether `pom`'s module tree reaches an unlinked POM.
        let reaches_unlinked = |pom: &str| {
            let mut seen = std::collections::HashSet::new();
            let mut pending = vec![normalized_pom(pom)];
            while let Some(pom) = pending.pop() {
                if !seen.insert(pom.clone()) {
                    continue;
                }
                let Some(project) = by_pom.get(&pom) else { continue };
                for module in &project.modules {
                    if self.contains(module) {
                        return true;
                    }
                    pending.push(normalized_pom(module));
                }
            }
            false
        };
        Some(linked.into_iter().filter(|p| !reaches_unlinked(&p.pom)).map(|p| normalized_pom(&p.pom)).collect())
    }

    pub fn filter(&self, model: &mut MavenModel) {
        let original = model.projects.len();
        model.projects.retain(|p| !self.contains(&p.pom));
        model.untracked_inputs |= original != model.projects.len();
        for project in &mut model.projects {
            project.modules.retain(|p| !self.contains(p));
        }
        model.profiles.retain(|p| model.projects.iter().any(|project| project.profiles.contains(&p.id)));
        model.refresh_parent_files();
    }
}

pub(super) fn normalized_pom(pom: &str) -> String {
    let pom = pom.replace('\\', "/");
    let unc = pom.starts_with("//");
    let absolute = pom.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in pom.split('/') {
        match part {
            "" | "." => {}
            // Keep a drive letter (`C:`) and a leading `..` that has nothing to climb.
            ".." if parts.last().is_some_and(|p| *p != ".." && !p.ends_with(':')) => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    let joined = parts.join("/");
    if unc {
        format!("//{joined}")
    } else if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}
