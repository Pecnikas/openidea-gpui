//! What an editing command works on and gives back: selections as byte offsets, and edits against the old text.

use std::ops::Range;

/// A selection from `anchor` to `head`, the end the caret is at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sel {
    pub anchor: usize,
    pub head: usize,
}

impl Sel {
    pub fn caret(at: usize) -> Self {
        Self { anchor: at, head: at }
    }
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }
    pub fn empty(&self) -> bool {
        self.anchor == self.head
    }
    /// A selection over `r` that points the way this one does.
    pub fn like(&self, r: Range<usize>) -> Self {
        if self.head < self.anchor {
            Self { anchor: r.end, head: r.start }
        } else {
            Self { anchor: r.start, head: r.end }
        }
    }
}

/// What a command does: edits against the old text (disjoint) and the selections in the new text.
#[derive(Debug, PartialEq)]
pub struct Out {
    pub edits: Vec<(Range<usize>, String)>,
    pub sels: Vec<Sel>,
}
