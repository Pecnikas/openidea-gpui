//! The two ways to write a Ruby block, `{ … }` and `do … end`, converted into each other (as
//! RubyMine's intention action does).

#[cfg(test)]
mod tests;

use crate::syntax::rewrites::{Intention, all_children, ancestors, rewrite};
use tree_sitter::{Node, Tree};

/// The block whose delimiter or parameters are at `at`, written the other way.
///
/// `do` belongs to the leftmost call without parentheses, `{` to the nearest one: `puts a.map { }`
/// and `puts a.map do end` give the block to different methods. So the rewrite is offered only
/// where no other call can take the block and it is still in the same place in the parsed result.
pub(crate) fn rewrite_at(tree: &Tree, text: &str, at: usize) -> Option<Intention> {
    let (block, open, close) = block_at(tree, text, at)?;
    if block.has_error() || !takes_braces(block) || do_goes_further(block) {
        return None;
    }
    let to_do = block.kind() == "block";
    let (from, to) = if to_do { ("{ }", "do end") } else { ("do end", "{ }") };
    let (mut opening, mut closing) = if to_do { ("do".to_owned(), "end".to_owned()) } else { ("{".into(), "}".into()) };
    // The end of the new block, without a space added behind it.
    let mut gap = 0;
    let mut end = block.end_byte() + opening.len() + closing.len() - open.byte_range().len() - close.byte_range().len();
    if to_do {
        let spaced = |c: char| c.is_whitespace() || c == ';';
        if !text[..open.start_byte()].ends_with(char::is_whitespace) {
            opening.insert(0, ' ');
            end += 1;
        }
        if !text[open.end_byte()..].starts_with(spaced) {
            opening.push(' ');
            end += 1;
        }
        if open.end_byte() < close.start_byte() && !text[..close.start_byte()].ends_with(spaced) {
            closing.insert(0, ' ');
            end += 1;
        }
        // `endif`, `end?`, `end:` would be one word; `end::A` is not.
        let rest = &text[close.end_byte()..];
        if rest.starts_with(|c: char| c.is_alphanumeric() || !c.is_ascii() || matches!(c, '_' | '?' | '!' | ':'))
            && !rest.starts_with("::")
        {
            closing.push(' ');
            gap = 1;
        }
    }

    let result = [
        &text[..open.start_byte()],
        &opening,
        &text[open.end_byte()..close.start_byte()],
        &closing,
        &text[close.end_byte()..],
    ]
    .concat();
    let start = open.start_byte() + usize::from(opening.starts_with(' '));
    let parsed = crate::syntax::parse(&tree.language(), &result, None)?;
    let root = parsed.root_node();
    let new = root.descendant_for_byte_range(start, start + 1)?.parent().filter(|n| n.byte_range() == (start..end))?;
    let same = root.has_error() == tree.root_node().has_error()
        && takes_braces(new)
        && surroundings(new, gap).eq(surroundings(block, 0));
    let edits = vec![(open.byte_range(), opening), (close.byte_range(), closing)];
    same.then(|| rewrite(format!("Replace '{from}' with '{to}'"), edits, at))
}

/// The innermost block with `at` on its `{ |x|` or `do |x|`, or on what closes it;
/// with both delimiters.
fn block_at<'t>(tree: &'t Tree, text: &str, at: usize) -> Option<(Node<'t>, Node<'t>, Node<'t>)> {
    let root = tree.root_node();
    // The caret may be right behind a delimiter.
    [(at, at + 1), (at.saturating_sub(1), at)].into_iter().find_map(|(a, b)| {
        let node = root.descendant_for_byte_range(a, b.min(text.len()))?;
        ancestors(node).filter(|n| matches!(n.kind(), "block" | "do_block")).find_map(|n| {
            let children = all_children(n);
            let (open, close) = (*children.first()?, *children.last()?);
            let head = n.child_by_field_name("parameters").unwrap_or(open).end_byte();
            let on = (open.start_byte()..=head).contains(&at) || (close.start_byte()..=close.end_byte()).contains(&at);
            on.then_some((n, open, close))
        })
    })
}

/// Whether the block could be one in braces: those hold no `rescue` or `ensure`, and never belong
/// to a call without parentheses around its arguments (`it "works" do`).
fn takes_braces(block: Node) -> bool {
    let arguments = block.parent().and_then(|call| call.child_by_field_name("arguments"));
    let body = block.child_by_field_name("body");
    arguments.and_then(|a| a.child(0)).is_none_or(|first| first.kind() == "(")
        && body.is_none_or(|body| {
            !all_children(body).iter().any(|c| c.is_named() && matches!(c.kind(), "rescue" | "ensure" | "else"))
        })
}

/// Whether Ruby would give a `do` here to a call or loop further out, whatever is in between:
/// the arguments of a call without parentheses (`a x ? b { } : c`) and the head of a loop. The
/// grammar doesn't always see that. A lambda keeps its `do` in arguments.
fn do_goes_further(block: Node) -> bool {
    let Some(mut inner) = block.parent() else { return false };
    let is_lambda = inner.kind() == "lambda";
    while let Some(outer) = inner.parent() {
        let first = inner.child(0).map_or("", |n| n.kind());
        let jump = matches!(outer.kind(), "return" | "break" | "next");
        match inner.kind() {
            "do_block" | "method" | "singleton_method" | "class" | "singleton_class" | "module" => return false,
            _ if matches!(first, "(" | "[" | "{" | "#{") => return false,
            "argument_list" if !jump && !is_lambda => return true,
            _ => {}
        }
        if matches!(outer.kind(), "while" | "until" | "for") && outer.child_by_field_name("body") != Some(inner) {
            return true;
        }
        inner = outer;
    }
    false
}

/// The nodes around a block, each with its start and the distance of its end from the block's,
/// `gap` bytes behind the block not counted.
fn surroundings<'t>(block: Node<'t>, gap: usize) -> impl Iterator<Item = (&'static str, usize, usize)> + 't {
    let end = block.end_byte();
    std::iter::successors(block.parent(), Node::parent)
        .map(move |n| (n.kind(), n.start_byte(), (n.end_byte() - end).saturating_sub(gap)))
}
