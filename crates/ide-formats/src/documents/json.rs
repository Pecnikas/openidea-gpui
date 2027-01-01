//! JSON and JSON with comments: a parser that goes on after a mistake, so one missing comma neither hides the other
//! problems nor stops completion.

use crate::Problem;
use crate::value::{Data, Entry, Node, Span};
use std::collections::HashSet;

/// Deeper documents are cut off: the parser recurses.
const MAX_DEPTH: usize = 200;
/// A file that is something else altogether does not fill the editor with problems.
pub(crate) const MAX_PROBLEMS: usize = 100;

struct Parser<'t> {
    text: &'t str,
    at: usize,
    comments: bool,
    depth: usize,
    problems: Vec<Problem>,
}

/// `comments`: whether comments and trailing commas are allowed.
pub fn parse(text: &str, comments: bool) -> (Option<Node>, Vec<Problem>) {
    let mut p = Parser { text, at: 0, comments, depth: 0, problems: Vec::new() };
    if text.starts_with('\u{feff}') {
        p.at = 3;
    }
    p.skip();
    if p.at == text.len() {
        return (None, p.problems);
    }
    let root = p.value();
    p.skip();
    if p.at < text.len() {
        p.error(p.token(), "End of file expected.", "end-of-file");
    }
    p.problems.truncate(MAX_PROBLEMS);
    (Some(root), p.problems)
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn error(&mut self, span: Span, message: impl Into<String>, code: &'static str) {
        if self.problems.len() <= MAX_PROBLEMS {
            self.problems.push(Problem::error(span, message, code));
        }
    }

    /// The word or character at the parser's position.
    fn token(&self) -> Span {
        let rest = &self.text[self.at..];
        let word =
            rest.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'))).unwrap_or(rest.len());
        let len = if word > 0 { word } else { rest.chars().next().map_or(0, char::len_utf8) };
        self.at..self.at + len
    }

    /// Where something is missing: right after what comes before it.
    fn gap(&self) -> Span {
        let end = self.text[..self.at].trim_end().len();
        let start = self.text[..end].char_indices().next_back().map_or(0, |(i, _)| i);
        start..end
    }

    fn skip(&mut self) {
        loop {
            let rest = &self.text[self.at..];
            self.at += rest.len() - rest.trim_start_matches([' ', '\t', '\r', '\n']).len();
            let rest = &self.text[self.at..];
            let start = self.at;
            if rest.starts_with("//") {
                self.at += rest.find('\n').unwrap_or(rest.len());
            } else if rest.starts_with("/*") {
                match rest.find("*/") {
                    Some(end) => self.at += end + 2,
                    None => {
                        self.at = self.text.len();
                        self.error(start..start + 2, "Unclosed comment.", "unclosed-comment");
                        return;
                    }
                }
            } else {
                return;
            }
            if !self.comments {
                self.error(start..self.at, "Comments are not permitted in JSON.", "comment");
            }
        }
    }

    fn value(&mut self) -> Node {
        let start = self.at;
        let data = match self.peek() {
            Some(b'{') => return self.nested(Self::object),
            Some(b'[') => return self.nested(Self::array),
            Some(b'"') => Data::String(self.string()),
            Some(b'\'') => {
                let text = self.single_quoted();
                self.error(start..self.at, "Strings take double quotes in JSON.", "single-quotes");
                Data::String(text)
            }
            Some(b'-' | b'0'..=b'9') => {
                let span = self.token();
                self.at = span.end;
                match serde_json::from_str(&self.text[span.clone()]) {
                    Ok(number) => Data::Number(number),
                    Err(_) => {
                        self.error(span, "Invalid number.", "number");
                        Data::Missing
                    }
                }
            }
            Some(c) if c.is_ascii_alphabetic() || c >= 0x80 => {
                let span = self.token();
                self.at = span.end;
                match &self.text[span.clone()] {
                    "true" => Data::Bool(true),
                    "false" => Data::Bool(false),
                    "null" => Data::Null,
                    word => {
                        let message = format!(
                            "Unexpected `{word}`: a value is a string, number, true, false, null, object or array."
                        );
                        self.error(span, message, "value");
                        Data::Missing
                    }
                }
            }
            _ => {
                let gap = self.gap();
                self.error(gap, "Value expected.", "value-expected");
                Data::Missing
            }
        };
        Node::new(start..self.at.max(start), data)
    }

    fn nested(&mut self, read: fn(&mut Self) -> Data) -> Node {
        let start = self.at;
        if self.depth >= MAX_DEPTH {
            self.error(start..start + 1, "The document is nested too deeply to be checked.", "depth");
            self.at = self.text.len();
            return Node::new(start..self.at, Data::Missing);
        }
        self.depth += 1;
        let data = read(self);
        self.depth -= 1;
        Node::new(start..self.at, data)
    }

    /// After a value in `{…}` or `[…]`: past the comma; `false` once `close` is read or nothing is left.
    fn next(&mut self, open: usize, close: u8, what: &str) -> bool {
        self.skip();
        match self.peek() {
            Some(b',') => {
                let comma = self.at;
                self.at += 1;
                self.skip();
                while self.peek() == Some(b',') {
                    self.error(self.at..self.at + 1, format!("{what} expected."), "value-expected");
                    self.at += 1;
                    self.skip();
                }
                if self.peek() == Some(close) {
                    if !self.comments {
                        self.error(comma..comma + 1, "Trailing comma.", "trailing-comma");
                    }
                    self.at += 1;
                    return false;
                }
                self.open_end(open, close)
            }
            Some(c) if c == close => {
                self.at += 1;
                false
            }
            Some(c @ (b'}' | b']')) => {
                // The other bracket: this one was never closed.
                let message = format!("Expected `{}` before `{}`.", close as char, c as char);
                self.error(self.at..self.at + 1, message, "bracket");
                false
            }
            Some(c) => {
                let gap = self.gap();
                self.error(gap, "Expected comma.", "comma-expected");
                // Something that starts no value is skipped, or the parser would stay here.
                if !(c.is_ascii_alphanumeric() || matches!(c, b'"' | b'\'' | b'{' | b'[' | b'-') || c >= 0x80) {
                    self.at += 1;
                    self.skip();
                }
                self.open_end(open, close)
            }
            None => self.open_end(open, close),
        }
    }

    fn open_end(&mut self, open: usize, close: u8) -> bool {
        if self.at < self.text.len() {
            return true;
        }
        self.error(
            open..open + 1,
            format!("Unclosed `{}`: `{}` expected.", self.text.as_bytes()[open] as char, close as char),
            "unclosed",
        );
        false
    }

    fn array(&mut self) -> Data {
        let open = self.at;
        self.at += 1;
        self.skip();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.at += 1;
            return Data::Array(items);
        }
        if !self.open_end(open, b']') {
            return Data::Array(items);
        }
        loop {
            items.push(self.value());
            if !self.next(open, b']', "Value") {
                return Data::Array(items);
            }
        }
    }

    fn object(&mut self) -> Data {
        let open = self.at;
        self.at += 1;
        self.skip();
        let mut entries: Vec<Entry> = Vec::new();
        let mut seen = HashSet::new();
        if self.peek() == Some(b'}') {
            self.at += 1;
            return Data::Object(entries);
        }
        if !self.open_end(open, b'}') {
            return Data::Object(entries);
        }
        loop {
            let start = self.at;
            let key = match self.peek() {
                Some(b'"') => Some(self.string()),
                Some(b'\'') => {
                    let key = self.single_quoted();
                    self.error(start..self.at, "Property names take double quotes in JSON.", "single-quotes");
                    Some(key)
                }
                Some(c) if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$' | b'-') || c >= 0x80 => {
                    let mut span = self.token();
                    span.end = span.end.max(self.at + 1);
                    self.at = span.end;
                    self.error(span.clone(), "Property names take double quotes in JSON.", "property-quotes");
                    Some(self.text[span].to_owned())
                }
                _ => {
                    let span = self.token();
                    self.error(span, "Property name expected.", "property-expected");
                    if matches!(self.peek(), Some(b'{' | b'[')) {
                        self.value();
                    }
                    None
                }
            };
            if let Some(key) = key {
                let key_span = start..self.at;
                if !seen.insert(key.clone()) {
                    self.problems.push(Problem::warning(
                        key_span.clone(),
                        format!("Duplicate key \"{key}\"."),
                        "duplicate-key",
                    ));
                }
                self.skip();
                let value = if self.peek() == Some(b':') {
                    self.at += 1;
                    let after = self.at;
                    self.skip();
                    let mut value = self.value();
                    if matches!(value.data, Data::Missing) {
                        // The caret of the value is anywhere after the colon.
                        value.span.start = after;
                    }
                    value
                } else {
                    let gap = self.gap();
                    self.error(gap, "Colon expected.", "colon-expected");
                    let same_line = !self.text[key_span.end..self.at].contains('\n');
                    let starts = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'"' | b'{' | b'[' | b'-');
                    match self.peek().is_some_and(starts) && same_line {
                        true => self.value(),
                        false => Node::new(key_span.end..key_span.end, Data::Missing),
                    }
                };
                entries.push(Entry { key, key_span, value });
            }
            if !self.next(open, b'}', "Property") {
                return Data::Object(entries);
            }
        }
    }

    fn single_quoted(&mut self) -> String {
        let start = self.at + 1;
        let rest = &self.text[start..];
        let len = rest.find(['\'', '\n']).unwrap_or(rest.len());
        self.at = start + len + usize::from(rest[len..].starts_with('\''));
        rest[..len].to_owned()
    }

    fn string(&mut self) -> String {
        let start = self.at;
        self.at += 1;
        let mut out = String::new();
        loop {
            let rest = &self.text[self.at..];
            let Some(c) = rest.chars().next() else { break };
            match c {
                '"' => {
                    self.at += 1;
                    return out;
                }
                '\n' | '\r' => break,
                '\\' => self.escape(&mut out),
                c if (c as u32) < 0x20 => {
                    self.error(
                        self.at..self.at + 1,
                        "Invalid control character in a string: escape it.",
                        "control-character",
                    );
                    self.at += 1;
                }
                c => {
                    out.push(c);
                    self.at += c.len_utf8();
                }
            }
        }
        self.error(start..self.at, "Unclosed string.", "unclosed-string");
        out
    }

    fn escape(&mut self, out: &mut String) {
        let start = self.at;
        let rest = &self.text[start + 1..];
        let Some(c) = rest.chars().next().filter(|c| *c != '\n') else {
            self.at += 1;
            return;
        };
        self.at += 1 + c.len_utf8();
        let plain = match c {
            '"' | '\\' | '/' => c,
            'b' => '\u{8}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => {
                let unit = |at: usize| self.text.get(at..at + 4).and_then(|h| u32::from_str_radix(h, 16).ok());
                let Some(first) = unit(start + 2) else {
                    self.error(
                        start..start + 2,
                        "Invalid Unicode sequence: `\\u` takes four hexadecimal digits.",
                        "unicode",
                    );
                    return;
                };
                self.at = start + 6;
                let mut code = first;
                if (0xd800..0xdc00).contains(&first)
                    && self.text[self.at..].starts_with("\\u")
                    && let Some(second) = unit(self.at + 2).filter(|u| (0xdc00..0xe000).contains(u))
                {
                    self.at += 6;
                    code = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
                }
                char::from_u32(code).unwrap_or('\u{fffd}')
            }
            _ => {
                self.error(start..self.at, format!("Invalid escape `\\{c}`."), "escape");
                c
            }
        };
        out.push(plain);
    }
}

/// `text` laid out with `unit` per level, comments kept; `None` while it has syntax errors.
pub fn format(text: &str, unit: &str) -> Option<String> {
    let (_, problems) = parse(text, true);
    if problems.iter().any(|p| p.severity == crate::Severity::Error) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let (mut at, mut depth) = (0, 0usize);
    // What stood before the token being written.
    let (mut fresh, mut wrote_open) = (true, false);
    let newline = |out: &mut String, depth: usize| {
        while out.ends_with([' ', '\t']) {
            out.pop();
        }
        out.push('\n');
        out.push_str(&unit.repeat(depth));
    };
    while at < bytes.len() {
        match bytes[at] {
            b' ' | b'\t' | b'\r' | b'\n' => at += 1,
            b'/' => {
                let rest = &text[at..];
                let line = rest.starts_with("//");
                let len = if line { rest.find('\n').unwrap_or(rest.len()) } else { rest.find("*/")? + 2 };
                // A comment at the end of a line stays there; one on its own line gets its own.
                let own_line = text[..at].rfind('\n').is_none_or(|n| text[n..at].trim().is_empty());
                if own_line {
                    if !out.is_empty() && (!fresh || wrote_open) {
                        newline(&mut out, depth);
                    }
                } else if !out.is_empty() {
                    while out.ends_with([' ', '\n', '\t']) {
                        out.pop();
                    }
                    out.push(' ');
                }
                out.push_str(rest[..len].trim_end());
                at += len;
                let breaks = line || text[at..].trim_start_matches([' ', '\t', '\r']).starts_with('\n');
                if breaks {
                    newline(&mut out, depth);
                } else {
                    out.push(' ');
                }
                (fresh, wrote_open) = (true, false);
            }
            open @ (b'{' | b'[') => {
                if wrote_open {
                    newline(&mut out, depth);
                }
                out.push(open as char);
                at += 1;
                let close = if open == b'{' { '}' } else { ']' };
                let rest = text[at..].trim_start();
                if rest.starts_with(close) {
                    out.push(close);
                    at = text.len() - rest.len() + 1;
                    (fresh, wrote_open) = (false, false);
                } else {
                    depth += 1;
                    (fresh, wrote_open) = (false, true);
                }
            }
            close @ (b'}' | b']') => {
                depth = depth.saturating_sub(1);
                if fresh {
                    let kept = out.trim_end().len();
                    out.truncate(kept);
                }
                newline(&mut out, depth);
                out.push(close as char);
                at += 1;
                (fresh, wrote_open) = (false, false);
            }
            b',' => {
                out.push(',');
                newline(&mut out, depth);
                at += 1;
                (fresh, wrote_open) = (true, false);
            }
            b':' => {
                out.push_str(": ");
                at += 1;
                (fresh, wrote_open) = (true, false);
            }
            c => {
                if wrote_open {
                    newline(&mut out, depth);
                }
                let start = at;
                if c == b'"' {
                    at += 1;
                    while bytes[at] != b'"' {
                        at += if bytes[at] == b'\\' { 2 } else { 1 };
                    }
                    at += 1;
                } else {
                    while at < bytes.len()
                        && !matches!(bytes[at], b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t' | b'/' | b':')
                    {
                        at += 1;
                    }
                }
                out.push_str(&text[start..at]);
                (fresh, wrote_open) = (false, false);
            }
        }
    }
    let mut out = out.trim_end().to_owned();
    if text.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}
