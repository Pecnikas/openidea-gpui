//! Blank rows that put the two sides of a diff level: every unchanged line stands beside its counterpart, whatever
//! wraps, usage rows, comments and changes of different length there are above it.

use super::Hunk;
use gpui_kit::component::input::Spacer;
use std::collections::HashMap;

/// How many rows each line of a side takes, spacers of its own included.
pub(super) struct Heights<'a> {
    /// The rows of the text of a line; none when a fold hides it.
    pub rows: &'a dyn Fn(usize) -> usize,
    /// No line wraps and none is folded: every line is one row.
    pub plain: bool,
    pub lines: usize,
    above: HashMap<usize, usize>,
    below: HashMap<usize, usize>,
}

impl<'a> Heights<'a> {
    pub fn new(rows: &'a dyn Fn(usize) -> usize, plain: bool, lines: usize, own: &[Spacer]) -> Self {
        let (mut above, mut below) = (HashMap::new(), HashMap::new());
        for s in own {
            *if s.is_above() { &mut above } else { &mut below }.entry(s.line()).or_default() += s.rows();
        }
        Self { rows, plain, lines, above, below }
    }

    fn above(&self, line: usize) -> usize {
        self.above.get(&line).copied().unwrap_or(0)
    }

    fn below(&self, line: usize) -> usize {
        self.below.get(&line).copied().unwrap_or(0)
    }

    fn bare(&self) -> bool {
        self.plain && self.above.is_empty() && self.below.is_empty()
    }
}

/// The blank rows each side needs.
pub(super) fn pads(hunks: &[Hunk], left: &Heights, right: &Heights) -> [Vec<Spacer>; 2] {
    let mut out = [Vec::new(), Vec::new()];
    let (mut i, mut j) = (0, 0);
    let end = Hunk { old: left.lines..left.lines, new: right.lines..right.lines };
    for h in hunks.iter().chain([&end]) {
        if left.bare() && right.bare() {
            (i, j) = (h.old.start, h.new.start);
        }
        while i < h.old.start.min(left.lines) && j < h.new.start.min(right.lines) {
            let (l, r) = ((left.rows)(i), (right.rows)(j));
            // A line that only one side folds away has no row to stand beside.
            if l > 0 && r > 0 {
                let (a, b) = (left.above(i), right.above(j));
                put(&mut out, [(i, a), (j, b)], Spacer::above);
                put(&mut out, [(i, l + left.below(i)), (j, r + right.below(j))], Spacer::below);
            }
            (i, j) = (i + 1, j + 1);
        }
        let sum = |side: &Heights, lines: std::ops::Range<usize>| -> usize {
            if side.bare() {
                return lines.len();
            }
            lines.map(|n| if (side.rows)(n) == 0 { 0 } else { side.above(n) + (side.rows)(n) + side.below(n) }).sum()
        };
        let (l, r) = (sum(left, h.old.clone()), sum(right, h.new.clone()));
        let (side, lines, missing) = if l < r { (0, &h.old, r - l) } else { (1, &h.new, l - r) };
        if missing > 0 {
            out[side].push(if !lines.is_empty() {
                Spacer::below(lines.end - 1, missing)
            } else if lines.start > 0 {
                Spacer::below(lines.start - 1, missing)
            } else {
                Spacer::above(0, missing)
            });
        }
        (i, j) = (h.old.end, h.new.end);
    }
    out
}

fn put(out: &mut [Vec<Spacer>; 2], [(i, a), (j, b)]: [(usize, usize); 2], make: fn(usize, usize) -> Spacer) {
    if a < b {
        out[0].push(make(i, b - a));
    } else if b < a {
        out[1].push(make(j, a - b));
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Ignore, hunk_ranges};
    use super::*;
    use core::prelude::v1::test;

    /// The row each line starts at, with the spacers.
    fn starts(rows: &dyn Fn(usize) -> usize, lines: usize, spacers: &[Spacer]) -> Vec<usize> {
        let of = |n: usize, above: bool| -> usize {
            spacers.iter().filter(|s| s.line() == n && s.is_above() == above).map(Spacer::rows).sum()
        };
        let mut at = 0;
        (0..lines)
            .map(|n| {
                at += of(n, true);
                let start = at;
                at += rows(n) + of(n, false);
                start
            })
            .collect()
    }

    fn level(old: &str, new: &str, rows: [&dyn Fn(usize) -> usize; 2], own: [Vec<Spacer>; 2], plain: bool) {
        let hunks = hunk_ranges(old, new, Ignore::None);
        let count = [old.lines().count(), new.lines().count()];
        let [l, r] = [0, 1].map(|s| Heights::new(rows[s], plain, count[s], &own[s]));
        let pads = pads(&hunks, &l, &r);
        let [a, b] = [0, 1].map(|s| {
            let all: Vec<_> = pads[s].iter().chain(&own[s]).cloned().collect();
            starts(rows[s], count[s], &all)
        });
        for (i, line) in old.lines().enumerate() {
            let j = super::super::level(&hunks, i, false);
            if new.lines().nth(j) == Some(line) && !hunks.iter().any(|h| h.old.contains(&i)) {
                assert_eq!(a[i], b[j], "{line}: {a:?} {b:?}");
            }
        }
    }

    #[test]
    fn unchanged_lines_stand_beside_each_other() {
        let one = |_: usize| 1;
        let (old, new) = ("a\nb\nc\nd\ne\n", "x\ny\na\nc\nd\nD\nD\ne\n");
        level(old, new, [&one, &one], [vec![], vec![]], true);
        // A usage row above `c` on the right, a comment below `a` on the left.
        level(old, new, [&one, &one], [vec![Spacer::below(0, 3)], vec![Spacer::above(3, 1)]], true);
        // `a` wraps on the left, `d` on the right.
        level(old, new, [&|n| if n == 0 { 3 } else { 1 }, &|n| if n == 4 { 2 } else { 1 }], [vec![], vec![]], false);
        level("", "a\nb\n", [&one, &one], [vec![], vec![]], true);
    }
}
