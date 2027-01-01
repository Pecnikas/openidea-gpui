//! What completion needs to know about the POM around the caret.

use super::PomNavigationOptions;
use crate::maven::model::raw::{RawDep, RawProfile, parse_pom};
use crate::maven::model::resolver::{Inherited, MAX_PARENT_DEPTH, Resolver};
use crate::xml;
use ide_core::maven_config::interpolate;
use std::collections::{HashMap, HashSet};

use std::path::{Path, PathBuf};

/// One managed dependency visible to a POM for coordinate completion (from the POM's own
/// `<dependencyManagement>`, active profiles, parent POM chain, or imported BOMs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedCompletionDep {
    pub group_id: String,
    pub artifact_id: String,
    pub dep_type: String,
    pub classifier: Option<String>,
    pub version: Option<String>,
    /// Whether `<dependencyManagement>` declares a `<version>` element (even if its value
    /// references an unresolved `${...}` property); entries managing only `<scope>` or
    /// `<exclusions>` do not satisfy Maven's version requirement.
    pub has_version: bool,
}

/// Inherited properties and managed dependencies visible to a live POM buffer during completion.
#[derive(Clone, Debug, Default)]
pub struct PomCompletionContext {
    pub properties: HashMap<String, String>,
    pub managed: Vec<ManagedCompletionDep>,
    /// Whether the whole parent chain and every imported BOM were read, so an unmanaged version
    /// can be reported as an error instead of a missing-local-artifact false positive.
    pub complete: bool,
}

/// Fingerprint of the sections of a POM that affect [`completion_context`] (`<parent>`,
/// `<groupId>`, `<version>`, `<packaging>`, `<properties>`, `<dependencyManagement>`,
/// `<profiles>`), so edits solely inside `<dependencies>` reuse the resolved BOM/parent context.
pub fn completion_context_stamp(text: &str) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    let Some(root) = xml::parse(text).filter(|e| e.name == "project") else {
        hasher.update(b"invalid");
        return *hasher.finalize().as_bytes();
    };
    for child in &root.children {
        if matches!(
            child.name.as_str(),
            "parent"
                | "groupId"
                | "artifactId"
                | "version"
                | "packaging"
                | "properties"
                | "dependencyManagement"
                | "profiles"
        ) {
            hasher.update(child.name.as_bytes());
            hasher.update(&[0]);
            if let Some(slice) = text.get(child.start..child.end) {
                hasher.update(slice.as_bytes());
            }
            hasher.update(&[0]);
        }
    }
    *hasher.finalize().as_bytes()
}

/// Interpolates one `<dependencyManagement>` entry for completion, returning `None` when
/// `<groupId>`, `<artifactId>`, `<type>`, or `<classifier>` is unresolved so entries like
/// `<classifier>${os.detected.classifier}</classifier>` never collapse to unclassified `jar`.
fn resolve_managed_completion_dep(dep: &RawDep, properties: &HashMap<String, String>) -> Option<ManagedCompletionDep> {
    let group_id = interpolate(dep.group_id.trim(), properties);
    let artifact_id = interpolate(dep.artifact_id.trim(), properties);
    if group_id.is_empty() || artifact_id.is_empty() || group_id.contains("${") || artifact_id.contains("${") {
        return None;
    }
    let dep_type = match dep.kind.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let resolved = interpolate(raw, properties);
            if resolved.is_empty() || resolved.contains("${") {
                return None;
            }
            resolved
        }
        None => "jar".to_owned(),
    };
    let classifier = match dep.classifier.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let resolved = interpolate(raw, properties);
            if resolved.is_empty() || resolved.contains("${") {
                return None;
            }
            Some(resolved)
        }
        None => None,
    };
    let has_version = dep.version.as_deref().is_some_and(|v| !v.trim().is_empty());
    let version = dep
        .version
        .as_deref()
        .map(|v| interpolate(v.trim(), properties))
        .filter(|v| !v.is_empty() && !v.contains("${"));
    Some(ManagedCompletionDep { group_id, artifact_id, dep_type, classifier, version, has_version })
}

impl Resolver {
    pub(super) fn effective_properties(
        &mut self,
        path: &Path,
        project_dir: &Path,
        packaging: &str,
    ) -> HashMap<String, String> {
        let Some(pom) = self.pom(path) else {
            return HashMap::new();
        };
        let (group_id, version, props) = self.inherited_properties(path, project_dir, packaging, 0);
        let dir = path.parent().unwrap_or(Path::new(""));
        let mut map =
            self.properties_for(&pom, &Inherited { group_id, version, properties: props, ..Inherited::default() }, dir);
        if let Some(p) = &pom.parent {
            map.entry("parent.groupId".into()).or_insert_with(|| p.group_id.clone());
            map.entry("parent.artifactId".into()).or_insert_with(|| p.artifact_id.clone());
        }
        map
    }

    /// Collects managed dependencies in Maven precedence order (child own > child active profiles >
    /// child imported BOMs > parent own > parent imported BOMs; first declaration wins per key).
    #[allow(clippy::too_many_arguments)]
    fn collect_managed_completion(
        &mut self,
        start: &Path,
        project_dir: &Path,
        packaging: &str,
        props: &HashMap<String, String>,
        depth: usize,
        visited_boms: &mut HashSet<PathBuf>,
        seen: &mut HashSet<(String, String, String, Option<String>)>,
        out: &mut Vec<ManagedCompletionDep>,
        complete: &mut bool,
    ) {
        let mut current = Some(start.to_path_buf());
        let mut parent_hops = 0usize;
        let mut visited_chain = HashSet::new();
        while let Some(path) = current.take() {
            if parent_hops >= MAX_PARENT_DEPTH || !visited_chain.insert(path.clone()) {
                *complete = false;
                break;
            }
            parent_hops += 1;
            let Some(pom) = self.pom(&path) else {
                *complete = false;
                break;
            };
            let (on, _) = self.selection(&pom, project_dir, packaging);
            let active: Vec<&RawProfile> = pom.profiles.iter().zip(on).filter_map(|(p, on)| on.then_some(p)).collect();

            let is_import = |d: &RawDep| d.scope.as_deref().is_some_and(|s| interpolate(s.trim(), props) == "import");
            let mut record = |d: &RawDep| {
                if let Some(item) = resolve_managed_completion_dep(d, props) {
                    let key = (
                        item.group_id.clone(),
                        item.artifact_id.clone(),
                        item.dep_type.clone(),
                        item.classifier.clone(),
                    );
                    if seen.insert(key) {
                        out.push(item);
                    }
                }
            };

            // 1. Own `<dependencyManagement>` non-import entries (active profiles override base POM).
            for profile in active.iter().rev() {
                for dep in &profile.managed {
                    if !is_import(dep) {
                        record(dep);
                    }
                }
            }
            for dep in &pom.managed {
                if !is_import(dep) {
                    record(dep);
                }
            }

            // 2. Imported BOMs at this POM level (interpolated with each BOM's own properties).
            for dep in active.iter().rev().flat_map(|p| p.managed.iter()).chain(pom.managed.iter()) {
                if !is_import(dep) {
                    continue;
                }
                if depth >= MAX_PARENT_DEPTH {
                    *complete = false;
                    continue;
                }
                let g = interpolate(dep.group_id.trim(), props);
                let a = interpolate(dep.artifact_id.trim(), props);
                let v = interpolate(dep.version.as_deref().unwrap_or_default().trim(), props);
                let Some(bom) = self.repo_pom(&g, &a, &v) else {
                    *complete = false;
                    continue;
                };
                let canon = dunce::canonicalize(&bom).unwrap_or_else(|_| bom.clone());
                if !visited_boms.insert(canon) {
                    continue;
                }
                let bom_dir = bom.parent().unwrap_or(Path::new("")).to_path_buf();
                let Some(bom_packaging) = self.pom_ref(&bom).map(|p| p.packaging().to_owned()) else {
                    *complete = false;
                    continue;
                };
                let bom_props = self.effective_properties(&bom, &bom_dir, &bom_packaging);
                self.collect_managed_completion(
                    &bom,
                    &bom_dir,
                    &bom_packaging,
                    &bom_props,
                    depth + 1,
                    visited_boms,
                    seen,
                    out,
                    complete,
                );
            }

            // 3. Continue up to parent POM.
            let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
            match pom.parent.as_ref() {
                Some(parent) => match self.parent_path(&dir, parent) {
                    Some(p) => current = Some(p),
                    None => {
                        *complete = false;
                        break;
                    }
                },
                None => current = None,
            }
        }
    }
}

/// Resolves inherited properties and `<dependencyManagement>` entries (including parent POMs,
/// active profiles, and imported BOMs from the local repository) for the live POM `text` at `path`.
pub fn completion_context(text: &str, path: &Path, options: PomNavigationOptions) -> PomCompletionContext {
    let Some(pom) = parse_pom(text) else {
        return PomCompletionContext::default();
    };
    let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut resolver = options.resolver();
    resolver.poms.insert(path.to_path_buf(), Some(pom.clone()));
    if canonical != path {
        resolver.poms.insert(canonical.clone(), Some(pom.clone()));
    }
    let dir = canonical.parent().unwrap_or(Path::new("")).to_path_buf();
    let packaging = pom.packaging().to_owned();
    let properties = resolver.effective_properties(&canonical, &dir, &packaging);
    let mut managed = Vec::new();
    let mut seen = HashSet::new();
    let mut visited_boms = HashSet::new();
    let mut complete = true;
    resolver.collect_managed_completion(
        &canonical,
        &dir,
        &packaging,
        &properties,
        0,
        &mut visited_boms,
        &mut seen,
        &mut managed,
        &mut complete,
    );
    PomCompletionContext { properties, managed, complete }
}
