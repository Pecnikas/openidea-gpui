//! CocoaPods: the pods a `Podfile` asks for, and what `Podfile.lock` and `Pods/Manifest.lock` say was locked and
//! installed.

use super::ruby::{self, Call, literal, options, statements};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use tree_sitter::Node;

/// A `pod` line.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodRequest {
    /// With its subspec: `Firebase/Analytics`.
    pub name: String,
    /// `~> 5.9`, several joined with `, `; empty for any version.
    pub requirement: String,
    /// `path`, `git` or `podspec`, and where it points.
    pub source: Option<(String, String)>,
    /// The target it is under, `None` at the top of the file.
    pub target: Option<String>,
    pub row: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Podfile {
    /// `ios 15.0`.
    pub platform: Option<String>,
    pub targets: Vec<String>,
    pub pods: Vec<PodRequest>,
}

pub fn parse_podfile(text: &str) -> Podfile {
    let mut out = Podfile::default();
    if let Some(tree) = ruby::parse(text) {
        read(tree.root_node(), None, text, &mut out);
    }
    out
}

fn read(block: Node, target: Option<&str>, text: &str, out: &mut Podfile) {
    for node in statements(block) {
        // `pod 'A' if flag` and `if flag … end` still name a pod.
        let Some(call) = Call::of(node, text) else {
            if matches!(
                node.kind(),
                "if" | "unless"
                    | "if_modifier"
                    | "unless_modifier"
                    | "then"
                    | "else"
                    | "elsif"
                    | "method"
                    | "body_statement"
            ) {
                read(node, target, text, out);
            }
            continue;
        };
        let arguments = call.arguments();
        let first = arguments.first().and_then(|n| literal(*n, text));
        match call.name {
            "platform" => {
                let version = arguments.get(1).and_then(|n| literal(*n, text));
                out.platform = first.map(|name| version.map_or(name.clone(), |v| format!("{name} {v}")));
            }
            "target" | "abstract_target" => {
                let name = first.unwrap_or_default();
                if !name.is_empty() && !out.targets.contains(&name) {
                    out.targets.push(name.clone());
                }
                if let Some(block) = call.block() {
                    read(block, Some(&name), text, out);
                }
            }
            "pod" => {
                let Some(name) = first.filter(|n| !n.is_empty()) else { continue };
                let requirement: Vec<String> =
                    arguments[1..].iter().filter(|n| n.kind() == "string").filter_map(|n| literal(*n, text)).collect();
                let source = options(&arguments, text).into_iter().find_map(|(key, value)| {
                    let known = matches!(key.as_str(), "path" | "git" | "podspec");
                    known.then(|| literal(value, text)).flatten().map(|value| (key, value))
                });
                out.pods.push(PodRequest {
                    name,
                    requirement: requirement.join(", "),
                    source,
                    target: target.map(str::to_owned),
                    row: node.start_position().row as u32,
                });
            }
            _ => {
                if let Some(block) = call.block() {
                    read(block, target, text, out);
                }
            }
        }
    }
}

/// A pod of a lock file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedPod {
    /// With its subspec.
    pub name: String,
    pub version: String,
    /// The names of the pods it needs.
    pub dependencies: Vec<String>,
}

/// `Podfile.lock` or `Pods/Manifest.lock`, which have one format.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodLock {
    pub pods: Vec<LockedPod>,
    /// What the Podfile asked for when it was written: a pod and its requirement.
    pub requested: Vec<(String, String)>,
    /// The version of CocoaPods that wrote it.
    pub cocoapods: Option<String>,
}

impl PodLock {
    pub fn version(&self, pod: &str) -> Option<&str> {
        // `Firebase` may be locked through its subspecs only.
        let root = |name: &str| name.split('/').next().unwrap_or_default().to_owned();
        let exact = self.pods.iter().find(|p| p.name == pod);
        exact.or_else(|| self.pods.iter().find(|p| root(&p.name) == root(pod))).map(|p| p.version.as_str())
    }

    /// Each pod once with its version, without subspecs.
    pub fn versions(&self) -> BTreeMap<&str, &str> {
        self.pods.iter().map(|p| (p.name.split('/').next().unwrap_or(&p.name), p.version.as_str())).collect()
    }
}

/// `"GoogleUtilities/Environment (7.13.3)"` → the name and what stands in the brackets.
fn named(item: &str) -> (String, String) {
    let item = item.trim().trim_matches('"').trim_matches('\'');
    match item.split_once(" (") {
        Some((name, rest)) => (name.to_owned(), rest.trim_end_matches(')').to_owned()),
        None => (item.to_owned(), String::new()),
    }
}

/// CocoaPods writes the file itself, as YAML of one shape: sections at the margin, pods two spaces in, what a pod
/// needs four.
pub fn parse_lock(text: &str) -> PodLock {
    let mut out = PodLock::default();
    let mut section = "";
    for line in text.lines() {
        if !line.starts_with([' ', '-']) {
            let (key, value) = line.split_once(':').unwrap_or((line, ""));
            section = key;
            if key == "COCOAPODS" {
                out.cocoapods = Some(value.trim().to_owned()).filter(|v| !v.is_empty());
            }
            continue;
        }
        let Some(item) = line.trim_start().strip_prefix("- ") else { continue };
        let deep = line.len() - line.trim_start().len() >= 4;
        match section {
            "PODS" if deep => {
                if let Some(pod) = out.pods.last_mut() {
                    pod.dependencies.push(named(item).0);
                }
            }
            "PODS" => {
                let (name, version) = named(item.trim_end_matches(':'));
                out.pods.push(LockedPod { name, version, dependencies: Vec::new() });
            }
            "DEPENDENCIES" => out.requested.push(named(item)),
            _ => {}
        }
    }
    out
}

/// A line of `pod outdated`: `- Alamofire 5.8.0 -> 5.9.1 (latest version 5.10.2)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outdated {
    pub name: String,
    pub current: String,
    /// The newest version the Podfile allows.
    pub allowed: String,
    pub latest: String,
}

pub fn parse_outdated(output: &str) -> Vec<Outdated> {
    let plain = without_colours(output);
    let line = |line: &str| {
        let (left, right) = line.trim().strip_prefix("- ")?.split_once(" -> ")?;
        let (name, current) = left.trim().rsplit_once(' ')?;
        let (allowed, latest) = match right.split_once(" (latest version ") {
            Some((allowed, latest)) => (allowed.trim(), latest.trim_end().trim_end_matches(')')),
            None => (right.trim(), right.trim()),
        };
        // `(unused)` stands for a pod that the Podfile does not hold back.
        let allowed = if allowed.starts_with('(') { current } else { allowed };
        Some(Outdated {
            name: name.to_owned(),
            current: current.to_owned(),
            allowed: allowed.to_owned(),
            latest: latest.to_owned(),
        })
    };
    plain.lines().filter_map(line).collect()
}

/// `text` without the escape sequences that colour a terminal.
fn without_colours(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut parts = text.split("\u{1b}[");
    out.push_str(parts.next().unwrap_or_default());
    for part in parts {
        out.push_str(part.find(|c: char| c.is_ascii_alphabetic()).map_or("", |at| &part[at + 1..]));
    }
    out
}
