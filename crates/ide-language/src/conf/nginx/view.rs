//! What the editor shows of a file by itself: colours, Structure and folding.

use super::super::{MAX_CONF_BYTES, Paint, Span, TextIndex};
use super::parse::{Directive, Word};
use super::{is_table, parse};
use crate::{FoldKind, FoldRange};
use ide_core::{OutlineItem, SymbolKind};

/// The colours of `text`, in order and without overlaps.
pub fn paints(text: &str) -> Vec<Paint> {
    let tree = parse(text);
    let mut out: Vec<Paint> = tree.comments.iter().map(|c| ((*c).into(), "comment")).collect();
    directives(&tree.directives, text, false, &mut out);
    out.sort_by_key(|(r, _)| r.start);
    // Words read again after a missing `;` could stand twice.
    out.dedup_by(|b, a| b.0.start < a.0.end);
    out
}

fn directives(all: &[Directive], text: &str, entry: bool, out: &mut Vec<Paint>) {
    for directive in all {
        let name = &directive.name;
        if entry && !matches!(name.value.as_str(), "default" | "include" | "hostnames" | "volatile") {
            word(name, text, out);
        } else {
            let kind = if directive.block.is_some() { "keyword" } else { "property" };
            out.push((name.span.into(), kind));
        }
        directive.args.iter().for_each(|a| word(a, text, out));
        let end = directive.span.end;
        match &directive.block {
            Some(block) => {
                out.push((block.span.start..block.span.start + 1, "punctuation.bracket"));
                if !block.raw {
                    directives(&block.children, text, entry || is_table(&name.value), out);
                }
                if block.span.end > block.span.start + 1 && text[..end].ends_with('}') {
                    out.push((end - 1..end, "punctuation.bracket"));
                }
            }
            None if directive.span.of(text).ends_with(';') => out.push((end - 1..end, "punctuation.delimiter")),
            None => {}
        }
    }
}

/// An argument: its variables apart from the rest.
fn word(word: &Word, text: &str, out: &mut Vec<Paint>) {
    let value = word.value.as_str();
    let number = value.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let name = if word.quoted {
        "string"
    } else if matches!(value, "on" | "off") {
        "constant"
    } else if matches!(value, "=" | "~" | "~*" | "^~" | "!=" | "!~" | "!~*") {
        "operator"
    } else if value.len() - number.len() <= 2 && !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) {
        "number"
    } else {
        "string"
    };
    let mut at = word.span.start;
    for variable in super::site::variables_in(word.span, text) {
        if at < variable.start {
            out.push((at..variable.start, name));
        }
        out.push((variable.into(), "variable"));
        at = variable.end;
    }
    if at < word.span.end {
        out.push((at..word.span.end, name));
    }
}

/// The blocks: servers by their names, locations by their paths.
pub fn outline(text: &str) -> Vec<OutlineItem> {
    if text.len() > MAX_CONF_BYTES {
        return Vec::new();
    }
    items(&parse(text).directives, text, &TextIndex::new(text))
}

fn items(all: &[Directive], text: &str, index: &TextIndex) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    for directive in all {
        let Some(block) = &directive.block else { continue };
        let name = directive.name.value.as_str();
        let args = match (directive.args.first(), directive.args.last()) {
            (Some(first), Some(last)) => first.span.to(last.span).of(text),
            _ => "",
        };
        let first = |name: &str| block.children.iter().find(|d| d.is(name)).map(|d| d.arg(0)).filter(|a| !a.is_empty());
        let (label, detail, kind) = match name {
            "server" => {
                let label = first("server_name").map_or("server".to_owned(), |n| format!("server {n}"));
                (label, first("listen").map(str::to_owned), SymbolKind::Class)
            }
            "http" | "stream" | "mail" | "events" => (name.to_owned(), None, SymbolKind::Namespace),
            "location" => (format!("location {args}"), None, SymbolKind::Function),
            "upstream" => (format!("upstream {args}"), None, SymbolKind::Struct),
            _ if args.is_empty() => (name.to_owned(), None, SymbolKind::Module),
            _ => (format!("{name} {args}"), None, SymbolKind::Module),
        };
        let mut item = index.item(label, detail, kind, directive.span, directive.name.span);
        if !block.raw && !is_table(name) {
            item.children = items(&block.children, text, index);
        }
        out.push(item);
    }
    out
}

/// Blocks and runs of comments.
pub fn folding(text: &str) -> Vec<FoldRange> {
    fn blocks(all: &[Directive], index: &TextIndex, out: &mut Vec<FoldRange>) {
        for block in all.iter().filter_map(|d| d.block.as_ref()) {
            add(index, block.span, FoldKind::Region, out);
            blocks(&block.children, index, out);
        }
    }
    fn add(index: &TextIndex, span: Span, kind: FoldKind, out: &mut Vec<FoldRange>) {
        let (start_line, end_line) = (index.line_of(span.start), index.line_of(span.end));
        if start_line < end_line {
            out.push(FoldRange { start_line, end_line, kind });
        }
    }
    if text.len() > MAX_CONF_BYTES {
        return Vec::new();
    }
    let index = TextIndex::new(text);
    let tree = parse(text);
    let mut out = Vec::new();
    blocks(&tree.directives, &index, &mut out);
    let mut run: Option<Span> = None;
    for comment in tree.comments {
        let line = text[..comment.start].rfind('\n').map_or(0, |i| i + 1);
        if !text[line..comment.start].trim().is_empty() {
            continue;
        }
        run = match run {
            Some(r) if index.line_of(r.end) + 1 == index.line_of(comment.start) => Some(r.to(comment)),
            before => {
                before.into_iter().for_each(|r| add(&index, r, FoldKind::Comment, &mut out));
                Some(comment)
            }
        };
    }
    run.into_iter().for_each(|r| add(&index, r, FoldKind::Comment, &mut out));
    out.sort_by(|a, b| a.start_line.cmp(&b.start_line).then(b.end_line.cmp(&a.end_line)));
    out.dedup_by_key(|f| f.start_line);
    out
}
