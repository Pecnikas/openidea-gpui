//! YAML anchors (`&name`) and the aliases (`*name`) that refer to them. An alias
//! refers to the closest anchor of that name before it in the same document; a
//! later anchor of the same name starts a new binding.
use super::ParsedTree;
use super::lines::{LineIndex, byte_at};
use ide_core::{Pos, Range};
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
    use ide_core::{LanguageId, Pos, Range};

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

    #[test]
    fn other_languages_answer_none() {
        let syntax = Syntax::new();
        let found = syntax
            .with_parsed(&LanguageId::new("json"), "{\"a\": 1}", &|| false, |t| t.yaml_anchor_at(Pos::new(0, 1)))
            .unwrap();
        assert_eq!(found, None);
    }
}
