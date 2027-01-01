//! `{@inheritDoc}` in a PHPDoc comment: what it documents, for Go to Declaration. PHP's language servers answer nothing
//! there.

use crate::LanguageId;
use crate::syntax::Syntax;
use crate::syntax::rewrites::{ancestors, child_of_kind, is_word};
use std::ops::Range;
use tree_sitter::Node;

#[derive(Clone, Debug, PartialEq)]
pub struct InheritDoc {
    /// The `@inheritDoc`.
    pub tag: Range<usize>,
    /// The name of the documented type, or of the type the documented method is in, and that method. `None` for a
    /// property or a constant, which inherit no method's comment.
    pub member: Option<(usize, Option<String>)>,
}

fn tag_at(comment: Node, text: &str, at: usize) -> Option<Range<usize>> {
    const TAG: &str = "@inheritdoc";
    let source = text[comment.byte_range()].to_ascii_lowercase();
    let found = source.match_indices(TAG).map(|(i, _)| comment.start_byte() + i..comment.start_byte() + i + TAG.len());
    found.filter(|r| !text[r.end..].starts_with(is_word)).find(|r| r.start <= at && at <= r.end)
}

fn documented(comment: Node, text: &str) -> Option<(usize, Option<String>)> {
    let next = std::iter::successors(comment.next_named_sibling(), Node::next_named_sibling);
    let declaration = next.into_iter().find(|n| n.kind() != "comment")?;
    let name = declaration.child_by_field_name("name");
    match declaration.kind() {
        "class_declaration" | "interface_declaration" | "enum_declaration" => Some((name?.start_byte(), None)),
        "method_declaration" => {
            let list = declaration.parent()?;
            let owner = ancestors(list).skip(1).find(|n| n.is_named())?;
            // An anonymous class is known by its keyword.
            let at = owner.child_by_field_name("name").or_else(|| child_of_kind(owner, "class"))?;
            Some((at.start_byte(), Some(text[name?.byte_range()].to_owned())))
        }
        _ => None,
    }
}

impl Syntax {
    pub fn php_inherit_doc(&self, text: &str, at: usize) -> Option<InheritDoc> {
        let line = text[..at].rfind('\n').map_or(0, |i| i + 1)..text[at..].find('\n').map_or(text.len(), |i| at + i);
        if !text[line].to_ascii_lowercase().contains("@inheritdoc") {
            return None;
        }
        self.analyze(&LanguageId::new("php"), text, |_, tree, text| {
            let root = tree.root_node();
            let comment = [(at, at + 1), (at.saturating_sub(1), at)]
                .into_iter()
                .filter_map(|(from, to)| root.descendant_for_byte_range(from, to.min(text.len())))
                .find(|n| n.kind() == "comment" && text[n.byte_range()].starts_with("/**"))?;
            Some(InheritDoc { tag: tag_at(comment, text, at)?, member: documented(comment, text) })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "<?php
/** {@inheritdoc} */
class Child extends Base
{
    /** {@inheritdoc} */
    protected $name;

    /**
     * {@inheritDoc}
     */
    #[Override]
    public function bar(string $x): string
    {
        // @inheritDoc
        return \"@inheritDoc\";
    }

    /** {@inheritDocs} */
    function baz() {}
}
";

    #[test]
    fn the_tag_of_a_phpdoc_comment_names_what_it_documents() {
        let tags: Vec<usize> = TEXT.match_indices("@inherit").map(|(i, _)| i).collect();
        let found: Vec<_> = tags.iter().map(|at| Syntax::new().php_inherit_doc(TEXT, at + 3)).collect();
        let child = TEXT.find("Child").unwrap();
        let tag = |i: usize| tags[i]..tags[i] + "@inheritDoc".len();
        assert_eq!(found[0], Some(InheritDoc { tag: tag(0), member: Some((child, None)) }));
        assert_eq!(found[1], Some(InheritDoc { tag: tag(1), member: None }), "a property");
        assert_eq!(found[2], Some(InheritDoc { tag: tag(2), member: Some((child, Some("bar".into()))) }));
        assert_eq!(found[3..], [None, None, None], "a line comment, a string and another tag");
        assert_eq!(Syntax::new().php_inherit_doc(TEXT, tag(2).end + 1), None);
        assert_eq!(Syntax::new().php_inherit_doc(TEXT, tag(2).start - 1), None);
    }
}
