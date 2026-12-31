//! HOCON text to a tree. It never fails: what cannot be read is reported and left out, and reading goes on at the
//! next field. The rules follow the specification and its reference implementation.

use super::super::{MAX_DEPTH, Problem, Span};
use super::lex::{Tok, Token, tokens, unescaped};

/// A parsed file.
#[derive(Clone, Debug, Default)]
pub struct Hocon {
    pub root: Root,
    pub problems: Vec<Problem>,
}

#[derive(Clone, Debug)]
pub enum Root {
    /// The braces of the root object may be left out.
    Object(Object),
    Array(Array),
}

impl Default for Root {
    fn default() -> Self {
        Self::Object(Object::default())
    }
}

#[derive(Clone, Debug, Default)]
pub struct Object {
    pub span: Span,
    pub members: Vec<Member>,
}

#[derive(Clone, Debug, Default)]
pub struct Array {
    pub span: Span,
    pub items: Vec<Value>,
}

#[derive(Clone, Debug)]
pub enum Member {
    Field(Field),
    Include(Include),
}

/// `key.path = value`.
#[derive(Clone, Debug)]
pub struct Field {
    pub key: Vec<Segment>,
    pub key_span: Span,
    /// `+=`: the value is added to the list the key already holds.
    pub append: bool,
    /// `None` when it is missing, which is reported.
    pub value: Option<Value>,
    pub span: Span,
}

/// One element of a path: `a` and `b.c` in `a."b.c"`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub name: String,
    /// As written, quotes included.
    pub span: Span,
}

/// The values joined into the value of a field or list element: usually one.
#[derive(Clone, Debug)]
pub struct Value {
    pub span: Span,
    pub parts: Vec<Part>,
}

#[derive(Clone, Debug)]
pub enum Part {
    Object(Object),
    Array(Array),
    Text(Text),
    Substitution(Substitution),
}

impl Part {
    pub fn span(&self) -> Span {
        match self {
            Self::Object(o) => o.span,
            Self::Array(a) => a.span,
            Self::Text(t) => t.span,
            Self::Substitution(s) => s.span,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    String,
    Number,
    Bool,
    Null,
}

#[derive(Clone, Debug)]
pub struct Text {
    pub span: Span,
    pub kind: TextKind,
    /// Without its quotes, escapes resolved.
    pub value: String,
}

/// `${path}`, `${?path}` or `${?LIST[]}`.
#[derive(Clone, Debug)]
pub struct Substitution {
    pub span: Span,
    pub path: Vec<Segment>,
    pub path_span: Span,
    pub optional: bool,
    /// The `[]` suffix: a list from `NAME_0`, `NAME_1`… of the environment.
    pub list: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IncludeKind {
    /// A quoted string alone: a URL, a file next to this one, or a classpath resource.
    Any,
    File,
    Classpath,
    Url,
}

#[derive(Clone, Debug)]
pub struct Include {
    pub span: Span,
    pub kind: IncludeKind,
    pub required: bool,
    pub target: String,
    /// The name between the quotes.
    pub target_span: Span,
}

pub fn parse(text: &str) -> Hocon {
    let (tokens, problems) = tokens(text);
    let mut parser = Parser { text, tokens, at: 0, problems, depth: 0, misplaced: None };
    let root = parser.root();
    let mut problems = parser.problems;
    problems.sort_by_key(|p| (p.span.start, p.span.end));
    // One reason a place: what the tokenizer said comes first.
    problems.dedup_by(|b, a| b.span.start < a.span.end || b.span == a.span);
    Hocon { root, problems }
}

struct Parser<'a> {
    text: &'a str,
    tokens: Vec<Token>,
    at: usize,
    problems: Vec<Problem>,
    depth: usize,
    /// The innermost `{` or `[` whose content went on at or left of the indentation of its own line: most likely the
    /// one that was not closed.
    misplaced: Option<Span>,
}

/// How reading a list of fields or elements goes on after one.
enum Next {
    Element,
    End,
}

impl<'a> Parser<'a> {
    fn tok(&self) -> Option<Tok> {
        self.tokens.get(self.at).map(|t| t.tok)
    }

    fn span(&self) -> Span {
        let end = Span::new(self.text.len(), self.text.len());
        self.tokens.get(self.at).map_or(end, |t| t.span)
    }

    fn error(&mut self, span: Span, code: &'static str, message: impl Into<String>) {
        self.problems.push(Problem::error(span, code, message));
    }

    fn skip_space(&mut self) {
        while self.tok() == Some(Tok::Space) {
            self.at += 1;
        }
    }

    /// Skips whitespace, line breaks and comments; returns whether a line ended.
    fn skip_blank(&mut self) -> bool {
        let mut newline = false;
        while let Some(tok @ (Tok::Space | Tok::Newline | Tok::Comment)) = self.tok() {
            newline |= tok == Tok::Newline;
            self.at += 1;
        }
        newline
    }

    /// The width of the whitespace the line of `offset` starts with, and whether nothing else precedes `offset`.
    fn indent(&self, offset: usize) -> (usize, bool) {
        let start = self.text[..offset].rfind('\n').map_or(0, |i| i + 1);
        let line = &self.text[start..];
        let width = line.find(|c: char| c != ' ' && c != '\t').unwrap_or(line.len());
        (width, start + width == offset)
    }

    fn root(&mut self) -> Root {
        self.skip_blank();
        let root = match self.tok() {
            Some(Tok::OpenSquare) => Root::Array(self.array()),
            Some(Tok::OpenCurly) => Root::Object(self.object()),
            _ => {
                let start = self.span().start;
                let members = self.members(None);
                return Root::Object(Object { span: Span::new(start, self.text.len()), members });
            }
        };
        self.skip_blank();
        if self.tok().is_some() {
            let span = self.span();
            let message = "Nothing may follow the closing bracket of the whole file";
            self.error(span, "hocon-trailing", message);
        }
        root
    }

    /// `{ … }`, standing at the opening brace.
    fn object(&mut self) -> Object {
        let open = self.span();
        self.at += 1;
        if self.too_deep(open) {
            return Object { span: open.to(self.last()), members: Vec::new() };
        }
        self.depth += 1;
        let members = self.members(Some(open));
        self.depth -= 1;
        let close = self.close(open, Tok::CloseCurly, "`{` is never closed: a `}` is missing");
        Object { span: open.to(close), members }
    }

    /// `[ … ]`, standing at the opening bracket.
    fn array(&mut self) -> Array {
        let open = self.span();
        self.at += 1;
        if self.too_deep(open) {
            return Array { span: open.to(self.last()), items: Vec::new() };
        }
        self.depth += 1;
        let items = self.items(open);
        self.depth -= 1;
        let close = self.close(open, Tok::CloseSquare, "`[` is never closed: a `]` is missing");
        Array { span: open.to(close), items }
    }

    fn too_deep(&mut self, open: Span) -> bool {
        if self.depth < MAX_DEPTH {
            return false;
        }
        self.error(open, "hocon-depth", "Nested too deeply to be checked");
        let mut depth = 1;
        while let Some(tok) = self.tok() {
            self.at += 1;
            match tok {
                Tok::OpenCurly | Tok::OpenSquare => depth += 1,
                Tok::CloseCurly | Tok::CloseSquare => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
        true
    }

    /// The token read last.
    fn last(&self) -> Span {
        self.at.checked_sub(1).and_then(|i| self.tokens.get(i)).map_or(Span::default(), |t| t.span)
    }

    fn close(&mut self, open: Span, close: Tok, message: &str) -> Span {
        if self.tok() == Some(close) {
            let (width, first) = self.indent(self.span().start);
            if first && width < self.indent(open.start).0 {
                // It closes something further out.
                self.misplaced.get_or_insert(open);
            }
            self.at += 1;
            return self.last();
        }
        let at_end = self.tok().is_none();
        let reported = self.problems.iter().any(|p| p.code == "hocon-unclosed");
        if !reported {
            let suspect = self.misplaced.filter(|_| at_end);
            let message = match suspect {
                Some(s) if s.of(self.text) == "[" => "`[` is never closed: a `]` is missing",
                Some(_) => "`{` is never closed: a `}` is missing",
                None => message,
            };
            self.error(suspect.unwrap_or(open), "hocon-unclosed", message);
        }
        let end = self.span().start;
        Span::new(end, end)
    }

    /// Notes a bracket that the line at the current token seems to be outside of already.
    fn check_indent(&mut self, open: Option<Span>) {
        let Some(open) = open else { return };
        if self.misplaced.is_some() {
            return;
        }
        let (width, first) = self.indent(self.span().start);
        if first && width <= self.indent(open.start).0 && self.text[open.end..self.span().start].contains('\n') {
            self.misplaced = Some(open);
        }
    }

    /// The fields up to the closing brace, which is left; of the whole text without `open`.
    fn members(&mut self, open: Option<Span>) -> Vec<Member> {
        let mut out = Vec::new();
        let mut comma = Some("The object starts with a comma");
        loop {
            self.skip_blank();
            let span = self.span();
            match self.tok() {
                None => return out,
                Some(Tok::CloseCurly) if open.is_some() => return out,
                Some(Tok::CloseCurly) => {
                    self.error(span, "hocon-unbalanced", "`}` closes nothing: there is no open `{`");
                    self.at += 1;
                    continue;
                }
                Some(Tok::CloseSquare) => {
                    self.error(span, "hocon-unbalanced", "`]` closes nothing here");
                    self.at += 1;
                    continue;
                }
                Some(Tok::Comma) => {
                    self.error(span, "hocon-comma", comma.unwrap_or("Two commas in a row"));
                    self.at += 1;
                    continue;
                }
                Some(Tok::Unquoted) if span.of(self.text) == "include" => out.push(Member::Include(self.include())),
                Some(tok) if tok.is_simple() => {
                    self.check_indent(open);
                    match self.field() {
                        Some(field) => out.push(Member::Field(field)),
                        None => self.recover(),
                    }
                }
                Some(tok) => {
                    let message = match tok {
                        Tok::Substitution => "A substitution cannot be a key".to_owned(),
                        Tok::Colon | Tok::Equals | Tok::PlusEquals => {
                            format!("A key is missing before `{}`", span.of(self.text))
                        }
                        _ => format!("A key is expected here, not `{}`", span.of(self.text)),
                    };
                    self.error(span, "hocon-key", message);
                    self.recover();
                }
            }
            comma = None;
            if let Next::End = self.separator(Tok::CloseCurly, open.is_some()) {
                return out;
            }
        }
    }

    /// What separates two fields or elements: a comma, line breaks, or both.
    fn separator(&mut self, close: Tok, closes: bool) -> Next {
        let newline = self.skip_blank();
        match self.tok() {
            None => Next::End,
            Some(Tok::Comma) => {
                self.at += 1;
                Next::Element
            }
            Some(tok) if tok == close && closes => Next::End,
            Some(_) if newline => Next::Element,
            Some(tok) => {
                if !matches!(tok, Tok::CloseCurly | Tok::CloseSquare) {
                    let span = self.span();
                    let message = format!("A comma or a new line is missing before `{}`", first_line(span, self.text));
                    self.error(span, "hocon-separator", message);
                    if !tok.is_simple() {
                        self.recover();
                        return self.separator(close, closes);
                    }
                }
                Next::Element
            }
        }
    }

    /// Skips the rest of a broken field: up to a comma or line break outside brackets, or the end of the object.
    fn recover(&mut self) {
        let mut depth = 0usize;
        while let Some(tok) = self.tok() {
            match tok {
                Tok::OpenCurly | Tok::OpenSquare => depth += 1,
                Tok::CloseCurly | Tok::CloseSquare if depth == 0 => return,
                Tok::CloseCurly | Tok::CloseSquare => depth -= 1,
                Tok::Comma | Tok::Newline if depth == 0 => return,
                _ => {}
            }
            self.at += 1;
        }
    }

    fn field(&mut self) -> Option<Field> {
        let start = self.at;
        self.skip_key();
        let key_span = self.trimmed(start, self.at);
        if self.tok() == Some(Tok::Substitution) {
            self.error(self.span(), "hocon-key", "A key cannot hold a substitution");
            return None;
        }
        let key = self.path(start, self.at, "key")?;
        let written = first_line(key_span, self.text);
        let mut field = Field { key, key_span, append: false, value: None, span: key_span };
        let after_key = self.at;
        let newline = self.skip_blank();
        match self.tok() {
            Some(Tok::OpenCurly) => {
                field.value = self.value();
            }
            Some(tok @ (Tok::Colon | Tok::Equals | Tok::PlusEquals)) => {
                field.append = tok == Tok::PlusEquals;
                let separator = self.span();
                field.span.end = separator.end;
                self.at += 1;
                let after = self.at;
                let newline = self.skip_blank();
                let missing = match self.tok() {
                    None | Some(Tok::Comma | Tok::CloseCurly | Tok::CloseSquare) => true,
                    // `a =`, then `b = 1` on the next line: `b` is a field, not the value of `a`.
                    Some(tok) if newline && tok.is_simple() => self.starts_field(),
                    _ => false,
                };
                if missing {
                    self.at = after;
                    self.error(key_span.to(separator), "hocon-value", format!("`{written}` has no value"));
                    return Some(field);
                }
                match self.tok() {
                    Some(tok @ (Tok::Colon | Tok::Equals | Tok::PlusEquals)) => {
                        let span = self.span();
                        let sign = span.of(self.text);
                        let message = match tok {
                            _ if sign == "=" => "`=` after a separator; HOCON sets a value with one `=`".to_owned(),
                            _ => format!("A value is expected here, not `{sign}`"),
                        };
                        self.error(span, "hocon-value", message);
                        self.at += 1;
                        self.skip_space();
                    }
                    _ => {}
                }
                field.value = self.value();
            }
            found => {
                let next = self.span();
                self.at = after_key;
                match found {
                    Some(tok) if !newline && !matches!(tok, Tok::Comma | Tok::CloseCurly | Tok::CloseSquare) => {
                        let message = format!("`{written}` cannot be followed by `{}`", first_line(next, self.text));
                        self.error(next, "hocon-key", message);
                        self.recover();
                    }
                    _ => self.error(key_span, "hocon-value", format!("`{written}` has no value")),
                }
                return Some(field);
            }
        }
        self.check_second_separator(&mut field);
        if let Some(value) = &field.value {
            field.span.end = value.span.end;
            self.check_parts(&value.parts);
        }
        Some(field)
    }

    /// `a = 1 b = 2` and `url = http://host`: what stands before a second separator is a field of its own when it
    /// can be, which is read next, else the value needs quotes.
    fn check_second_separator(&mut self, field: &mut Field) {
        let after = self.at;
        self.skip_space();
        let sign = self.span();
        let found = matches!(self.tok(), Some(Tok::Colon | Tok::Equals | Tok::PlusEquals));
        self.at = after;
        let Some(value) = field.value.as_mut().filter(|_| found) else { return };
        let glued = self.text[sign.end..].starts_with(|c: char| !c.is_whitespace());
        let key = match value.parts.as_slice() {
            [.., before, Part::Text(key)]
                if before.span().end < key.span.start && (!glued || sign.of(self.text) != ":") =>
            {
                key.span
            }
            _ => {
                let message = format!("`{}` must be inside quotes in a value", sign.of(self.text));
                self.error(sign, "hocon-reserved", message);
                self.recover();
                return;
            }
        };
        let message = format!("A comma or a new line is missing before `{}`", first_line(key, self.text));
        self.error(key, "hocon-separator", message);
        value.parts.pop();
        value.span.end = value.parts.last().map_or(value.span.start, |p| p.span().end);
        self.at = self.tokens.partition_point(|t| t.span.start < key.start);
    }

    /// The tokens of a key: they do not cross a line.
    fn skip_key(&mut self) {
        while self.tok().is_some_and(|t| t.is_simple() || t == Tok::Space) {
            self.at += 1;
        }
    }

    /// Whether the line at the current token is a field of its own.
    fn starts_field(&mut self) -> bool {
        let at = self.at;
        self.skip_key();
        let found = matches!(self.tok(), Some(Tok::Colon | Tok::Equals | Tok::PlusEquals | Tok::OpenCurly));
        self.at = at;
        found
    }

    /// The range of the tokens `from..to` without the whitespace around.
    fn trimmed(&self, from: usize, to: usize) -> Span {
        let solid = |t: &&Token| t.tok != Tok::Space;
        let tokens = &self.tokens[from..to];
        let start = tokens.iter().find(solid).map_or(self.text.len(), |t| t.span.start);
        Span::new(start, tokens.iter().rev().find(solid).map_or(start, |t| t.span.end))
    }

    fn path(&mut self, from: usize, to: usize, what: &str) -> Option<Vec<Segment>> {
        let span = self.trimmed(from, to);
        let tokens: Vec<Token> = self.tokens[from..to]
            .iter()
            .filter(|t| t.span.start >= span.start && t.span.end <= span.end)
            .copied()
            .collect();
        match segments(self.text, &tokens) {
            Ok(path) => Some(path),
            Err(at) => {
                self.error(at, "hocon-path", empty_segment(what));
                None
            }
        }
    }

    /// The value at the current token; `None` when there is none, which is reported.
    fn value(&mut self) -> Option<Value> {
        let mut parts: Vec<Part> = Vec::new();
        loop {
            let span = self.span();
            let before = self.at;
            self.skip_space();
            let part = match self.tok() {
                Some(Tok::OpenCurly) => Part::Object(self.object()),
                Some(Tok::OpenSquare) => Part::Array(self.array()),
                Some(Tok::Substitution) => Part::Substitution(self.substitution()),
                Some(tok) if tok.is_simple() => {
                    let span = self.span();
                    self.at += 1;
                    let kind = match tok {
                        Tok::Number => TextKind::Number,
                        Tok::Bool => TextKind::Bool,
                        Tok::Null => TextKind::Null,
                        _ => TextKind::String,
                    };
                    let raw = span.of(self.text);
                    let value = if raw.starts_with('"') { unescaped(raw) } else { raw.to_owned() };
                    Part::Text(Text { span, kind, value })
                }
                _ => {
                    self.at = before;
                    if parts.is_empty() {
                        let sign = first_line(span, self.text);
                        self.error(span, "hocon-value", format!("A value is expected here, not `{sign}`"));
                        self.recover();
                    }
                    break;
                }
            };
            parts.push(part);
        }
        let span = parts.first()?.span().to(parts.last()?.span());
        Some(Value { span, parts })
    }

    /// Strings, lists and objects join with their like only. What a substitution holds is not known here.
    fn check_parts(&mut self, parts: &[Part]) {
        let name = |part: &Part| match part {
            Part::Object(_) => Some("an object"),
            Part::Array(_) => Some("a list"),
            Part::Text(_) => Some("a string"),
            Part::Substitution(_) => None,
        };
        let mut known = parts.iter().filter_map(|p| Some((name(p)?, p.span())));
        let Some((first, _)) = known.next() else { return };
        if let Some((other, span)) = known.find(|(n, _)| *n != first) {
            // `a = b {`: only the bracket, not all that is inside.
            let span = if other == "a string" { span } else { Span::new(span.start, span.start + 1) };
            let message = format!("{} cannot be joined with {first}", capitalized(other));
            self.error(span, "hocon-join", message);
        }
    }

    fn substitution(&mut self) -> Substitution {
        let span = self.span();
        self.at += 1;
        let (out, problem) = substitution(self.text, span);
        self.problems.extend(problem);
        out
    }

    /// The elements up to the closing bracket, which is left.
    fn items(&mut self, open: Span) -> Vec<Value> {
        let mut out = Vec::new();
        let mut comma = Some("The list starts with a comma");
        loop {
            self.skip_blank();
            let span = self.span();
            match self.tok() {
                None | Some(Tok::CloseSquare) => return out,
                Some(Tok::Comma) => {
                    self.error(span, "hocon-comma", comma.unwrap_or("Two commas in a row"));
                    self.at += 1;
                    continue;
                }
                // The list was not closed; the brace is for the object around it.
                Some(Tok::CloseCurly) => return out,
                _ => {}
            }
            self.check_indent(Some(open));
            let value = self.value();
            value.iter().for_each(|v| self.check_parts(&v.parts));
            out.extend(value);
            comma = None;
            self.skip_space();
            if let Some(Tok::Equals | Tok::Colon | Tok::PlusEquals) = self.tok() {
                let span = self.span();
                let message = "A list holds values, not keys; put the fields inside `{ }`";
                self.error(span, "hocon-list-key", message);
                self.recover();
            }
            if self.tok() == Some(Tok::CloseCurly) {
                return out;
            }
            if let Next::End = self.separator(Tok::CloseSquare, true) {
                return out;
            }
        }
    }

    /// `include "file"`, `include required(classpath("file"))`…, standing at `include`.
    fn include(&mut self) -> Include {
        let start = self.span();
        self.at += 1;
        let mut include = Include {
            span: start,
            kind: IncludeKind::Any,
            required: false,
            target: String::new(),
            target_span: Span::new(start.end, start.end),
        };
        // The parentheses are a part of the unquoted text around the name.
        let mut open = 0;
        self.skip_blank();
        let mut call = String::new();
        let name = loop {
            match self.tok() {
                Some(Tok::Quoted | Tok::Triple) => break Some(self.span()),
                Some(Tok::Unquoted) => call.push_str(self.span().of(self.text)),
                Some(Tok::Space | Tok::Newline | Tok::Comment) if call.is_empty() || call.ends_with('(') => {}
                _ => break None,
            }
            self.at += 1;
        };
        let mut wrappers = call.as_str();
        let mut known = true;
        while let Some((word, rest)) = wrappers.split_once('(') {
            open += 1;
            match word {
                "required" if open == 1 => include.required = true,
                "file" => include.kind = IncludeKind::File,
                "classpath" => include.kind = IncludeKind::Classpath,
                "url" => include.kind = IncludeKind::Url,
                _ => known = false,
            }
            wrappers = rest;
        }
        known &= wrappers.is_empty() && open <= 1 + usize::from(include.required);
        let Some(name) = name.filter(|_| known) else {
            let end = self.last();
            let message = "`include` takes a quoted name: `include \"file.conf\"`, `include required(file(\"…\"))`; \
                           a key named include must be quoted";
            self.error(start.to(end), "hocon-include", message);
            self.recover();
            return include;
        };
        self.at += 1;
        let raw = name.of(self.text);
        let quotes = if raw.starts_with("\"\"\"") { 3 } else { 1 };
        include.target = unescaped(raw);
        let end = if raw.len() >= 2 * quotes && raw.ends_with('"') { name.end - quotes } else { name.end };
        include.target_span = Span::new(name.start + quotes, end);
        include.span.end = name.end;
        while open > 0 {
            let after = self.at;
            self.skip_blank();
            let closing = match self.tok() {
                Some(Tok::Unquoted) => self.span().of(self.text).bytes().take_while(|b| *b == b')').count(),
                _ => 0,
            };
            if closing == 0 {
                self.at = after;
                self.error(start.to(name), "hocon-include", "The include has no closing `)`");
                return include;
            }
            include.span.end = self.span().start + closing.min(open);
            if closing > open || self.span().len() > closing {
                let rest = Span::new(self.span().start + closing.min(open), self.span().end);
                self.error(rest, "hocon-separator", "A comma or a new line is missing after the include");
            }
            open = open.saturating_sub(closing);
            self.at += 1;
        }
        include
    }
}

impl Span {
    fn len(self) -> usize {
        self.end - self.start
    }
}

/// The text of `span` for a message: one line of it, cut when long.
fn first_line(span: Span, text: &str) -> String {
    let line = span.of(text).lines().next().unwrap_or_default();
    match line.char_indices().nth(40) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line.to_owned(),
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map(|c| c.to_ascii_uppercase()).into_iter().chain(chars).collect()
}

fn empty_segment(what: &str) -> String {
    format!("The {what} has an empty part: a path has no `.` at its ends and no two in a row")
}

/// The substitution token at `span`, and what is wrong with its path.
fn substitution(text: &str, span: Span) -> (Substitution, Option<Problem>) {
    let raw = span.of(text);
    let optional = raw.starts_with("${?");
    let start = span.start + 2 + usize::from(optional);
    let closed = raw.ends_with('}');
    let mut end = (span.end - usize::from(closed)).max(start);
    let body = &text[start..end];
    let list = body.trim_end().ends_with("[]");
    if list {
        end = start + body.trim_end().len() - 2;
    }
    let mut out = Substitution { span, path: Vec::new(), path_span: Span::new(start, end), optional, list };
    let error = |at: Span, message: &str| Some(Problem::error(at, "hocon-path", message));
    let (inner, _) = tokens(&text[start..end]);
    let solid = |t: &Token| t.tok != Tok::Space;
    let (Some(first), Some(last)) = (inner.iter().position(solid), inner.iter().rposition(solid)) else {
        return (out, error(span, "The substitution names no key"));
    };
    let inner: Vec<Token> = inner[first..=last]
        .iter()
        .map(|t| Token { tok: t.tok, span: Span::new(start + t.span.start, start + t.span.end) })
        .collect();
    out.path_span = inner[0].span.to(inner[inner.len() - 1].span);
    if let Some(bad) = inner.iter().find(|t| t.tok == Tok::Bad || !(t.tok.is_simple() || t.tok == Tok::Space)) {
        let message = match bad.span.of(text) {
            "?" => "`${?` must be written together, without a space".to_owned(),
            other => format!("`{other}` must be inside quotes in a path"),
        };
        return (out, error(bad.span, &message));
    }
    match segments(text, &inner) {
        Ok(path) => {
            out.path = path;
            (out, None)
        }
        Err(at) => {
            let problem = error(at, &empty_segment("path"));
            (out, problem.filter(|_| closed))
        }
    }
}

/// The elements of a path expression, split at the dots outside quotes; the range of an empty one.
fn segments(text: &str, tokens: &[Token]) -> Result<Vec<Segment>, Span> {
    let mut out = Vec::new();
    let start = tokens.first().map_or(0, |t| t.span.start);
    let mut segment = Segment { name: String::new(), span: Span::new(start, start) };
    let mut quoted = false;
    for token in tokens {
        let raw = token.span.of(text);
        if raw.starts_with('"') {
            segment.name.push_str(&unescaped(raw));
            segment.span.end = token.span.end;
            quoted = true;
            continue;
        }
        for (i, c) in raw.char_indices() {
            let at = token.span.start + i;
            if c != '.' {
                segment.name.push(c);
                segment.span.end = at + c.len_utf8();
                continue;
            }
            if segment.name.is_empty() && !quoted {
                return Err(Span::new(at, at + 1));
            }
            let next = Segment { name: String::new(), span: Span::new(at + 1, at + 1) };
            out.push(std::mem::replace(&mut segment, next));
            quoted = false;
        }
    }
    if segment.name.is_empty() && !quoted {
        return Err(Span::new(segment.span.start.saturating_sub(1), segment.span.start));
    }
    out.push(segment);
    Ok(out)
}

/// The elements of a path written outside a file, as in `a."b.c"`.
pub fn parse_path(path: &str) -> Option<Vec<String>> {
    let (tokens, problems) = tokens(path);
    let simple = tokens.iter().all(|t| t.tok.is_simple() || t.tok == Tok::Space);
    if !problems.is_empty() || !simple {
        return None;
    }
    let path = segments(path, &tokens).ok()?;
    Some(path.into_iter().map(|s| s.name).collect())
}

/// A path as it is written in a file: elements that need them get quotes.
pub fn render_path<S: AsRef<str>>(path: &[S]) -> String {
    path.iter().map(|s| render_segment(s.as_ref())).collect::<Vec<_>>().join(".")
}

pub(crate) fn render_segment(name: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '/');
    if !name.is_empty() && name.chars().all(plain) && !name.contains("//") {
        return name.to_owned();
    }
    let mut out = String::from("\"");
    for c in name.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}
