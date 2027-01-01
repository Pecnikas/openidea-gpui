//! What the editor shows of a file by itself: colours, Structure and folding.

use super::super::{MAX_CONF_BYTES, Paint, Span, TextIndex};
use super::lex::{Tok, tokens};
use super::parse::{Array, Field, IncludeKind, Member, Object, Part, Root, Value, parse, render_path};
use super::secret;
use crate::{FoldKind, FoldRange};
use ide_core::{OutlineItem, SymbolKind};

/// The colours of `text`, in order and without overlaps.
pub fn paints(text: &str) -> Vec<Paint> {
    let mut keys = Vec::new();
    let mut calls = Vec::new();
    match &parse(text).root {
        Root::Object(object) => key_spans(object, &mut keys, &mut calls),
        Root::Array(array) => array.items.iter().for_each(|v| value_spans(v, &mut keys, &mut calls)),
    }
    let (mut keys, mut calls) = (keys.into_iter().peekable(), calls.into_iter().peekable());
    let mut out: Vec<Paint> = Vec::new();
    for token in tokens(text).0 {
        let span = token.span;
        while keys.next_if(|k| k.end <= span.start).is_some() {}
        while calls.next_if(|c| c.end <= span.start).is_some() {}
        if keys.peek().is_some_and(|k| k.start <= span.start && span.end <= k.end) {
            if token.tok != Tok::Space {
                out.push((span.into(), "property"));
            }
            continue;
        }
        let in_call = calls.peek().is_some_and(|c| c.start <= span.start && span.end <= c.end);
        let raw = span.of(text);
        let name = match token.tok {
            Tok::Newline | Tok::Space | Tok::Bad => continue,
            Tok::Comment => "comment",
            Tok::Comma => "punctuation.delimiter",
            Tok::Colon | Tok::Equals | Tok::PlusEquals => "operator",
            Tok::OpenCurly | Tok::CloseCurly | Tok::OpenSquare | Tok::CloseSquare => "punctuation.bracket",
            Tok::Quoted => {
                escapes(raw, span, &mut out);
                continue;
            }
            Tok::Triple => "string",
            Tok::Unquoted if in_call => "keyword",
            Tok::Unquoted => "string",
            Tok::Number => "number",
            Tok::Bool | Tok::Null => "constant",
            Tok::Substitution => {
                let open = span.start + if raw.starts_with("${?") { 3 } else { 2 };
                let close = if raw.ends_with('}') { span.end - 1 } else { span.end };
                for (from, to, name) in [
                    (span.start, open, "punctuation.special"),
                    (open, close, "variable"),
                    (close, span.end, "punctuation.special"),
                ] {
                    if from < to {
                        out.push((from..to, name));
                    }
                }
                continue;
            }
        };
        out.push((span.into(), name));
    }
    out
}

/// A quoted string with its escapes apart.
fn escapes(raw: &str, span: Span, out: &mut Vec<Paint>) {
    let mut from = 0;
    let mut at = 0;
    while let Some(found) = raw[at..].find('\\') {
        let start = at + found;
        let mut end = start + 1 + raw[start + 1..].chars().next().map_or(0, char::len_utf8);
        if raw[start + 1..].starts_with('u') {
            end += raw[end..].bytes().take(4).take_while(u8::is_ascii_hexdigit).count();
        }
        if from < start {
            out.push((span.start + from..span.start + start, "string"));
        }
        out.push((span.start + start..span.start + end, "string.escape"));
        (from, at) = (end, end);
    }
    if from < raw.len() {
        out.push((span.start + from..span.end, "string"));
    }
}

fn key_spans(object: &Object, keys: &mut Vec<Span>, calls: &mut Vec<Span>) {
    for member in &object.members {
        match member {
            Member::Include(include) => calls.push(include.span),
            Member::Field(field) => {
                keys.push(field.key_span);
                if let Some(value) = &field.value {
                    value_spans(value, keys, calls);
                }
            }
        }
    }
}

fn value_spans(value: &Value, keys: &mut Vec<Span>, calls: &mut Vec<Span>) {
    for part in &value.parts {
        match part {
            Part::Object(object) => key_spans(object, keys, calls),
            Part::Array(array) => array.items.iter().for_each(|v| value_spans(v, keys, calls)),
            _ => {}
        }
    }
}

/// The file's keys as written: `a.b { c = 1 }` is `a.b` with `c` inside.
pub fn outline(text: &str) -> Vec<OutlineItem> {
    if text.len() > MAX_CONF_BYTES {
        return Vec::new();
    }
    let index = TextIndex::new(text);
    match &parse(text).root {
        Root::Object(object) => members(object, text, &index, &mut Vec::new()),
        Root::Array(array) => elements(array, text, &index, &mut Vec::new()),
    }
}

fn members(object: &Object, text: &str, index: &TextIndex, path: &mut Vec<String>) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    for member in &object.members {
        match member {
            Member::Field(field) => out.push(item(field, text, index, path)),
            Member::Include(include) if !include.target.is_empty() => {
                let detail = match include.kind {
                    IncludeKind::Any => "include",
                    IncludeKind::File => "include file",
                    IncludeKind::Classpath => "include classpath",
                    IncludeKind::Url => "include url",
                };
                let detail = Some(detail.to_owned());
                let target = include.target_span;
                out.push(index.item(include.target.clone(), detail, SymbolKind::File, include.span, target));
            }
            Member::Include(_) => {}
        }
    }
    out
}

fn item(field: &Field, text: &str, index: &TextIndex, path: &mut Vec<String>) -> OutlineItem {
    let depth = path.len();
    path.extend(field.key.iter().map(|s| s.name.clone()));
    let names: Vec<&str> = field.key.iter().map(|s| s.name.as_str()).collect();
    let mut children = Vec::new();
    let mut nested = false;
    for part in field.value.iter().flat_map(|v| &v.parts) {
        match part {
            Part::Object(object) => {
                nested = true;
                children.extend(members(object, text, index, path));
            }
            Part::Array(array) => children.extend(elements(array, text, index, path)),
            _ => {}
        }
    }
    let detail = field.value.as_ref().and_then(|v| secret::shown(path, v, text));
    path.truncate(depth);
    let kind = if nested { SymbolKind::Module } else { SymbolKind::Property };
    let mut item = index.item(render_path(&names), detail, kind, field.span, field.key_span);
    item.children = children;
    item
}

/// The objects of a list: what they hold is worth finding, plain values are not.
fn elements(array: &Array, text: &str, index: &TextIndex, path: &mut Vec<String>) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    for (i, value) in array.items.iter().enumerate() {
        let mut children = Vec::new();
        for part in &value.parts {
            if let Part::Object(object) = part {
                children.extend(members(object, text, index, path));
            }
        }
        if !children.is_empty() {
            let start = Span::new(value.span.start, value.span.start + 1);
            let mut item = index.item(format!("[{i}]"), None, SymbolKind::Module, value.span, start);
            item.children = children;
            out.push(item);
        }
    }
    out
}

/// Objects, lists, multi-line strings and runs of comments and includes.
pub fn folding(text: &str) -> Vec<FoldRange> {
    if text.len() > MAX_CONF_BYTES {
        return Vec::new();
    }
    let index = TextIndex::new(text);
    let mut out = Vec::new();
    let mut open = Vec::new();
    let mut run: Option<(u32, u32)> = None;
    let mut add = |start: u32, end: u32, kind| {
        if start < end {
            out.push(FoldRange { start_line: start, end_line: end, kind });
        }
    };
    let mut fresh_line = true;
    for token in tokens(text).0 {
        let line = index.line_of(token.span.start);
        match token.tok {
            Tok::Newline => {
                fresh_line = true;
                continue;
            }
            Tok::Space => continue,
            Tok::Comment if fresh_line => {
                run = match run {
                    Some((start, end)) if end + 1 == line => Some((start, line)),
                    before => {
                        before.into_iter().for_each(|(s, e)| add(s, e, FoldKind::Comment));
                        Some((line, line))
                    }
                };
                fresh_line = false;
                continue;
            }
            Tok::OpenCurly | Tok::OpenSquare => open.push(line),
            Tok::CloseCurly | Tok::CloseSquare => {
                if let Some(start) = open.pop() {
                    add(start, line, FoldKind::Region);
                }
            }
            Tok::Triple => add(line, index.line_of(token.span.end), FoldKind::Region),
            _ => {}
        }
        fresh_line = false;
        run.take().into_iter().for_each(|(s, e)| add(s, e, FoldKind::Comment));
    }
    run.into_iter().for_each(|(s, e)| add(s, e, FoldKind::Comment));
    out.sort_by(|a, b| a.start_line.cmp(&b.start_line).then(b.end_line.cmp(&a.end_line)));
    out.dedup_by_key(|f| f.start_line);
    out
}
