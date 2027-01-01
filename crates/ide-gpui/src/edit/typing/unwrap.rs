//! Code › Unwrap/Remove: puts the body the caret is in in place of the `if`, loop, `try` or `with` around it; in an
//! `else` or a `catch` that branch stays. Works on the nodes around the caret, so in every language with a grammar.

use crate::edit::actions::{Out, Sel, apply, line_end, line_start};
use crate::edit::editor::DocView;
use crate::edit::literals::{Kind, literal_at};
use crate::ui::chooser::{Item, Picked};
use crate::ui::prompt::Level;
use gpui_kit::component::input::{RangeDecoration, RangeDecorationStyle};
use gpui_kit::*;
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;
use tree_sitter::Node;

#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    /// The keyword of the statement that goes: `if`, `else`, `for`.
    pub label: String,
    /// The statement, and the part of it that stays.
    pub target: Range<usize>,
    pub retained: Option<Range<usize>>,
    pub range: Range<usize>,
    pub insert: String,
}

impl Choice {
    /// The edit; the caret keeps its place in the body.
    pub fn out(self, text: &str, caret: usize) -> Out {
        let kept = self.retained.filter(|r| r.contains(&caret) || r.end == caret);
        let at = kept.map_or(0, |r| {
            // The same character of the same line: only indentation differs.
            let count = |t: &str| t.chars().filter(|c| !c.is_whitespace()).count();
            // The `(` that a value got comes before it.
            let added = usize::from(count(&self.insert) > count(&text[r.clone()]) && self.insert.starts_with('('));
            let solid = count(&text[r.start..caret]) + added;
            let mut left = solid;
            let ends = self.insert.char_indices().filter(|(_, c)| !c.is_whitespace());
            let start = self.insert.len() - self.insert.trim_start().len();
            ends.map(|(i, c)| i + c.len_utf8())
                .find(|_| {
                    left = left.saturating_sub(1);
                    left == 0
                })
                .filter(|_| solid > 0)
                .unwrap_or(start)
        });
        Out { sels: vec![Sel::caret(self.range.start + at)], edits: vec![(self.range, self.insert)] }
    }
}

fn is_statement(kind: &str) -> bool {
    matches!(
        kind,
        "if_statement"
            | "if_expression"
            | "if_let_expression"
            | "for_statement"
            | "for_in_statement"
            | "for_of_statement"
            | "enhanced_for_statement"
            | "foreach_statement"
            | "for_range_loop"
            | "range_based_for_statement"
            | "for_expression"
            | "while_statement"
            | "while_expression"
            | "while_let_expression"
            | "do_statement"
            | "loop_expression"
            | "try_statement"
            | "try_with_resources_statement"
            | "with_statement"
            | "synchronized_statement"
            | "unsafe_block"
            | "lock_statement"
            | "using_statement"
    )
}

fn clause(kind: &str, language: &str) -> Option<&'static str> {
    Some(match kind {
        "catch_block" if language == "swift" => "catch",
        "else_clause" => "else",
        "elif_clause" => "elif",
        "else_if_clause" => "else if",
        "catch_clause" => "catch",
        "except_clause" => "except",
        "finally_clause" => "finally",
        _ => return None,
    })
}

fn field(node: Node) -> Option<&'static str> {
    let parent = node.parent()?;
    let mut cursor = parent.walk();
    let mut more = cursor.goto_first_child();
    while more {
        if cursor.node() == node {
            return cursor.field_name();
        }
        more = cursor.goto_next_sibling();
    }
    None
}

/// Whether `node` is a body of its parent, not its condition or header.
fn is_body(node: Node) -> bool {
    match field(node) {
        Some(
            "condition" | "left" | "right" | "value" | "pattern" | "initializer" | "update" | "resources"
            | "parameters" | "type" | "name",
        ) => false,
        Some("consequence" | "alternative" | "body") => true,
        _ => ["block", "body", "statement", "compound", "suite"].iter().any(|k| node.kind().contains(k)),
    }
}

struct Line<'t> {
    text: &'t str,
    /// The line starts in a multi-line string: its indentation is part of the value.
    in_string: bool,
    /// Text after the opening brace (`{ // why`) has no indentation of its own.
    inline: bool,
}

/// The text of `body` without its braces, indented by `base`, and the range that stays.
fn unwrap_body(text: &str, root: Node, body: Range<usize>, base: &str) -> (String, Option<Range<usize>>) {
    let (mut from, mut to) = (body.start, body.end);
    if text[from..to].starts_with('{') && text[from..to].ends_with('}') && to - from > 1 {
        (from, to) = (from + 1, to - 1);
    }
    let first = line_start(text, from);
    let inline = !text[first..from].trim().is_empty();
    if !inline {
        from = first;
    }
    let in_string = |break_at: usize| literal_at(root, break_at).is_some_and(|(_, kind)| kind == Kind::String);
    let raw = &text[from..to];
    let mut lines = Vec::new();
    let mut at = from;
    for (i, line) in raw.split('\n').enumerate() {
        let end = at + line.len();
        let goes_on = end < to && in_string(end);
        lines.push(Line {
            text: if goes_on { line } else { line.trim_end() },
            in_string: i > 0 && in_string(at - 1),
            inline: inline && i == 0,
        });
        at = end + 1;
    }
    let blank = |l: &Line| l.text.trim().is_empty();
    let Some(first) = lines.iter().position(|l| !blank(l)) else { return (String::new(), None) };
    let last = lines.iter().rposition(|l| !blank(l)).unwrap_or(first);
    let lines = &lines[first..=last];
    let indented = lines.iter().filter(|l| !blank(l) && !l.in_string && !l.inline);
    let strip = indented.map(|l| l.text.len() - l.text.trim_start_matches([' ', '\t']).len()).min().unwrap_or(0);
    let out: Vec<String> = lines
        .iter()
        .map(|l| match l {
            l if l.in_string => l.text.to_owned(),
            l if blank(l) => String::new(),
            l if l.inline => format!("{base}{}", l.text.trim_start()),
            l => format!("{base}{}", &l.text[strip..]),
        })
        .collect();
    let retained = from + raw.len() - raw.trim_start().len()..from + raw.trim_end().len();
    (out.join("\n"), Some(retained))
}

/// The last character before `at` that is not blank, `;` or in a comment.
fn code_before(text: &str, root: Node, mut at: usize) -> Option<usize> {
    while let Some((i, c)) = text[..at].char_indices().next_back() {
        at = i;
        if c.is_whitespace() || c == ';' {
            continue;
        }
        match literal_at(root, i) {
            Some((comment, Kind::Comment)) => at = comment.start_byte(),
            _ => return Some(i),
        }
    }
    None
}

/// The first such character from `at` on.
fn code_after(text: &str, root: Node, mut at: usize) -> Option<usize> {
    while let Some(c) = text[at..].chars().next() {
        if c.is_whitespace() || c == ';' {
            at += c.len_utf8();
            continue;
        }
        match literal_at(root, at) {
            Some((comment, Kind::Comment)) => at = comment.end_byte().max(at + 1),
            _ => return Some(at),
        }
    }
    None
}

/// The block around `body`, which the Swift grammar gives without its braces and the comments next to them. `None` when
/// what is around `body` is no block.
fn swift_block(text: &str, root: Node, body: Node) -> Option<Range<usize>> {
    let from = code_before(text, root, body.start_byte())?;
    let to = code_after(text, root, body.end_byte())?;
    (text[from..].starts_with('{') && text[to..].starts_with('}')).then_some(from..to + 1)
}

/// What the parent of a statement takes in its place: any statements, a single one or a block, or a value.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    List,
    Body,
    Value,
}

fn place(target: Node, language: &str) -> Place {
    let Some(parent) = target.parent() else { return Place::List };
    let kind = parent.kind();
    let control =
        is_statement(kind) || clause(kind, language).is_some() || matches!(kind, "do_while_statement" | "when_entry");
    if control && field(target) != Some("condition") {
        return Place::Body;
    }
    // Anywhere but in a list of statements a Kotlin `if` or `try` and a Swift `if` are values.
    let value = match language {
        "kotlin" => !matches!(
            kind,
            "block" | "lambda_literal" | "source_file" | "labeled_expression" | "annotated_expression" | "ERROR"
        ),
        "swift" => !matches!(kind, "statements" | "source_file" | "ERROR"),
        _ => field(target) == Some("value"),
    };
    if value { Place::Value } else { Place::List }
}

/// Kotlin nodes where a value needs no parentheses, whatever its operators are.
fn is_whole_value(kind: &str) -> bool {
    matches!(
        kind,
        "property_declaration"
            | "assignment"
            | "function_body"
            | "return_expression"
            | "throw_expression"
            | "value_argument"
            | "parenthesized_expression"
    )
}

/// The loop whose header is all of `line`: the Kotlin grammar does not see its body on the next line.
fn loop_header(line: &str) -> Option<&str> {
    static LOOP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?:\w+@\s*)?(for|while)\s*\(").expect("a valid pattern"));
    let found = LOOP.captures(line)?;
    let open = found.get(0)?.end() - 1;
    let mut depth = 0;
    for (i, c) in line[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 1 => {
                return line[open + i + 1..].trim().is_empty().then(|| found.get(1))?.map(|m| m.as_str());
            }
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Whether all of `tail` is a comment that takes the rest of the line.
fn is_trailing_comment(tail: &str) -> bool {
    static COMMENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?://.*|/\*(?:[^*]|\*+[^*/])*\*+/\s*)$").expect("a valid pattern"));
    COMMENT.is_match(tail)
}

/// Whether a Swift statement has no value; an `if` or `switch` may have one.
fn swift_has_no_value(statement: &str) -> bool {
    static NO_VALUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:throw|return|break|continue|fallthrough|for|while|repeat|do|guard|defer)\b")
            .expect("a valid pattern")
    });
    NO_VALUE.is_match(statement)
}

/// Where the label before the Swift statement at `at` starts, unless `inner`, the only one left, can have it.
fn swift_label(text: &str, root: Node, from: usize, at: usize, inner: Option<&str>) -> Option<usize> {
    static LABEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{L}_][\p{L}\p{N}_]*\s*:\s*$").expect("a valid pattern"));
    static LABELLED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:for|while|repeat|if|switch|do)\b").expect("a valid pattern"));
    let start = from + LABEL.find(&text[from..at])?.start();
    (literal_at(root, start).is_none() && !inner.is_some_and(|i| LABELLED.is_match(i))).then_some(start)
}

/// The place of a body in the text, with its braces, and its only statement.
struct Body<'t> {
    range: Range<usize>,
    statement: Option<Node<'t>>,
}

fn body_of<'t>(text: &str, root: Node, node: Node<'t>, language: &str) -> Option<Body<'t>> {
    let mut cursor = node.walk();
    let mut statements = node.named_children(&mut cursor);
    if language == "swift" && node.kind() == "statements" {
        let range = swift_block(text, root, node)?;
        let alone = |s: &Node| {
            code_before(text, root, s.start_byte()) == Some(range.start)
                && code_after(text, root, s.end_byte()) == Some(range.end - 1)
        };
        let statement = statements.find(|s| !s.kind().contains("comment")).filter(alone);
        return Some(Body { range, statement });
    }
    let raw = &text[node.byte_range()];
    let inner = raw.strip_prefix('{').and_then(|r| r.strip_suffix('}')).unwrap_or(raw).trim();
    let statement = statements.next().filter(|s| text[s.byte_range()] == *inner && !s.kind().contains("comment"));
    Some(Body { range: node.byte_range(), statement })
}

/// `None` when the body can't take the place of the statement.
fn choice(text: &str, root: Node, label: String, target: Node, body: Node, language: &str) -> Option<Choice> {
    let Body { range: body, statement } = body_of(text, root, body, language)?;
    let node = target;
    let target = node.byte_range();
    let (first, last) = (line_start(text, target.start), line_end(text, target.end));
    let indent =
        &text[first..first + text[first..last].len() - text[first..last].trim_start_matches([' ', '\t']).len()];
    let tail = &text[target.end..last];
    let starts_line = text[first..target.start].trim().is_empty();
    let whole_lines = starts_line && tail.trim().is_empty();
    let raw = &text[body.clone()];
    // In the middle of a line (`} else if (…) {…}`) the branch stays a block with braces.
    let block = Choice {
        label: label.clone(),
        insert: raw.to_owned(),
        retained: Some(body.clone()),
        range: target.clone(),
        target: target.clone(),
    };
    let inline = |insert: String, retained: Option<Range<usize>>| {
        Some(Choice { label: label.clone(), insert, retained, range: target.clone(), target: target.clone() })
    };
    // Puts `insert` in the place of the statement from `from` on: the rest of the line must not end up in a comment
    // that ends the body.
    let swift = language == "swift";
    let in_line = |insert: String, retained: Option<Range<usize>>, from: usize| {
        let comment = insert.rsplit('\n').next().is_some_and(|l| l.contains("//"));
        let more = comment && !tail.trim().is_empty() && !is_trailing_comment(tail);
        // Swift takes no `;` at the start of a line.
        let rest = tail.trim_start();
        let rest = rest.strip_prefix(';').unwrap_or(rest).trim_start();
        let to = target.end + if more && swift { tail.len() - rest.len() } else { 0 };
        let end = if more { format!("\n{indent}") } else { String::new() };
        Some(Choice {
            label: label.clone(),
            insert: format!("{}{end}", insert.trim_start()),
            retained,
            range: from..to,
            target: target.clone(),
        })
    };
    if raw.len() > 1 && raw.starts_with('{') && raw.ends_with('}') {
        // In Kotlin braces that follow no keyword make a lambda, which nothing calls.
        let kotlin = language == "kotlin";
        let inner = raw[1..raw.len() - 1].trim();
        let declares = |n: &Node| n.kind().contains("declaration") || n.kind().contains("function");
        let mut place = place(node, language);
        let above = (kotlin && place == Place::List && starts_line && first > 0)
            .then(|| loop_header(&text[line_start(text, first - 1)..first - 1]))
            .flatten();
        if above.is_some() {
            place = Place::Body;
        }
        match place {
            Place::Value if kotlin => {
                let value = statement.filter(|s| {
                    let kind = s.kind();
                    !kind.contains("assignment") && !kind.contains("declaration") && !kind.ends_with("_statement")
                });
                value?;
                let (insert, retained) = unwrap_body(text, root, body, indent);
                let value = insert.trim_start();
                let word = value.chars().all(|c| c.is_alphanumeric() || c == '_');
                let whole = word || node.parent().is_some_and(|p| is_whole_value(p.kind()));
                return inline(if whole { value.to_owned() } else { format!("({value})") }, retained);
            }
            Place::Value if swift => {
                let alone = statement.filter(|s| {
                    let kind = s.kind();
                    !(kind.contains("assignment") || kind.contains("declaration"))
                        && !swift_has_no_value(&text[s.byte_range()])
                });
                alone?;
                let (insert, retained) = unwrap_body(text, root, body, indent);
                return in_line(insert, retained, target.start);
            }
            Place::Body if swift => return Some(block),
            // Without braces only the first statement would belong to the loop or branch around, and an `else` after
            // it could go to another `if`.
            Place::Body => {
                let alone = statement.is_some_and(|s| !is_statement(inner_kind(s)) && !declares(&s));
                if !(alone && whole_lines) {
                    // The `while (…)` line may also end a `do`, and what follows that is no block.
                    return (above != Some("while")).then_some(block);
                }
            }
            Place::Value if statement.is_none() || inner.ends_with(';') => return Some(block),
            Place::List if (kotlin || swift) && !whole_lines => {
                let (insert, retained) = unwrap_body(text, root, body, indent);
                let from = node.parent().map_or(0, |p| p.start_byte());
                let only = statement.map(|s| &text[s.byte_range()]);
                let label = swift.then(|| swift_label(text, root, from, target.start, only)).flatten();
                return in_line(insert, retained, label.unwrap_or(target.start));
            }
            _ => {}
        }
    }
    if !whole_lines {
        return Some(block);
    }
    let (insert, retained) = unwrap_body(text, root, body, indent);
    // With an empty body the lines of the statement go.
    let range = match retained {
        None if last < text.len() => first..last + 1,
        None => first.saturating_sub(1)..last,
        Some(_) => first..last,
    };
    Some(Choice { label, target, retained, range, insert })
}

/// The kind of a statement; of the expression in an `expression_statement`, as Rust's `if` is.
fn inner_kind(node: Node) -> &'static str {
    let expression = (node.kind() == "expression_statement").then(|| node.named_child(0)).flatten();
    expression.map_or(node.kind(), |n| n.kind())
}

/// The statements around `at` that can go, the innermost first.
pub fn choices(text: &str, root: Node, at: usize, language: &str) -> Vec<Choice> {
    let mut out: Vec<Choice> = Vec::new();
    let Some(mut child) = root.named_descendant_for_byte_range(at, at) else { return out };
    while let Some(node) = child.parent() {
        let body = std::mem::replace(&mut child, node);
        let clause = clause(node.kind(), language);
        let branch = self::clause(body.kind(), language).is_some();
        if clause.is_none() && !is_statement(node.kind()) || branch || !is_body(body) {
            continue;
        }
        let statement = |n: &Node| is_statement(n.kind());
        let target = match clause {
            // The whole statement goes, not only this branch.
            Some(_) => std::iter::successors(node.parent(), |n| n.parent()).find(statement),
            None => Some(node),
        };
        let Some(target) = target else { continue };
        let label = match clause {
            Some(word) => word.to_owned(),
            None if field(body) == Some("alternative") => "else".to_owned(),
            // The Swift grammar has no fields for the branches.
            None if language == "swift"
                && text[node.start_byte()..body.start_byte()]
                    .trim_end()
                    .trim_end_matches('{')
                    .trim_end()
                    .ends_with("else") =>
            {
                "else".to_owned()
            }
            None => {
                let word: String =
                    text[target.byte_range()].chars().take_while(|c| c.is_ascii_alphabetic() || *c == '_').collect();
                if word.is_empty() { node.kind().split('_').next().unwrap_or_default().to_owned() } else { word }
            }
        };
        if !out.iter().any(|c| c.target == target.byte_range() && c.label == label) {
            out.extend(choice(text, root, label, target, body, language));
        }
    }
    out
}

/// Unwrap/Remove: the only statement goes at once, of several the user picks one while the editor marks what goes.
pub fn run(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    if view.read_only {
        return;
    }
    let (text, caret) = {
        let s = view.state.read(cx);
        (s.text().to_string(), s.cursor())
    };
    let found = crate::edit::typing::smartkeys::parsed(&view.language, &text, |root| {
        Some(choices(&text, root, caret, &view.language))
    });
    let Some(mut found) = found else {
        return view.say(Level::Info, "Unwrap/Remove is not available for this language".into(), cx);
    };
    match found.len() {
        0 => return view.say(Level::Info, "Nothing to unwrap here".into(), cx),
        1 => {
            let out = found.remove(0).out(&text, caret);
            return view.state.update(cx, |s, cx| apply(s, out, window, cx));
        }
        _ => {}
    }
    let label = |c: &Choice| Item::new(crate::app::locale::message("Unwrap '{label}'", "label", &c.label));
    let items = found.iter().map(label).collect();
    let bounds = view.state.read(cx).range_to_bounds(&(caret..caret));
    let anchor = bounds.map(|b| point(b.origin.x, b.origin.y + b.size.height));
    let (me, edits) = (cx.entity(), view.edits);
    window.defer(cx, move |window, cx| {
        let Some(ws) = crate::shell::workspace::Workspace::of_window(window, cx) else { return };
        let chooser = ws.read(cx).chooser().clone();
        chooser.update(cx, |c, cx| {
            let (view, options) = (me.clone(), found.clone());
            let pick = move |picked: Picked, window: &mut Window, cx: &mut App| {
                let Picked::Item(i) = picked else { return };
                view.update(cx, |v, cx| {
                    if v.edits == edits {
                        let out = options[i].clone().out(&text, caret);
                        v.state.update(cx, |s, cx| apply(s, out, window, cx));
                    }
                });
            };
            let title = "Choose the Statement to Unwrap/Remove";
            c.show(title, "", items, false, pick, window, cx);
            c.set_anchor(anchor, cx);
            let show = move |row: Option<usize>, cx: &mut App| {
                me.update(cx, |v, cx| mark(v, row.and_then(|i| found.get(i)), cx));
            };
            c.set_on_active(show, cx);
        });
    });
}

/// Marks in the editor what `choice` removes and what stays.
fn mark(view: &mut DocView, choice: Option<&Choice>, cx: &mut Context<DocView>) {
    let p = crate::ui::theme::palette(cx);
    let (gone, kept) = (p.diff_deleted_stripe.opacity(0.35), p.diff_inserted_stripe.opacity(0.35));
    let mark = |range, color| RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(color);
    let marks = choice.map_or_else(Vec::new, |c| {
        let stays = c.retained.clone().unwrap_or(c.target.end..c.target.end);
        [(c.target.start..stays.start, gone), (stays.clone(), kept), (stays.end..c.target.end, gone)]
            .into_iter()
            .filter(|(range, _)| !range.is_empty())
            .map(|(range, color)| mark(range, color))
            .collect()
    });
    view.decor.unwrap.set(marks, cx);
    cx.notify();
}

#[cfg(test)]
mod tests {
    use super::{Choice, choices};

    /// The choices at `|`, each with the text it leaves.
    fn at(language: &str, marked: &str) -> Vec<(String, String)> {
        let at = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let found: Vec<Choice> =
            crate::edit::typing::smartkeys::parsed(language, &text, |root| Some(choices(&text, root, at, language)))
                .unwrap();
        found
            .into_iter()
            .map(|c| {
                let mut new = text.clone();
                let label = c.label.clone();
                let out = c.out(&text, at);
                new.replace_range(out.edits[0].0.clone(), &out.edits[0].1);
                new.insert(out.sels[0].head, '|');
                (label, new)
            })
            .collect()
    }

    fn found(choices: &[(&str, &str)]) -> Vec<(String, String)> {
        choices.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
    }

    #[test]
    fn the_body_takes_the_place_of_the_statement() {
        assert_eq!(
            at("java", "class A { void f() {\n    if (a) {\n        foo();\n        b|ar();\n    }\n} }\n"),
            found(&[("if", "class A { void f() {\n    foo();\n    b|ar();\n} }\n")])
        );
        assert_eq!(at("javascript", "if (a) {\n  x();\n} else {\n  y|();\n}"), found(&[("else", "y|();")]));
        assert_eq!(
            at("python", "for x in xs:\n    try:\n        g|o(x)\n    except E:\n        pass\n"),
            found(&[("try", "for x in xs:\n    g|o(x)\n"), ("for", "try:\n    g|o(x)\nexcept E:\n    pass\n"),])
        );
        assert_eq!(at("python", "if a:\n    p()\nelif b:\n    |q()\n"), found(&[("elif", "|q()\n")]));
        assert_eq!(
            at("rust", "fn f() {\n    loop {\n        a|();\n    }\n}\n"),
            found(&[("loop", "fn f() {\n    a|();\n}\n")])
        );
    }

    #[test]
    fn swift_code_stays_valid() {
        let chain = "if a {\n    x()\n} else if b {\n    y|()\n} else {\n    z()\n}";
        assert_eq!(
            at("swift", chain),
            found(&[
                ("if", "if a {\n    x()\n} else {\n    y|()\n}"),
                ("else", "if b {\n    y|()\n} else {\n    z()\n}"),
            ])
        );
        for (marked, label, want) in [
            ("if a { x() }\nelse\nif b { y|() }", "if", "if a { x() }\nelse\n{ y|() }"),
            ("if a { // why {\n    /* } */\n    x|();\n    // end }\n}", "if", "// why {\n/* } */\nx|();\n// end }"),
            ("do {\n    try x|()\n} catch {\n    z()\n}", "do", "try x|()"),
            ("do {\n    try x()\n} catch let e as E {\n    y|(e)\n} catch {\n    z()\n}", "catch", "y|(e)"),
            ("xs.forEach { if $0 { x|(); y() } }", "if", "xs.forEach { x|(); y() }"),
            ("  outer: for x in xs { y|(x) }", "for", "  y|(x)"),
            ("let v = if a { |1 } else { 2 }", "if", "let v = |1"),
            ("a()\n// note:\nif b {\n    x|()\n} // why", "if", "a()\n// note:\nx|() // why"),
            ("if b {\n    x|() // c\n}; y()", "if", "x|() // c\ny()"),
        ] {
            let all = at("swift", marked);
            assert_eq!(all.first(), Some(&(label.to_owned(), want.to_owned())), "{marked}");
        }
        assert_eq!(at("swift", "let v = if a { 1 } else { throw |E() }"), []);
        let labelled = at("swift", "outer: for x in xs { for y in ys { if y { continue| outer } } }");
        let want = "outer: for y in ys { if y { continue| outer } }";
        assert_eq!(labelled.last(), Some(&("for".to_owned(), want.to_owned())));
    }

    #[test]
    fn a_branch_in_the_middle_of_a_line_keeps_its_braces_and_a_condition_has_none() {
        let found_java = at("java", "class A {{\nif (a) {\n    p();\n} else if (b) {\n    q|();\n}\n}}");
        assert_eq!(
            found_java,
            found(&[
                ("if", "class A {{\nif (a) {\n    p();\n} else {\n    q|();\n}\n}}"),
                ("else", "class A {{\nif (b) {\n    q|();\n}\n}}"),
            ])
        );
        assert_eq!(at("java", "class A {{\nif (a|b) {\n    p();\n}\n}}"), []);
    }

    #[test]
    fn an_empty_body_takes_the_lines_of_the_statement_along() {
        assert_eq!(at("javascript", "a();\nif (x) {|\n}\nb();\n"), found(&[("if", "a();\n|b();\n")]));
        assert_eq!(at("javascript", "a();\nif (x) {|\n}"), found(&[("if", "a();|")]));
    }

    #[test]
    fn text_after_the_opening_brace_does_not_set_the_indent() {
        for kept in ["// why", "foo();"] {
            assert_eq!(
                at("javascript", &format!("{{\n    if (x) {{ {kept}\n        a|();\n          b();\n    }}\n}}")),
                found(&[("if", &format!("{{\n    {kept}\n    a|();\n      b();\n}}"))])
            );
        }
        assert_eq!(at("javascript", "    if (x) { // wh|y\n    }"), found(&[("if", "    // wh|y")]));
    }

    #[test]
    fn the_lines_of_a_multi_line_string_stay() {
        let value = "\n        two  \n\n   \nzero\n        ";
        for (language, open, close, before, after) in [
            ("javascript", "const s = `", "`;", "", ""),
            ("java", "String s = \"\"\"", "\"\"\";", "class A { void f() {\n", "\n} }"),
            ("kotlin", "val s = \"\"\"", "\"\"\"", "fun f() {\n", "\n}"),
            ("php", "$s = \"", "\";", "<?php\n", "\n"),
        ] {
            let x = if language == "php" { "$x" } else { "x" };
            let from = format!(
                "{before}    if ({x}) {{\n        a|();\n        {open}{value}{close}\n        b();  \n    }}{after}"
            );
            let to = format!("{before}    a|();\n    {open}{value}{close}\n    b();{after}");
            assert_eq!(at(language, &from), found(&[("if", &to)]), "{language}");
        }
        assert_eq!(
            at("python", "if x:\n    s = f\"\"\"\n{y}\n\\n  a\\\n  end  \n{y}\"\"\"\n    b|()\n"),
            found(&[("if", "s = f\"\"\"\n{y}\n\\n  a\\\n  end  \n{y}\"\"\"\nb|()\n")])
        );
        assert_eq!(
            at("javascript", "if (x) {\n    s(`${\n      a\n    }\n  text`);\n    b|();\n}"),
            found(&[("if", "s(`${\n  a\n}\n  text`);\nb|();")])
        );
    }

    #[test]
    fn a_loop_without_braces_keeps_all_of_the_body() {
        for (body, left) in [
            ("{\n      a|();\n      b();\n    }", "{\n      a|();\n      b();\n    }"),
            ("{\n      if (r) a|();\n    }", "{\n      if (r) a|();\n    }"),
            ("{\n      int i = a|();\n    }", "{\n      int i = a|();\n    }"),
            ("{\n      a|();\n    }", "a|();"),
        ] {
            let around = |b: &str| format!("class A {{ void f() {{\n  for (T x : xs)\n    {b}\n  c();\n}} }}");
            let got = at("java", &around(&format!("if (x) {body}")));
            let choice = got.iter().find(|(label, new)| label == "if" && !new.contains("if (x)"));
            assert_eq!(choice.map(|(_, new)| new.as_str()), Some(around(left).as_str()), "{body}");
        }
    }

    #[test]
    fn a_kotlin_body_becomes_no_lambda() {
        for (from, to) in [
            (
                "fun f() {\n    if (x) {\n        a|()\n        b()\n    } // why\n}",
                Some("fun f() {\n    a|()\n    b() // why\n}"),
            ),
            ("fun f() { xs.forEach { x -> if (x) { a|(); b() } } }", Some("fun f() { xs.forEach { x -> a|(); b() } }")),
            ("fun f() {\nrun { if (x) {\n  a|() // why\n} }\n}", Some("fun f() {\nrun { a|() // why\n }\n}")),
            ("val v = if (x) { a| + b } else { 0 }", Some("val v = a| + b")),
            ("fun f() = if (x) { a| + b } else { 0 }", Some("fun f() = a| + b")),
            ("val v = 2 * if (x) { a| + b } else { 0 }", Some("val v = 2 * (a| + b)")),
            ("val v = if (x) { a|(); b } else { 0 }", None),
            ("fun f() = if (x) { n| += 1 } else { n -= 1 }", None),
            (
                "fun f() {\nfor (x in f(xs))\n  if (x) {\n    a|()\n    b()\n  }\n}",
                Some("fun f() {\nfor (x in f(xs))\n  {\n    a|()\n    b()\n  }\n}"),
            ),
            (
                "fun f() {\nfor (x in xs) f(x)\n  if (x) {\n    a|()\n    b()\n  }\n}",
                Some("fun f() {\nfor (x in xs) f(x)\n  a|()\n  b()\n}"),
            ),
        ] {
            let got = at("kotlin", from);
            let choice = got.iter().find(|(label, _)| label == "if").map(|(_, new)| new.as_str());
            assert_eq!(choice, to, "{from}");
        }
    }
}
