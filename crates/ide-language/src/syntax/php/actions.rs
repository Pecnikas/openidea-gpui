//! PhpStorm's intentions for list syntax, for concatenation and interpolation, and for the property at the caret.

use super::generate::{PhpClass, PhpProperty, class_node, class_of, insertion};
use super::quotes::{Char, double_quoted_escape, single_quoted, spelled};
use crate::syntax::IntentionStyle;
use crate::syntax::python::intentions::{each, slice};
use crate::syntax::rewrites::{Edit, Intention, all_children, ancestors, child_of_kind, rewrite, sides};
use tree_sitter::{Node, Tree};

pub(crate) fn find(tree: &Tree, text: &str, at: usize, style: &IntentionStyle) -> Vec<Intention> {
    let sides = sides(tree, at);
    let level: Option<f32> = style.php_level.as_deref().and_then(|l| l.parse().ok());
    let mut out = property_actions(tree, text, at, &style.unit, level);
    out.extend(list_syntax(&sides, at, level.is_some_and(|l| l < 7.1)));
    out.extend(concatenation(&sides, text, at).or_else(|| interpolation(&sides, text, at)));
    out
}

// Convert to short list syntax and back.

/// The opening and closing tokens of a destructuring pattern, the first being the keyword of a `list(…)`.
fn list_tokens(node: Node) -> Option<(Option<Node>, Node, Node)> {
    if node.kind() != "list_literal" || all_children(node).iter().any(|n| n.is_error() || n.is_missing()) {
        return None;
    }
    if let Some(keyword) = child_of_kind(node, "list") {
        return Some((Some(keyword), child_of_kind(node, "(")?, child_of_kind(node, ")")?));
    }
    Some((None, child_of_kind(node, "[")?, child_of_kind(node, "]")?))
}

/// Converts `node` and the patterns in it.
fn convert_list(node: Node, short: bool, edits: &mut Vec<Edit>) -> Option<()> {
    let (keyword, open, close) = list_tokens(node)?;
    match keyword {
        Some(keyword) if short => {
            // A comment may stand between the keyword and the parenthesis.
            let gap = keyword.next_sibling().map_or(open.start_byte(), |n| n.start_byte());
            edits.extend([
                (keyword.start_byte()..gap, String::new()),
                (open.byte_range(), "[".into()),
                (close.byte_range(), "]".into()),
            ]);
        }
        None if !short => edits.extend([(open.byte_range(), "list(".into()), (close.byte_range(), ")".into())]),
        _ => {}
    }
    for child in all_children(node) {
        let nested = if child.kind() == "by_ref" { child.named_child(0) } else { Some(child) };
        if let Some(nested) = nested.filter(|n| n.kind() == "list_literal") {
            convert_list(nested, short, edits)?;
        }
    }
    Some(())
}

fn list_syntax(sides: &[Node], at: usize, no_short: bool) -> Option<Intention> {
    let list = sides.iter().find_map(|side| {
        let list = ancestors(*side).find(|n| matches!(n.kind(), "list_literal" | "array_creation_expression"))?;
        let (_, open, _) = list_tokens(list)?;
        (list.start_byte() <= at && at <= open.end_byte()).then_some(list)
    })?;
    if list.parent()?.has_error() {
        return None;
    }
    let short = list_tokens(list)?.0.is_some();
    if short && no_short {
        return None;
    }
    let mut edits = Vec::new();
    // PHP rejects a target that mixes both, so a nested pattern converts with those around it.
    let outer = std::iter::successors(Some(list), |n| {
        let parent = n.parent().map(|p| if p.kind() == "by_ref" { p.parent().unwrap_or(p) } else { p });
        parent.filter(|p| matches!(p.kind(), "list_literal" | "array_creation_expression"))
    });
    let outer = outer.last()?;
    if outer.parent()?.has_error() {
        return None;
    }
    convert_list(outer, short, &mut edits)?;
    edits.sort_by_key(|(range, _)| range.start);
    let title = if short { "Convert to short list syntax" } else { "Convert to traditional list syntax" };
    Some(rewrite(title, edits, at))
}

// Convert concatenation to string interpolation and back.

const MAX_OPERANDS: usize = 100;

fn operator<'a>(node: Node, text: &'a str) -> Option<&'a str> {
    (node.kind() == "binary_expression").then(|| node.child_by_field_name("operator").map(|o| slice(text, o)))?
}

fn has_comment(node: Node) -> bool {
    let mut found = false;
    each(node, &mut |n| {
        found |= n.kind() == "comment";
        !found
    });
    found
}

/// Whether `node` is inside the quotes of another string.
fn in_string(node: Node) -> bool {
    ancestors(node).skip(1).any(|n| matches!(n.kind(), "encapsed_string" | "heredoc" | "shell_command_expression"))
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
}

fn is_name_part(c: char) -> bool {
    is_name_start(c) || c.is_ascii_digit()
}

enum Piece {
    Text(String),
    /// With the `$`.
    Variable(String),
}

/// The text of a string literal as it is written in double quotes; `None` when it has values in it.
fn double_quoted_text(source: &str) -> Option<String> {
    let quote = source.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let body = source.get(1..)?.strip_suffix(quote)?;
    if quote == '\'' {
        let chars = single_quoted(body)?;
        return Some((0..chars.len()).map(|k| spelled(&chars, k, '"')).collect());
    }
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        match (c, next) {
            ('\\', next) => {
                out.push(c);
                out.push(next?);
                chars.next();
            }
            ('$', Some(n)) if is_name_start(n) || n == '{' => return None,
            ('{', Some('$')) => return None,
            ('$', _) => out.push_str("\\$"),
            _ => out.push(c),
        }
    }
    Some(out)
}

/// Whether `text` ends in an octal, hexadecimal or Unicode escape that more characters could go on with.
fn ends_in_open_escape(text: &str) -> bool {
    let Some((before, escape)) = text.rsplit_once('\\') else { return false };
    let escaped = before.len() - before.trim_end_matches('\\').len();
    let hex = |s: &str| s.chars().all(|c| c.is_ascii_hexdigit());
    let octal = matches!(escape.len(), 1 | 2) && escape.chars().all(|c| matches!(c, '0'..='7'));
    let hexadecimal = escape.strip_prefix('x').is_some_and(|d| d.len() < 2 && hex(d));
    let unicode = escape.strip_prefix('u').is_some_and(|d| d.is_empty() || d.strip_prefix('{').is_some_and(hex));
    escaped % 2 == 0 && (octal || hexadecimal || unicode)
}

/// `pieces` as one string, with braces around the variables that would be read with what follows them.
fn interpolated(pieces: Vec<Piece>) -> Option<String> {
    let mut merged: Vec<Piece> = Vec::new();
    for piece in pieces {
        match (merged.last_mut(), piece) {
            (Some(Piece::Text(last)), Piece::Text(text)) => {
                if ends_in_open_escape(last) && text.starts_with(|c: char| c.is_ascii_hexdigit() || "{}".contains(c)) {
                    return None;
                }
                last.push_str(&text);
            }
            (_, piece) => merged.push(piece),
        }
    }
    let mut out = String::from("\"");
    for (i, piece) in merged.iter().enumerate() {
        match piece {
            Piece::Text(text) => out.push_str(text),
            Piece::Variable(name) => {
                let runs_on = match merged.get(i + 1) {
                    Some(Piece::Text(t)) => {
                        t.starts_with(is_name_part) || ["[", "->", "?->"].iter().any(|s| t.starts_with(s))
                    }
                    _ => false,
                };
                if runs_on || out.ends_with('{') {
                    out.push_str(&format!("{{{name}}}"));
                } else {
                    out.push_str(name);
                }
            }
        }
    }
    out.push('"');
    Some(out)
}

fn concatenation(sides: &[Node], text: &str, at: usize) -> Option<Intention> {
    let joins = |n: &Node| operator(*n, text) == Some(".");
    let mut chain = sides.iter().find_map(|side| ancestors(*side).find(joins))?;
    while let Some(parent) = chain.parent().filter(joins) {
        chain = parent;
    }
    let bracketed = chain.parent().is_some_and(|p| p.kind() == "parenthesized_expression");
    let lines = slice(text, chain).contains('\n');
    if bracketed || lines || chain.has_error() || has_comment(chain) || in_string(chain) {
        return None;
    }
    let mut operands = Vec::new();
    let mut first = chain;
    while joins(&first) {
        operands.push(first.child_by_field_name("right")?);
        first = first.child_by_field_name("left")?;
        if operands.len() >= MAX_OPERANDS {
            return None;
        }
    }
    operands.push(first);
    let mut pieces = Vec::new();
    for operand in operands.into_iter().rev() {
        let source = slice(text, operand);
        match operand.kind() {
            "variable_name" => pieces.push(Piece::Variable(source.to_owned())),
            "string" | "encapsed_string" => {
                let text = double_quoted_text(source)?;
                if !text.is_empty() {
                    pieces.push(Piece::Text(text));
                }
            }
            _ => return None,
        }
    }
    let edit = (chain.byte_range(), interpolated(pieces)?);
    Some(rewrite("Convert concatenation to string interpolation", vec![edit], at))
}

/// Whether a chain of `.` can stand in place of the string `node`.
fn takes_concatenation(node: Node, text: &str) -> bool {
    let Some(parent) = node.parent() else { return false };
    match parent.kind() {
        "binary_expression" => matches!(
            operator(parent, text).unwrap_or_default().to_ascii_lowercase().as_str(),
            "." | "=="
                | "!="
                | "<>"
                | "==="
                | "!=="
                | "<"
                | ">"
                | "<="
                | ">="
                | "<=>"
                | "&&"
                | "||"
                | "??"
                | "and"
                | "or"
                | "xor"
                | "&"
                | "^"
                | "|"
        ),
        "subscript_expression" | "member_access_expression" | "nullsafe_member_access_expression" => {
            parent.child(0) != Some(node)
        }
        // `"$a"[0]`, `(int) "$a"` and the like would take a part of the chain.
        kind => matches!(
            kind,
            "parenthesized_expression"
                | "expression_statement"
                | "return_statement"
                | "echo_statement"
                | "throw_expression"
                | "include_expression"
                | "include_once_expression"
                | "require_expression"
                | "require_once_expression"
                | "print_intrinsic"
                | "yield_expression"
                | "conditional_expression"
                | "assignment_expression"
                | "augmented_assignment_expression"
                | "argument"
                | "array_element_initializer"
                | "match_condition_list"
                | "match_conditional_expression"
                | "match_default_expression"
                | "sequence_expression"
                | "case_statement"
                | "arrow_function"
                | "property_element"
                | "const_element"
                | "static_variable_declaration"
                | "simple_parameter"
                | "property_promotion_parameter"
        ),
    }
}

enum Part {
    Text(Vec<Char>),
    Variable(String),
}

/// The parts of a double-quoted body; `None` for more than plain variables in it, and for the escapes that single
/// quotes don't have.
fn parts(body: &str) -> Option<Vec<Part>> {
    let mut out: Vec<Part> = Vec::new();
    let mut at = 0;
    // The end of the name that starts there.
    let name = |from: usize| {
        let rest = &body[from..];
        let len = rest.find(|c| !is_name_part(c)).unwrap_or(rest.len());
        rest.starts_with(is_name_start).then_some(from + len)
    };
    while let Some(c) = body[at..].chars().next() {
        let rest = &body[at + c.len_utf8()..];
        let next = rest.chars().next();
        let variable = match (c, next) {
            ('$', Some('{')) => Some((at + 2, true)),
            ('{', Some('$')) => Some((at + 2, true)),
            ('$', Some(n)) if is_name_start(n) => Some((at + 1, false)),
            _ => None,
        };
        if let Some((from, braces)) = variable {
            let end = name(from)?;
            let after = &body[end..];
            if braces && !after.starts_with('}') || !braces && ["->", "?->", "["].iter().any(|s| after.starts_with(s)) {
                return None;
            }
            out.push(Part::Variable(format!("${}", &body[from..end])));
            at = end + usize::from(braces);
            continue;
        }
        let (value, len) = match (c, next) {
            ('\\', None) => return None,
            ('\\', Some(value @ ('\\' | '"' | '$'))) => (value, 2),
            ('\\', Some('{' | '\n' | '\r')) => return None,
            ('\\', Some(n)) if double_quoted_escape(n, rest[n.len_utf8()..].chars().next()) => return None,
            _ => (c, c.len_utf8()),
        };
        let char = Char { value, range: at..at + len };
        match out.last_mut() {
            Some(Part::Text(chars)) => chars.push(char),
            _ => out.push(Part::Text(vec![char])),
        }
        at += len;
    }
    Some(out)
}

fn interpolation(sides: &[Node], text: &str, at: usize) -> Option<Intention> {
    let node = sides.iter().find_map(|s| ancestors(*s).find(|n| matches!(n.kind(), "string" | "encapsed_string")))?;
    if node.has_error() || has_comment(node) || in_string(node) || !takes_concatenation(node, text) {
        return None;
    }
    let source = slice(text, node);
    let body = source.strip_prefix(['b', 'B']).unwrap_or(source).strip_prefix('"')?.strip_suffix('"')?;
    let parts = parts(body)?;
    if parts.len() < 2 || parts.iter().all(|p| matches!(p, Part::Text(_))) {
        return None;
    }
    let written = parts.iter().map(|part| match part {
        Part::Variable(name) => name.clone(),
        Part::Text(chars) => format!("'{}'", (0..chars.len()).map(|k| spelled(chars, k, '\'')).collect::<String>()),
    });
    let edit = (node.byte_range(), written.collect::<Vec<_>>().join(" . "));
    Some(rewrite("Convert string interpolation to concatenation", vec![edit], at))
}

// Accessors, visibility and type of a property.

/// The property whose declaration is at `at`, with its index in the class.
fn property_at<'t>(body: Node<'t>, at: usize) -> Option<(Node<'t>, Node<'t>)> {
    let around = |n: &Node| n.start_byte() <= at && at <= n.end_byte();
    let mut found: Vec<(Node, Node)> = Vec::new();
    for member in all_children(body).into_iter().filter(around) {
        match member.kind() {
            "property_declaration" if child_of_kind(member, "static_modifier").is_none() => {
                let elements = all_children(member).into_iter().filter(|n| n.kind() == "property_element");
                found.extend(elements.map(|e| (member, e)));
            }
            "method_declaration" => {
                let parameters = member.child_by_field_name("parameters").map(all_children).unwrap_or_default();
                let own = parameters.into_iter().filter(|p| p.kind() == "property_promotion_parameter");
                found.extend(own.filter(around).map(|p| (p, p)));
            }
            _ => {}
        }
    }
    found.iter().find(|(_, element)| around(element)).or(found.first()).copied()
}

fn visibility_edit(node: Node, text: &str, to: &str) -> Option<Edit> {
    let written = child_of_kind(node, "visibility_modifier").or_else(|| child_of_kind(node, "var_modifier"));
    if let Some(written) = written {
        let now = slice(text, written).to_ascii_lowercase();
        let same = if now == "var" { "public" } else { &now } == to;
        return (!same).then(|| (written.byte_range(), to.to_owned()));
    }
    let first = all_children(node).into_iter().find(|n| !matches!(n.kind(), "attribute_list" | "comment"))?;
    (to != "public").then(|| (first.start_byte()..first.start_byte(), format!("{to} ")))
}

/// The type of the default value, for a property that declares none.
fn value_type(node: Node, element: Node) -> Option<&'static str> {
    let several = all_children(node).iter().filter(|n| n.kind() == "property_element").count() != 1;
    if several || node.child_by_field_name("type").is_some() {
        return None;
    }
    let value = element.child_by_field_name("default_value").filter(|v| !v.is_missing())?;
    Some(match value.kind() {
        "string" | "encapsed_string" | "heredoc" | "nowdoc" => "string",
        "integer" => "int",
        "float" => "float",
        "boolean" => "bool",
        "array_creation_expression" => "array",
        _ => return None,
    })
}

fn property_actions(tree: &Tree, text: &str, at: usize, unit: &str, level: Option<f32>) -> Vec<Intention> {
    let mut out = Vec::new();
    let Some((class, body)) = class_node(tree, at) else { return out };
    let Some((node, element)) = property_at(body, at) else { return out };
    let Some(name) = element.child_by_field_name("name").map(|n| slice(text, n).trim_start_matches(['&', '$'])) else {
        return out;
    };
    let declared: PhpClass = class_of(class, body, text);
    let Some(property): Option<&PhpProperty> = declared.properties.iter().find(|p| p.name == name) else { return out };
    if let Some(ty) = value_type(node, element).filter(|_| level.is_none_or(|l| l >= 7.4)) {
        let edit = (element.start_byte()..element.start_byte(), format!("{ty} "));
        out.push(rewrite(format!("Add '{ty}' as the property's type"), vec![edit], at));
    }
    for (title, getter, setter, fluent) in [
        ("Add getter", true, false, false),
        ("Add setter", false, true, false),
        ("Add getter and setter", true, true, false),
        ("Add fluent setter", false, true, true),
    ] {
        if let Some(methods) = declared.accessors(property, getter, setter, fluent) {
            out.push(rewrite(title, vec![insertion(class, body, text, &methods, unit, false)], at));
        }
    }
    let modifiers: Vec<Node> = all_children(node).into_iter().filter(|n| n.kind() == "visibility_modifier").collect();
    let is_set = |n: &Node| slice(text, *n).to_ascii_lowercase().contains("set");
    if modifiers.iter().any(is_set) {
        return out;
    }
    if let [visibility] = modifiers[..]
        && level.is_some_and(|l| l >= 8.4)
        && property.ty.is_some()
        && !property.readonly
        && !slice(text, visibility).eq_ignore_ascii_case("private")
    {
        let edit = (visibility.end_byte()..visibility.end_byte(), " private(set)".to_owned());
        out.push(rewrite("Make 'private(set)'", vec![edit], at));
    }
    for to in ["private", "protected", "public"] {
        if let Some(edit) = visibility_edit(node, text, to) {
            out.push(rewrite(format!("Make '{to}'"), vec![edit], at));
        }
    }
    out
}
