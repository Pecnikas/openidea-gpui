//! YAML: every document of a file with the place of its values, duplicate keys, and the document the caret completes.

use crate::Problem;
use crate::names::Names;
use crate::value::{Data, Entry, Node, Span, Step};
use saphyr_parser::{Event, Parser, ScalarStyle, Tag};
use serde_json::Number;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// Values copied for the aliases of one file: a few lines of nested aliases can stand for billions.
const MAX_ALIASED: usize = 50_000;
/// Bytes of the strings and keys in them.
const MAX_ALIASED_BYTES: usize = 4 << 20;

/// What was copied out of the tree so far, in all documents of a file.
#[derive(Clone, Copy, Default)]
struct Copied {
    values: usize,
    bytes: usize,
}

impl Copied {
    fn of(node: &Node) -> Self {
        let mut out = Self { values: 1, bytes: 0 };
        match &node.data {
            Data::String(text) => out.bytes += text.len(),
            Data::Array(items) => items.iter().for_each(|n| out.add(Self::of(n))),
            Data::Object(entries) => entries.iter().for_each(|e| {
                out.bytes += e.key.len();
                out.add(Self::of(&e.value));
            }),
            _ => {}
        }
        out
    }

    fn add(&mut self, other: Self) {
        self.values += other.values;
        self.bytes += other.bytes;
    }

    /// Whether it is within the limits for aliases with `more` on top.
    fn fits(self, more: usize) -> bool {
        self.values <= MAX_ALIASED + more && self.bytes <= MAX_ALIASED_BYTES + more
    }
}

/// The copies made for a file.
#[derive(Default)]
struct Copies {
    aliased: Copied,
    /// An anchor in another one is kept with both.
    anchored: Copied,
    /// The bytes of the file: what its anchors take when none is in another.
    size: usize,
}

/// saphyr counts characters.
struct Offsets<'t> {
    text: &'t str,
    /// The byte of each character; empty in ASCII text.
    bytes: Vec<u32>,
}

impl<'t> Offsets<'t> {
    fn new(text: &'t str) -> Self {
        let bytes = if text.is_ascii() { Vec::new() } else { text.char_indices().map(|(i, _)| i as u32).collect() };
        Self { text, bytes }
    }

    fn byte(&self, index: usize) -> usize {
        let byte = match self.bytes.is_empty() {
            true => index,
            false => self.bytes.get(index).map_or(self.text.len(), |b| *b as usize),
        };
        byte.min(self.text.len())
    }

    fn span(&self, span: saphyr_parser::Span) -> Span {
        let start = self.byte(span.start.index());
        start..self.byte(span.end.index()).max(start)
    }
}

enum Frame {
    Array {
        start: usize,
        end: usize,
        anchor: usize,
        tagged: bool,
        items: Vec<Node>,
    },
    Object {
        start: usize,
        end: usize,
        anchor: usize,
        entries: Vec<Entry>,
        seen: HashSet<String>,
        key: Option<(Option<String>, Span)>,
    },
}

struct Builder<'t> {
    offsets: Offsets<'t>,
    frames: Vec<Frame>,
    anchors: HashMap<usize, Node>,
    used: HashSet<usize>,
    /// Where the `&` of the anchors of scalars are.
    marks: HashMap<usize, usize>,
    copies: &'t mut Copies,
    documents: Vec<Node>,
    problems: Vec<Problem>,
}

/// The documents of `text`, up to the first syntax error of each.
pub fn parse(text: &str) -> (Vec<Node>, Vec<Problem>) {
    let mut documents = Vec::new();
    let mut problems = Vec::new();
    let mut from = 0;
    let mut copies = Copies { size: text.len(), ..Copies::default() };
    // The parser stops at a mistake: go on at the next document.
    loop {
        let part = &text[from..];
        let failed = parse_part(part, from, &mut copies, &mut documents, &mut problems);
        let Some(at) = failed.filter(|_| problems.len() < crate::json::MAX_PROBLEMS) else { break };
        // The mistake may be found at the `---` itself.
        let search = floor(text, at.saturating_sub(4).max(from + 1));
        let Some(next) = text[search..].find("\n---").map(|i| search + i + 1) else { break };
        from = next;
    }
    (documents, problems)
}

fn shift(node: &mut Node, by: usize) {
    node.span = node.span.start + by..node.span.end + by;
    match &mut node.data {
        Data::Array(items) => items.iter_mut().for_each(|n| shift(n, by)),
        Data::Object(entries) => entries.iter_mut().for_each(|e| {
            e.key_span = e.key_span.start + by..e.key_span.end + by;
            shift(&mut e.value, by);
        }),
        _ => {}
    }
}

/// `text`, with its brackets joined when only their indentation stops the parser.
fn readable(text: &str) -> Cow<'_, str> {
    let flow = |e: &saphyr_parser::ScanError| {
        let line = text.lines().nth(e.marker().line().saturating_sub(1)).unwrap_or_default();
        e.info().contains("invalid indentation") && line.trim_start().starts_with([']', '}'])
    };
    match Parser::new_from_str(text).find_map(Result::err) {
        Some(e) if flow(&e) => brackets_joined(text),
        _ => Cow::Borrowed(text),
    }
}

/// `]` and `}` on lines of their own, moved behind the line above by blanks in place of what is between: parsers
/// disagree on whether such a bracket may stand as far left as its key, and people write it there. Every byte keeps
/// its place.
fn brackets_joined(text: &str) -> Cow<'_, str> {
    let mut bytes = text.as_bytes().to_vec();
    let mut changed = false;
    // The end of the last line with content, without its comment.
    let mut kept = 0;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_start_matches(' ');
        let start = at + line.len() - body.len();
        if body.starts_with([']', '}']) && kept > 0 {
            bytes[kept..start].fill(b' ');
            changed = true;
        }
        let code = line.match_indices('#').map(|(i, _)| i).find(|i| {
            let before = &line[..*i];
            before.chars().next_back().is_none_or(char::is_whitespace)
                && before.matches('"').count().is_multiple_of(2)
                && before.matches('\'').count().is_multiple_of(2)
        });
        let code = line[..code.unwrap_or(line.len())].trim_end();
        if !code.trim().is_empty() {
            kept = at + code.len();
        }
        at += line.len();
    }
    match String::from_utf8(bytes) {
        Ok(joined) if changed => Cow::Owned(joined),
        _ => Cow::Borrowed(text),
    }
}

/// Where it stopped, if it did.
fn parse_part(
    text: &str,
    base: usize,
    copies: &mut Copies,
    documents: &mut Vec<Node>,
    problems: &mut Vec<Problem>,
) -> Option<usize> {
    let joined = readable(text);
    let original = text;
    let text = joined.as_ref();
    let mut b = Builder {
        offsets: Offsets::new(text),
        frames: Vec::new(),
        anchors: HashMap::new(),
        used: HashSet::new(),
        marks: HashMap::new(),
        copies,
        documents: Vec::new(),
        problems: Vec::new(),
    };
    let mut failed = None;
    for event in Parser::new_from_str(text) {
        match event {
            Ok((event, span)) => b.event(event, span),
            Err(e) => {
                let at = b.offsets.byte(e.marker().index());
                b.problems.push(Problem::error(error_span(original, at), message(e.info()), "syntax"));
                failed = Some(base + at);
                break;
            }
        }
    }
    for mut document in b.documents {
        if base > 0 {
            shift(&mut document, base);
        }
        documents.push(document);
    }
    problems.extend(b.problems.into_iter().map(|mut p| {
        p.span = p.span.start + base..p.span.end + base;
        p
    }));
    failed
}

fn floor(text: &str, at: usize) -> usize {
    (0..=at.min(text.len())).rev().find(|i| text.is_char_boundary(*i)).unwrap_or(0)
}

/// The rest of the line from `at`; at the end of a line, the line itself.
fn error_span(text: &str, at: usize) -> Span {
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    if !text[at..end].trim().is_empty() {
        let end = at + text[at..end].trim_end().len();
        return at..end;
    }
    if !text[line..end].trim().is_empty() {
        let start = end - text[line..end].trim_start().len();
        return start..line + text[line..end].trim_end().len();
    }
    // A blank line: the last line with something on it.
    let before = text[..line].trim_end();
    let start = before.rfind('\n').map_or(0, |i| i + 1);
    let start = start + before[start..].len() - before[start..].trim_start().len();
    start..before.len()
}

/// The parser's words in the ones a user of YAML knows.
fn message(info: &str) -> String {
    let known = [
        ("simple key expect", "Expected `:` after the key."),
        ("did not find expected key", "Expected a `key: value` pair here: check the indentation."),
        ("did not find expected '-' indicator", "Expected a list item (`-`) here: check the indentation."),
        (
            "mapping values are not allowed",
            "A `key: value` pair is not allowed here: quote the text, or put the pair on its own line.",
        ),
        ("block sequence entries are not allowed", "A list item (`-`) is not allowed here: put it on its own line."),
        ("tab", "Tabs are not allowed as indentation: use spaces."),
        ("did not find expected <document start>", "This does not belong to the value above: check the indentation."),
        ("invalid indentation", "Wrong indentation."),
        ("expected ',' or ']'", "Unclosed `[`: expected `,` or `]`."),
        ("expected ',' or '}'", "Unclosed `{`: expected `,` or `}`."),
        ("misplaced bracket", "This bracket closes nothing."),
        ("unexpected end of stream", "Unclosed quote."),
        ("unexpected eof", "Unexpected end of the file."),
        (
            "unknown escape character",
            "Invalid escape: in double quotes write `\\\\` for a backslash, or use single quotes.",
        ),
        ("unknown anchor", "Unknown anchor: no `&name` before this alias."),
        ("did not find expected node content", "Value expected."),
        ("cannot start any token", "A value cannot start with this character: quote it."),
        ("recursion limit exceeded", "The document is nested too deeply to be checked."),
    ];
    match known.iter().find(|(theirs, _)| info.contains(theirs)) {
        Some((_, ours)) => (*ours).to_owned(),
        None => {
            let mut chars = info.chars();
            chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
        }
    }
}

/// A scalar without quotes, by YAML 1.2's core schema.
fn plain(text: &str) -> Data {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return Data::Null,
        "true" | "True" | "TRUE" => return Data::Bool(true),
        "false" | "False" | "FALSE" => return Data::Bool(false),
        _ => {}
    }
    let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
    let number = if let Some(hex) = text.strip_prefix("0x") {
        i64::from_str_radix(hex, 16).ok().map(Number::from)
    } else if let Some(octal) = text.strip_prefix("0o") {
        i64::from_str_radix(octal, 8).ok().map(Number::from)
    } else if digits.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && digits.contains(|c: char| c.is_ascii_digit())
        && digits.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '-' | '+'))
    {
        text.parse::<i64>().map(Number::from).ok().or_else(|| text.parse::<f64>().ok().and_then(Number::from_f64))
    } else {
        None
    };
    number.map_or_else(|| Data::String(text.to_owned()), Data::Number)
}

/// Every value of an alias is where the alias stands.
fn place_at(node: &mut Node, span: &Span) {
    node.span = span.clone();
    match &mut node.data {
        Data::Array(items) => items.iter_mut().for_each(|n| place_at(n, span)),
        Data::Object(entries) => entries.iter_mut().for_each(|e| {
            e.key_span = span.clone();
            place_at(&mut e.value, span);
        }),
        _ => {}
    }
}

impl Builder<'_> {
    fn event(&mut self, event: Event<'_>, span: saphyr_parser::Span) {
        let span = self.offsets.span(span);
        match event {
            Event::DocumentEnd => {
                let unused: Vec<usize> = self
                    .anchors
                    .iter()
                    .filter(|(id, _)| !self.used.contains(id))
                    .map(|(id, n)| self.marks.get(id).copied().unwrap_or(n.span.start))
                    .collect();
                for at in unused {
                    if let Some(span) = anchor_before(self.offsets.text, at) {
                        self.problems.push(Problem {
                            severity: crate::Severity::Hint,
                            ..Problem::warning(span, "Unused anchor.", "unused-anchor")
                        });
                    }
                }
            }
            Event::DocumentStart(_) => {
                self.anchors.clear();
                self.used.clear();
            }
            Event::Alias(id) => {
                self.used.insert(id);
                let node = match self.anchors.get(&id) {
                    Some(node) => {
                        // Once it is too much, no other alias is measured.
                        if self.copies.aliased.fits(0) {
                            self.copies.aliased.add(Copied::of(node));
                        }
                        if self.copies.aliased.fits(0) {
                            let mut node = node.clone();
                            place_at(&mut node, &span);
                            node
                        } else {
                            Node::new(span, Data::Missing)
                        }
                    }
                    None => Node::new(span, Data::Missing),
                };
                self.add(node, 0, None);
            }
            Event::Scalar(text, style, anchor, tag) => {
                let string = tag.as_ref().is_some_and(|t| t.is_yaml_core_schema() && t.suffix == "str");
                let marked = anchor > 0 || tag.is_some();
                let place = if marked { bare(self.offsets.text, span.clone()) } else { span.clone() };
                if anchor > 0 {
                    self.marks.insert(anchor, span.start);
                }
                let raw = (style == ScalarStyle::Plain).then(|| text.to_string());
                let data = if style == ScalarStyle::Plain && !string && !local(tag.as_ref()) {
                    plain(&text)
                } else {
                    Data::String(text.into_owned())
                };
                self.add(Node::new(place, data), anchor, raw);
            }
            Event::SequenceStart(anchor, tag) => {
                let tagged = local(tag.as_ref());
                self.frames.push(Frame::Array { start: span.start, end: span.end, anchor, tagged, items: Vec::new() });
            }
            Event::MappingStart(anchor, _) => self.frames.push(Frame::Object {
                start: span.start,
                end: span.end,
                anchor,
                entries: Vec::new(),
                seen: HashSet::new(),
                key: None,
            }),
            Event::SequenceEnd => {
                if let Some(Frame::Array { start, end, anchor, tagged, items }) = self.frames.pop() {
                    let end = self.end_of(span, end.max(items.last().map_or(start, |n| n.span.end)));
                    self.add(Node { tagged, ..Node::new(start.min(end)..end, Data::Array(items)) }, anchor, None);
                }
            }
            Event::MappingEnd => {
                if let Some(Frame::Object { start, end, anchor, mut entries, .. }) = self.frames.pop() {
                    let last = entries.last().map_or(start, |e| e.value.span.end.max(e.key_span.end));
                    let end = self.end_of(span, end.max(last));
                    let start = entries.first().map_or(start, |e| start.min(e.key_span.start));
                    merge(&mut entries);
                    self.add(Node::new(start..end, Data::Object(entries)), anchor, None);
                }
            }
            _ => {}
        }
    }

    /// A flow collection ends with its bracket, a block one with its last value: the event stands where the next
    /// token is.
    fn end_of(&self, span: Span, last: usize) -> usize {
        let bracket = self.offsets.text[span.clone()].ends_with(['}', ']']);
        if bracket { span.end } else { last }
    }

    fn add(&mut self, node: Node, anchor: usize, raw: Option<String>) {
        let copies = &mut *self.copies;
        if anchor > 0 && copies.anchored.fits(copies.size) {
            copies.anchored.add(Copied::of(&node));
            if copies.anchored.fits(copies.size) {
                self.anchors.insert(anchor, node.clone());
            }
        }
        match self.frames.last_mut() {
            None => self.documents.push(node),
            Some(Frame::Array { items, .. }) => items.push(node),
            Some(Frame::Object { entries, key, seen, .. }) => match key.take() {
                None => {
                    // `1: a` and `true: b` have those words for names.
                    let name = raw.or_else(|| node.as_str().map(str::to_owned));
                    if let Some(name) = &name
                        && name != "<<"
                        && !seen.insert(name.clone())
                    {
                        self.problems.push(Problem::error(
                            node.span.clone(),
                            format!("Duplicate key \"{name}\"."),
                            "duplicate-key",
                        ));
                    }
                    *key = Some((name, node.span));
                }
                Some((Some(name), key_span)) => entries.push(Entry { key: name, key_span, value: node }),
                Some((None, _)) => {}
            },
        }
    }
}

/// Where a scalar begins after its `&anchor` and `!tag`.
fn bare(text: &str, mut span: Span) -> Span {
    while text[span.clone()].starts_with(['&', '!']) {
        let word = text[span.clone()].find(char::is_whitespace).unwrap_or(span.len());
        let blanks = text[span.start + word..span.end].len() - text[span.start + word..span.end].trim_start().len();
        if word + blanks >= span.len() {
            return span.end..span.end;
        }
        span.start += word + blanks;
    }
    span
}

/// The `&name` of the value at `at`; the parser only counts anchors.
fn anchor_before(text: &str, at: usize) -> Option<Span> {
    let start = if text[at..].starts_with('&') { at } else { text[..at].rfind('&')? };
    let end = start
        + text[start..]
            .find(|c: char| c.is_whitespace() || matches!(c, ',' | '[' | ']' | '{' | '}'))
            .unwrap_or(text.len() - start);
    Some(start..end)
}

/// The anchors of the file with their aliases; none while it has a syntax error, or Rename would miss some.
pub fn names(text: &str) -> Vec<Names> {
    let joined = readable(text);
    let text = joined.as_ref();
    if Parser::new_from_str(text).any(|e| e.is_err()) {
        return Vec::new();
    }
    let offsets = Offsets::new(text);
    let mut out: Vec<Names> = Vec::new();
    let mut ids: HashMap<usize, usize> = HashMap::new();
    for (event, span) in Parser::new_from_str(text).map_while(Result::ok) {
        match event {
            Event::DocumentStart(_) => ids.clear(),
            Event::Alias(id) => {
                if let Some(names) = ids.get(&id).map(|i| &mut out[*i]) {
                    let span = offsets.span(span);
                    names.used.push(span.start + 1..span.start + 1 + names.name.len());
                }
            }
            Event::Scalar(_, _, id, _) | Event::SequenceStart(id, _) | Event::MappingStart(id, _) if id > 0 => {
                let Some(anchor) = anchor_before(text, offsets.span(span).start) else { continue };
                ids.insert(id, out.len());
                let name = anchor.start + 1..anchor.end;
                out.push(Names {
                    name: text[name.clone()].to_owned(),
                    kind: "anchor",
                    declared: vec![name],
                    used: Vec::new(),
                });
            }
            _ => {}
        }
    }
    out.retain(|n| n.used.iter().all(|s| text.get(s.clone()) == Some(n.name.as_str())));
    out
}

fn local(tag: Option<&Cow<'_, Tag>>) -> bool {
    tag.is_some_and(|t| !t.is_yaml_core_schema())
}

/// `<<: *base`: the keys of the merged mappings the mapping does not have itself, placed on the `<<`.
fn merge(entries: &mut Vec<Entry>) {
    let Some(at) = entries.iter().position(|e| e.key == "<<") else { return };
    let merged = entries.remove(at);
    let sources = match merged.value.data {
        Data::Array(items) => items,
        data => vec![Node::new(merged.value.span, data)],
    };
    for source in sources {
        let Data::Object(inherited) = source.data else { continue };
        for mut entry in inherited {
            if !entries.iter().any(|e| e.key == entry.key) {
                entry.key_span = merged.key_span.clone();
                entries.push(entry);
            }
        }
    }
}

/// What the caret completes: the document with a word standing at the caret, and where that word is.
#[derive(Debug)]
pub struct Caret {
    pub document: Node,
    /// The mapping a key belongs to, or the path of the value.
    pub path: Vec<Step>,
    pub key: bool,
    /// The key has its colon already.
    pub valued: bool,
    /// The text the completion replaces.
    pub replace: Span,
}

const MARK: &str = "caret\u{e000}here";

fn find_mark(node: &Node, path: &mut Vec<Step>) -> Option<bool> {
    match &node.data {
        Data::String(s) if s.contains(MARK) => return Some(false),
        Data::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                path.push(Step::Index(i));
                if let Some(found) = find_mark(item, path) {
                    return Some(found);
                }
                path.pop();
            }
        }
        Data::Object(entries) => {
            for entry in entries {
                if entry.key.contains(MARK) {
                    return Some(true);
                }
                path.push(Step::Key(entry.key.clone()));
                if let Some(found) = find_mark(&entry.value, path) {
                    return Some(found);
                }
                path.pop();
            }
        }
        _ => {}
    }
    None
}

/// `text` read with [`MARK`] in it: the whole file, or what is above the caret when the rest does not parse.
fn read(text: &str, line_end: usize) -> Option<(Node, Vec<Step>, bool)> {
    [text, &text[..line_end]].into_iter().find_map(|text| {
        parse(text).0.into_iter().find_map(|document| {
            let mut path = Vec::new();
            find_mark(&document, &mut path).map(|key| (document, path, key))
        })
    })
}

/// The places the caret may be in: at the start of a line both a key and a value can follow.
pub fn carets(text: &str, offset: usize) -> Vec<Caret> {
    let line = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let before = &text[line..offset];
    if before.trim_start().starts_with('#') || before.contains(" #") {
        return Vec::new();
    }
    let mut start = line + before.len() - before.trim_start_matches(' ').len();
    while text[start..offset].starts_with("- ") {
        start += 2;
        start += text[start..offset].len() - text[start..offset].trim_start_matches(' ').len();
    }
    // In `{…}` and `[…]` the word begins after the last bracket or comma.
    let flow = text[start..offset].rfind(['{', '[', ',']).filter(|i| {
        let head = &text[start..start + i + 1];
        head.contains(['{', '[']) && head.matches(['"', '\'']).count().is_multiple_of(2)
    });
    if let Some(i) = flow {
        start += i + 1;
        start += text[start..offset].len() - text[start..offset].trim_start_matches(' ').len();
    }
    let typed = &text[start..offset];
    let colon = typed.find(": ").or_else(|| typed.ends_with(':').then(|| typed.len() - 1));
    let mut out = Vec::new();
    if let Some(colon) = colon {
        let value = start + colon + 1;
        let blanks = text[value..offset].len() - text[value..offset].trim_start_matches(' ').len();
        // `key:|` still misses its blank.
        if blanks == 0 {
            return out;
        }
        let from = value + blanks;
        let rest = &text[offset..end];
        let stop =
            rest.find([',', '}', ']']).filter(|_| flow.is_some()).or_else(|| rest.find(" #")).unwrap_or(rest.len());
        let to = (offset + rest[..stop].trim_end().len()).max(offset);
        let marked = format!("{}{MARK}{}", &text[..from], &text[to..]);
        let line_end = from + MARK.len() + (end - to);
        if let Some((document, path, false)) = read(&marked, line_end) {
            out.push(Caret { document, path, key: false, valued: true, replace: from..to });
        }
        return out;
    }
    let rest = &text[offset..end];
    let word = rest.find(|c: char| matches!(c, ':' | ',' | '}' | ']') || c.is_whitespace()).unwrap_or(rest.len());
    let to = offset + word;
    let valued = text[to..end].starts_with(':');
    let marked = format!("{}{MARK}{}{}", &text[..start], if valued { "" } else { ": " }, &text[to..]);
    let line_end = start + MARK.len() + if valued { 0 } else { 2 } + (end - to);
    let mut alone = true;
    if let Some((document, path, true)) = read(&marked, line_end) {
        alone = document.at(&path).is_some_and(|n| n.entries().len() <= 1);
        out.push(Caret { document, path, key: true, valued, replace: start..to });
    }
    if alone && !valued {
        let marked = format!("{}{MARK}{}", &text[..start], &text[to..]);
        if let Some((document, path, false)) = read(&marked, start + MARK.len() + (end - to)) {
            out.push(Caret { document, path, key: false, valued: false, replace: start..to });
        }
    }
    out
}
