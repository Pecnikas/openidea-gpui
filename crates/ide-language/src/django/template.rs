//! A template as its tags and variables with their words, also those still being typed.

use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Name,
    /// A quoted string, whose closing quote may be missing.
    Text,
    Number,
    Sign,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Word {
    pub kind: Kind,
    pub bytes: Range<usize>,
}

#[derive(Debug, Clone)]
pub(crate) struct Element<'a> {
    /// The name of a tag; `None` for `{{ … }}`, empty for a tag without one.
    pub tag: Option<&'a str>,
    pub bytes: Range<usize>,
    /// Between `{%-` and `-%}`; to the end of the line when it is not closed.
    pub content: Range<usize>,
    pub words: Vec<Word>,
    pub closed: bool,
}

impl Element<'_> {
    /// The words after a tag's name.
    pub fn arguments(&self) -> &[Word] {
        &self.words[usize::from(self.tag.is_some_and(|t| !t.is_empty()))..]
    }

    pub fn is(&self, name: &str) -> bool {
        self.tag == Some(name)
    }

    /// The first argument when it is a closed string without a filter: the text and its place inside the quotes.
    pub fn literal<'t>(&self, text: &'t str) -> Option<(&'t str, Range<usize>)> {
        let first = self.arguments().first().filter(|w| self.closed && w.kind == Kind::Text)?;
        let next = self.arguments().get(1);
        if next.is_some_and(|w| &text[w.bytes.clone()] == "|") {
            return None;
        }
        let inside = first.bytes.start + 1..first.bytes.end - 1;
        (is_closed(text, first)).then(|| (&text[inside.clone()], inside))
    }
}

pub(crate) fn is_closed(text: &str, word: &Word) -> bool {
    let raw = &text[word.bytes.clone()];
    raw.len() > 1 && raw.as_bytes()[0] == raw.as_bytes()[raw.len() - 1]
}

pub(crate) fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c > '\u{a0}'
}

pub(crate) fn words(text: &str, span: Range<usize>) -> Vec<Word> {
    let mut out = Vec::new();
    let mut at = span.start;
    while let Some(c) = text[at..span.end].chars().next() {
        let rest = &text[at..span.end];
        let run = |keep: fn(char) -> bool| rest.find(|c| !keep(c)).unwrap_or(rest.len());
        let (kind, len) = match c {
            c if c.is_whitespace() => {
                at += c.len_utf8();
                continue;
            }
            '\'' | '"' => {
                let mut end = rest.len();
                let mut escaped = false;
                for (i, ch) in rest.char_indices().skip(1) {
                    if escaped {
                        escaped = false;
                    } else if ch == '\\' {
                        escaped = true;
                    } else if ch == c || ch == '\n' {
                        end = i + usize::from(ch == c);
                        break;
                    }
                }
                (Kind::Text, end)
            }
            c if c.is_ascii_digit() => (Kind::Number, run(|c| c.is_ascii_digit() || c == '.')),
            c if is_name_char(c) => (Kind::Name, run(is_name_char)),
            c => (Kind::Sign, c.len_utf8()),
        };
        out.push(Word { kind, bytes: at..at + len });
        at += len;
    }
    out
}

/// The tags and variables of a template in their order. Comments and what `comment` and `verbatim` enclose are left out.
pub(crate) fn elements(text: &str) -> Vec<Element<'_>> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(at) = text[i..].find('{').map(|n| i + n) {
        let rest = &text[at..];
        let line = rest.find('\n').map_or(text.len(), |n| at + n);
        i = at + 1;
        if rest.starts_with("{#") {
            i = text[at + 2..line].find("#}").map_or(line, |n| at + 2 + n + 2);
        } else if rest.starts_with("{%") || rest.starts_with("{{") {
            let tag = rest.starts_with("{%");
            let element = read(text, at, tag, line);
            i = element.bytes.end.max(at + 2);
            if let Some(raw @ ("comment" | "verbatim")) = element.tag {
                let end = format!("end{raw}");
                let mut from = i;
                i = text.len();
                while let Some(next) = text[from..].find("{%").map(|n| from + n) {
                    let line = text[next..].find('\n').map_or(text.len(), |n| next + n);
                    let closing = read(text, next, true, line);
                    from = closing.bytes.end.max(next + 2);
                    if closing.is(&end) {
                        i = from;
                        break;
                    }
                }
                continue;
            }
            out.push(element);
        }
    }
    out
}

fn read(text: &str, at: usize, tag: bool, line: usize) -> Element<'_> {
    let from = at + 2 + usize::from(text[at + 2..].starts_with('-'));
    let end = super::after_close(text, from, if tag { "%}" } else { "}}" });
    let to = end.map_or(line.max(from), |end| {
        let to = end - 2;
        if to > from && text[..to].ends_with('-') { to - 1 } else { to }
    });
    let words = words(text, from..to);
    let name = words.first().filter(|w| w.kind == Kind::Name).map_or("", |w| &text[w.bytes.clone()]);
    Element { tag: tag.then_some(name), bytes: at..end.unwrap_or(to), content: from..to, words, closed: end.is_some() }
}
