//! Server and application configuration read by our own parsers: HOCON, nginx and systemd units. [`lines`] colours the
//! files with one rule or value per line.
//!
//! Everything here is a pure function of texts. Offsets are bytes of the text a result belongs to;
//! [`TextIndex`] turns them into the 0-based line / UTF-16 column positions used outside this crate.

pub mod detect;
pub mod hocon;
pub mod lines;
#[cfg(test)]
mod lines_tests;
pub mod nginx;
pub mod systemd;
#[cfg(test)]
mod test_files;

use crate::syntax::lines::LineIndex;
use ide_core::{OutlineItem, Pos, Range, SymbolKind};

/// Texts above this are neither parsed nor analysed.
pub const MAX_CONF_BYTES: usize = 1024 * 1024;

/// Blocks nested deeper than this are reported and left unread: parsing recurses.
pub(crate) const MAX_DEPTH: usize = 128;

/// A byte range of a text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    pub fn of<'a>(&self, text: &'a str) -> &'a str {
        text.get(self.start..self.end).unwrap_or_default()
    }

    /// Whether the caret at `offset` touches the range, its end included.
    pub fn touches(&self, offset: usize) -> bool {
        self.start <= offset && offset <= self.end
    }

    pub fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    pub fn to(self, end: Span) -> Span {
        Span::new(self.start, end.end)
    }
}

impl From<Span> for std::ops::Range<usize> {
    fn from(span: Span) -> Self {
        span.start..span.end
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Hint,
    Warning,
    Error,
}

/// Something wrong in a file, with a stable `code`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub span: Span,
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
}

impl Problem {
    pub(crate) fn error(span: Span, code: &'static str, message: impl Into<String>) -> Self {
        Self { span, severity: Severity::Error, code, message: message.into() }
    }

    pub(crate) fn warning(span: Span, code: &'static str, message: impl Into<String>) -> Self {
        Self { span, severity: Severity::Warning, code, message: message.into() }
    }

    pub(crate) fn hint(span: Span, code: &'static str, message: impl Into<String>) -> Self {
        Self { span, severity: Severity::Hint, code, message: message.into() }
    }
}

/// A coloured piece of a text: its range and the editor's highlight name.
pub type Paint = (std::ops::Range<usize>, &'static str);

/// A place in a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub path: std::path::PathBuf,
    pub span: Span,
}

/// A name with the places of one file that set and use it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NameUse {
    pub name: String,
    pub set: Vec<Span>,
    pub used: Vec<Span>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestionKind {
    Key,
    Section,
    Value,
    Variable,
    File,
}

/// A completion that replaces `replace` with `insert`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Suggestion {
    pub label: String,
    pub insert: String,
    pub replace: Span,
    pub kind: SuggestionKind,
    pub detail: Option<String>,
    pub documentation: Option<String>,
}

/// What the analysis reads files through: open documents first, then the disk.
/// Implementations answer `None` for a missing, binary or too large file.
pub trait ConfFiles {
    fn read(&self, path: &std::path::Path) -> Option<std::sync::Arc<str>>;
    /// The names of the files and folders directly in `dir`.
    fn list(&self, dir: &std::path::Path) -> Vec<String>;
}

/// Byte offsets of one text as positions and back.
pub struct TextIndex<'a> {
    text: &'a str,
    lines: LineIndex<'a>,
}

impl<'a> TextIndex<'a> {
    pub fn new(text: &'a str) -> Self {
        Self { text, lines: LineIndex::new(text) }
    }

    pub fn pos(&self, offset: usize) -> Pos {
        self.lines.pos(offset)
    }

    pub fn range(&self, span: Span) -> Range {
        self.lines.range(span.start, span.end)
    }

    pub fn offset(&self, pos: Pos) -> usize {
        crate::syntax::lines::byte_at(self.text, pos).unwrap_or(self.text.len())
    }

    pub(crate) fn line_of(&self, offset: usize) -> u32 {
        self.lines.line_of(offset) as u32
    }

    pub(crate) fn item(
        &self,
        name: String,
        detail: Option<String>,
        kind: SymbolKind,
        whole: Span,
        name_span: Span,
    ) -> OutlineItem {
        OutlineItem {
            name,
            detail,
            kind,
            range: self.range(whole),
            selection_range: self.range(name_span),
            children: Vec::new(),
            visibility: None,
            implements: None,
            self_type: None,
        }
    }
}

/// `path` with `.` and `..` resolved in its spelling, without asking the disk.
pub(crate) fn normalized(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir if matches!(out.components().next_back(), Some(Component::Normal(_))) => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// The one of `known` closest to `word`, when it is close enough to be a typo of it.
pub(crate) fn nearest<'a>(word: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let limit = match word.chars().count() {
        0..=3 => return None,
        4..=7 => 1,
        _ => 2,
    };
    known.map(|k| (edit_distance(word, k, limit), k)).filter(|(d, _)| *d <= limit).min().map(|(_, k)| k)
}

/// Edits between two words, a swap of neighbours counting as one; anything above `limit` may be reported as `limit + 1`.
fn edit_distance(a: &str, b: &str, limit: usize) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    if a.len().abs_diff(b.len()) > limit {
        return limit + 1;
    }
    let mut before: Vec<usize> = Vec::new();
    let mut last: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i];
        for j in 1..=b.len() {
            let mut best = (last[j] + 1).min(row[j - 1] + 1).min(last[j - 1] + usize::from(a[i - 1] != b[j - 1]));
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before[j - 2] + 1);
            }
            row.push(best);
        }
        before = std::mem::replace(&mut last, row);
    }
    last[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typo_has_a_nearest_word() {
        let known = ["listen", "server_name", "root"];
        assert_eq!(nearest("lisen", known.into_iter()), Some("listen"));
        assert_eq!(nearest("litsen", known.into_iter()), Some("listen"));
        assert_eq!(nearest("sever_nme", known.into_iter()), Some("server_name"));
        assert_eq!(nearest("rot", known.into_iter()), None);
        assert_eq!(nearest("custom_thing", known.into_iter()), None);
    }

    #[test]
    fn dots_are_resolved_in_the_spelling() {
        assert_eq!(normalized("/a/b/../c/./d".as_ref()), std::path::Path::new("/a/c/d"));
        assert_eq!(normalized("../x".as_ref()), std::path::Path::new("../x"));
    }
}
