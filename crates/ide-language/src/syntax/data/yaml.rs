//! YAML anchors (`&name`) and the aliases (`*name`) that refer to them, the key path
//! at a position, and the Structure view's document and sequence item nodes. An alias
//! refers to the closest anchor of that name before it in the same document; a later
//! anchor of the same name starts a new binding.
use crate::syntax::ParsedTree;
use crate::syntax::lines::{LineIndex, byte_at};
use ide_core::{OutlineItem, Pos, Range, SymbolKind};
use tree_sitter::Node;

/// One anchor binding: the anchor's name and the aliases resolved to it. Ranges
/// cover the name only, without the `&` / `*` sigil.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YamlAnchor {
    pub name: String,
    pub definition: Range,
    pub aliases: Vec<Range>,
}

impl YamlAnchor {
    /// The definition followed by every alias, in document order.
    pub fn ranges(&self) -> impl Iterator<Item = Range> + '_ {
        std::iter::once(self.definition).chain(self.aliases.iter().copied())
    }
}

/// Anchors and aliases counted per document; documents beyond this are skipped.
const MAX_NODES: usize = 100_000;

impl ParsedTree<'_> {
    /// The anchor binding whose `&name` or one of whose `*name` aliases holds
    /// `pos` (its end included). An alias with no anchor before it answers none.
    pub fn yaml_anchor_at(&self, pos: Pos) -> Option<YamlAnchor> {
        if self.grammar != "yaml" {
            return None;
        }
        let at = byte_at(self.text, pos)?;
        let root = self.tree.root_node();
        let mut cursor = root.walk();
        let document = root
            .named_children(&mut cursor)
            .find(|d| d.kind() == "document" && d.start_byte() <= at && at <= d.end_byte())?;
        let (anchors, unresolved) = bindings(document, self.text);
        let lines = LineIndex::new(self.text);
        let holds = |(start, end): (usize, usize)| start <= at && at <= end;
        if unresolved.iter().any(|&r| holds(r)) {
            return None;
        }
        let found = anchors.into_iter().find(|b| holds(b.definition) || b.aliases.iter().any(|&r| holds(r)))?;
        Some(YamlAnchor {
            name: self.text[found.definition.0..found.definition.1].to_owned(),
            definition: lines.range(found.definition.0, found.definition.1),
            aliases: found.aliases.into_iter().map(|(s, e)| lines.range(s, e)).collect(),
        })
    }
}

impl ParsedTree<'_> {
    /// The key path of the value or key at `pos` within its document, as Copy Reference
    /// gives it: keys joined by `.`, `[i]` for a sequence item, and `["key"]` for a key
    /// holding `.`, `[`, `]`, `"` or a space. None outside any key or item, and under
    /// a complex (multi-line, flow or alias) key.
    pub fn yaml_key_path(&self, pos: Pos) -> Option<String> {
        let mut path = String::new();
        for step in self.yaml_key_steps(pos)? {
            match step {
                YamlKeyStep::Index(i) => path.push_str(&format!("[{i}]")),
                YamlKeyStep::Key(key) if key.contains(['.', '[', ']', '"', ' ']) || key.is_empty() => {
                    path.push_str(&format!("[{}]", serde_json::Value::String(key)))
                }
                YamlKeyStep::Key(key) => {
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(&key);
                }
            }
        }
        Some(path)
    }

    /// The keys and sequence indexes from the document's root down to `pos`; see
    /// [`Self::yaml_key_path`].
    pub fn yaml_key_steps(&self, pos: Pos) -> Option<Vec<YamlKeyStep>> {
        if self.grammar != "yaml" {
            return None;
        }
        let at = byte_at(self.text, pos)?;
        let mut node = self.tree.root_node().descendant_for_byte_range(at, at)?;
        // At the end of a key or value the caret still names it.
        if at > 0 && matches!(node.kind(), "block_mapping" | "block_node" | "document" | "stream" | "block_sequence") {
            node = self.tree.root_node().descendant_for_byte_range(at - 1, at - 1)?;
        }
        let mut steps = Vec::new();
        loop {
            let parent = node.parent();
            match node.kind() {
                "block_mapping_pair" | "flow_pair" => {
                    let key = node.child_by_field_name("key")?;
                    steps.push(YamlKeyStep::Key(key_name(&self.text[key.byte_range()])?));
                }
                "block_sequence_item" => steps.push(YamlKeyStep::Index(item_index(node)?)),
                "flow_node" if parent.is_some_and(|p| p.kind() == "flow_sequence") => {
                    steps.push(YamlKeyStep::Index(item_index(node)?))
                }
                "document" => break,
                _ => {}
            }
            node = parent?;
        }
        if steps.is_empty() {
            return None;
        }
        steps.reverse();
        Some(steps)
    }
}

impl ParsedTree<'_> {
    /// The range of each document of a YAML stream, in order (empty ones included).
    pub fn yaml_documents(&self) -> Vec<Range> {
        if self.grammar != "yaml" {
            return Vec::new();
        }
        let lines = LineIndex::new(self.text);
        let root = self.tree.root_node();
        let mut cursor = root.walk();
        root.named_children(&mut cursor)
            .filter(|d| d.kind() == "document")
            .map(|d| lines.range(d.start_byte(), d.end_byte()))
            .collect()
    }
}

/// The YAML Structure view from a server's (or the syntax tree's) symbols, which merge
/// the documents of a stream and name sequence items by their index: with more than one
/// document, the top-level symbols go under one node per document, named by a Kubernetes
/// object's kind and name (`Deployment web`) or else `Document <n>`; a sequence item that
/// is a mapping with a `name` (else `id`) scalar is named by its value.
pub fn shape_yaml_outline(items: Vec<OutlineItem>, documents: &[Range]) -> Vec<OutlineItem> {
    let mut items = name_items(items);
    if documents.len() < 2 {
        return items;
    }
    let mut out = Vec::new();
    for (n, document) in documents.iter().enumerate() {
        let last = n + 1 == documents.len();
        let inside = |i: &OutlineItem| i.range.start >= document.start && (last || i.range.start < document.end);
        let split = items.iter().position(|i| !inside(i)).unwrap_or(items.len());
        let children: Vec<OutlineItem> = items.drain(..split).collect();
        let (Some(first), Some(end)) = (children.first(), children.last().map(|c| c.range.end)) else { continue };
        let name = kubernetes_name(&children).unwrap_or_else(|| format!("Document {}", n + 1));
        out.push(OutlineItem {
            name,
            detail: None,
            kind: SymbolKind::File,
            range: Range::new(first.range.start, end),
            selection_range: first.selection_range,
            children,
            visibility: None,
            implements: None,
            self_type: None,
        });
    }
    // Symbols outside every document range stay at the top level.
    out.extend(items);
    out
}

fn scalar<'a>(items: &'a [OutlineItem], key: &str) -> Option<&'a str> {
    let detail = items.iter().find(|i| i.name == key && i.children.is_empty())?.detail.as_deref()?;
    (!detail.is_empty() && detail != "null").then_some(detail)
}

fn kubernetes_name(items: &[OutlineItem]) -> Option<String> {
    let kind = scalar(items, "kind")?;
    items.iter().find(|i| i.name == "apiVersion")?;
    let name = items.iter().find(|i| i.name == "metadata").and_then(|m| scalar(&m.children, "name"));
    Some(name.map_or_else(|| kind.to_owned(), |name| format!("{kind} {name}")))
}

/// Names the sequence items among `items` by their `name` (else `id`) scalar. A server names a
/// sequence's items by their index, `0` to `n - 1` in order; a mapping's numeric keys
/// (`8080:`) keep their name.
fn name_items(items: Vec<OutlineItem>) -> Vec<OutlineItem> {
    let sequence = items.iter().enumerate().all(|(i, item)| item.name == i.to_string());
    items
        .into_iter()
        .map(|mut item| {
            item.children = name_items(std::mem::take(&mut item.children));
            let named = scalar(&item.children, "name").or_else(|| scalar(&item.children, "id"));
            if let Some(named) = named.filter(|_| sequence) {
                item.name = named.to_owned();
            }
            item
        })
        .collect()
}

/// One step of a key path: a mapping key, or the index of a sequence item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YamlKeyStep {
    Key(String),
    Index(usize),
}

impl YamlKeyStep {
    pub fn key(&self) -> Option<&str> {
        match self {
            Self::Key(key) => Some(key),
            Self::Index(_) => None,
        }
    }
}

/// The position of a sequence item among its parent's items, comments skipped.
fn item_index(node: Node<'_>) -> Option<usize> {
    let parent = node.parent()?;
    let mut cursor = parent.walk();
    parent.named_children(&mut cursor).filter(|n| n.kind() != "comment").position(|n| n == node)
}

/// A plain or quoted scalar key as written, unquoted; none for a complex key.
fn key_name(raw: &str) -> Option<String> {
    if raw.contains('\n') {
        return None;
    }
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return Some(raw[1..raw.len() - 1].replace("''", "'"));
    }
    if raw.starts_with('"') {
        return serde_json::from_str::<String>(raw).ok();
    }
    if raw.starts_with(['{', '[', '*', '&', '!']) {
        return None;
    }
    Some(raw.to_owned())
}

struct Binding {
    definition: (usize, usize),
    aliases: Vec<(usize, usize)>,
}

/// Every anchor binding of `document` with its aliases, and the aliases no
/// anchor before them defines.
fn bindings(document: Node<'_>, text: &str) -> (Vec<Binding>, Vec<(usize, usize)>) {
    let mut anchors: Vec<Binding> = Vec::new();
    let mut unresolved = Vec::new();
    let mut cursor = document.walk();
    let mut seen = 0usize;
    'walk: loop {
        let node = cursor.node();
        let name = match node.kind() {
            "anchor_name" | "alias_name" => Some(node.byte_range()),
            _ => None,
        };
        if let Some(range) = name {
            seen += 1;
            if seen > MAX_NODES {
                break;
            }
            let span = (range.start, range.end);
            if node.kind() == "anchor_name" {
                anchors.push(Binding { definition: span, aliases: Vec::new() });
            } else {
                let name = &text[range];
                match anchors.iter_mut().rev().find(|b| &text[b.definition.0..b.definition.1] == name) {
                    Some(binding) => binding.aliases.push(span),
                    None => unresolved.push(span),
                }
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                continue 'walk;
            }
            if !cursor.goto_parent() || cursor.node() == document {
                break 'walk;
            }
        }
    }
    (anchors, unresolved)
}

#[cfg(test)]
mod tests {
    use crate::Syntax;
    use ide_core::{LanguageId, OutlineItem, Pos, Range, SymbolKind};

    fn anchor(text: &str, line: u32, col: u32) -> Option<super::YamlAnchor> {
        let syntax = Syntax::new();
        syntax
            .with_parsed(&LanguageId::new("yaml"), text, &|| false, |t| t.yaml_anchor_at(Pos::new(line, col)))
            .unwrap()
    }

    fn r(line: u32, start: u32, end: u32) -> Range {
        Range::new(Pos::new(line, start), Pos::new(line, end))
    }

    const MERGE: &str = "defaults: &defaults\n  retries: 3\nprod:\n  <<: *defaults\n  list: [*defaults, 2]\n";

    #[test]
    fn an_anchor_and_its_aliases_from_either_end() {
        let expected = super::YamlAnchor {
            name: "defaults".into(),
            definition: r(0, 11, 19),
            aliases: vec![r(3, 7, 15), r(4, 10, 18)],
        };
        assert_eq!(anchor(MERGE, 0, 13), Some(expected.clone()));
        assert_eq!(anchor(MERGE, 3, 7), Some(expected.clone()));
        assert_eq!(anchor(MERGE, 4, 18), Some(expected));
        assert_eq!(anchor(MERGE, 1, 4), None);
    }

    #[test]
    fn a_redefined_anchor_starts_a_new_binding() {
        let text = "a: &x 1\nb: *x\nc: &x 2\nd: *x\n";
        let first = anchor(text, 1, 4).unwrap();
        assert_eq!((first.definition, first.aliases), (r(0, 4, 5), vec![r(1, 4, 5)]));
        let second = anchor(text, 3, 4).unwrap();
        assert_eq!((second.definition, second.aliases), (r(2, 4, 5), vec![r(3, 4, 5)]));
    }

    #[test]
    fn aliases_stay_in_their_document() {
        let text = "a: &x 1\nb: *x\n---\nc: *x\n";
        assert_eq!(anchor(text, 0, 4).unwrap().aliases, vec![r(1, 4, 5)]);
        assert_eq!(anchor(text, 3, 4), None);
    }

    #[test]
    fn utf16_columns_and_scalar_anchors() {
        let text = "ключ: &ä \"v\"\nx: *ä\n";
        let found = anchor(text, 1, 4).unwrap();
        assert_eq!((found.name.as_str(), found.definition, found.aliases), ("ä", r(0, 7, 8), vec![r(1, 4, 5)]));
    }

    fn key_path(text: &str, line: u32, col: u32) -> Option<String> {
        let syntax = Syntax::new();
        syntax.with_parsed(&LanguageId::new("yaml"), text, &|| false, |t| t.yaml_key_path(Pos::new(line, col))).unwrap()
    }

    const WORKFLOW: &str = "on: push\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      # setup\n      - uses: actions/checkout@v4\n      - name: Test\n        run: cargo test\n";

    #[test]
    fn key_paths_through_mappings_and_sequences() {
        assert_eq!(key_path(WORKFLOW, 6, 8).as_deref(), Some("jobs.build.steps[0].uses"), "on the key");
        assert_eq!(key_path(WORKFLOW, 6, 20).as_deref(), Some("jobs.build.steps[0].uses"), "in the value");
        assert_eq!(key_path(WORKFLOW, 6, 34).as_deref(), Some("jobs.build.steps[0].uses"), "at the value's end");
        assert_eq!(key_path(WORKFLOW, 8, 10).as_deref(), Some("jobs.build.steps[1].run"));
        assert_eq!(key_path(WORKFLOW, 3, 6).as_deref(), Some("jobs.build.runs-on"));
        assert_eq!(key_path(WORKFLOW, 2, 3).as_deref(), Some("jobs.build"));
        assert_eq!(key_path(WORKFLOW, 0, 0).as_deref(), Some("on"));
        assert_eq!(key_path("# only a comment\n", 0, 3), None);
    }

    #[test]
    fn key_paths_in_flow_collections() {
        let text = "matrix: {os: [linux, mac], rust: stable}\n";
        assert_eq!(key_path(text, 0, 22).as_deref(), Some("matrix.os[1]"));
        assert_eq!(key_path(text, 0, 28).as_deref(), Some("matrix.rust"));
    }

    #[test]
    fn key_paths_stay_in_their_document() {
        let text = "kind: Service\n---\nkind: Deployment\nspec:\n  replicas: 2\n";
        assert_eq!(key_path(text, 4, 4).as_deref(), Some("spec.replicas"));
        assert_eq!(key_path(text, 0, 1).as_deref(), Some("kind"));
    }

    #[test]
    fn quoted_keys_and_keys_with_dots() {
        let text = "'it''s':\n  \"a.b\": 1\n  \"plain\": [x]\n";
        assert_eq!(key_path(text, 1, 3).as_deref(), Some("it's[\"a.b\"]"));
        assert_eq!(key_path(text, 2, 12).as_deref(), Some("it's.plain[0]"));
        assert_eq!(key_path("? [a, b]\n: 1\n", 1, 2), None, "a complex key has no path");
    }

    fn item(name: &str, detail: Option<&str>, lines: (u32, u32), children: Vec<OutlineItem>) -> OutlineItem {
        let range = Range::new(Pos::new(lines.0, 0), Pos::new(lines.1, 0));
        OutlineItem {
            name: name.into(),
            detail: detail.map(str::to_owned),
            kind: if children.is_empty() { SymbolKind::Constant } else { SymbolKind::Module },
            range,
            selection_range: range,
            children,
            visibility: None,
            implements: None,
            self_type: None,
        }
    }

    fn names(items: &[OutlineItem]) -> Vec<String> {
        items.iter().map(|i| i.name.clone()).collect()
    }

    #[test]
    fn documents_become_nodes_named_by_their_kubernetes_object() {
        let text = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\n---\nkind: Note\n---\nlist: [a]\n";
        let syntax = Syntax::new();
        let documents = syntax.with_parsed(&LanguageId::new("yaml"), text, &|| false, |t| t.yaml_documents()).unwrap();
        assert_eq!(documents.len(), 3);
        let items = vec![
            item("apiVersion", Some("apps/v1"), (0, 0), vec![]),
            item("kind", Some("Deployment"), (1, 1), vec![]),
            item("metadata", None, (2, 4), vec![item("name", Some("web"), (3, 3), vec![])]),
            item("kind", Some("Note"), (5, 5), vec![]),
            item("list", None, (7, 7), vec![item("0", None, (7, 7), vec![])]),
        ];
        let shaped = super::shape_yaml_outline(items, &documents);
        assert_eq!(names(&shaped), ["Deployment web", "Document 2", "Document 3"]);
        assert_eq!(names(&shaped[0].children), ["apiVersion", "kind", "metadata"]);
        assert_eq!(names(&shaped[1].children), ["kind"], "no apiVersion: not a Kubernetes object");
        assert_eq!(shaped[2].range.start.line, 7);
    }

    #[test]
    fn one_document_keeps_its_top_level_and_items_take_their_name() {
        let step = |n: &str, children| item(n, None, (1, 2), children);
        let items = vec![item(
            "steps",
            None,
            (0, 3),
            vec![
                step("0", vec![item("uses", Some("actions/checkout@v4"), (1, 1), vec![])]),
                step("1", vec![item("name", Some("Build"), (2, 2), vec![]), item("id", Some("b"), (2, 2), vec![])]),
                step("2", vec![item("id", Some("lint"), (3, 3), vec![])]),
                step("3", vec![item("name", Some("null"), (3, 3), vec![])]),
            ],
        )];
        let shaped = super::shape_yaml_outline(items, &[Range::default()]);
        assert_eq!(names(&shaped), ["steps"]);
        assert_eq!(names(&shaped[0].children), ["0", "Build", "lint", "3"]);
    }

    #[test]
    fn numeric_mapping_keys_keep_their_name() {
        let port = |n: &str| item(n, None, (1, 2), vec![item("name", Some("http"), (2, 2), vec![])]);
        let items = vec![item("ports", None, (0, 3), vec![port("8080"), port("9090")])];
        let shaped = super::shape_yaml_outline(items, &[Range::default()]);
        assert_eq!(names(&shaped[0].children), ["8080", "9090"]);
        let items = vec![item("ports", None, (0, 3), vec![port("0")])];
        let shaped = super::shape_yaml_outline(items, &[Range::default()]);
        assert_eq!(names(&shaped[0].children), ["http"], "a sequence of one item");
    }

    #[test]
    fn other_languages_answer_none() {
        let syntax = Syntax::new();
        let found = syntax
            .with_parsed(&LanguageId::new("json"), "{\"a\": 1}", &|| false, |t| t.yaml_anchor_at(Pos::new(0, 1)))
            .unwrap();
        assert_eq!(found, None);
    }
}
