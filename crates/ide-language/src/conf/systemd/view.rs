//! What the editor shows of a file by itself: colours, Structure and folding.

use super::super::{MAX_CONF_BYTES, Paint, Span, TextIndex};
use super::parse::parse;
use crate::conf::hocon::secret::is_secret;
use crate::{FoldKind, FoldRange};
use ide_core::{OutlineItem, SymbolKind};

/// The colours of `text`, in order and without overlaps.
pub fn paints(text: &str) -> Vec<Paint> {
    let unit = parse(text);
    let mut out: Vec<Paint> = unit.comments.iter().map(|c| ((*c).into(), "comment")).collect();
    for section in &unit.sections {
        let name = section.name_span;
        out.push((name.start - 1..name.start, "punctuation.bracket"));
        out.push((name.into(), "keyword"));
        if text[name.end..].starts_with(']') {
            out.push((name.end..name.end + 1, "punctuation.bracket"));
        }
        for setting in &section.settings {
            out.push((setting.key_span.into(), "property"));
            let equals = setting.key_span.end + text[setting.key_span.end..].find('=').unwrap_or(0);
            out.push((equals..equals + 1, "operator"));
            value(setting.value_span, setting.value.as_str(), text, &unit.comments, &mut out);
        }
    }
    out.retain(|(r, _)| r.start < r.end);
    out.sort_by_key(|(r, _)| r.start);
    out
}

/// A value: `%i` and `$NAME` apart, comments between its lines left out.
fn value(span: Span, joined: &str, text: &str, comments: &[Span], out: &mut Vec<Paint>) {
    let name = match joined.to_ascii_lowercase().as_str() {
        "yes" | "no" | "true" | "false" | "on" | "off" => "constant",
        v if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) => "number",
        _ => "string",
    };
    let mut at = span.start;
    let mut put = |from: usize, to: usize, name| {
        if from < to {
            out.push((from..to, name));
        }
    };
    let raw = span.of(text);
    let mut i = 0;
    while i < raw.len() {
        let start = span.start + i;
        if let Some(comment) = comments.iter().find(|c| c.start == start) {
            put(at, start, name);
            at = comment.end;
            i = comment.end - span.start;
            continue;
        }
        let rest = &raw[i..];
        let word = |s: &str| s.bytes().take_while(|b| b.is_ascii_alphanumeric() || *b == b'_').count();
        let len = match rest.as_bytes()[0] {
            b'%' if rest[1..].starts_with(|c: char| c.is_ascii_alphabetic()) => 2,
            b'%' if rest.starts_with("%%") => {
                i += 2;
                continue;
            }
            b'$' if rest[1..].starts_with('{') => rest.find('}').map_or(0, |e| e + 1),
            b'$' => word(&rest[1..]) + usize::from(word(&rest[1..]) > 0),
            _ => 0,
        };
        if len > 0 {
            put(at, start, name);
            put(start, start + len, "variable");
            at = start + len;
        }
        i += len.max(rest.chars().next().map_or(1, char::len_utf8));
    }
    put(at, span.end, name);
}

/// Sections with their settings.
pub fn outline(text: &str) -> Vec<OutlineItem> {
    if text.len() > MAX_CONF_BYTES {
        return Vec::new();
    }
    let index = TextIndex::new(text);
    let sections = parse(text).sections.into_iter().map(|section| {
        let name = section.name_span;
        let mut item = index.item(section.name.clone(), None, SymbolKind::Module, section.span, name);
        let settings = section.settings.iter().map(|setting| {
            // `Environment=API_TOKEN=…`: the value may be a secret.
            let named = setting.value.split_whitespace().any(|w| w.split_once('=').is_some_and(|(n, _)| is_secret(n)));
            let hidden = named || setting.key.starts_with("SetCredential") || setting.value.is_empty();
            let detail = (!hidden).then(|| setting.value.chars().take(80).collect());
            let whole = setting.key_span.to(setting.value_span);
            index.item(setting.key.clone(), detail, SymbolKind::Property, whole, setting.key_span)
        });
        item.children = settings.collect();
        item
    });
    sections.collect()
}

/// Sections, values of several lines and runs of comments.
pub fn folding(text: &str) -> Vec<FoldRange> {
    if text.len() > MAX_CONF_BYTES {
        return Vec::new();
    }
    let index = TextIndex::new(text);
    let unit = parse(text);
    let mut out = Vec::new();
    let mut add = |span: Span, kind| {
        let (start_line, end_line) = (index.line_of(span.start), index.line_of(span.end));
        if start_line < end_line {
            out.push(FoldRange { start_line, end_line, kind });
        }
    };
    for section in &unit.sections {
        add(section.span, FoldKind::Region);
        section.settings.iter().for_each(|s| add(s.key_span.to(s.value_span), FoldKind::Region));
    }
    let mut run: Option<Span> = None;
    for comment in &unit.comments {
        run = match run {
            Some(r) if index.line_of(r.end) + 1 == index.line_of(comment.start) => Some(r.to(*comment)),
            before => {
                before.into_iter().for_each(|r| add(r, FoldKind::Comment));
                Some(*comment)
            }
        };
    }
    run.into_iter().for_each(|r| add(r, FoldKind::Comment));
    out.sort_by(|a, b| a.start_line.cmp(&b.start_line).then(b.end_line.cmp(&a.end_line)));
    out.dedup_by_key(|f| f.start_line);
    out
}
