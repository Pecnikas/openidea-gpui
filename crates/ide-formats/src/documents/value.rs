//! A parsed document with the place of every key and value: what JSON, YAML and TOML have in common.

use serde_json::{Map, Number, Value};
use std::ops::Range;

pub type Span = Range<usize>;

#[derive(Clone, Debug)]
pub struct Node {
    pub span: Span,
    pub data: Data,
    /// A YAML list with a tag of its own, like GitLab's `!reference [job, script]`: it stands for something else.
    pub tagged: bool,
}

#[derive(Clone, Debug)]
pub enum Data {
    /// No value where one belongs (`{"a": }`): the parser reports it, a schema has nothing to check.
    Missing,
    Null,
    Bool(bool),
    Number(Number),
    String(String),
    Array(Vec<Node>),
    Object(Vec<Entry>),
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub key: String,
    pub key_span: Span,
    pub value: Node,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Key(String),
    Index(usize),
}

/// What the caret is on.
#[derive(Clone, Debug)]
pub struct Place<'n> {
    /// From the root to the object of a key, or to the value.
    pub path: Vec<Step>,
    pub kind: PlaceKind<'n>,
}

#[derive(Clone, Debug)]
pub enum PlaceKind<'n> {
    Key(&'n Entry),
    Value(&'n Node),
}

impl Node {
    pub fn new(span: Span, data: Data) -> Self {
        Self { span, data, tagged: false }
    }

    pub fn entries(&self) -> &[Entry] {
        match &self.data {
            Data::Object(entries) => entries,
            _ => &[],
        }
    }

    pub fn get(&self, key: &str) -> Option<&Node> {
        self.entries().iter().find(|e| e.key == key).map(|e| &e.value)
    }

    pub fn as_str(&self) -> Option<&str> {
        match &self.data {
            Data::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_scalar(&self) -> bool {
        !matches!(self.data, Data::Array(_) | Data::Object(_) | Data::Missing)
    }

    /// The plain value; missing ones are left out.
    pub fn to_json(&self) -> Value {
        match &self.data {
            Data::Missing | Data::Null => Value::Null,
            Data::Bool(b) => Value::Bool(*b),
            Data::Number(n) => Value::Number(n.clone()),
            Data::String(s) => Value::String(s.clone()),
            Data::Array(items) => {
                Value::Array(items.iter().filter(|n| !matches!(n.data, Data::Missing)).map(Node::to_json).collect())
            }
            Data::Object(entries) => {
                let mut map = Map::new();
                for e in entries.iter().filter(|e| !matches!(e.value.data, Data::Missing)) {
                    map.insert(e.key.clone(), e.value.to_json());
                }
                Value::Object(map)
            }
        }
    }

    pub fn at(&self, path: &[Step]) -> Option<&Node> {
        path.iter().try_fold(self, |node, step| match (step, &node.data) {
            (Step::Key(key), Data::Object(entries)) => entries.iter().rev().find(|e| e.key == *key).map(|e| &e.value),
            (Step::Index(i), Data::Array(items)) => items.get(*i),
            _ => None,
        })
    }

    /// The entry a path leads to, when its last step is a key.
    pub fn entry_at(&self, path: &[Step]) -> Option<&Entry> {
        let (Step::Key(key), parent) = path.split_last()? else { return None };
        self.at(parent)?.entries().iter().rev().find(|e| e.key == *key)
    }

    /// The innermost key or value at `offset`. The end of a scalar counts as inside: that is where one types.
    pub fn locate(&self, offset: usize) -> Option<Place<'_>> {
        let mut path = Vec::new();
        let mut node = self;
        loop {
            let covers = |span: &Span| span.start <= offset && offset <= span.end;
            match &node.data {
                Data::Object(entries) => {
                    if let Some(entry) = entries.iter().find(|e| covers(&e.key_span)) {
                        return Some(Place { path, kind: PlaceKind::Key(entry) });
                    }
                    let Some(entry) = entries.iter().find(|e| covers(&e.value.span)) else { break };
                    path.push(Step::Key(entry.key.clone()));
                    node = &entry.value;
                }
                Data::Array(items) => {
                    let Some(i) = items.iter().position(|n| covers(&n.span)) else { break };
                    path.push(Step::Index(i));
                    node = &items[i];
                }
                _ => break,
            }
        }
        covers_or_root(node, offset, path.is_empty()).then_some(Place { path, kind: PlaceKind::Value(node) })
    }
}

fn covers_or_root(node: &Node, offset: usize, root: bool) -> bool {
    root || node.span.start <= offset && offset <= node.span.end
}
