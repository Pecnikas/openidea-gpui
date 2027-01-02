//! `application.yaml` of Ktor as the tree of a HOCON file, so that the layers read both. Ktor takes the keys one by one
//! (`a.b: 1` is not `a: {b: 1}`) and a value that starts with `$` for a reference: `$PORT`, `$?PORT`, `$PORT:8080`
//! with a default, and each of them in braces.

use super::super::{MAX_DEPTH, Span};
use super::parse::{Array, Field, Hocon, Member, Object, Part, Root, Segment, Substitution, Text, TextKind, Value};
use tree_sitter::{Node, Parser};

/// The first document of a file; what cannot be read is left out.
pub(super) fn parse(text: &str) -> Hocon {
    let mut parser = Parser::new();
    let ready = parser.set_language(&tree_sitter_yaml::LANGUAGE.into()).is_ok();
    let Some(tree) = ready.then(|| parser.parse(text, None)).flatten() else { return Hocon::default() };
    let reader = Reader { text };
    let document = named(tree.root_node()).into_iter().find(|n| n.kind() == "document");
    let root = document.and_then(|d| reader.value(d, 0)).and_then(|value| {
        value.parts.into_iter().find_map(|part| match part {
            Part::Object(object) => Some(Root::Object(object)),
            Part::Array(array) => Some(Root::Array(array)),
            _ => None,
        })
    });
    Hocon { root: root.unwrap_or_default(), problems: Vec::new() }
}

fn named<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor).filter(|n| n.kind() != "comment").collect()
}

fn span(node: Node) -> Span {
    Span::new(node.start_byte(), node.end_byte())
}

struct Reader<'a> {
    text: &'a str,
}

impl Reader<'_> {
    /// The value in a node or in the nodes that only wrap it; none for an alias and an empty one.
    fn value(&self, node: Node, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        let part = match node.kind() {
            "document" | "block_node" | "flow_node" | "plain_scalar" => {
                // Tags and anchors stand before the value.
                return named(node).into_iter().filter_map(|n| self.value(n, depth + 1)).next_back();
            }
            "block_mapping" | "flow_mapping" => {
                let members = named(node).into_iter().filter_map(|n| self.field(n, depth + 1)).map(Member::Field);
                Part::Object(Object { span: span(node), members: members.collect() })
            }
            "block_sequence" | "flow_sequence" => {
                let items = named(node).into_iter().filter_map(|n| match n.kind() {
                    "block_sequence_item" => self.value(*named(n).last()?, depth + 1),
                    _ => self.value(n, depth + 1),
                });
                Part::Array(Array { span: span(node), items: items.collect() })
            }
            "integer_scalar" | "float_scalar" => self.plain(node, TextKind::Number),
            "boolean_scalar" => self.plain(node, TextKind::Bool),
            "null_scalar" => self.plain(node, TextKind::Null),
            "string_scalar" => self.scalar(node, span(node).of(self.text)),
            "double_quote_scalar" | "single_quote_scalar" => self.scalar(node, &unquoted(span(node).of(self.text))),
            "block_scalar" => self.plain(node, TextKind::String),
            _ => return None,
        };
        Some(Value { span: span(node), parts: vec![part] })
    }

    fn field(&self, node: Node, depth: usize) -> Option<Field> {
        if !matches!(node.kind(), "block_mapping_pair" | "flow_pair") {
            return None;
        }
        let key = node.child_by_field_name("key")?;
        let key_span = span(key);
        let name = unquoted(key_span.of(self.text)).into_owned();
        let value = node.child_by_field_name("value").and_then(|v| self.value(v, depth + 1));
        let key = vec![Segment { name, span: key_span }];
        Some(Field { key, key_span, append: false, value, span: span(node) })
    }

    fn plain(&self, node: Node, kind: TextKind) -> Part {
        let span = span(node);
        Part::Text(Text { span, kind, value: span.of(self.text).to_owned() })
    }

    fn scalar(&self, node: Node, value: &str) -> Part {
        let span = span(node);
        let text = |value: &str, kind| Part::Text(Text { span, kind, value: value.to_owned() });
        let Some(named) = value.strip_prefix('$') else { return text(value, TextKind::String) };
        let named = named.strip_prefix('{').and_then(|n| n.strip_suffix('}')).unwrap_or(named);
        if let Some((_, default)) = named.split_once(':') {
            let number = !default.is_empty() && default.bytes().all(|b| b.is_ascii_digit());
            return text(default, if number { TextKind::Number } else { TextKind::String });
        }
        let (optional, name) = named.strip_prefix('?').map_or((false, named), |name| (true, name));
        let Some(at) = span.of(self.text).find(name).filter(|_| !name.is_empty()) else {
            return text(value, TextKind::String);
        };
        let start = span.start + at;
        let path_span = Span::new(start, start + name.len());
        let mut from = start;
        let segments = name.split('.').map(|part| {
            let own = Span::new(from, from + part.len());
            from = own.end + 1;
            Segment { name: part.to_owned(), span: own }
        });
        Part::Substitution(Substitution { span, path: segments.collect(), path_span, optional, list: false })
    }
}

/// A scalar without its quotes, the escapes that a name or an address has resolved.
fn unquoted(text: &str) -> std::borrow::Cow<'_, str> {
    if let Some(inner) = text.strip_prefix('\'').and_then(|t| t.strip_suffix('\'')) {
        return inner.replace("''", "'").into();
    }
    match text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        Some(inner) => inner.replace("\\\"", "\"").replace("\\\\", "\\").into(),
        None => text.into(),
    }
}
