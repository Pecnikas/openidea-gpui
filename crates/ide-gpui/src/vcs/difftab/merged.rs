//! The text of the unified viewer: both versions of a file in one, the removed lines of a change above the added ones.
//! It is no text of the file's language, so its colours, brackets and folds come from the two versions it is made of,
//! each parsed on its own.

use super::{DiffSide, Hunk};
use gpui_kit::component::input::{
    EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputHighlighter, InputHighlighterFactory, Rope,
    SyntaxNode,
};
use gpui_kit::{Context, HighlightStyle, SharedString, Window};
use std::ops::Range;
use std::rc::Rc;

/// Bytes of the merged text that one of the versions has too, at `from`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Piece {
    at: Range<usize>,
    side: DiffSide,
    from: usize,
    /// Unchanged lines: the same bytes of the old version.
    old: Option<usize>,
}

/// Where the lines and the bytes of the merged text come from. An unchanged line is one of both versions.
#[derive(Debug, Default)]
pub struct Merged {
    pub text: String,
    /// The old and the new line of each row, 0-based.
    pub rows: Vec<[Option<usize>; 2]>,
    /// The row of each old and of each new line.
    lines: [Vec<usize>; 2],
    pieces: Vec<Piece>,
    pub sides: [String; 2],
}

pub(super) fn index(side: DiffSide) -> usize {
    match side {
        DiffSide::Original => 0,
        DiffSide::Modified => 1,
    }
}

impl Merged {
    pub fn new(old: &str, new: &str, hunks: &[Hunk]) -> Self {
        let mut this = Self { sides: [old.to_owned(), new.to_owned()], ..Self::default() };
        let (a, b): (Vec<&str>, Vec<&str>) = (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect());
        let (mut i, mut j, mut from_old, mut from_new) = (0, 0, 0, 0);
        for h in hunks.iter().cloned().chain([Hunk { old: a.len()..a.len(), new: b.len()..b.len() }]) {
            while i < h.old.start && j < h.new.start {
                // Lines that differ only in what is ignored are shown as the new version has them.
                let same = a[i] == b[j];
                this.push(b[j], DiffSide::Modified, from_new, same.then_some(from_old), [Some(i), Some(j)]);
                (from_old, from_new) = (from_old + a[i].len(), from_new + b[j].len());
                (i, j) = (i + 1, j + 1);
            }
            while i < h.old.end {
                this.push(a[i], DiffSide::Original, from_old, None, [Some(i), None]);
                (from_old, i) = (from_old + a[i].len(), i + 1);
            }
            while j < h.new.end {
                this.push(b[j], DiffSide::Modified, from_new, None, [None, Some(j)]);
                (from_new, j) = (from_new + b[j].len(), j + 1);
            }
        }
        // As in the versions themselves, the last break ends a line and starts none.
        if !(old.ends_with('\n') || new.ends_with('\n')) && this.text.ends_with('\n') {
            this.text.pop();
        }
        this
    }

    fn push(&mut self, line: &str, side: DiffSide, from: usize, old: Option<usize>, row: [Option<usize>; 2]) {
        let at = self.text.len();
        self.text.push_str(line);
        match self.pieces.last_mut() {
            Some(last)
                if last.side == side
                    && last.at.end == at
                    && last.from + last.at.len() == from
                    && last.old.map(|o| o + last.at.len()) == old =>
            {
                last.at.end += line.len()
            }
            _ => self.pieces.push(Piece { at: at..at + line.len(), side, from, old }),
        }
        // The last line of a version without a break, above the lines of the other one.
        if !line.ends_with('\n') {
            self.text.push('\n');
        }
        for side in 0..2 {
            if row[side].is_some() {
                self.lines[side].push(self.rows.len());
            }
        }
        self.rows.push(row);
    }

    /// The version a row is read in, and its line there: the new one where it has the line.
    pub fn place(&self, row: usize) -> Option<(DiffSide, usize)> {
        let [old, new] = self.rows.get(row)?;
        new.map(|n| (DiffSide::Modified, n)).or(old.map(|o| (DiffSide::Original, o)))
    }

    /// The row that shows `line` of `side`; past its end the last one.
    pub fn row_of(&self, side: DiffSide, line: usize) -> usize {
        let lines = &self.lines[index(side)];
        lines.get(line).or(lines.last()).copied().unwrap_or(0)
    }

    fn piece(&self, at: usize) -> Option<&Piece> {
        let i = self.pieces.partition_point(|p| p.at.end <= at);
        self.pieces.get(i).filter(|p| p.at.start <= at).or_else(|| {
            // Behind the last character of a version that ends without a break.
            self.pieces.get(i.checked_sub(1)?).filter(|p| p.at.end == at)
        })
    }

    /// The version the byte `at` is read in, and its place there.
    pub fn to_side(&self, at: usize) -> Option<(DiffSide, usize)> {
        let p = self.piece(at)?;
        Some((p.side, p.from + at - p.at.start))
    }

    /// Where the byte `at` of a version is in the merged text; an unchanged line has one place for both.
    pub fn of_side(&self, side: DiffSide, at: usize) -> Option<usize> {
        let start =
            |p: &Piece| if p.side == side { Some(p.from) } else { p.old.filter(|_| side == DiffSide::Original) };
        let i = self
            .pieces
            .iter()
            .position(|p| start(p).is_some_and(|from| (from..from + p.at.len()).contains(&at)))
            .or_else(|| self.pieces.iter().rposition(|p| start(p).is_some_and(|from| from + p.at.len() == at)))?;
        let p = &self.pieces[i];
        Some(p.at.start + at - start(p)?)
    }

    /// The pieces that touch `range`, cut to it: the bytes of the merged text and those of the version.
    fn cut(&self, range: &Range<usize>) -> impl Iterator<Item = (Range<usize>, DiffSide, Range<usize>)> + '_ {
        let (from, range) = (self.pieces.partition_point(|p| p.at.end <= range.start), range.clone());
        self.pieces[from..].iter().take_while(move |p| p.at.start < range.end).map(move |p| {
            let at = p.at.start.max(range.start)..p.at.end.min(range.end);
            let own = p.from + at.start - p.at.start..p.from + at.end - p.at.start;
            (at, p.side, own)
        })
    }
}

/// The highlighter of the merged text: `inner` gives the one of a version.
pub(super) fn highlighter(merged: Rc<Merged>, inner: InputHighlighterFactory) -> InputHighlighterFactory {
    Rc::new(move |language| {
        let sides = [inner(language)?, inner(language)?];
        let (merged, language) = (merged.clone(), SharedString::from(language.to_owned()));
        Some(Box::new(MergedHighlighter { merged, language, sides, read: false }) as Box<dyn InputHighlighter>)
    })
}

struct MergedHighlighter {
    merged: Rc<Merged>,
    language: SharedString,
    sides: [Box<dyn InputHighlighter>; 2],
    /// The versions never change: a new text comes with a new highlighter.
    read: bool,
}

impl MergedHighlighter {
    fn at(&self, offset: usize) -> Option<(&dyn InputHighlighter, usize)> {
        let (side, at) = self.merged.to_side(offset)?;
        Some((self.sides[index(side)].as_ref(), at))
    }

    fn translated(&self, side: DiffSide, range: &Range<usize>) -> Option<Range<usize>> {
        let start = self.merged.of_side(side, range.start)?;
        Some(start..start + range.len())
    }
}

impl InputHighlighter for MergedHighlighter {
    fn language(&self) -> SharedString {
        self.language.clone()
    }

    fn is_string_or_comment(&self, offset: usize) -> bool {
        self.at(offset).is_some_and(|(inner, at)| inner.is_string_or_comment(at))
    }

    fn is_angle_delimiter(&self, offset: usize) -> bool {
        self.at(offset).is_some_and(|(inner, at)| inner.is_angle_delimiter(at))
    }

    /// None of its own; whether both versions are parsed.
    fn syntax_nodes(&self, _: &[Range<usize>], _: usize) -> Option<Vec<SyntaxNode>> {
        self.sides.iter().all(|inner| inner.syntax_nodes(&[], 0).is_some()).then(Vec::new)
    }

    fn tag_names_at(&self, at: Range<usize>) -> Option<(Range<usize>, Range<usize>)> {
        let (side, start) = self.merged.to_side(at.start)?;
        let (open, close) = self.sides[index(side)].tag_names_at(start..start + at.len())?;
        Some((self.translated(side, &open)?, self.translated(side, &close)?))
    }

    fn update(&mut self, _: Option<InputEdit>, _: &Rope, _: bool, window: &mut Window, cx: &mut Context<EditorState>) {
        if std::mem::replace(&mut self.read, true) {
            return;
        }
        for (inner, text) in self.sides.iter_mut().zip(&self.merged.sides) {
            inner.update(None, &Rope::from_str(text), false, window, cx);
        }
    }

    fn styles(
        &self,
        range: &Range<usize>,
        resolver: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
        let mut at = range.start;
        let plain = |out: &mut Vec<_>, from: usize, to: usize| {
            if from < to {
                out.push((from..to, HighlightStyle::default()));
            }
        };
        for (piece, side, own) in self.merged.cut(range) {
            plain(&mut out, at, piece.start);
            at = piece.start;
            for (run, style) in self.sides[index(side)].styles(&own, resolver) {
                let run = run.start.max(own.start)..run.end.min(own.end);
                if run.is_empty() {
                    continue;
                }
                let run = piece.start + run.start - own.start..piece.start + run.end - own.start;
                plain(&mut out, at, run.start);
                let start = run.start.max(at);
                if start < run.end {
                    out.push((start..run.end, style));
                    at = run.end;
                }
            }
        }
        plain(&mut out, at, range.end);
        out
    }

    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        let [_, new] = &self.merged.sides;
        let rows = self.merged.rows.len();
        let row = |line: usize| self.merged.lines[1].get(line).copied().unwrap_or(rows);
        let mut folds: Vec<FoldRange> = self.sides[1]
            .fold_ranges(&Rope::from_str(new))
            .into_iter()
            .map(|f| FoldRange::new(row(f.start_line), row(f.end_line)))
            .collect();
        folds.dedup_by_key(|f| f.start_line);
        folds
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Ignore, hunk_ranges};
    use super::*;
    use core::prelude::v1::test;

    fn merged(old: &str, new: &str) -> Merged {
        Merged::new(old, new, &hunk_ranges(old, new, Ignore::None))
    }

    #[test]
    fn removed_lines_stand_above_the_added_ones_and_every_row_knows_its_lines() {
        let m = merged("a\nb\nc\n", "a\nB\nB2\nc\n");
        assert_eq!(m.text, "a\nb\nB\nB2\nc\n");
        assert_eq!(m.rows, [[Some(0), Some(0)], [Some(1), None], [None, Some(1)], [None, Some(2)], [Some(2), Some(3)]]);
        assert_eq!(m.place(1), Some((DiffSide::Original, 1)));
        assert_eq!(m.place(4), Some((DiffSide::Modified, 3)));
        assert_eq!((m.row_of(DiffSide::Original, 2), m.row_of(DiffSide::Modified, 2)), (4, 3));
    }

    #[test]
    fn bytes_go_to_their_version_and_back() {
        let m = merged("fn a() {\n  old\n}\n", "fn a() {\n  newer\n}\n");
        for (word, side) in [("old", DiffSide::Original), ("newer", DiffSide::Modified)] {
            let at = m.text.find(word).unwrap();
            let (found, own) = m.to_side(at).unwrap();
            assert_eq!(found, side);
            assert!(m.sides[index(side)][own..].starts_with(word));
            assert_eq!(m.of_side(side, own), Some(at));
        }
        // The closing brace is one line of both.
        let brace = m.text.find('}').unwrap();
        assert_eq!(m.of_side(DiffSide::Original, m.sides[0].find('}').unwrap()), Some(brace));
        assert_eq!(m.of_side(DiffSide::Modified, m.sides[1].find('}').unwrap()), Some(brace));
    }

    #[test]
    fn a_last_line_without_a_break_keeps_its_row() {
        let m = merged("a\nb", "a\nc");
        assert_eq!(m.text, "a\nb\nc");
        assert_eq!(m.rows.len(), 3);
        let c = m.text.find('c').unwrap();
        assert_eq!(m.to_side(c), Some((DiffSide::Modified, 2)));
        assert_eq!(merged("", "x\n").text, "x\n");
        assert_eq!(merged("x\n", "").rows, [[Some(0), None]]);
    }
}
