//! XML Schema, read as far as completion needs it: which elements and attributes a place takes and what they mean.

use super::{Content, Described};
use crate::Context;
use roxmltree::{Document, Node, ParsingOptions};
use std::collections::HashSet;

const MAX_FILES: usize = 40;
const MAX_DEPTH: usize = 40;

/// The schema files a document needs, with what they include and import.
fn files(locations: &[&str], context: &Context<'_>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut queue: Vec<String> = locations.iter().rev().map(|l| (*l).to_owned()).collect();
    while let Some(location) = queue.pop() {
        if out.len() >= MAX_FILES || !seen.insert(location.clone()) {
            continue;
        }
        let Some((_, text)) = (context.import)(&location) else { continue };
        if let Ok(document) = parse(&text) {
            for node in document
                .root_element()
                .children()
                .filter(|n| ["include", "import", "redefine"].contains(&n.tag_name().name()))
            {
                let Some(next) = node.attribute("schemaLocation") else { continue };
                let joined = match url::Url::parse(&location).ok().and_then(|base| base.join(next).ok()) {
                    Some(url) => url.to_string(),
                    None => match location.rsplit_once('/') {
                        Some((folder, _)) if !next.starts_with('/') && !next.contains("://") => {
                            format!("{folder}/{next}")
                        }
                        _ => next.to_owned(),
                    },
                };
                queue.push(joined);
            }
        }
        out.push(text);
    }
    out
}

fn parse(text: &str) -> Result<Document<'_>, roxmltree::Error> {
    Document::parse_with_options(
        text,
        ParsingOptions { allow_dtd: true, nodes_limit: 500_000, ..ParsingOptions::default() },
    )
}

struct Set<'d>(Vec<Node<'d, 'd>>);

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// The text of its `xs:documentation`.
fn about(node: Node<'_, '_>) -> Option<String> {
    let note = node.children().find(|n| n.tag_name().name() == "annotation")?;
    let texts = note.children().filter(|n| n.tag_name().name() == "documentation");
    let text: Vec<String> = texts
        .map(|d| {
            let all: String = d.descendants().filter(|n| n.is_text()).filter_map(|n| n.text()).collect();
            all.lines().map(str::trim).collect::<Vec<_>>().join("\n").trim().to_owned()
        })
        .collect();
    Some(text.join("\n\n")).filter(|t| !t.trim().is_empty())
}

impl<'d> Set<'d> {
    fn global(&self, kind: &str, name: &str) -> Option<Node<'d, 'd>> {
        let name = local(name);
        let fits = |n: &Node<'d, 'd>| n.tag_name().name() == kind && n.attribute("name") == Some(name);
        self.0.iter().find_map(|root| root.children().find(fits))
    }

    /// The type of an element or attribute: written inside it, or named.
    fn type_of(&self, node: Node<'d, 'd>) -> Option<Node<'d, 'd>> {
        let inside = node.children().find(|n| matches!(n.tag_name().name(), "complexType" | "simpleType"));
        inside.or_else(|| {
            let name = node.attribute("type")?;
            self.global("complexType", name).or_else(|| self.global("simpleType", name))
        })
    }

    /// `ref="…"` followed.
    fn resolved(&self, node: Node<'d, 'd>) -> Node<'d, 'd> {
        node.attribute("ref").and_then(|r| self.global(node.tag_name().name(), r)).unwrap_or(node)
    }

    /// The elements and attributes `node` (a type or a part of one) brings.
    fn collect(
        &self,
        node: Node<'d, 'd>,
        elements: &mut Vec<Node<'d, 'd>>,
        attributes: &mut Vec<Node<'d, 'd>>,
        depth: usize,
    ) {
        if depth > MAX_DEPTH {
            return;
        }
        for child in node.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "element" => {
                    let element = self.resolved(child);
                    elements.push(element);
                    // Whatever may stand in for it.
                    if let Some(head) = element.attribute("name") {
                        let stands =
                            |n: &Node<'d, 'd>| n.attribute("substitutionGroup").is_some_and(|g| local(g) == head);
                        elements.extend(self.0.iter().flat_map(|r| r.children()).filter(stands));
                    }
                }
                "attribute" => attributes.push(child),
                kind @ ("group" | "attributeGroup") if child.attribute("ref").is_some() => {
                    if let Some(group) = child.attribute("ref").and_then(|r| self.global(kind, r)) {
                        self.collect(group, elements, attributes, depth + 1);
                    }
                }
                kind @ ("extension" | "restriction") => {
                    let base = child.attribute("base").and_then(|b| self.global("complexType", b));
                    if let Some(base) = base.filter(|b| *b != node) {
                        let mut inherited = Vec::new();
                        let into = if kind == "extension" { &mut *elements } else { &mut inherited };
                        self.collect(base, into, attributes, depth + 1);
                    }
                    self.collect(child, elements, attributes, depth + 1);
                }
                "sequence" | "choice" | "all" | "complexContent" | "simpleContent" => {
                    self.collect(child, elements, attributes, depth + 1);
                }
                _ => {}
            }
        }
    }

    /// The accepted texts of a simple type.
    fn values(&self, node: Node<'d, 'd>, out: &mut Vec<Described>, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for child in node.children().filter(Node::is_element) {
            match child.tag_name().name() {
                "enumeration" => {
                    if let Some(name) = child.attribute("value") {
                        out.push(Described { name: name.to_owned(), about: about(child), ..Described::default() });
                    }
                }
                "restriction" | "simpleType" | "union" | "simpleContent" | "extension" => {
                    let named = child.attribute("memberTypes").unwrap_or_default().split_whitespace();
                    for name in named.chain(child.attribute("base")) {
                        if let Some(base) = self.global("simpleType", name) {
                            self.values(base, out, depth + 1);
                        }
                    }
                    self.values(child, out, depth + 1);
                }
                _ => {}
            }
        }
        if node.tag_name().name() == "simpleType"
            && out.is_empty()
            && node.descendants().any(|n| n.attribute("base").is_some_and(|b| local(b) == "boolean"))
        {
            out.extend(["true", "false"].map(|v| Described { name: v.into(), ..Described::default() }));
        }
    }

    fn values_of(&self, node: Node<'d, 'd>) -> Vec<Described> {
        let mut out = Vec::new();
        if node.attribute("type").is_some_and(|t| local(t) == "boolean") {
            out.extend(["true", "false"].map(|v| Described { name: v.into(), ..Described::default() }));
        } else if let Some(of) = self.type_of(node) {
            self.values(of, &mut out, 0);
        }
        out
    }

    fn described(&self, node: Node<'d, 'd>) -> Option<Described> {
        let about = about(node).or_else(|| self.type_of(node).and_then(about));
        Some(Described { name: node.attribute("name")?.to_owned(), about, ..Described::default() })
    }

    fn parts(&self, element: Node<'d, 'd>) -> (Vec<Node<'d, 'd>>, Vec<Node<'d, 'd>>) {
        let (mut elements, mut attributes) = (Vec::new(), Vec::new());
        if let Some(of) = self.type_of(element) {
            self.collect(of, &mut elements, &mut attributes, 0);
        }
        (elements, attributes)
    }
}

pub fn content(locations: &[&str], path: &[&str], context: &Context<'_>) -> Option<Content> {
    if locations.is_empty() {
        return None;
    }
    let texts = files(locations, context);
    let documents: Vec<Document<'_>> = texts.iter().filter_map(|t| parse(t).ok()).collect();
    let set = Set(documents.iter().map(|d| d.root_element()).filter(|r| r.tag_name().name() == "schema").collect());
    let unique = |nodes: Vec<Node<'_, '_>>| {
        let mut seen = HashSet::new();
        let mut out: Vec<Described> = Vec::new();
        for node in nodes.into_iter().filter(|n| n.attribute("abstract") != Some("true")) {
            if let Some(d) = set.described(node).filter(|d| seen.insert(d.name.clone())) {
                out.push(d);
            }
        }
        out
    };
    let Some((first, rest)) = path.split_first() else {
        let globals = set.0.first()?.children().filter(|n| n.tag_name().name() == "element").collect();
        return Some(Content { children: unique(globals), ..Content::default() });
    };
    let mut element = set.global("element", first)?;
    for name in rest {
        let (elements, _) = set.parts(element);
        element =
            elements.into_iter().find(|e| e.attribute("name") == Some(name)).or_else(|| set.global("element", name))?;
    }
    let (elements, attributes) = set.parts(element);
    let mut listed: Vec<Described> = Vec::new();
    for attribute in attributes {
        let target = set.resolved(attribute);
        if attribute.attribute("use") == Some("prohibited") {
            continue;
        }
        let Some(described) = set.described(target) else { continue };
        if !listed.iter().any(|a| a.name == described.name) {
            let required = attribute.attribute("use") == Some("required");
            listed.push(Described { required, values: set.values_of(target), ..described });
        }
    }
    listed.sort_by_key(|a| !a.required);
    let about = set.described(element).and_then(|d| d.about);
    Some(Content { children: unique(elements), attributes: listed, values: set.values_of(element), about })
}
