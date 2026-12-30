//! IntelliJ IDEA's Java inspections that need only the syntax tree, each with its quick fix, and the intention Swap 'if'
//! Statements. Code with syntax errors in it is left alone.

use super::java_strings::JavaStringEdits;
use crate::{LanguageId, Syntax};
use std::ops::Range;
use tree_sitter::Node;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JavaCheck {
    /// `break label;` that leaves the loop or `switch` it would leave without the label.
    BreakLabel,
    /// `for (; condition; )`.
    ForAsWhile,
    /// Braces around statements that need none.
    CodeBlock,
    /// `int a, b;`.
    MultipleVariables,
    /// `default` before another label of its `switch`.
    DefaultNotLast,
    /// `case 1: name: …`, which is often a `case` with the keyword forgotten.
    TextLabel,
    /// `static public`.
    Modifiers,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaFix {
    pub edits: JavaStringEdits,
    /// The caret in the text after them.
    pub caret: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JavaFinding {
    pub check: JavaCheck,
    /// What is marked, in bytes.
    pub range: Range<usize>,
    /// Where the fix is offered.
    pub offered: Range<usize>,
    /// The label the message names.
    pub name: String,
    /// Under the options the fix is still offered, but nothing is marked.
    pub silent: bool,
    pub fix: Option<JavaFix>,
}

/// The options of the inspections, with IntelliJ IDEA's defaults.
#[derive(Clone, Copy, Debug)]
pub struct JavaCheckOptions {
    pub ignore_infinite_loops: bool,
    pub ignore_switch_branches: bool,
    pub ignore_for_declarations: bool,
    pub only_array_dimensions: bool,
    pub annotations_first: bool,
}

impl Default for JavaCheckOptions {
    fn default() -> Self {
        Self {
            ignore_infinite_loops: true,
            ignore_switch_branches: false,
            ignore_for_declarations: true,
            only_array_dimensions: false,
            annotations_first: true,
        }
    }
}

/// Expressions that can change what another initializer reads.
const EFFECTS: [&str; 4] =
    ["method_invocation", "object_creation_expression", "assignment_expression", "update_expression"];

const CLASS_BODIES: [&str; 4] = ["class_body", "interface_body", "enum_body", "annotation_type_body"];
/// Lists of statements, where one can become several.
const STATEMENT_LISTS: [&str; 4] = ["program", "block", "constructor_body", "switch_block_statement_group"];
const MODIFIERS: [&str; 15] = [
    "public",
    "protected",
    "private",
    "abstract",
    "default",
    "static",
    "final",
    "transient",
    "volatile",
    "synchronized",
    "native",
    "strictfp",
    "transitive",
    "sealed",
    "non-sealed",
];

impl Syntax {
    /// What the inspections find in a Java file, in the order of the text. `unit` is one level of indentation.
    pub fn java_inspections(&self, text: &str, unit: &str, options: &JavaCheckOptions) -> Vec<JavaFinding> {
        let found = self.analyze(&LanguageId::new("java"), text, |_, tree, text| {
            let cx = Cx { text, unit, options };
            let mut found = Vec::new();
            walk(tree.root_node(), &mut |node| {
                let one = match node.kind() {
                    "break_statement" => cx.break_label(node),
                    "for_statement" => cx.for_as_while(node),
                    "block" => cx.code_block(node),
                    "local_variable_declaration" | "field_declaration" | "constant_declaration" => {
                        cx.multiple_variables(node)
                    }
                    "modifiers" => cx.modifiers(node),
                    "switch_expression" => {
                        found.extend(cx.text_labels(node));
                        cx.default_not_last(node)
                    }
                    _ => None,
                };
                found.extend(one);
                true
            });
            found.sort_by_key(|f| f.range.start);
            Some(found)
        });
        found.unwrap_or_default()
    }

    /// Swap 'if' Statements for the `else` of an `else if` at byte `caret`: the two conditions and their branches change
    /// places, the last `else` stays.
    pub fn java_swap_ifs(&self, text: &str, caret: usize) -> Option<JavaStringEdits> {
        self.analyze(&LanguageId::new("java"), text, |_, tree, text| {
            let at = |from: usize, to: usize| {
                tree.root_node().descendant_for_byte_range(from, to).filter(|n| n.kind() == "else")
            };
            let keyword = at(caret, caret + 1).or_else(|| at(caret.checked_sub(1)?, caret))?;
            let outer = keyword.parent().filter(|n| n.kind() == "if_statement" && !n.has_error())?;
            let nested = outer.child_by_field_name("alternative").filter(|n| n.kind() == "if_statement")?;
            let parts = |n: Node<'_>| {
                let condition = codes(n.child_by_field_name("condition")?).into_iter().find(|c| c.is_named())?;
                Some((condition.byte_range(), n.child_by_field_name("consequence")?.byte_range()))
            };
            let ((a, then_a), (b, then_b)) = (parts(outer)?, parts(nested)?);
            if takes_else(nested.child_by_field_name("consequence")?) {
                return None;
            }
            let of = |r: &Range<usize>| text[r.clone()].to_owned();
            Some(vec![
                (a.clone(), of(&b)),
                (then_a.clone(), of(&then_b)),
                (b.clone(), of(&a)),
                (then_b.clone(), of(&then_a)),
            ])
        })
    }
}

/// Whether an `else` after `statement` would belong to an `if` that ends it: `if (a) b();`.
fn takes_else(statement: Node<'_>) -> bool {
    if statement.kind() == "if_statement" && statement.child_by_field_name("alternative").is_none() {
        return true;
    }
    let last = codes(statement).pop();
    statement.kind() != "block" && last.is_some_and(|l| l.kind().ends_with("_statement") && takes_else(l))
}

/// Visits `node` and what is in it; a `false` from `visit` skips the inside.
fn walk<'t>(node: Node<'t>, visit: &mut impl FnMut(Node<'t>) -> bool) {
    let mut cursor = node.walk();
    loop {
        if visit(cursor.node()) && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

fn is_comment(node: Node<'_>) -> bool {
    matches!(node.kind(), "line_comment" | "block_comment")
}

/// The children without the comments.
fn codes<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    node.children(&mut node.walk()).filter(|c| !is_comment(*c)).collect()
}

fn next_code(node: Node<'_>) -> Option<Node<'_>> {
    std::iter::successors(node.next_sibling(), |n| n.next_sibling()).find(|n| !is_comment(*n))
}

fn previous_code(node: Node<'_>) -> Option<Node<'_>> {
    std::iter::successors(node.prev_sibling(), |n| n.prev_sibling()).find(|n| !is_comment(*n))
}

/// A `switch` that stands as a statement, not one whose value is used.
fn is_switch_statement(node: Node<'_>) -> bool {
    let parent = node.parent().map_or("", |p| p.kind());
    STATEMENT_LISTS.contains(&parent)
        || matches!(
            parent,
            "labeled_statement"
                | "if_statement"
                | "while_statement"
                | "do_statement"
                | "for_statement"
                | "enhanced_for_statement"
        )
}

/// One label of a `switch`, with the group or the rule it is in.
struct Label<'t> {
    label: Node<'t>,
    of: Node<'t>,
}

impl Label<'_> {
    fn is_rule(&self) -> bool {
        self.of.kind() == "switch_rule"
    }
}

/// The text split into its comments and the rest, where strings keep what looks like a comment.
fn split_comments(text: &str) -> (Vec<&str>, String) {
    let (mut comments, mut rest, mut at) = (Vec::new(), String::new(), 0);
    while let Some(c) = text[at..].chars().next() {
        let here = &text[at..];
        let ends = |mark: &str, from: usize| here[from..].find(mark).map_or(here.len(), |i| from + i + mark.len());
        let (len, comment) = if here.starts_with("//") {
            (here.find('\n').unwrap_or(here.len()), true)
        } else if here.starts_with("/*") {
            (ends("*/", 2), true)
        } else if here.starts_with("\"\"\"") {
            (ends("\"\"\"", 3), false)
        } else if c == '"' || c == '\'' {
            let mut escaped = false;
            let end = here[1..].find(|n| {
                let ends = n == c && !escaped;
                escaped = n == '\\' && !escaped;
                ends
            });
            (end.map_or(here.len(), |i| i + 2), false)
        } else {
            (c.len_utf8(), false)
        };
        if comment {
            comments.push(here[..len].trim_end_matches('\r'));
        } else {
            rest.push_str(&here[..len]);
        }
        at += len;
    }
    (comments, rest)
}

fn blank(text: &str) -> bool {
    text.trim().is_empty()
}

struct Cx<'a> {
    text: &'a str,
    unit: &'a str,
    options: &'a JavaCheckOptions,
}

impl<'a> Cx<'a> {
    fn of(&self, node: Node<'_>) -> &'a str {
        &self.text[node.byte_range()]
    }

    fn line_start(&self, at: usize) -> usize {
        self.text[..at].rfind('\n').map_or(0, |i| i + 1)
    }

    /// The end of the line `at` is on, before its line break.
    fn line_end(&self, at: usize) -> usize {
        let end = self.text[at..].find('\n').map_or(self.text.len(), |i| at + i);
        if self.text[at..end].ends_with('\r') { end - 1 } else { end }
    }

    /// The start of the line after the one `at` is on, else the end of the text.
    fn next_line(&self, at: usize) -> usize {
        self.text[at..].find('\n').map_or(self.text.len(), |i| at + i + 1)
    }

    fn indent(&self, at: usize) -> &'a str {
        let line = &self.text[self.line_start(at)..];
        &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
    }

    fn newline(&self) -> &'static str {
        if self.text.contains("\r\n") { "\r\n" } else { "\n" }
    }

    fn break_label(&self, node: Node<'_>) -> Option<JavaFinding> {
        let label = codes(node).into_iter().find(|c| c.kind() == "identifier").filter(|_| !node.has_error())?;
        let target = std::iter::successors(node.parent(), |n| n.parent())
            .take_while(|n| n.kind() != "lambda_expression" && !CLASS_BODIES.contains(&n.kind()))
            .find(|n| {
                matches!(
                    n.kind(),
                    "for_statement"
                        | "enhanced_for_statement"
                        | "while_statement"
                        | "do_statement"
                        | "switch_expression"
                )
            })?;
        let labeled = target.parent().filter(|p| p.kind() == "labeled_statement")?;
        let declared = codes(labeled).into_iter().find(|c| c.kind() == "identifier")?;
        let name = self.of(label);
        if self.of(declared) != name {
            return None;
        }
        let keyword = node.start_byte() + "break".len();
        let gap = &self.text[keyword..label.start_byte()];
        let from = if blank(gap) {
            keyword
        } else {
            // A comment before the label stays, without the space that followed it.
            let starts_line = gap.trim_end_matches([' ', '\t']).ends_with('\n');
            label.start_byte() - usize::from(!starts_line && gap.ends_with([' ', '\t']))
        };
        let edits = vec![(from..label.end_byte(), String::new())];
        Some(JavaFinding {
            check: JavaCheck::BreakLabel,
            range: label.byte_range(),
            offered: node.byte_range(),
            name: name.to_owned(),
            silent: false,
            fix: Some(JavaFix { edits, caret: from }),
        })
    }

    fn for_as_while(&self, node: Node<'_>) -> Option<JavaFinding> {
        if node.has_error() {
            return None;
        }
        let parts = codes(node);
        let close = parts.iter().position(|p| p.kind() == ")")?;
        let body = *parts.get(close + 1)?;
        // A declaration keeps its semicolon to itself.
        let (first, condition, second) = match parts.get(2..close)? {
            [a, b] if a.kind() == ";" && b.kind() == ";" => (*a, None, *b),
            [a, c, b] if a.kind() == ";" && b.kind() == ";" => (*a, Some(*c), *b),
            _ => return None,
        };
        let mut value = condition;
        while let Some(inner) = value.filter(|v| v.kind() == "parenthesized_expression") {
            value = codes(inner).get(1).copied();
        }
        if self.options.ignore_infinite_loops && value.is_none_or(|v| v.kind() == "true") {
            return None;
        }
        let (open, close) = (parts[1], parts[close]);
        let between = |a: Node<'_>, b: Node<'_>| &self.text[a.end_byte()..b.start_byte()];
        let gaps = match condition {
            Some(c) => vec![between(first, c), between(c, second)],
            None => vec![between(first, second)],
        };
        let bare = [between(parts[0], open), between(open, first), between(second, close)];
        let head = format!("while ({})", condition.map_or("true", |c| self.of(c)));
        // A comment in the header would be lost.
        let fix = bare.into_iter().chain(gaps).all(blank).then(|| self.as_while(node, close, body, head)).flatten();
        Some(JavaFinding {
            check: JavaCheck::ForAsWhile,
            range: parts[0].byte_range(),
            offered: node.byte_range(),
            name: String::new(),
            silent: false,
            fix: fix.map(|edit| JavaFix { caret: node.start_byte(), edits: vec![edit] }),
        })
    }

    /// The loop with `head` in place of its header, and braces around a body that has none.
    fn as_while(
        &self,
        node: Node<'_>,
        close: Node<'_>,
        body: Node<'_>,
        head: String,
    ) -> Option<(Range<usize>, String)> {
        if body.kind() == "block" {
            return Some((node.start_byte()..close.end_byte(), head));
        }
        let gap = &self.text[close.end_byte()..body.start_byte()];
        let (comment, broken) = (gap.trim(), gap.contains('\n'));
        if !comment.is_empty() && broken {
            return None;
        }
        let whole = node.byte_range();
        if body.kind() == ";" {
            let insert = if comment.is_empty() { format!("{head} {{}}") } else { format!("{head} {{ {comment} }}") };
            return Some((whole, insert));
        }
        let text = self.of(body);
        if !broken && !text.contains('\n') {
            let lead = if comment.is_empty() { String::new() } else { format!("{comment} ") };
            return Some((whole, format!("{head} {{ {lead}{text} }}")));
        }
        let (outer, was, nl) = (self.indent(node.start_byte()), self.indent(body.start_byte()), self.newline());
        let inner = format!("{outer}{}", self.unit);
        let mut out = format!("{head} {{");
        if !comment.is_empty() {
            out += &format!(" {comment}");
        }
        for (start, line) in lines_of(text) {
            let line = line.trim_end_matches('\r');
            out += nl;
            if start == 0 {
                out += &format!("{inner}{line}");
            } else if in_text_block(body, body.start_byte() + start) {
                out += line;
            } else if !blank(line) {
                out += &format!("{inner}{}", line.strip_prefix(was).unwrap_or(line.trim_start()));
            }
        }
        Some((whole, format!("{out}{nl}{outer}}}")))
    }

    fn code_block(&self, node: Node<'_>) -> Option<JavaFinding> {
        let parent = node.parent().filter(|_| !node.has_error())?;
        let scope = match parent.kind() {
            "block" | "constructor_body" => parent,
            "switch_block_statement_group" if !self.options.ignore_switch_branches => {
                previous_code(node).filter(|p| p.kind() == ":")?;
                parent.parent()?
            }
            _ => return None,
        };
        // What the block declares would be seen by the statements around it.
        let declared: Vec<&str> = codes(node).into_iter().flat_map(|s| self.declares(s)).collect();
        if !declared.is_empty() && self.mentions(scope, node, &declared) {
            return None;
        }
        let (range, insert) = self.unwrapped(node);
        let caret = range.start + insert.len() - insert.trim_start().len();
        Some(JavaFinding {
            check: JavaCheck::CodeBlock,
            range: node.start_byte()..node.start_byte() + 1,
            offered: node.byte_range(),
            name: String::new(),
            silent: false,
            fix: Some(JavaFix { edits: vec![(range, insert)], caret }),
        })
    }

    /// The names `statement` puts in the scope around it.
    fn declares(&self, statement: Node<'_>) -> Vec<&'a str> {
        let name = |n: Node<'_>| n.child_by_field_name("name").map(|n| self.of(n));
        match statement.kind() {
            "local_variable_declaration" => {
                codes(statement).into_iter().filter(|c| c.kind() == "variable_declarator").filter_map(name).collect()
            }
            kind if kind.ends_with("_declaration") => name(statement).into_iter().collect(),
            _ => Vec::new(),
        }
    }

    /// Whether `scope` has one of `names` anywhere but in `except`.
    fn mentions(&self, scope: Node<'_>, except: Node<'_>, names: &[&str]) -> bool {
        let mut found = false;
        walk(scope, &mut |n| {
            found |= n != except && matches!(n.kind(), "identifier" | "type_identifier") && names.contains(&self.of(n));
            n != except && !found
        });
        found
    }

    /// `block` without its braces.
    fn unwrapped(&self, block: Node<'_>) -> (Range<usize>, String) {
        let (from, to) = (block.start_byte(), block.end_byte());
        let (line, line_end) = (self.line_start(from), self.line_end(to));
        let alone = blank(&self.text[line..from]) && blank(&self.text[to..line_end]);
        let inner = &self.text[from + 1..to - 1];
        if blank(inner) {
            if alone {
                return (line..self.next_line(to), String::new());
            }
            return (from - usize::from(self.text[..from].ends_with([' ', '\t']))..to, String::new());
        }
        if !inner.contains('\n') && !ends_in_line_comment(inner) {
            return (from..to, inner.trim().to_owned());
        }
        let nl = self.newline();
        let after_label = block.parent().is_some_and(|p| p.kind() == "switch_block_statement_group");
        let own_line = blank(&self.text[line..from]);
        let deeper = if after_label && !own_line { self.unit } else { "" };
        let base = format!("{}{deeper}", self.indent(from));
        let lines: Vec<(usize, &str)> = lines_of(inner).map(|(at, l)| (at, l.trim_end_matches('\r'))).collect();
        let verbatim = |at: usize| at > 0 && in_text_block(block, from + 1 + at);
        let rest = lines[1..].iter().filter(|(at, l)| !blank(l) && !verbatim(*at));
        let depth = rest.map(|(_, l)| l.len() - l.trim_start_matches([' ', '\t']).len()).min().unwrap_or(0);
        let mut out: Vec<String> = Vec::new();
        for (at, l) in lines {
            out.push(if verbatim(at) {
                l.to_owned()
            } else if blank(l) {
                String::new()
            } else if at == 0 {
                format!("{base}{}", l.trim())
            } else {
                format!("{base}{}", l[depth..].trim_end())
            });
        }
        let first = out.iter().position(|l| !l.is_empty()).unwrap_or(0);
        let last = out.iter().rposition(|l| !l.is_empty()).unwrap_or(0);
        let text = out[first..=last].join(nl);
        if own_line {
            return (line..to, text);
        }
        if after_label {
            return (self.text[..from].trim_end().len()..to, format!("{nl}{text}"));
        }
        (from..to, text[base.len()..].to_owned())
    }

    fn labels<'t>(&self, node: Node<'t>) -> Option<Vec<Label<'t>>> {
        if node.has_error() || !is_switch_statement(node) {
            return None;
        }
        let body = node.child_by_field_name("body")?;
        let labels = codes(body).into_iter().flat_map(|of| {
            codes(of).into_iter().filter(|c| c.kind() == "switch_label").map(move |label| Label { label, of })
        });
        Some(labels.collect())
    }

    fn text_labels(&self, node: Node<'_>) -> Vec<JavaFinding> {
        let Some(body) = node.child_by_field_name("body").filter(|_| !node.has_error() && is_switch_statement(node))
        else {
            return Vec::new();
        };
        let groups = codes(body).into_iter().filter(|c| c.kind() == "switch_block_statement_group");
        let labeled = groups.flat_map(codes).filter(|s| s.kind() == "labeled_statement");
        let names = labeled.filter_map(|s| s.child(0)).filter(|c| c.kind() == "identifier");
        let finding = |name: Node<'_>| JavaFinding {
            check: JavaCheck::TextLabel,
            range: name.byte_range(),
            offered: name.byte_range(),
            name: self.of(name).to_owned(),
            silent: false,
            fix: None,
        };
        names.map(finding).collect()
    }

    fn default_not_last(&self, node: Node<'_>) -> Option<JavaFinding> {
        let labels = self.labels(node)?;
        let at = labels.iter().rposition(|l| l.label.child(0).is_some_and(|c| c.kind() == "default"))?;
        let (own, next) = (&labels[at], labels.get(at + 1)?);
        let keyword = own.label.child(0)?;
        let end = if own.is_rule() { own.of.end_byte() } else { next_code(own.label)?.end_byte() };
        Some(JavaFinding {
            check: JavaCheck::DefaultNotLast,
            range: keyword.byte_range(),
            offered: keyword.start_byte()..end,
            name: String::new(),
            silent: false,
            fix: self.default_moved(node.child_by_field_name("body")?, own, next, at > 0),
        })
    }

    /// The branch of `own` at the end of the `switch`, when that cannot change which branch runs.
    fn default_moved(&self, body: Node<'_>, own: &Label<'_>, next: &Label<'_>, follows: bool) -> Option<JavaFix> {
        if !own.is_rule() {
            fn last(group: Node<'_>) -> Option<Node<'_>> {
                codes(group).pop()
            }
            let leaves =
                |s: Option<Node<'_>>| s.is_some_and(|s| matches!(s.kind(), "break_statement" | "yield_statement"));
            // Labels that share a group run the same statements.
            if own.of == next.of || own.of.child(0)? != own.label || !leaves(last(own.of)) {
                return None;
            }
            if follows && !leaves(last(previous_code(own.of)?)) {
                return None;
            }
            let ends = last(codes(body).into_iter().rfind(|c| c.is_named())?)?.kind();
            let branch = ends.strip_suffix("_statement").unwrap_or_default();
            if !matches!(branch, "break" | "yield" | "return" | "throw" | "continue") {
                return None;
            }
            // The branches after it can use the variables it declares.
            if codes(own.of).into_iter().any(|s| !self.declares(s).is_empty()) {
                return None;
            }
        }
        let (from, to, close) = (own.of.start_byte(), next.of.start_byte(), body.end_byte() - 1);
        let moved = self.text[from..to].trim_end();
        let before = self.text[..from].trim_end().len();
        let at = self.text[..close].trim_end().len();
        let insert = format!("{}{moved}", &self.text[before..from]);
        // On the line of a comment the branch, or the brace after it, would become part of it.
        let comment_ends =
            |at: usize| body.descendant_for_byte_range(at - 1, at).is_some_and(|n| n.kind() == "line_comment");
        let same_line = !insert[..insert.len() - moved.len()].contains('\n');
        if comment_ends(at) && same_line || comment_ends(from + moved.len()) && !self.text[at..close].contains('\n') {
            return None;
        }
        let caret = at - (to - from) + (from - before);
        Some(JavaFix { edits: vec![(from..to, String::new()), (at..at, insert)], caret })
    }

    fn modifiers(&self, node: Node<'_>) -> Option<JavaFinding> {
        if node.has_error() {
            return None;
        }
        let items: Vec<Node<'_>> = node.children(&mut node.walk()).collect();
        let is_annotation = |n: &Node<'_>| matches!(n.kind(), "annotation" | "marker_annotation");
        let rank = |n: &Node<'_>| MODIFIERS.iter().position(|m| *m == n.kind());
        if items.len() < 2 || !items.iter().all(|i| is_annotation(i) || rank(i).is_some()) {
            return None;
        }
        // One before a type may be meant for the type.
        let trapped = is_annotation(items.last()?) && before_type(node);
        let mut keywords: Vec<_> = items.iter().filter(|i| !is_annotation(i)).copied().collect();
        keywords.sort_by_key(rank);
        let wanted: Vec<Node<'_>> = if self.options.annotations_first && !trapped {
            items.iter().filter(|i| is_annotation(i)).copied().chain(keywords).collect()
        } else {
            let mut sorted = keywords.into_iter();
            items.iter().filter_map(|i| if is_annotation(i) { Some(*i) } else { sorted.next() }).collect()
        };
        if wanted.iter().zip(&items).all(|(a, b)| self.of(*a) == self.of(*b)) {
            return None;
        }
        let mut insert = self.of(wanted[0]).to_owned();
        for (pair, item) in items.windows(2).zip(&wanted[1..]) {
            insert += &self.text[pair[0].end_byte()..pair[1].start_byte()];
            insert += self.of(*item);
        }
        let range = node.byte_range();
        Some(JavaFinding {
            check: JavaCheck::Modifiers,
            range: range.clone(),
            offered: range.clone(),
            name: String::new(),
            silent: false,
            fix: Some(JavaFix { caret: range.start, edits: vec![(range, insert)] }),
        })
    }

    fn multiple_variables(&self, node: Node<'_>) -> Option<JavaFinding> {
        let variables: Vec<Node<'_>> = codes(node).into_iter().filter(|c| c.kind() == "variable_declarator").collect();
        if node.has_error() || variables.len() < 2 {
            return None;
        }
        let parts = variables.iter().map(|v| self.variable(*v)).collect::<Option<Vec<_>>>()?;
        let of_loop = node.parent().filter(|p| p.kind() == "for_statement");
        let same_type = parts.iter().all(|p| p.dimensions == parts[0].dimensions);
        let silent = of_loop.is_some() && self.options.ignore_for_declarations
            || self.options.only_array_dimensions && same_type;
        Some(JavaFinding {
            check: JavaCheck::MultipleVariables,
            range: variables[0].child_by_field_name("name")?.byte_range(),
            offered: node.byte_range(),
            name: String::new(),
            silent,
            fix: self.split(node, &variables, &parts, of_loop).map(|(range, insert)| {
                let caret = range.start;
                JavaFix { edits: vec![(range, insert)], caret }
            }),
        })
    }

    fn variable(&self, node: Node<'_>) -> Option<Variable<'a>> {
        let name = node.child_by_field_name("name")?;
        let brackets = node.child_by_field_name("dimensions");
        let end = brackets.map_or(name.end_byte(), |d| d.end_byte());
        Some(Variable {
            name: self.of(name),
            dimensions: brackets.map_or(String::new(), |d| {
                let text = self.of(d);
                if text.contains('@') { format!(" {text}") } else { text.split_whitespace().collect() }
            }),
            commented: !split_comments(&self.text[name.end_byte()..end]).0.is_empty(),
            rest: &self.text[end..node.end_byte()],
        })
    }

    /// A declaration for each variable; those of a loop but one go before it.
    fn split(
        &self,
        node: Node<'_>,
        variables: &[Node<'_>],
        parts: &[Variable<'_>],
        of_loop: Option<Node<'_>>,
    ) -> Option<(Range<usize>, String)> {
        // The comments between two variables go with the second.
        let mut comments: Vec<Vec<&str>> = vec![Vec::new()];
        for pair in variables.windows(2) {
            let (found, rest) = split_comments(&self.text[pair[0].end_byte()..pair[1].start_byte()]);
            if rest.trim() != "," {
                return None;
            }
            comments.push(found);
        }
        let (tail, _) = split_comments(&self.text[variables.last()?.end_byte()..node.end_byte() - 1]);
        let head = &self.text[node.start_byte()..variables[0].start_byte()];
        if parts.iter().any(|p| p.commented)
            || tail.iter().any(|c| c.starts_with("//"))
            || !split_comments(head).0.is_empty()
        {
            return None;
        }
        let nl = self.newline();
        let one = |i: usize, indent: &str| {
            let mut out = String::new();
            for comment in &comments[i] {
                out += comment;
                out += &if comment.starts_with("//") { format!("{nl}{indent}") } else { " ".to_owned() };
            }
            let part = &parts[i];
            out += &format!("{}{} {}{}", head.trim_end(), part.dimensions, part.name, part.rest);
            if i + 1 == parts.len() {
                tail.iter().for_each(|c| out += &format!(" {c}"));
            }
            out + ";"
        };
        let Some(of_loop) = of_loop else {
            let indent = self.indent(node.start_byte());
            let all: Vec<String> = (0..parts.len()).map(|i| one(i, indent)).collect();
            return Some((node.byte_range(), all.join(&format!("{nl}{indent}"))));
        };
        let parent = of_loop.parent()?;
        // Its label must stay on the loop.
        if parent.kind() == "labeled_statement" {
            return None;
        }
        // The one that stays in the loop: the last when the initializers have to run in their order.
        let has = |i: usize, wanted: &dyn Fn(Node<'_>) -> bool| {
            let mut found = false;
            if let Some(value) = variables[i].child_by_field_name("value") {
                walk(value, &mut |n| {
                    found |= wanted(n);
                    !found
                });
            }
            found
        };
        let names: Vec<&str> = parts.iter().map(|p| p.name).collect();
        let mentions = |i: usize, names: &[&str]| has(i, &|n| n.kind() == "identifier" && names.contains(&self.of(n)));
        let effects = |i: usize| has(i, &|n| EFFECTS.contains(&n.kind()));
        let reads = |i: usize| has(i, &|n| EFFECTS.contains(&n.kind()) || matches!(n.kind(), "identifier" | "this"));
        let later = 1..parts.len();
        // In front of the first variable, a later one would also hide a field the first one's initializer reads.
        let ordered = later.clone().any(|i| mentions(i, &names[..i]))
            || mentions(0, &names[1..])
            || effects(0) && later.clone().any(reads)
            || reads(0) && later.clone().any(effects);
        let kept = if ordered { parts.len() - 1 } else { 0 };
        let before = |indent: &str| {
            let all: Vec<String> = (0..parts.len()).filter(|i| *i != kept).map(|i| one(i, indent)).collect();
            all.join(&format!("{nl}{indent}"))
        };
        let indent = self.indent(of_loop.start_byte());
        let inner = format!("{indent}{}", self.unit);
        let names: Vec<&str> = names.into_iter().enumerate().filter(|(i, _)| *i != kept).map(|(_, n)| n).collect();
        let scope = if parent.kind() == "switch_block_statement_group" { parent.parent()? } else { parent };
        let direct = STATEMENT_LISTS.contains(&parent.kind()) && !self.mentions(scope, of_loop, &names);
        let shifted = |from: usize, to: usize| {
            let mut out = String::new();
            for (at, line) in lines_of(&self.text[from..to]) {
                let shift = at > 0 && !blank(line) && !in_text_block(of_loop, from + at);
                out += if at > 0 { "\n" } else { "" };
                out += if shift { self.unit } else { "" };
                out += line;
            }
            out
        };
        let (start, end) = (node.start_byte(), node.end_byte());
        let own = one(kept, if direct { indent } else { &inner });
        if direct {
            let (a, b) = (&self.text[of_loop.start_byte()..start], &self.text[end..of_loop.end_byte()]);
            return Some((of_loop.byte_range(), format!("{}{nl}{indent}{a}{own}{b}", before(indent))));
        }
        let (a, b) = (shifted(of_loop.start_byte(), start), shifted(end, of_loop.end_byte()));
        let insert = format!("{{{nl}{inner}{}{nl}{inner}{a}{own}{b}{nl}{indent}}}", before(&inner));
        Some((of_loop.byte_range(), insert))
    }
}

/// A variable of a declaration, taken apart.
struct Variable<'a> {
    name: &'a str,
    /// The brackets behind the name, which belong to the type.
    dimensions: String,
    /// A comment is in the brackets.
    commented: bool,
    rest: &'a str,
}

/// The lines of `text` with where each starts.
fn lines_of(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut at = 0;
    text.split('\n').map(move |line| {
        let start = at;
        at += line.len() + 1;
        (start, line)
    })
}

/// Whether the line that starts at `at` is text of a text block, which must stay as it is.
fn in_text_block(inside: Node<'_>, at: usize) -> bool {
    let node = inside.descendant_for_byte_range(at, at);
    std::iter::successors(node, |n| n.parent()).any(|n| n.kind() == "string_literal" && n.start_byte() < at)
}

fn ends_in_line_comment(text: &str) -> bool {
    split_comments(text).0.last().is_some_and(|c| c.starts_with("//"))
}

/// Whether a type follows the modifiers.
fn before_type(modifiers: Node<'_>) -> bool {
    match modifiers.parent().map_or("", |p| p.kind()) {
        "class_declaration"
        | "interface_declaration"
        | "enum_declaration"
        | "record_declaration"
        | "annotation_type_declaration"
        | "constructor_declaration"
        | "compact_constructor_declaration"
        | "enum_constant" => false,
        "method_declaration" => {
            next_code(modifiers).is_none_or(|n| !matches!(n.kind(), "type_parameters" | "void_type"))
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str) -> Vec<JavaFinding> {
        Syntax::new().java_inspections(text, "    ", &JavaCheckOptions::default())
    }

    /// The text after the fix of the only finding of `check`, with `|` at the caret; `None` when it has no fix.
    fn fixed(check: JavaCheck, text: &str) -> Option<String> {
        let mut found = found(text);
        found.retain(|f| f.check == check);
        assert_eq!(found.len(), 1, "{found:?}");
        let fix = found.remove(0).fix?;
        let mut out = text.to_owned();
        for (range, insert) in fix.edits.iter().rev() {
            out.replace_range(range.clone(), insert);
        }
        out.insert(fix.caret, '|');
        Some(out)
    }

    fn marked(check: JavaCheck, text: &str) -> Vec<&str> {
        let found = found(text).into_iter().filter(|f| f.check == check);
        found.map(|f| &text[f.range]).collect()
    }

    /// `body` in a method, two levels deep.
    fn method(body: &str) -> String {
        format!("class A {{\n    void f() {{\n{body}\n    }}\n}}\n")
    }

    #[test]
    fn a_break_label_that_changes_nothing() {
        let of = |body: &str| method(&format!("        a: for (;;) {{ {body} }}"));
        assert_eq!(fixed(JavaCheck::BreakLabel, &of("break a;")), Some(of("break|;")));
        assert_eq!(fixed(JavaCheck::BreakLabel, &of("break /* c */ a;")), Some(of("break /* c */|;")));
        for kept in
            ["for (;;) { break a; }", "Runnable r = () -> { break a; };", "break;", "switch (x) { case 1: break a; }"]
        {
            assert_eq!(marked(JavaCheck::BreakLabel, &of(kept)), [""; 0], "{kept}");
        }
    }

    #[test]
    fn a_for_with_only_a_condition_is_a_while() {
        let fix = |body: &str| fixed(JavaCheck::ForAsWhile, &method(&format!("        {body}")));
        let is = |body: &str| Some(method(&format!("        {body}")));
        assert_eq!(fix("for (; i.hasNext(); ) { i.next(); }"), is("|while (i.hasNext()) { i.next(); }"));
        assert_eq!(fix("for (; a; ) b();"), is("|while (a) { b(); }"));
        assert_eq!(fix("for (; a; );"), is("|while (a) {}"));
        assert_eq!(
            fix("for (; a; )\n            b(1,\n                2);"),
            is("|while (a) {\n            b(1,\n                2);\n        }")
        );
        assert_eq!(fix("for (; a /* c */; ) b();"), None, "the comment would be lost");
        for kept in ["for (;;) b();", "for (; (true); ) b();", "for (int i = 0; a; ) b();", "for (; a; i++) b();"] {
            assert_eq!(marked(JavaCheck::ForAsWhile, &method(kept)), [""; 0], "{kept}");
        }
    }

    #[test]
    fn braces_that_nothing_needs() {
        let fix = |body: &str| fixed(JavaCheck::CodeBlock, &method(body));
        assert_eq!(
            fix("        {\n            a();\n\n            b();\n        }\n        c();"),
            Some(method("        |a();\n\n        b();\n        c();"))
        );
        assert_eq!(fix("        { a(); }"), Some(method("        |a();")));
        assert_eq!(fix("        x(); { }"), Some(method("        x();|")));
        let block = "        {\n            s = \"\"\"\n  text\n            \"\"\";\n        }";
        assert_eq!(fix(block), Some(method("        |s = \"\"\"\n  text\n            \"\"\";")));
        assert_eq!(
            fix(
                "        switch (a) {\n            case 1: {\n                b();\n                break;\n            }\n        }"
            ),
            Some(method(
                "        switch (a) {\n            case 1:\n                |b();\n                break;\n        }"
            ))
        );
        for kept in [
            "if (a) { b(); }",
            "{ int a = 1; } int a = 2;",
            "Runnable r = () -> { a(); };",
            "synchronized (a) { b(); }",
        ] {
            assert_eq!(marked(JavaCheck::CodeBlock, &method(kept)), [""; 0], "{kept}");
        }
    }

    #[test]
    fn several_variables_get_a_declaration_each() {
        let fix = |body: &str| fixed(JavaCheck::MultipleVariables, &method(&format!("        {body}")));
        let is = |body: &str| Some(method(&format!("        {body}")));
        assert_eq!(
            fix("final int a = 1, /* b */ b[] = {2, 3};"),
            is("|final int a = 1;\n        /* b */ final int[] b = {2, 3};")
        );
        assert_eq!(
            fix("for (int i = 0, n = size(); i < n; i++) f(i);"),
            is("|int n = size();\n        for (int i = 0; i < n; i++) f(i);")
        );
        assert_eq!(
            fix("for (int n = size(), i = n; i > 0; i--) f(i);"),
            is("|int n = size();\n        for (int i = n; i > 0; i--) f(i);")
        );
        assert_eq!(
            fix("for (int i = 0, n = 1; i < n; i++) f(i);\n        int n = 2;"),
            is(
                "|{\n            int n = 1;\n            for (int i = 0; i < n; i++) f(i);\n        }\n        int n = 2;"
            ),
            "the name is taken around the loop"
        );
        assert_eq!(fix("a: for (int i = 0, n = 1; i < n; i++) continue a;"), None);
        // The initializers run in their order when another one would give other values.
        for (header, expected) in [
            ("int i = next(), n = next();", "|int i = next();\n        for (int n = next();"),
            ("int i = pos, n = next();", "|int i = pos;\n        for (int n = next();"),
            ("int i = next(), n = pos;", "|int i = next();\n        for (int n = pos;"),
            ("int i = p++, n = p;", "|int i = p++;\n        for (int n = p;"),
            ("int i = this.p, n = (p = 3);", "|int i = this.p;\n        for (int n = (p = 3);"),
            ("A a = new A(), b = new A();", "|A a = new A();\n        for (A b = new A();"),
            ("int i = n, n = 5;", "|int i = n;\n        for (int n = 5;"),
            ("int i = size(), n = 0;", "|int n = 0;\n        for (int i = size();"),
            ("int i = start, n = end;", "|int n = end;\n        for (int i = start;"),
        ] {
            let rest = " i < 9; i++) {}";
            assert_eq!(fix(&format!("for ({header}{rest}")), is(&format!("{expected}{rest}")), "{header}");
        }
        let silent = |text: &str| found(text).iter().map(|f| f.silent).collect::<Vec<_>>();
        assert_eq!(silent("class A { int a, b; }"), [false]);
        assert_eq!(silent(&method("for (int i = 0, n = 1; i < n; i++) f(i);")), [true]);
        assert_eq!(marked(JavaCheck::MultipleVariables, "enum A { B, C; int a; }"), [""; 0]);
    }

    #[test]
    fn default_goes_last() {
        let switch = |body: &str| method(&format!("        switch (a) {{\n{body}\n        }}"));
        let fix = |body: &str| fixed(JavaCheck::DefaultNotLast, &switch(body));
        assert_eq!(
            fix(
                "            default:\n                b();\n                break;\n            case 1:\n                return;"
            ),
            Some(switch(
                "            case 1:\n                return;\n            |default:\n                b();\n                break;"
            ))
        );
        assert_eq!(
            fix("            default -> b();\n            case 1 -> c();"),
            Some(switch("            case 1 -> c();\n            |default -> b();"))
        );
        for falls in [
            "default: b(); case 1: return;",
            "default: b(); break; case 1: c();",
            "case 2: b(); default: break; case 1: return;",
            "default: case 1: return;",
            "default: int x = 1; break; case 1: x = 2; break;",
        ] {
            assert_eq!(fix(falls), None, "{falls}");
        }
        assert_eq!(marked(JavaCheck::DefaultNotLast, &switch("case 1: break; default: break;")), [""; 0]);
        assert_eq!(
            marked(JavaCheck::DefaultNotLast, &method("int x = switch (a) { default -> 1; case 1 -> 2; };")),
            [""; 0]
        );
    }

    #[test]
    fn labels_among_the_cases() {
        let switch = |body: &str| method(&format!("switch (a) {{ {body} }}"));
        assert_eq!(
            marked(JavaCheck::TextLabel, &switch("case 1: case2: break; case 3: { in: for (;;) {} }")),
            ["case2"]
        );
        assert_eq!(marked(JavaCheck::TextLabel, &switch("case 1 -> { in: for (;;) {} }")), [""; 0]);
    }

    #[test]
    fn modifiers_in_their_order() {
        let fix = |text: &str| fixed(JavaCheck::Modifiers, &format!("class A {{ {text} }}"));
        let is = |text: &str| Some(format!("class A {{ {text} }}"));
        assert_eq!(fix("static  public final int X = 1;"), is("|public  static final int X = 1;"));
        assert_eq!(fix("public @Deprecated void f() {}"), is("|@Deprecated public void f() {}"));
        assert_eq!(fix("static public @Nullable String f() {}"), is("|public static @Nullable String f() {}"));
        for kept in
            ["public @Nullable String f() {}", "static /* c */ public int a;", "@Deprecated public static int a;"]
        {
            assert_eq!(marked(JavaCheck::Modifiers, &format!("class A {{ {kept} }}")), [""; 0], "{kept}");
        }
    }

    #[test]
    fn ifs_change_places() {
        let swap = |text: &str| {
            let text = method(text);
            let edits = Syntax::new().java_swap_ifs(&text, text.find("else").unwrap() + 2)?;
            let mut out = text;
            edits.into_iter().rev().for_each(|(range, insert)| out.replace_range(range, &insert));
            Some(out)
        };
        assert_eq!(
            swap("if (a) b(); else if (c > 1) { d(); } else e();"),
            Some(method("if (c > 1) { d(); } else if (a) b(); else e();"))
        );
        assert_eq!(swap("if (a) { b(); } else { c(); }"), None);
        assert_eq!(swap("if (a) b(); else if (c) if (d) e();"), None, "the else would move to the inner if");
    }

    #[test]
    fn broken_code_is_left_alone() {
        assert_eq!(found("class A { void f() { a: for (;;) { break a } } }").len(), 0);
    }
}
