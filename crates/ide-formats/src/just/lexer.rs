//! The tokens of a justfile. The rules are those of just's own lexer: newlines count only outside of brackets, a line
//! indented below a header starts a recipe body, and body text is plain up to `{{`. Where just stops at the first
//! mistake, this one notes it and goes on with the next line.

use crate::{Problem, Span};

pub(super) const CODE: &str = "syntax";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    AmpAmp,
    Asterisk,
    At,
    Backtick,
    Bang,
    BangEquals,
    BangTilde,
    BarBar,
    BraceL,
    BraceR,
    BracketL,
    BracketR,
    Colon,
    ColonColon,
    ColonEquals,
    Comma,
    Comment,
    Dedent,
    Dollar,
    Eof,
    Eol,
    Equals,
    EqualsEquals,
    EqualsTilde,
    /// The part of an `f"…"` string up to a `{{`, between `}}` and `{{`, and from the last `}}`.
    FormatStart,
    FormatContinue,
    FormatEnd,
    Identifier,
    Indent,
    InterpolationEnd,
    InterpolationStart,
    ParenL,
    ParenR,
    Plus,
    PlusPlus,
    Question,
    Slash,
    String,
    Text,
    /// A character just has no use for; reported by the lexer.
    Unknown,
}

impl Kind {
    pub fn describe(self) -> &'static str {
        match self {
            Self::AmpAmp => "`&&`",
            Self::Asterisk => "`*`",
            Self::At => "`@`",
            Self::Backtick => "backtick",
            Self::Bang => "`!`",
            Self::BangEquals => "`!=`",
            Self::BangTilde => "`!~`",
            Self::BarBar => "`||`",
            Self::BraceL => "`{`",
            Self::BraceR => "`}`",
            Self::BracketL => "`[`",
            Self::BracketR => "`]`",
            Self::Colon => "`:`",
            Self::ColonColon => "`::`",
            Self::ColonEquals => "`:=`",
            Self::Comma => "`,`",
            Self::Comment => "comment",
            Self::Dedent => "end of recipe",
            Self::Dollar => "`$`",
            Self::Eof => "end of file",
            Self::Eol => "end of line",
            Self::Equals => "`=`",
            Self::EqualsEquals => "`==`",
            Self::EqualsTilde => "`=~`",
            Self::FormatStart | Self::FormatContinue | Self::FormatEnd => "format string",
            Self::Identifier => "identifier",
            Self::Indent => "indentation",
            Self::InterpolationEnd => "`}}`",
            Self::InterpolationStart => "`{{`",
            Self::ParenL => "`(`",
            Self::ParenR => "`)`",
            Self::Plus => "`+`",
            Self::PlusPlus => "`++`",
            Self::Question => "`?`",
            Self::Slash => "`/`",
            Self::String => "string",
            Self::Text => "recipe text",
            Self::Unknown => "unknown character",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub span: Span,
}

/// How a string or a backtick is delimited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Quote {
    pub mark: char,
    pub triple: bool,
}

impl Quote {
    fn at(text: &str) -> Option<Self> {
        let mark = text.chars().next().filter(|c| matches!(c, '"' | '\'' | '`'))?;
        Some(Self { mark, triple: text.chars().take(3).filter(|c| *c == mark).count() == 3 && text.len() >= 3 })
    }

    pub fn len(self) -> usize {
        if self.triple { 3 } else { 1 }
    }

    fn closes(self, text: &str) -> bool {
        text.chars().take(self.len()).filter(|c| *c == self.mark).count() == self.len()
    }

    pub fn escapes(self) -> bool {
        self.mark == '"'
    }
}

/// What a bracket or a `{{` is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Open {
    Paren,
    Bracket,
    Brace,
    Interpolation,
    Format(Quote),
}

impl Open {
    fn text(self) -> &'static str {
        match self {
            Self::Paren => "(",
            Self::Bracket => "[",
            Self::Brace => "{",
            Self::Interpolation | Self::Format(_) => "{{",
        }
    }
}

pub struct Lexed {
    pub tokens: Vec<Token>,
    pub problems: Vec<Problem>,
    /// Where the text ends: inside a comment, a string or the text of a recipe, nothing can be completed.
    pub end: End,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Code,
    Interpolation,
    Body,
    Comment,
    String,
}

struct Lexer<'a> {
    text: &'a str,
    at: usize,
    tokens: Vec<Token>,
    problems: Vec<Problem>,
    open: Vec<(Open, Span)>,
    /// The indentation of the recipe body being read.
    body: Option<&'a str>,
    end: End,
}

pub fn lex(text: &str) -> Lexed {
    let mut lexer = Lexer {
        text,
        at: if text.starts_with('\u{feff}') { 3 } else { 0 },
        tokens: Vec::new(),
        problems: Vec::new(),
        open: Vec::new(),
        body: None,
        end: End::Code,
    };
    lexer.run();
    Lexed { tokens: lexer.tokens, problems: lexer.problems, end: lexer.end }
}

fn blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

fn indentation(text: &str) -> &str {
    &text[..text.len() - text.trim_start_matches(blank).len()]
}

pub fn identifier_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

pub fn identifier_continue(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Whether a line can only be an item of its own, not what a bracket above it still holds: `name … :`.
fn starts_item(line: &str) -> bool {
    let line = line.strip_prefix('@').unwrap_or(line);
    if !line.starts_with(identifier_start) {
        return false;
    }
    let head = line.split(['\'', '"', '`', '#', '(', '[', '{']).next().unwrap_or_default();
    head.contains(':')
}

impl<'a> Lexer<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.problems.push(Problem::error(span, message, CODE));
    }

    fn token(&mut self, kind: Kind, len: usize) {
        self.tokens.push(Token { kind, span: self.at..self.at + len });
        self.at += len;
    }

    fn line_start(&self) -> bool {
        self.at == 0 || self.text[..self.at].ends_with('\n') || self.at == 3 && self.text.starts_with('\u{feff}')
    }

    fn run(&mut self) {
        while self.at < self.text.len() {
            self.end = End::Code;
            if self.open.is_empty() && self.line_start() {
                self.start_line();
                if self.at >= self.text.len() {
                    break;
                }
            }
            if self.open.is_empty() && self.body.is_some() {
                self.body_text();
            } else {
                self.code();
            }
        }
        if self.end == End::Code && self.open.iter().any(|o| o.0 == Open::Interpolation) {
            self.end = End::Interpolation;
        } else if self.end == End::Code && self.body.is_some() {
            self.end = End::Body;
        }
        self.unclosed();
        if self.body.take().is_some() {
            self.token(Kind::Dedent, 0);
        }
        self.token(Kind::Eof, 0);
    }

    /// Reports the innermost bracket that nothing closes and forgets all of them.
    fn unclosed(&mut self) {
        if let Some((open, span)) = self.open.pop() {
            self.error(span, format!("unclosed `{}`", open.text()));
        }
        self.open.clear();
    }

    /// The indentation of a line: it starts, continues or ends a recipe body.
    fn start_line(&mut self) {
        let space = indentation(self.rest());
        let rest = &self.rest()[space.len()..];
        let empty = rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n");
        let from = self.at;
        if empty {
            self.at += space.len();
            let next = rest.lines().find(|l| !l.trim_matches(blank).is_empty());
            if self.body.is_some() && next.is_some_and(|l| !l.starts_with(blank)) {
                self.body = None;
                self.token(Kind::Dedent, 0);
            }
            return;
        }
        let Some(body) = self.body else {
            if !space.is_empty() {
                if space.contains(' ') && space.contains('\t') {
                    self.error(from..from + space.len(), "found a mix of tabs and spaces in leading whitespace");
                }
                self.token(Kind::Indent, space.len());
                self.body = Some(space);
            }
            return;
        };
        if space.is_empty() {
            self.body = None;
            self.token(Kind::Dedent, 0);
        } else if space.starts_with(body) {
            self.at += body.len();
        } else {
            let show = |s: &str| s.replace(' ', "␠").replace('\t', "␉");
            let message = format!(
                "recipe line has inconsistent leading whitespace, started with `{}` but found line with `{}`",
                show(body),
                show(space)
            );
            self.error(from..from + space.len(), message);
            self.at += space.len();
        }
    }

    fn body_text(&mut self) {
        let rest = self.rest();
        let line = rest.find('\n').map_or(rest.len(), |i| if rest[..i].ends_with('\r') { i - 1 } else { i });
        let mut from = 0;
        let start = loop {
            match rest[from..line].find("{{") {
                Some(i) if rest[from + i..].starts_with("{{{{") => from += i + 4,
                Some(i) => break Some(from + i),
                None => break None,
            }
        };
        // Without a `}}` in the paragraph below, the rest of the line is text again.
        let closed = start.is_some_and(|s| {
            let below = &rest[s..];
            let paragraph = below.find("\n\n").unwrap_or(below.len());
            below[..paragraph].contains("}}")
        });
        match start {
            Some(start) if closed => {
                if start > 0 {
                    self.token(Kind::Text, start);
                }
                self.open.push((Open::Interpolation, self.at..self.at + 2));
                self.token(Kind::InterpolationStart, 2);
            }
            Some(start) => {
                self.error(self.at + start..self.at + start + 2, "unterminated interpolation");
                self.end = if line == rest.len() { End::Interpolation } else { End::Body };
                self.token(Kind::Text, line);
            }
            None if line > 0 => {
                self.token(Kind::Text, line);
                self.end = End::Body;
            }
            None => self.newline(),
        }
    }

    fn newline(&mut self) {
        let len = if self.rest().starts_with('\r') { 2 } else { 1 };
        if self.open.is_empty() {
            self.token(Kind::Eol, len);
            return;
        }
        // An item can't start inside of a bracket: the bracket was never closed.
        let below = &self.rest()[len..];
        let next = below.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let format = self.open.iter().any(|o| matches!(o.0, Open::Format(_)));
        if !format && starts_item(next) {
            self.unclosed();
            self.token(Kind::Eol, len);
        } else {
            self.at += len;
        }
    }

    fn close(&mut self, close: Open, kind: Kind) {
        let text = match close {
            Open::Paren => ")",
            Open::Bracket => "]",
            _ => "}",
        };
        let at = self.at..self.at + 1;
        match self.open.last().cloned() {
            Some((open, _)) if open == close => {
                self.open.pop();
            }
            Some((open, span)) if open != Open::Interpolation && !matches!(open, Open::Format(_)) => {
                let line = self.text[..span.start].matches('\n').count() + 1;
                let message = format!(
                    "mismatched closing delimiter `{text}`, did you mean to close the `{}` on line {line}?",
                    open.text()
                );
                self.error(at, message);
                self.open.pop();
            }
            _ => self.error(at, format!("unexpected closing delimiter `{text}`")),
        }
        self.token(kind, 1);
    }

    fn code(&mut self) {
        let rest = self.rest();
        // `}}` ends the interpolation even when a bracket in it is still open.
        if rest.starts_with("}}")
            && let Some(at) = self.open.iter().rposition(|o| matches!(o.0, Open::Interpolation | Open::Format(_)))
            && !self.open[at..].iter().any(|o| o.0 == Open::Brace)
        {
            if at + 1 < self.open.len() {
                let (open, span) = self.open[self.open.len() - 1].clone();
                self.error(span, format!("unclosed `{}`", open.text()));
                self.open.truncate(at + 1);
            }
            match self.open[at].0 {
                Open::Format(quote) => self.string(quote, true),
                _ => {
                    self.open.pop();
                    self.token(Kind::InterpolationEnd, 2);
                }
            }
            return;
        }
        let two = |s: &str| rest.starts_with(s);
        let c = rest.chars().next().unwrap_or_default();
        match c {
            ' ' | '\t' => self.at += indentation(rest).len(),
            '\n' => self.newline(),
            '\r' if two("\r\n") => self.newline(),
            '#' => {
                let len = rest.find('\n').unwrap_or(rest.len());
                let len = rest[..len].trim_end_matches('\r').len();
                if self.open.is_empty() {
                    self.token(Kind::Comment, len);
                } else {
                    self.at += len;
                }
                self.end = End::Comment;
            }
            '\\' if two("\\\n") || two("\\\r\n") => {
                self.at += if two("\\\n") { 2 } else { 3 };
                self.at += indentation(self.rest()).len();
            }
            '(' => self.opened(Open::Paren, Kind::ParenL),
            '[' => self.opened(Open::Bracket, Kind::BracketL),
            '{' => self.opened(Open::Brace, Kind::BraceL),
            ')' => self.close(Open::Paren, Kind::ParenR),
            ']' => self.close(Open::Bracket, Kind::BracketR),
            '}' => self.close(Open::Brace, Kind::BraceR),
            '&' if two("&&") => self.token(Kind::AmpAmp, 2),
            '|' if two("||") => self.token(Kind::BarBar, 2),
            '!' if two("!=") => self.token(Kind::BangEquals, 2),
            '!' if two("!~") => self.token(Kind::BangTilde, 2),
            '!' => self.token(Kind::Bang, 1),
            '=' if two("==") => self.token(Kind::EqualsEquals, 2),
            '=' if two("=~") => self.token(Kind::EqualsTilde, 2),
            '=' => self.token(Kind::Equals, 1),
            '+' if two("++") => self.token(Kind::PlusPlus, 2),
            '+' => self.token(Kind::Plus, 1),
            ':' if two(":=") => self.token(Kind::ColonEquals, 2),
            ':' if two("::") => self.token(Kind::ColonColon, 2),
            ':' => self.token(Kind::Colon, 1),
            '$' => self.token(Kind::Dollar, 1),
            '*' => self.token(Kind::Asterisk, 1),
            ',' => self.token(Kind::Comma, 1),
            '/' => self.token(Kind::Slash, 1),
            '?' => self.token(Kind::Question, 1),
            '@' => self.token(Kind::At, 1),
            '"' | '\'' | '`' => {
                if let Some(quote) = Quote::at(rest) {
                    self.string(quote, false);
                }
            }
            c if identifier_start(c) => {
                let len = rest.find(|c| !identifier_continue(c)).unwrap_or(rest.len());
                self.token(Kind::Identifier, len);
            }
            c => {
                let (at, len) = (self.at, c.len_utf8());
                self.error(at..at + len, format!("unknown start of token `{}`", c.escape_debug()));
                self.token(Kind::Unknown, len);
            }
        }
    }

    fn opened(&mut self, open: Open, kind: Kind) {
        self.open.push((open, self.at..self.at + 1));
        self.token(kind, 1);
    }

    /// A string or a backtick, or with `resumed` the part of a format string from a `}}` on.
    fn string(&mut self, quote: Quote, resumed: bool) {
        let rest = self.rest();
        let open = if resumed { 2 } else { quote.len() };
        let format = resumed
            || quote.mark != '`'
                && self.tokens.last().is_some_and(|t| {
                    t.kind == Kind::Identifier && t.span.end == self.at && &self.text[t.span.clone()] == "f"
                });
        let mut at = open;
        loop {
            let left = &rest[at..];
            let Some(c) = left.chars().next() else {
                let (from, len) = (self.at, rest.find('\n').unwrap_or(rest.len()).max(open));
                let what = if quote.mark == '`' { "backtick" } else { "string" };
                self.error(from..from + open, format!("unterminated {what}"));
                if resumed {
                    self.open.pop();
                }
                // What follows is read as if the string ended with its line.
                let len = rest[..len].trim_end_matches('\r').len().max(open);
                self.token(Kind::Unknown, len);
                if self.at == self.text.len() {
                    self.end = End::String;
                }
                return;
            };
            if format && left.starts_with("{{{{") {
                at += 4;
            } else if format && left.starts_with("{{") {
                let start = self.at;
                self.token(if resumed { Kind::FormatContinue } else { Kind::FormatStart }, at + 2);
                if !resumed {
                    self.open.push((Open::Format(quote), start + at..start + at + 2));
                }
                return;
            } else if quote.closes(left) {
                self.escapes(quote, open, at);
                if resumed {
                    self.open.pop();
                }
                let kind = match quote.mark {
                    _ if resumed => Kind::FormatEnd,
                    '`' => Kind::Backtick,
                    _ => Kind::String,
                };
                self.token(kind, at + quote.len());
                return;
            } else if c == '\\' && quote.escapes() {
                at += 1 + left[1..].chars().next().map_or(0, char::len_utf8);
            } else {
                at += c.len_utf8();
            }
        }
    }

    /// Reports what just can't read after a `\` in the string at `self.at`, whose contents are `from..to`.
    fn escapes(&mut self, quote: Quote, from: usize, to: usize) {
        if !quote.escapes() {
            return;
        }
        let base = self.at;
        let contents = &self.rest()[from..to];
        let mut at = 0;
        while let Some(i) = contents[at..].find('\\') {
            let start = at + i;
            let after = &contents[start + 1..];
            let Some(c) = after.chars().next() else { break };
            let mut len = 1 + c.len_utf8();
            let problem = match c {
                'n' | 'r' | 't' | '\\' | '"' | '\n' => None,
                '\r' if after.starts_with("\r\n") => None,
                'u' => {
                    let hex = after[1..].strip_prefix('{').and_then(|r| r.split_once('}')).map(|(hex, _)| hex);
                    len += hex.map_or(0, |h| h.len() + 2);
                    match hex {
                        None => Some("expected a unicode escape sequence like `\\u{1F600}`".to_owned()),
                        Some("") => Some("unicode escape sequences must not be empty".to_owned()),
                        Some(hex) if hex.len() > 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) => {
                            Some(format!("`{hex}` is not a code point of one to six hex digits"))
                        }
                        Some(hex) if u32::from_str_radix(hex, 16).ok().and_then(char::from_u32).is_none() => {
                            Some(format!("unicode escape sequence value `{hex}` is not a valid code point"))
                        }
                        Some(_) => None,
                    }
                }
                c => Some(format!("`\\{}` is not a valid escape sequence", c.escape_debug())),
            };
            if let Some(message) = problem {
                self.error(base + from + start..base + from + start + len, message);
            }
            at = start + len;
        }
    }
}
