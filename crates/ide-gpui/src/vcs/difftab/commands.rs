//! The actions of the diff viewer, the menu of a side that is no document, and staging the selected lines.

use super::link::Link;
use super::{DiffSide, DiffTab, Hunk, Ignore, hunk_ranges, review};
use crate::code::lsp::{
    FindReferences, GotoImplementation, GotoSuperMethod, GotoTypeDeclaration, QuickDocumentation, ShowUsages,
};
use crate::shell::ctxmenu::{self, Entry};
use crate::ui::ctxpop;
use crate::ui::prompt::Level;
use gpui_kit::component::input::{Copy, GoToDefinition};
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_host::ops::vcs;
use std::ops::Range;
use std::rc::Rc;

actions!(
    difftab,
    [
        NextChange,
        PreviousChange,
        NextFile,
        PreviousFile,
        JumpToSource,
        /// Puts the text of the left side in place of the change at the caret.
        AcceptLeftSide,
        FocusOppositePane,
        ShowDiffOptions,
        /// Stages the selected lines, or unstages them where the diff shows what is staged.
        StageSelectedLines,
        /// Starts a review comment on the line of the caret or on the selected lines.
        CommentAtCaret,
    ]
);

/// `base` with only the chosen lines of its differences to `to` taken over: removed lines that `removed` accepts go,
/// added ones that `added` accepts come.
pub fn pick_lines(base: &str, to: &str, removed: impl Fn(usize) -> bool, added: impl Fn(usize) -> bool) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (base.split_inclusive('\n').collect(), to.split_inclusive('\n').collect());
    let mut out = String::new();
    let mut push = |line: &str| {
        // What was the last line of its text may not be it here.
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(line);
    };
    let mut at = 0;
    for h in hunk_ranges(base, to, Ignore::None) {
        a[at..h.old.start].iter().for_each(|line| push(line));
        // Of as many lines on either side each stands for the one beside it; else the kept ones come first.
        let steps = if h.old.len() == h.new.len() { h.old.len() } else { 1 };
        let part = |lines: &Range<usize>, n: usize| match steps {
            1 => lines.clone(),
            _ => lines.start + n..lines.start + n + 1,
        };
        for n in 0..steps {
            part(&h.old, n).filter(|i| !removed(*i)).for_each(|i| push(a[i]));
            part(&h.new, n).filter(|j| added(*j)).for_each(|j| push(b[j]));
        }
        at = h.old.end;
    }
    a[at..].iter().for_each(|line| push(line));
    out
}

/// The lines of both versions that a selection in one of them means: those selected, and in a change with as many
/// lines on either side the ones beside them; all of the other side when all of this one is selected.
fn meant(hunks: &[Hunk], side: DiffSide, selected: &Range<usize>) -> [Vec<usize>; 2] {
    let mut out = [Vec::new(), Vec::new()];
    for h in hunks {
        let (own, other, n) = match side {
            DiffSide::Original => (&h.old, &h.new, 0),
            DiffSide::Modified => (&h.new, &h.old, 1),
        };
        let lines: Vec<usize> = own.clone().filter(|line| selected.contains(line)).collect();
        if lines.is_empty() {
            continue;
        }
        if lines.len() == own.len() {
            out[1 - n].extend(other.clone());
        } else if own.len() == other.len() {
            out[1 - n].extend(lines.iter().map(|line| other.start + line - own.start));
        }
        out[n].extend(lines);
    }
    out
}

impl DiffTab {
    pub(super) fn commands<E: InteractiveElement>(d: E, cx: &mut Context<Self>) -> E {
        d.on_action(cx.listener(|t, _: &NextChange, _, cx| t.next_change(cx)))
            .on_action(cx.listener(|t, _: &PreviousChange, _, cx| t.previous_change(cx)))
            .on_action(cx.listener(|t, _: &NextFile, _, cx| t.next_file(cx)))
            .on_action(cx.listener(|t, _: &PreviousFile, _, cx| t.previous_file(cx)))
            .on_action(cx.listener(|t, _: &JumpToSource, window, cx| t.jump_to_source(window, cx)))
            .on_action(cx.listener(|t, _: &AcceptLeftSide, window, cx| t.accept_left(window, cx)))
            .on_action(cx.listener(|t, _: &FocusOppositePane, window, cx| t.focus_opposite(window, cx)))
            .on_action(cx.listener(|t, _: &StageSelectedLines, _, cx| t.stage_selected_lines(cx)))
            .on_action(cx.listener(|t, _: &CommentAtCaret, _, cx| t.comment_at_caret(cx)))
            .on_action(cx.listener(|t, _: &ShowDiffOptions, window, cx| {
                let at = t.editors_shown(cx).last().map(|s| s.read(cx).input_bounds().origin);
                t.options_at = Some(at.unwrap_or_else(|| window.mouse_position()));
                cx.notify();
            }))
    }

    /// The line of the working file that the caret is at, or the nearest one above it that the file has.
    fn source_line(&self, cx: &App) -> Option<u32> {
        let state = self.front(cx)?;
        let caret = state.read(cx).cursor_position();
        let Some(side) = self.side(&state) else { return Some(caret.line) };
        let (version, line) = side.places.borrow().place(caret.line as usize)?;
        let link = self.link.borrow();
        let of = |link: &Link| (0..=line).rev().find_map(|line| link.to_live(version, line));
        Some(of(&link).unwrap_or(0) as u32)
    }

    /// Opens the file at the line of the caret.
    fn jump_to_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (path, line) = (self.path.clone(), self.source_line(cx));
        let at = line.map(|line| ide_core::Pos::new(line, 0));
        self.workspace.update(cx, |w, cx| w.open_in_project(path, at, window, cx)).ok();
    }

    fn accept_left(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.doc().is_none() {
            return self.notice("The right side of this diff cannot be changed.", cx);
        }
        match self.change_at_caret(cx) {
            Some(k) => self.revert_change(k, self.diff_version(), window, cx),
            None => self.notice("No change at the caret.", cx),
        }
    }

    fn focus_opposite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(left), Some(right)) = (self.left().cloned(), self.right(cx)) else { return };
        let to = if left.read(cx).focus_handle(cx).is_focused(window) { right } else { left };
        let focus = to.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Stages (or unstages) the selected lines of the changes, or the line of the caret.
    pub fn stage_selected_lines(&mut self, cx: &mut Context<Self>) {
        let (Some(unstage), Some(sides), Some(state)) = (self.index_change(cx), self.sides.clone(), self.front(cx))
        else {
            return;
        };
        if !self.hunks_current() || self.loading {
            return;
        }
        if let Some(doc) = self.doc().map(|d| d.read(cx)) {
            if doc.is_dirty() {
                return self.notice("Save the file to stage a change: only saved text goes to the index.", cx);
            }
            if doc.text(cx) != sides.1 {
                return;
            }
        }
        let rows = review::selected_rows(&state, cx);
        let lines = match self.unified() {
            Some(_) => {
                let Some(side) = self.side(&state) else { return };
                let places = side.places.borrow();
                let of = |side: DiffSide| {
                    let own = rows.clone().filter_map(|row| places.place(row).filter(|at| at.0 == side));
                    own.map(|(_, line)| line).collect::<Vec<_>>()
                };
                [of(DiffSide::Original), of(DiffSide::Modified)]
            }
            None => {
                let left = self.left() == Some(&state);
                meant(&self.hunks, if left { DiffSide::Original } else { DiffSide::Modified }, &rows)
            }
        };
        let changed = self
            .hunks
            .iter()
            .any(|h| lines[0].iter().any(|l| h.old.contains(l)) || lines[1].iter().any(|l| h.new.contains(l)));
        if !changed {
            return self.notice("No changed line is selected.", cx);
        }
        self.change_index_lines(sides, lines, unstage, cx);
    }

    /// Takes lines of the difference between the two texts into the index, or out of it: `lines` are those of the old
    /// and of the new text. As with a whole change, the index has to hold the side the diff was made from.
    fn change_index_lines(
        &mut self,
        (base, to): (String, String),
        [removed, added]: [Vec<usize>; 2],
        unstage: bool,
        cx: &mut Context<Self>,
    ) {
        let path = self.path.clone();
        let task = self.git.read(cx).backend().call_trusted(cx, move |host, w| async move {
            let unavailable = |text: &str| ide_core::IdeError::new(ErrorKind::Unavailable, text);
            let staged = vcs::vcs_staged_text(&host, &w, path.clone()).await?;
            let staged = staged.ok_or_else(|| unavailable("The file is not in the index: stage the whole file"))?;
            let text = match unstage {
                false => (staged.text == base)
                    .then(|| pick_lines(&base, &to, |i| removed.contains(&i), |j| added.contains(&j))),
                // What is chosen goes back; the rest of the difference stays.
                true => (staged.text == to)
                    .then(|| pick_lines(&base, &to, |i| !removed.contains(&i), |j| !added.contains(&j))),
            };
            let text = text.ok_or_else(|| unavailable("The index changed: the diff was reloaded"))?;
            vcs::vcs_save_staged_text(&host, &w, path, staged.version, text).await.map(|_| ())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result
                    && let Ok(overlay) = this.workspace.update(cx, |w, _| w.overlay().clone())
                {
                    overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
                }
                this.git.update(cx, |g, cx| g.refresh(cx));
            })
            .ok();
        })
        .detach();
    }

    /// What the menu of a side that is no document offers.
    fn entries(&self, cx: &App) -> Vec<Entry> {
        let item = |label: &'static str, action: Box<dyn Action>, off: bool| Entry::Item(label.into(), action, off);
        let alone = self.chain.len() < 2;
        let mut out = vec![
            item("Copy", Box::new(Copy), false),
            Entry::Sep,
            item("Declaration or Usages", Box::new(GoToDefinition), false),
            item("Implementation(s)", Box::new(GotoImplementation), false),
            item("Type Declaration", Box::new(GotoTypeDeclaration), false),
            item("Super Method", Box::new(GotoSuperMethod), false),
            item("Find Usages", Box::new(FindReferences), false),
            item("Show Usages", Box::new(ShowUsages), false),
            item("Quick Documentation", Box::new(QuickDocumentation), false),
            Entry::Sep,
            item("Jump to Source", Box::new(JumpToSource), !self.path.is_absolute()),
            item("Next Difference", Box::new(NextChange), false),
            item("Previous Difference", Box::new(PreviousChange), false),
            item("Compare Next File", Box::new(NextFile), alone),
            item("Compare Previous File", Box::new(PreviousFile), alone),
        ];
        if let Some(unstage) = self.index_change(cx) {
            let label = if unstage { "Unstage Selected Lines" } else { "Stage Selected Lines" };
            out.extend([Entry::Sep, item(label, Box::new(StageSelectedLines), false)]);
        }
        if self.review().is_some_and(|r| r.can_comment()) {
            out.extend([Entry::Sep, item("Add Comment", Box::new(CommentAtCaret), false)]);
        }
        out
    }

    pub(super) fn menu_view(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.menu_at?;
        let focus = self.front(cx)?.read(cx).focus_handle(cx);
        let mut actions: Vec<Box<dyn Action>> = Vec::new();
        let list = ctxmenu::rows(self.entries(cx), window, &focus, &mut actions);
        let (actions, me) = (Rc::new(actions), cx.weak_entity());
        let closing = me.clone();
        let pick = move |id: usize| -> ctxpop::Pick {
            let (actions, me, focus) = (actions.clone(), me.clone(), focus.clone());
            Box::new(move |_, window, cx| {
                me.update(cx, |t, cx| {
                    t.menu_at = None;
                    cx.notify();
                })
                .ok();
                let Some(action) = actions.get(id).map(|a| a.boxed_clone()) else { return };
                let focus = focus.clone();
                window.defer(cx, move |window, cx| {
                    window.focus(&focus, cx);
                    window.dispatch_action(action, cx);
                });
            })
        };
        let close = move |_: &mut Window, cx: &mut App| {
            closing
                .update(cx, |t, cx| {
                    t.menu_at = None;
                    cx.notify();
                })
                .ok();
        };
        Some(ctxpop::menu("diff-menu", at, &list, pick, close, cx).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const BASE: &str = "a\nb\nc\nd\n";
    const TO: &str = "a\nB\nC\nd\ne\n";

    fn staged(side: DiffSide, lines: Range<usize>) -> String {
        let hunks = hunk_ranges(BASE, TO, Ignore::None);
        let [removed, added] = meant(&hunks, side, &lines);
        pick_lines(BASE, TO, |i| removed.contains(&i), |j| added.contains(&j))
    }

    #[test]
    fn only_the_selected_lines_of_a_change_are_taken() {
        assert_eq!(staged(DiffSide::Modified, 1..2), "a\nB\nc\nd\n", "one of two, in its place");
        assert_eq!(staged(DiffSide::Modified, 1..3), "a\nB\nC\nd\n");
        assert_eq!(staged(DiffSide::Modified, 4..5), "a\nb\nc\nd\ne\n");
        assert_eq!(staged(DiffSide::Original, 1..3), "a\nB\nC\nd\n", "from the other side");
        assert_eq!(staged(DiffSide::Modified, 0..1), BASE, "no change there");
        assert_eq!(pick_lines("a", "a\nb", |_| true, |_| true), "a\nb");
    }
}
