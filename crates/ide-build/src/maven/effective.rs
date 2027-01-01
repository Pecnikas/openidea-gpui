//! Reading Maven's own `help:effective-pom` and `dependency:tree` output.

use super::MavenModel;
use crate::maven::model::raw::read_raw;
use crate::maven::model::{MavenDependency, MavenPlugin, Omission, plugin};
use crate::xml;
use crate::xml::Element;
use std::path::{Path, PathBuf};

/// Every POM of the model (for change detection).
pub fn build_files(root: &Path, model: &MavenModel) -> Vec<PathBuf> {
    let mut files = Vec::with_capacity(model.projects.len() + model.parent_files.len());
    files.extend(model.projects.iter().map(|p| root.join(&p.pom)));
    // A parent outside the reactor still supplies the cached effective model.
    files.extend(model.parent_files.iter().cloned());
    files
}

/// Extracts the `<project>` XML of one module (`key` = `groupId:artifactId`) from the effective POM
/// output cached by `help:effective-pom` (a `<projects>` wrapper or a single `<project>` root).
/// Keeps the original XML declaration when present so the result opens as a standalone XML file.
pub fn effective_pom_project(text: &str, key: &str) -> Option<String> {
    let root = xml::parse(text)?;
    let projects: Vec<&Element> =
        if root.name == "projects" { root.children_named("project").collect() } else { vec![&root] };
    for p in projects {
        let raw = read_raw(p);
        let group =
            raw.group_id.clone().or(raw.parent.as_ref().map(|parent| parent.group_id.clone())).unwrap_or_default();
        if format!("{group}:{}", raw.artifact_id) == key {
            let xml = text.get(p.start..p.end)?;
            let declaration = text.get(..root.start).unwrap_or("").trim();
            return Some(if declaration.starts_with("<?xml") {
                format!("{declaration}\n{xml}\n")
            } else {
                format!("{xml}\n")
            });
        }
    }
    None
}

/// Projects and their plugins / dependencies from `mvn help:effective-pom` output
/// (`<project>` or `<projects>`), keyed `groupId:artifactId`.
pub fn parse_effective_pom(text: &str) -> Vec<(String, Vec<MavenPlugin>, Vec<MavenDependency>)> {
    parse_effective_pom_in(text, None)
}

/// The same, with the local repository the project actually builds against (a
/// `-Dmaven.repo.local` of the build, say): the plugin goals come from jars there,
/// rather than from the user's default one.
pub fn parse_effective_pom_in(
    text: &str,
    local_repo: Option<&Path>,
) -> Vec<(String, Vec<MavenPlugin>, Vec<MavenDependency>)> {
    let Some(root) = xml::parse(text) else { return Vec::new() };
    let projects: Vec<&Element> =
        if root.name == "projects" { root.children_named("project").collect() } else { vec![&root] };
    projects
        .into_iter()
        .map(|p| {
            let raw = read_raw(p);
            let group = raw.group_id.clone().or(raw.parent.as_ref().map(|pp| pp.group_id.clone())).unwrap_or_default();
            let plugins = raw
                .plugins
                .iter()
                .map(|pl| plugin(&pl.group_id, &pl.artifact_id, pl.version.clone(), &pl.goals, local_repo))
                .collect();
            let deps = raw
                .deps
                .iter()
                .map(|d| MavenDependency {
                    group_id: d.group_id.clone(),
                    artifact_id: d.artifact_id.clone(),
                    version: d.version.clone(),
                    kind: d.kind.clone().unwrap_or_else(|| "jar".into()),
                    classifier: d.classifier.clone(),
                    scope: d.scope.clone().unwrap_or_else(|| "compile".into()),
                    optional: d.optional.as_deref().is_some_and(|v| v.eq_ignore_ascii_case("true")),
                    ..MavenDependency::default()
                })
                .collect();
            (format!("{group}:{}", raw.artifact_id), plugins, deps)
        })
        .collect()
}

/// `g:a:type[:classifier]:version[:scope]` from a `dependency:tree` line, with the
/// `-Dverbose` annotations: `(g:a:jar:1:compile - omitted for conflict with 2)`,
/// `g:a:jar:1:compile (version managed from 0.9)`, `(optional)`.
pub(super) fn parse_coords(s: &str) -> Option<MavenDependency> {
    let s = s.trim();
    let (s, wrapped) = match s.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
        Some(inner) => (inner, true),
        None => (s, false),
    };
    let (coords, notes) = s.split_once(' ').unwrap_or((s, ""));
    let parts: Vec<&str> = coords.split(':').collect();
    let (g, a, t, c, v, scope) = match parts.as_slice() {
        [g, a, t, v] => (g, a, t, None, v, None),
        [g, a, t, v, s] => (g, a, t, None, v, Some(*s)),
        [g, a, t, c, v, s] => (g, a, t, Some(*c), v, Some(*s)),
        _ => return None,
    };
    let mut dep = MavenDependency {
        group_id: (*g).to_owned(),
        artifact_id: (*a).to_owned(),
        version: Some((*v).to_owned()),
        kind: (*t).to_owned(),
        classifier: c.map(|c| (*c).to_owned()),
        scope: scope.unwrap_or("compile").to_owned(),
        ..MavenDependency::default()
    };
    let notes = notes.replace(['(', ')'], ";").replace(" - ", ";");
    for note in notes.split(';').map(|n| n.trim().trim_start_matches("- ").trim()) {
        if note == "optional" {
            dep.optional = true;
        } else if let Some(winner) = note.strip_prefix("omitted for conflict with ") {
            dep.omitted = Some(Omission::Conflict);
            dep.conflict_with = Some(winner.trim().to_owned());
        } else if note == "omitted for duplicate" {
            dep.omitted = Some(Omission::Duplicate);
        } else if note == "omitted for cycle" {
            dep.omitted = Some(Omission::Cycle);
        } else if let Some(from) = note.strip_prefix("version managed from ") {
            dep.managed_from = Some(from.trim().to_owned());
        }
    }
    // A parenthesised line is always an omitted occurrence, even with an unknown reason.
    if wrapped && dep.omitted.is_none() {
        dep.omitted = Some(Omission::Duplicate);
    }
    Some(dep)
}

pub(super) fn insert_at(list: &mut Vec<MavenDependency>, depth: usize, dep: MavenDependency) {
    if depth == 0 {
        list.push(dep);
        return;
    }
    match list.last_mut() {
        Some(last) => insert_at(&mut last.children, depth - 1, dep),
        None => list.push(dep),
    }
}

/// Dependency trees from `mvn dependency:tree` console output, keyed `groupId:artifactId`
/// of the module; each value is the module's direct dependencies with their transitive ones.
pub fn parse_dependency_tree(output: &str) -> Vec<(String, Vec<MavenDependency>)> {
    let mut out: Vec<(String, Vec<MavenDependency>)> = Vec::new();
    let mut current: Option<usize> = None;
    let mut expect_root = false;
    for line in output.lines() {
        let line = line.trim_end();
        let body = line.strip_prefix("[INFO] ").or_else(|| line.strip_prefix("[INFO]"));
        let Some(body) = body else {
            current = None;
            continue;
        };
        if body.starts_with("--- ") && body.contains(":tree ") {
            expect_root = true;
            current = None;
            continue;
        }
        if expect_root {
            // The module's own coordinates; Maven may log other lines first ("Loaded … prefixes").
            if let Some(root) = parse_coords(body).filter(|_| !body.contains(' ')) {
                expect_root = false;
                out.push((format!("{}:{}", root.group_id, root.artifact_id), Vec::new()));
                current = Some(out.len() - 1);
            } else if body.starts_with("---") || body.starts_with("BUILD") {
                expect_root = false;
            }
            continue;
        }
        let Some(idx) = current else { continue };
        // Tree lines: depth = 3 characters of `|  ` / `   ` per level before `+- ` / `\- `.
        let Some(marker) = body.find("+- ").or_else(|| body.find("\\- ")) else {
            current = None;
            continue;
        };
        let prefix = &body[..marker];
        if !prefix.chars().all(|c| c == ' ' || c == '|') {
            current = None;
            continue;
        }
        if let Some(dep) = parse_coords(&body[marker + 3..]) {
            insert_at(&mut out[idx].1, marker / 3, dep);
        }
    }
    out
}
