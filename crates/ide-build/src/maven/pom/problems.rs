//! Mistakes in the model that Maven would refuse or warn about.

use super::{
    LineIndex, PomNavigationOptions, child_elements, child_value, close_tag_pos, direct_child, line_of, node_range,
    node_text_trimmed, open_tag_range,
};
use crate::maven::model::raw::parse_pom;
use crate::maven::pom::completion_context::{PomCompletionContext, completion_context};
use crate::maven::pom::undefined::{has_core_extensions, infers_coordinates};
use crate::maven::schema;
use ide_core::{Pos, Range};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Categories of built-in Maven POM model inspections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum PomModelProblemKind {
    /// A required `<groupId>`, `<artifactId>` or `<version>` child is missing or empty.
    MissingCoordinate,
    /// A `<dependency>` has no `<version>` and no `<dependencyManagement>` entry supplies one.
    MissingVersion,
    /// An invalid `<scope>`, `<packaging>` or `<optional>` value.
    InvalidValue,
    /// Duplicate `<property>`, `<plugin>`, `<profile>` or `<repository>` definition.
    DuplicateDefinition,
    /// An element the Maven model schema (`maven-4.0.0.xsd`) does not allow in its context,
    /// usually a typo. `value` is the closest known sibling when one is close enough.
    UnknownElement,
}

/// One built-in POM model problem, with ranges for both the diagnostic and any removal fix.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PomModelProblem {
    pub kind: PomModelProblemKind,
    /// Range to underline (the element or child value at fault).
    pub range: Range,
    /// Whole element range of a duplicate that repeats the first declaration exactly, so that
    /// removing it changes nothing.
    pub element: Option<Range>,
    /// Meaning depends on `kind`: missing child name, dependency coordinates, invalid element name,
    /// or duplicate kind.
    pub detail: String,
    /// The offending or duplicated value (`InvalidValue` / `DuplicateDefinition`), or the
    /// closest known sibling offered as a fix (`UnknownElement`).
    pub value: Option<String>,
    /// Parent element name for `MissingCoordinate` (`dependency`, `parent`, `plugin`).
    pub container: Option<String>,
    /// 1-based line of the first declaration (`DuplicateDefinition`).
    pub first_line: Option<u32>,
    /// Insertion point before the closing tag (`MissingCoordinate` / `MissingVersion`); none when
    /// the element is there but empty.
    pub insert_at: Option<Pos>,
}

const MAX_MODEL_SCAN_BYTES: usize = 2_000_000;

const VALID_SCOPES: &[&str] = &["compile", "provided", "runtime", "test", "system", "import"];

const VALID_MODEL_VERSIONS: &[&str] = &["4.0.0", "4.1.0", "4.2.0"];

const VALID_PACKAGINGS: &[&str] = &[
    "pom",
    "jar",
    "maven-plugin",
    "ejb",
    "war",
    "ear",
    "rar",
    "test-jar",
    "maven-archetype",
    "bundle",
    "eclipse-plugin",
    "eclipse-test-plugin",
    "bom",
];

/// Built-in Maven model inspections on `text` (stored at `path`): required coordinates,
/// unmanaged versions, invalid scope/packaging, duplicate definitions and unknown elements.
/// Returns empty while the XML is incomplete or invalid.
pub fn pom_model_problems(text: &str, path: &Path, local_repo: Option<PathBuf>) -> Vec<PomModelProblem> {
    pom_model_problems_with(text, path, PomNavigationOptions { local_repo, ..PomNavigationOptions::default() })
}

/// [`pom_model_problems`] with active profiles and the Maven runtime JDK.
pub fn pom_model_problems_with(text: &str, path: &Path, options: PomNavigationOptions) -> Vec<PomModelProblem> {
    if text.len() > MAX_MODEL_SCAN_BYTES || !text.contains("<project") {
        return Vec::new();
    }
    let Ok(doc) = roxmltree::Document::parse(text) else {
        return Vec::new();
    };
    let root = doc.root_element();
    if root.tag_name().name() != "project" {
        return Vec::new();
    }
    let root_ns = root.tag_name().namespace();
    if !root_ns.is_none_or(|ns| {
        let lower = ns.trim().to_ascii_lowercase();
        lower.starts_with("http://maven.apache.org/pom/") || lower.starts_with("https://maven.apache.org/pom/")
    }) {
        return Vec::new();
    }
    let lines = LineIndex::new(text);
    let mut out = Vec::new();
    let inferred = infers_coordinates(root, root_ns);
    check_model_structure(root, root_ns, text, &lines, &mut out);
    if !inferred {
        check_parent_coordinates(root, root_ns, text, &lines, &mut out);
    }
    // Build extensions introduce their own packagings (`hpi`, `nar`, `aar`, `content-package`, ...),
    // so an unknown packaging is only suspicious when the whole build is known to have none.
    if out.iter().any(is_packaging_problem) {
        let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let mut resolver = options.resolver();
        resolver.poms.insert(canonical.clone(), parse_pom(text));
        if uses_build_extensions(root, root_ns)
            || has_core_extensions(canonical.parent().unwrap_or(Path::new("")))
            || !resolver.parents_are(&canonical, |root, ns| !uses_build_extensions(root, ns))
        {
            out.retain(|p| !is_packaging_problem(p));
        }
    }
    check_unknown_elements(root, root_ns, text, &lines, &mut out);
    let mut context = completion_context(text, path, options);
    context.complete &= !inferred;
    check_dependency_blocks(root, root_ns, text, &lines, &context, &mut out);
    out.sort_by_key(|p| (p.range.start.line, p.range.start.col, p.kind as u8, p.detail.clone()));
    out.dedup_by(|a, b| a.range == b.range && a.kind == b.kind && a.detail == b.detail);
    out
}

fn is_packaging_problem(p: &PomModelProblem) -> bool {
    p.kind == PomModelProblemKind::InvalidValue && p.detail == "packaging"
}

fn model_problem(kind: PomModelProblemKind, range: Range, detail: impl Into<String>) -> PomModelProblem {
    PomModelProblem {
        kind,
        range,
        element: None,
        detail: detail.into(),
        value: None,
        container: None,
        first_line: None,
        insert_at: None,
    }
}

fn check_model_structure(
    root: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    text: &str,
    lines: &LineIndex,
    out: &mut Vec<PomModelProblem>,
) {
    if let Some(model_version) = direct_child(root, "modelVersion", ns) {
        let value = node_text_trimmed(model_version);
        if !value.is_empty() && !value.contains("${") && !VALID_MODEL_VERSIONS.contains(&value.as_str()) {
            let mut problem = model_problem(
                PomModelProblemKind::InvalidValue,
                node_range(model_version, text, lines),
                "modelVersion",
            );
            problem.value = Some(value);
            out.push(problem);
        }
    }
    if let Some(packaging) = direct_child(root, "packaging", ns) {
        let value = node_text_trimmed(packaging);
        if !value.is_empty() && !value.contains("${") && !VALID_PACKAGINGS.contains(&value.as_str()) {
            let mut problem =
                model_problem(PomModelProblemKind::InvalidValue, node_range(packaging, text, lines), "packaging");
            problem.value = Some(value);
            out.push(problem);
        }
    }
    check_duplicate_properties(root, ns, text, lines, out);
    check_duplicate_named_children(root, "profiles", "profile", "id", ns, text, lines, out);
    check_duplicate_named_children(root, "repositories", "repository", "id", ns, text, lines, out);
    check_duplicate_named_children(root, "pluginRepositories", "pluginRepository", "id", ns, text, lines, out);
    check_duplicate_plugins(root, ns, text, lines, out);
}

/// Whether any `<build><extensions><extension>`, `<plugin><extensions>true</extensions>`
/// or `<build><extensions>` entry is present, which can define arbitrary packaging types.
fn uses_build_extensions(node: roxmltree::Node<'_, '_>, ns: Option<&str>) -> bool {
    if node.is_element() && node.tag_name().namespace() == ns {
        match node.tag_name().name() {
            "extensions" if child_elements(node, "extension", ns).next().is_some() => return true,
            "plugin" if child_value(node, "extensions", ns).is_some_and(|v| v.eq_ignore_ascii_case("true")) => {
                return true;
            }
            "build" if direct_child(node, "extensions", ns).is_some() => return true,
            _ => {}
        }
    }
    node.children().any(|child| uses_build_extensions(child, ns))
}

/// Elements the Maven model schema does not allow in their context, usually typos like
/// `<dependancy>`, with the closest known sibling as `value`. Free-form contexts
/// (`properties`, `configuration`) and foreign namespaces are left alone; an unknown
/// element is not descended into, so one typo does not cascade onto its children.
fn check_unknown_elements(
    node: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    text: &str,
    lines: &LineIndex,
    out: &mut Vec<PomModelProblem>,
) {
    if schema::is_free_form(node.tag_name().name()) {
        return;
    }
    let allowed = schema::allowed_children(node.tag_name().name());
    // No vocabulary for this element: skip the whole subtree rather than flagging its children.
    if allowed.is_empty() {
        return;
    }
    for child in node.children().filter(|n| n.is_element() && n.tag_name().namespace() == ns) {
        let name = child.tag_name().name();
        if schema::is_free_form(name) || allowed.contains(&name) {
            check_unknown_elements(child, ns, text, lines, out);
            continue;
        }
        let mut problem = model_problem(PomModelProblemKind::UnknownElement, node_range(child, text, lines), name);
        problem.container = Some(node.tag_name().name().to_owned());
        problem.value = schema::suggest(name, allowed).map(str::to_owned);
        out.push(problem);
    }
}

fn check_parent_coordinates(
    root: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    text: &str,
    lines: &LineIndex,
    out: &mut Vec<PomModelProblem>,
) {
    let Some(parent) = direct_child(root, "parent", ns) else { return };
    let insert_at = close_tag_pos(parent, text, lines);
    let dep_range = open_tag_range(parent, text, lines);
    for required in ["groupId", "artifactId", "version"] {
        let (range, insert) = match direct_child(parent, required, ns) {
            None => (dep_range, Some(insert_at)),
            Some(e) if node_text_trimmed(e).is_empty() => (node_range(e, text, lines), None),
            _ => continue,
        };
        let mut problem = model_problem(PomModelProblemKind::MissingCoordinate, range, required);
        problem.container = Some("parent".to_owned());
        problem.insert_at = insert;
        out.push(problem);
    }
}

/// Walks every `<container>` element in the POM and reports repeated child `<item>` elements
/// with the same `<key>` child.
#[allow(clippy::too_many_arguments)]
fn check_duplicate_named_children(
    node: roxmltree::Node<'_, '_>,
    container_name: &str,
    item_name: &str,
    key_name: &str,
    ns: Option<&str>,
    text: &str,
    lines: &LineIndex,
    out: &mut Vec<PomModelProblem>,
) {
    if node.is_element() && node.tag_name().name() == container_name && node.tag_name().namespace() == ns {
        let mut seen: HashMap<String, roxmltree::Node<'_, '_>> = HashMap::new();
        for item in child_elements(node, item_name, ns) {
            let Some(key) = child_value(item, key_name, ns) else { continue };
            if let Some(first) = seen.get(&key).copied() {
                let mut problem = model_problem(
                    PomModelProblemKind::DuplicateDefinition,
                    open_tag_range(item, text, lines),
                    item_name,
                );
                problem.element = (text[first.range()] == text[item.range()]).then(|| node_range(item, text, lines));
                problem.value = Some(key);
                problem.first_line = Some(line_of(first, text, lines));
                out.push(problem);
            } else {
                seen.insert(key, item);
            }
        }
    }
    for child in node.children() {
        check_duplicate_named_children(child, container_name, item_name, key_name, ns, text, lines, out);
    }
}

fn check_duplicate_properties(
    node: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    text: &str,
    lines: &LineIndex,
    out: &mut Vec<PomModelProblem>,
) {
    if node.is_element() && node.tag_name().name() == "properties" && node.tag_name().namespace() == ns {
        let mut seen: HashMap<String, roxmltree::Node<'_, '_>> = HashMap::new();
        for prop in node.children().filter(|n| n.is_element() && n.tag_name().namespace() == ns) {
            let key = prop.tag_name().name().to_owned();
            if let Some(first) = seen.get(&key).copied() {
                let mut problem = model_problem(
                    PomModelProblemKind::DuplicateDefinition,
                    open_tag_range(prop, text, lines),
                    "property",
                );
                problem.element = (text[first.range()] == text[prop.range()]).then(|| node_range(prop, text, lines));
                problem.value = Some(key);
                problem.first_line = Some(line_of(first, text, lines));
                out.push(problem);
            } else {
                seen.insert(key, prop);
            }
        }
    }
    for child in node.children() {
        check_duplicate_properties(child, ns, text, lines, out);
    }
}

fn check_duplicate_plugins(
    node: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    text: &str,
    lines: &LineIndex,
    out: &mut Vec<PomModelProblem>,
) {
    if node.is_element() && node.tag_name().name() == "plugins" && node.tag_name().namespace() == ns {
        let mut seen: HashMap<String, roxmltree::Node<'_, '_>> = HashMap::new();
        for plugin in child_elements(node, "plugin", ns) {
            let group = child_value(plugin, "groupId", ns).unwrap_or_else(|| "org.apache.maven.plugins".to_owned());
            let Some(artifact) = child_value(plugin, "artifactId", ns) else { continue };
            let key = format!("{group}:{artifact}");
            if let Some(first) = seen.get(&key).copied() {
                let mut problem = model_problem(
                    PomModelProblemKind::DuplicateDefinition,
                    open_tag_range(plugin, text, lines),
                    "plugin",
                );
                problem.element =
                    (text[first.range()] == text[plugin.range()]).then(|| node_range(plugin, text, lines));
                problem.value = Some(key);
                problem.first_line = Some(line_of(first, text, lines));
                out.push(problem);
            } else {
                seen.insert(key, plugin);
            }
        }
    }
    for child in node.children() {
        check_duplicate_plugins(child, ns, text, lines, out);
    }
}

fn check_dependency_blocks(
    root: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    text: &str,
    lines: &LineIndex,
    context: &PomCompletionContext,
    out: &mut Vec<PomModelProblem>,
) {
    let managed: HashMap<(String, String, String, String), &str> = context
        .managed
        .iter()
        .filter(|d| d.has_version)
        .filter_map(|d| {
            Some((
                (
                    d.group_id.clone(),
                    d.artifact_id.clone(),
                    d.dep_type.clone(),
                    d.classifier.clone().unwrap_or_default(),
                ),
                d.version.as_deref()?,
            ))
        })
        .collect();
    let mut visited = HashSet::new();
    check_dependencies_in(root, ns, text, lines, &managed, context.complete, &mut visited, out);
}

#[allow(clippy::too_many_arguments)]
fn check_dependencies_in(
    node: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    text: &str,
    lines: &LineIndex,
    managed: &HashMap<(String, String, String, String), &str>,
    complete: bool,
    visited: &mut HashSet<usize>,
    out: &mut Vec<PomModelProblem>,
) {
    if node.is_element()
        && node.tag_name().name() == "dependencies"
        && node.tag_name().namespace() == ns
        && visited.insert(node.range().start)
    {
        let in_management = node.ancestors().any(|a| a.tag_name().name() == "dependencyManagement");
        for dep in child_elements(node, "dependency", ns) {
            check_one_dependency(dep, ns, text, lines, in_management, managed, complete, out);
        }
    }
    for child in node.children() {
        check_dependencies_in(child, ns, text, lines, managed, complete, visited, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn check_one_dependency(
    dep: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    text: &str,
    lines: &LineIndex,
    in_management: bool,
    managed: &HashMap<(String, String, String, String), &str>,
    complete: bool,
    out: &mut Vec<PomModelProblem>,
) {
    let dep_range = open_tag_range(dep, text, lines);
    let insert_at = close_tag_pos(dep, text, lines);
    for required in ["groupId", "artifactId"] {
        match direct_child(dep, required, ns) {
            None => {
                let mut problem = model_problem(PomModelProblemKind::MissingCoordinate, dep_range, required);
                problem.container = Some("dependency".to_owned());
                problem.insert_at = Some(insert_at);
                out.push(problem);
            }
            Some(e) if node_text_trimmed(e).is_empty() => {
                let mut problem =
                    model_problem(PomModelProblemKind::MissingCoordinate, node_range(e, text, lines), required);
                problem.container = Some("dependency".to_owned());
                out.push(problem);
            }
            _ => {}
        }
    }
    if let Some(scope) = direct_child(dep, "scope", ns) {
        let value = node_text_trimmed(scope);
        let valid = VALID_SCOPES.contains(&value.as_str()) && (in_management || value != "import");
        if !valid && !value.is_empty() && !value.contains("${") {
            let mut problem = model_problem(PomModelProblemKind::InvalidValue, node_range(scope, text, lines), "scope");
            problem.value = Some(value);
            out.push(problem);
        }
    }
    if let Some(optional) = direct_child(dep, "optional", ns) {
        let value = node_text_trimmed(optional);
        if !value.is_empty()
            && !value.contains("${")
            && !value.eq_ignore_ascii_case("true")
            && !value.eq_ignore_ascii_case("false")
        {
            let mut problem =
                model_problem(PomModelProblemKind::InvalidValue, node_range(optional, text, lines), "optional");
            problem.value = Some(value);
            out.push(problem);
        }
    }
    let Some(group) = child_value(dep, "groupId", ns) else { return };
    let Some(artifact) = child_value(dep, "artifactId", ns) else { return };
    if group.contains("${") || artifact.contains("${") {
        return;
    }
    let dep_type = child_value(dep, "type", ns).unwrap_or_else(|| "jar".to_owned());
    let classifier = child_value(dep, "classifier", ns).unwrap_or_default();
    let key = (group.clone(), artifact.clone(), dep_type, classifier);
    let version = child_value(dep, "version", ns);
    let is_managed = managed.contains_key(&key);
    // A missing parent POM or imported BOM (usual right after cloning) leaves versions unresolved.
    // An inactive profile's own `<dependencyManagement>` isn't among the managed versions.
    let profile_manages = || {
        dep.ancestors()
            .find(|a| a.tag_name().name() == "profile")
            .is_some_and(|p| direct_child(p, "dependencyManagement", ns).is_some())
    };
    if complete && version.is_none() && !is_managed && !profile_manages() {
        let mut problem = model_problem(PomModelProblemKind::MissingVersion, dep_range, format!("{group}:{artifact}"));
        problem.container = Some("dependency".to_owned());
        problem.insert_at = direct_child(dep, "version", ns).is_none().then_some(insert_at);
        out.push(problem);
    }
}
