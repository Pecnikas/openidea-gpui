//! nginx configuration text to a tree of directives, by the rules of `ngx_conf_read_token`. It never fails: problems
//! are kept, and reading goes on at the next directive.

use super::super::{MAX_DEPTH, Problem, Span};

#[derive(Clone, Debug, Default)]
pub struct Nginx {
    pub directives: Vec<Directive>,
    pub problems: Vec<Problem>,
    pub comments: Vec<Span>,
}

/// `name arg arg;` or `name arg { … }`.
#[derive(Clone, Debug)]
pub struct Directive {
    pub name: Word,
    pub args: Vec<Word>,
    /// Its `;` or block included.
    pub span: Span,
    pub block: Option<Block>,
}

#[derive(Clone, Debug)]
pub struct Block {
    /// From `{` to `}`.
    pub span: Span,
    pub children: Vec<Directive>,
    /// Another language stands between the braces (`content_by_lua_block`).
    pub raw: bool,
}

#[derive(Clone, Debug)]
pub struct Word {
    /// As written, quotes included.
    pub span: Span,
    /// Without its quotes and the backslashes of escapes.
    pub value: String,
    pub quoted: bool,
}

impl Directive {
    pub fn is(&self, name: &str) -> bool {
        self.name.value == name
    }

    pub fn arg(&self, i: usize) -> &str {
        self.args.get(i).map_or("", |a| a.value.as_str())
    }
}

/// `known(directive, word)`: a line may start with `word` as a directive next to `directive`, so when `directive` has
/// no `;` before it, that is what is missing.
pub(crate) fn parse(text: &str, known: &dyn Fn(&str, &str) -> bool) -> Nginx {
    let mut parser = Parser { text, at: 0, out: Nginx::default(), known, misplaced: None };
    let directives = parser.directives(None, 0);
    let mut out = parser.out;
    out.directives = directives;
    out.problems.sort_by_key(|p| (p.span.start, p.span.end));
    out
}

struct Parser<'a> {
    text: &'a str,
    at: usize,
    out: Nginx,
    known: &'a dyn Fn(&str, &str) -> bool,
    /// The innermost `{` after which a directive stood no deeper than the line of the `{`.
    misplaced: Option<Span>,
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

impl Parser<'_> {
    fn byte(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn error(&mut self, span: Span, code: &'static str, message: impl Into<String>) {
        self.out.problems.push(Problem::error(span, code, message));
    }

    /// Skips whitespace and comments.
    fn skip(&mut self) {
        loop {
            match self.byte() {
                Some(b) if is_space(b) => self.at += 1,
                // A byte order mark.
                Some(0xef) if self.at == 0 && self.text.starts_with('\u{feff}') => self.at = 3,
                Some(b'#') => {
                    let start = self.at;
                    self.at += self.text[start..].find('\n').unwrap_or(self.text.len() - start);
                    self.out.comments.push(Span::new(start, self.at));
                }
                _ => return,
            }
        }
    }

    /// The indentation of the line of `offset`, and whether nothing else stands before `offset`.
    fn indent(&self, offset: usize) -> (usize, bool) {
        let start = self.text[..offset].rfind('\n').map_or(0, |i| i + 1);
        let line = &self.text.as_bytes()[start..];
        let width = line.iter().take_while(|b| matches!(b, b' ' | b'\t')).count();
        (width, start + width == offset)
    }

    /// The directives up to the closing brace of `open`, which is left, or the end of the text.
    fn directives(&mut self, open: Option<Span>, depth: usize) -> Vec<Directive> {
        let mut out = Vec::new();
        loop {
            self.skip();
            let start = self.at;
            let here = Span::new(start, start + 1);
            match self.byte() {
                None => return out,
                Some(b'}') if open.is_some() => return out,
                Some(b'}') => {
                    self.at += 1;
                    self.error(here, "nginx-unbalanced", "`}` closes nothing: there is no open `{`");
                }
                Some(b';') => {
                    self.at += 1;
                    self.error(here, "nginx-semicolon", "`;` without a directive before it");
                }
                Some(b'{') => {
                    self.error(here, "nginx-block", "`{` without a directive before it");
                    self.block(depth, false);
                }
                Some(_) => {
                    if let Some(open) = open
                        && self.misplaced.is_none()
                        && self.text[open.end..start].contains('\n')
                    {
                        let (width, first) = self.indent(start);
                        if first && width <= self.indent(open.start).0 {
                            self.misplaced = Some(open);
                        }
                    }
                    out.push(self.directive(depth));
                }
            }
        }
    }

    fn directive(&mut self, depth: usize) -> Directive {
        let name = self.word();
        let mut directive = Directive { span: name.span, name, args: Vec::new(), block: None };
        let raw = directive.name.value.ends_with("_by_lua_block");
        loop {
            let before = self.at;
            let last = directive.args.last().unwrap_or(&directive.name).span;
            self.skip();
            let written = &self.text[directive.name.span.start..last.end];
            let written = written.lines().next().unwrap_or_default().to_owned();
            let missing = format!("`;` is missing after `{}`", shortened(&written));
            match self.byte() {
                Some(b';') => {
                    self.at += 1;
                    directive.span.end = self.at;
                    return directive;
                }
                Some(b'{') => {
                    let block = self.block(depth, raw);
                    directive.span.end = block.span.end;
                    directive.block = Some(block);
                    return directive;
                }
                None | Some(b'}') => {
                    self.error(last, "nginx-semicolon", missing);
                    return directive;
                }
                Some(_) => {
                    let start = self.at;
                    let new_line = self.text[last.end..start].contains('\n');
                    let word = self.word();
                    if new_line && !word.quoted && (self.known)(&directive.name.value, &word.value) {
                        // It is read again as a directive, and the comments between them.
                        self.at = before;
                        let comments = &mut self.out.comments;
                        comments.truncate(comments.partition_point(|c| c.start < before));
                        self.error(last, "nginx-semicolon", missing);
                        return directive;
                    }
                    directive.span.end = word.span.end;
                    directive.args.push(word);
                }
            }
        }
    }

    /// `{ … }`, standing at the brace.
    fn block(&mut self, depth: usize, raw: bool) -> Block {
        let open = Span::new(self.at, self.at + 1);
        self.at += 1;
        if raw || depth >= MAX_DEPTH {
            if !raw {
                self.error(open, "nginx-depth", "Nested too deeply to be checked");
            }
            let closed = self.skip_raw();
            if !closed {
                self.error(open, "nginx-unclosed", "`{` is never closed: a `}` is missing");
            }
            return Block { span: Span::new(open.start, self.at), children: Vec::new(), raw: true };
        }
        let children = self.directives(Some(open), depth + 1);
        if self.byte() == Some(b'}') {
            let (width, first) = self.indent(self.at);
            if first && width < self.indent(open.start).0 {
                // It closes something further out.
                self.misplaced.get_or_insert(open);
            }
            self.at += 1;
        } else if !self.out.problems.iter().any(|p| p.code == "nginx-unclosed") {
            let at = self.misplaced.unwrap_or(open);
            self.error(at, "nginx-unclosed", "`{` is never closed: a `}` is missing");
        }
        Block { span: Span::new(open.start, self.at), children, raw: false }
    }

    /// Skips to the closing brace of a block in Lua: braces in its strings and comments do not count.
    fn skip_raw(&mut self) -> bool {
        let bytes = self.text.as_bytes();
        let mut depth = 1;
        while let Some(b) = self.byte() {
            self.at += 1;
            match b {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                b'"' | b'\'' => {
                    while let Some(c) = self.byte().filter(|c| *c != b && *c != b'\n') {
                        self.at += if c == b'\\' { 2 } else { 1 };
                    }
                    self.at = (self.at + 1).min(bytes.len());
                }
                b'-' if self.byte() == Some(b'-') => {
                    self.at += bytes[self.at..].iter().take_while(|b| **b != b'\n').count();
                }
                _ => {}
            }
            if depth == 0 {
                return true;
            }
        }
        while !self.text.is_char_boundary(self.at) {
            self.at -= 1;
        }
        false
    }

    /// The word at the current byte, which starts one.
    fn word(&mut self) -> Word {
        let bytes = self.text.as_bytes();
        let start = self.at;
        let quote = Some(bytes[start]).filter(|b| matches!(b, b'"' | b'\''));
        if quote.is_some() {
            self.at += 1;
        }
        let mut closed = false;
        while let Some(b) = self.byte() {
            match b {
                b'\\' => {
                    self.at += 2;
                    continue;
                }
                _ if Some(b) == quote => {
                    self.at += 1;
                    closed = true;
                    break;
                }
                _ if quote.is_some() => {}
                b'$' if bytes.get(self.at + 1) == Some(&b'{') => {
                    self.at += 2;
                    continue;
                }
                b';' | b'{' => break,
                _ if is_space(b) => break,
                _ => {}
            }
            self.at += 1;
        }
        self.at = self.at.min(self.text.len());
        while !self.text.is_char_boundary(self.at) {
            self.at += 1;
        }
        let span = Span::new(start, self.at);
        if quote.is_some() && !closed {
            // The rest of the text went into the string; go on after its first line.
            let line = self.text[start..].find('\n').map_or(self.text.len(), |i| start + i);
            self.at = line;
            let span = Span::new(start, start + self.text[start..line].trim_end().len());
            self.error(span, "nginx-open-string", "The string has no closing quote");
            return Word { span, value: unescaped(&self.text[start + 1..span.end]), quoted: true };
        }
        if let Some(b) = self.byte().filter(|_| quote.is_some())
            && !is_space(b)
            && !matches!(b, b';' | b'{' | b')')
        {
            let c = self.text[self.at..].chars().next().unwrap_or_default();
            let after = Span::new(self.at, self.at + c.len_utf8());
            self.error(after, "nginx-quote", format!("A space is missing between the closing quote and `{c}`"));
        }
        let inner = if quote.is_some() { Span::new(start + 1, span.end - 1) } else { span };
        Word { span, value: unescaped(inner.of(self.text)), quoted: quote.is_some() }
    }
}

fn shortened(line: &str) -> String {
    match line.char_indices().nth(40) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

fn unescaped(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        // Other backslashes stay: regular expressions need them.
        match (c, chars.peek()) {
            ('\\', Some('"' | '\'' | '\\')) => out.extend(chars.next()),
            ('\\', Some('t')) => {
                chars.next();
                out.push('\t');
            }
            ('\\', Some('r')) => {
                chars.next();
                out.push('\r');
            }
            ('\\', Some('n')) => {
                chars.next();
                out.push('\n');
            }
            _ => out.push(c),
        }
    }
    out
}
