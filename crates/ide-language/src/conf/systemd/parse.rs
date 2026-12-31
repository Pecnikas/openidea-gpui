//! A unit file to its sections and settings, by the rules of systemd.syntax(7).

use super::super::{Problem, Span};

#[derive(Clone, Debug, Default)]
pub struct UnitFile {
    pub sections: Vec<Section>,
    pub comments: Vec<Span>,
    pub problems: Vec<Problem>,
}

#[derive(Clone, Debug)]
pub struct Section {
    pub name: String,
    /// Between the brackets.
    pub name_span: Span,
    /// From the header to the last setting.
    pub span: Span,
    pub settings: Vec<Setting>,
}

/// `Key=value`. The same key may be there many times: most add up.
#[derive(Clone, Debug)]
pub struct Setting {
    pub key: String,
    pub key_span: Span,
    /// The value as written, over all of its lines.
    pub value_span: Span,
    /// Lines ended with a backslash are joined with a space, and comments between them left out.
    pub value: String,
}

impl Section {
    pub fn all<'a>(&'a self, key: &'a str) -> impl DoubleEndedIterator<Item = &'a Setting> {
        self.settings.iter().filter(move |s| s.key == key)
    }
}

pub fn parse(text: &str) -> UnitFile {
    let mut out = UnitFile::default();
    let mut lines = Lines { text, at: if text.starts_with('\u{feff}') { 3 } else { 0 } };
    while let Some(line) = lines.next_line() {
        let raw = line.of(text);
        let trimmed = raw.trim_start();
        let start = line.end - trimmed.len();
        let whole = Span::new(start, start + trimmed.trim_end().len());
        if whole.is_empty() {
            continue;
        }
        if trimmed.starts_with(['#', ';']) {
            out.comments.push(whole);
            continue;
        }
        if trimmed.starts_with('[') {
            let written = whole.of(text);
            let closed = written.ends_with(']');
            let name_span = Span::new(start + 1, whole.end - usize::from(closed));
            if !closed {
                out.problems.push(Problem::error(whole, "systemd-section", "The section has no closing `]`"));
            }
            let name = name_span.of(text).to_owned();
            out.sections.push(Section { name, name_span, span: whole, settings: Vec::new() });
            continue;
        }
        let Some(equals) = trimmed.find('=') else {
            let message = "`=` is missing: systemd ignores this line";
            out.problems.push(Problem::warning(whole, "systemd-equals", message));
            continue;
        };
        let key_span = Span::new(start, start + trimmed[..equals].trim_end().len());
        let rest = &trimmed[equals + 1..];
        let value_start = start + equals + 1 + (rest.len() - rest.trim_start().len());
        let mut value_span = Span::new(value_start, whole.end.max(value_start));
        let mut value = String::new();
        let mut piece = value_span;
        // A backslash at the end of the line.
        while let Some(before) = piece.of(text).strip_suffix('\\') {
            value.push_str(before.trim());
            value.push(' ');
            loop {
                let Some(next) = lines.next_line() else {
                    piece = Span::default();
                    break;
                };
                let raw = next.of(text);
                let from = next.end - raw.trim_start().len();
                piece = Span::new(from, from + raw.trim().len());
                if !raw.trim_start().starts_with(['#', ';']) {
                    break;
                }
                out.comments.push(piece);
            }
            value_span.end = value_span.end.max(piece.end);
        }
        value.push_str(piece.of(text).trim());
        let setting =
            Setting { key: key_span.of(text).to_owned(), key_span, value_span, value: value.trim().to_owned() };
        match out.sections.last_mut() {
            Some(section) => {
                section.span.end = value_span.end;
                section.settings.push(setting);
            }
            None => {
                let message = "A setting before the first section: systemd ignores it";
                out.problems.push(Problem::warning(key_span, "systemd-section", message));
            }
        }
    }
    out
}

struct Lines<'a> {
    text: &'a str,
    at: usize,
}

impl Lines<'_> {
    /// The next line without its end.
    fn next_line(&mut self) -> Option<Span> {
        if self.at >= self.text.len() {
            return None;
        }
        let start = self.at;
        let end = self.text[start..].find('\n').map_or(self.text.len(), |i| start + i);
        self.at = end + 1;
        let line = &self.text[start..end];
        Some(Span::new(start, start + line.strip_suffix('\r').unwrap_or(line).len()))
    }
}
