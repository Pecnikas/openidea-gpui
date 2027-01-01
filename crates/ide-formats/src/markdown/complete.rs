//! Files, headings and labels while the address of a link is typed. The link isn't one yet, so only its line is read.

use super::page::{Heading, Link, LinkKind, decoded};
use super::project::{Around, Reached, encoded, is_markdown, join, stem};
use crate::complete::escape;
use crate::{Entry, Item, ItemKind, Span};
use ide_docker::dockerfile::parent;
use regex::Regex;
use std::collections::HashMap;
use std::sync::LazyLock;

fn item(label: impl Into<String>, kind: ItemKind, insert: &str, replace: &Span) -> Item {
    Item {
        label: label.into(),
        kind,
        detail: None,
        documentation: None,
        insert: escape(insert),
        replace: replace.clone(),
        deprecated: false,
        required: false,
    }
}

/// Where what is typed at `offset` ends.
fn end_of(text: &str, offset: usize, stops: &[char]) -> usize {
    let rest = &text[offset..];
    rest.find(|c: char| c == '\n' || c == '\r' || stops.contains(&c)).map_or(text.len(), |i| offset + i)
}

pub fn complete(around: &mut Around<'_>, offset: usize) -> Vec<Item> {
    static DEFINITION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[ \t>]*\[(?:[^\]\\]|\\.)+\]:[ \t]*(<?)([^>]*)$").expect("a valid pattern"));
    let text = around.file.text;
    if around.own.code.iter().any(|c| c.start < offset && offset < c.end) {
        return Vec::new();
    }
    let line = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let before = &text[line..offset];
    if around.vault
        && let Some(open) = before.rfind("[[").map(|i| i + 2).filter(|i| !before[*i..].contains(['|', ']']))
    {
        return note(around, line + open, offset);
    }
    let address = before.rfind("](").map(|i| i + 2);
    let label = before.rfind("][").map(|i| i + 2);
    if let Some(from) = address.filter(|a| label.is_none_or(|l| l < *a)) {
        let typed = &before[from..];
        let angle = typed.starts_with('<');
        let open = |c: char| typed.matches(c).count();
        let closed = if angle { typed.contains('>') } else { open(')') > open('(') || typed.contains([' ', '\t']) };
        return if closed {
            Vec::new()
        } else {
            self::address(around, line + from + usize::from(angle), offset, angle)
        };
    }
    if let Some(from) = label.filter(|l| !before[*l..].contains([']', '['])) {
        let replace = line + from..end_of(text, offset, &[']', '[', '(']);
        let mut labels: Vec<_> = around.own.labels.values().collect();
        labels.sort_by_key(|l| l.whole.start);
        let of = |l: &&super::page::Label| Item {
            detail: Some(l.address.clone()).filter(|a| !a.is_empty()),
            ..item(&l.name, ItemKind::Variable, &l.name, &replace)
        };
        return labels.iter().map(of).collect();
    }
    if let Some(found) = DEFINITION.captures(before)
        && let (Some(angle), Some(typed)) = (found.get(1), found.get(2))
        && (!angle.is_empty() || !typed.as_str().contains([' ', '\t']))
    {
        return self::address(around, line + typed.start(), offset, !angle.is_empty());
    }
    Vec::new()
}

/// The path or the heading of the address that starts at `from`.
fn address(around: &mut Around<'_>, from: usize, offset: usize, angle: bool) -> Vec<Item> {
    let text = around.file.text;
    let typed = &text[from..offset];
    let ends: &[char] = if angle { &['>'] } else { &[')', ' ', '\t', '>'] };
    if let Some(hash) = typed.find('#') {
        let Some(path) = decoded(typed[..hash].split('?').next().unwrap_or_default()) else { return Vec::new() };
        let span = from..from + hash;
        let link = Link {
            kind: LinkKind::Link,
            whole: span.clone(),
            path_span: span.clone(),
            span,
            path: path.replace('\\', "/"),
            fragment: None,
        };
        let replace = from + hash + 1..end_of(text, offset, ends);
        return headings(around, &link, |h| encoded(&h.anchor, angle), &replace);
    }
    if typed.contains(['?', '{', '$', ':']) || typed.starts_with("//") {
        return Vec::new();
    }
    let part = typed.rfind('/').map_or(0, |i| i + 1);
    let Some(folder) = decoded(&typed[..part]) else { return Vec::new() };
    let base = if typed.starts_with('/') { "." } else { parent(around.path) };
    let Some(folder) = join(base, &folder) else { return Vec::new() };
    let image = {
        // `![` before the text of the link.
        let shown = text[..from].rfind("](").and_then(|close| {
            let mut depth = 0usize;
            text[..=close].char_indices().rev().find(|(_, c)| {
                depth = if *c == ']' {
                    depth + 1
                } else if *c == '[' {
                    depth.saturating_sub(1)
                } else {
                    depth
                };
                depth == 0
            })
        });
        shown.is_some_and(|(open, _)| text[..open].ends_with('!'))
    };
    let replace = from + part..end_of(text, offset, &[ends, &['/', '#', '?']].concat());
    let hidden = !typed[part..].starts_with('.');
    let mut names = around.files.list(&folder);
    names.retain(|(name, _)| {
        let own = join(&folder, name).as_deref() == Some(around.path);
        !own && !(hidden && (name.starts_with('.') || name == "node_modules"))
    });
    let rank = |(name, entry): &(String, Entry)| match entry {
        Entry::File if image && is_image(name) || !image && is_markdown(name) => 0,
        Entry::Folder => 1,
        Entry::File => 2,
    };
    names.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    let of = |(name, entry): &(String, Entry)| {
        let slash = if *entry == Entry::Folder && !text[replace.end..].starts_with('/') { "/" } else { "" };
        let shown = if *entry == Entry::Folder { format!("{name}/") } else { name.clone() };
        item(shown, ItemKind::File, &format!("{}{slash}", encoded(name, angle)), &replace)
    };
    names.iter().map(of).collect()
}

fn is_image(name: &str) -> bool {
    const KINDS: [&str; 9] = ["png", "jpg", "jpeg", "gif", "svg", "webp", "avif", "bmp", "ico"];
    name.rsplit_once('.').is_some_and(|(_, e)| KINDS.iter().any(|k| e.eq_ignore_ascii_case(k)))
}

/// The headings of the file `link` leads to.
fn headings(around: &mut Around<'_>, link: &Link, insert: impl Fn(&Heading) -> String, replace: &Span) -> Vec<Item> {
    let Reached::Page(path) = around.reach(link) else { return Vec::new() };
    let Some(page) = around.page(&path) else { return Vec::new() };
    let of = |h: &Heading| Item {
        detail: Some(format!("{} {}", "#".repeat(h.level), h.text)),
        ..item(if link.kind == LinkKind::Wiki { &h.text } else { &h.anchor }, ItemKind::Value, &insert(h), replace)
    };
    page.headings.iter().filter(|h| !h.anchor.is_empty()).map(of).collect()
}

/// `[[note` or `[[note#heading`.
fn note(around: &mut Around<'_>, from: usize, offset: usize) -> Vec<Item> {
    let text = around.file.text;
    let typed = &text[from..offset];
    if let Some(hash) = typed.find('#') {
        let last = typed.rfind('#').unwrap_or(hash);
        let span = from..from + hash;
        let link = Link {
            kind: LinkKind::Wiki,
            whole: span.clone(),
            path_span: span.clone(),
            span,
            path: typed[..hash].trim().to_owned(),
            fragment: None,
        };
        let replace = from + last + 1..end_of(text, offset, &[']', '|']);
        return headings(around, &link, |h| h.text.clone(), &replace);
    }
    let replace = from..end_of(text, offset, &[']', '|', '#']);
    let own = around.path.to_owned();
    let Some(names) = around.names() else { return Vec::new() };
    let notes: Vec<&String> = names.iter().filter(|p| is_markdown(p) && **p != own).collect();
    let mut same: HashMap<String, usize> = HashMap::new();
    notes.iter().for_each(|p| *same.entry(stem(p).to_lowercase()).or_default() += 1);
    let of = |path: &&String| {
        // The folder tells two of one name apart.
        let name = match same.get(&stem(path).to_lowercase()) {
            Some(1) => stem(path),
            _ => path.rsplit_once('.').map_or(path.as_str(), |(p, _)| p),
        };
        let detail = Some(parent(path).to_owned()).filter(|f| f != ".");
        Item { detail, ..item(name, ItemKind::File, name, &replace) }
    };
    notes.iter().map(of).collect()
}
