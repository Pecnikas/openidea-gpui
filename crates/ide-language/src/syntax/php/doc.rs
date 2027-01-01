//! PhpStorm's Add PHPDoc and Update PHPDoc: the doc comment of a function or method from its signature.

use super::blocks::eol;
use crate::syntax::python::intentions::{indent_at, line_start, slice};
use crate::syntax::rewrites::{Edit, Intention, all_children, ancestors, is_blank, rewrite, sides};
use crate::syntax::{LanguageId, Syntax};
use tree_sitter::{Node, Tree};

pub(crate) fn find(tree: &Tree, text: &str, at: usize) -> Option<Intention> {
    let (declaration, doc) = sides(tree, at).into_iter().find_map(|side| declaration_at(side, text, at))?;
    match doc {
        Some(doc) => update(declaration, doc, text, at),
        None => add(declaration, text),
    }
}

fn is_declaration(node: &Node) -> bool {
    matches!(node.kind(), "function_definition" | "method_declaration")
}

fn is_doc(node: &Node, text: &str) -> bool {
    node.kind() == "comment" && slice(text, *node).starts_with("/**")
}

/// The function or method with `at` in its header or its doc comment, and that comment.
fn declaration_at<'t>(side: Node<'t>, text: &str, at: usize) -> Option<(Node<'t>, Option<Node<'t>>)> {
    if side.kind() == "comment" {
        let next = side.next_sibling().filter(|n| is_declaration(n) && is_doc(&side, text));
        return next.map(|declaration| (declaration, Some(side)));
    }
    let declaration = ancestors(side).find(is_declaration)?;
    if declaration.child_by_field_name("body").is_some_and(|body| at > body.start_byte()) {
        return None;
    }
    Some((declaration, declaration.prev_sibling().filter(|n| is_doc(n, text))))
}

/// The source of a type in one line.
fn type_text(text: &str, node: Node) -> String {
    slice(text, node).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The `@param` and `@return` lines of a function or method.
fn tags(declaration: Node, text: &str) -> Vec<String> {
    let mut tags = Vec::new();
    for parameter in declaration.child_by_field_name("parameters").map(all_children).unwrap_or_default() {
        let Some(name) = parameter.child_by_field_name("name").map(|n| slice(text, n).trim_start_matches('&')) else {
            continue;
        };
        let ty = parameter.child_by_field_name("type").map(|t| type_text(text, t) + " ").unwrap_or_default();
        let rest = if parameter.kind() == "variadic_parameter" { "..." } else { "" };
        tags.push(format!("@param {ty}{rest}{name}"));
    }
    let constructor =
        declaration.child_by_field_name("name").is_some_and(|n| slice(text, n).eq_ignore_ascii_case("__construct"));
    if let Some(ty) = declaration.child_by_field_name("return_type").map(|t| type_text(text, t))
        && !constructor
        && !ty.eq_ignore_ascii_case("void")
    {
        tags.push(format!("@return {ty}"));
    }
    tags
}

fn add(declaration: Node, text: &str) -> Option<Intention> {
    let start = line_start(text, declaration.start_byte());
    let indent = &text[start..declaration.start_byte()];
    if !is_blank(indent) || declaration.has_error() {
        return None;
    }
    let eol = eol(text);
    let summary = format!("{indent}/**{eol}{indent} * ");
    let lines: String = tags(declaration, text).iter().map(|tag| format!("{eol}{indent} * {tag}")).collect();
    let caret = start + summary.len();
    Some(Intention {
        title: "Add PHPDoc".into(),
        edits: vec![(start..start, format!("{summary}{lines}{eol}{indent} */{eol}"))],
        select: caret..caret,
        also: None,
    })
}

/// A tag of a doc comment with the lines that go on with it.
#[derive(Clone, PartialEq)]
struct Tag {
    lines: Vec<String>,
    /// Without the asterisk; empty for a blank line.
    text: String,
}

impl Tag {
    fn is(&self, name: &str) -> bool {
        self.text.strip_prefix(name).is_some_and(|rest| !rest.starts_with(crate::syntax::rewrites::is_word))
    }

    /// The parameter an `@param` line is about.
    fn parameter(&self) -> Option<&str> {
        let name = &self.text[self.text.find('$').filter(|_| self.is("@param"))?..];
        let len = name[1..].find(|c| !crate::syntax::rewrites::is_word(c)).map_or(name.len(), |i| i + 1);
        Some(&name[..len])
    }
}

/// The lines of the doc comment `doc` with the tags `wanted`; `None` when it has them already.
fn updated(doc: &str, wanted: Vec<String>, indent: &str) -> Option<Vec<String>> {
    let lines: Vec<&str> = doc.lines().collect();
    let [first, inner @ .., last] = &lines[..] else { return None };
    if first.trim() != "/**" || last.trim() != "*/" {
        return None;
    }
    let mut out = vec![(*first).to_owned()];
    let mut tags: Vec<Tag> = Vec::new();
    let mut prefix = None;
    for line in inner {
        let body = line.trim_start().strip_prefix('*')?;
        prefix.get_or_insert_with(|| format!("{}* ", &line[..line.len() - line.trim_start().len()]));
        let own = || vec![(*line).to_owned()];
        match (body.trim(), tags.last_mut()) {
            (body, _) if body.starts_with('@') => tags.push(Tag { lines: own(), text: body.to_owned() }),
            ("", Some(_)) => tags.push(Tag { lines: own(), text: String::new() }),
            (_, Some(last)) => last.lines.extend(own()),
            (_, None) => out.extend(own()),
        }
    }
    let prefix = prefix.unwrap_or_else(|| format!("{indent} * "));
    let new = |text: String| Tag { lines: vec![format!("{prefix}{text}")], text };
    let (parameters, returns): (Vec<Tag>, Vec<Tag>) = wanted.into_iter().map(new).partition(|t| t.is("@param"));
    let parameters: Vec<Tag> = parameters
        .into_iter()
        .map(|tag| tags.iter().find(|t| t.parameter() == tag.parameter()).cloned().unwrap_or(tag))
        .collect();
    let first = tags.iter().position(|t| t.is("@param"));
    let mut result: Vec<Tag> = tags.iter().filter(|t| !t.is("@param")).cloned().collect();
    // Where the first parameter was, else in front of what is returned and thrown, else last, before blank lines.
    let end = result.iter().rposition(|t| !t.text.is_empty()).map_or(0, |i| i + 1);
    let at = first.or_else(|| result.iter().position(|t| t.is("@return") || t.is("@throws"))).unwrap_or(end);
    let after = at + parameters.len();
    result.splice(at..at, parameters);
    if !result.iter().any(|t| t.is("@return")) {
        result.splice(after..after, returns);
    }
    if result == tags {
        return None;
    }
    out.extend(result.into_iter().flat_map(|t| t.lines));
    out.push((*last).to_owned());
    Some(out)
}

fn update(declaration: Node, doc: Node, text: &str, at: usize) -> Option<Intention> {
    if declaration.has_error() {
        return None;
    }
    let old = slice(text, doc);
    let new = updated(old, tags(declaration, text), indent_at(text, doc.start_byte()))?.join(eol(text));
    // Only the lines that differ change, so a caret in the comment stays on its text.
    let same =
        |a: &mut dyn Iterator<Item = u8>, b: &mut dyn Iterator<Item = u8>| a.zip(b).take_while(|(a, b)| a == b).count();
    let start =
        old[..old.floor_char_boundary(same(&mut old.bytes(), &mut new.bytes()))].rfind('\n').map_or(0, |i| i + 1);
    let tail = same(&mut old[start..].bytes().rev(), &mut new[start..].bytes().rev());
    let lines = old[old.ceil_char_boundary(old.len() - tail)..]
        .find('\n')
        .map_or(0, |i| old.len() - old.ceil_char_boundary(old.len() - tail) - i);
    let edit: Edit = (doc.start_byte() + start..doc.end_byte() - lines, new[start..new.len() - lines].to_owned());
    Some(rewrite("Update PHPDoc", vec![edit], at))
}

impl Syntax {
    /// The tags of the doc comment above the function or method that `code` starts with; what follows its header may
    /// be cut off anywhere.
    pub fn php_doc_tags(&self, code: &str) -> Vec<String> {
        let (mut depth, mut quote) = (0, None);
        let header = code.find(|c: char| {
            match (c, quote) {
                (c, Some(open)) if c == open => quote = None,
                (_, Some(_)) => {}
                ('\'' | '"', _) => quote = Some(c),
                ('(' | '[', _) => depth += 1,
                (')' | ']', _) => depth -= 1,
                ('{' | ';', _) => return depth == 0,
                _ => {}
            }
            false
        });
        let Some(header) = header.map(|end| code[..end].trim()).filter(|h| h.contains("function")) else {
            return Vec::new();
        };
        // A method is one only in a class.
        let php = format!("<?php class A {{ {header} {{}} }}");
        let read = self.analyze(&LanguageId::new("php"), &php, |_, tree, text| {
            let start = text.find(header)?;
            let first = tree.root_node().descendant_for_byte_range(start, start + 1)?;
            let declaration = ancestors(first).find(is_declaration).filter(|n| n.start_byte() == start)?;
            (!declaration.has_error()).then(|| tags(declaration, text))
        });
        read.unwrap_or_default()
    }
}
