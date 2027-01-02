//! Collapse Unchanged Fragments in the editors of a diff: the lines far from a change are folded on both sides, a row
//! in their place says how many, and a click opens them.

use super::{CONTEXT, DiffTab, Hunk};
use gpui_kit::component::input::{EditorState, FoldRange, Position, RopeExt as _, Spacer};
use gpui_kit::*;
use std::ops::Range;

/// Fewer lines are not worth a row that says so.
const LEAST: usize = 4;
/// How far the first hidden line may move down, past a line that the file's own folds start at.
const SHIFT: usize = 20;

/// Lines hidden on both sides; the line above them stays and carries the fold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hidden {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// The unchanged lines further than `context` lines from a change.
pub(super) fn hidden(hunks: &[Hunk], old: usize, new: usize, context: usize) -> Vec<Hidden> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    for h in hunks.iter().cloned().chain([Hunk { old: old..old, new: new..new }]) {
        let len = h.old.start.saturating_sub(i);
        // The first line of the file has nothing above it that could carry the fold.
        let from = if i == 0 && j == 0 { 1 } else { context };
        let to = if h.old.start == old && h.new.start == new { len } else { len.saturating_sub(context) };
        if to >= from + LEAST {
            out.push(Hidden { old: i + from..i + to, new: j + from..j + to });
        }
        (i, j) = (h.old.end, h.new.end);
    }
    out
}

/// `all` without the lines `pins` of the newer version and those around them: they have a comment.
fn around(all: Vec<Hidden>, pins: &[usize], context: usize) -> Vec<Hidden> {
    let mut pins = pins.to_vec();
    pins.sort_unstable();
    let mut out = Vec::new();
    for mut h in all {
        for pin in pins.iter().copied().filter(|pin| h.new.contains(pin)).collect::<Vec<_>>() {
            if pin < h.new.start {
                continue;
            }
            let (before, after) =
                ((pin - h.new.start).saturating_sub(context), (pin + 1 + context - h.new.start).min(h.new.len()));
            if before >= LEAST {
                out.push(Hidden { old: h.old.start..h.old.start + before, new: h.new.start..h.new.start + before });
            }
            (h.old.start, h.new.start) = (h.old.start + after, h.new.start + after);
        }
        if h.new.len() >= LEAST {
            out.push(h);
        }
    }
    out
}

fn is_folded(state: &Entity<EditorState>, lines: &Range<usize>, cx: &App) -> bool {
    state.read(cx).display_map().folded_ranges().iter().any(|f| f.start_line + 1 == lines.start)
}

/// Another fold of the file starts where the one of `lines` would, or is going to when the text is parsed: behind an
/// opening bracket.
fn is_taken(state: &Entity<EditorState>, lines: &Range<usize>, cx: &App) -> bool {
    let at = lines.start - 1;
    let text = state.read(cx).text();
    let end = text.line_end_offset(at);
    let last = text.chars_at(end).reversed().find(|c| !c.is_whitespace());
    if last.is_some_and(|c| matches!(c, '{' | '(' | '[')) {
        return true;
    }
    state.read(cx).fold_candidates().iter().any(|c| c.start_line == at && c.end_line != lines.end)
}

fn fold(state: &Entity<EditorState>, lines: &Range<usize>, on: bool, cx: &mut App) {
    state.update(cx, |s, cx| {
        if on {
            s.add_fold_candidate(FoldRange::new(lines.start - 1, lines.end), cx);
        }
        s.set_folded(lines.start - 1, on, cx);
    });
}

impl DiffTab {
    /// The editors on screen with the lines of `h` in each.
    fn hidden_in(&self, h: &Hidden, cx: &App) -> Vec<(Entity<EditorState>, Range<usize>)> {
        if let Some(u) = self.unified_shown() {
            let row = u.places.borrow().row_of(super::DiffSide::Modified, h.new.start);
            return vec![(u.state.clone(), row..row + h.new.len())];
        }
        self.shown()
            .map_or_else(Vec::new, |p| vec![(p.left.state.clone(), h.old.clone()), (p.right_state(cx), h.new.clone())])
    }

    /// The parts collapsed now.
    pub fn collapsed(&self) -> &[Hidden] {
        &self.hidden
    }

    /// Folds the unchanged parts again: all of them when `fresh`, else those that were not opened. `self.hidden` is
    /// what the editors on screen fold.
    pub(super) fn collapse(&mut self, fresh: bool, cx: &mut Context<Self>) {
        let before = std::mem::take(&mut self.hidden);
        self.unfold(&before, cx);
        let Some((old, new)) = self.sides.as_ref().filter(|_| self.folded && !self.hunks.is_empty()) else { return };
        let count = |text: &str| text.split_inclusive('\n').count();
        let all = around(hidden(&self.hunks, count(old), count(new), CONTEXT), &self.noted_lines(), CONTEXT);
        for mut h in all {
            if !fresh && !before.iter().any(|b| b.old.start < h.old.end && h.old.start < b.old.end) {
                continue;
            }
            let taken = |this: &Self, h: &Hidden, cx: &App| {
                this.hidden_in(h, cx).iter().any(|(state, lines)| is_taken(state, lines, cx))
            };
            for _ in 0..SHIFT {
                if h.old.len() < LEAST || !taken(self, &h, cx) {
                    break;
                }
                (h.old.start, h.new.start) = (h.old.start + 1, h.new.start + 1);
            }
            let editors = self.hidden_in(&h, cx);
            let caret = editors.iter().any(|(state, lines)| {
                // What is being typed in stays in sight.
                !fresh && lines.contains(&(state.read(cx).cursor_position().line as usize))
            });
            if h.old.len() < LEAST || taken(self, &h, cx) || caret {
                continue;
            }
            for (state, lines) in &editors {
                fold(state, lines, true, cx);
            }
            self.hidden.push(h);
        }
    }

    /// A part that was opened in one editor, by its fold, a search or a jump, opens in the other one too.
    pub(super) fn follow_folds(&mut self, cx: &mut Context<Self>) {
        let hidden = std::mem::take(&mut self.hidden);
        let (kept, opened) = hidden
            .into_iter()
            .partition(|h| self.hidden_in(h, cx).iter().all(|(state, lines)| is_folded(state, lines, cx)));
        self.hidden = kept;
        let opened: Vec<Hidden> = opened;
        self.unfold(&opened, cx);
    }

    /// Opens `parts` in the editors on screen.
    pub(super) fn unfold(&self, parts: &[Hidden], cx: &mut Context<Self>) {
        for h in parts {
            for (state, lines) in self.hidden_in(h, cx) {
                if is_folded(&state, &lines, cx) {
                    fold(&state, &lines, false, cx);
                }
            }
        }
    }

    /// Opens the collapsed part `k`.
    pub fn expand(&mut self, k: usize, cx: &mut Context<Self>) {
        if k < self.hidden.len() {
            let h = self.hidden.remove(k);
            self.unfold(&[h], cx);
            cx.notify();
        }
    }

    /// The row that says how many lines are hidden, in the editor whose lines are `of`.
    pub(super) fn collapsed_rows(&self, of: impl Fn(&Hidden) -> usize) -> Vec<Spacer> {
        self.hidden.iter().map(|h| Spacer::below(of(h) - 1, 1)).collect()
    }
}

/// Shows `line` of an editor, whatever hides it.
pub(super) fn reveal(state: &Entity<EditorState>, line: usize, cx: &mut App) {
    state.update(cx, |s, cx| s.unfold_at(Position::new(line as u32, 0), cx));
}

#[cfg(test)]
mod tests {
    use super::super::{Ignore, hunk_ranges};
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn lines_far_from_a_change_are_hidden_on_both_sides() {
        let old: String = (0..30).map(|i| format!("{i}\n")).collect();
        let new = old.replace("\n12\n", "\nx\ny\n");
        let hunks = hunk_ranges(&old, &new, Ignore::None);
        assert_eq!(
            hidden(&hunks, 30, 31, 3),
            [Hidden { old: 1..9, new: 1..9 }, Hidden { old: 16..30, new: 17..31 }],
            "the first line stays, and three around the change"
        );
        let pinned = around(hidden(&hunks, 30, 31, 3), &[22], 3);
        assert_eq!(pinned[1], Hidden { old: 25..30, new: 26..31 }, "the lines around a comment stay: {pinned:?}");
        assert!(hidden(&hunk_ranges("a\nb\n", "a\nc\n", Ignore::None), 2, 2, 3).is_empty());
    }
}
