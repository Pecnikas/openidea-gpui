//! Who links to a heading, a file or a label, and what changes with its name.

use super::page::{self, LabelUse, LinkKind, Page, Place, Use, label_key};
use super::project::{Around, Reached, encoded, fragment};
use super::{link_or_label, target};
use crate::Span;
use crate::support::{Change, Target};
use std::sync::Arc;

/// The heading or the file asked about: the caret is on it or on a link to it.
fn subject(around: &mut Around<'_>, offset: usize) -> Option<(String, Arc<Page>, Option<usize>)> {
    let own = around.own.clone();
    if own.label_named_at(offset).is_some() {
        return None;
    }
    if let (Some(link), _) = link_or_label(&own, offset) {
        let Reached::Page(path) = around.reach(link) else { return None };
        let page = around.page(&path)?;
        let heading = match fragment(link) {
            None => None,
            Some(name) => match page.place(name)? {
                Place::Heading(h) => page.headings.iter().position(|other| other.whole == h.whole),
                Place::Element(_) => return None,
            },
        };
        return Some((path, page, heading));
    }
    let heading = own.heading_at(offset)?;
    Some((around.path.to_owned(), own, Some(heading)))
}

/// The links to headings of the page at `path`: the file, its page, which link and which heading.
fn to_headings(around: &mut Around<'_>, path: &str, page: &Page) -> Vec<(String, Arc<Page>, usize, usize)> {
    let links = around.links_to(path).into_iter().filter_map(|(from, of, n)| {
        let Place::Heading(found) = page.place(fragment(&of.links[n])?)? else { return None };
        let heading = page.headings.iter().position(|h| h.whole == found.whole)?;
        Some((from, of, n, heading))
    });
    links.collect()
}

pub fn usages(around: &mut Around<'_>, offset: usize) -> Option<Vec<Target>> {
    let (path, page, heading) = subject(around, offset)?;
    if !around.read_all() {
        return None;
    }
    let spans: Vec<(String, Span)> = match heading {
        Some(heading) => {
            let links = to_headings(around, &path, &page).into_iter().filter(|(.., h)| *h == heading);
            let span = |of: &Page, n: usize| of.links[n].fragment.as_ref().map(|f| f.span.clone());
            links.filter_map(|(from, of, n, _)| Some((from, span(&of, n)?))).collect()
        }
        None => around.links_to(&path).into_iter().map(|(from, of, n)| (from, of.links[n].span.clone())).collect(),
    };
    Some(spans.into_iter().filter_map(|(from, span)| target(around, &from, span)).collect())
}

pub fn renamable(around: &mut Around<'_>, offset: usize) -> Option<Span> {
    let own = &around.own;
    if let Some((_, span)) = own.label_named_at(offset) {
        return Some(span);
    }
    Some(own.headings[own.heading_at(offset)?].span.clone()).filter(|s| !s.is_empty())
}

/// `None` when it can't have that name.
pub fn renamed(around: &mut Around<'_>, offset: usize, name: &str) -> Option<Vec<Change>> {
    let name = name.trim();
    if name.is_empty() || name.contains(['\n', '\r']) {
        return None;
    }
    let own = around.own.clone();
    let text = around.file.text;
    if let Some((label, _)) = own.label_named_at(offset) {
        return label_renamed(&own, label, name);
    }
    let renamed = own.heading_at(offset)?;
    let span = own.headings[renamed].span.clone();
    let after = format!("{}{name}{}", &text[..span.start], &text[span.end..]);
    let after = page::read(&after, around.vault);
    // Something else than a heading came of it.
    if after.headings.len() != own.headings.len() || !around.read_all() {
        return None;
    }
    let mut out = vec![Change { target: Target { file: None, span: span.clone() }, text: name.to_owned() }];
    let path = around.path.to_owned();
    for (from, of, n, heading) in to_headings(around, &path, &own) {
        let link = &of.links[n];
        let Some(written) = &link.fragment else { continue };
        // Of two headings with one name the second gives its number up.
        let (old, new) = (&own.headings[heading], &after.headings[heading]);
        let place = written.span.clone();
        let text = if link.kind == LinkKind::Wiki {
            if heading != renamed || new.text == old.text {
                continue;
            }
            // `one#two` keeps `one`.
            let kept = written.text.rsplit_once('#').map_or(String::new(), |(outer, _)| format!("{outer}#"));
            format!("{kept}{}", new.text)
        } else {
            if new.anchor == old.anchor {
                continue;
            }
            let Some(target) = target(around, &from, place.clone()) else { continue };
            let source = target.file.as_ref().map_or(around.file.text, |(_, t)| t);
            // A file that was changed since is not guessed at.
            let Some(before) = source.get(place.clone()) else { continue };
            if before.contains('%') { percent(&new.anchor) } else { encoded(&new.anchor, false) }
        };
        if from == path && place.start < span.end && span.start < place.end {
            continue;
        }
        out.extend(target(around, &from, place).map(|target| Change { target, text }));
    }
    Some(out)
}

fn percent(anchor: &str) -> String {
    let byte = |b: u8| if b.is_ascii() { (b as char).to_string() } else { format!("%{b:02X}") };
    anchor.bytes().map(byte).collect()
}

fn label_renamed(own: &Page, label: &page::Label, name: &str) -> Option<Vec<Change>> {
    let new = label_key(name);
    let taken = own.labels.contains_key(&new) && new != label_key(&label.name);
    if name.contains(['[', ']']) || name.starts_with('^') || taken {
        return None;
    }
    let change = |span: Span, text: String| Change { target: Target { file: None, span }, text };
    let used = |u: &LabelUse| match u.how {
        Use::Full => change(u.span.clone(), name.to_owned()),
        // What is shown stays.
        Use::Collapsed => change(u.whole.end - 1..u.whole.end - 1, name.to_owned()),
        Use::Shortcut => change(u.whole.end..u.whole.end, format!("[{name}]")),
    };
    let defined = label.defined.iter().map(|span| change(span.clone(), name.to_owned()));
    Some(defined.chain(label.used.iter().map(used)).collect())
}
