//! Uses of a property, and the versions dependencies name.

use super::{LineIndex, child_elements, descendants_named, direct_text, offset_at, property_ref_at};
use crate::maven::pom::undefined::valid_property_name;
use ide_core::{Pos, Range};

/// The property name behind a caret in a POM: either a `${...}` reference or a `<properties>` child.
pub fn property_name_at(text: &str, pos: Pos) -> Option<String> {
    let at = offset_at(text, pos);
    if let Some((name, _, _)) = property_ref_at(text, at)
        && !name.is_empty()
        && valid_property_name(name)
    {
        return Some(name.to_owned());
    }
    let doc = roxmltree::Document::parse(text).ok()?;
    let root = doc.root_element();
    if root.tag_name().name() != "project" {
        return None;
    }
    let ns = root.tag_name().namespace();
    for props in descendants_named(root, "properties", ns) {
        for prop in props.children().filter(|n| n.is_element() && n.tag_name().namespace() == ns) {
            let span = prop.range();
            if span.start <= at && at <= span.end {
                return Some(prop.tag_name().name().to_owned());
            }
        }
    }
    None
}

/// All `${name}` references and `<properties><name>…</name></properties>` declarations in one POM.
/// `${pom.name}` is treated as an alias of `${project.name}`.
pub fn property_usages_in(text: &str, name: &str) -> Vec<Range> {
    let Ok(doc) = roxmltree::Document::parse(text) else {
        return Vec::new();
    };
    let lines = LineIndex::new(text);
    let alias = name.strip_prefix("pom.").map(|key| format!("project.{key}"));
    let reverse_alias = name.strip_prefix("project.").map(|key| format!("pom.{key}"));
    let mut out = Vec::new();
    for node in doc.descendants().filter(|n| n.is_text()) {
        let span = node.range();
        let Some(value) = text.get(span.start..span.end) else { continue };
        let mut rest = value;
        let mut offset = span.start;
        while let Some(i) = rest.find("${") {
            let tail = &rest[i + 2..];
            let Some(end) = tail.find('}') else { break };
            let key = tail[..end].trim();
            let from = offset + i;
            let to = from + 2 + end + 1;
            if key == name || alias.as_deref() == Some(key) || reverse_alias.as_deref() == Some(key) {
                out.push(Range::new(lines.pos(text, from), lines.pos(text, to)));
            }
            rest = &tail[end + 1..];
            offset = to;
        }
    }
    let root = doc.root_element();
    if root.tag_name().name() == "project" {
        for props in descendants_named(root, "properties", root.tag_name().namespace()) {
            for prop in props.children().filter(|n| n.is_element() && n.tag_name().name() == name) {
                let start = prop.range().start;
                let from = start + 1;
                let to = (from + name.len()).min(prop.range().end);
                out.push(Range::new(lines.pos(text, from), lines.pos(text, to)));
            }
        }
    }
    out.sort_by_key(|r| (r.start.line, r.start.col));
    out.dedup();
    out
}

/// A `<dependency>` version literal in a POM, with UTF-16 offsets of the `<version>` text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PomDependencyVersion {
    pub group_id: String,
    pub artifact_id: String,
    pub version: String,
    /// UTF-16 offset of the first character of the version text.
    pub from: u32,
    /// UTF-16 offset past the last character of the version text.
    pub to: u32,
}

/// Literal version declarations of `<dependency>` elements in a POM, for Maven Central version
/// inspection and completion. References (`${...}`), ranges and special versions are skipped.
pub fn pom_dependency_versions(text: &str) -> Vec<PomDependencyVersion> {
    let Ok(doc) = roxmltree::Document::parse(text) else {
        return Vec::new();
    };
    let root = doc.root_element();
    if root.tag_name().name() != "project" {
        return Vec::new();
    }
    let ns = root.tag_name().namespace();
    let mut out = Vec::new();
    collect_dependency_versions(root, ns, text, &mut out);
    out
}

fn collect_dependency_versions(
    node: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    text: &str,
    out: &mut Vec<PomDependencyVersion>,
) {
    if node.is_element() && node.tag_name().name() == "dependency" && node.tag_name().namespace() == ns {
        let (Some(group), Some(artifact), Some(version)) =
            (direct_text(node, "groupId", ns), direct_text(node, "artifactId", ns), direct_text(node, "version", ns))
        else {
            return;
        };
        if group.contains("${")
            || artifact.contains("${")
            || version.contains("${")
            || version.starts_with('[')
            || version.starts_with('(')
            || matches!(version.as_str(), "LATEST" | "RELEASE")
            || version.ends_with("-SNAPSHOT")
        {
            return;
        }
        if let Some(vnode) = child_elements(node, "version", ns).next() {
            let span = vnode.range();
            if let Some(open_end) = text.get(span.start..span.end).and_then(|s| s.find('>').map(|i| span.start + i + 1))
            {
                let raw = text.get(open_end..span.end.min(text.len())).unwrap_or("").split("</").next().unwrap_or("");
                let from_byte = open_end + (raw.len() - raw.trim_start().len());
                let to_byte = from_byte + raw.trim().len();
                if to_byte > from_byte {
                    out.push(PomDependencyVersion {
                        group_id: group,
                        artifact_id: artifact,
                        version,
                        from: text[..from_byte].encode_utf16().count() as u32,
                        to: text[..to_byte].encode_utf16().count() as u32,
                    });
                }
            }
        }
    }
    for child in node.children() {
        collect_dependency_versions(child, ns, text, out);
    }
}
