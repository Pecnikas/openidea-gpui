//! Names a file declares and uses itself: Go to Declaration, usages, highlighting and Rename.

use crate::value::Span;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Names {
    pub name: String,
    /// `stage`, `variable`, `message`…
    pub kind: &'static str,
    pub declared: Vec<Span>,
    pub used: Vec<Span>,
}

impl Names {
    /// Every place of the name, in the order of the text.
    pub fn places(&self) -> Vec<Span> {
        let mut all: Vec<Span> = self.declared.iter().chain(&self.used).cloned().collect();
        all.sort_by_key(|s| s.start);
        all.dedup();
        all
    }
}

/// The name at `offset` and the place of it that is there.
pub fn at(all: Vec<Names>, offset: usize) -> Option<(Names, Span)> {
    all.into_iter().find_map(|names| {
        let span = names.places().into_iter().find(|s| s.start <= offset && offset <= s.end)?;
        Some((names, span))
    })
}
