//! Kotlin text as tokens with their brackets matched. It needs no grammar, so it is fast enough to run on every
//! keystroke, and half-written code or the type arguments of a call don't throw it off.

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Word,
    Number,
    /// `(`, `[`, `{` and the `${` of a template.
    Open(u8),
    Close(u8),
    /// The quotes around a string.
    Quote,
    /// Literal text of a string.
    Text,
    /// `$name` in a string.
    Template,
    Symbol,
}

#[derive(Clone, Debug)]
pub(super) struct Token {
    pub kind: Kind,
    pub range: Range<usize>,
    /// It is the first on its line.
    pub first: bool,
    /// The place of the other bracket.
    pub pair: Option<usize>,
}

pub(super) const TEMPLATE: u8 = b'$';

struct Lexer<'t> {
    text: &'t str,
    bytes: &'t [u8],
    at: usize,
    first: bool,
    tokens: Vec<Token>,
    comments: Vec<Range<usize>>,
    open: Vec<usize>,
}

pub(super) fn tokens(text: &str) -> Vec<Token> {
    tokens_and_comments(text).0
}

pub(super) fn tokens_and_comments(text: &str) -> (Vec<Token>, Vec<Range<usize>>) {
    let mut lexer = Lexer {
        text,
        bytes: text.as_bytes(),
        at: 0,
        first: true,
        tokens: Vec::with_capacity(text.len() / 5),
        comments: Vec::new(),
        open: Vec::new(),
    };
    lexer.run();
    (lexer.tokens, lexer.comments)
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// A string whose template is being read: whether it is raw, and how many `$` start a template.
struct Str {
    raw: bool,
    dollars: usize,
}

impl Lexer<'_> {
    fn push(&mut self, kind: Kind, range: Range<usize>) {
        let first = std::mem::take(&mut self.first);
        self.tokens.push(Token { kind, range, first, pair: None });
    }

    fn run(&mut self) {
        // The strings around the place, with how many brackets were open at each template.
        let mut strings: Vec<(Str, usize)> = Vec::new();
        while self.at < self.bytes.len() {
            let start = self.at;
            let rest = &self.bytes[start..];
            match rest[0] {
                b'\n' => {
                    self.first = true;
                    self.at += 1;
                }
                b if b.is_ascii_whitespace() => self.at += 1,
                b'/' if rest.starts_with(b"//") => {
                    self.at = self.line_end(start);
                    self.comments.push(start..self.at);
                }
                b'/' if rest.starts_with(b"/*") => {
                    self.comment();
                    self.comments.push(start..self.at);
                }
                b'#' if start == 0 && rest.starts_with(b"#!") => self.at = self.line_end(start),
                b'"' | b'$' => {
                    let dollars = rest.iter().take_while(|b| **b == b'$').count();
                    if rest.get(dollars) != Some(&b'"') {
                        self.at += dollars.max(1);
                        continue;
                    }
                    let raw = rest[dollars..].starts_with(b"\"\"\"");
                    self.at += dollars + if raw { 3 } else { 1 };
                    self.push(Kind::Quote, start..self.at);
                    let string = Str { raw, dollars: dollars.max(1) };
                    if self.string(&string) {
                        strings.push((string, self.open.len()));
                    }
                }
                b'\'' => self.character(),
                b'`' => {
                    let end = self.text[start + 1..].find(['`', '\n']).map_or(self.bytes.len(), |n| start + n + 2);
                    self.at = end;
                    self.push(Kind::Word, start..end);
                }
                b @ (b'(' | b'[' | b'{') => {
                    self.at += 1;
                    self.open(b, start..start + 1);
                }
                b @ (b')' | b']' | b'}') => {
                    self.at += 1;
                    self.close(b, start..start + 1);
                    // The end of a template: the rest of its string follows.
                    if b == b'}' && strings.last().is_some_and(|(_, open)| *open > self.open.len()) {
                        let (string, _) = strings.pop().expect("just seen");
                        if self.string(&string) {
                            strings.push((string, self.open.len()));
                        }
                    }
                }
                b if b.is_ascii_digit() => {
                    let end = rest.iter().position(|b| !is_word(*b)).unwrap_or(rest.len());
                    self.at += end;
                    self.push(Kind::Number, start..self.at);
                }
                b if is_word(b) => {
                    let end = rest.iter().position(|b| !is_word(*b)).unwrap_or(rest.len());
                    self.at += end;
                    self.push(Kind::Word, start..self.at);
                }
                _ => {
                    const LONG: [&[u8]; 14] = [
                        b"?.", b"::", b"->", b"===", b"!==", b"==", b"!=", b"<=", b">=", b"?:", b"!!", b"..", b"&&",
                        b"||",
                    ];
                    let len = LONG.iter().find(|s| rest.starts_with(s)).map_or(1, |s| s.len());
                    self.at += len;
                    self.push(Kind::Symbol, start..self.at);
                }
            }
        }
    }

    fn line_end(&self, from: usize) -> usize {
        self.bytes[from..].iter().position(|b| *b == b'\n').map_or(self.bytes.len(), |n| from + n)
    }

    /// Block comments nest.
    fn comment(&mut self) {
        let mut depth = 0;
        while self.at < self.bytes.len() {
            let rest = &self.bytes[self.at..];
            if rest.starts_with(b"/*") {
                depth += 1;
                self.at += 2;
            } else if rest.starts_with(b"*/") {
                depth -= 1;
                self.at += 2;
                if depth == 0 {
                    return;
                }
            } else {
                self.first |= rest[0] == b'\n';
                self.at += 1;
            }
        }
    }

    fn character(&mut self) {
        let start = self.at;
        let mut i = start + 1;
        while i < self.bytes.len() && !matches!(self.bytes[i], b'\'' | b'\n') {
            i += if self.bytes[i] == b'\\' { 2 } else { 1 };
        }
        // The end of a line is not a part of it.
        let closed = self.bytes.get(i) == Some(&b'\'');
        self.at = (i + usize::from(closed)).min(self.bytes.len());
        self.push(Kind::Number, start..self.at);
    }

    fn open(&mut self, bracket: u8, range: Range<usize>) {
        self.open.push(self.tokens.len());
        self.push(Kind::Open(bracket), range);
    }

    fn close(&mut self, bracket: u8, range: Range<usize>) {
        let own = |open: u8| match bracket {
            b')' => open == b'(',
            b']' => open == b'[',
            _ => matches!(open, b'{' | TEMPLATE),
        };
        let found = self.open.iter().rposition(|at| matches!(self.tokens[*at].kind, Kind::Open(b) if own(b)));
        // A brace closes the brackets left open in it; another bracket too many closes nothing.
        let found = found.filter(|depth| bracket == b'}' || depth + 1 == self.open.len());
        let this = self.tokens.len();
        self.push(Kind::Close(bracket), range);
        if let Some(depth) = found {
            let open = self.open[depth];
            self.open.truncate(depth);
            self.tokens[open].pair = Some(this);
            self.tokens[this].pair = Some(open);
        }
    }

    /// Reads a string from where it stands. Whether it stopped behind a `${`, and not at the end of the string.
    fn string(&mut self, string: &Str) -> bool {
        let mut from = self.at;
        loop {
            let rest = &self.bytes[self.at..];
            let ends = match rest.first() {
                None => true,
                Some(b'\n') => !string.raw,
                Some(b'"') => !string.raw || rest.starts_with(b"\"\"\""),
                _ => false,
            };
            if ends {
                break;
            }
            match rest[0] {
                b'\\' if !string.raw => self.at = (self.at + 2).min(self.bytes.len()),
                b'$' => {
                    let run = rest.iter().take_while(|b| **b == b'$').count();
                    let next = rest.get(run).copied().unwrap_or(0);
                    let starts = next == b'{' || next == b'_' || next == b'`' || next.is_ascii_alphabetic();
                    if run < string.dollars || !starts {
                        self.at += run;
                        continue;
                    }
                    let start = self.at + run - string.dollars;
                    self.text_piece(from..start);
                    self.at += run;
                    if next == b'{' {
                        self.at += 1;
                        self.open(TEMPLATE, start..self.at);
                        return true;
                    }
                    let name = self.bytes[self.at..].iter().position(|b| !is_word(*b) && *b != b'`');
                    self.at = name.map_or(self.bytes.len(), |n| self.at + n);
                    self.push(Kind::Template, start..self.at);
                    from = self.at;
                }
                _ => self.at += 1,
            }
        }
        // An escape may have been cut in two at the very end of the text.
        while !self.text.is_char_boundary(self.at) {
            self.at += 1;
        }
        self.text_piece(from..self.at);
        if self.bytes.get(self.at) == Some(&b'"') {
            // `""""`: the last three quotes of a raw string end it.
            let run = self.bytes[self.at..].iter().take_while(|b| **b == b'"').count();
            let end = self.at + if string.raw { run } else { 1 };
            self.push(Kind::Quote, self.at..end);
            self.at = end;
        }
        false
    }

    fn text_piece(&mut self, range: Range<usize>) {
        if !range.is_empty() {
            self.push(Kind::Text, range);
        }
    }
}
