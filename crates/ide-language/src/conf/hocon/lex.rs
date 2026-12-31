//! The tokens of a HOCON text, as the specification's tokenizer splits it
//! (<https://github.com/lightbend/config/blob/main/HOCON.md>). Errors are kept as tokens, so reading goes on.

use super::super::{Problem, Span};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tok {
    Newline,
    /// Whitespace within a line.
    Space,
    Comment,
    Comma,
    Colon,
    Equals,
    PlusEquals,
    OpenCurly,
    CloseCurly,
    OpenSquare,
    CloseSquare,
    /// `"text"`.
    Quoted,
    /// `"""text"""`.
    Triple,
    Unquoted,
    Number,
    Bool,
    Null,
    /// `${path}`, `${?path}`.
    Substitution,
    /// A character that has no meaning outside quotes; reported.
    Bad,
}

impl Tok {
    /// A piece of a string concatenation.
    pub(crate) fn is_simple(self) -> bool {
        matches!(
            self,
            Self::Quoted | Self::Triple | Self::Unquoted | Self::Number | Self::Bool | Self::Null | Self::Bad
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Token {
    pub tok: Tok,
    pub span: Span,
}

/// Characters an unquoted string cannot hold.
pub(crate) const RESERVED: &str = "$\"{}[]:=,+#`^?!@*&\\";

pub(crate) fn is_space(c: char) -> bool {
    c != '\n' && (c.is_whitespace() || matches!(c, '\u{feff}' | '\u{1c}'..='\u{1f}'))
}

pub(crate) fn tokens(text: &str) -> (Vec<Token>, Vec<Problem>) {
    let mut lexer = Lexer { text, at: 0, problems: Vec::new() };
    let mut out = Vec::new();
    while lexer.at < text.len() {
        let start = lexer.at;
        let tok = lexer.next();
        debug_assert!(lexer.at > start);
        out.push(Token { tok, span: Span::new(start, lexer.at) });
    }
    (out, lexer.problems)
}

struct Lexer<'a> {
    text: &'a str,
    at: usize,
    problems: Vec<Problem>,
}

impl<'a> Lexer<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.at..]
    }

    fn take(&mut self, is: impl Fn(char) -> bool) {
        let rest = self.rest();
        self.at += rest.find(|c| !is(c)).unwrap_or(rest.len());
    }

    fn error(&mut self, span: Span, code: &'static str, message: impl Into<String>) {
        self.problems.push(Problem::error(span, code, message));
    }

    fn next(&mut self) -> Tok {
        let rest = self.rest();
        let c = rest.chars().next().unwrap_or('\n');
        let one = |tok| (1, tok);
        let (len, tok) = match c {
            '\n' => one(Tok::Newline),
            ',' => one(Tok::Comma),
            ':' => one(Tok::Colon),
            '=' => one(Tok::Equals),
            '{' => one(Tok::OpenCurly),
            '}' => one(Tok::CloseCurly),
            '[' => one(Tok::OpenSquare),
            ']' => one(Tok::CloseSquare),
            '+' if rest.starts_with("+=") => (2, Tok::PlusEquals),
            '#' => (rest.find('\n').unwrap_or(rest.len()), Tok::Comment),
            '/' if rest.starts_with("//") => (rest.find('\n').unwrap_or(rest.len()), Tok::Comment),
            '"' if rest.starts_with("\"\"\"") => return self.triple(),
            '"' => return self.quoted(),
            '$' => return self.substitution(),
            c if is_space(c) => {
                self.take(is_space);
                return Tok::Space;
            }
            c if RESERVED.contains(c) => {
                let len = c.len_utf8();
                let span = Span::new(self.at, self.at + len);
                self.error(span, "hocon-reserved", format!("`{c}` must be inside quotes"));
                (len, Tok::Bad)
            }
            '0'..='9' | '-' => return self.number(),
            _ => return self.unquoted(),
        };
        self.at += len;
        tok
    }

    fn number(&mut self) -> Tok {
        let rest = self.rest();
        let mut len = rest.find(|c| !matches!(c, '0'..='9' | 'e' | 'E' | '+' | '-' | '.')).unwrap_or(rest.len());
        let is_number = |s: &str| !s.starts_with("-.") && s.parse::<f64>().is_ok();
        if is_number(&rest[..len]) {
            self.at += len;
            return Tok::Number;
        }
        // `a = 1+=`, `10e+3e`: `+` belongs to numbers only.
        len = rest[..len].find('+').unwrap_or(len);
        self.at += len;
        if is_number(&rest[..len]) { Tok::Number } else { Tok::Unquoted }
    }

    fn unquoted(&mut self) -> Tok {
        let rest = self.rest();
        for (word, tok) in [("true", Tok::Bool), ("false", Tok::Bool), ("null", Tok::Null)] {
            if rest.starts_with(word) {
                self.at += word.len();
                return tok;
            }
        }
        let mut len = rest.find(|c| c == '\n' || is_space(c) || RESERVED.contains(c)).unwrap_or(rest.len());
        len = rest[..len].find("//").unwrap_or(len);
        self.at += len;
        Tok::Unquoted
    }

    fn quoted(&mut self) -> Tok {
        let start = self.at;
        let bytes = self.text.as_bytes();
        let mut at = start + 1;
        loop {
            match bytes.get(at) {
                None | Some(b'\n') => {
                    // The line's comment or line break is not a part of what was meant.
                    let end = at - usize::from(bytes[at - 1] == b'\r' && at - 1 > start);
                    self.at = end;
                    self.error(Span::new(start, end), "hocon-open-string", "The string has no closing quote");
                    return Tok::Quoted;
                }
                Some(b'"') => {
                    self.at = at + 1;
                    return Tok::Quoted;
                }
                Some(b'\\') => {
                    let escaped = self.text[at + 1..].chars().next();
                    let hex = self.text.get(at + 2..at + 6);
                    match escaped {
                        None | Some('\n') => at += 1,
                        Some('"' | '\\' | '/' | 'b' | 'f' | 'n' | 'r' | 't') => at += 2,
                        Some('u') if hex.is_some_and(|h| h.bytes().all(|b| b.is_ascii_hexdigit())) => at += 6,
                        Some(c) => {
                            let len = 1 + c.len_utf8();
                            let message = match c {
                                'u' => "`\\u` takes four hex digits".to_owned(),
                                c => format!("Unknown escape `\\{c}`; write `\\\\` for a backslash"),
                            };
                            self.error(Span::new(at, at + len), "hocon-escape", message);
                            at += len;
                        }
                    }
                }
                Some(b) => {
                    if *b < 0x20 {
                        let message = "Control characters in a quoted string must be escaped; write `\\t` for a tab";
                        self.error(Span::new(at, at + 1), "hocon-control", message);
                    }
                    at += 1;
                }
            }
        }
    }

    fn triple(&mut self) -> Tok {
        let start = self.at;
        match self.text[start + 3..].find("\"\"\"") {
            Some(found) => {
                self.at = start + 3 + found + 3;
                // More quotes belong to the string.
                self.take(|c| c == '"');
            }
            None => {
                self.at = self.text.len();
                let message = "The string has no closing `\"\"\"`";
                self.error(Span::new(start, start + 3), "hocon-open-string", message);
            }
        }
        Tok::Triple
    }

    fn substitution(&mut self) -> Tok {
        let start = self.at;
        if !self.rest().starts_with("${") {
            self.at += 1;
            let message = "`$` must be inside quotes, or start a substitution: `${path}`";
            self.error(Span::new(start, start + 1), "hocon-reserved", message);
            return Tok::Bad;
        }
        let bytes = self.text.as_bytes();
        let mut at = start + 2;
        let mut quoted = false;
        loop {
            match bytes.get(at) {
                Some(b'}') if !quoted => {
                    self.at = at + 1;
                    return Tok::Substitution;
                }
                None | Some(b'\n') => break,
                Some(b'"') => quoted = !quoted,
                Some(b'\\') if quoted && bytes.get(at + 1).is_some_and(|b| *b != b'\n') => at += 1,
                // `${${a}}`, `${a = 1`: the path ended before.
                Some(b'$' | b'{' | b'=' | b',') if !quoted => break,
                Some(_) => {}
            }
            at += 1;
        }
        // A character of several bytes after a backslash.
        while !self.text.is_char_boundary(at) {
            at += 1;
        }
        self.at = at.min(self.text.len());
        let end = start + self.text[start..self.at].trim_end().len();
        self.at = end;
        self.error(Span::new(start, end), "hocon-open-substitution", "The substitution has no closing `}`");
        Tok::Substitution
    }
}

/// The characters a quoted string token (its quotes included) stands for.
pub(crate) fn unescaped(token: &str) -> String {
    if let Some(body) = token.strip_prefix("\"\"\"") {
        return body.strip_suffix("\"\"\"").unwrap_or(body).to_owned();
    }
    let body = token.strip_prefix('"').unwrap_or(token);
    // An unterminated string may end with an escaped quote.
    let body = body.strip_suffix('"').unwrap_or(body);
    if !body.contains('\\') {
        return body.to_owned();
    }
    let mut out = String::with_capacity(body.len());
    let mut units: Vec<u16> = Vec::new();
    let mut chars = body.char_indices();
    while let Some((i, c)) = chars.next() {
        let unit = (c == '\\').then(|| body.get(i + 2..i + 6)).flatten().filter(|_| body[i + 1..].starts_with('u'));
        if let Some(unit) = unit.and_then(|hex| u16::from_str_radix(hex, 16).ok()) {
            units.push(unit);
            chars.nth(4);
            continue;
        }
        out.push_str(&String::from_utf16_lossy(&units));
        units.clear();
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next().map(|(_, c)| c) {
            Some('b') => out.push('\u{8}'),
            Some('f') => out.push('\u{c}'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some(c) => out.push(c),
            None => {}
        }
    }
    out.push_str(&String::from_utf16_lossy(&units));
    out
}
