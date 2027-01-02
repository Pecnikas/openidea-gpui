//! XML: well-formedness, tag pairs, layout, and what a DTD or an XSD offers at the caret. Validating a document
//! against its XSD is left to LemMinX.

mod dtd;
mod xsd;

use crate::names::Names;
use crate::value::Span;
use crate::{Context, Item, ItemKind, Problem};
use std::collections::HashSet;

/// Elements open at once before the rest is not looked at.
const MAX_DEPTH: usize = 1000;

#[derive(Clone, Debug)]
struct Attribute {
    name: Span,
    /// Inside the quotes.
    value: Option<Span>,
}

#[derive(Clone, Debug)]
enum Node {
    Open {
        name: Span,
        attributes: Vec<Attribute>,
        empty: bool,
    },
    Close {
        name: Span,
    },
    Text,
    Comment,
    CData,
    /// `<?…?>`.
    Instruction,
    Doctype,
}

#[derive(Clone, Debug)]
struct Part {
    span: Span,
    node: Node,
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | ':' | '-' | '.' | '\u{b7}')
}

fn name_at(text: &str, at: usize) -> Span {
    let len = text[at..].find(|c| !is_name(c)).unwrap_or(text.len() - at);
    at..at + len
}

fn blanks(text: &str, at: usize) -> usize {
    at + text[at..].len() - text[at..].trim_start().len()
}

/// White space by the XML specification. Unicode has more of it, which is text here: a no-break space.
const BLANKS: [char; 4] = [' ', '\t', '\r', '\n'];

fn is_blank(text: &str) -> bool {
    text.trim_matches(BLANKS).is_empty()
}

/// Reads on after every mistake; `problems` gets those of the parts themselves.
fn scan(text: &str, problems: &mut Vec<Problem>) -> Vec<Part> {
    let mut out = Vec::new();
    let mut at = usize::from(text.starts_with('\u{feff}')) * 3;
    while at < text.len() {
        let start = at;
        let rest = &text[at..];
        let mut closed = |open: &str, close: &str, what: &str| match rest[open.len()..].find(close) {
            Some(i) => start + open.len() + i + close.len(),
            None => {
                problems.push(Problem::error(
                    start..start + open.len(),
                    format!("Unclosed {what}: `{close}` expected."),
                    "unclosed",
                ));
                text.len()
            }
        };
        if rest.starts_with("<!--") {
            at = closed("<!--", "-->", "comment");
            let body = text[start + 4..at].strip_suffix("-->").unwrap_or(&text[start + 4..at]);
            if let Some(i) = body.find("--") {
                problems.push(Problem::error(
                    start + 4 + i..start + 6 + i,
                    "`--` is not allowed in a comment.",
                    "comment",
                ));
            }
            out.push(Part { span: start..at, node: Node::Comment });
        } else if rest.starts_with("<![CDATA[") {
            at = closed("<![CDATA[", "]]>", "CDATA section");
            out.push(Part { span: start..at, node: Node::CData });
        } else if rest.starts_with("<?") {
            at = closed("<?", "?>", "processing instruction");
            if rest.starts_with("<?xml")
                && !rest[5..].starts_with(is_name)
                && !text[..start].trim_start_matches('\u{feff}').is_empty()
            {
                problems.push(Problem::error(
                    start..start + 5,
                    "The XML declaration must be the very first thing in the file.",
                    "declaration",
                ));
            }
            out.push(Part { span: start..at, node: Node::Instruction });
        } else if rest.starts_with("<!DOCTYPE") {
            let mut depth = 0usize;
            let mut quote = None;
            let mut comment = 0;
            let end = rest.char_indices().find(|(i, c)| {
                // Quotes in a comment are only text.
                if *i < comment {
                    return false;
                }
                if quote.is_none() && rest[*i..].starts_with("<!--") {
                    comment = rest[*i..].find("-->").map_or(rest.len(), |end| i + end + 3);
                    return false;
                }
                match (quote, c) {
                    (Some(q), c) if q == *c => quote = None,
                    (Some(_), _) => {}
                    (None, '"' | '\'') => quote = Some(*c),
                    (None, '[') => depth += 1,
                    (None, ']') => depth = depth.saturating_sub(1),
                    (None, '>') => return depth == 0,
                    _ => {}
                }
                false
            });
            at = match end {
                Some((i, _)) => start + i + 1,
                None => {
                    problems.push(Problem::error(start..start + 9, "Unclosed DOCTYPE: `>` expected.", "unclosed"));
                    text.len()
                }
            };
            out.push(Part { span: start..at, node: Node::Doctype });
        } else if rest.starts_with("</") {
            let name = name_at(text, start + 2);
            let after = blanks(text, name.end);
            if text[after..].starts_with('>') {
                at = after + 1;
            } else {
                at = name.end.max(start + 2);
                problems.push(Problem::error(start..at, "Unclosed end tag: `>` expected.", "unclosed-tag"));
            }
            out.push(Part { span: start..at, node: Node::Close { name } });
        } else if rest.starts_with('<') {
            let name = name_at(text, start + 1);
            if name.is_empty() || text[name.clone()].starts_with(|c: char| c.is_numeric() || matches!(c, '-' | '.')) {
                problems.push(Problem::error(
                    start..start + 1,
                    "A tag name must follow `<`; write `&lt;` for the character.",
                    "tag-name",
                ));
                at = start + 1;
                out.push(Part { span: start..at, node: Node::Text });
                continue;
            }
            let (part, end) = tag(text, start, name, problems);
            at = end;
            out.push(part);
        } else {
            at += rest.find('<').unwrap_or(rest.len());
            references(text, start..at, problems);
            out.push(Part { span: start..at, node: Node::Text });
        }
    }
    out
}

fn tag(text: &str, start: usize, name: Span, problems: &mut Vec<Problem>) -> (Part, usize) {
    let mut attributes: Vec<Attribute> = Vec::new();
    let mut at = name.end;
    let mut empty = false;
    loop {
        let blank = blanks(text, at);
        let spaced = blank > at;
        at = blank;
        let rest = &text[at..];
        if rest.starts_with("/>") {
            empty = true;
            at += 2;
            break;
        }
        if rest.starts_with('>') {
            at += 1;
            break;
        }
        if rest.is_empty() || rest.starts_with('<') {
            problems.push(Problem::error(
                start..name.end,
                format!("Unclosed tag <{}>: `>` expected.", &text[name.clone()]),
                "unclosed-tag",
            ));
            break;
        }
        let own = name_at(text, at);
        if own.is_empty() {
            let len = rest.chars().next().map_or(1, char::len_utf8);
            problems.push(Problem::error(at..at + len, "Attribute name expected.", "attribute"));
            at += len;
            continue;
        }
        if !spaced {
            problems.push(Problem::error(own.clone(), "A blank is needed before an attribute.", "attribute"));
        }
        if attributes.iter().any(|a| text[a.name.clone()] == text[own.clone()]) {
            problems.push(Problem::error(
                own.clone(),
                format!("Duplicate attribute `{}`.", &text[own.clone()]),
                "duplicate-attribute",
            ));
        }
        at = own.end;
        let equals = blanks(text, at);
        let mut value = None;
        if text[equals..].starts_with('=') {
            at = blanks(text, equals + 1);
            match text[at..].chars().next().filter(|c| matches!(c, '"' | '\'')) {
                Some(quote) => {
                    let inner = at + 1;
                    let end = text[inner..].find(quote).map(|i| inner + i);
                    // A quote that is closed in the next tag was forgotten here.
                    let lost = end.is_none_or(|e| text[inner..e].contains('<') && text[inner..e].contains('='));
                    if lost {
                        let line = text[inner..].find(['>', '\n', '<']).map_or(text.len(), |i| inner + i);
                        problems.push(Problem::error(
                            at..line.max(at + 1),
                            "Unclosed attribute value.",
                            "attribute-value",
                        ));
                        value = Some(inner..line);
                        at = line;
                    } else if let Some(end) = end {
                        if let Some(i) = text[inner..end].find('<') {
                            problems.push(Problem::error(
                                inner + i..inner + i + 1,
                                "`<` is not allowed in an attribute value: write `&lt;`.",
                                "attribute-value",
                            ));
                        }
                        references(text, inner..end, problems);
                        value = Some(inner..end);
                        at = end + 1;
                    }
                }
                None => {
                    let len = text[at..]
                        .find(|c: char| c.is_whitespace() || matches!(c, '>' | '<'))
                        .unwrap_or(text.len() - at);
                    let span = if len == 0 { own.clone() } else { at..at + len };
                    problems.push(Problem::error(span, "An attribute value needs quotes.", "attribute-value"));
                    at += len;
                }
            }
        } else {
            problems.push(Problem::error(
                own.clone(),
                format!("Attribute `{}` needs a value.", &text[own.clone()]),
                "attribute-value",
            ));
        }
        attributes.push(Attribute { name: own, value });
    }
    (Part { span: start..at, node: Node::Open { name, attributes, empty } }, at)
}

/// `&` that starts no reference. Entities a DTD may declare are let through.
fn references(text: &str, span: Span, problems: &mut Vec<Problem>) {
    let mut from = span.start;
    while let Some(i) = text[from..span.end].find('&') {
        let at = from + i;
        from = at + 1;
        let end = text[from..span.end].find(';').map(|i| from + i);
        let body = end.map_or("", |e| &text[from..e]);
        let valid = match body.strip_prefix('#') {
            Some(number) => {
                let code = match number.strip_prefix('x') {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => number.parse().ok(),
                };
                code.is_some_and(|c| char::from_u32(c).is_some() && c != 0)
            }
            None => !body.is_empty() && body.chars().all(is_name),
        };
        if !valid {
            problems.push(Problem::error(
                at..at + 1,
                "`&` starts no entity: write `&amp;` for the character.",
                "entity",
            ));
        } else if !matches!(body, "amp" | "lt" | "gt" | "quot" | "apos")
            && !body.starts_with('#')
            && !text.contains("<!DOCTYPE")
        {
            problems.push(Problem::error(
                at..end.map_or(at + 1, |e| e + 1),
                format!("Unknown entity `&{body};`."),
                "entity",
            ));
        }
    }
}

pub fn check(text: &str) -> Vec<Problem> {
    let mut problems = Vec::new();
    let parts = scan(text, &mut problems);
    // Open elements: the name and the prefixes declared there.
    let mut open: Vec<(Span, Vec<&str>)> = Vec::new();
    let mut root: Option<Span> = None;
    for part in &parts {
        match &part.node {
            Node::Open { name, attributes, empty } => {
                if open.is_empty() && root.is_some() {
                    problems.push(Problem::error(name.clone(), "A document has only one root element.", "second-root"));
                }
                root.get_or_insert_with(|| name.clone());
                let declared: Vec<&str> =
                    attributes.iter().filter_map(|a| text[a.name.clone()].strip_prefix("xmlns:")).collect();
                let used = std::iter::once(name).chain(attributes.iter().map(|a| &a.name));
                for span in used {
                    let Some((prefix, _)) = text[span.clone()].split_once(':') else { continue };
                    let known = matches!(prefix, "xml" | "xmlns")
                        || declared.contains(&prefix)
                        || open.iter().any(|(_, d)| d.contains(&prefix));
                    if !known {
                        let at = span.start..span.start + prefix.len();
                        problems.push(Problem::error(
                            at,
                            format!("Undeclared namespace prefix `{prefix}`."),
                            "namespace",
                        ));
                    }
                }
                if !empty && open.len() < MAX_DEPTH {
                    open.push((name.clone(), declared));
                }
            }
            Node::Close { name } => {
                let written = &text[name.clone()];
                match open.iter().rposition(|(o, _)| &text[o.clone()] == written) {
                    Some(i) => {
                        for (left, _) in open.drain(i..).skip(1) {
                            let message =
                                format!("Element `{}` is never closed: `</{0}>` expected.", &text[left.clone()]);
                            problems.push(Problem::error(left, message, "unclosed-element"));
                        }
                    }
                    None => {
                        let message = match open.last() {
                            Some((o, _)) => format!("`</{}>` expected here.", &text[o.clone()]),
                            None => format!("`</{written}>` closes nothing."),
                        };
                        let span = if name.is_empty() { part.span.clone() } else { name.clone() };
                        problems.push(Problem::error(span, message, "end-tag"));
                    }
                }
            }
            Node::Text if open.is_empty() => {
                let before = text[part.span.clone()].trim_start_matches(BLANKS);
                let body = before.trim_end_matches(BLANKS);
                if !body.is_empty() && body != "<" {
                    let start = part.span.end - before.len();
                    problems.push(Problem::error(
                        start..start + body.len(),
                        "Text is not allowed outside the root element.",
                        "text",
                    ));
                }
            }
            Node::CData if open.is_empty() => {
                problems.push(Problem::error(
                    part.span.clone(),
                    "Text is not allowed outside the root element.",
                    "text",
                ));
            }
            _ => {}
        }
    }
    for (left, _) in open {
        let message = format!("Element `{}` is never closed: `</{0}>` expected.", &text[left.clone()]);
        problems.push(Problem::error(left, message, "unclosed-element"));
    }
    if root.is_none() && !text.trim().is_empty() && problems.is_empty() {
        let end = text.trim_end().len();
        problems.push(Problem::error(end - 1..end, "Root element expected.", "root"));
    }
    problems.sort_by_key(|p| p.span.start);
    problems.truncate(crate::json::MAX_PROBLEMS);
    problems
}

/// Each element with its start and end tag.
pub fn names(text: &str) -> Vec<Names> {
    let parts = scan(text, &mut Vec::new());
    let mut out: Vec<Names> = Vec::new();
    let mut open: Vec<Span> = Vec::new();
    for part in parts {
        match part.node {
            Node::Open { name, empty, .. } => {
                if empty {
                    out.push(Names {
                        name: text[name.clone()].to_owned(),
                        kind: "element",
                        declared: vec![name],
                        used: Vec::new(),
                    });
                } else {
                    open.push(name);
                }
            }
            Node::Close { name } => {
                if let Some(i) = open.iter().rposition(|o| text[o.clone()] == text[name.clone()]) {
                    let start = open.swap_remove(i);
                    open.truncate(i);
                    out.push(Names {
                        name: text[name.clone()].to_owned(),
                        kind: "element",
                        declared: vec![start],
                        used: vec![name],
                    });
                }
            }
            _ => {}
        }
    }
    out
}

/// What a schema says about an element: its children, attributes and text.
#[derive(Clone, Debug, Default)]
struct Content {
    children: Vec<Described>,
    attributes: Vec<Described>,
    /// The accepted texts.
    values: Vec<Described>,
    about: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Described {
    name: String,
    about: Option<String>,
    required: bool,
    values: Vec<Described>,
}

/// The document around the caret.
struct Around<'t> {
    /// The names of the open elements, outermost first.
    path: Vec<&'t str>,
    root: Option<(Span, Vec<Attribute>)>,
}

fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

/// What describes the element at `path`, from the schema the document names.
fn content(text: &str, root: Option<&[Attribute]>, path: &[&str], context: &Context<'_>) -> Option<Content> {
    let path: Vec<&str> = path.iter().map(|n| local(n)).collect();
    if let Some(at) = text.find("<!DOCTYPE") {
        let part = scan(&text[at..], &mut Vec::new()).into_iter().next()?;
        return dtd::content(&text[at..at + part.span.end], &path, context);
    }
    let attribute = |wanted: &str| {
        let found = root?.iter().find(|a| local(&text[a.name.clone()]) == wanted)?;
        Some(&text[found.value.clone()?])
    };
    let mut locations: Vec<&str> = attribute("noNamespaceSchemaLocation").into_iter().collect();
    let pairs: Vec<&str> = attribute("schemaLocation").unwrap_or_default().split_whitespace().collect();
    locations.extend(pairs.iter().skip(1).step_by(2));
    xsd::content(&locations, &path, context)
}

fn item(d: &Described, kind: ItemKind, insert: String, replace: &Span) -> Item {
    Item {
        label: d.name.clone(),
        kind,
        detail: None,
        documentation: d.about.clone(),
        insert,
        replace: replace.clone(),
        deprecated: false,
        required: d.required,
    }
}

pub fn complete(text: &str, offset: usize, context: &Context<'_>) -> Vec<Item> {
    let parts = scan(text, &mut Vec::new());
    let mut around = Around { path: Vec::new(), root: None };
    let mut current = None;
    for part in &parts {
        if let (Node::Open { name, attributes, .. }, None) = (&part.node, &around.root) {
            around.root = Some((name.clone(), attributes.clone()));
        }
        if part.span.start >= offset {
            break;
        }
        if part.span.end > offset || part.span.end == offset && !text[..offset].ends_with('>') {
            current = Some(part);
            break;
        }
        match &part.node {
            Node::Open { name, empty: false, .. } => around.path.push(&text[name.clone()]),
            Node::Close { name } => {
                if let Some(i) = around.path.iter().rposition(|n| *n == &text[name.clone()]) {
                    around.path.truncate(i);
                }
            }
            _ => {}
        }
    }
    let root = around.root.as_ref().map(|(_, a)| a.as_slice());
    let word = |from: usize| {
        let end = offset + text[offset..].find(|c| !is_name(c)).unwrap_or(text.len() - offset);
        from..end
    };
    // The prefix the element around uses is the one its children need.
    let prefix = around.path.last().and_then(|n| n.split_once(':')).map(|(p, _)| format!("{p}:")).unwrap_or_default();
    let elements = |replace: Span, open: &str| -> Vec<Item> {
        let found = content(text, root, &around.path, context).unwrap_or_default().children;
        let known = !found.is_empty();
        let mut all = found;
        if !known {
            // Without a schema: what the same element has elsewhere in the file.
            all = seen(text, &parts, &around.path);
        }
        let tail = text[replace.end..].trim_start();
        let alone = !(tail.starts_with('>') || tail.starts_with("/>")) || replace.is_empty();
        let named = |d: &Described| {
            let name = if known { format!("{prefix}{}", d.name) } else { d.name.clone() };
            let insert = if alone { format!("{open}{name}>$1</{name}>") } else { format!("{open}{name}") };
            Item { label: name, ..item(d, ItemKind::Property, insert, &replace) }
        };
        all.iter().map(named).collect()
    };
    let Some(part) = current else {
        let values = content(text, root, &around.path, context).unwrap_or_default().values;
        if !values.is_empty() && !around.path.is_empty() {
            return values.iter().map(|v| item(v, ItemKind::Value, escaped(&v.name), &(offset..offset))).collect();
        }
        // Only on request, between two tags.
        let blank = text[..offset].trim_end().ends_with('>');
        return if blank && !around.path.is_empty() { elements(offset..offset, "<") } else { Vec::new() };
    };
    match &part.node {
        Node::Close { .. } if offset < part.span.start + 2 => Vec::new(),
        Node::Close { .. } => {
            let Some(name) = around.path.last() else { return Vec::new() };
            let replace = word(part.span.start + 2);
            let close = if text[replace.end..].starts_with('>') { "" } else { ">" };
            let d = Described { name: (*name).to_owned(), ..Described::default() };
            vec![item(&d, ItemKind::Property, format!("{name}{close}"), &replace)]
        }
        Node::Text => {
            if text[..offset].ends_with('<') {
                let mut items = elements(offset..offset, "");
                if let Some(name) = around.path.last() {
                    let d = Described { name: format!("/{name}"), ..Described::default() };
                    items.push(item(&d, ItemKind::Property, format!("/{name}>"), &(offset..offset)));
                }
                return items;
            }
            let start = blanks(text, part.span.start).min(offset);
            let found = content(text, root, &around.path, context).unwrap_or_default();
            if !found.values.is_empty() {
                let end = offset.max(part.span.start + text[part.span.clone()].trim_end().len());
                return found
                    .values
                    .iter()
                    .map(|v| item(v, ItemKind::Value, escaped(&v.name), &(start..end)))
                    .collect();
            }
            if text[part.span.start..offset].trim().is_empty() { elements(offset..offset, "<") } else { Vec::new() }
        }
        Node::Open { name, attributes, .. } => {
            if offset <= name.end {
                return elements(word(part.span.start + 1), "");
            }
            let path: Vec<&str> = around.path.iter().copied().chain([&text[name.clone()]]).collect();
            let found = content(text, root, &path, context).unwrap_or_default();
            if let Some(a) =
                attributes.iter().find(|a| a.value.as_ref().is_some_and(|v| v.start <= offset && offset <= v.end))
            {
                let own = local(&text[a.name.clone()]);
                let of = found.attributes.iter().find(|d| d.name == own);
                let span = a.value.clone().unwrap_or_default();
                let values = of.into_iter().flat_map(|d| &d.values);
                return values.map(|v| item(v, ItemKind::Value, escaped(&v.name), &span)).collect();
            }
            // A name, not the place after a value.
            let start = text[..offset].trim_end_matches(is_name).len();
            if text[..start].ends_with(['"', '\'', '=']) {
                return Vec::new();
            }
            let replace = word(start);
            let has: Vec<&str> =
                attributes.iter().filter(|a| a.name.start != start).map(|a| local(&text[a.name.clone()])).collect();
            let valued = text[replace.end..].trim_start().starts_with('=');
            let fits = found.attributes.iter().filter(|d| !has.contains(&d.name.as_str()));
            fits.map(|d| {
                let insert = if valued { d.name.clone() } else { format!("{}=\"$1\"", d.name) };
                item(d, ItemKind::Property, insert, &replace)
            })
            .collect()
        }
        _ => Vec::new(),
    }
}

fn escaped(text: &str) -> String {
    crate::complete::escape(&text.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;"))
}

/// The children elements of the same name have in the file.
fn seen(text: &str, parts: &[Part], path: &[&str]) -> Vec<Described> {
    let Some(parent) = path.last() else { return Vec::new() };
    let mut open: Vec<&str> = Vec::new();
    let mut names = HashSet::new();
    let mut out = Vec::new();
    for part in parts {
        match &part.node {
            Node::Open { name, empty, .. } => {
                let name = &text[name.clone()];
                if open.last() == Some(parent) && !name.is_empty() && names.insert(name) {
                    out.push(Described { name: name.to_owned(), ..Described::default() });
                }
                if !empty {
                    open.push(name);
                }
            }
            Node::Close { name } => {
                if let Some(i) = open.iter().rposition(|n| *n == &text[name.clone()]) {
                    open.truncate(i);
                }
            }
            _ => {}
        }
    }
    out
}

pub fn hover(text: &str, offset: usize, context: &Context<'_>) -> Option<(Span, String)> {
    let parts = scan(text, &mut Vec::new());
    let mut path: Vec<&str> = Vec::new();
    let mut root: Option<&[Attribute]> = None;
    for part in &parts {
        let on = |s: &Span| s.start <= offset && offset <= s.end;
        match &part.node {
            Node::Open { name, attributes, empty } => {
                root.get_or_insert(attributes);
                path.push(&text[name.clone()]);
                if on(name) {
                    let about = content(text, root, &path, context)?.about?;
                    return Some((name.clone(), format!("**{}**\n\n{about}", &text[name.clone()])));
                }
                if let Some(a) = attributes.iter().find(|a| on(&a.name)) {
                    let own = &text[a.name.clone()];
                    let found = content(text, root, &path, context)?;
                    let about = found.attributes.into_iter().find(|d| d.name == local(own))?.about?;
                    return Some((a.name.clone(), format!("**{own}**\n\n{about}")));
                }
                if *empty {
                    path.pop();
                }
            }
            Node::Close { name } => {
                if on(name) {
                    let about = content(text, root, &path, context)?.about?;
                    return Some((name.clone(), format!("**{}**\n\n{about}", &text[name.clone()])));
                }
                if let Some(i) = path.iter().rposition(|n| *n == &text[name.clone()]) {
                    path.truncate(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Elements on their own lines, a level deeper each; an element with text in it stays as it is written.
pub fn format(text: &str, indent: &str) -> Option<String> {
    let mut problems = Vec::new();
    let parts = scan(text, &mut problems);
    if !problems.is_empty() || !check(text).is_empty() {
        return None;
    }
    // For each start tag, whether the element holds text, or keeps its blanks.
    let mut mixed = vec![false; parts.len()];
    let mut open: Vec<usize> = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        match &part.node {
            Node::Open { attributes, empty, .. } => {
                mixed[i] = attributes.iter().any(|a| {
                    &text[a.name.clone()] == "xml:space" && a.value.clone().is_some_and(|v| &text[v] == "preserve")
                });
                if !empty {
                    open.push(i);
                }
            }
            Node::Close { .. } => {
                // With nothing but text in it, blanks are its value.
                if let Some(o) = open.pop()
                    && i == o + 2
                    && matches!(parts[o + 1].node, Node::Text)
                {
                    mixed[o] = true;
                }
            }
            Node::CData => open.last().into_iter().for_each(|o| mixed[*o] = true),
            Node::Text if !is_blank(&text[part.span.clone()]) => open.last().into_iter().for_each(|o| mixed[*o] = true),
            _ => {}
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut raw = 0usize;
    let mut stack: Vec<usize> = Vec::new();
    let mut last_open = false;
    let mut gap = false;
    for (i, part) in parts.iter().enumerate() {
        let source = &text[part.span.clone()];
        if raw > 0 {
            // Inside an element that keeps its text.
            out.push_str(source);
            match &part.node {
                Node::Open { empty: false, .. } => raw += 1,
                Node::Close { .. } => {
                    raw -= 1;
                    if raw == 0 {
                        stack.pop();
                    }
                }
                _ => {}
            }
            last_open = false;
            continue;
        }
        let line = |out: &mut String, depth: usize, gap: bool| {
            if !out.is_empty() {
                // One blank line between two parts stays.
                out.push_str(if gap { "\n\n" } else { "\n" });
                out.push_str(&indent.repeat(depth));
            }
        };
        match &part.node {
            Node::Text => {
                gap = source.matches('\n').count() > 1;
                continue;
            }
            Node::Open { name, attributes, empty } => {
                line(&mut out, depth, gap && !last_open);
                let several = source.contains('\n');
                if several {
                    out.push_str(source);
                } else {
                    out.push('<');
                    out.push_str(&text[name.clone()]);
                    for a in attributes {
                        let value = a.value.clone()?;
                        let quote = &text[value.end..value.end + 1];
                        out.push_str(&format!(" {}={quote}{}{quote}", &text[a.name.clone()], &text[value]));
                    }
                    out.push_str(if *empty { "/>" } else { ">" });
                }
                last_open = !empty;
                if !empty {
                    stack.push(i);
                    if mixed[i] {
                        raw = 1;
                    } else {
                        depth += 1;
                    }
                }
            }
            Node::Close { name } => {
                depth = depth.saturating_sub(1);
                stack.pop();
                if !last_open {
                    line(&mut out, depth, false);
                }
                out.push_str(&format!("</{}>", &text[name.clone()]));
                last_open = false;
            }
            _ => {
                line(&mut out, depth, gap && !last_open);
                out.push_str(source);
                last_open = false;
            }
        }
        gap = false;
    }
    if text.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}
