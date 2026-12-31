//! `$NAME` and `${NAME…}` in Dockerfile words, read as BuildKit's shell lexer does (`frontend/dockerfile/shell`):
//! quotes, escapes, the modifiers `:-` `:+` `:?` `#` `%` `/`, and its errors.

use super::parse::Span;

/// A variable read in some text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Use {
    pub name: String,
    /// The name alone.
    pub at: Span,
    /// `${NAME:-x}`: a missing value is dealt with.
    pub handles_missing: bool,
}

#[derive(Debug)]
pub struct Error {
    pub at: Span,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct Expanded {
    pub text: String,
    pub uses: Vec<Use>,
    /// Every variable had a value and only simple forms were used, so `text` is what the build sees.
    pub exact: bool,
}

type Lookup<'a> = &'a dyn Fn(&str) -> Option<String>;

struct Lexer<'a> {
    text: &'a str,
    at: usize,
    escape: char,
    lookup: Lookup<'a>,
    uses: Vec<Use>,
    exact: bool,
    /// `${…}` open at once.
    depth: usize,
}

/// Nobody writes more by hand, and the build's own lexer would run out of stack.
const MAX_DEPTH: usize = 100;

/// Expands `text` with the values of `lookup`.
pub fn expand(text: &str, escape: char, lookup: Lookup) -> Result<Expanded, Error> {
    let mut lexer = Lexer { text, at: 0, escape, lookup, uses: Vec::new(), exact: true, depth: 0 };
    let out = lexer.until(None)?;
    Ok(Expanded { text: out, uses: lexer.uses, exact: lexer.exact })
}

pub fn unquote(text: &str) -> String {
    expand(text, '\\', &|_| None).map(|e| e.text).unwrap_or_else(|_| text.to_owned())
}

impl Lexer<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.at..].chars().next()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.at += c.len_utf8();
        Some(c)
    }

    fn error<T>(&self, from: usize, message: impl Into<String>) -> Result<T, Error> {
        Err(Error { at: from..self.at.max(from), message: message.into() })
    }

    fn until(&mut self, stop: Option<char>) -> Result<String, Error> {
        let mut out = String::new();
        let start = self.at;
        while let Some(c) = self.peek() {
            if Some(c) == stop {
                self.next();
                return Ok(out);
            }
            match c {
                '$' => out.push_str(&self.dollar()?),
                '\'' | '"' => out.push_str(&self.quoted(c)?),
                _ => {
                    self.next();
                    out.extend(if c == self.escape { self.next() } else { Some(c) });
                }
            }
        }
        match stop {
            Some(stop) => self.error(start, format!("`{stop}` is missing")),
            None => Ok(out),
        }
    }

    fn quoted(&mut self, quote: char) -> Result<String, Error> {
        let start = self.at;
        self.next();
        let mut out = String::new();
        while let Some(c) = self.peek() {
            if c == quote {
                self.next();
                return Ok(out);
            }
            if quote == '"' && c == '$' {
                out.push_str(&self.dollar()?);
                continue;
            }
            self.next();
            if quote == '"' && c == self.escape {
                match self.peek() {
                    Some(n) if n == '"' || n == '$' || n == self.escape => {
                        self.next();
                        out.push(n);
                    }
                    Some(_) => out.push(c),
                    None => {}
                }
            } else {
                out.push(c);
            }
        }
        self.error(start, if quote == '"' { "Closing `\"` is missing" } else { "Closing `'` is missing" })
    }

    fn name(&mut self) -> Span {
        let start = self.at;
        match self.peek() {
            Some(c) if c.is_numeric() => {
                while self.peek().is_some_and(char::is_numeric) {
                    self.next();
                }
            }
            Some('@' | '*' | '#' | '?' | '-' | '$' | '!') => {
                self.next();
            }
            _ => {
                while self.peek().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                    self.next();
                }
            }
        }
        start..self.at
    }

    fn value(&mut self, at: Span, handles_missing: bool) -> Option<String> {
        let name = &self.text[at.clone()];
        if !name.starts_with(|c: char| c.is_alphabetic() || c == '_') {
            self.exact = false;
            return None;
        }
        let value = (self.lookup)(name);
        self.exact &= value.is_some() || handles_missing;
        self.uses.push(Use { name: name.to_owned(), at, handles_missing });
        value
    }

    fn dollar(&mut self) -> Result<String, Error> {
        if self.depth == MAX_DEPTH {
            return self.error(self.at, "Too many `${…}` inside each other");
        }
        self.depth += 1;
        let value = self.variable();
        self.depth -= 1;
        value
    }

    fn variable(&mut self) -> Result<String, Error> {
        let start = self.at;
        self.next();
        if self.peek() != Some('{') {
            let name = self.name();
            if name.is_empty() {
                return Ok("$".into());
            }
            return Ok(self.value(name, false).unwrap_or_default());
        }
        self.next();
        match self.peek() {
            None => return self.error(start, "Closing `}` is missing"),
            Some('{' | '}' | ':') => {
                self.next();
                return self.error(start, "A variable name is expected after `${`");
            }
            _ => {}
        }
        let name = self.name();
        let modifier = self.at;
        let closed = |e: Error, at: usize, len: usize| match e.message.as_str() {
            "`}` is missing" => Error { at: start..len, message: "Closing `}` is missing".into() },
            "`/` is missing" => Error { at: at..len, message: "`/` and a replacement are missing in `${…}`".into() },
            _ => e,
        };
        let end = self.text.len();
        match self.next() {
            None => self.error(start, "Closing `}` is missing"),
            Some('}') => Ok(self.value(name, false).unwrap_or_default()),
            Some(c @ (':' | '+' | '-' | '?' | '#' | '%')) => {
                let op = if c == ':' { self.next() } else { Some(c) };
                let known = match op {
                    Some('+' | '-' | '?') => true,
                    Some('#' | '%') => c != ':',
                    _ => false,
                };
                if !known {
                    return self
                        .error(modifier, format!("`{}` is not supported in `${{…}}`", &self.text[modifier..self.at]));
                }
                let op = op.unwrap_or(c);
                let value = self.value(name, matches!(op, '-' | '+' | '?'));
                let word = self.until(Some('}')).map_err(|e| closed(e, modifier, end))?;
                let set = value.as_ref().is_some_and(|v| c != ':' || !v.is_empty());
                Ok(match op {
                    '-' if !set => word,
                    '-' => value.unwrap_or_default(),
                    '+' if set => word,
                    '+' => String::new(),
                    '?' => {
                        self.exact &= set;
                        value.unwrap_or_default()
                    }
                    _ => {
                        self.exact = false;
                        value.unwrap_or_default()
                    }
                })
            }
            Some('/') => {
                let value = self.value(name, false);
                self.exact = false;
                if self.peek() == Some('/') {
                    self.next();
                }
                self.until(Some('/')).map_err(|e| closed(e, modifier, end))?;
                self.until(Some('}')).map_err(|e| closed(e, modifier, end))?;
                Ok(value.unwrap_or_default())
            }
            Some(c) => self.error(modifier, format!("`{c}` is not supported in `${{…}}`")),
        }
    }
}

/// The words of a shell line, quotes kept, with `<< EOF` as one word. Empty for a line BuildKit cannot read, which then
/// opens no heredoc.
pub fn shell_words(text: &str) -> Vec<Span> {
    let mut lexer = Lexer { text, at: 0, escape: '\\', lookup: &|_| None, uses: Vec::new(), exact: true, depth: 0 };
    let mut words = Vec::new();
    let mut start = None;
    while let Some(c) = lexer.peek() {
        let at = lexer.at;
        if c.is_whitespace() {
            words.extend(start.take().map(|start| start..at));
            lexer.next();
            continue;
        }
        start.get_or_insert(at);
        let ok = match c {
            '$' => lexer.dollar().is_ok(),
            '\'' | '"' => lexer.quoted(c).is_ok(),
            _ => {
                lexer.next();
                if c == '\\' {
                    lexer.next();
                } else if c == '<' && lexer.peek() == Some('<') {
                    lexer.next();
                    while lexer.peek().is_some_and(char::is_whitespace) {
                        lexer.next();
                    }
                }
                true
            }
        };
        if !ok {
            return Vec::new();
        }
    }
    words.extend(start.map(|start| start..text.len()));
    words
}

/// The variables a shell script reads, for text the shell expands and not Docker.
pub fn script_uses(text: &str) -> Vec<Use> {
    let bytes = text.as_bytes();
    let mut uses = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'$' if bytes.get(i + 1) == Some(&b'$') => i += 2,
            b'$' => {
                let start = i + 1 + usize::from(bytes.get(i + 1) == Some(&b'{'));
                let is_name = |c: &u8| c.is_ascii_alphanumeric() || *c == b'_';
                let len = bytes.get(start..).unwrap_or_default().iter().take_while(|c| is_name(c)).count();
                if len > 0 && !bytes[start].is_ascii_digit() {
                    let end = start + len;
                    let handles_missing = start == i + 2 && matches!(bytes.get(end), Some(b':' | b'-' | b'+' | b'?'));
                    uses.push(Use { name: text[start..end].to_owned(), at: start..end, handles_missing });
                }
                i = start + len;
            }
            _ => i += 1,
        }
    }
    uses
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(name: &str) -> Option<String> {
        match name {
            "A" => Some("1".into()),
            "EMPTY" => Some(String::new()),
            _ => None,
        }
    }

    fn text(s: &str) -> String {
        expand(s, '\\', &env).unwrap().text
    }

    #[test]
    fn values_and_modifiers() {
        assert_eq!(text("x$A-${A}"), "x1-1");
        assert_eq!(text("${NO:-d}${EMPTY:-e}${EMPTY-f}"), "de");
        assert_eq!(text("${A:+yes}${NO:+no}"), "yes");
        assert_eq!(text("\\$A '$A' \"$A\""), "$A $A 1");
        assert_eq!(text("${NO:-${A}}"), "1");
        assert!(!expand("$NO", '\\', &env).unwrap().exact);
        assert!(expand("${A#x}${A%%y}${A/a/b}", '\\', &env).is_ok());
    }

    #[test]
    fn errors() {
        let error = |s: &str| expand(s, '\\', &env).unwrap_err().message;
        assert_eq!(error("${A"), "Closing `}` is missing");
        assert_eq!(error("${A:-x"), "Closing `}` is missing");
        assert_eq!(error("${}"), "A variable name is expected after `${`");
        assert_eq!(error("${A!x}"), "`!` is not supported in `${…}`");
        assert_eq!(error("${A:=x}"), "`:=` is not supported in `${…}`");
        assert_eq!(error("\"abc"), "Closing `\"` is missing");
        assert_eq!(error("'abc"), "Closing `'` is missing");
        assert_eq!(error("${A/b}"), "`/` and a replacement are missing in `${…}`");
    }

    #[test]
    fn names_have_their_places() {
        let uses = expand("a $B ${C:-$D}", '\\', &env).unwrap().uses;
        assert_eq!(
            uses.iter().map(|u| (u.name.as_str(), u.at.start)).collect::<Vec<_>>(),
            [("B", 3), ("C", 7), ("D", 11)]
        );
        assert!(uses[1].handles_missing);
    }

    #[test]
    fn script_variables() {
        let names: Vec<_> = script_uses("echo $A \\$B $$ ${C:-x} $1 $(d) \"$E\"").into_iter().map(|u| u.name).collect();
        assert_eq!(names, ["A", "C", "E"]);
    }
}
