//! Convert a comprehension to a `for` loop, and a loop that fills a new collection to a comprehension.

use super::{has_comment, operand_text, starts_its_line};
use crate::syntax::python::intentions::{PythonIntention, each, indent_at, line_end, line_start, slice};
use crate::syntax::rewrites::{ancestors, child_of_kind, children, is_blank, is_word, operands, rewrite};
use tree_sitter::Node;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    List,
    Set,
    Dictionary,
}

fn kind_of(comprehension: Node) -> Option<Kind> {
    Some(match comprehension.kind() {
        "list_comprehension" => Kind::List,
        "set_comprehension" => Kind::Set,
        "dictionary_comprehension" => Kind::Dictionary,
        _ => return None,
    })
}

fn replaced(title: &str, range: std::ops::Range<usize>, insert: String) -> PythonIntention {
    let start = range.start;
    let mut done = rewrite(title, vec![(range, insert)], start);
    done.select = start..start;
    done
}

// Convert list / set / dictionary comprehension to for loop.

pub(super) fn to_loop(sides: &[Node], text: &str, at: usize, unit: &str) -> Option<PythonIntention> {
    let around = |n: &Node| kind_of(*n).is_some() && n.start_byte() <= at && at <= n.end_byte();
    let comprehension = sides
        .iter()
        .filter_map(|side| ancestors(*side).filter(around).last())
        .min_by_key(|n| (n.start_byte(), std::cmp::Reverse(n.end_byte())))?;
    let kind = kind_of(comprehension)?;
    let statement = comprehension.parent().filter(|p| p.kind() == "assignment")?;
    let name = statement.child_by_field_name("left")?;
    if statement.child_by_field_name("right")? != comprehension
        || statement.child_by_field_name("type").is_some()
        || statement.parent().is_none_or(|p| p.kind() != "expression_statement")
        || !matches!(name.kind(), "identifier" | "attribute" | "subscript")
        || statement.has_error()
        || has_comment(statement, statement.byte_range())
        // `items = [x for x in items]` reads the old list, which `items = []` would drop first.
        || reads(comprehension, name, text)
        || !starts_its_line(text, statement)
    {
        return None;
    }
    let end = line_end(text, statement.end_byte());
    let trailing = text[statement.end_byte()..end].trim();
    if !trailing.is_empty() && !trailing.starts_with('#') {
        return None;
    }
    let operand = |from: Node, to: Node| operand_text(text, comprehension, from.start_byte()..to.end_byte());
    let target = slice(text, name);
    let parts = operands(comprehension);
    let (element, clauses) = parts.split_first()?;
    let own = |field: &str| element.child_by_field_name(field).map(|n| operand(n, n));
    let (title, empty, fill) = match kind {
        // `[*x for x in items]` would add `x` as one item.
        _ if matches!(element.kind(), "list_splat" | "dictionary_splat") => return None,
        Kind::List => (
            "Convert list comprehension to for loop",
            "[]",
            format!("{target}.append({})", operand(*element, *element)),
        ),
        // `set = set()` reads the name before it is bound.
        Kind::Set if target == "set" => return None,
        Kind::Set => {
            ("Convert set comprehension to for loop", "set()", format!("{target}.add({})", operand(*element, *element)))
        }
        Kind::Dictionary => (
            "Convert dictionary comprehension to for loop",
            "{}",
            format!("{target}[{}] = {}", own("key")?, own("value")?),
        ),
    };
    let mut level = indent_at(text, statement.start_byte()).to_owned();
    let mut lines = vec![format!("{target} = {empty}{}{trailing}", if trailing.is_empty() { "" } else { "  " })];
    for clause in clauses {
        let header = match clause.kind() {
            "for_in_clause" if child_of_kind(*clause, "async").is_none() => {
                let sources: Vec<Node> = {
                    let mut cursor = clause.walk();
                    clause.children_by_field_name("right", &mut cursor).collect()
                };
                let left = clause.child_by_field_name("left")?;
                format!("for {} in {}:", operand(left, left), operand(*sources.first()?, *sources.last()?))
            }
            "if_clause" => {
                let condition = *operands(*clause).first()?;
                format!("if {}:", operand(condition, condition))
            }
            _ => return None,
        };
        lines.push(format!("{level}{header}"));
        level.push_str(unit);
    }
    lines.push(format!("{level}{fill}"));
    Some(replaced(title, statement.start_byte()..end, lines.join("\n")))
}

/// Whether the code in `node` reads `target`; the name of an attribute or argument is something else.
fn reads(node: Node, target: Node, text: &str) -> bool {
    let own = slice(text, target);
    let mut found = false;
    each(node, &mut |n| {
        let field = |name: &str| n.parent().and_then(|p| p.child_by_field_name(name)) == Some(n);
        let parent = n.parent().map(|p| p.kind());
        let named = (parent == Some("attribute") && field("attribute"))
            || (parent == Some("keyword_argument") && field("name"));
        found |= n.kind() == target.kind() && slice(text, n) == own && !named;
        !found
    });
    found
}

// Convert to list / set / dict comprehension.

/// What `name = []`, `name = set()` or `name = {}` starts.
fn fresh<'t>(statement: Node<'t>, text: &str) -> Option<(Node<'t>, Kind)> {
    let [assignment] = operands(statement)[..] else { return None };
    if statement.kind() != "expression_statement" || statement.has_error() || assignment.kind() != "assignment" {
        return None;
    }
    let (name, value) = (assignment.child_by_field_name("left")?, assignment.child_by_field_name("right")?);
    if name.kind() != "identifier"
        || assignment.child_by_field_name("type").is_some()
        || has_comment(statement, statement.byte_range())
    {
        return None;
    }
    let kind = match value.kind() {
        "list" if operands(value).is_empty() => Kind::List,
        "dictionary" if operands(value).is_empty() => Kind::Dictionary,
        "call" if slice(text, value.child_by_field_name("function")?) == "set" => {
            let arguments = value.child_by_field_name("arguments").filter(|a| a.kind() == "argument_list")?;
            operands(arguments).is_empty().then_some(Kind::Set)?
        }
        _ => return None,
    };
    Some((name, kind))
}

/// `node` as a clause or an item takes it: on one line and without the collection being filled.
fn usable<'a>(node: Node, name: Node, text: &'a str) -> Option<&'a str> {
    let own = slice(text, node);
    (!own.contains('\n') && !reads(node, name, text)).then_some(own)
}

/// Bare, these would take the rest of the comprehension with them.
fn is_loose(node: Node) -> bool {
    matches!(node.kind(), "conditional_expression" | "lambda" | "named_expression")
}

/// The names of a loop's target, which may only be names.
fn target_names<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) -> bool {
    match node.kind() {
        "identifier" => {
            out.push(node);
            true
        }
        "pattern_list"
        | "tuple_pattern"
        | "list_pattern"
        | "expression_list"
        | "tuple"
        | "list"
        | "parenthesized_expression" => operands(node).into_iter().all(|n| target_names(n, out)),
        _ => false,
    }
}

/// The one statement in the body of `statement`, below a header on one line that ends with its colon.
fn only_statement<'t>(statement: Node<'t>, body: Node<'t>, text: &str) -> Option<Node<'t>> {
    let [inner] = operands(body)[..] else { return None };
    let header = line_end(text, statement.start_byte());
    let colon = text[statement.start_byte()..header].trim_end().ends_with(':');
    (colon && inner.start_byte() > header && !text[inner.end_byte()..line_end(text, inner.end_byte())].contains(';'))
        .then_some(inner)
}

/// The item the innermost statement adds to the collection `name`.
fn item(statement: Node, name: Node, kind: Kind, text: &str) -> Option<String> {
    let [expression] = operands(statement)[..] else { return None };
    if statement.kind() != "expression_statement" {
        return None;
    }
    if kind == Kind::Dictionary {
        let left = expression.child_by_field_name("left").filter(|_| expression.kind() == "assignment")?;
        let object = left.child_by_field_name("value").filter(|_| left.kind() == "subscript")?;
        let [_, _, key, _] = children(left)[..] else { return None };
        let value = expression.child_by_field_name("right").filter(|v| v.kind() != "assignment")?;
        let plain = slice(text, object) == slice(text, name)
            && expression.child_by_field_name("type").is_none()
            && !matches!(value.kind(), "expression_list" | "pattern_list")
            && key.kind() != "slice";
        return plain.then_some(format!("{}: {}", usable(key, name, text)?, usable(value, name, text)?));
    }
    let function = expression.child_by_field_name("function").filter(|_| expression.kind() == "call")?;
    let arguments = expression.child_by_field_name("arguments").filter(|a| a.kind() == "argument_list")?;
    let object = function.child_by_field_name("object").filter(|_| function.kind() == "attribute")?;
    let method = slice(text, function.child_by_field_name("attribute")?);
    let [_, argument, _] = children(arguments)[..] else { return None };
    let fills = slice(text, object) == slice(text, name)
        && method == if kind == Kind::List { "append" } else { "add" }
        && !matches!(argument.kind(), "keyword_argument" | "list_splat" | "dictionary_splat");
    if !fills {
        return None;
    }
    usable(argument, name, text).map(str::to_owned)
}

/// The clauses and the item of the nested `for` and `if` statements, and the names the loops bind.
fn chain<'t>(
    statement: Node<'t>,
    name: Node,
    kind: Kind,
    text: &str,
    clauses: &mut Vec<String>,
    bound: &mut Vec<Node<'t>>,
) -> Option<String> {
    let header = |node: Node| usable(node, name, text).filter(|_| !is_loose(node));
    let body = match statement.kind() {
        "for_statement" => {
            let (left, right) = (statement.child_by_field_name("left")?, statement.child_by_field_name("right")?);
            let from = bound.len();
            let several = right.kind() == "expression_list";
            let plain = target_names(left, bound) && bound[from..].iter().all(|n| slice(text, *n) != slice(text, name));
            if !plain
                || several
                || child_of_kind(statement, "async").is_some()
                || statement.child_by_field_name("alternative").is_some()
                || slice(text, left).contains(['\n', '\\'])
            {
                return None;
            }
            clauses.push(format!("for {} in {}", slice(text, left), header(right)?));
            statement.child_by_field_name("body")?
        }
        "if_statement" => {
            if statement.child_by_field_name("alternative").is_some() {
                return None;
            }
            clauses.push(format!("if {}", header(statement.child_by_field_name("condition")?)?));
            statement.child_by_field_name("consequence")?
        }
        _ => return item(statement, name, kind, text),
    };
    chain(only_statement(statement, body, text)?, name, kind, text, clauses, bound)
}

/// Whether `name` is a word of `text`.
fn has_word(text: &str, name: &str) -> bool {
    // A combining mark goes on with the letter before it.
    let is_word = |c: char| is_word(c) || ('\u{300}'..='\u{36f}').contains(&c);
    text.match_indices(name).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(is_word)
            && !text[at + name.len()..].chars().next().is_some_and(is_word)
    })
}

fn comprehension(statement: Node, text: &str) -> Option<PythonIntention> {
    // Comments, `yield` and `:=` have no place in the new expression, or another meaning there.
    let mut blocked = statement.has_error();
    each(statement, &mut |n| {
        blocked |= matches!(n.kind(), "comment" | "named_expression" | "yield");
        !blocked
    });
    let start = statement.prev_sibling()?;
    let (name, kind) = fresh(start, text)?;
    let first = line_start(text, start.start_byte());
    let own = line_start(text, statement.start_byte());
    // A class body's comprehension would not see the names of the class.
    let in_class = ancestors(statement)
        .skip(1)
        .find(|n| matches!(n.kind(), "function_definition" | "lambda" | "class_definition"))
        .is_some_and(|n| n.kind() == "class_definition");
    if blocked
        || in_class
        || !starts_its_line(text, start)
        || !starts_its_line(text, statement)
        || line_end(text, start.start_byte()) + 1 != own
        || !is_blank(text[start.end_byte()..own].trim_end_matches(['\r', '\n']))
        || text[first..start.start_byte()] != text[own..statement.start_byte()]
    {
        return None;
    }
    let (mut clauses, mut bound) = (Vec::new(), Vec::new());
    let item = chain(statement, name, kind, text, &mut clauses, &mut bound)?;
    let end = line_end(text, statement.end_byte());
    if !is_blank(text[statement.end_byte()..end].trim_end_matches('\r')) {
        return None;
    }
    // The names of the loop end with a comprehension.
    if bound.iter().any(|n| has_word(&text[end..], slice(text, *n))) {
        return None;
    }
    let (title, open, close) = match kind {
        Kind::List => ("Convert to list comprehension", '[', ']'),
        Kind::Set => ("Convert to set comprehension", '{', '}'),
        Kind::Dictionary => ("Convert to dict comprehension", '{', '}'),
    };
    let insert = format!("{} = {open}{item} {}{close}", slice(text, name), clauses.join(" "));
    Some(replaced(title, start.start_byte()..end, insert))
}

pub(super) fn from_loop(sides: &[Node], text: &str, at: usize) -> Option<PythonIntention> {
    let around = |n: &Node| n.kind() == "for_statement" && n.start_byte() <= at && at <= line_end(text, n.end_byte());
    let mut loops: Vec<Node> = sides.iter().flat_map(|side| ancestors(*side).filter(around)).collect();
    loops.sort_by_key(|n| n.byte_range().len());
    loops.into_iter().find_map(|n| comprehension(n, text))
}
