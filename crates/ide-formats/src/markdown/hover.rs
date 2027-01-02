//! Where the link at the pointer leads, with the start of what is there.

use super::page::{Link, Page, Place, options};
use super::project::{Around, Reached, fragment};
use super::{link_or_label, page};
use crate::Span;
use pulldown_cmark::{BrokenLink, CowStr, Event, LinkType, Parser, Tag};

const MAX_LINES: usize = 12;
const MAX_BYTES: usize = 800;

pub fn hover(around: &mut Around<'_>, offset: usize) -> Option<(Span, String)> {
    let own = around.own.clone();
    let (whole, link) = match link_or_label(&own, offset) {
        (Some(link), _) => (link.whole.clone(), link),
        (_, Some((label, used))) => {
            let link = own.links.iter().find(|l| l.kind == page::LinkKind::Definition && l.whole == label.whole);
            // An address on the web is all there is to say.
            let Some(link) = link else {
                return (!label.address.is_empty()).then(|| (used.whole.clone(), code(&label.address)));
            };
            (used.whole.clone(), link)
        }
        _ => return None,
    };
    Some((whole, about(around, link)?))
}

fn code(text: &str) -> String {
    if text.contains('`') { format!("`` {text} ``") } else { format!("`{text}`") }
}

fn about(around: &mut Around<'_>, link: &Link) -> Option<String> {
    let path = match around.reach(link) {
        Reached::Page(path) => path,
        Reached::File(path) => return Some(code(&path)),
        Reached::Folder(path) => return Some(code(&format!("{}/", path.trim_start_matches('.')))),
        _ => return None,
    };
    around.bring_up_to_date(&path);
    let page = around.page(&path)?;
    let text = around.snapshot(&path)?;
    let (heading, from) = match fragment(link).map(|f| page.place(f)) {
        None => (page.headings.first(), page.headings.first().map_or(0, |h| h.whole.end)),
        Some(Some(Place::Heading(heading))) => (Some(heading), heading.whole.end),
        Some(Some(Place::Element(at))) => (None, at),
        Some(None) => return Some(code(&path)),
    };
    let mut out = code(&path);
    if let Some(heading) = heading {
        out.push_str(&format!("\n\n**{}**", literal(&heading.text)));
    }
    let start = start_of(&text, &page, from);
    if !start.is_empty() {
        out.push_str("\n\n");
        out.push_str(&start);
    }
    Some(out)
}

/// `text` with nothing in it that Markdown would take for its own.
fn literal(text: &str) -> String {
    let mark = |c: char| matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '&' | '~');
    text.chars().flat_map(|c| mark(c).then_some('\\').into_iter().chain([c])).collect()
}

/// The first blocks after `from`, up to the next heading. Without pictures and HTML, and with the text of links alone:
/// their addresses are not from here.
fn start_of(text: &str, page: &Page, from: usize) -> String {
    let end = page.headings.iter().map(|h| h.whole.start).find(|s| *s >= from).unwrap_or(text.len());
    let Some(section) = text.get(from..end.max(from)) else { return String::new() };
    let label = |link: BrokenLink<'_>| {
        let whole = matches!(link.link_type, LinkType::Reference | LinkType::Collapsed);
        whole.then_some((CowStr::Borrowed(""), CowStr::Borrowed("")))
    };
    let mut out: Vec<String> = Vec::new();
    let (mut depth, mut block, mut cuts) = (0usize, 0..0, Vec::<Span>::new());
    let mut fenced = false;
    // The links that are open: where the text of each begins and ends.
    let mut links: Vec<(Span, Option<Span>)> = Vec::new();
    let (mut lines, mut bytes) = (0, 0);
    let parser = Parser::new_with_broken_link_callback(section, options(false), Some(label));
    for (event, range) in parser.into_offset_iter() {
        if let Some((whole, inner)) = links.last_mut()
            && !(matches!(event, Event::End(_)) && range == *whole)
        {
            let inner = inner.get_or_insert_with(|| range.clone());
            inner.end = inner.end.max(range.end);
        }
        if depth == 0 && matches!(event, Event::Start(_)) {
            (block, cuts) = (range.clone(), Vec::new());
        }
        match &event {
            Event::Start(tag) => {
                depth += 1;
                match tag {
                    Tag::Link { link_type, .. } if !matches!(link_type, LinkType::Autolink | LinkType::Email) => {
                        links.push((range, None));
                    }
                    Tag::Image { .. } | Tag::HtmlBlock | Tag::MetadataBlock(_) => cuts.push(range),
                    Tag::CodeBlock(kind) if depth == 1 => fenced = kind.is_fenced(),
                    _ => {}
                }
                continue;
            }
            Event::End(end) => {
                depth -= 1;
                if *end == pulldown_cmark::TagEnd::Link && links.last().is_some_and(|(whole, _)| *whole == range) {
                    let (whole, inner) = links.pop().unwrap_or_default();
                    let inner = inner.unwrap_or(whole.end..whole.end);
                    cuts.extend([whole.start..inner.start, inner.end..whole.end]);
                }
            }
            Event::InlineHtml(_) | Event::FootnoteReference(_) => cuts.push(range),
            _ => {}
        }
        if depth > 0 || !matches!(event, Event::End(_)) {
            continue;
        }
        let shown = without(section, &block, &mut cuts);
        if shown.trim().is_empty() {
            continue;
        }
        let kept: Vec<&str> = shown.trim_end().lines().take(MAX_LINES - lines).collect();
        let whole = kept.len() == shown.trim_end().lines().count();
        let mut kept = kept.join("\n");
        if kept.len() > MAX_BYTES - bytes {
            let cut = (0..=MAX_BYTES - bytes).rev().find(|i| kept.is_char_boundary(*i)).unwrap_or(0);
            // Not in the middle of a word or of what is marked.
            let cut = kept[..cut].rfind(char::is_whitespace).unwrap_or(cut);
            kept.truncate(cut);
        } else if whole {
            lines += kept.lines().count();
            bytes += kept.len();
            out.push(kept);
            fenced = false;
            if lines >= MAX_LINES || bytes >= MAX_BYTES {
                break;
            }
            continue;
        }
        if fenced {
            let mark = kept.trim_start();
            let c = mark.chars().next().unwrap_or('`');
            let mark: String = mark.chars().take_while(|m| *m == c).collect();
            kept.push_str(&format!("\n{mark}"));
        }
        out.push(kept);
        out.push("…".to_owned());
        break;
    }
    out.retain(|b| !b.trim().is_empty());
    out.join("\n\n")
}

/// The block without what is in `cuts`.
fn without(text: &str, block: &Span, cuts: &mut [Span]) -> String {
    cuts.sort_by_key(|c| (c.start, c.end));
    let (mut out, mut at) = (String::new(), block.start);
    for cut in cuts {
        if cut.start > at {
            out.push_str(&text[at..cut.start.min(block.end)]);
        }
        at = at.max(cut.end);
    }
    out.push_str(text.get(at..block.end).unwrap_or_default());
    out
}
