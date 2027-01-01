//! The keys and values of JSON and TOML with the way to each of them, read without giving up on a mistake.

use crate::value::Span;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Key,
    String,
    /// A number, `true`, `null`.
    Word,
}

/// A key or a value.
#[derive(Debug)]
pub(super) struct At<'a> {
    /// The keys that lead to it, its own included; `[]` stands for an item of a list.
    pub path: &'a [String],
    pub kind: Kind,
    /// Without the quotes.
    pub span: Span,
}

impl At<'_> {
    /// Whether the way to it is `way`, where `*` stands for any key.
    pub fn is(&self, way: &[&str]) -> bool {
        self.path.len() == way.len() && self.within(way)
    }

    /// Whether the way to it starts with `way`.
    pub fn within(&self, way: &[&str]) -> bool {
        self.path.len() >= way.len() && self.path.iter().zip(way).all(|(key, want)| *want == "*" || key == want)
    }
}

type Visit<'v> = dyn FnMut(At<'_>) + 'v;

/// The item of a list, as a key.
const ITEM: &str = "[]";

/// Nested deeper, nothing is a declaration any more.
const MAX_DEPTH: usize = 64;

/// The end of the contents of a string whose quotes opened right before `from`: at `quote`, or with the line.
fn string_end(text: &str, from: usize, quote: u8, escapes: bool) -> usize {
    let bytes = text.as_bytes();
    let mut at = from;
    while let Some(&b) = bytes.get(at) {
        match b {
            b'\\' if escapes && !matches!(bytes.get(at + 1), None | Some(b'\n' | b'\r')) => at += 2,
            b'\n' => break,
            b if b == quote => return at,
            _ => at += 1,
        }
    }
    let end = at.min(bytes.len());
    // An escape may have stepped into a character.
    let end = (end..=text.len()).find(|&i| text.is_char_boundary(i)).unwrap_or(text.len());
    from + text[from..end].trim_end_matches('\r').len()
}

fn after_quote(text: &str, end: usize, quote: u8) -> usize {
    if text.as_bytes().get(end) == Some(&quote) { end + 1 } else { end }
}

/// JSON, with comments.
pub(super) fn json(text: &str, visit: &mut Visit<'_>) {
    enum Open {
        /// Whether a key comes next.
        Object(bool),
        Array,
    }
    let bytes = text.as_bytes();
    let (mut open, mut path): (Vec<Open>, Vec<String>) = (Vec::new(), Vec::new());
    let mut at = 0;
    while let Some(&b) = bytes.get(at) {
        match b {
            b'"' => {
                let end = string_end(text, at + 1, b'"', true);
                let span = at + 1..end;
                at = after_quote(text, end, b'"');
                match open.last() {
                    // A string on a line of its own before another one is a key being written.
                    Some(Open::Object(true)) => {
                        path.pop();
                        path.push(text[span.clone()].to_owned());
                        visit(At { path: &path, kind: Kind::Key, span });
                    }
                    Some(_) => visit(At { path: &path, kind: Kind::String, span }),
                    None => {}
                }
            }
            b'/' if bytes.get(at + 1) == Some(&b'/') => at += text[at..].find('\n').unwrap_or(text.len() - at),
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at += text[at + 2..].find("*/").map_or(text.len() - at, |end| end + 4);
            }
            b':' => {
                if let Some(Open::Object(key_next)) = open.last_mut() {
                    *key_next = false;
                }
                at += 1;
            }
            b',' => {
                if let Some(Open::Object(key_next)) = open.last_mut() {
                    *key_next = true;
                }
                at += 1;
            }
            b'{' | b'[' => {
                let object = b == b'{';
                open.push(if object { Open::Object(true) } else { Open::Array });
                path.push(if object { String::new() } else { ITEM.to_owned() });
                at += 1;
            }
            b'}' | b']' => {
                if open.pop().is_some() {
                    path.pop();
                }
                at += 1;
            }
            b if b.is_ascii_alphanumeric() || b == b'-' => {
                let word = |b: &u8| b.is_ascii_alphanumeric() || b"+-.".contains(b);
                let end = at + bytes[at..].iter().take_while(|b| word(b)).count();
                if matches!(open.last(), Some(Open::Object(false) | Open::Array)) {
                    visit(At { path: &path, kind: Kind::Word, span: at..end });
                }
                at = end;
            }
            _ => at += 1,
        }
    }
}

/// TOML.
pub(super) fn toml(text: &str, visit: &mut Visit<'_>) {
    let mut toml = Toml { text, at: 0, path: Vec::new(), visit };
    let mut table = 0;
    while toml.at < text.len() {
        toml.blank(true);
        let before = toml.at;
        if toml.peek() == Some(b'[') {
            toml.path.clear();
            let list = text[toml.at..].starts_with("[[");
            toml.at += if list { 2 } else { 1 };
            toml.key();
            if list {
                toml.path.push(ITEM.to_owned());
            }
            table = toml.path.len();
        } else {
            toml.path.truncate(table);
            toml.pair(0);
        }
        // What is left of a line that is not understood.
        if toml.at == before || toml.peek().is_some() && !toml.starts_line() {
            toml.at += text[toml.at..].find('\n').map_or(text.len() - toml.at, |end| end + 1);
        }
    }
}

struct Toml<'t, 'v, 'f> {
    text: &'t str,
    at: usize,
    path: Vec<String>,
    visit: &'v mut Visit<'f>,
}

impl Toml<'_, '_, '_> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    /// Steps over spaces and comments, and over line ends with `lines`.
    fn blank(&mut self, lines: bool) {
        while let Some(b) = self.peek() {
            match b {
                b' ' | b'\t' => self.at += 1,
                b'\r' | b'\n' if lines => self.at += 1,
                b'#' => self.at += self.text[self.at..].find('\n').unwrap_or(self.text.len() - self.at),
                _ => break,
            }
        }
    }

    /// A key and what it leads to; the keys with dots between them join the path one by one.
    fn key(&mut self) {
        loop {
            self.blank(false);
            let (span, next) = match self.peek() {
                Some(quote @ (b'"' | b'\'')) => {
                    let end = string_end(self.text, self.at + 1, quote, quote == b'"');
                    (self.at + 1..end, after_quote(self.text, end, quote))
                }
                _ => {
                    let rest = &self.text[self.at..];
                    let bare = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
                    let end = self.at + rest.find(|c| !bare(c)).unwrap_or(rest.len());
                    (self.at..end, end)
                }
            };
            self.at = next;
            self.path.push(self.text[span.clone()].to_owned());
            (self.visit)(At { path: &self.path, kind: Kind::Key, span });
            self.blank(false);
            if self.peek() != Some(b'.') {
                return;
            }
            self.at += 1;
        }
    }

    fn pair(&mut self, depth: usize) {
        self.key();
        if self.peek() == Some(b'=') {
            self.at += 1;
            self.blank(false);
            self.value(depth);
            self.blank(false);
        }
    }

    fn starts_line(&self) -> bool {
        matches!(self.text[..self.at].trim_end_matches([' ', '\t']).as_bytes().last(), None | Some(b'\n'))
    }

    /// Whether a list that is still open ended before this line: it starts a table or a key.
    fn leaves_list(&self) -> bool {
        if !self.starts_line() {
            return false;
        }
        let line = self.text[self.at..].lines().next().unwrap_or_default();
        let bare = |c: char| c.is_alphanumeric() || "-_.\"' ".contains(c);
        let name = line.trim_start_matches('[');
        let word = &name[..name.find(|c| !bare(c)).unwrap_or(name.len())];
        if line.starts_with('[') {
            return word.starts_with(char::is_alphabetic) && name[word.len()..].starts_with(']');
        }
        !word.starts_with(['"', '\'', ' ']) && !word.is_empty() && name[word.len()..].starts_with('=')
    }

    fn value(&mut self, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        match self.peek() {
            Some(quote @ (b'"' | b'\'')) => {
                let triple = if quote == b'"' { "\"\"\"" } else { "'''" };
                let span = if self.text[self.at..].starts_with(triple) {
                    let from = self.at + 3;
                    let end = self.text[from..].find(triple).map_or(self.text.len(), |end| from + end);
                    self.at = (end + 3).min(self.text.len());
                    from..end
                } else {
                    let end = string_end(self.text, self.at + 1, quote, quote == b'"');
                    let span = self.at + 1..end;
                    self.at = after_quote(self.text, end, quote);
                    span
                };
                (self.visit)(At { path: &self.path, kind: Kind::String, span });
            }
            Some(b'[') => {
                self.at += 1;
                self.path.push(ITEM.to_owned());
                loop {
                    self.blank(true);
                    match self.peek() {
                        Some(b']') => {
                            self.at += 1;
                            break;
                        }
                        Some(b',') => self.at += 1,
                        None => break,
                        _ if self.leaves_list() => break,
                        _ => {
                            let before = self.at;
                            self.value(depth + 1);
                            if self.at == before {
                                self.at += self.text[self.at..].chars().next().map_or(1, char::len_utf8);
                            }
                        }
                    }
                }
                self.path.pop();
            }
            Some(b'{') => {
                self.at += 1;
                let table = self.path.len();
                loop {
                    self.blank(false);
                    match self.peek() {
                        Some(b'}') => {
                            self.at += 1;
                            break;
                        }
                        Some(b',') => self.at += 1,
                        None | Some(b'\r' | b'\n') => break,
                        _ => {
                            let before = self.at;
                            self.pair(depth + 1);
                            self.path.truncate(table);
                            if self.at == before {
                                self.at += self.text[self.at..].chars().next().map_or(1, char::len_utf8);
                            }
                        }
                    }
                }
            }
            _ => {
                let rest = &self.text[self.at..];
                let end = rest.find([',', ']', '}', '#', '\r', '\n', ' ', '\t']).unwrap_or(rest.len());
                let span = self.at..self.at + end;
                self.at = span.end;
                if !span.is_empty() {
                    (self.visit)(At { path: &self.path, kind: Kind::Word, span });
                }
            }
        }
    }
}
