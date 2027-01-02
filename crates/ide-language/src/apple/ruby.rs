//! Calls of a Ruby DSL (`lane :beta do … end`, `pod 'A', '~> 1'`), from the syntax tree.

use tree_sitter::{Node, Parser, Tree};

pub(super) fn parse(text: &str) -> Option<Tree> {
    if text.len() > super::MAX_BYTES {
        return None;
    }
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_ruby::LANGUAGE.into()).ok()?;
    parser.parse(text, None)
}

pub(super) fn text_of<'t>(node: Node, text: &'t str) -> &'t str {
    text.get(node.byte_range()).unwrap_or_default()
}

pub(super) fn children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| n.kind() != "comment").collect()
}

/// A call without a receiver, or an identifier standing alone, which may be one.
#[derive(Clone, Copy)]
pub(super) struct Call<'t> {
    pub node: Node<'t>,
    pub name: &'t str,
    /// The identifier itself.
    pub method: Node<'t>,
}

impl<'t> Call<'t> {
    pub fn of(node: Node<'t>, text: &'t str) -> Option<Self> {
        match node.kind() {
            "call" if node.child_by_field_name("receiver").is_none() => {
                let method = node.child_by_field_name("method")?;
                Some(Self { node, name: text_of(method, text), method })
            }
            "identifier" => Some(Self { node, name: text_of(node, text), method: node }),
            _ => None,
        }
    }

    pub fn arguments(&self) -> Vec<Node<'t>> {
        if self.node.kind() != "call" {
            return Vec::new();
        }
        self.node.child_by_field_name("arguments").map(children).unwrap_or_default()
    }

    /// The `do … end` or `{ … }` of the call.
    pub fn block(&self) -> Option<Node<'t>> {
        if self.node.kind() != "call" {
            return None;
        }
        self.node.child_by_field_name("block")
    }
}

/// The statements of a file or a block.
pub(super) fn statements<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    match node.kind() {
        "do_block" | "block" => node.child_by_field_name("body").map(children).unwrap_or_default(),
        _ => children(node),
    }
}

/// The text of a string without interpolation, or the name of a symbol; adjacent strings are not joined.
pub(super) fn literal(node: Node, text: &str) -> Option<String> {
    match node.kind() {
        "simple_symbol" => Some(text_of(node, text).trim_start_matches(':').to_owned()),
        "hash_key_symbol" => Some(text_of(node, text).to_owned()),
        "string" | "delimited_symbol" => {
            let mut out = String::new();
            for part in children(node) {
                match part.kind() {
                    "string_content" => out.push_str(text_of(part, text)),
                    "escape_sequence" => match text_of(part, text) {
                        "\\n" => out.push('\n'),
                        "\\t" => out.push('\t'),
                        other => out.push_str(other.trim_start_matches('\\')),
                    },
                    _ => return None,
                }
            }
            Some(out)
        }
        _ => None,
    }
}

/// The pairs among `arguments` (`:git => 'x'`, `git: 'x'`), also inside braces.
pub(super) fn options<'t>(arguments: &[Node<'t>], text: &str) -> Vec<(String, Node<'t>)> {
    let mut out = Vec::new();
    for node in arguments {
        match node.kind() {
            "pair" => {
                let (key, value) = (node.child_by_field_name("key"), node.child_by_field_name("value"));
                if let (Some(key), Some(value)) = (key, value)
                    && let Some(key) = literal(key, text)
                {
                    out.push((key, value));
                }
            }
            "hash" => out.extend(options(&children(*node), text)),
            _ => {}
        }
    }
    out
}

/// Runs `visit` over `node` and everything below it, without recursion: a file can be nested deeply.
pub(super) fn walk<'t>(node: Node<'t>, mut visit: impl FnMut(Node<'t>)) {
    let mut open = vec![node];
    while let Some(node) = open.pop() {
        visit(node);
        let mut cursor = node.walk();
        let below: Vec<_> = node.named_children(&mut cursor).collect();
        open.extend(below.into_iter().rev());
    }
}
