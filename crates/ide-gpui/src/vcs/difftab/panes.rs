//! The editors of a diff. Side by side: the older version on the left, read-only, and on the right a second view of the
//! file's own document when that side is the file on disk, else the newer version. Unified: both in one editor. Line
//! marks show the changes, a strip beside or between the editors has their buttons, and blank rows keep the sides level.

use super::leveling::{self, Heights};
use super::side::{Shown, Side};
use super::{DiffSide, DiffTab, Hunk, level, link};
use crate::edit::editor::{DocView, EditorArea};
use crate::edit::paint::lens;
use crate::ui::theme;
use gpui_kit::component::diff::DiffMode;
use gpui_kit::component::input::{
    EditorState, GutterColumn, GutterDecoration, InputHitArea, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle, RopeExt as _, Spacer,
};
use gpui_kit::*;
use std::ops::Range;
use std::time::Duration;

const DEBOUNCE: Duration = Duration::from_millis(150);
pub(super) const STRIP: f32 = 44.;
/// How much of its colour the background of a changed line takes.
pub(super) const FILL: f32 = 0.22;
/// Lines above the one a jump goes to.
const ABOVE: usize = 3;

pub(super) enum Right {
    Live(Entity<DocView>),
    Side(Box<Side>),
}

pub(super) struct Panes {
    pub left: Side,
    pub right: Right,
    right_fill: RangeDecorationCollection,
    _subs: Vec<Subscription>,
}

impl Panes {
    pub fn right_state(&self, cx: &App) -> Entity<EditorState> {
        match &self.right {
            Right::Live(doc) => doc.read(cx).state.clone(),
            Right::Side(side) => side.state.clone(),
        }
    }

    pub fn live(&self) -> Option<&Entity<DocView>> {
        match &self.right {
            Right::Live(doc) => Some(doc),
            Right::Side(_) => None,
        }
    }
}

/// The unified viewer.
pub(super) struct Unified {
    pub side: Side,
    _sub: Subscription,
}

/// What the blank rows were last worked out from: the diff and the rows of both editors.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Leveled {
    version: u64,
    maps: [usize; 2],
    own: [Vec<Spacer>; 2],
}

/// The byte offset every line of `text` starts at, and the end of the text.
pub(super) fn starts(text: &str) -> Vec<usize> {
    let mut v = vec![0];
    v.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    v.push(text.len());
    v
}

fn lh() -> f64 {
    f64::from(f32::from(crate::shell::viewopts::code_line_height()))
}

/// The display row a buffer line starts at: folded lines and wrapped rows above it count.
fn row_of(state: &EditorState, line: usize) -> usize {
    let map = state.display_map();
    if line >= state.text().lines_len() { map.display_row_count() } else { map.buffer_line_to_display_row(line) }
}

/// The buffer line on the first row on screen at scroll offset `y`, and how far into that row the offset is.
pub(crate) fn line_at(state: &EditorState, y: f64) -> (usize, f64) {
    let row = (-y / lh()).max(0.);
    let map = state.display_map();
    let last = map.display_row_count().saturating_sub(1);
    (map.display_row_to_buffer_line((row.floor() as usize).min(last)), row.fract())
}

/// The scroll offset that puts `line` (and `frac` of its row) at the top.
pub(crate) fn y_of(state: &EditorState, line: usize, frac: f64) -> f64 {
    -((row_of(state, line) as f64 + frac) * lh())
}

/// Where the row of an editor's line is below the top of the editor.
pub(super) fn top_of(state: &EditorState, line: usize) -> f32 {
    (row_of(state, line) as f64 * lh() + state.scroll_y_f64()) as f32
}

/// Where the last row of an editor's line ends.
pub(super) fn bottom_of(state: &EditorState, line: usize) -> f32 {
    let map = state.display_map();
    let end = map.buffer_line_to_display_row_range(line).map_or_else(|| row_of(state, line) + 1, |rows| rows.end);
    (end as f64 * lh() + state.scroll_y_f64()) as f32
}

pub(super) fn span(starts: &[usize], lines: &Range<usize>) -> Range<usize> {
    let at = |l: usize| starts[l.min(starts.len() - 1)];
    at(lines.start)..at(lines.end)
}

fn hunk_color(h: &Hunk, p: &theme::Palette) -> Hsla {
    if h.old.is_empty() {
        p.gutter_added
    } else if h.new.is_empty() {
        p.gutter_deleted
    } else {
        p.gutter_modified
    }
}

fn scroll_line_to_top(state: &Entity<EditorState>, line: usize, cx: &mut App) {
    super::collapse::reveal(state, line, cx);
    let y = y_of(state.read(cx), line.saturating_sub(ABOVE), 0.);
    state.update(cx, |s, cx| s.set_scroll_y_f64(y, cx));
}

impl DiffTab {
    /// The editors, once they are mounted and the viewer is side by side.
    pub(super) fn shown(&self) -> Option<&Panes> {
        self.panes.as_ref().filter(|_| self.mode == DiffMode::Split)
    }

    pub(super) fn unified_shown(&self) -> Option<&Side> {
        self.unified.as_ref().filter(|_| self.mode == DiffMode::Unified).map(|u| &u.side)
    }

    /// The document the right side edits, while the side-by-side editors are shown.
    pub fn doc(&self) -> Option<&Entity<DocView>> {
        self.shown().and_then(Panes::live)
    }

    /// The read-only editor of the left side, while the side-by-side editors are shown.
    pub fn left(&self) -> Option<&Entity<EditorState>> {
        self.shown().map(|p| &p.left.state)
    }

    /// The editor of the right side, while the side-by-side editors are shown.
    pub fn right(&self, cx: &App) -> Option<Entity<EditorState>> {
        self.shown().map(|p| p.right_state(cx))
    }

    /// The editor of the unified viewer, while it is shown.
    pub fn unified(&self) -> Option<&Entity<EditorState>> {
        self.unified_shown().map(|s| &s.state)
    }

    /// The side `state` belongs to, when it is no document.
    pub fn side(&self, state: &Entity<EditorState>) -> Option<&Side> {
        let right = self.panes.as_ref().and_then(|p| match &p.right {
            Right::Side(side) => Some(&**side),
            Right::Live(_) => None,
        });
        let left = self.panes.as_ref().map(|p| &p.left);
        let three = self.three_sides.iter().flat_map(|t| &t.sides);
        let own = [left, right, self.unified.as_ref().map(|u| &u.side)].into_iter().flatten();
        own.chain(three).find(|s| s.state == *state)
    }

    pub(super) fn side_of(&mut self, state: &Entity<EditorState>) -> Option<&mut Side> {
        let (left, right) = match &mut self.panes {
            Some(Panes { left, right: Right::Side(right), .. }) => (Some(left), Some(&mut **right)),
            Some(Panes { left, .. }) => (Some(left), None),
            None => (None, None),
        };
        let three = self.three_sides.iter_mut().flat_map(|t| &mut t.sides);
        let own = [left, right, self.unified.as_mut().map(|u| &mut u.side)].into_iter().flatten();
        own.chain(three).find(|s| s.state == *state)
    }

    /// The editors on screen.
    pub(super) fn editors_shown(&self, cx: &App) -> Vec<Entity<EditorState>> {
        if let Some(three) = self.three_editors() {
            return three.to_vec();
        }
        match (self.unified(), self.shown()) {
            (Some(unified), _) => vec![unified.clone()],
            (None, Some(p)) => vec![p.left.state.clone(), p.right_state(cx)],
            (None, None) => Vec::new(),
        }
    }

    /// The side with the keyboard, when it is no document.
    pub(super) fn focused_side(&self, window: &Window, cx: &App) -> Option<&Side> {
        let on = |state: &Entity<EditorState>| state.read(cx).focus_handle(cx).is_focused(window);
        let state = self.editors_shown(cx).into_iter().find(|s| on(s))?;
        self.side(&state)
    }

    /// The editor whose caret F7 and the commands on a change start from: the one with the keyboard, else the one that
    /// had it last, else that of the newer version.
    pub(super) fn front(&self, cx: &App) -> Option<Entity<EditorState>> {
        let shown = self.editors_shown(cx);
        shown.iter().find(|s| Some(s.entity_id()) == self.last_focus).or(shown.last()).cloned()
    }

    /// The caret of the diff as the status bar shows it: in the editor with the keyboard, or that had it last.
    pub fn caret(&self, cx: &App) -> Option<(usize, usize)> {
        let state = self.front(cx)?;
        let s = state.read(cx);
        let at = s.cursor_position();
        let line = match self.side(&state) {
            Some(side) => side.places.borrow().place(at.line as usize).map_or(at.line as usize, |(_, line)| line),
            None => at.line as usize,
        };
        Some((line + 1, at.character as usize + 1))
    }

    /// The ranges coloured in the left and in the right editor: the changed lines, then their changed words.
    pub fn fills(&self, cx: &App) -> Option<[Vec<Range<usize>>; 2]> {
        self.shown().map(|p| [p.left.fill.get_ranges(cx), p.right_fill.get_ranges(cx)])
    }

    /// The braces marked in the left editor.
    pub fn left_braces(&self, cx: &App) -> Vec<Range<usize>> {
        self.shown().map(|p| p.left.braces(cx)).unwrap_or_default()
    }

    /// The lines of `side` on screen that are not empty.
    pub fn painted_lines(&self, side: DiffSide, cx: &App) -> Vec<String> {
        let of = |state: &Entity<EditorState>, wanted: &dyn Fn(usize) -> bool| {
            let s = state.read(cx);
            let (rows, map, text) = (s.visible_row_range().unwrap_or_default(), s.display_map(), s.text());
            (rows.start..rows.end.min(text.lines_len()))
                .filter(|row| !map.is_buffer_line_hidden(*row) && wanted(*row))
                .map(|row| text.slice(text.line_start_offset(row)..text.line_end_offset(row)).to_string())
                .filter(|line| !line.is_empty())
                .collect()
        };
        if let Some(u) = self.unified_shown() {
            let places = u.places.borrow();
            let Some(merged) = places.merged() else { return Vec::new() };
            let n = super::merged::index(side);
            return of(&u.state, &|row| merged.rows.get(row).is_some_and(|lines| lines[n].is_some()));
        }
        let Some(p) = self.shown() else { return Vec::new() };
        let (state, lines) = match (side, &self.sides) {
            (DiffSide::Original, Some((old, _))) => (p.left.state.clone(), old.split_inclusive('\n').count()),
            (DiffSide::Modified, Some((_, new))) => (p.right_state(cx), new.split_inclusive('\n').count()),
            _ => return Vec::new(),
        };
        of(&state, &|row| row < lines)
    }

    pub fn hunks(&self) -> &[Hunk] {
        &self.hunks
    }

    /// Whether the right side is the text on disk now.
    fn right_is_disk(&self) -> bool {
        if let Some(hist) = &self.history {
            return hist.selection.is_none()
                && hist.extra.is_empty()
                && hist.note.is_none()
                && !self.reverts_a_deleted_file();
        }
        match &self.revs {
            Some((_, to)) => self.fixed.is_none() && to == super::WORKING_TREE,
            None => self.staging != super::Staging::Staged,
        }
    }

    /// Whether the right side is the file on disk, so it can be typed into.
    pub fn editable(&self) -> bool {
        self.right_is_disk()
            && self.three.is_none()
            && self.review.is_none()
            && (self.remote || self.path.is_file())
            && !super::is_image(&self.path)
    }

    pub(super) fn stop_editing(&mut self, cx: &mut Context<Self>) {
        if let Some(editors) = self.editors.clone() {
            let me = cx.entity();
            editors.update(cx, |a, cx| a.set_diff_doc(&me, None, cx));
        }
        self.panes = None;
        self.unified = None;
        self.hidden.clear();
        self.claim = None;
        self.opening = false;
        self.sibling_wait = false;
        self.edit_subs.clear();
        self.debounce = None;
        self.leveled = None;
    }

    /// Opens the file's document behind the tabs, then a second view of it for the right pane.
    pub(super) fn begin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let Some(editors) = self.workspace.update(cx, |w, cx| w.open_doc_behind(path, window, cx)).ok() else {
            self.opening = false;
            return;
        };
        self.edit_subs
            .push(cx.observe_in(&editors, window, |this, editors, window, cx| this.attach(editors, window, cx)));
        self.attach(editors, window, cx);
    }

    fn live(&self) -> Option<&Entity<DocView>> {
        self.panes.as_ref().and_then(Panes::live)
    }

    /// The text of the document on the right side, which may be ahead of the one on disk.
    pub(super) fn live_text(&self, cx: &App) -> Option<String> {
        self.live().map(|doc| doc.read(cx).text(cx))
    }

    fn attach(&mut self, editors: Entity<EditorArea>, window: &mut Window, cx: &mut Context<Self>) {
        if self.live().is_some() || self.sibling_wait || self.sides.is_none() || !self.opening {
            return;
        }
        let path = self.path.clone();
        let Some(tab) = editors.read(cx).tabs().iter().find(|t| t.read(cx).path == path).cloned() else { return };
        if self.claim.is_none() {
            self.claim = Some(editors.update(cx, |a, _| a.claim_doc(&tab)));
            self.edit_subs.push(cx.observe_in(&tab, window, move |this, _, window, cx| {
                if let Some(editors) = this.editors.clone() {
                    this.attach(editors, window, cx);
                }
            }));
        }
        self.editors = Some(editors.clone());
        self.sibling_wait = true;
        let Some(claim) = self.claim.clone() else { return };
        let task = editors.update(cx, |a, cx| a.diff_sibling(tab.clone(), &claim, window, cx));
        cx.spawn_in(window, async move |this, cx| {
            let view = task.await;
            this.update_in(cx, |this, window, cx| {
                this.sibling_wait = false;
                if let Some(view) = view
                    && this.opening
                    && view.read(cx).path == this.path
                {
                    this.mount_live(view, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn new_side(&self, shown: Shown, window: &mut Window, cx: &mut Context<Self>) -> Side {
        let backend = self.git.read(cx).backend().clone();
        let probe = match &shown {
            Shown::Version(_, text) => *text,
            Shown::Both(_, new, _) => *new,
        };
        let language = backend.host.languages.detect(&self.path, Some(probe));
        Side::new(shown, &self.path, &language.0, &self.link, &backend, window, cx)
    }

    /// The two read-only sides; the left one of them stays when the document comes.
    fn mount_sides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((old, new)) = self.sides.clone() else { return };
        let left = self.new_side(Shown::Version(DiffSide::Original, &old), window, cx);
        let right = self.new_side(Shown::Version(DiffSide::Modified, &new), window, cx);
        let right_fill = right.fill.clone();
        let subs = vec![cx.observe(&left.state, Self::pane_moved), cx.observe(&right.state, Self::pane_moved)];
        self.panes = Some(Panes { left, right: Right::Side(Box::new(right)), right_fill, _subs: subs });
        self.mounted(window, cx);
    }

    fn mount_live(&mut self, right: Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((base, _)) = self.sides.clone() else { return };
        let state = right.read(cx).state.clone();
        // What was read while the document opened stays in place.
        let before = self.panes.take();
        let y = before.as_ref().map(|p| p.right_state(cx).read(cx).scroll_y_f64());
        let left = match before {
            Some(p) => p.left,
            None => self.new_side(Shown::Version(DiffSide::Original, &base), window, cx),
        };
        let right_fill = state.update(cx, |s, cx| {
            if let Some(y) = y {
                s.set_scroll_y_f64(y, cx);
            }
            s.create_range_decorations_collection(Vec::new(), cx)
        });
        self.seen_edits = right.read(cx).edit_count();
        let subs =
            vec![cx.observe(&left.state, Self::pane_moved), cx.observe(&right, |this, _, cx| this.right_changed(cx))];
        if let Some(editors) = self.editors.clone() {
            let (me, doc) = (cx.entity(), (self.mode == DiffMode::Split).then(|| right.clone()));
            editors.update(cx, |a, cx| a.set_diff_doc(&me, doc, cx));
        }
        self.panes = Some(Panes { left, right: Right::Live(right), right_fill, _subs: subs });
        self.mounted(window, cx);
        self.rebuild_from_doc(cx);
    }

    fn mounted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The left side goes where the right one is.
        let left = self.panes.as_ref().map_or(0., |p| p.left.state.read(cx).target_scroll_y_f64());
        self.last_scroll = (left, f64::INFINITY);
        (self.drive, self.leveled) = (None, None);
        self.synced = self.version;
        self.apply_options(window, cx);
        self.hidden.clear();
        self.collapse(true, cx);
        self.decorate(cx);
        cx.notify();
    }

    /// Whether the editors that stay are there and know their size: an offset given before that is lost.
    pub(super) fn laid_out(&self, cx: &App) -> bool {
        let shown = self.editors_shown(cx);
        let waits = self.mode == DiffMode::Split && self.live().is_none() && self.editable();
        !waits && !shown.is_empty() && shown.iter().all(|s| s.read(cx).visible_row_range().is_some())
    }

    fn mount_unified(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((old, new)), hunks) = (self.sides.clone(), self.hunks.clone()) else { return };
        let side = self.new_side(Shown::Both(&old, &new, &hunks), window, cx);
        let sub = cx.observe(&side.state, |_, _, cx| cx.notify());
        self.unified = Some(Unified { side, _sub: sub });
        self.mounted(window, cx);
    }

    /// Mounts the editors of the viewer that is asked for and gives them the texts of the last diff.
    pub(super) fn prepare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.images.is_none() && self.three.is_none();
        if !text || self.sides.is_none() || !self.hunks_current() {
            return;
        }
        if !self.changed && self.panes.is_none() && self.unified.is_none() {
            return;
        }
        match self.mode {
            DiffMode::Split if self.panes.is_none() => self.mount_sides(window, cx),
            DiffMode::Unified if self.unified.is_none() => self.mount_unified(window, cx),
            _ => {}
        }
        if self.mode == DiffMode::Split && !self.opening && self.live().is_none() && self.editable() && self.changed {
            self.opening = true;
            cx.defer_in(window, |this, window, cx| this.begin_edit(window, cx));
        }
        if self.linked_for.as_ref() != Some(&self.path) {
            cx.defer_in(window, |this, window, cx| this.open_link(window, cx));
        }
        if self.synced != self.version {
            self.synced = self.version;
            self.show_texts(window, cx);
            self.collapse(false, cx);
            self.decorate(cx);
            self.map_link(cx);
        } else if std::mem::take(&mut self.recollapse) {
            self.collapse(false, cx);
        }
        for state in self.editors_shown(cx) {
            if state.read(cx).focus_handle(cx).is_focused(window) {
                self.last_focus = Some(state.entity_id());
            }
        }
        let look = self.look(cx);
        let link = self.link.clone();
        for state in self.editors_shown(cx) {
            if let Some(side) = self.side_of(&state) {
                side.tick(look, &link, cx);
            }
        }
        self.follow_folds(cx);
        self.level_sides(cx);
        if self.reveal.is_some() {
            if self.laid_out(cx) {
                // Not within this frame, whose editors are being drawn.
                cx.defer_in(window, |this, _, cx| {
                    if let Some((side, line)) = this.reveal.take() {
                        this.show_line(side, line, cx);
                    }
                });
            } else {
                cx.on_next_frame(window, |_, _, cx| cx.notify());
            }
        }
    }

    pub(super) fn look(&self, cx: &App) -> crate::edit::paint::rainbow::Look {
        crate::edit::paint::rainbow::Look::of(&self.git.read(cx).backend().effective())
    }

    /// Gives the editors that are no documents the texts of the diff that landed.
    fn show_texts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((old, new)), path) = (self.sides.clone(), self.path.clone()) else { return };
        if let Some(p) = &mut self.panes {
            p.left.show(Shown::Version(DiffSide::Original, &old), &path, window, cx);
            if let Right::Side(right) = &mut p.right {
                right.show(Shown::Version(DiffSide::Modified, &new), &path, window, cx);
            }
        }
        if let Some(u) = &mut self.unified {
            u.side.show(Shown::Both(&old, &new, &self.hunks), &path, window, cx);
        }
    }

    /// Long lines and whitespace of the editors follow the options of the diff, not those of the editor.
    pub(super) fn apply_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = [self.options.soft_wrap, self.options.whitespaces];
        let sides = self.panes.as_ref().map(|p| [p.left.state.clone(), p.right_state(cx)]);
        for state in sides.into_iter().flatten().chain(self.unified.as_ref().map(|u| u.side.state.clone())) {
            crate::shell::viewopts::own(&state, shown, window, cx);
        }
    }

    fn pane_moved(&mut self, _: Entity<EditorState>, cx: &mut Context<Self>) {
        self.scrolled(cx);
        cx.notify();
    }

    fn right_changed(&mut self, cx: &mut Context<Self>) {
        self.scrolled(cx);
        let Some(n) = self.live().map(|doc| doc.read(cx).edit_count()) else { return };
        if n != self.seen_edits {
            self.seen_edits = n;
            self.debounce = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DEBOUNCE).await;
                this.update(cx, |this, cx| this.rebuild_from_doc(cx)).ok();
            }));
        }
        cx.notify();
    }

    /// Diffs the text the document holds now against the other side; a newer edit drops what is still running.
    pub(super) fn rebuild_from_doc(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self.live_text(cx) else { return };
        self.rebuild_with(Some(text), None, cx);
    }

    /// The offset of the other side for a scroll offset of one: the same while both have the same rows, else where the
    /// line level with the first one on screen is.
    fn beside(&self, from: &EditorState, to: &EditorState, y: f64, to_old: bool) -> f64 {
        if from.display_map().display_row_count() == to.display_map().display_row_count() {
            return y;
        }
        let (line, frac) = line_at(from, y);
        y_of(to, level(&self.hunks, line, to_old), frac)
    }

    /// A pane scrolled for real (not the cursor blinking, nor the other pane settling on the line we sent it to):
    /// the other follows to the line that is level with the first line on screen.
    fn scrolled(&mut self, cx: &mut Context<Self>) {
        let Some(p) = self.shown() else { return };
        let (left, right) = (p.left.state.clone(), p.right_state(cx));
        let (l, r) = (left.read(cx).target_scroll_y_f64(), right.read(cx).target_scroll_y_f64());
        let (mut moved_l, mut moved_r) = ((l - self.last_scroll.0).abs() > 0.5, (r - self.last_scroll.1).abs() > 0.5);
        if let Some((to_left, target)) = self.drive {
            let (v, last, moved) =
                if to_left { (l, self.last_scroll.0, moved_l) } else { (r, self.last_scroll.1, moved_r) };
            let pane = if to_left { &left } else { &right };
            if moved && (v - target).abs() <= 0.5 && (pane.read(cx).scroll_y_f64() - target).abs() > 0.5 {
                // Only asked to go there: the end of a shorter text may stop it on the way, which is no scroll of its own.
                if to_left {
                    moved_l = false;
                } else {
                    moved_r = false;
                }
            } else if moved {
                if v >= last.min(target) - 0.5 && v <= last.max(target) + 0.5 {
                    if to_left {
                        (self.last_scroll.0, moved_l) = (v, false);
                    } else {
                        (self.last_scroll.1, moved_r) = (v, false);
                    }
                    if (v - target).abs() <= 0.5 {
                        self.drive = None;
                    }
                } else {
                    self.drive = None;
                }
            }
        }
        if !self.options.sync_scroll {
            (self.last_scroll, self.drive) = ((l, r), None);
            return;
        }
        if moved_l {
            let y = self.beside(left.read(cx), right.read(cx), l, false);
            self.last_scroll.0 = l;
            self.drive = Some((false, y));
            right.update(cx, |s, cx| s.set_scroll_y_f64(y, cx));
        } else if moved_r {
            let y = self.beside(right.read(cx), left.read(cx), r, true);
            self.last_scroll.1 = r;
            self.drive = Some((true, y));
            left.update(cx, |s, cx| s.set_scroll_y_f64(y, cx));
        }
    }

    /// Keeps blank rows in the editors: for what stands between the lines, and for the side that is shorter.
    fn level_sides(&mut self, cx: &mut Context<Self>) {
        if let Some(u) = self.unified_shown() {
            let places = u.places.clone();
            let row = |side, line| places.borrow().row_of(side, line);
            let mut own = self.collapsed_rows(|h| row(DiffSide::Modified, h.new.start));
            u.chipless.replace(own.iter().map(Spacer::line).collect());
            own.extend(self.note_rows(None, &row));
            u.keep(own, cx);
            return;
        }
        let Some(p) = self.shown() else { return };
        let right = p.right_state(cx);
        let line = |_, line| line;
        let mut own = [self.collapsed_rows(|h| h.old.start), self.collapsed_rows(|h| h.new.start)];
        let folds = |k: usize| own[k].iter().map(Spacer::line).collect();
        p.left.chipless.replace(folds(0));
        match &p.right {
            Right::Live(doc) => doc.read(cx).lens.chipless.replace(folds(1)),
            Right::Side(side) => side.chipless.replace(folds(1)),
        };
        own[0].extend(self.note_rows(Some(DiffSide::Original), &line));
        own[1].extend(self.note_rows(Some(DiffSide::Modified), &line));
        let mut all = own.clone();
        if let Some(doc) = p.live() {
            all[1].extend(lens::own_spacers(doc.read(cx), cx));
        }
        let maps = [&p.left.state, &right].map(|s| s.read(cx).display_map().version());
        let now = Leveled { version: self.version, maps, own: all };
        // Until the next diff lands, the changes on screen may not fit the text that is typed.
        let stale = p.live().is_some() && self.loading;
        if stale || self.leveled.as_ref() == Some(&now) {
            return;
        }
        let pads = {
            let (l, r) = (p.left.state.read(cx).display_map(), right.read(cx).display_map());
            let plain = |map: &gpui_kit::component::input::DisplayMap| {
                map.wrap_row_count() == map.buffer_line_count() && map.folded_ranges().is_empty()
            };
            let count = |text: &str| text.split_inclusive('\n').count();
            let (old, new) = self.sides.as_ref().map_or((0, 0), |(old, new)| (count(old), count(new)));
            let rows_l = |n: usize| l.visible_wrap_row_count_for_buffer_line(n);
            let rows_r = |n: usize| r.visible_wrap_row_count_for_buffer_line(n);
            leveling::pads(
                &self.hunks,
                &Heights::new(&rows_l, plain(l), old, &now.own[0]),
                &Heights::new(&rows_r, plain(r), new, &now.own[1]),
            )
        };
        let [pads_l, pads_r] = pads;
        let [mut left, mut kept] = own;
        left.extend(pads_l);
        kept.extend(pads_r);
        p.left.keep(left, cx);
        match &p.right {
            Right::Side(side) => {
                side.keep(kept, cx);
            }
            Right::Live(doc) => {
                let slot = doc.read(cx).lens.kept.clone();
                if *slot.borrow() != kept {
                    *slot.borrow_mut() = kept;
                    right.update(cx, |s, cx| s.refresh_spacers(cx));
                }
            }
        }
        self.leveled = Some(now);
    }

    /// Puts `line` of the file (0-based) near the top of the editors.
    pub(super) fn scroll_to(&mut self, side: DiffSide, line: usize, cx: &mut Context<Self>) {
        if let Some(u) = self.unified_shown() {
            let (state, row) = (u.state.clone(), u.places.borrow().row_of(side, line));
            return scroll_line_to_top(&state, row, cx);
        }
        let Some(p) = self.shown() else { return };
        let (left, right) = (p.left.state.clone(), p.right_state(cx));
        let to = match side {
            DiffSide::Modified => line,
            DiffSide::Original => level(&self.hunks, line, false),
        };
        super::collapse::reveal(&left, level(&self.hunks, to, true), cx);
        scroll_line_to_top(&right, to, cx);
        if !self.options.sync_scroll {
            scroll_line_to_top(&left, level(&self.hunks, to, true), cx);
        }
    }

    /// The rows of the changes in the editor `state`.
    fn change_rows(&self, state: &Entity<EditorState>, cx: &App) -> Vec<usize> {
        let last = state.read(cx).text().lines_len().saturating_sub(1);
        let left = self.shown().is_some_and(|p| p.left.state == *state);
        let places = self.unified_shown().map(|u| u.places.borrow());
        let row = |h: &Hunk| match &places {
            Some(places) if h.old.is_empty() => places.row_of(DiffSide::Modified, h.new.start),
            Some(places) => places.row_of(DiffSide::Original, h.old.start),
            None if left => h.old.start,
            None => h.new.start,
        };
        self.hunks.iter().map(|h| row(h).min(last)).collect()
    }

    /// The change after or before the caret; the first one before any jump, when the caret is still at the start.
    fn neighbour(&self, forward: bool, cx: &App) -> Option<(Entity<EditorState>, usize, usize)> {
        let state = self.front(cx)?;
        let caret = state.read(cx).cursor_position().line as usize;
        let rows = self.change_rows(&state, cx);
        let fresh = !self.jumped && caret == 0;
        let k = match forward {
            true => rows.iter().position(|row| *row > caret || fresh),
            false => rows.iter().rposition(|row| *row < caret),
        }?;
        Some((state, k, rows[k]))
    }

    /// Whether there is a change that way from the caret.
    pub fn has_change(&self, forward: bool, cx: &App) -> bool {
        self.neighbour(forward, cx).is_some()
    }

    /// Puts the caret at the next or the previous change; from the last one it goes round.
    pub(super) fn jump(&mut self, forward: bool, cx: &mut Context<Self>) {
        let found = self.neighbour(forward, cx).or_else(|| {
            let state = self.front(cx)?;
            let rows = self.change_rows(&state, cx);
            let k = if forward { 0 } else { rows.len().checked_sub(1)? };
            Some((state, k, *rows.get(k)?))
        });
        let Some((state, k, row)) = found else { return };
        self.jumped = true;
        self.put_caret(&state, row, cx);
        let Some(h) = self.hunks.get(k).cloned() else { return };
        let (side, line) =
            if h.new.is_empty() { (DiffSide::Original, h.old.start) } else { (DiffSide::Modified, h.new.start) };
        self.scroll_to(side, line, cx);
    }

    fn put_caret(&mut self, state: &Entity<EditorState>, row: usize, cx: &mut Context<Self>) {
        super::collapse::reveal(state, row, cx);
        state.update(cx, |s, cx| {
            let at = s.text().line_start_offset(row);
            s.set_selected_range(at..at, cx);
        });
    }

    /// Goes to the declaration at `at` of the newer version of file `file` of the change.
    pub(super) fn reveal_declaration(
        &mut self,
        file: usize,
        at: ide_core::Pos,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.target = Some(at);
        if file != self.at {
            self.show_file(file, cx);
        }
        self.go_to_target(window, cx);
    }

    /// Puts the caret at the place asked for, once the file it is in is there.
    pub(super) fn go_to_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading || self.synced != self.version || !self.hunks_current() {
            return;
        }
        let Some(state) = self.editors_shown(cx).last().cloned() else { return };
        let Some(at) = self.target.take() else { return };
        let row = match self.side(&state) {
            Some(side) => side.places.borrow().row_of(DiffSide::Modified, at.line as usize),
            None => at.line as usize,
        };
        super::collapse::reveal(&state, row, cx);
        let focus = state.update(cx, |s, cx| {
            let at = crate::code::lsp::offset_of(s.text(), ide_core::Pos::new(row as u32, at.col));
            s.set_selected_range(at..at, cx);
            s.focus_handle(cx)
        });
        window.focus(&focus, cx);
        self.scroll_to(DiffSide::Modified, at.line as usize, cx);
    }

    /// The change the caret is in or beside, for the commands that act on one.
    pub(super) fn change_at_caret(&self, cx: &App) -> Option<usize> {
        let state = self.front(cx)?;
        let caret = state.read(cx).cursor_position().line as usize;
        let left = self.shown().is_some_and(|p| p.left.state == state);
        let (side, line) = match self.side(&state) {
            Some(side) => side.places.borrow().place(caret)?,
            None => (DiffSide::Modified, caret),
        };
        let side = if left { DiffSide::Original } else { side };
        self.hunks.iter().position(|h| {
            let lines = if side == DiffSide::Original { &h.old } else { &h.new };
            lines.contains(&line) || (lines.is_empty() && lines.start == line)
        })
    }

    /// Puts the text of the left side in place of change `k` in the right editor, as one edit Undo takes back.
    /// `version` is the diff the button was drawn with: when it changed since, the hunk may be another one.
    pub fn revert_change(&mut self, k: usize, version: u64, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(doc), Some((old, new)), Some(hunk)) = (self.doc().cloned(), &self.sides, self.hunks.get(k)) else {
            return;
        };
        let current = doc.read(cx).text(cx) == *new && version == self.version;
        if !current || !self.hunks_current() {
            return self.notice("The diff changed before the click: the file was left as it is.", cx);
        }
        let mut range = span(&starts(new), &hunk.new);
        let mut text = old[span(&starts(old), &hunk.old)].to_owned();
        // A side that ends without a line break: the break before the last line comes or goes with it.
        if range.end == new.len() && range.start > 0 && !range.is_empty() && text.is_empty() && !old.ends_with('\n') {
            range.start -= 1;
        } else if range.start == new.len() && !new.is_empty() && !new.ends_with('\n') && !text.is_empty() {
            text.insert(0, '\n');
        }
        doc.update(cx, |d, cx| {
            if d.read_only {
                return;
            }
            d.state.update(cx, |s, cx| {
                s.set_selected_range(range, cx);
                s.replace(text, window, cx);
            });
        });
    }

    /// Colours the changed lines and words of the editors and marks the lines in the gutter of those that are no
    /// documents; a document has the marks of its own changes there.
    pub(super) fn decorate(&mut self, cx: &mut Context<Self>) {
        let Some((old, new)) = &self.sides else { return };
        let pal = *theme::palette(cx);
        let (os, ns) = (starts(old), starts(new));
        let fill = |range: Range<usize>, color: Hsla| {
            RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(color.opacity(FILL))
        };
        let hunks = &self.hunks;
        // The words lie on the colour of their lines.
        let words = |ranges: &[Range<usize>]| -> Vec<RangeDecoration> {
            ranges.iter().map(|r| fill(r.clone(), pal.gutter_modified)).collect()
        };
        if let Some(u) = &self.unified {
            let places = u.side.places.borrow();
            let Some(merged) = places.merged() else { return };
            let marks = |side: DiffSide, ranges: &[Range<usize>], color: Hsla| {
                let own = ranges.iter().filter_map(|r| {
                    let start = merged.of_side(side, r.start)?;
                    Some(fill(start..start + r.len(), color))
                });
                own.collect::<Vec<_>>()
            };
            let mut all = marks(DiffSide::Original, &self.word_marks.0, pal.gutter_deleted);
            all.extend(marks(DiffSide::Modified, &self.word_marks.1, pal.gutter_added));
            drop(places);
            u.side.fill.set(all, cx);
        }
        let Some(p) = &self.panes else { return };
        p.left.fill.set(
            hunks
                .iter()
                .filter(|h| !h.old.is_empty())
                .map(|h| fill(span(&os, &h.old), hunk_color(h, &pal)))
                .chain(words(&self.word_marks.0))
                .collect(),
            cx,
        );
        let bars = |starts: &[usize], lines: fn(&Hunk) -> &Range<usize>| -> Vec<GutterDecoration> {
            let shown = hunks.iter().filter(|h| !lines(h).is_empty());
            shown.map(|h| GutterDecoration::new(span(starts, lines(h))).with_color(hunk_color(h, &pal))).collect()
        };
        p.left.gutter.set(bars(&os, |h| &h.old), cx);
        let current = match &p.right {
            Right::Live(doc) => doc.read(cx).text(cx) == *new,
            Right::Side(side) => {
                side.gutter.set(bars(&ns, |h| &h.new), cx);
                true
            }
        };
        p.right_fill.set(
            hunks
                .iter()
                .filter(|h| current && !h.new.is_empty())
                .map(|h| fill(span(&ns, &h.new), hunk_color(h, &pal)))
                .chain(words(if current { &self.word_marks.1 } else { &[] }))
                .collect(),
            cx,
        );
    }

    /// How far below the top of its frame the rows of an editor start: its padding, and the bars a document has above.
    pub(super) fn inset(&self, state: &Entity<EditorState>, cx: &App) -> f32 {
        let top = self.frames.borrow().get(&state.entity_id()).copied();
        top.map_or(0., |top| f32::from(state.read(cx).input_bounds().origin.y - top))
    }

    /// Notes where the frame of an editor is, for what is laid over its rows.
    fn mark_frame(&self, state: &Entity<EditorState>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (frames, id, me) = (self.frames.clone(), state.entity_id(), cx.weak_entity());
        canvas(
            move |bounds, _, cx| {
                if frames.borrow_mut().insert(id, bounds.top()) != Some(bounds.top()) {
                    cx.defer(move |cx| {
                        me.update(cx, |_, cx| cx.notify()).ok();
                    });
                }
            },
            |_, _, _, _| (),
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }

    /// The button that stages or unstages change `k`.
    fn stage_button(&self, k: usize, unstage: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let version = self.version;
        let tip = if unstage { "Unstage Change" } else { "Stage Change" };
        crate::edit::find::icon_button("diff-stage", if unstage { "minus" } else { "plus" }, tip.into(), false, cx)
            .debug_selector(move || format!("diff-stage-{k}"))
            .on_click(cx.listener(move |t, _, _, cx| t.stage_change(k, version, cx)))
    }

    /// An editor of the diff with what lies over it: the collapsed parts, the comments and the button that adds one.
    fn framed(
        &mut self,
        name: &'static str,
        state: &Entity<EditorState>,
        side: Option<DiffSide>,
        body: AnyElement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let places = self.unified_shown().map(|u| u.places.clone());
        let rows: Vec<(usize, f32, usize)> = {
            let s = state.read(cx);
            let of = |h: &super::collapse::Hidden| match (&places, side) {
                (Some(places), _) => places.borrow().row_of(DiffSide::Modified, h.new.start),
                (None, Some(DiffSide::Original)) => h.old.start,
                _ => h.new.start,
            };
            let hidden = self.hidden.iter().enumerate();
            let inset = self.inset(state, cx);
            hidden.map(|(k, h)| (k, bottom_of(s, of(h) - 1) + inset, h.new.len())).collect()
        };
        let height = crate::shell::viewopts::code_line_height();
        let collapsed = rows.into_iter().map(|(k, top, count)| {
            let text = crate::app::locale::message("{count} unchanged lines", "count", &count.to_string());
            div()
                .id(("diff-collapsed", k))
                .debug_selector(move || format!("{name}-collapsed-{k}"))
                .absolute()
                .top(px(top))
                .left_0()
                .right_0()
                .h(height)
                .flex()
                .items_center()
                .justify_center()
                .bg(p.hover)
                .text_color(p.fg_muted)
                .text_size(theme::metrics::fs_small())
                .font_family(theme::UI_FONT)
                .cursor_pointer()
                .block_mouse_except_scroll()
                .hover(|d| d.text_color(p.fg))
                .on_click(cx.listener(move |t, _, _, cx| t.expand(k, cx)))
                .child(text)
        });
        let collapsed: Vec<_> = collapsed.collect();
        let notes = self.notes_over(state, side, window, cx);
        let (down, moved) = (state.clone(), state.clone());
        div()
            .debug_selector(move || name.to_owned())
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .capture_any_mouse_down(cx.listener(move |t, e: &MouseDownEvent, window, cx| {
                t.pressed(&down, e, window, cx);
            }))
            .on_mouse_move(cx.listener(move |t, e: &MouseMoveEvent, _, cx| t.hovered(&moved, side, e, cx)))
            .child(body)
            .child(self.mark_frame(state, cx))
            .children(collapsed)
            .children(notes)
            .into_any_element()
    }

    /// A press in an editor that is no document: the arrows of the gutter lead to implementations, the right button
    /// opens the menu.
    pub(super) fn pressed(
        &mut self,
        state: &Entity<EditorState>,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(side) = self.side(state) else { return };
        let Some(hit) = state.read(cx).hit_test(e.position) else { return };
        match (e.button, hit.area) {
            (MouseButton::Left, InputHitArea::Gutter { column: Some(GutterColumn::Icons), .. }) => {
                let slot = state.read(cx).gutter_icon_slot_at(e.position);
                if let (Some(row), Some(slot)) = (hit.row, slot)
                    && link::Arrows::click(&self.link, &side.places, row, slot, cx)
                {
                    cx.stop_propagation();
                }
            }
            (MouseButton::Right, InputHitArea::Text { offset, .. }) => {
                cx.stop_propagation();
                let focus = state.update(cx, |s, cx| {
                    if !s.selected_range().contains(&offset) && s.selected_range().end != offset {
                        s.set_selected_range(offset..offset, cx);
                    }
                    s.clear_hover_state(cx);
                    s.focus_handle(cx)
                });
                window.focus(&focus, cx);
                self.menu_at = Some(e.position);
                cx.notify();
            }
            _ => {}
        }
    }

    /// The rows with an arrow to implementations (`true`) or to what is overridden, in an editor that is no document.
    pub fn arrows(&self, state: &Entity<EditorState>, cx: &App) -> Vec<(usize, bool)> {
        self.side(state).map_or_else(Vec::new, |side| link::Arrows::rows(&self.link, &side.places, cx))
    }

    /// Whether the document that answers for the sides is there and compared with them.
    pub fn is_linked(&self) -> bool {
        let link = self.link.borrow();
        link.doc.is_some() && link.edits.is_some()
    }

    /// The editors of the viewer that is chosen; `None` while they are not there.
    pub(super) fn panes_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.prepare(window, cx);
        if self.target.is_some() {
            cx.defer_in(window, |t, window, cx| t.go_to_target(window, cx));
        }
        match self.mode {
            DiffMode::Unified => self.unified_view(window, cx),
            _ => self.split_view(window, cx),
        }
    }

    fn split_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.shown()?;
        let pal = *theme::palette(cx);
        let lh = lh() as f32;
        let (left, right) = (p.left.state.clone(), p.right_state(cx));
        let (lstate, rstate) = (left.read(cx), right.read(cx));
        let insets = [&left, &right].map(|state| self.inset(state, cx));
        // The rows of the lines of a change; one without lines is a seam between two of them.
        let ends = |state: &EditorState, lines: &Range<usize>| match lines.is_empty() {
            true if lines.start == 0 => (top_of(state, 0), top_of(state, 0)),
            true => (bottom_of(state, lines.start - 1), bottom_of(state, lines.start - 1)),
            false => (top_of(state, lines.start), bottom_of(state, lines.end - 1)),
        };
        let rows: Vec<_> = self
            .hunks
            .iter()
            .map(|h| {
                let ((a0, a1), (c0, c1)) = (ends(lstate, &h.old), ends(rstate, &h.new));
                (a0 + insets[0], a1 + insets[0], c0 + insets[1], c1 + insets[1])
            })
            .collect();
        let unstage = self.index_change(cx).filter(|_| self.hunks_current());
        let version = self.version;
        let revertible = self.hunks_current() && p.live().is_some_and(|doc| !doc.read(cx).read_only);
        let mut bands = Vec::new();
        let mut buttons = Vec::new();
        for (k, (a0, a1, c0, c1)) in rows.into_iter().enumerate() {
            let color = hunk_color(&self.hunks[k], &pal);
            bands.push((a0, a1.max(a0 + 1.), c0, c1.max(c0 + 1.), color.opacity(0.35)));
            if revertible {
                buttons.push(
                    div()
                        .id(("diff-revert-at", k))
                        .absolute()
                        .top(px(a0 + (a1 - a0).max(lh) / 2. - 10.))
                        .left(px(1.))
                        .child(
                            crate::edit::find::icon_button(
                                "diff-revert",
                                "chevron-right",
                                "Revert Change".into(),
                                false,
                                cx,
                            )
                            .debug_selector(move || format!("diff-revert-{k}"))
                            .on_click(cx.listener(move |t, _, window, cx| t.revert_change(k, version, window, cx))),
                        ),
                );
            }
            if let Some(unstage) = unstage {
                buttons.push(
                    div()
                        .id(("diff-stage-at", k))
                        .absolute()
                        .top(px(c0 + (c1 - c0).max(lh) / 2. - 10.))
                        .left(px(STRIP - 21.))
                        .child(self.stage_button(k, unstage, cx)),
                );
            }
        }
        let strip = div()
            .relative()
            .flex_none()
            .w(px(STRIP))
            .h_full()
            .overflow_hidden()
            .bg(crate::ui::theme::code_background(cx))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        for (a0, a1, c0, c1, color) in bands {
                            let mut path = PathBuilder::fill();
                            path.move_to(point(bounds.left(), bounds.top() + px(a0)));
                            path.line_to(point(bounds.right(), bounds.top() + px(c0)));
                            path.line_to(point(bounds.right(), bounds.top() + px(c1)));
                            path.line_to(point(bounds.left(), bounds.top() + px(a1)));
                            path.close();
                            if let Ok(path) = path.build() {
                                window.paint_path(path, color);
                            }
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(buttons);
        let p = self.shown()?;
        let left_body = p.left.view(cx).into_any_element();
        let right_body = match &p.right {
            Right::Live(doc) => doc.clone().into_any_element(),
            Right::Side(side) => side.view(cx).into_any_element(),
        };
        let left = self.framed("diff-left", &left, Some(DiffSide::Original), left_body, window, cx);
        let right = self.framed("diff-editor", &right, Some(DiffSide::Modified), right_body, window, cx);
        Some(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_row()
                .child(left)
                .child(strip)
                .child(right)
                .into_any_element(),
        )
    }

    /// One editor, with the numbers of the old lines and the buttons of the changes left of it.
    fn unified_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let side = self.unified_shown()?;
        let (state, places) = (side.state.clone(), side.places.clone());
        let p = *theme::palette(cx);
        let body = side.view(cx).into_any_element();
        let unstage = self.index_change(cx).filter(|_| self.hunks_current());
        let lines = self.sides.as_ref().map_or(0, |(old, _)| old.split_inclusive('\n').count());
        let (font, _) = theme::code_font();
        let size = crate::shell::viewopts::code_size() - px(1.);
        // A digit of a code font is at most this wide.
        let digits = lines.max(1).to_string().len().max(3) as f32;
        let button = if unstage.is_some() { 22. } else { 4. };
        let width = button + digits * f32::from(size) * 0.65 + 6.;
        let buttons: Vec<_> = match unstage {
            Some(unstage) => {
                let rows = self.change_rows(&state, cx);
                let inset = self.inset(&state, cx);
                let tops: Vec<f32> = rows.iter().map(|row| top_of(state.read(cx), *row) + inset).collect();
                let lh = lh() as f32;
                let at = |(k, top): (usize, f32)| {
                    div().absolute().left(px(1.)).top(px(top + lh / 2. - 10.)).child(self.stage_button(k, unstage, cx))
                };
                tops.into_iter().enumerate().map(at).collect()
            }
            None => Vec::new(),
        };
        let painted = state.clone();
        let numbers = canvas(
            |_, _, _| (),
            move |bounds, _, window, cx| {
                let s = painted.read(cx);
                let Some(visible) = s.visible_row_range() else { return };
                let places = places.borrow();
                let Some(merged) = places.merged() else { return };
                let current = s.cursor_position().line as usize;
                let column = s.gutter_column_span(GutterColumn::LineNumbers);
                let lh = s.line_height().unwrap_or(theme::metrics::LH_CODE);
                let mut out = Vec::new();
                for row in visible {
                    let (Some(lines), Some(at)) = (merged.rows.get(row), s.row_bounds(row)) else { continue };
                    let color = if row == current { p.line_number_current } else { p.line_number };
                    if let Some(old) = lines[0] {
                        out.push((old + 1, bounds.right() - px(6.), at.origin.y, color));
                    }
                    if let (Some(new), Some((x, width))) = (lines[1], column) {
                        out.push((new + 1, x + width, at.origin.y, color));
                    }
                }
                let area = s.input_bounds();
                let mask = Bounds::from_corners(point(bounds.left(), area.top()), area.bottom_right());
                window.with_content_mask(Some(ContentMask { bounds: mask }), |window| {
                    for (number, right, y, color) in out {
                        let text = number.to_string();
                        let run = TextRun {
                            len: text.len(),
                            font: Font { family: font.clone(), ..Font::default() },
                            color,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        };
                        let line = window.text_system().shape_line(text.into(), size, &[run], None);
                        let x = right - line.width;
                        line.paint(point(x, y), lh, TextAlign::Left, None, window, cx).ok();
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let strip = div()
            .relative()
            .flex_none()
            .w(px(width))
            .h_full()
            .bg(theme::code_background(cx))
            .child(div().absolute().top_0().left_0().size_full().overflow_hidden().children(buttons));
        let editor = self.framed("diff-unified-editor", &state, None, body, window, cx);
        // The numbers are painted after the editor, whose gutter they stand in too.
        let numbers = div().absolute().top_0().left_0().h_full().w(px(width)).child(numbers);
        Some(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_row()
                .child(strip)
                .child(editor)
                .child(numbers)
                .into_any_element(),
        )
    }
}
