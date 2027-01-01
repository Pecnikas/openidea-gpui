//! Names in CI pipelines that stand for nothing: what a schema cannot tell, as it takes the whole file and the ones it
//! includes. Only what these files prove is reported; where a name can come from elsewhere, nothing is said.

pub mod github;
pub mod gitlab;

use crate::Format;
use crate::value::{Data, Entry, Node, Span};
use ide_docker::dockerfile::closest;
use std::collections::{HashMap, HashSet, VecDeque};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The inspection it belongs to, one of [`INSPECTIONS`].
    pub inspection: &'static str,
    pub span: Span,
    /// With a `{name}` for each of `values`, so that it can be translated.
    pub message: &'static str,
    pub values: Vec<(&'static str, String)>,
    pub fix: Option<Fix>,
}

/// The name that was probably meant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fix {
    pub name: String,
    /// What `text` replaces.
    pub span: Span,
    pub text: String,
}

/// Every inspection of this module.
pub const INSPECTIONS: [&str; 6] = [
    gitlab::UNDEFINED_STAGE,
    gitlab::UNDEFINED_JOB,
    gitlab::UNDEFINED_REFERENCE,
    gitlab::CYCLIC,
    github::MISSING_USES,
    github::UNDEFINED_PROPERTY,
];

/// The documents of `text`; `None` when a part of it cannot be read, as names may be missing then.
fn documents(text: &str) -> Option<Vec<Node>> {
    let (documents, problems) = crate::documents(Format::Yaml, text);
    (!problems.iter().any(|p| matches!(p.code, "syntax" | "depth"))).then_some(documents)
}

/// The value of `key`; of a repeated one the last, which is what the services read.
fn last<'n>(node: &'n Node, key: &str) -> Option<&'n Node> {
    node.entries().iter().rev().find(|e| e.key == key).map(|e| &e.value)
}

/// Where the text of a string is, without its quotes. `None` when it is not written there: it comes through an alias.
fn place(text: &str, node: &Node) -> Option<Span> {
    let value = node.as_str()?;
    let raw = text.get(node.span.clone())?;
    let quoted = raw.len() >= 2 && raw.starts_with(['"', '\'']) && raw.ends_with(['"', '\'']);
    match quoted {
        true => Some(node.span.start + 1..node.span.end - 1),
        false => (raw == value).then(|| node.span.clone()),
    }
}

/// `name` in the place of the string `node`, written so that YAML reads it back.
fn replace(text: &str, node: &Node, name: &str) -> Option<Fix> {
    let inner = place(text, node)?;
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ' ');
    let starts = name.starts_with(|c: char| c.is_alphabetic() || matches!(c, '_' | '.' | '/'));
    let word = matches!(name.to_ascii_lowercase().as_str(), "true" | "false" | "null" | "yes" | "no" | "on" | "off");
    let written = match text[node.span.clone()].chars().next()? {
        '"' => {
            let json = serde_json::Value::from(name).to_string();
            json[1..json.len() - 1].to_owned()
        }
        '\'' => name.replace('\'', "''"),
        _ if starts && !word && !name.ends_with(' ') && name.chars().all(plain) => name.to_owned(),
        _ => format!("'{}'", name.replace('\'', "''")),
    };
    Some(Fix { name: name.to_owned(), span: inner, text: written })
}

/// The fix of the string `node`, when one of `names` looks like what was meant.
fn nearest<'n>(text: &str, node: &Node, names: impl IntoIterator<Item = &'n str>) -> Option<Fix> {
    let written = node.as_str()?;
    replace(text, node, closest(written, names.into_iter().filter(|n| *n != written))?)
}

/// The strings of a list, or the one string that stands in its place.
fn strings(node: &Node) -> Vec<&Node> {
    match &node.data {
        Data::String(_) => vec![node],
        Data::Array(items) if !node.tagged => items.iter().filter(|n| n.as_str().is_some()).collect(),
        _ => Vec::new(),
    }
}

fn visit<'n>(node: &'n Node, seen: &mut dyn FnMut(&'n Node)) {
    seen(node);
    match &node.data {
        Data::Array(items) => items.iter().for_each(|n| visit(n, seen)),
        Data::Object(entries) => entries.iter().for_each(|e: &Entry| visit(&e.value, seen)),
        _ => {}
    }
}

/// `from` and the shortest way from it to `to` along `edges`.
fn way<'n>(edges: &HashMap<&'n str, Vec<&'n str>>, from: &'n str, to: &str) -> Option<Vec<&'n str>> {
    let (mut before, mut queue) = (HashMap::new(), VecDeque::from([from]));
    let mut seen = HashSet::from([from]);
    while let Some(at) = queue.pop_front() {
        if at == to {
            let mut path = vec![at];
            while let Some(&previous) = path.last().and_then(|last| before.get(last)) {
                path.push(previous);
            }
            path.reverse();
            return Some(path);
        }
        for &next in edges.get(at).into_iter().flatten() {
            if seen.insert(next) {
                before.insert(next, at);
                queue.push_back(next);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests;
