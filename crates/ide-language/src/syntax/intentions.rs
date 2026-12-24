//! Rewrites at the caret that no language server offers, by language, and what their files share.

use super::python_intentions::PythonIntention;
use crate::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// One rewrite: its title, edits and selection, as [`PythonIntention`].
pub type Intention = PythonIntention;

pub type Edit = (Range<usize>, String);

/// The settings that decide what is offered and how it is written.
#[derive(Clone, Debug, Default)]
pub struct IntentionStyle {
    /// The text of one indent level.
    pub unit: String,
    /// The project's PHP version (`8.1`), when it is set.
    pub php_level: Option<String>,
}

impl Syntax {
    /// The rewrites at `caret` (an empty selection) of `text`, for the languages with a file of their own here.
    pub fn intentions(&self, lang: &LanguageId, text: &str, caret: usize, style: &IntentionStyle) -> Vec<Intention> {
        self.analyze(lang, text, |g, tree, text| match g.spec.name {
            "php" => Some(super::php_rewrites::rewrites(tree, text, caret, style)),
            "go" => Some(super::go_tags::rewrites(tree, text, caret)),
            "ruby" => Some(super::ruby_conditions::rewrite_at(tree, text, caret).into_iter().collect()),
            _ => None,
        })
        .unwrap_or_default()
    }
}

/// The innermost node of the character after (`forward`) or before `at`.
pub(super) fn innermost(tree: &Tree, at: usize, forward: bool) -> Option<Node<'_>> {
    let end = tree.root_node().end_byte();
    let (from, to) = if forward { (at, (at + 1).min(end)) } else { (at.checked_sub(1)?, at) };
    tree.root_node().descendant_for_byte_range(from, to)
}

/// The innermost nodes on both sides of the caret.
pub(super) fn sides(tree: &Tree, at: usize) -> Vec<Node<'_>> {
    [innermost(tree, at, true), innermost(tree, at, false)].into_iter().flatten().collect()
}

pub(super) fn ancestors(node: Node) -> impl Iterator<Item = Node> {
    std::iter::successors(Some(node), |n| n.parent())
}

pub(super) fn all_children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    node.children(&mut cursor).collect()
}

/// The children of `node` without its comments.
pub(super) fn children(node: Node) -> Vec<Node> {
    let mut children = all_children(node);
    children.retain(|n| !matches!(n.kind(), "comment" | "line_continuation"));
    children
}

/// The operands and entries of `node`, without its brackets, keywords and comments.
pub(super) fn operands(node: Node) -> Vec<Node> {
    children(node).into_iter().filter(Node::is_named).collect()
}

pub(super) fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|n| n.kind() == kind)
}

pub(super) fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub(super) fn ends_in_word(text: &str) -> bool {
    text.chars().next_back().is_some_and(is_word)
}

pub(super) fn starts_with_word(text: &str) -> bool {
    text.chars().next().is_some_and(is_word)
}

pub(super) fn is_blank(text: &str) -> bool {
    text.chars().all(|c| c == ' ' || c == '\t')
}

/// Where the caret is after `edits` (in order, not overlapping): moved with its text, at the start of what replaced it.
pub(super) fn moved(at: usize, edits: &[Edit]) -> Range<usize> {
    let mut to = at as isize;
    for (range, insert) in edits {
        if range.end <= at {
            to += insert.len() as isize - range.len() as isize;
        } else if range.start < at {
            to -= (at - range.start) as isize;
        }
    }
    to as usize..to as usize
}

pub(super) fn rewrite(title: impl Into<String>, mut edits: Vec<Edit>, at: usize) -> Intention {
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let select = moved(at, &edits);
    Intention { title: title.into(), edits, select, also: None }
}
