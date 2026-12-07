//! Names a YAML dialect declares and refers to, from the syntax tree: GitHub Actions jobs
//! and their `needs`, and the local files a workflow points at (`uses: ./…`).
use super::ParsedTree;
use super::lines::LineIndex;
use ide_core::Range;
use tree_sitter::Node;

/// The YAML dialects whose names are indexed; the caller tells them apart by path and content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YamlDialect {
    /// `.github/workflows/*.yml`
    GithubWorkflow,
}

/// What a name names; a reference resolves to the declarations of its kind only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum YamlNameKind {
    Job,
}

/// One occurrence of a name: its value without quotes and the range of that value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YamlName {
    pub kind: YamlNameKind,
    pub name: String,
    pub range: Range,
}

/// The names of one file, in document order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct YamlNames {
    pub declarations: Vec<YamlName>,
    pub references: Vec<YamlName>,
    /// Local paths as written (`./.github/actions/publish`), for the caller to resolve.
    pub paths: Vec<(String, Range)>,
}

impl YamlNames {
    /// The declaration or reference holding `pos` (its end included).
    pub fn at(&self, pos: ide_core::Pos) -> Option<&YamlName> {
        let holds = |n: &&YamlName| n.range.start <= pos && pos <= n.range.end;
        self.declarations.iter().find(holds).or_else(|| self.references.iter().find(holds))
    }

    /// The local path holding `pos`.
    pub fn path_at(&self, pos: ide_core::Pos) -> Option<&str> {
        self.paths.iter().find(|(_, r)| r.start <= pos && pos <= r.end).map(|(p, _)| p.as_str())
    }

    pub fn declarations_of<'a>(&'a self, name: &'a YamlName) -> impl Iterator<Item = &'a YamlName> + 'a {
        self.declarations.iter().filter(move |d| d.kind == name.kind && d.name == name.name)
    }

    pub fn references_of<'a>(&'a self, name: &'a YamlName) -> impl Iterator<Item = &'a YamlName> + 'a {
        self.references.iter().filter(move |d| d.kind == name.kind && d.name == name.name)
    }
}

impl ParsedTree<'_> {
    pub fn yaml_names(&self, dialect: YamlDialect) -> YamlNames {
        let mut names = YamlNames::default();
        if self.grammar != "yaml" {
            return names;
        }
        let index = Index { text: self.text, lines: LineIndex::new(self.text) };
        let root = self.tree.root_node();
        let mut cursor = root.walk();
        for document in root.named_children(&mut cursor).filter(|d| d.kind() == "document") {
            let Some(top) = index.document_mapping(document) else { continue };
            match dialect {
                YamlDialect::GithubWorkflow => index.workflow(top, &mut names),
            }
        }
        names
    }
}

struct Index<'a> {
    text: &'a str,
    lines: LineIndex<'a>,
}

impl<'a> Index<'a> {
    fn range(&self, node: Node<'_>) -> Range {
        self.lines.range(node.start_byte(), node.end_byte())
    }

    fn document_mapping<'t>(&self, document: Node<'t>) -> Option<Node<'t>> {
        let mut cursor = document.walk();
        let body = document.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_node" | "flow_node"))?;
        self.mapping(body)
    }

    /// The mapping a `block_node` / `flow_node` holds (past anchors and tags).
    fn mapping<'t>(&self, node: Node<'t>) -> Option<Node<'t>> {
        if matches!(node.kind(), "block_mapping" | "flow_mapping") {
            return Some(node);
        }
        let mut cursor = node.walk();
        node.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_mapping" | "flow_mapping"))
    }

    /// The key, its range and the value of each pair of `mapping` with a plain or quoted key.
    fn pairs<'t>(&self, mapping: Node<'t>) -> Vec<(String, Range, Option<Node<'t>>)> {
        let mut cursor = mapping.walk();
        mapping
            .named_children(&mut cursor)
            .filter(|p| matches!(p.kind(), "block_mapping_pair" | "flow_pair"))
            .filter_map(|p| {
                let key = p.child_by_field_name("key")?;
                let (name, range) = self.scalar(key)?;
                Some((name, range, p.child_by_field_name("value")))
            })
            .collect()
    }

    fn value_of<'t>(&self, mapping: Node<'t>, key: &str) -> Option<Node<'t>> {
        self.pairs(mapping).into_iter().find(|(k, _, _)| k == key).and_then(|(_, _, v)| v)
    }

    /// A scalar's value without quotes, and the range of that value (inside the quotes).
    fn scalar(&self, node: Node<'_>) -> Option<(String, Range)> {
        let node = if node.kind() == "flow_node" {
            let mut cursor = node.walk();
            let scalars = ["plain_scalar", "double_quote_scalar", "single_quote_scalar"];
            node.named_children(&mut cursor).find(|n| scalars.contains(&n.kind()))?
        } else {
            node
        };
        let raw = &self.text[node.byte_range()];
        if raw.contains('\n') {
            return None;
        }
        let inner = |value: String| (value, self.lines.range(node.start_byte() + 1, node.end_byte() - 1));
        match node.kind() {
            "plain_scalar" => Some((raw.to_owned(), self.range(node))),
            "double_quote_scalar" if raw.len() >= 2 => serde_json::from_str::<String>(raw).ok().map(inner),
            "single_quote_scalar" if raw.len() >= 2 => Some(inner(raw[1..raw.len() - 1].replace("''", "'"))),
            _ => None,
        }
    }

    /// The items of a sequence value (block or flow), or the value itself when it is not one.
    fn items<'t>(&self, value: Node<'t>) -> Vec<Node<'t>> {
        let mut cursor = value.walk();
        let sequence =
            value.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_sequence" | "flow_sequence"));
        let Some(sequence) = sequence else { return vec![value] };
        let mut cursor = sequence.walk();
        sequence
            .named_children(&mut cursor)
            .filter(|n| n.kind() != "comment")
            .filter_map(|item| {
                if item.kind() != "block_sequence_item" {
                    return Some(item);
                }
                let mut cursor = item.walk();
                item.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_node" | "flow_node"))
            })
            .collect()
    }

    /// Each scalar of a value that is a scalar or a sequence of scalars.
    fn scalars(&self, value: Node<'_>) -> Vec<(String, Range)> {
        self.items(value).into_iter().filter_map(|n| self.scalar(n)).collect()
    }

    fn workflow(&self, top: Node<'_>, names: &mut YamlNames) {
        let Some(jobs) = self.value_of(top, "jobs").and_then(|v| self.mapping(v)) else { return };
        for (id, range, job) in self.pairs(jobs) {
            names.declarations.push(YamlName { kind: YamlNameKind::Job, name: id, range });
            let Some(job) = job.and_then(|j| self.mapping(j)) else { continue };
            if let Some(needs) = self.value_of(job, "needs") {
                for (name, range) in self.scalars(needs) {
                    names.references.push(YamlName { kind: YamlNameKind::Job, name, range });
                }
            }
            // A reusable workflow called by the job, and the actions of its steps.
            let steps = self.value_of(job, "steps").map(|s| self.items(s)).unwrap_or_default();
            let uses = std::iter::once(Some(job)).chain(steps.into_iter().map(|s| self.mapping(s)));
            for (path, range) in uses.flatten().filter_map(|m| self.value_of(m, "uses")).filter_map(|u| self.scalar(u))
            {
                if path.starts_with("./") {
                    names.paths.push((path, range));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{YamlDialect, YamlNames};
    use crate::Syntax;
    use ide_core::{LanguageId, Pos, Range};

    fn names(text: &str, dialect: YamlDialect) -> YamlNames {
        Syntax::new().with_parsed(&LanguageId::new("yaml"), text, &|| false, |t| t.yaml_names(dialect)).unwrap()
    }

    fn r(line: u32, start: u32, end: u32) -> Range {
        Range::new(Pos::new(line, start), Pos::new(line, end))
    }

    const WORKFLOW: &str = "on: push\njobs:\n  build:\n    runs-on: x\n    steps:\n      - uses: ./.github/actions/publish\n      - uses: actions/checkout@v4\n  \"test\":\n    needs: build\n  release:\n    needs: [build, 'test']\n    uses: ./.github/workflows/reusable.yml\n  deploy:\n    needs:\n      - release\n      # last\n      - \"test\"\n";

    #[test]
    fn workflow_jobs_and_their_needs() {
        let found = names(WORKFLOW, YamlDialect::GithubWorkflow);
        let declared: Vec<_> = found.declarations.iter().map(|d| (d.name.as_str(), d.range)).collect();
        assert_eq!(
            declared,
            [("build", r(2, 2, 7)), ("test", r(7, 3, 7)), ("release", r(9, 2, 9)), ("deploy", r(12, 2, 8))]
        );
        let referenced: Vec<_> = found.references.iter().map(|d| (d.name.as_str(), d.range)).collect();
        assert_eq!(
            referenced,
            [
                ("build", r(8, 11, 16)),
                ("build", r(10, 12, 17)),
                ("test", r(10, 20, 24)),
                ("release", r(14, 8, 15)),
                ("test", r(16, 9, 13)),
            ]
        );
        let at = found.at(Pos::new(10, 21)).unwrap();
        assert_eq!(found.declarations_of(at).map(|d| d.range).collect::<Vec<_>>(), [r(7, 3, 7)]);
        assert_eq!(found.references_of(at).count(), 2);
    }

    #[test]
    fn workflow_local_actions_and_reusable_workflows() {
        let found = names(WORKFLOW, YamlDialect::GithubWorkflow);
        let paths: Vec<_> = found.paths.iter().map(|(p, r)| (p.as_str(), *r)).collect();
        assert_eq!(
            paths,
            [("./.github/actions/publish", r(5, 14, 39)), ("./.github/workflows/reusable.yml", r(11, 10, 42))]
        );
        assert_eq!(found.path_at(Pos::new(5, 20)), Some("./.github/actions/publish"));
        assert_eq!(found.path_at(Pos::new(6, 20)), None);
    }
}
