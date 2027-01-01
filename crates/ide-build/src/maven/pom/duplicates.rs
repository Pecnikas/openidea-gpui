//! Dependencies declared twice.

use super::{LineIndex, PomNavigationOptions, child_elements, direct_text, opening_tag_end, profile_properties};
use crate::maven::model::raw::parse_pom;
use crate::maven::model::resolver::{Inherited, Resolver};
use ide_core::Range;
use ide_core::maven_config::interpolate;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A `<dependency>` element whose Maven management key (`groupId:artifactId:type[:classifier]`)
/// appears more than once in the same `<dependencies>` block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PomDuplicateDependency {
    /// Range of the opening `<dependency>` tag (underlined by the diagnostic).
    pub open_tag: Range,
    /// Range of the whole `<dependency>...</dependency>` element (deleted by the quick fix).
    pub element: Range,
    /// Human-readable Maven coordinate (`groupId:artifactId[:type][:classifier]`).
    pub coordinate: String,
    /// Up to `MAX_DUPLICATE_OTHER_LINES` 1-based line numbers of other duplicate declarations
    /// in the same `<dependencies>` block.
    pub other_lines: Vec<u32>,
    /// Number of additional distinct duplicate line numbers omitted beyond `other_lines`.
    pub extra_other_lines: u32,
}

const MAX_DUPLICATE_SCAN_BYTES: usize = 2_000_000;

const MAX_DUPLICATE_OTHER_LINES: usize = 5;

/// Duplicate `<dependency>` declarations in `text` (stored at `path`), scoped independently to
/// each `<dependencies>` block at valid Maven POM schema paths and keyed by Maven's management
/// key (`groupId:artifactId:type[:classifier]`, defaulting `<type>` to `jar`). Returns empty
/// while the XML is incomplete or invalid.
pub fn duplicate_dependencies(text: &str, path: &Path, local_repo: Option<PathBuf>) -> Vec<PomDuplicateDependency> {
    duplicate_dependencies_with(text, path, PomNavigationOptions { local_repo, ..PomNavigationOptions::default() })
}

/// [`duplicate_dependencies`] with active profiles and the Maven runtime JDK.
pub fn duplicate_dependencies_with(
    text: &str,
    path: &Path,
    options: PomNavigationOptions,
) -> Vec<PomDuplicateDependency> {
    if text.len() > MAX_DUPLICATE_SCAN_BYTES || !text.contains("dependency") {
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
    let Some(pom) = parse_pom(text) else {
        return Vec::new();
    };
    let canonical = dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut resolver = options.resolver();
    // Seed the current buffer's POM so unsaved edits (and in-memory POMs) win over disk,
    // while parent POMs still resolve via `relativePath` and the local repository.
    resolver.poms.insert(path.to_path_buf(), Some(pom.clone()));
    if canonical != path {
        resolver.poms.insert(canonical.clone(), Some(pom.clone()));
    }
    let dir = canonical.parent().unwrap_or(Path::new(""));
    let (group_id, version, props) = resolver.inherited_properties(&canonical, dir, pom.packaging(), 0);
    let ctx =
        Inherited { group_id: group_id.clone(), version: version.clone(), properties: props, ..Inherited::default() };
    let build_props = |resolver: &Resolver, props: HashMap<String, String>| {
        let mut map = resolver.properties_for(
            &pom,
            &Inherited {
                group_id: group_id.clone(),
                version: version.clone(),
                properties: props,
                ..Inherited::default()
            },
            dir,
        );
        if let Some(p) = &pom.parent {
            map.entry("parent.groupId".into()).or_insert_with(|| p.group_id.clone());
            map.entry("parent.artifactId".into()).or_insert_with(|| p.artifact_id.clone());
        }
        map
    };
    let base_props = build_props(&resolver, ctx.properties.clone());
    let (active_profiles, _) = resolver.selection(&pom, dir, pom.packaging());
    let (_, maven_config) = resolver.config(dir);

    let lines = LineIndex::new(text);
    let mut out = Vec::new();
    collect_scope_dependencies(root, root_ns, &base_props, text, &lines, &mut out);
    let mut profile_index = 0usize;
    for profiles in child_elements(root, "profiles", root_ns) {
        for profile in child_elements(profiles, "profile", root_ns) {
            let is_active = active_profiles.get(profile_index).copied().unwrap_or(false);
            profile_index += 1;
            let props = if is_active {
                std::borrow::Cow::Borrowed(&base_props)
            } else {
                profile_properties(profile, root_ns, &ctx.properties, &maven_config, &base_props, |merged| {
                    build_props(&resolver, merged)
                })
            };
            collect_scope_dependencies(profile, root_ns, &props, text, &lines, &mut out);
        }
    }
    out.sort_by_key(|d| (d.open_tag.start.line, d.open_tag.start.col));
    out
}

fn collect_plugin_dependencies(
    build: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    props: &HashMap<String, String>,
    text: &str,
    lines: &LineIndex,
    out: &mut Vec<PomDuplicateDependency>,
) {
    for plugins in child_elements(build, "plugins", ns) {
        for plugin in child_elements(plugins, "plugin", ns) {
            for deps in child_elements(plugin, "dependencies", ns) {
                collect_duplicates_in_block(deps, ns, props, text, lines, out);
            }
        }
    }
    for pm in child_elements(build, "pluginManagement", ns) {
        for plugins in child_elements(pm, "plugins", ns) {
            for plugin in child_elements(plugins, "plugin", ns) {
                for deps in child_elements(plugin, "dependencies", ns) {
                    collect_duplicates_in_block(deps, ns, props, text, lines, out);
                }
            }
        }
    }
}

fn collect_scope_dependencies(
    container: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    props: &HashMap<String, String>,
    text: &str,
    lines: &LineIndex,
    out: &mut Vec<PomDuplicateDependency>,
) {
    for deps in child_elements(container, "dependencies", ns) {
        collect_duplicates_in_block(deps, ns, props, text, lines, out);
    }
    for dm in child_elements(container, "dependencyManagement", ns) {
        for deps in child_elements(dm, "dependencies", ns) {
            collect_duplicates_in_block(deps, ns, props, text, lines, out);
        }
    }
    for build in child_elements(container, "build", ns) {
        collect_plugin_dependencies(build, ns, props, text, lines, out);
    }
}

fn collect_duplicates_in_block(
    deps_el: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    props: &HashMap<String, String>,
    text: &str,
    lines: &LineIndex,
    out: &mut Vec<PomDuplicateDependency>,
) {
    struct Entry {
        open_tag: Range,
        element: Range,
        coordinate: String,
        line: u32,
    }

    let mut buckets: HashMap<(String, String, String, String), Vec<Entry>> = HashMap::new();
    for dep in child_elements(deps_el, "dependency", ns) {
        let Some(raw_group) = direct_text(dep, "groupId", ns) else { continue };
        let Some(raw_artifact) = direct_text(dep, "artifactId", ns) else { continue };
        let group_id = interpolate(&raw_group, props).trim().to_owned();
        let artifact_id = interpolate(&raw_artifact, props).trim().to_owned();
        if group_id.is_empty() || artifact_id.is_empty() {
            continue;
        }
        let kind = direct_text(dep, "type", ns)
            .map(|t| interpolate(&t, props).trim().to_owned())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "jar".to_owned());
        let classifier =
            direct_text(dep, "classifier", ns).map(|c| interpolate(&c, props).trim().to_owned()).unwrap_or_default();

        let coordinate = if kind == "jar" && classifier.is_empty() {
            format!("{group_id}:{artifact_id}")
        } else if classifier.is_empty() {
            format!("{group_id}:{artifact_id}:{kind}")
        } else {
            format!("{group_id}:{artifact_id}:{kind}:{classifier}")
        };

        let elem_bytes = dep.range();
        let open_end = opening_tag_end(text, elem_bytes.start, elem_bytes.end);
        let open_start_pos = lines.pos(text, elem_bytes.start);
        let open_end_pos = lines.pos(text, open_end);
        let elem_end_pos = lines.pos(text, elem_bytes.end);
        let entry = Entry {
            open_tag: Range::new(open_start_pos, open_end_pos),
            element: Range::new(open_start_pos, elem_end_pos),
            coordinate,
            line: open_start_pos.line + 1,
        };
        buckets.entry((group_id, artifact_id, kind, classifier)).or_default().push(entry);
    }

    for entries in buckets.into_values() {
        if entries.len() < 2 {
            continue;
        }
        // Entries are in document order, so lines are monotonically non-decreasing; aggregate in O(K).
        let mut line_counts: Vec<(u32, usize)> = Vec::new();
        let mut count_by_line: HashMap<u32, usize> = HashMap::new();
        for entry in &entries {
            if let Some(prev) = line_counts.last_mut().filter(|(line, _)| *line == entry.line) {
                prev.1 += 1;
                count_by_line.insert(entry.line, prev.1);
            } else {
                line_counts.push((entry.line, 1));
                count_by_line.insert(entry.line, 1);
            }
        }
        let total_distinct = line_counts.len();
        for current in entries {
            let mut other_lines = Vec::with_capacity(MAX_DUPLICATE_OTHER_LINES);
            for &(line, count) in &line_counts {
                if line == current.line && count == 1 {
                    continue;
                }
                other_lines.push(line);
                if other_lines.len() >= MAX_DUPLICATE_OTHER_LINES {
                    break;
                }
            }
            let exact_total_other =
                if count_by_line.get(&current.line).copied() == Some(1) { total_distinct - 1 } else { total_distinct };
            let extra_other_lines = exact_total_other.saturating_sub(other_lines.len()) as u32;
            out.push(PomDuplicateDependency {
                open_tag: current.open_tag,
                element: current.element,
                coordinate: current.coordinate,
                other_lines,
                extra_other_lines,
            });
        }
    }
}
