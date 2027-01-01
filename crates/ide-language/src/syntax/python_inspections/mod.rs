//! PyCharm's Python inspections that only read the syntax tree, as the web version's `features/analysis/python*.ts`:
//! the problems of a text, each with the change that fixes it, and the `# noinspection` comments that silence them.
//! Offsets are byte offsets into the text.

mod decorators;
mod defaults;
mod division;
mod docstrings;
mod exceptions;
mod expressions;
mod keys;
mod literals;
mod names;
mod parentheses;
mod properties;
mod routes;

#[cfg(test)]
mod tests;

use super::lines::LineIndex;
use super::rewrites::{Edit, ancestors};
use super::{python_facts, python_intentions::indent_at, python_intentions::line_start};
use crate::{LanguageId, Syntax};
use std::cell::OnceCell;
use std::collections::HashSet;
use std::ops::Range;
use tree_sitter::{Node, Tree};

/// Larger files are not checked after each edit.
const MAX_BYTES: usize = 400_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PythonFix {
    pub title: String,
    /// Byte ranges of the text as given, in order and not overlapping.
    pub edits: Vec<Edit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PythonProblem {
    /// The inspection it is of: the producer of a [`PythonInspection`].
    pub producer: &'static str,
    pub bytes: Range<usize>,
    pub range: crate::Range,
    pub message: String,
    pub fix: Option<PythonFix>,
    /// Fixes this problem together with the others of the same place.
    pub all: Option<PythonFix>,
    /// Renaming the element fixes it.
    pub rename: bool,
}

/// One inspection: what the settings know it by, and the id PyCharm's `# noinspection` comments use.
pub struct PythonInspection {
    pub producer: &'static str,
    pub suppress: &'static str,
    find: fn(&Source, &mut Vec<Found>),
}

const fn inspection(
    producer: &'static str,
    suppress: &'static str,
    find: fn(&Source, &mut Vec<Found>),
) -> PythonInspection {
    PythonInspection { producer, suppress, find }
}

pub const PYTHON_INSPECTIONS: &[PythonInspection] = &[
    inspection("python-simplify-boolean-check", "PySimplifyBooleanCheck", expressions::boolean_checks),
    inspection("python-assignment-to-loop-or-with-parameter", "PyAssignmentToLoopOrWithParameter", names::loop_targets),
    inspection("python-single-quoted-docstring", "PySingleQuotedDocstring", docstrings::quotes),
    inspection("python-shadowing-names", "PyShadowingNames", names::shadowing),
    inspection("python-unnecessary-backslash", "PyUnnecessaryBackslash", literals::backslashes),
    inspection("python-method-first-arg-assignment", "PyMethodFirstArgAssignment", names::first_arguments),
    inspection("python-chained-comparisons", "PyChainedComparisons", expressions::chained_comparisons),
    inspection("python-redundant-parentheses", "PyRedundantParentheses", parentheses::redundant),
    inspection("python-comparison-with-none", "PyComparisonWithNone", expressions::none_comparisons),
    inspection("python-list-creation", "PyListCreation", literals::lists),
    inspection("python-incorrect-docstring", "PyIncorrectDocstring", docstrings::parameters),
    inspection("python-nested-decorators", "PyNestedDecorators", decorators::nested),
    inspection("python-dict-creation", "PyDictCreation", literals::dictionaries),
    inspection("python-shadowing-builtins", "PyShadowingBuiltins", names::shadowing_builtins),
    inspection("python-augment-assignment", "PyAugmentAssignment", expressions::augmented_assignments),
    inspection("python-decorator-outside-class", "PyDecorator", decorators::outside_class),
    inspection("python-default-argument", "PyDefaultArgument", defaults::mutable_defaults),
    inspection("python-division-by-zero", "PyDivisionByZero", division::by_zero),
    inspection("python-set-function-to-literal", "PySetFunctionToLiteral", literals::set_calls),
    inspection("python-broad-exception", "PyBroadException", exceptions::broad),
    inspection("python-property-definition", "PyPropertyDefinition", properties::definitions),
    inspection("python-duplicate-dict-keys", "PyDictDuplicateKeys", keys::duplicates),
    inspection("python-fastapi-path-parameter", "PyFastApiPathParameter", routes::path_parameters),
];

/// The text a check reads.
pub(super) struct Source<'a> {
    pub tree: &'a Tree,
    pub text: &'a str,
    /// One indent level.
    pub unit: &'a str,
    producer: &'static str,
    options: &'a dyn Fn(&str, &str) -> bool,
    read: &'a Read<'a>,
}

/// What several inspections read of a file, worked out once.
#[derive(Default)]
struct Read<'a> {
    nodes: OnceCell<Vec<Node<'a>>>,
    names: OnceCell<HashSet<&'a str>>,
}

impl<'a> Source<'a> {
    /// Whether the option `key` of the inspection is on.
    fn option(&self, key: &str) -> bool {
        (self.options)(self.producer, key)
    }

    fn of(&self, node: Node) -> &'a str {
        &self.text[node.byte_range()]
    }

    fn line_break(&self) -> &'static str {
        if self.text.contains("\r\n") { "\r\n" } else { "\n" }
    }

    /// Every node of the file, parents first.
    fn each(&self, f: impl FnMut(Node<'a>)) {
        self.read.nodes.get_or_init(|| nodes(self.tree)).iter().copied().for_each(f);
    }

    /// Whether the file has a class of that name.
    fn defines_class(&self, name: &str) -> bool {
        let mut found = false;
        self.each(|n| {
            found |=
                n.kind() == "class_definition" && n.child_by_field_name("name").is_some_and(|c| self.of(c) == name);
        });
        found
    }

    /// Every name the file binds, imports included: a call of one of them is not a built-in.
    fn names(&self) -> &HashSet<&'a str> {
        self.read.names.get_or_init(|| names::file_names(self))
    }
}

fn nodes(tree: &Tree) -> Vec<Node<'_>> {
    let mut out = Vec::with_capacity(tree.root_node().descendant_count());
    let mut cursor = tree.walk();
    loop {
        out.push(cursor.node());
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return out;
            }
        }
    }
}

/// A problem before its place in the file is worked out.
pub(super) struct Found {
    bytes: Range<usize>,
    message: String,
    fix: Option<PythonFix>,
    all: Option<PythonFix>,
    rename: bool,
}

impl Found {
    fn new(bytes: Range<usize>, message: impl Into<String>) -> Self {
        Self { bytes, message: message.into(), fix: None, all: None, rename: false }
    }

    fn fix(mut self, title: impl Into<String>, edits: Vec<Edit>) -> Self {
        self.fix = Some(PythonFix { title: title.into(), edits });
        self
    }

    fn rename(mut self) -> Self {
        self.rename = true;
        self
    }
}

impl Syntax {
    /// The problems of a Python `text` in the order of the file, those silenced by a `# noinspection` comment left out.
    /// `enabled` says which inspections (by producer) run, `option` whether an option of one is on.
    pub fn python_problems(
        &self,
        lang: &LanguageId,
        text: &str,
        unit: &str,
        enabled: impl Fn(&str) -> bool,
        option: impl Fn(&str, &str) -> bool,
    ) -> Vec<PythonProblem> {
        if text.len() > MAX_BYTES {
            return Vec::new();
        }
        self.analyze(lang, text, |g, tree, text| {
            if g.spec.name != "python" {
                return None;
            }
            let index = LineIndex::new(text);
            let silenced = python_facts::suppressions(tree, text, &index);
            let (mut out, read) = (Vec::new(), Read::default());
            for inspection in PYTHON_INSPECTIONS.iter().filter(|i| enabled(i.producer)) {
                let mut found = Vec::new();
                let source = Source { tree, text, unit, producer: inspection.producer, options: &option, read: &read };
                (inspection.find)(&source, &mut found);
                for Found { bytes, message, fix, all, rename } in found {
                    let range = index.range(bytes.start, bytes.end);
                    let covered = |s: &crate::PythonSuppression| {
                        s.ids.iter().any(|id| id == inspection.suppress || id == "ALL")
                            && s.range.start <= range.start
                            && range.start <= s.range.end
                    };
                    if !silenced.iter().any(covered) {
                        out.push(PythonProblem {
                            producer: inspection.producer,
                            bytes,
                            range,
                            message,
                            fix,
                            all,
                            rename,
                        });
                    }
                }
            }
            out.sort_by_key(|p| (p.bytes.start, p.bytes.end));
            Some(out)
        })
        .unwrap_or_default()
    }

    /// The changes that silence `producer` at `at`: a `# noinspection` comment above the statement, the function and
    /// the class around it.
    pub fn python_suppressions(&self, lang: &LanguageId, text: &str, producer: &str, at: usize) -> Vec<PythonFix> {
        let Some(inspection) = PYTHON_INSPECTIONS.iter().find(|i| i.producer == producer) else { return Vec::new() };
        self.analyze(lang, text, |_, tree, text| {
            let node = tree.root_node().descendant_for_byte_range(at, at)?;
            let mut out: Vec<PythonFix> = Vec::new();
            let mut add = |title: &str, node: Node| {
                let start = line_start(text, node.start_byte());
                // A statement after another one on its line has no line above it for a comment of its own.
                if text[start..node.start_byte()].trim().is_empty() {
                    out.push(PythonFix {
                        title: title.into(),
                        edits: vec![suppression(text, start, inspection.suppress)],
                    });
                }
            };
            let whole =
                |n: Node<'_>| n.parent().filter(|p| p.kind() == "decorated_definition").map_or(n.id(), |p| p.id());
            let up: Vec<Node> = ancestors(node).collect();
            let in_block = |n: &&Node| n.parent().is_some_and(|p| matches!(p.kind(), "block" | "module"));
            if let Some(statement) = up.iter().find(in_block).filter(|n| n.kind() != "comment") {
                add("Suppress for statement", *statement);
            }
            for (kind, title) in
                [("function_definition", "Suppress for function"), ("class_definition", "Suppress for class")]
            {
                if let Some(owner) = up.iter().find(|n| n.kind() == kind) {
                    let id = whole(*owner);
                    add(title, *up.iter().find(|n| n.id() == id).unwrap_or(owner));
                }
            }
            Some(out)
        })
        .unwrap_or_default()
    }
}

/// The edit that writes `id` in a comment above the line at `start`, or into the `# noinspection` comment already there.
fn suppression(text: &str, start: usize, id: &str) -> Edit {
    let indent = indent_at(text, start);
    let mut line = start;
    while line > 0 {
        let above = line_start(text, line - 1);
        let comment = text[above..line - 1].trim_end_matches('\r');
        let Some(rest) = comment.strip_prefix(indent).filter(|c| c.starts_with('#')) else { break };
        let ids = rest[1..].trim_start().strip_prefix("noinspection").filter(|r| r.starts_with(char::is_whitespace));
        if let Some(ids) = ids {
            let mut ids: Vec<&str> = ids.split(',').map(str::trim).filter(|s| !s.is_empty()).collect();
            if !ids.contains(&id) && !ids.contains(&"ALL") {
                ids.push(id);
            }
            return (above..above + comment.len(), format!("{indent}# noinspection {}", ids.join(",")));
        }
        line = above;
    }
    let end = if text.contains("\r\n") { "\r\n" } else { "\n" };
    (start..start, format!("{indent}# noinspection {id}{end}"))
}

fn has_comment(node: Node) -> bool {
    if node.kind() == "comment" {
        return true;
    }
    let mut cursor = node.walk();
    node.children(&mut cursor).any(has_comment)
}

/// The arguments of `node` when they are all there is between its brackets.
fn has_child(node: Node, kind: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|c| c.kind() == kind)
}

fn is_string_literal(node: Node) -> bool {
    matches!(node.kind(), "string" | "concatenated_string")
}

fn is_number(node: Node) -> bool {
    matches!(node.kind(), "integer" | "float")
}
