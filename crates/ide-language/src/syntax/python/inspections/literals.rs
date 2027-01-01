//! Lists and dictionaries filled right after they are made, and backslashes inside brackets.

use super::{Found, Source, has_child, has_comment, is_number};
use crate::syntax::rewrites::{children, is_word, operands};
use tree_sitter::Node;

/// `name = value` alone on its line, right in a block: the statement, its target and its value.
fn plain_assignment<'t>(statement: Node<'t>) -> Option<(Node<'t>, Node<'t>)> {
    let assignment = expression_of(statement).filter(|n| n.kind() == "assignment")?;
    if assignment.child_by_field_name("type").is_some() {
        return None;
    }
    Some((assignment.child_by_field_name("left")?, assignment.child_by_field_name("right")?))
}

/// The expression of a statement that shares its line with no other one.
fn expression_of(statement: Node) -> Option<Node> {
    let joined = |n: Option<Node>| n.is_some_and(|n| n.kind() == ";");
    let whole = statement.kind() == "expression_statement"
        && !statement.has_error()
        && !has_comment(statement)
        && !joined(statement.prev_sibling())
        && !joined(statement.next_sibling());
    match operands(statement)[..] {
        [only] if whole => Some(only),
        _ => None,
    }
}

/// Whether the variable `name` is read in `node`; members and keywords called like it are not.
fn mentions(source: &Source, node: Node, name: &str) -> bool {
    let named = match node.kind() {
        "identifier" => return source.of(node) == name,
        "attribute" => node.child_by_field_name("attribute"),
        "keyword_argument" => node.child_by_field_name("name"),
        _ => None,
    };
    children(node).into_iter().any(|c| Some(c) != named && mentions(source, c, name))
}

/// What the statements after `statement` add, as long as `added` reads them, and where the last of them ends.
fn followed(source: &Source, statement: Node, added: impl Fn(Node) -> Option<String>) -> (Vec<String>, usize) {
    let (mut out, mut last) = (Vec::new(), statement);
    while let Some(next) = last.next_sibling()
        && let Some(entry) = expression_of(next).and_then(&added)
        && source.text[last.end_byte()..next.start_byte()].trim().is_empty()
    {
        out.push(entry);
        last = next;
    }
    (out, last.end_byte())
}

fn in_block(statement: Node) -> bool {
    statement.parent().is_some_and(|p| matches!(p.kind(), "module" | "block"))
}

pub(super) fn lists(source: &Source, out: &mut Vec<Found>) {
    source.each(|statement| {
        if statement.kind() != "expression_statement" || !in_block(statement) {
            return;
        }
        let Some((target, list)) = plain_assignment(statement) else { return };
        if target.kind() != "identifier" || list.kind() != "list" {
            return;
        }
        let name = source.of(target);
        let (added, end) = followed(source, statement, |call| {
            let (function, arguments) = (call.child_by_field_name("function")?, call.child_by_field_name("arguments")?);
            if call.kind() != "call" || function.kind() != "attribute" || arguments.kind() != "argument_list" {
                return None;
            }
            let object = function.child_by_field_name("object")?;
            let appends = object.kind() == "identifier"
                && source.of(object) == name
                && source.of(function.child_by_field_name("attribute")?) == "append";
            let [item] = operands(arguments)[..] else { return None };
            // An item that reads the list needs what was appended before it.
            let plain = !matches!(item.kind(), "keyword_argument" | "list_splat" | "dictionary_splat")
                && !mentions(source, item, name);
            (appends && plain).then(|| source.of(item).to_owned())
        });
        if added.is_empty() {
            return;
        }
        let items: Vec<String> = operands(list).into_iter().map(|n| source.of(n).to_owned()).chain(added).collect();
        let edits = vec![(list.start_byte()..end, format!("[{}]", items.join(", ")))];
        out.push(
            Found::new(statement.byte_range(), "Multi-step list initialization can be replaced with a list literal")
                .fix("Replace with a list literal", edits),
        );
    });
}

pub(super) fn dictionaries(source: &Source, out: &mut Vec<Found>) {
    source.each(|statement| {
        if statement.kind() != "expression_statement" || !in_block(statement) {
            return;
        }
        let Some((target, dict)) = plain_assignment(statement) else { return };
        let literal = source.of(dict);
        if target.kind() != "identifier"
            || dict.kind() != "dictionary"
            || literal.contains('\n')
            || operands(dict).iter().any(|n| n.kind() != "pair")
            || literal[..literal.len() - 1].trim_end().ends_with(',')
        {
            return;
        }
        let name = source.of(target);
        let (added, end) = followed(source, statement, |assignment| {
            if assignment.kind() != "assignment" || assignment.child_by_field_name("type").is_some() {
                return None;
            }
            let (left, value) = (assignment.child_by_field_name("left")?, assignment.child_by_field_name("right")?);
            let object = left.child_by_field_name("value")?;
            let [_, _, key, _] = children(left)[..] else { return None };
            let same = left.kind() == "subscript" && object.kind() == "identifier" && source.of(object) == name;
            let constant = is_number(key)
                || matches!(key.kind(), "true" | "false" | "none")
                || key.kind() == "string" && !is_formatted(source, key);
            let plain = !matches!(value.kind(), "assignment" | "yield" | "expression_list" | "augmented_assignment")
                && !mentions(source, value, name);
            (same && constant && plain).then(|| format!("{}: {}", source.of(key), source.of(value)))
        });
        if added.is_empty() {
            return;
        }
        let inner = &literal[1..literal.len() - 1];
        let kept = inner.trim_end();
        let entries = added.join(", ");
        let dict = if kept.trim().is_empty() {
            format!("{{{entries}}}")
        } else {
            format!("{{{kept}, {entries}{}}}", &inner[kept.len()..])
        };
        out.push(
            Found::new(
                statement.start_byte()..end,
                "This dictionary creation could be rewritten as a dictionary literal",
            )
            .fix("Replace dictionary creation", vec![(statement.start_byte()..end, format!("{name} = {dict}"))]),
        );
    });
}

fn is_formatted(source: &Source, string: Node) -> bool {
    let text = source.of(string);
    let prefix = &text[..text.find(['"', '\'']).unwrap_or(0)];
    prefix.contains(['f', 'F', 't', 'T']) || has_child(string, "interpolation")
}

/// Whether what is on both sides of a removed line break would read as one word or number.
fn needs_space(before: Option<char>, after: Option<char>) -> bool {
    let (Some(before), Some(after)) = (before, after) else { return false };
    (is_word(before) && is_word(after))
        || (before == '.' && after.is_ascii_digit())
        || (before.is_ascii_digit() && after == '.')
}

/// A backslash at the end of a line inside brackets, which join their lines anyway.
pub(super) fn backslashes(source: &Source, out: &mut Vec<Found>) {
    let text = source.text;
    let mut literals = Vec::new();
    source.each(|node| {
        if matches!(node.kind(), "string" | "comment") {
            literals.push(node.byte_range());
        }
    });
    let mut literals = literals.into_iter().peekable();
    let (mut depth, mut at) = (0usize, 0);
    let bytes = text.as_bytes();
    while at < bytes.len() {
        while literals.next_if(|l| l.end <= at).is_some() {}
        if let Some(literal) = literals.peek().filter(|l| l.contains(&at)) {
            at = literal.end;
            continue;
        }
        match bytes[at] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            b'\\' if depth > 0 => {
                let rest = &text[at + 1..];
                if let Some(next) = rest.strip_prefix("\r\n").or_else(|| rest.strip_prefix('\n')) {
                    let next = next.trim_start_matches([' ', '\t']);
                    let end = text.len() - next.len();
                    let space = needs_space(text[..at].chars().next_back(), next.chars().next());
                    out.push(Found::new(at..at + 1, "Unnecessary backslash in the expression").fix(
                        "Remove unnecessary backslash in expression",
                        vec![(at..end, if space { " " } else { "" }.into())],
                    ));
                    at = end;
                    continue;
                }
            }
            _ => {}
        }
        at += 1;
    }
}

/// The set literal with the entries of `argument`, a list, tuple or set that has some.
fn set_literal(source: &Source, argument: Node) -> Option<String> {
    let mut literal = argument;
    while literal.kind() == "parenthesized_expression" {
        let [inner] = operands(literal)[..] else { return None };
        literal = inner;
    }
    let supported =
        matches!(literal.kind(), "list" | "set") && literal.id() == argument.id() || literal.kind() == "tuple";
    let text = source.of(literal);
    if !supported || operands(literal).is_empty() || !text.starts_with(['[', '(', '{']) {
        return None;
    }
    let content = &text[1..text.len() - 1];
    let content =
        if literal.kind() == "tuple" { content.trim_end().strip_suffix(',').unwrap_or(content) } else { content };
    Some(format!("{{{content}}}"))
}

/// `set([1, 2])`, which is `{1, 2}`.
pub(super) fn set_calls(source: &Source, out: &mut Vec<Found>) {
    source.each(|call| {
        let called = call.child_by_field_name("function").filter(|_| call.kind() == "call");
        if called.is_none_or(|f| f.kind() != "identifier" || source.of(f) != "set") || call.has_error() {
            return;
        }
        let Some(arguments) = call.child_by_field_name("arguments").filter(|a| a.kind() == "argument_list") else {
            return;
        };
        let [argument] = operands(arguments)[..] else { return };
        let Some(literal) = set_literal(source, argument).filter(|_| !has_comment(call)) else { return };
        if source.names().contains("set") {
            return;
        }
        let found = Found::new(call.byte_range(), "Function call can be replaced with set literal");
        // `{{` in an f-string is a brace of its text.
        let gap = if source.text[..call.start_byte()].ends_with('{') { " " } else { "" };
        out.push(if source.of(call).contains('\n') {
            found
        } else {
            found.fix("Replace function call with set literal", vec![(call.byte_range(), format!("{gap}{literal}"))])
        });
    });
}
