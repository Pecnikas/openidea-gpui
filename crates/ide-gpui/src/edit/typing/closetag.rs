//! Closing tags typed by hand where the editor writes them too: `>` adds `</div>` after the caret and `</` is completed
//! to `</div>`, so whoever keeps typing `</div>` would get the tag, or a part of it, twice.

use crate::edit::actions::{Out, Sel};
use crate::edit::editor::DocView;
use gpui_kit::{Context, Window};
use std::ops::Range;

/// A closing tag added after the caret for the opening tag that ends at `open_to`.
#[derive(Clone, Debug, PartialEq)]
struct Added {
    open_to: usize,
    range: Range<usize>,
}

/// The end of a tag the editor has completed, and the part of it that it wrote: `div>` of `</div>`.
#[derive(Clone, Debug, PartialEq)]
struct Completed {
    to: usize,
    rest: String,
}

/// The closing tags the editor wrote in a document.
#[derive(Debug, Default)]
pub struct Written {
    added: Vec<Added>,
    completed: Option<Completed>,
    /// Those of an edit whose change event has not come yet.
    pending: (Option<Added>, Option<Completed>),
}

impl Written {
    /// `tag` goes in at `at`, right after its opening tag.
    pub fn adds(&mut self, at: usize, tag: &str) {
        self.pending.0 = Some(Added { open_to: at, range: at..at + tag.len() });
    }

    /// A tag that ends at `to` gets its last part, `rest`, written for it.
    pub fn completes(&mut self, to: usize, rest: &str) {
        self.pending.1 = Some(Completed { to, rest: rest.to_owned() });
    }

    /// Takes over what the edits just reported have written.
    pub fn settle(&mut self) {
        self.added.extend(self.pending.0.take());
        self.completed = self.pending.1.take().or(self.completed.take());
    }

    pub fn edited(&mut self, start: usize, old_end: usize, new_end: usize) {
        let map = |at: usize| at + new_end - old_end;
        self.added.retain_mut(|tag| {
            let r = &mut tag.range;
            // Its name may change with the opening tag's; without its first or last character it is another tag.
            if start <= r.start && old_end > r.start || start < r.end && old_end >= r.end {
                return false;
            }
            if old_end <= r.start {
                r.start = map(r.start);
            }
            if old_end < r.end {
                r.end = map(r.end);
            }
            if start < tag.open_to {
                tag.open_to = if old_end <= tag.open_to { map(tag.open_to) } else { start };
            }
            true
        });
        // Only what is typed right after the completed tag can repeat it.
        self.completed.take_if(|tag| start < tag.to || old_end > tag.to + tag.rest.len());
    }

    /// `ch`, typed at `caret`, ends the tag that has just been completed: what repeats it goes.
    fn finish(&self, text: &str, caret: usize, ch: char) -> Option<Out> {
        let tag = self.completed.as_ref()?;
        let typed = text.get(tag.to..caret)?;
        (tag.rest.strip_suffix(ch) == Some(typed))
            .then(|| Out { edits: vec![(tag.to..caret, String::new())], sels: vec![Sel::caret(tag.to)] })
    }

    /// `/` typed after a `<` with only space left before the tag added for that element goes past the added one, which
    /// is then a completed one.
    fn enter(&self, language: &str, text: &str, caret: usize) -> Option<(Out, Completed)> {
        let start = caret.checked_sub(1).filter(|at| text.get(*at..caret) == Some("<"))?;
        let tag = self.added.iter().filter(|t| t.range.start >= caret).min_by_key(|t| t.range.start)?;
        let blank = text.get(caret..tag.range.start)?.chars().all(|c| matches!(c, ' ' | '\t' | '\n'));
        // The added tag may close another element by now, as when an opening tag was pasted before it.
        let without = format!("{}{}", &text[..start], &text[caret..]);
        let moved = tag.range.start - 1..tag.range.end - 1;
        if !blank || !closes(language, &without, tag.open_to, start, moved) {
            return None;
        }
        // Of two lines, the one with the added tag stays: it has the indentation of the opening tag.
        let line = |at: usize| text[..at].rfind('\n').map_or(0, |i| i + 1);
        let (own, tags) = (line(caret), line(tag.range.start));
        let cut = if tags > own && text[own..start].trim().is_empty() { own..tags } else { start..tag.range.start };
        let to = tag.range.end - cut.len();
        let out = Out { edits: vec![(cut, String::new())], sels: vec![Sel::caret(to)] };
        Some((out, Completed { to, rest: text[tag.range.start + 2..tag.range.end].to_owned() }))
    }
}

/// Whether the closing tag at `tag` is that of the element whose opening tag ends at `open_to`, and no element at
/// `caret` inside it lacks one.
fn closes(language: &str, text: &str, open_to: usize, caret: usize, tag: Range<usize>) -> bool {
    if crate::lang::web::jsxtags::is_jsx(language) {
        crate::lang::web::jsxtags::closes(language, text, open_to, tag)
    } else {
        text.get(open_to..caret).is_some_and(crate::edit::typing::smartkeys::all_closed)
    }
}

/// `ch` typed in the editor; false leaves it to the usual typing.
pub(crate) fn key(view: &mut DocView, ch: char, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let known = match ch {
        '/' => !view.closing.added.is_empty(),
        '>' | '}' => view.closing.completed.is_some(),
        _ => false,
    };
    if !known || view.read_only || view.snippet.is_some() {
        return false;
    }
    let (text, caret) = {
        let s = view.state.read(cx);
        let sels = crate::edit::actions::selections(s);
        if sels.len() != 1 || sels[0].anchor != sels[0].head {
            return false;
        }
        (s.text().to_string(), sels[0].head)
    };
    let (out, completed) = if ch == '/' {
        match view.closing.enter(&view.language, &text, caret) {
            Some((out, completed)) => (out, Some(completed)),
            None => return false,
        }
    } else {
        match view.closing.finish(&text, caret, ch) {
            Some(out) => (out, None),
            None => return false,
        }
    };
    view.closing.pending.1 = completed;
    view.state.update(cx, |s, cx| {
        s.dismiss_completion_overlay(cx);
        crate::edit::actions::apply(s, out, window, cx)
    });
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn an_added_tag_follows_the_edits_around_and_in_its_name() {
        let mut w = Written::default();
        w.adds(5, "</div>");
        w.settle();
        // `a` typed between the tags, then the names changed, the later one first.
        w.edited(5, 5, 6);
        assert_eq!(w.added, [Added { open_to: 5, range: 6..12 }]);
        w.edited(8, 11, 12);
        w.edited(1, 4, 5);
        assert_eq!(w.added, [Added { open_to: 6, range: 7..14 }]);
        // Text after it is no part of it; its first character is.
        w.edited(14, 14, 20);
        assert_eq!(w.added, [Added { open_to: 6, range: 7..14 }]);
        w.edited(7, 8, 7);
        assert_eq!(w.added, []);
    }

    #[test]
    fn a_completed_tag_is_forgotten_with_an_edit_elsewhere() {
        for (edit, kept) in [((9, 9, 10), true), ((12, 12, 13), true), ((3, 3, 4), false), ((9, 20, 9), false)] {
            let mut w = Written::default();
            w.completes(9, "div>");
            w.settle();
            w.edited(edit.0, edit.1, edit.2);
            assert_eq!(w.completed.is_some(), kept, "{edit:?}");
        }
    }
}
