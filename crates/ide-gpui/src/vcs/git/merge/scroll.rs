//! Synchronized scrolling of the three panes of the conflict resolver: they keep the lines level that are the same.

use crate::vcs::difftab::panes::{line_at, y_of};
use crate::vcs::difftab::{Hunk, Ignore, hunk_ranges, level};
use gpui_kit::component::input::EditorState;
use gpui_kit::*;

const RESULT: usize = 1;

#[derive(Default)]
pub(super) struct Scrolls {
    /// Where each pane was seen last, and where it was sent when another one led.
    last: [f64; 3],
    sent: [Option<f64>; 3],
    /// The changes from your version and from theirs to the result, until it is edited.
    hunks: Option<[Vec<Hunk>; 2]>,
}

impl Scrolls {
    /// The result was edited: its lines are not level with those of the sides as before.
    pub fn edited(&mut self) {
        self.hunks = None;
    }

    /// Pane `i` changed. When it scrolled for real, and is not settling where it was sent, the others follow.
    pub fn follow(&mut self, i: usize, panes: &[Entity<EditorState>; 3], cx: &mut App) {
        let y = panes[i].read(cx).target_scroll_y_f64();
        if (y - self.last[i]).abs() <= 0.5 {
            return;
        }
        if let Some(target) = self.sent[i]
            && (y - target).abs() <= 0.5
            && (panes[i].read(cx).scroll_y_f64() - target).abs() > 0.5
        {
            // Only asked to go there: the end of a shorter text may stop it on the way, which is no scroll of its own.
            return;
        }
        let from = std::mem::replace(&mut self.last[i], y);
        if let Some(target) = self.sent[i] {
            if y >= from.min(target) - 0.5 && y <= from.max(target) + 0.5 {
                if (y - target).abs() <= 0.5 {
                    self.sent[i] = None;
                }
                return;
            }
            self.sent[i] = None;
        }
        let hunks = self.hunks.get_or_insert_with(|| {
            let [yours, result, theirs] = panes.each_ref().map(|p| p.read(cx).value().to_string());
            [&yours, &theirs].map(|side| hunk_ranges(side, &result, Ignore::None))
        });
        let (line, part) = line_at(panes[i].read(cx), y);
        let side = |i: usize| i / 2;
        let middle = if i == RESULT { line } else { level(&hunks[side(i)], line, false) };
        let targets = [0, RESULT, 2].map(|k| {
            let line = if k == RESULT { middle } else { level(&hunks[side(k)], middle, true) };
            y_of(panes[k].read(cx), line, part)
        });
        for k in (0..3).filter(|k| *k != i) {
            if (panes[k].read(cx).target_scroll_y_f64() - targets[k]).abs() <= 0.5 {
                continue;
            }
            self.sent[k] = Some(targets[k]);
            panes[k].update(cx, |s, cx| s.set_scroll_y_f64(targets[k], cx));
        }
    }
}
