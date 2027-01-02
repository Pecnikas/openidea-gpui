//! What a Markdown file has that links lead to or come from: headings, element ids, links and labels.

use crate::Span;
use pulldown_cmark::{BrokenLink, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd};
use regex::Regex;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Debug)]
pub struct Heading {
    pub level: usize,
    /// All of it, with its marks.
    pub whole: Span,
    /// What is between the marks.
    pub span: Span,
    /// As it is shown.
    pub text: String,
    /// As GitHub names it, with the number of a repeated one.
    pub anchor: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    Link,
    Image,
    /// `[label]: address`
    Definition,
    /// `<a href>` and `<img src>`
    Html,
    /// `[[note]]`
    Wiki,
}

/// The part of an address after its `#`.
#[derive(Clone, Debug)]
pub struct Fragment {
    pub span: Span,
    pub text: String,
}

/// A link to somewhere in the project, as far as its address tells.
#[derive(Clone, Debug)]
pub struct Link {
    pub kind: LinkKind,
    pub whole: Span,
    /// The address, or the name of a note.
    pub span: Span,
    /// The address without what comes after `?` or `#`.
    pub path_span: Span,
    /// That with its escapes read and `/` between folders; empty for a place in the file itself.
    pub path: String,
    pub fragment: Option<Fragment>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    /// `[text][label]`
    Full,
    /// `[label][]`
    Collapsed,
    /// `[label]`
    Shortcut,
}

/// A place that names a label.
#[derive(Clone, Debug)]
pub struct LabelUse {
    pub how: Use,
    pub whole: Span,
    pub span: Span,
}

/// Labels that differ in case or spaces are one.
#[derive(Clone, Debug, Default)]
pub struct Label {
    /// As the first definition writes it.
    pub name: String,
    pub address: String,
    pub defined: Vec<Span>,
    /// The first definition with its address.
    pub whole: Span,
    pub used: Vec<LabelUse>,
}

#[derive(Clone, Debug, Default)]
pub struct Page {
    pub headings: Vec<Heading>,
    /// `id` and `name` of its elements, and `{#id}` of its headings.
    pub ids: Vec<(String, usize)>,
    pub links: Vec<Link>,
    /// By [`label_key`].
    pub labels: HashMap<String, Label>,
    /// `[text][label]` with a label nobody defines.
    pub unknown: Vec<LabelUse>,
    /// Where Markdown means nothing.
    pub code: Vec<Span>,
    /// Of the text it was read from, where that was a file: see [`digest`].
    pub digest: u64,
}

/// Tells whether a text is still the one a page was read from.
pub fn digest(text: &str) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// What the parser takes labels to be the same by.
pub fn label_key(label: &str) -> String {
    label.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

pub fn options(wiki: bool) -> Options {
    let base = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM
        | Options::ENABLE_YAML_STYLE_METADATA_BLOCKS
        | Options::ENABLE_PLUSES_DELIMITED_METADATA_BLOCKS;
    if wiki { base | Options::ENABLE_WIKILINKS } else { base }
}

fn escaped(text: &str, at: usize) -> bool {
    text[..at].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 1
}

/// The first `mark` from `from` on that no backslash escapes.
fn unescaped(text: &str, from: usize, mark: char) -> Option<usize> {
    text.get(from..)?.match_indices(mark).map(|(i, _)| from + i).find(|i| !escaped(text, *i))
}

/// `%D0%B9` as what it stands for; `None` when that is no text.
pub fn decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let digits = bytes.get(i + 1..i + 3).and_then(|d| std::str::from_utf8(d).ok())?;
            out.push(u8::from_str_radix(digits, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Whether an address leads out of the project, or is filled in by some tool first.
fn elsewhere(address: &str) -> bool {
    static SCHEME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*:").expect("a valid pattern"));
    let mail = || address.contains('@') && !address.contains('/');
    SCHEME.is_match(address)
        || address.starts_with("//")
        || address.starts_with("\\\\")
        || address.starts_with(['@', '~'])
        || address.starts_with("www.")
        || address.contains(['{', '}', '*', '<', '>', '\n'])
        || address.contains("$(")
        || mail()
}

/// The link whose address is written at `span` and reads `address` without Markdown's escapes.
fn link(text: &str, kind: LinkKind, whole: Span, span: Span, address: &str) -> Option<Link> {
    let address = address.trim();
    if address.is_empty() || elsewhere(address) {
        return None;
    }
    let written = &text[span.clone()];
    let (before, fragment) = match address.split_once('#') {
        Some((before, after)) => (before, Some(after)),
        None => (address, None),
    };
    let hash = written.find('#').filter(|_| fragment.is_some()).map(|i| span.start + i);
    let end = hash.unwrap_or(span.end);
    let path_end = text[span.start..end].find('?').map_or(end, |i| span.start + i);
    let path = decoded(before.split('?').next().unwrap_or_default())?;
    let fragment = match fragment {
        // `#:~:text=` is for the browser.
        Some(f) => {
            let f = f.split(":~:").next().unwrap_or_default();
            let from = hash.map_or(span.end, |h| h + 1);
            Some(Fragment { span: from..span.end, text: decoded(f)? })
        }
        None => None,
    };
    Some(Link { kind, whole, path_span: span.start..path_end, path: path.replace('\\', "/"), fragment, span })
}

/// Where the address after `from` is written, in `<>` or up to a blank or `end`.
fn address_span(text: &str, from: usize, end: usize) -> Option<Span> {
    let rest = text.get(from..end)?;
    // An address may go on in the next line, of a block quote too.
    let start = from + rest.find(|c: char| !c.is_whitespace() && c != '>')?;
    if text[start..].starts_with('<') {
        let close = unescaped(text, start, '>').filter(|c| *c <= end)?;
        return Some(start + 1..close);
    }
    let len = text[start..end].find(char::is_whitespace).unwrap_or(end - start);
    Some(start..start + len)
}

/// The name in `[…]`, which ends at `end`.
fn last_brackets(text: &str, whole: &Span) -> Option<Span> {
    let end = whole.end.checked_sub(1).filter(|e| text[*e..].starts_with(']'))?;
    let open = text[whole.start..end].rmatch_indices('[').map(|(i, _)| whole.start + i);
    let open = open.into_iter().find(|i| !escaped(text, *i))?;
    Some(open + 1..end)
}

fn label_use(text: &str, kind: LinkType, whole: &Span, image: bool) -> Option<LabelUse> {
    let inner = whole.start + 1 + usize::from(image);
    let mut whole = whole.clone();
    // The parser leaves the empty brackets out.
    if kind == LinkType::Collapsed && !text[whole.clone()].ends_with("[]") && text[whole.end..].starts_with("[]") {
        whole.end += 2;
    }
    let (how, span) = match kind {
        LinkType::Reference | LinkType::ReferenceUnknown => (Use::Full, last_brackets(text, &whole)?),
        LinkType::Collapsed => (Use::Collapsed, inner..whole.end.checked_sub(3)?),
        LinkType::Shortcut => (Use::Shortcut, inner..whole.end.checked_sub(1)?),
        _ => return None,
    };
    text.get(span.clone())?;
    Some(LabelUse { how, whole, span })
}

/// Whether `[a][b]` is meant to be a link: not `list[a][b]`, `[1][2]` or something a tool fills in.
fn meant(text: &str, unknown: &LabelUse) -> bool {
    let whole = &text[unknown.whole.clone()];
    let label = &text[unknown.span.clone()];
    let shown = whole.strip_suffix(label_tail(whole, label)).unwrap_or_default().trim_start_matches('!');
    let shown = shown.trim_start_matches('[').trim_end_matches(']');
    let before = text[..unknown.whole.start].chars().next_back();
    let index = before.is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | ']' | ')' | '['));
    let number = |s: &str| s.chars().all(|c| c.is_ascii_digit() || matches!(c, ',' | '-' | ' '));
    let mark = label.starts_with(['^', '[', '@', '!']) || label.trim().is_empty();
    let filled = |s: &str| s.contains(['{', '}', '$', '<', '>']);
    !index && !mark && !filled(label) && !filled(shown) && !(number(label) && number(shown))
}

fn label_tail<'t>(whole: &'t str, label: &str) -> &'t str {
    &whole[whole.len().saturating_sub(label.len() + 2)..]
}

/// The addresses and ids of the elements in the HTML at `at`.
fn elements(text: &str, at: Span, page: &mut Page) {
    static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?(?:-->|$)").expect("a valid pattern"));
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<([A-Za-z][\w-]*)((?:\s+(?:"[^"]*"|'[^']*'|[^"'<>])*)?)>"#).expect("a valid pattern")
    });
    static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)(?:^|\s)(id|name|href|src)\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>`]+))"#)
            .expect("a valid pattern")
    });
    let html = &text[at.clone()];
    let hidden: Vec<Span> = COMMENT.find_iter(html).map(|m| m.range()).collect();
    for tag in TAG.captures_iter(html) {
        let (Some(whole), Some(rest)) = (tag.get(0), tag.get(2)) else { continue };
        if hidden.iter().any(|h| h.contains(&whole.start())) {
            continue;
        }
        let name = tag[1].to_ascii_lowercase();
        for attribute in ATTRIBUTE.captures_iter(rest.as_str()) {
            let Some(value) = attribute.iter().skip(2).flatten().next() else { continue };
            let from = at.start + rest.start() + value.start();
            let span = from..from + value.len();
            match (attribute[1].to_ascii_lowercase().as_str(), name.as_str()) {
                ("id", _) | ("name", "a") => page.ids.push((value.as_str().to_owned(), at.start + whole.start())),
                ("href", "a") | ("src", "img") => {
                    let whole = at.start + whole.start()..at.start + whole.end();
                    let address = value.as_str().replace("&amp;", "&");
                    page.links.extend(link(text, LinkKind::Html, whole, span, &address));
                }
                _ => {}
            }
        }
    }
}

/// `[[note#heading|shown]]`
fn wiki(text: &str, whole: Span) -> Option<Link> {
    let start = whole.start + text[whole.clone()].find("[[")? + 2;
    let inner = &text[start..whole.end.checked_sub(2)?];
    // In a table the bar is escaped.
    let name = inner.split('|').next()?.trim_end_matches('\\');
    let span = start..start + name.len();
    if name.trim().is_empty() || elsewhere(name) {
        return None;
    }
    let (path, fragment) = match name.split_once('#') {
        Some((path, f)) => {
            let from = start + path.len() + 1;
            (path, Some(Fragment { span: from..span.end, text: f.trim().to_owned() }))
        }
        None => (name, None),
    };
    // `note^block` names a paragraph.
    let path = path.split('^').next().unwrap_or_default();
    let path_span = start..start + path.len();
    Some(Link { kind: LinkKind::Wiki, whole, span, path_span, path: path.trim().to_owned(), fragment })
}

/// `{#id}` after a heading, for the tools that read it.
fn explicit_id(heading: &str) -> Option<(&str, &str)> {
    let open = heading.trim_end().strip_suffix('}')?.rfind('{')?;
    let inner = heading[open + 1..].trim_end().trim_end_matches('}');
    let id = inner.split_whitespace().find_map(|w| w.trim_start_matches(':').strip_prefix('#'))?;
    Some((heading[..open].trim_end(), id))
}

/// Reads `text`; `wiki`: whether `[[…]]` is a link.
pub fn read(text: &str, wiki: bool) -> Page {
    let mut page = Page::default();
    let unknown = RefCell::new(Vec::new());
    let broken = |link: BrokenLink<'_>| {
        if link.link_type == LinkType::Reference {
            unknown.borrow_mut().push(link.span);
        }
        None::<(CowStr<'_>, CowStr<'_>)>
    };
    let parser = Parser::new_with_broken_link_callback(text, options(wiki), Some(broken));
    for (name, def) in parser.reference_definitions().iter() {
        let label = page.labels.entry(label_key(name)).or_default();
        label.address = def.dest.to_string();
        label.whole = def.span.clone();
    }
    let mut slugs = HashMap::new();
    // The heading being read, how deep in images it is, and where its content is.
    let mut heading: Option<(Heading, usize, Option<Span>)> = None;
    let mut parser = parser.into_offset_iter();
    for (event, range) in parser.by_ref() {
        if let Some((open, images, content)) = heading.as_mut() {
            if !matches!(event, Event::End(_)) {
                let all = content.get_or_insert_with(|| range.clone());
                all.end = all.end.max(range.end);
            }
            match &event {
                Event::Start(Tag::Image { .. }) => *images += 1,
                Event::End(TagEnd::Image) => *images -= 1,
                Event::Text(t) if *images == 0 => open.text.push_str(t),
                Event::Code(t) if *images == 0 => open.text.push_str(t.trim()),
                Event::SoftBreak | Event::HardBreak => open.text.push(' '),
                Event::End(TagEnd::Heading(_)) => {
                    let Some((mut done, _, content)) = heading.take() else { continue };
                    done.text = done.text.split_whitespace().collect::<Vec<_>>().join(" ");
                    done.anchor = ide_language::heading_anchor(&mut slugs, &done.text);
                    done.span = content.unwrap_or(range.end..range.end);
                    if let Some((before, id)) = explicit_id(&done.text) {
                        page.ids.push((id.to_owned(), done.whole.start));
                        let plain = ide_language::heading_anchor(&mut HashMap::new(), before);
                        page.ids.push((plain, done.whole.start));
                    }
                    page.headings.push(done);
                    continue;
                }
                _ => {}
            }
        }
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                let range = range.start..range.start + text[range.clone()].trim_end().len();
                let new = Heading {
                    level: level as usize,
                    whole: range.clone(),
                    span: range,
                    text: String::new(),
                    anchor: String::new(),
                };
                heading = Some((new, 0, None));
            }
            Event::Start(Tag::Link { link_type, dest_url, .. }) => {
                target(text, &mut page, range, link_type, &dest_url, false);
            }
            Event::Start(Tag::Image { link_type, dest_url, .. }) => {
                target(text, &mut page, range, link_type, &dest_url, true);
            }
            Event::Start(Tag::HtmlBlock) | Event::InlineHtml(_) => elements(text, range, &mut page),
            Event::Start(Tag::CodeBlock(_) | Tag::MetadataBlock(_)) | Event::Code(_) => page.code.push(range),
            _ => {}
        }
    }
    drop(parser);
    definitions(text, &mut page);
    for whole in unknown.into_inner() {
        let found = label_use(text, LinkType::Reference, &whole, false).filter(|u| meant(text, u));
        page.unknown.extend(found);
    }
    page.unknown.sort_by_key(|u| u.span.start);
    page.unknown.dedup_by_key(|u| u.span.start);
    page.links.sort_by_key(|l| (l.whole.start, l.span.start));
    page
}

fn target(text: &str, page: &mut Page, range: Span, kind: LinkType, address: &str, image: bool) {
    match kind {
        LinkType::Inline => {
            // From the back: the text can have links' brackets of its own.
            let end = range.end.saturating_sub(1);
            let Some(span) = inline_address(text, &range, end) else { return };
            let kind = if image { LinkKind::Image } else { LinkKind::Link };
            page.links.extend(link(text, kind, range, span, address));
        }
        LinkType::WikiLink { .. } => page.links.extend(wiki(text, range)),
        LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut => {
            let Some(found) = label_use(text, kind, &range, image) else { return };
            if let Some(label) = page.labels.get_mut(&label_key(&text[found.span.clone()])) {
                label.used.push(found);
            }
        }
        _ => {}
    }
}

/// The address of the inline link at `whole`: after the `](` its text ends with.
fn inline_address(text: &str, whole: &Span, end: usize) -> Option<Span> {
    let bytes = text.as_bytes();
    let (mut depth, mut at) = (0usize, whole.start);
    while at < end {
        match bytes[at] {
            b'\\' => at += 1,
            b'`' => {
                let ticks = bytes[at..end].iter().take_while(|b| **b == b'`').count();
                let mut rest = at + ticks;
                // Skips the code when its end is there.
                while rest < end {
                    let run = bytes[rest..end].iter().take_while(|b| **b == b'`').count();
                    if run == ticks {
                        break;
                    }
                    rest += run.max(1);
                }
                at = if rest < end { rest + ticks } else { at + ticks };
                continue;
            }
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return bytes.get(at + 1).filter(|b| **b == b'(').and_then(|_| address_span(text, at + 2, end));
                }
            }
            _ => {}
        }
        at += 1;
    }
    None
}

/// The parser keeps the first definition of a label; the others are looked for between what it read.
fn definitions(text: &str, page: &mut Page) {
    static DEFINITION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^(?:[ \t>]|[-*+][ \t]|\d+[.)][ \t])*\[((?:[^\]\\\n]|\\.)+)\]:").expect("a valid pattern")
    });
    if page.labels.is_empty() {
        return;
    }
    let mut found = Vec::new();
    for (key, label) in &mut page.labels {
        let start = label.whole.start;
        let Some(close) = unescaped(text, start, ']') else { continue };
        let name = start + 1..close;
        label.name = text[name.clone()].to_owned();
        label.defined.push(name);
        if let Some(span) = address_span(text, close + 2, label.whole.end) {
            found.extend(link(text, LinkKind::Definition, label.whole.clone(), span, &label.address));
        }
        debug_assert_eq!(*key, label_key(&label.name));
    }
    page.links.append(&mut found);
    for name in DEFINITION.captures_iter(text).filter_map(|c| c.get(1)) {
        let in_code = page.code.iter().any(|c| c.contains(&name.start()));
        let label = page.labels.get_mut(&label_key(name.as_str())).filter(|_| !in_code);
        if let Some(label) = label.filter(|l| !l.defined.iter().any(|d| d.start == name.start())) {
            label.defined.push(name.range());
        }
    }
}

/// Reads an MDX file as a target of links; its JSX is not looked into.
pub fn read_mdx(text: &str, wiki: bool) -> Page {
    let plain = ide_language::mdx_without_jsx(text);
    let mut page = read(&plain, wiki);
    let starts = |t: &str| std::iter::once(0).chain(t.match_indices('\n').map(|(i, _)| i + 1)).collect::<Vec<_>>();
    let (from, to) = (starts(&plain), starts(text));
    let end = |starts: &[usize], row: usize, len: usize| starts.get(row + 1).map_or(len, |n| n - 1);
    // A line keeps its end.
    let back = |at: usize| {
        let row = from.partition_point(|s| *s <= at) - 1;
        let rest = end(&from, row, plain.len()) - at;
        end(&to, row, text.len()).saturating_sub(rest).max(to[row])
    };
    let moved = |span: &mut Span| *span = back(span.start)..back(span.end).max(back(span.start));
    for heading in &mut page.headings {
        moved(&mut heading.whole);
        moved(&mut heading.span);
    }
    for link in &mut page.links {
        for span in [&mut link.whole, &mut link.span, &mut link.path_span] {
            moved(span);
        }
        if let Some(fragment) = &mut link.fragment {
            moved(&mut fragment.span);
        }
    }
    let mut own = Page::default();
    elements(text, 0..text.len(), &mut own);
    page.ids = page.ids.into_iter().map(|(id, at)| (id, back(at))).chain(own.ids).collect();
    page
}

/// Anchors as other tools than GitHub write them: one dash for whatever is between two words.
pub fn loose(text: &str) -> String {
    let words = text.split(|c: char| !(c.is_alphanumeric() || is_mark(c)));
    words.filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-").to_lowercase()
}

/// Vowel signs and accents are part of a word.
fn is_mark(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{610}'..='\u{61a}' | '\u{64b}'..='\u{65f}' | '\u{900}'..='\u{dff}')
}

pub enum Place<'p> {
    Heading(&'p Heading),
    /// Bytes of the text.
    Element(usize),
}

impl Page {
    /// What `#fragment` names. GitHub's anchor comes first, then what other tools would make of a heading.
    pub fn place(&self, fragment: &str) -> Option<Place<'_>> {
        let want = fragment.strip_prefix("user-content-").unwrap_or(fragment);
        let lower = want.to_lowercase();
        if let Some(found) = self.headings.iter().find(|h| h.anchor == lower) {
            return Some(Place::Heading(found));
        }
        if let Some((_, at)) = self.ids.iter().find(|(id, _)| id == want || *id == lower) {
            return Some(Place::Element(*at));
        }
        let wanted = loose(want);
        if wanted.is_empty() {
            return None;
        }
        let bare = |h: &Heading| loose(&h.anchor.replace('_', "")) == wanted;
        let like = |h: &&Heading| loose(&h.anchor) == wanted || loose(&h.text) == wanted || bare(h);
        if let Some(found) = self.headings.iter().find(like) {
            return Some(Place::Heading(found));
        }
        // The second of two is `-2` for some tools, `-1` for GitHub.
        let (base, number) = wanted.rsplit_once('-')?;
        let number: usize = number.parse().ok()?;
        let mut same = self.headings.iter().filter(|h| loose(&h.text) == base);
        same.nth(number.checked_sub(1)?).filter(|_| number > 1).map(Place::Heading)
    }

    pub fn heading_at(&self, offset: usize) -> Option<usize> {
        self.headings.iter().position(|h| h.whole.start <= offset && offset <= h.whole.end)
    }

    /// The innermost link around `offset`.
    pub fn link_at(&self, offset: usize) -> Option<&Link> {
        let around = self.links.iter().filter(|l| l.whole.start <= offset && offset <= l.whole.end);
        around.min_by_key(|l| l.whole.len())
    }

    /// The label named around `offset`, and that use of it.
    pub fn label_use_at(&self, offset: usize) -> Option<(&Label, &LabelUse)> {
        let uses = self.labels.values().flat_map(|l| l.used.iter().map(move |u| (l, u)));
        let around = uses.filter(|(_, u)| u.whole.start <= offset && offset <= u.whole.end);
        around.min_by_key(|(_, u)| u.whole.len())
    }

    /// The label whose name is at `offset`, in a definition or in a use.
    pub fn label_named_at(&self, offset: usize) -> Option<(&Label, Span)> {
        let on = |s: &Span| s.start <= offset && offset <= s.end;
        self.labels.values().find_map(|l| {
            let span = l.defined.iter().chain(l.used.iter().map(|u| &u.span)).find(|s| on(s))?;
            Some((l, span.clone()))
        })
    }
}
