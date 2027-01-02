//! Editor support for a POM: positions in its text shared by the features here.

pub(super) mod completion_context;
pub(super) mod duplicates;
pub(super) mod goto;
pub(super) mod problems;
pub(super) mod undefined;
pub(super) mod usages;

use crate::maven::model::activation::ProfileActivation;
use crate::maven::model::raw::RawPom;
use crate::maven::model::resolver::Resolver;
use crate::xml::Element;
use ide_core::maven_config::{MavenConfig, interpolate};
use ide_core::{Pos, Range};
use std::collections::{HashMap, HashSet};

use std::path::{Path, PathBuf};

/// Resolution settings shared by POM navigation and managed-version gutters.
#[derive(Clone, Debug, Default)]
pub struct PomNavigationOptions {
    pub local_repo: Option<PathBuf>,
    /// `-P` choices that decide which profile's management and properties apply.
    pub profiles: Vec<String>,
    /// Maven's runtime JDK major, for `<activation><jdk>`.
    pub jdk_version: Option<u32>,
}

impl PomNavigationOptions {
    fn resolver(&self) -> Resolver {
        let activation =
            ProfileActivation { profiles: self.profiles.clone(), choices: Vec::new(), jdk: self.jdk_version };
        Resolver::new(self.local_repo.clone(), activation)
    }
}

/// Byte offset of `pos` (0-based line / UTF-16 column), clamped to `text`.
fn offset_at(text: &str, pos: Pos) -> usize {
    let (mut line_seen, mut at) = (0usize, 0usize);
    if pos.line > 0 {
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_seen += 1;
                if line_seen == pos.line as usize {
                    at = i + 1;
                    break;
                }
            }
        }
        if line_seen < pos.line as usize {
            return text.len();
        }
    }
    let line_end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let (mut col, mut byte) = (0u32, at);
    for c in text[at..line_end].chars() {
        let width = c.len_utf16() as u32;
        if col + width > pos.col {
            break;
        }
        col += width;
        byte += c.len_utf8();
    }
    byte
}

/// 0-based line / UTF-16 column of byte offset `at`.
pub(super) fn pos_at(text: &str, at: usize) -> Pos {
    let before = &text[..at];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    Pos::new(before.matches('\n').count() as u32, before[line_start..].encode_utf16().count() as u32)
}

/// The `${property}` reference covering byte offset `at`: its name and the span of
/// the whole reference. `None` when `at` is outside one (a closing `${…}` before it
/// ends the search: references do not nest).
fn property_ref_at(text: &str, at: usize) -> Option<(&str, usize, usize)> {
    // `at` may sit on the `$` itself.
    let open = text[..at].rfind("${").or_else(|| text[at..].starts_with("${").then_some(at))?;
    let close = open + 2 + text[open + 2..].find('}')?;
    (close >= at).then(|| (text[open + 2..close].trim(), open, close + 1))
}

/// Whether `root` is the `<project>` of a POM, with Maven's namespace or none.
pub(super) fn is_project_element(root: roxmltree::Node) -> bool {
    const NAMESPACES: [&str; 2] = ["http://maven.apache.org/pom/", "https://maven.apache.org/pom/"];
    root.tag_name().name() == "project"
        && root.tag_name().namespace().is_none_or(|ns| {
            let ns = ns.trim().to_ascii_lowercase();
            NAMESPACES.iter().any(|known| ns.starts_with(known))
        })
}

/// The elements containing `at`, from the root down to the innermost one.
pub(crate) fn element_path(root: &Element, at: usize) -> Vec<&Element> {
    let mut path = vec![root];
    let mut innermost = root;
    while let Some(next) = innermost.children.iter().find(|c| c.start <= at && at < c.end) {
        path.push(next);
        innermost = next;
    }
    path
}

/// The `<groupId>` / `<artifactId>` of a dependency or plugin element, with the
/// plugin default (`org.apache.maven.plugins`) applied.
fn coordinates(e: &Element, props: &HashMap<String, String>) -> Option<(String, String)> {
    let group = if e.name == "plugin" && e.text_of("groupId").is_none() {
        "org.apache.maven.plugins".to_owned()
    } else {
        interpolate(&e.text_of("groupId")?, props)
    };
    Some((group, interpolate(&e.text_of("artifactId")?, props)))
}

fn node_range(node: roxmltree::Node<'_, '_>, text: &str, lines: &LineIndex) -> Range {
    let r = node.range();
    Range::new(lines.pos(text, r.start), lines.pos(text, r.end))
}

fn open_tag_range(node: roxmltree::Node<'_, '_>, text: &str, lines: &LineIndex) -> Range {
    let r = node.range();
    let end = opening_tag_end(text, r.start, r.end).min(r.end);
    Range::new(lines.pos(text, r.start), lines.pos(text, end))
}

fn close_tag_pos(node: roxmltree::Node<'_, '_>, text: &str, lines: &LineIndex) -> Pos {
    let r = node.range();
    let end = r.end.min(text.len());
    let at = text.get(r.start..end).and_then(|s| s.rfind("</")).map(|i| r.start + i).unwrap_or(end);
    lines.pos(text, at)
}

fn line_of(node: roxmltree::Node<'_, '_>, text: &str, lines: &LineIndex) -> u32 {
    lines.pos(text, node.range().start).line + 1
}

fn node_text_trimmed(node: roxmltree::Node<'_, '_>) -> String {
    node_text(node).trim().to_owned()
}

fn child_value(node: roxmltree::Node<'_, '_>, name: &str, ns: Option<&str>) -> Option<String> {
    let value = child_elements(node, name, ns).next().map(node_text_trimmed)?;
    (!value.is_empty()).then_some(value)
}

fn direct_child<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &'a str,
    ns: Option<&'a str>,
) -> Option<roxmltree::Node<'a, 'input>> {
    child_elements(node, name, ns).next()
}

fn descendants_named<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &'a str,
    ns: Option<&'a str>,
) -> Vec<roxmltree::Node<'a, 'input>> {
    let mut out = Vec::new();
    for child in node.children() {
        if child.is_element() && child.tag_name().name() == name && child.tag_name().namespace() == ns {
            out.push(child);
        }
        out.extend(descendants_named(child, name, ns));
    }
    out
}

struct LineIndex {
    starts: Vec<usize>,
}

impl LineIndex {
    fn new(text: &str) -> Self {
        let mut starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                starts.push(i + 1);
            }
        }
        Self { starts }
    }

    fn pos(&self, text: &str, at: usize) -> Pos {
        let at = at.min(text.len());
        let line = self.starts.partition_point(|&s| s <= at).saturating_sub(1);
        let line_start = self.starts[line];
        Pos::new(line as u32, text[line_start..at].encode_utf16().count() as u32)
    }
}

fn child_elements<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &'a str,
    ns: Option<&'a str>,
) -> impl Iterator<Item = roxmltree::Node<'a, 'input>> + 'a {
    node.children().filter(move |n| n.is_element() && n.tag_name().name() == name && n.tag_name().namespace() == ns)
}

fn node_text(node: roxmltree::Node<'_, '_>) -> String {
    node.children().filter(|n| n.is_text()).filter_map(|n| n.text()).collect()
}

fn direct_text(node: roxmltree::Node<'_, '_>, name: &str, ns: Option<&str>) -> Option<String> {
    let child = child_elements(node, name, ns).next()?;
    let text = node_text(child);
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn opening_tag_end(text: &str, start: usize, end: usize) -> usize {
    let bytes = text.as_bytes();
    let limit = end.min(bytes.len());
    let mut i = start;
    let mut quote: Option<u8> = None;
    while i < limit {
        match (quote, bytes[i]) {
            (Some(q), b) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(bytes[i]),
            (None, b'>') => return i + 1,
            _ => {}
        }
        i += 1;
    }
    limit
}

fn profile_properties<'a>(
    profile: roxmltree::Node<'_, '_>,
    ns: Option<&str>,
    ctx_props: &HashMap<String, String>,
    maven_config: &MavenConfig,
    base: &'a HashMap<String, String>,
    finalize: impl FnOnce(HashMap<String, String>) -> HashMap<String, String>,
) -> std::borrow::Cow<'a, HashMap<String, String>> {
    let mut merged: Option<HashMap<String, String>> = None;
    for props_el in child_elements(profile, "properties", ns) {
        for prop in props_el.children().filter(|n| n.is_element() && n.tag_name().namespace() == ns) {
            merged
                .get_or_insert_with(|| ctx_props.clone())
                .insert(prop.tag_name().name().to_owned(), node_text(prop).trim().to_owned());
        }
    }
    match merged {
        Some(mut map) => {
            maven_config.apply_properties(&mut map);
            std::borrow::Cow::Owned(finalize(map))
        }
        None => std::borrow::Cow::Borrowed(base),
    }
}

/// Profiles of `pom` that are on when building `project_pom`.
fn active_profile_ids(
    pom: &RawPom,
    project_pom: &Path,
    packaging: &str,
    options: &PomNavigationOptions,
) -> HashSet<String> {
    let project_dir = project_pom.parent().unwrap_or(Path::new(""));
    options.resolver().active(pom, project_dir, packaging).into_iter().map(|profile| profile.id.clone()).collect()
}

/// The range of element `e` in `text`.
fn range_of(text: &str, e: &Element) -> Range {
    Range::new(pos_at(text, e.start), pos_at(text, e.end))
}

/// The trimmed text value of `e`, for property navigation: the caret lands right before the
/// first character of the value (`3` in `<commons-lang3.version>3.22.0</commons-lang3.version>`),
/// with the value selected rather than the whole element.
fn value_range_of(text: &str, e: &Element) -> Range {
    let open_end =
        text.get(e.start..e.inner_end).and_then(|open| open.find('>').map(|i| e.start + i + 1)).unwrap_or(e.start);
    let raw = text.get(open_end..e.inner_end.min(text.len())).unwrap_or("");
    let from = open_end + (raw.len() - raw.trim_start().len());
    let to = from + raw.trim().len();
    Range::new(pos_at(text, from), pos_at(text, to))
}
