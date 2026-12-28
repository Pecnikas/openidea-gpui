//! Mutable default arguments: a list, dictionary or set the calls of a function share.

use super::super::python_intentions::{line_end, line_start};
use super::super::rewrites::{Edit, all_children, children, is_blank, operands};
use super::names::bindings;
use super::{Found, Source, has_comment};
use std::collections::HashSet;
use tree_sitter::Node;

pub(super) fn mutable_defaults(source: &Source, out: &mut Vec<Found>) {
    let mut bound: Option<HashSet<&str>> = None;
    source.each(|function| {
        if function.kind() != "function_definition" {
            return;
        }
        let Some(parameters) = function.child_by_field_name("parameters") else { return };
        for (name, default) in defaults(parameters) {
            if !is_mutable(source, default, &mut bound) {
                continue;
            }
            let found = Found::new(default.byte_range(), "Default argument value is mutable");
            let name_text = source.of(name);
            out.push(match guard(source, function, name_text, source.of(default)) {
                Some(guard) => {
                    let none = (name.start_byte()..default.end_byte(), format!("{name_text}=None"));
                    found.fix("Replace mutable default argument", vec![none, guard])
                }
                None => found,
            });
        }
    });
}

/// The parameters with a default: their names and values. One with a comment inside is left out.
fn defaults(parameters: Node) -> Vec<(Node, Node)> {
    let all = all_children(parameters);
    let slots = all.split(|n| matches!(n.kind(), "," | "(" | ")"));
    slots
        .filter_map(|slot| {
            let [parameter] = slot else { return None };
            let defaulted = matches!(parameter.kind(), "default_parameter" | "typed_default_parameter");
            if !defaulted || parameter.has_error() || has_comment(*parameter) {
                return None;
            }
            let name = parameter.child_by_field_name("name").filter(|n| n.kind() == "identifier")?;
            Some((name, parameter.child_by_field_name("value")?))
        })
        .collect()
}

fn is_mutable<'a>(source: &Source<'a>, default: Node<'a>, bound: &mut Option<HashSet<&'a str>>) -> bool {
    let mut value = default;
    while value.kind() == "parenthesized_expression" {
        let [inner] = operands(value)[..] else { return false };
        value = inner;
    }
    match value.kind() {
        "list" | "dictionary" | "set" | "list_comprehension" | "dictionary_comprehension" | "set_comprehension" => true,
        "call" => {
            let function = value.child_by_field_name("function").filter(|f| f.kind() == "identifier");
            let empty = value
                .child_by_field_name("arguments")
                .is_some_and(|a| a.kind() == "argument_list" && all_children(a).len() == 2);
            let Some(name) = function.map(|f| source.of(f)).filter(|_| empty) else { return false };
            matches!(name, "list" | "dict" | "set") && !bound.get_or_insert_with(|| names(source)).contains(name)
        }
        _ => false,
    }
}

/// Every name the file binds, imports included: a call of one of them is not a built-in.
fn names<'a>(source: &Source<'a>) -> HashSet<&'a str> {
    let mut out: HashSet<&str> = bindings(source).into_iter().map(|b| source.of(b.node)).collect();
    source.each(|node| match node.kind() {
        "import_statement" | "import_from_statement" => {
            let mut cursor = node.walk();
            for name in node.children_by_field_name("name", &mut cursor) {
                let name = name.child_by_field_name("alias").or_else(|| name.named_child(0)).unwrap_or(name);
                out.insert(source.of(name));
            }
        }
        "case_pattern" | "type_parameter" | "type_alias_statement" => {
            super::super::python_intentions::each(node, &mut |n| {
                if n.kind() == "identifier" {
                    out.insert(source.of(n));
                }
                true
            });
        }
        _ => {}
    });
    out
}

/// The statements of one line, joined by semicolons.
struct Entry<'t> {
    nodes: Vec<Node<'t>>,
    joined: bool,
}

impl<'t> Entry<'t> {
    fn single(&self) -> Option<Node<'t>> {
        (self.nodes.len() == 1 && !self.joined).then(|| self.nodes[0])
    }

    fn start(&self) -> usize {
        self.nodes[0].start_byte()
    }

    fn end(&self) -> usize {
        self.nodes[self.nodes.len() - 1].end_byte()
    }
}

fn entries(body: Node) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut after_semicolon = false;
    for node in children(body) {
        if node.kind() == ";" {
            if let Some(last) = out.last_mut() {
                last.joined = true;
            }
            after_semicolon = true;
            continue;
        }
        match out.last_mut() {
            Some(last) if after_semicolon && last.nodes[0].start_position().row == node.start_position().row => {
                last.nodes.push(node);
            }
            _ => out.push(Entry { nodes: vec![node], joined: false }),
        }
        after_semicolon = false;
    }
    out
}

fn is_docstring(source: &Source, statement: Node) -> bool {
    match operands(statement)[..] {
        [value] if statement.kind() == "expression_statement" => {
            super::super::python_intentions::documents(string_in(value), source.text, true)
        }
        _ => false,
    }
}

fn string_in(value: Node) -> Node {
    match operands(value)[..] {
        [inner] if value.kind() == "parenthesized_expression" => string_in(inner),
        _ => value,
    }
}

/// `super().__init__(…)` and `Base.__init__(self)`, which come before anything else.
fn is_init_call(source: &Source, statement: Node) -> bool {
    let [call] = operands(statement)[..] else { return false };
    if statement.kind() != "expression_statement" || call.kind() != "call" {
        return false;
    }
    let function = call.child_by_field_name("function");
    let name = function.and_then(|f| f.child_by_field_name("attribute").or(Some(f)));
    name.is_some_and(|n| source.of(n) == "__init__")
}

/// The edit that gives the parameter its value at the top of the body, `None` where the body cannot take it.
fn guard(source: &Source, function: Node, name: &str, default: &str) -> Option<Edit> {
    let (text, br) = (source.text, source.line_break());
    let body = function.child_by_field_name("body").filter(|b| !b.has_error())?;
    let colon = all_children(function).into_iter().find(|c| c.kind() == ":")?;
    let entries = entries(body);
    let first = entries.first()?;
    let def_start = line_start(text, function.start_byte());
    let def_indent = &text[def_start..function.start_byte()];
    let lines = |indent: &str, unit: &str, comment: &str| {
        format!("{indent}if {name} is None:{comment}{br}{indent}{unit}{name} = {default}")
    };
    if !is_blank(def_indent) {
        return None;
    }
    let colon_end = line_end(text, colon.end_byte());
    if first.start() < colon_end {
        let statement = first.single().filter(|s| !has_comment(*s) && s.end_byte() <= colon_end)?;
        if entries.len() != 1
            || !text[colon.end_byte()..statement.start_byte()].trim().is_empty()
            || !text[statement.end_byte()..colon_end].trim().is_empty()
        {
            return None;
        }
        let indent = format!("{def_indent}{}", source.unit);
        let guard = lines(&indent, source.unit, "");
        let own = source.of(statement);
        let body = if statement.kind() == "pass_statement" {
            format!("{br}{guard}")
        } else if is_docstring(source, statement) {
            format!("{br}{indent}{own}{br}{guard}")
        } else {
            format!("{br}{guard}{br}{indent}{own}")
        };
        let end = colon_end - text[..colon_end].ends_with('\r') as usize;
        return Some((colon.end_byte()..end, body));
    }
    let first_line = line_start(text, first.start());
    let indent = &text[first_line..first.start()];
    let unit = indent.strip_prefix(def_indent).filter(|u| !u.is_empty() && is_blank(u))?;
    let own_line = |entry: &Entry| {
        let after = text[entry.end()..line_end(text, entry.end())].trim();
        &text[line_start(text, entry.start())..entry.start()] == indent && (after.is_empty() || after.starts_with('#'))
    };
    let mut index = 0;
    if is_docstring(source, first.nodes[0]) {
        first.single().filter(|_| own_line(first))?;
        index = 1;
    }
    while let Some(entry) = entries.get(index).filter(|e| e.single().is_some_and(|s| is_init_call(source, s))) {
        if !own_line(entry) {
            return None;
        }
        index += 1;
    }
    if let [pass] = &entries[index..]
        && pass.single().is_some_and(|s| s.kind() == "pass_statement")
        && own_line(pass)
    {
        let end = line_end(text, pass.end());
        let comment = text[pass.end()..end].trim();
        let comment = if comment.is_empty() { String::new() } else { format!(" {comment}") };
        let end = end - text[..end].ends_with('\r') as usize;
        return Some((line_start(text, pass.start())..end, lines(indent, unit, &comment)));
    }
    if let Some(last) = index.checked_sub(1).map(|i| &entries[i]) {
        let end = line_end(text, last.end());
        let end = end - text[..end].ends_with('\r') as usize;
        return Some((end..end, format!("{br}{}", lines(indent, unit, ""))));
    }
    Some((first_line..first_line, format!("{}{br}", lines(indent, unit, ""))))
}
