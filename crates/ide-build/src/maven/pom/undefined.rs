//! References to properties nothing defines.

use super::{LineIndex, PomNavigationOptions, child_value, descendants_named};
use crate::maven::model::raw::parse_pom;
use crate::maven::model::resolver::{MAX_PARENT_DEPTH, Resolver};
use crate::xml;
use ide_core::Range;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// A `${property}` reference in a Maven POM with no matching property definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PomUndefinedProperty {
    /// The property name inside `${...}`.
    pub name: String,
    /// Range of the whole `${...}` reference (underlined by the diagnostic).
    pub range: Range,
}

const MAX_UNDEFINED_SCAN_BYTES: usize = 2_000_000;

/// Undefined `${property}` references in `text` (stored at `path`), resolved through the parent
/// chain, active profiles, `.mvn/maven.config` and Maven's built-in properties. Returns empty while
/// the XML is incomplete or invalid.
pub fn undefined_properties(text: &str, path: &Path, local_repo: Option<PathBuf>) -> Vec<PomUndefinedProperty> {
    undefined_properties_with(text, path, PomNavigationOptions { local_repo, ..PomNavigationOptions::default() })
}

/// [`undefined_properties`] with active profiles and the Maven runtime JDK.
pub fn undefined_properties_with(text: &str, path: &Path, options: PomNavigationOptions) -> Vec<PomUndefinedProperty> {
    if text.len() > MAX_UNDEFINED_SCAN_BYTES || !text.contains("${") {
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
    // Seed the current buffer's POM so unsaved edits (and in-memory POMs) win over disk.
    resolver.poms.insert(path.to_path_buf(), Some(pom.clone()));
    if canonical != path {
        resolver.poms.insert(canonical.clone(), Some(pom.clone()));
    }
    let dir = canonical.parent().unwrap_or(Path::new(""));
    let mut known: HashSet<String> =
        resolver.effective_properties(&canonical, dir, pom.packaging()).into_keys().collect();
    // Properties declared in an inactive profile are still the user's definitions; do not flag
    // references to them just because that profile is not active right now.
    collect_declared_property_names(root, root_ns, &mut known);

    // Plugins such as git-commit-id, os-maven-plugin and buildnumber-maven-plugin define
    // properties at build time that no `<properties>` entry declares; don't guess their names.
    // An unread parent may declare any of them.
    if uses_property_defining_plugin(root, root_ns)
        || has_core_extensions(dir)
        || !resolver.parents_are(&canonical, |root, ns| !uses_property_defining_plugin(root, ns))
    {
        return Vec::new();
    }

    let lines = LineIndex::new(text);
    let mut out = Vec::new();
    scan_undefined_references(root, root_ns, text, &known, &lines, &mut out);
    out.sort_by_key(|p| (p.range.start.line, p.range.start.col));
    out.dedup_by(|a, b| a.range == b.range);
    out
}

impl Resolver {
    /// Whether every POM of the parent chain of `path` was read and `holds` for each of them.
    pub(super) fn parents_are(
        &mut self,
        path: &Path,
        holds: impl Fn(roxmltree::Node<'_, '_>, Option<&str>) -> bool,
    ) -> bool {
        let mut current = path.to_path_buf();
        for _ in 0..MAX_PARENT_DEPTH {
            let Some(pom) = self.pom(&current) else { return false };
            let Some(parent) = pom.parent.as_ref() else { return true };
            let dir = current.parent().unwrap_or(Path::new("")).to_path_buf();
            let Some(next) = self.parent_path(&dir, parent) else { return false };
            let Some(text) = xml::read_text(&next) else { return false };
            let Ok(doc) = roxmltree::Document::parse(&text) else { return false };
            let root = doc.root_element();
            if !holds(root, root.tag_name().namespace()) {
                return false;
            }
            current = next;
        }
        false
    }
}

/// Whether `.mvn/extensions.xml` of the build around `dir` loads extensions, which can define
/// properties and packagings.
pub(super) fn has_core_extensions(dir: &Path) -> bool {
    dir.ancestors().find(|d| d.join(".mvn").is_dir()).is_some_and(|d| d.join(".mvn/extensions.xml").is_file())
}

/// Whether the POM uses a model after 4.0.0, where Maven infers a parent's coordinates and the
/// versions of the build's own modules.
pub(super) fn infers_coordinates(root: roxmltree::Node<'_, '_>, ns: Option<&str>) -> bool {
    match child_value(root, "modelVersion", ns) {
        Some(version) => version != "4.0.0",
        None => ns.is_some_and(|ns| !ns.trim().ends_with("4.0.0")),
    }
}

/// Plugins that define `${...}` properties at build time (e.g. `git.dirty`,
/// `os.detected.classifier`, `buildNumber`). Their names aren't knowable from the POM.
const PROPERTY_DEFINING_PLUGINS: &[&str] = &[
    "git-commit-id-plugin",
    "git-commit-id-maven-plugin",
    "maven-git-commit-id-plugin",
    "os-maven-plugin",
    "build-helper-maven-plugin",
    "buildnumber-maven-plugin",
    "maven-buildnumber-plugin",
    "maven-antrun-plugin",
    "jgitver-maven-plugin",
    "maven-release-plugin",
    "templating-maven-plugin",
];

fn uses_property_defining_plugin(node: roxmltree::Node<'_, '_>, ns: Option<&str>) -> bool {
    for plugin in descendants_named(node, "plugin", ns) {
        if let Some(artifact) = child_value(plugin, "artifactId", ns)
            && PROPERTY_DEFINING_PLUGINS.contains(&artifact.as_str())
        {
            return true;
        }
    }
    false
}

/// Prefixes Maven supplies without a `<properties>` entry (`env.*`, `settings.*`, `project.*`,
/// `${pom.*}` aliases and `maven.build.timestamp`), plus the standard Java system properties
/// Maven exposes to interpolation (`os.name`, `user.home`, `java.home`, `java.version`, ...).
fn is_builtin_property(name: &str) -> bool {
    name == "basedir"
        || ["env.", "settings.", "pom.", "project.", "maven."].iter().any(|p| name.starts_with(p))
        || JAVA_SYSTEM_PROPERTIES.contains(&name)
}

const JAVA_SYSTEM_PROPERTIES: &[&str] = &[
    "java.version",
    "java.version.date",
    "java.vendor",
    "java.vendor.url",
    "java.home",
    "java.vm.specification.version",
    "java.vm.specification.vendor",
    "java.vm.specification.name",
    "java.vm.version",
    "java.vm.vendor",
    "java.vm.name",
    "java.specification.version",
    "java.specification.vendor",
    "java.specification.name",
    "java.class.version",
    "java.class.path",
    "java.library.path",
    "java.io.tmpdir",
    "java.compiler",
    "java.ext.dirs",
    "os.name",
    "os.arch",
    "os.version",
    "file.separator",
    "path.separator",
    "line.separator",
    "user.name",
    "user.home",
    "user.dir",
];

pub(super) fn valid_property_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn collect_declared_property_names(node: roxmltree::Node<'_, '_>, ns: Option<&str>, out: &mut HashSet<String>) {
    if node.is_element() && node.tag_name().name() == "properties" && node.tag_name().namespace() == ns {
        for prop in node.children().filter(|n| n.is_element() && n.tag_name().namespace() == ns) {
            out.insert(prop.tag_name().name().to_owned());
        }
    }
    for child in node.children() {
        collect_declared_property_names(child, ns, out);
    }
}

fn scan_undefined_references(
    node: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    text: &str,
    known: &HashSet<String>,
    lines: &LineIndex,
    out: &mut Vec<PomUndefinedProperty>,
) {
    if node.is_element() && node.tag_name().name() == "configuration" && node.tag_name().namespace() == ns {
        return;
    }
    if node.is_text() {
        let span = node.range();
        if let Some(value) = text.get(span.start..span.end) {
            let mut rest = value;
            let mut offset = span.start;
            while let Some(i) = rest.find("${") {
                let tail = &rest[i + 2..];
                let Some(end) = tail.find('}') else { break };
                let name = &tail[..end];
                let from = offset + i;
                let to = from + 2 + end + 1;
                if valid_property_name(name) && !known.contains(name) && !is_builtin_property(name) {
                    out.push(PomUndefinedProperty {
                        name: name.to_owned(),
                        range: Range::new(lines.pos(text, from), lines.pos(text, to)),
                    });
                }
                rest = &tail[end + 1..];
                offset = to;
            }
        }
    }
    for child in node.children() {
        scan_undefined_references(child, ns, text, known, lines, out);
    }
}
