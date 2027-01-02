//! What the words of a `Fastfile`, a `Podfile` and their relatives are, for the editor's colours.

use super::fastlane::{LANE_WORDS, actions};
use super::ruby::{self, Call, children, literal, text_of, walk};
use std::collections::HashSet;
use std::ops::Range;
use tree_sitter::Node;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paint {
    /// A word of the DSL: `lane`, `platform`, `pod`, `target`.
    Keyword,
    /// The name of a lane, where it is declared and where it is called.
    Lane,
    /// A fastlane action.
    Action,
    /// An option: `scheme:`, `:git =>`, and the settings of a `Gymfile`.
    Option,
    Package,
    /// One or more requirements in a string: `~> 5.9`.
    Requirement,
    /// A URL or a folder.
    Source,
    /// `ENV["…"]`.
    Variable,
    /// A setting of a podspec: `s.version`.
    Field,
}

pub type Paints = Vec<(Range<usize>, Paint)>;

const FASTLANE_WORDS: [&str; 10] = [
    "desc",
    "platform",
    "before_all",
    "after_all",
    "before_each",
    "after_each",
    "error",
    "default_platform",
    "for_platform",
    "for_lane",
];

const POD_WORDS: [&str; 20] = [
    "platform",
    "target",
    "abstract_target",
    "abstract",
    "inherit!",
    "project",
    "workspace",
    "source",
    "plugin",
    "install!",
    "use_frameworks!",
    "use_modular_headers!",
    "inhibit_all_warnings!",
    "ensure_bundler!",
    "pre_install",
    "pre_integrate",
    "post_install",
    "post_integrate",
    "supports_swift_versions",
    "podspec",
];

/// The contents of a string, without its quotes.
fn inside(node: Node) -> Range<usize> {
    let range = node.byte_range();
    match node.kind() {
        "string" | "delimited_symbol" if range.len() >= 2 => range.start + 1..range.end - 1,
        _ => range,
    }
}

/// The call at `node`. A name inside an expression is no call: it may be a variable.
fn call_at<'t>(node: Node<'t>, text: &'t str) -> Option<Call<'t>> {
    const STATEMENTS: [&str; 6] = ["program", "body_statement", "block_body", "then", "if_modifier", "unless_modifier"];
    let statement = node.parent().is_none_or(|p| STATEMENTS.contains(&p.kind()));
    Call::of(node, text).filter(|_| node.kind() == "call" || statement)
}

fn option_keys(arguments: &[Node], out: &mut Paints) {
    for node in arguments {
        match node.kind() {
            "pair" => {
                if let Some(key) = node.child_by_field_name("key").filter(|k| k.kind().ends_with("symbol")) {
                    out.push((key.byte_range(), Paint::Option));
                }
            }
            "hash" => option_keys(&children(*node), out),
            _ => {}
        }
    }
}

fn environment(node: Node, text: &str, out: &mut Paints) {
    if node.kind() == "element_reference"
        && node.child_by_field_name("object").is_some_and(|o| text_of(o, text) == "ENV")
        && let Some(name) = children(node).get(1).filter(|n| n.kind() == "string")
    {
        out.push((inside(*name), Paint::Variable));
    }
}

fn sorted(mut out: Paints) -> Paints {
    out.retain(|(range, _)| !range.is_empty());
    out.sort_by_key(|(range, _)| (range.start, range.end));
    // Of two that overlap, the first stays.
    let mut end = 0;
    out.retain(|(range, _)| {
        let apart = range.start >= end;
        end = if apart { range.end } else { end };
        apart
    });
    out
}

/// `settings`: the file has an option of an action on each line (`Gymfile`, `Appfile`), not lanes.
pub fn fastfile_paints(text: &str, settings: bool) -> Paints {
    let Some(tree) = ruby::parse(text) else { return Vec::new() };
    let mut out = Vec::new();
    let mut lanes = HashSet::new();
    walk(tree.root_node(), |node| {
        if let Some(call) = Call::of(node, text).filter(|c| LANE_WORDS.contains(&c.name) && c.block().is_some()) {
            lanes.extend(call.arguments().first().and_then(|n| literal(*n, text)));
        }
    });
    walk(tree.root_node(), |node| {
        environment(node, text, &mut out);
        let Some(call) = call_at(node, text) else { return };
        let arguments = call.arguments();
        let method = call.method.byte_range();
        if LANE_WORDS.contains(&call.name) && call.block().is_some() {
            out.push((method, Paint::Keyword));
            out.extend(arguments.first().map(|n| (n.byte_range(), Paint::Lane)));
        } else if FASTLANE_WORDS.contains(&call.name) {
            out.push((method, Paint::Keyword));
        } else if lanes.contains(call.name) {
            out.push((method, Paint::Lane));
            option_keys(&arguments, &mut out);
        } else if settings {
            out.push((method, Paint::Option));
        } else if actions().contains_key(call.name) {
            out.push((method, Paint::Action));
            option_keys(&arguments, &mut out);
        }
    });
    sorted(out)
}

/// A `Podfile`, a podspec, or a fastlane `Pluginfile`, whose `gem` lines read the same.
pub fn podfile_paints(text: &str) -> Paints {
    let Some(tree) = ruby::parse(text) else { return Vec::new() };
    let mut out = Vec::new();
    // `s` of `Pod::Spec.new do |s|`, and the names of the subspecs inside it.
    let mut specs = HashSet::new();
    walk(tree.root_node(), |node| {
        environment(node, text, &mut out);
        if node.kind() == "call"
            && let (Some(receiver), Some(method)) =
                (node.child_by_field_name("receiver"), node.child_by_field_name("method"))
        {
            let name = text_of(method, text);
            let of_spec = specs.contains(text_of(receiver, text).split('.').next().unwrap_or_default());
            if text_of(receiver, text) == "Pod::Spec" || of_spec && matches!(name, "subspec" | "test_spec" | "app_spec")
            {
                let block = node.child_by_field_name("block");
                let named = block.and_then(|b| b.child_by_field_name("parameters")).map(children).unwrap_or_default();
                specs.extend(named.first().map(|n| text_of(*n, text)));
            }
            if of_spec {
                out.push((
                    method.byte_range(),
                    if name.ends_with("dependency") { Paint::Keyword } else { Paint::Field },
                ));
                if name.ends_with("dependency") {
                    let arguments = node.child_by_field_name("arguments").map(children).unwrap_or_default();
                    package(&arguments, text, &mut out);
                }
            }
            return;
        }
        let Some(call) = call_at(node, text) else { return };
        let arguments = call.arguments();
        if matches!(call.name, "pod" | "gem") && !arguments.is_empty() {
            out.push((call.method.byte_range(), Paint::Keyword));
            package(&arguments, text, &mut out);
        } else if POD_WORDS.contains(&call.name) {
            out.push((call.method.byte_range(), Paint::Keyword));
            match (call.name, arguments.as_slice()) {
                ("platform", [_, version, ..]) => out.push((inside(*version), Paint::Requirement)),
                ("source", [url, ..]) => out.push((inside(*url), Paint::Source)),
                _ => {}
            }
            option_keys(&arguments, &mut out);
        }
    });
    sorted(out)
}

/// The name, the requirements and the source after `pod`, `gem` and `s.dependency`.
fn package(arguments: &[Node], text: &str, out: &mut Paints) {
    let Some((name, rest)) = arguments.split_first() else { return };
    if name.kind() == "string" {
        out.push((inside(*name), Paint::Package));
    }
    option_keys(rest, out);
    out.extend(rest.iter().filter(|n| n.kind() == "string").map(|n| (inside(*n), Paint::Requirement)));
    for (key, value) in ruby::options(rest, text) {
        let paint = match key.as_str() {
            "git" | "path" | "podspec" | "http" | "source" => Paint::Source,
            "tag" | "branch" | "commit" => Paint::Requirement,
            _ => continue,
        };
        if value.kind() == "string" {
            out.push((inside(value), paint));
        }
    }
}
