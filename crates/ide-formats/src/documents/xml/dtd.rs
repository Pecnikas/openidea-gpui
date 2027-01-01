//! Document type definitions, in the file or beside it.

use super::{Content, Described};
use crate::Context;
use std::collections::HashMap;

const MAX_TEXT: usize = 4 << 20;

/// `%name;` replaced; a definition can build on others.
fn expanded(text: &str, entities: &HashMap<String, String>, depth: usize) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let name = after.split(';').next().unwrap_or_default();
        match entities.get(name).filter(|_| depth < 8 && after.len() > name.len() && out.len() < MAX_TEXT) {
            Some(value) => {
                out.push_str(&expanded(value, entities, depth + 1));
                rest = &after[name.len() + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out + rest
}

/// `"…"` or `'…'` at the start of `text`.
fn quoted(text: &str) -> Option<&str> {
    let text = text.trim_start();
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    text[1..].split(quote).next()
}

/// The declarations `<!…>` of a DTD with the comment before each.
fn declarations(text: &str) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    let mut comment = None;
    let mut rest = text;
    while let Some(i) = rest.find("<!") {
        rest = &rest[i..];
        if let Some(body) = rest.strip_prefix("<!--") {
            let end = body.find("-->").unwrap_or(body.len());
            comment = Some(body[..end].trim().to_owned());
            rest = body.get(end + 3..).unwrap_or_default();
            continue;
        }
        let mut quote = None;
        let end = rest.char_indices().find(|(_, c)| {
            match quote {
                Some(q) if q == *c => quote = None,
                Some(_) => {}
                None if matches!(c, '"' | '\'') => quote = Some(*c),
                None => return *c == '>',
            }
            false
        });
        let end = end.map_or(rest.len(), |(i, _)| i);
        out.push((rest[2..end].to_owned(), comment.take()));
        rest = rest.get(end + 1..).unwrap_or_default();
    }
    out
}

pub fn content(doctype: &str, path: &[&str], context: &Context<'_>) -> Option<Content> {
    let head = doctype.split('[').next().unwrap_or(doctype);
    let inner = doctype.split_once('[').and_then(|(_, rest)| rest.rsplit_once(']')).map_or("", |(inner, _)| inner);
    let mut external = None;
    if let Some(at) = head.find("SYSTEM") {
        external = quoted(&head[at + 6..]);
    } else if let Some(at) = head.find("PUBLIC") {
        let public = quoted(&head[at + 6..])?;
        let after = &head[at + 6..];
        external = quoted(&after[after.find(public)? + public.len() + 1..]);
    }
    let external = external.and_then(|location| (context.import)(location)).map(|(_, text)| text).unwrap_or_default();
    let all: Vec<_> = declarations(inner).into_iter().chain(declarations(&external)).collect();
    let mut entities: HashMap<String, String> = HashMap::new();
    for (body, _) in &all {
        let Some(rest) = body.strip_prefix("ENTITY").map(str::trim_start).and_then(|r| r.strip_prefix('%')) else {
            continue;
        };
        let rest = rest.trim_start();
        let name = rest.split_whitespace().next().unwrap_or_default();
        if let Some(value) = quoted(&rest[name.len()..]) {
            entities.entry(name.to_owned()).or_insert_with(|| value.to_owned());
        }
    }
    let mut elements: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut attributes: HashMap<String, Vec<Described>> = HashMap::new();
    for (body, comment) in &all {
        let body = expanded(body, &entities, 0);
        let mut words = body.split_whitespace();
        match (words.next(), words.next()) {
            (Some("ELEMENT"), Some(name)) => {
                let model = body[body.find(name).unwrap_or(0) + name.len()..].trim().to_owned();
                elements.entry(name.to_owned()).or_insert((model, comment.clone()));
            }
            (Some("ATTLIST"), Some(name)) => {
                let rest = &body[body.find(name).unwrap_or(0) + name.len()..];
                attributes.entry(name.to_owned()).or_default().extend(attribute_list(rest));
            }
            _ => {}
        }
    }
    if elements.is_empty() {
        return None;
    }
    let described = |name: &str| Described {
        name: name.to_owned(),
        about: elements.get(name).and_then(|(_, about)| about.clone()),
        ..Described::default()
    };
    let Some(name) = path.last() else {
        let root = head.split_whitespace().nth(1)?;
        return Some(Content { children: vec![described(root)], ..Content::default() });
    };
    let (model, about) = elements.get(*name)?;
    let mut children: Vec<Described> = Vec::new();
    if model == "ANY" {
        children = elements.keys().map(|n| described(n)).collect();
        children.sort_by(|a, b| a.name.cmp(&b.name));
    } else if model != "EMPTY" {
        for word in model.split(|c: char| !super::is_name(c)).filter(|w| !w.is_empty() && *w != "PCDATA") {
            if !children.iter().any(|c| c.name == word) {
                children.push(described(word));
            }
        }
    }
    let attributes = attributes.remove(*name).unwrap_or_default();
    Some(Content { children, attributes, values: Vec::new(), about: about.clone() })
}

/// `name TYPE #REQUIRED name (a|b) "a" …`
fn attribute_list(text: &str) -> Vec<Described> {
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let name = rest.split_whitespace().next().unwrap_or_default().to_owned();
        rest = rest[name.len()..].trim_start();
        let mut values = Vec::new();
        rest = rest.strip_prefix("NOTATION").unwrap_or(rest).trim_start();
        if rest.starts_with('(') {
            let end = rest.find(')').unwrap_or(rest.len() - 1);
            let named = |v: &str| Described { name: v.trim().to_owned(), ..Described::default() };
            values = rest[1..end.max(1)].split('|').map(named).filter(|v| !v.name.is_empty()).collect();
            rest = &rest[end + 1..];
        } else {
            rest = &rest[rest.find(char::is_whitespace).unwrap_or(rest.len())..];
        }
        rest = rest.trim_start();
        let required = rest.starts_with("#REQUIRED");
        if rest.starts_with('#') {
            let word = rest.split_whitespace().next().unwrap_or_default();
            rest = rest[word.len()..].trim_start();
            if word != "#FIXED" {
                out.push(Described { name, about: None, required, values });
                continue;
            }
        }
        if let Some(value) = quoted(rest) {
            rest = rest[1..].get(value.len() + 1..).unwrap_or_default().trim_start();
        }
        out.push(Described { name, about: None, required, values });
    }
    out
}
