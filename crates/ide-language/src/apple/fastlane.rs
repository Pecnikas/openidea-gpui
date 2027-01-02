//! fastlane's `Fastfile`: its lanes with what their `desc` says, the options they take and the platform they are for.

use super::ruby::{self, Call, literal, statements, text_of, walk};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::LazyLock;
use tree_sitter::Node;

/// An option of a lane: a name its block reads (`options[:build]`), or a keyword parameter of the block.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaneOption {
    pub name: String,
    /// The source of a keyword parameter's default.
    pub default: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lane {
    pub name: String,
    pub platform: Option<String>,
    /// `private_lane`: other lanes call it, the command line cannot.
    pub private: bool,
    /// The `desc` lines above it.
    pub description: String,
    pub options: Vec<LaneOption>,
    pub row: u32,
}

impl Lane {
    /// What `fastlane` takes to run it: `ios beta`.
    pub fn path(&self) -> String {
        self.platform.as_ref().map_or_else(|| self.name.clone(), |p| format!("{p} {}", self.name))
    }

    /// The first line of the description.
    pub fn summary(&self) -> &str {
        self.description.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fastfile {
    pub lanes: Vec<Lane>,
    pub default_platform: Option<String>,
    /// The files of `import "…"`, as written: relative to the file's folder.
    pub imports: Vec<String>,
}

/// The calls that declare a lane.
pub const LANE_WORDS: [&str; 3] = ["lane", "private_lane", "override_lane"];

pub fn parse(text: &str) -> Fastfile {
    let mut out = Fastfile::default();
    if let Some(tree) = ruby::parse(text) {
        read(tree.root_node(), None, text, &mut out);
        if tree.root_node().has_error() {
            lanes_by_line(text, &mut out.lanes);
        }
    }
    out
}

/// Adds the lanes that the tree of a broken text has lost, by the lines that start them.
fn lanes_by_line(text: &str, lanes: &mut Vec<Lane>) {
    static START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\s*)(platform|lane|private_lane|override_lane)[\s(]+:(\w+)\)?\s+do\b").expect("a valid pattern")
    });
    // The platform that is open, and how far its line is indented.
    let mut platform: Option<(usize, String)> = None;
    for (row, line) in text.lines().enumerate() {
        let Some(found) = START.captures(line) else { continue };
        let indent = found[1].len();
        platform = platform.filter(|(at, _)| indent > *at);
        if &found[2] == "platform" {
            platform = Some((indent, found[3].to_owned()));
        } else if !lanes.iter().any(|l| l.row as usize == row) {
            lanes.push(Lane {
                name: found[3].to_owned(),
                platform: platform.as_ref().map(|(_, name)| name.clone()),
                private: &found[2] == "private_lane",
                row: row as u32,
                ..Default::default()
            });
        }
    }
    lanes.sort_by_key(|l| l.row);
}

fn read(block: Node, platform: Option<&str>, text: &str, out: &mut Fastfile) {
    let mut description: Vec<String> = Vec::new();
    for node in statements(block) {
        let Some(call) = Call::of(node, text) else {
            description.clear();
            continue;
        };
        let arguments = call.arguments();
        let first = arguments.first().and_then(|n| literal(*n, text));
        match call.name {
            "desc" => {
                description.extend(first);
                continue;
            }
            "default_platform" => out.default_platform = first,
            "import" => out.imports.extend(first),
            "platform" if platform.is_none() => {
                if let (Some(name), Some(block)) = (first, call.block()) {
                    read(block, Some(&name), text, out);
                }
            }
            word if LANE_WORDS.contains(&word) => {
                if let (Some(name), Some(block)) = (first, call.block()) {
                    out.lanes.push(Lane {
                        name,
                        platform: platform.map(str::to_owned),
                        private: word == "private_lane",
                        description: description.join("\n"),
                        options: options(block, text),
                        row: node.start_position().row as u32,
                    });
                }
            }
            _ => {}
        }
        description.clear();
    }
}

/// The options a lane's block names, in the order it does.
fn options(block: Node, text: &str) -> Vec<LaneOption> {
    let mut out: Vec<LaneOption> = Vec::new();
    let mut add = |name: String, default: Option<String>| {
        if !name.is_empty() && !out.iter().any(|o| o.name == name) {
            out.push(LaneOption { name, default });
        }
    };
    let mut hash = None;
    for parameter in block.child_by_field_name("parameters").map(ruby::children).unwrap_or_default() {
        match parameter.kind() {
            "identifier" if hash.is_none() => hash = Some(text_of(parameter, text)),
            "keyword_parameter" => {
                let name = parameter.child_by_field_name("name").map(|n| text_of(n, text).to_owned());
                let default = parameter.child_by_field_name("value").map(|n| text_of(n, text).to_owned());
                add(name.unwrap_or_default(), default);
            }
            _ => {}
        }
    }
    let Some(hash) = hash else { return out };
    walk(block, |node| {
        let (object, key) = match node.kind() {
            "element_reference" => (node.child_by_field_name("object"), ruby::children(node).get(1).copied()),
            "call"
                if node
                    .child_by_field_name("method")
                    .is_some_and(|m| matches!(text_of(m, text), "fetch" | "key?" | "dig")) =>
            {
                let arguments = node.child_by_field_name("arguments").map(ruby::children).unwrap_or_default();
                (node.child_by_field_name("receiver"), arguments.first().copied())
            }
            _ => return,
        };
        if object.is_some_and(|o| text_of(o, text) == hash)
            && let Some(name) = key.filter(|k| k.kind() == "simple_symbol").and_then(|k| literal(k, text))
        {
            add(name, None);
        }
    });
    out
}

/// Whether a `Gemfile` or `Gemfile.lock` has the gem `name`, so that its command runs through `bundle exec`.
pub fn has_gem(gemfile: &str, name: &str) -> bool {
    gemfile.lines().any(|line| {
        let line = line.trim();
        // `    fastlane (2.225.0)` of the lock file.
        if line.strip_prefix(name).is_some_and(|rest| rest.starts_with(" (")) {
            return true;
        }
        let Some(rest) = line.strip_prefix("gem").map(|r| r.trim_start_matches(['(', ' ', '\t'])) else { return false };
        ['"', '\'']
            .iter()
            .any(|q| rest.strip_prefix(*q).and_then(|r| r.strip_prefix(name)).is_some_and(|r| r.starts_with(*q)))
    })
}

/// fastlane's own actions and the names of their options; those of plugins are not among them.
pub fn actions() -> &'static BTreeMap<&'static str, Vec<&'static str>> {
    static ACTIONS: LazyLock<BTreeMap<&str, Vec<&str>>> = LazyLock::new(|| {
        let lines = include_str!("fastlane_actions.txt").lines().filter(|l| !l.starts_with('#'));
        let action = |line: &'static str| {
            let (name, options) = line.split_once(':')?;
            Some((name, options.split_whitespace().collect()))
        };
        lines.filter_map(action).collect()
    });
    &ACTIONS
}
