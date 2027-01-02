//! Review comment threads of a pull request in the diff tab: each thread stands beneath its line, in rows that the editor
//! keeps free, an outdated one (its line is gone from the diff) above the first line; a thread takes a reply, and the add
//! button beside a line, or a drag from it over several, starts a new comment there. Posting is up to the owner of the review (the Pull Requests window, or the plugin that opened the
//! diff), which hands the threads back once it has them.

use super::DiffTab;
use crate::ui::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::{DiffLinePosition, DiffSide};
use gpui_kit::component::input::{EditorState, Input, InputState, Spacer};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub struct ReviewComment {
    pub id: u64,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReviewThread {
    /// The id of the first comment, which replies answer.
    pub id: u64,
    /// Relative to the repository root, as the diff's file.
    pub path: String,
    /// One-based line of the current diff; none when the thread is outdated.
    pub line: Option<u32>,
    pub original_line: Option<u32>,
    pub side: DiffSide,
    /// The first line of a comment on several; `line` is the last.
    pub start: Option<u32>,
    /// It is about the whole file, and has no line.
    pub whole_file: bool,
    pub comments: Vec<ReviewComment>,
    pub can_reply: bool,
    pub can_resolve: bool,
    /// The user's own text, not posted anywhere yet: it can be changed and taken back.
    pub can_edit: bool,
    pub resolved: bool,
}

/// The review comments as threads: each reply joins the thread of the comment it answers, in order.
pub fn threads_of(comments: &[ide_github::PrReviewComment]) -> Vec<ReviewThread> {
    let mut threads: Vec<ReviewThread> = Vec::new();
    let mut root_of: HashMap<u64, u64> = HashMap::new();
    for c in comments {
        let comment = ReviewComment {
            id: c.id,
            author: c.author.clone(),
            body: c.body.clone(),
            created_at: c.created_at.clone(),
        };
        let root = c.in_reply_to.map(|r| root_of.get(&r).copied().unwrap_or(r));
        match root.and_then(|r| threads.iter_mut().find(|t| t.id == r)) {
            Some(thread) => {
                root_of.insert(c.id, thread.id);
                thread.comments.push(comment);
            }
            None => {
                root_of.insert(c.id, c.id);
                threads.push(ReviewThread {
                    id: c.id,
                    path: c.path.clone(),
                    line: c.line,
                    original_line: c.original_line,
                    side: if c.side.eq_ignore_ascii_case("LEFT") { DiffSide::Original } else { DiffSide::Modified },
                    start: c.start_line,
                    whole_file: c.whole_file,
                    comments: vec![comment],
                    can_reply: true,
                    can_resolve: false,
                    can_edit: false,
                    resolved: false,
                });
            }
        }
    }
    threads
}

/// What the review asks its owner to post.
#[derive(Clone, Debug, PartialEq)]
pub enum ReviewPost {
    Reply {
        to: u64,
        body: String,
    },
    /// On the lines from `start` to `line`.
    New {
        path: String,
        start: u32,
        line: u32,
        side: DiffSide,
        body: String,
    },
    Resolve {
        thread: u64,
        resolved: bool,
    },
    Edit {
        comment: u64,
        body: String,
    },
    Remove {
        comment: u64,
    },
}

pub type Poster = Rc<dyn Fn(ReviewPost, &mut App) -> Task<IdeResult<()>>>;

/// The rows a note takes until it was drawn once.
const ROWS_AT_FIRST: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum NoteKey {
    Thread(u64),
    Outdated,
    Draft,
}

/// The lines of an editor the pointer picks for a comment: where the button was pressed, and where it is now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Picked {
    editor: EntityId,
    from: Option<usize>,
    row: usize,
}

pub struct Review {
    threads: Vec<ReviewThread>,
    post: Poster,
    replies: HashMap<u64, Entity<InputState>>,
    draft: Option<Draft>,
    /// The comment being changed, with its field.
    editing: Option<(u64, Entity<InputState>)>,
    can_comment: bool,
    /// The thread Next and Previous Comment went to.
    visited: Option<u64>,
    posting: bool,
    error: Option<String>,
    /// How high each note is, as last drawn.
    heights: HashMap<NoteKey, Pixels>,
}

/// A new comment being written beneath a line.
struct Draft {
    at: DiffLinePosition,
    /// The first line it is about.
    start: u32,
    input: Option<Entity<InputState>>,
}

impl Review {
    pub fn threads(&self) -> &[ReviewThread] {
        &self.threads
    }

    pub fn draft(&self) -> Option<&DiffLinePosition> {
        self.draft.as_ref().map(|d| &d.at)
    }

    /// Whether lines take new comments.
    pub fn can_comment(&self) -> bool {
        self.can_comment
    }

    pub fn is_posting(&self) -> bool {
        self.posting
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// What one annotation shows, copied for the renderer.
#[derive(Clone)]
enum Note {
    Thread(ReviewThread, Option<Entity<InputState>>),
    Outdated(Vec<ReviewThread>),
    Draft(Option<Entity<InputState>>),
}

impl DiffTab {
    /// Shows `threads` in the diff and lets it post replies and new comments through `post`.
    pub fn set_review(&mut self, threads: Vec<ReviewThread>, post: Poster, cx: &mut Context<Self>) {
        self.review = Some(Review {
            threads,
            post,
            replies: HashMap::new(),
            draft: None,
            editing: None,
            can_comment: true,
            visited: None,
            posting: false,
            error: None,
            heights: HashMap::new(),
        });
        self.recollapse = true;
        cx.notify();
    }

    pub fn set_review_threads(&mut self, threads: Vec<ReviewThread>, cx: &mut Context<Self>) {
        if let Some(review) = self.review.as_mut() {
            review.replies.retain(|id, _| threads.iter().any(|t| t.id == *id));
            // The comment went into a message while it was being changed: what was written becomes a new one.
            if let Some((id, input)) = review.editing.take_if(|(id, _)| !threads.iter().any(|t| t.id == *id)) {
                let old = review.threads.iter().find(|t| t.id == id);
                let old = old.filter(|t| t.comments.first().is_none_or(|c| input.read(cx).value() != c.body));
                if let Some((old, line)) = old.and_then(|t| Some((t, t.line?)))
                    && review.draft.is_none()
                {
                    let at = DiffLinePosition::new(old.path.clone(), old.side, line as usize);
                    review.draft = Some(Draft { at, start: old.start.unwrap_or(line), input: Some(input) });
                }
            }
            review.threads = threads;
            self.recollapse = true;
            cx.notify();
        }
    }

    /// Whether lines take new comments.
    pub fn set_can_comment(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(review) = self.review.as_mut() {
            review.can_comment = on;
            cx.notify();
        }
    }

    /// Whether a comment or a reply was written and not posted.
    pub fn has_unsent_comment(&self, cx: &App) -> bool {
        let Some(review) = &self.review else { return false };
        let draft = review.draft.as_ref().and_then(|d| d.input.as_ref());
        if let Some((id, input)) = &review.editing
            && review.threads.iter().any(|t| t.id == *id && t.comments.iter().all(|c| input.read(cx).value() != c.body))
        {
            return true;
        }
        draft.into_iter().chain(review.replies.values()).any(|i| !i.read(cx).value().trim().is_empty())
    }

    /// Next Comment and Previous Comment: scrolls to the thread after or before the last one shown, round the end.
    pub fn show_comment(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(review) = self.review.as_mut() else { return };
        let mut threads: Vec<_> = review.threads.iter().filter_map(|t| Some((t.line?, t.id, t.side))).collect();
        threads.sort_by_key(|t| t.0);
        let last = threads.iter().position(|t| Some(t.1) == review.visited);
        let next = match (last, forward) {
            (None, true) => 0,
            (None, false) => threads.len().saturating_sub(1),
            (Some(i), true) => (i + 1) % threads.len(),
            (Some(i), false) => (i + threads.len() - 1) % threads.len(),
        };
        let Some((line, id, side)) = threads.get(next).copied() else { return };
        review.visited = Some(id);
        self.show_line(side, line as usize, cx);
        cx.notify();
    }

    pub fn set_resolved(&mut self, thread: u64, resolved: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.send(ReviewPost::Resolve { thread, resolved }, None, window, cx);
    }

    pub fn review(&self) -> Option<&Review> {
        self.review.as_ref()
    }

    /// Starts a new comment beneath `line`; its field appears with the next frame.
    pub fn start_comment(&mut self, line: DiffLinePosition, cx: &mut Context<Self>) {
        let start = line.line() as u32;
        self.start_comment_from(start, line, cx);
    }

    /// Starts a new comment on the lines from `start` to `at`. Text already written moves along.
    pub fn start_comment_from(&mut self, start: u32, at: DiffLinePosition, cx: &mut Context<Self>) {
        if let Some(review) = self.review.as_mut() {
            let written = review.draft.take().and_then(|d| d.input);
            let input = written.filter(|i| !i.read(cx).value().trim().is_empty());
            review.draft = Some(Draft { at, start, input });
            review.error = None;
            self.recollapse = true;
            cx.notify();
        }
    }

    pub fn cancel_comment(&mut self, cx: &mut Context<Self>) {
        if let Some(review) = self.review.as_mut() {
            review.draft = None;
            cx.notify();
        }
    }

    /// Changes the comment `id` in place.
    pub fn edit_comment(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.review.as_mut() else { return };
        let Some(body) = review.threads.iter().find(|t| t.id == id && t.can_edit).and_then(|t| t.comments.first())
        else {
            return;
        };
        let body = body.body.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(body));
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        review.editing = Some((id, input));
        review.error = None;
        cx.notify();
    }

    pub fn cancel_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(review) = self.review.as_mut() {
            review.editing = None;
            cx.notify();
        }
    }

    pub fn remove_comment(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.send(ReviewPost::Remove { comment: id }, None, window, cx);
    }

    /// The field of the new comment, or of the reply to `thread`.
    pub fn review_input(&self, thread: Option<u64>) -> Option<Entity<InputState>> {
        let review = self.review.as_ref()?;
        match thread {
            Some(id) => {
                let editing = review.editing.as_ref().filter(|(edited, _)| *edited == id).map(|(_, input)| input);
                editing.or_else(|| review.replies.get(&id)).cloned()
            }
            None => review.draft.as_ref().and_then(|d| d.input.clone()),
        }
    }

    /// Posts the reply to `thread` (or the new comment, for none) with the text of its field.
    pub fn post_review(&mut self, thread: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.review_input(thread) else { return };
        let body = input.read(cx).value().trim().to_owned();
        let Some(review) = self.review.as_ref().filter(|_| !body.is_empty()) else { return };
        let post = match (thread, &review.draft) {
            (Some(id), _) if review.editing.as_ref().is_some_and(|(edited, _)| *edited == id) => {
                ReviewPost::Edit { comment: id, body }
            }
            (Some(to), _) => ReviewPost::Reply { to, body },
            (None, Some(Draft { at, start, .. })) => ReviewPost::New {
                path: at.path().to_string(),
                start: *start,
                line: at.line() as u32,
                side: at.side(),
                body,
            },
            (None, None) => return,
        };
        self.send(post, Some(input), window, cx);
    }

    /// Hands `post` to the owner of the review; `input` is emptied once it is through.
    fn send(
        &mut self,
        post: ReviewPost,
        input: Option<Entity<InputState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(review) = self.review.as_mut().filter(|r| !r.posting) else { return };
        review.posting = true;
        review.error = None;
        let is_new = matches!(post, ReviewPost::New { .. });
        let edited = if let ReviewPost::Edit { comment, .. } = &post { Some(*comment) } else { None };
        let task = (review.post.clone())(post, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                let Some(review) = this.review.as_mut() else { return };
                review.posting = false;
                match result {
                    Ok(()) => {
                        if let Some(input) = input {
                            input.update(cx, |i, cx| i.set_value("", window, cx));
                        }
                        if is_new {
                            review.draft = None;
                        }
                        review.editing.take_if(|(id, _)| Some(*id) == edited);
                    }
                    Err(e) => review.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The notes of the shown file: the line each stands below (0-based), or none for what stands above the first line.
    fn notes(&self) -> Vec<(NoteKey, Option<(DiffSide, usize)>)> {
        let (Some(review), Some((old, new))) = (&self.review, &self.sides) else { return Vec::new() };
        let count = |text: &str| text.split_inclusive('\n').count();
        let lines = [count(old), count(new)];
        let there = |side: DiffSide, line: u32| {
            let line = (line as usize).checked_sub(1)?;
            (line < lines[super::merged::index(side)]).then_some((side, line))
        };
        let mut out = Vec::new();
        let mut outdated = false;
        for thread in review.threads.iter().filter(|t| t.path == self.rel) {
            match thread.line.and_then(|line| there(thread.side, line)) {
                Some(at) => out.push((NoteKey::Thread(thread.id), Some(at))),
                None => outdated = true,
            }
        }
        if let Some(draft) = review.draft.as_ref().filter(|d| d.at.path().as_str() == self.rel)
            && let Some(at) = there(draft.at.side(), draft.at.line() as u32)
        {
            out.push((NoteKey::Draft, Some(at)));
        }
        if outdated {
            out.insert(0, (NoteKey::Outdated, None));
        }
        out
    }

    /// The lines of the newer version that have a note, or are level with one: they are not collapsed.
    pub(super) fn noted_lines(&self) -> Vec<usize> {
        let at = self.notes().into_iter().filter_map(|(_, at)| at);
        at.map(|(side, line)| match side {
            DiffSide::Modified => line,
            DiffSide::Original => super::level(&self.hunks, line, false),
        })
        .collect()
    }

    fn rows_of_note(&self, key: NoteKey) -> usize {
        let height = self.review.as_ref().and_then(|r| r.heights.get(&key));
        let line = crate::shell::viewopts::code_line_height();
        height.map_or(ROWS_AT_FIRST, |h| (*h / line).ceil() as usize)
    }

    /// The rows kept free for the notes of a side, or of both in the unified viewer; `row` is the editor's row of a line.
    pub(super) fn note_rows(&self, only: Option<DiffSide>, row: &dyn Fn(DiffSide, usize) -> usize) -> Vec<Spacer> {
        self.notes()
            .into_iter()
            .filter(|(_, at)| only.is_none_or(|only| at.map_or(DiffSide::Modified, |(side, _)| side) == only))
            .map(|(key, at)| {
                let rows = self.rows_of_note(key);
                at.map_or(Spacer::above(0, rows), |(side, line)| Spacer::below(row(side, line), rows))
            })
            .collect()
    }

    /// The fields of the review: a reply for each thread, and the new comment, which takes the keyboard.
    fn make_fields(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(review) = self.review.as_mut() else { return };
        for thread in review.threads.iter().filter(|t| t.can_reply) {
            review.replies.entry(thread.id).or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder(crate::app::locale::text("Reply\u{2026}")))
            });
        }
        if let Some(Draft { input: input @ None, .. }) = review.draft.as_mut() {
            let field =
                cx.new(|cx| InputState::new(window, cx).placeholder(crate::app::locale::text("Add a comment\u{2026}")));
            let focus = field.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            *input = Some(field);
        }
    }

    fn note(&self, key: NoteKey) -> Option<Note> {
        let review = self.review.as_ref()?;
        Some(match key {
            NoteKey::Thread(id) => {
                let thread = review.threads.iter().find(|t| t.id == id)?;
                let editing = review.editing.as_ref().filter(|(edited, _)| *edited == id).map(|(_, input)| input);
                Note::Thread(thread.clone(), editing.or_else(|| review.replies.get(&id)).cloned())
            }
            NoteKey::Outdated => {
                let placed = self.notes();
                let shown = |t: &ReviewThread| placed.iter().any(|(key, _)| *key == NoteKey::Thread(t.id));
                let gone = review.threads.iter().filter(|t| t.path == self.rel && !shown(t));
                Note::Outdated(gone.cloned().collect())
            }
            NoteKey::Draft => Note::Draft(review.draft.as_ref()?.input.clone()),
        })
    }

    /// The notes that stand in the editor `state` of `side` (none: the unified viewer), and the button that adds one.
    pub(super) fn notes_over(
        &mut self,
        state: &Entity<EditorState>,
        side: Option<DiffSide>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.make_fields(window, cx);
        let Some(review) = &self.review else { return Vec::new() };
        let line = f32::from(crate::shell::viewopts::code_line_height());
        let places = self.unified_shown().map(|u| u.places.clone());
        let row = |at: (DiffSide, usize)| places.as_ref().map_or(at.1, |places| places.borrow().row_of(at.0, at.1));
        let s = state.read(cx);
        let (view, left) = (f32::from(s.input_bounds().size.height), s.text_origin_offset().unwrap_or_default());
        let inset = self.inset(state, cx);
        let mut out = Vec::new();
        // Notes below one line stand below each other, after the row of a collapsed part.
        let mut taken: HashMap<usize, usize> = HashMap::new();
        for spacer in self.collapsed_rows(|h| match side {
            Some(DiffSide::Original) => h.old.start,
            _ => row((DiffSide::Modified, h.new.start)),
        }) {
            *taken.entry(spacer.line()).or_default() += spacer.rows();
        }
        for (key, at) in self.notes() {
            if side.is_some_and(|side| at.map_or(DiffSide::Modified, |(own, _)| own) != side) {
                continue;
            }
            let rows = self.rows_of_note(key) as f32 * line;
            let top = match at {
                Some(at) => {
                    let row = row(at);
                    let before = taken.entry(row).or_default();
                    let top = super::panes::bottom_of(s, row) + inset + *before as f32 * line;
                    *before += self.rows_of_note(key);
                    top
                }
                None => super::panes::top_of(s, 0) + inset - rows,
            };
            if view > 0. && (top > view || top + rows < 0.) {
                continue;
            }
            let Some(note) = self.note(key) else { continue };
            let (me, measured) = (cx.entity().downgrade(), cx.entity().downgrade());
            let (posting, error) = (review.posting, review.error.clone());
            out.push((key, top, rows, note, me, measured, posting, error));
        }
        let mut drawn: Vec<AnyElement> = Vec::new();
        for (key, top, rows, note, me, measured, posting, error) in out {
            let measure = canvas(
                move |bounds, _, cx| {
                    let height = bounds.size.height;
                    let measured = measured.clone();
                    cx.defer(move |cx| {
                        measured.update(cx, |t, cx| t.note_drawn(key, height, cx)).ok();
                    });
                },
                |_, _, _, _| (),
            );
            let body = div()
                .relative()
                .child(render_note(&note, me, posting, error, cx))
                .child(measure.absolute().top_0().left_0().size_full());
            // All of its rows are its own: the colour of a change around it does not show between them.
            let place = div().absolute().top(px(top)).left(left).right_0().min_h(px(rows));
            drawn.push(place.bg(theme::code_background(cx)).block_mouse_except_scroll().child(body).into_any_element());
        }
        drawn.extend(self.add_button(state, side, cx));
        drawn
    }

    fn note_drawn(&mut self, key: NoteKey, height: Pixels, cx: &mut Context<Self>) {
        let Some(review) = self.review.as_mut() else { return };
        if review.heights.insert(key, height) != Some(height) {
            cx.notify();
        }
    }

    fn takes_comments(&self) -> bool {
        self.review.as_ref().is_some_and(|r| r.can_comment)
    }

    /// The version and the line (0-based) of a row in the editor of `side`.
    fn place_of(&self, side: Option<DiffSide>, row: usize) -> Option<(DiffSide, usize)> {
        let Some(side) = side else { return self.unified_shown()?.places.borrow().place(row) };
        let (old, new) = self.sides.as_ref()?;
        let text = if side == DiffSide::Original { old } else { new };
        (row < text.split_inclusive('\n').count()).then_some((side, row))
    }

    /// The pointer moved over an editor: the add button goes with it, and with the button down it picks lines.
    pub(super) fn hovered(
        &mut self,
        state: &Entity<EditorState>,
        side: Option<DiffSide>,
        e: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if !self.takes_comments() {
            return;
        }
        let row = state.read(cx).hit_test(e.position).filter(|hit| !hit.spacer).and_then(|hit| hit.row);
        let editor = state.entity_id();
        let held = self.picked.filter(|p| p.editor == editor && e.pressed_button == Some(MouseButton::Left));
        let from = held.and_then(|p| p.from);
        let now = match row.filter(|row| self.place_of(side, *row).is_some()) {
            Some(row) => Some(Picked { editor, from, row }),
            None => held,
        };
        if now != self.picked {
            self.picked = now;
            cx.notify();
        }
    }

    /// The button went up: the comment is about the lines it was drawn over, or about the selected ones around it.
    pub(super) fn lines_picked(&mut self, state: &Entity<EditorState>, side: Option<DiffSide>, cx: &mut Context<Self>) {
        let Some(Picked { from: Some(from), row, editor }) = self.picked else { return };
        self.picked = Some(Picked { editor, from: None, row });
        if editor != state.entity_id() {
            return cx.notify();
        }
        let (mut first, mut last) = (from.min(row), from.max(row));
        if first == last {
            let rows = selected_rows(state, cx);
            if rows.contains(&first) {
                (first, last) = (rows.start, rows.end - 1);
            }
        }
        self.comment_on_rows(side, first, last, cx);
    }

    fn comment_on_rows(&mut self, side: Option<DiffSide>, first: usize, last: usize, cx: &mut Context<Self>) {
        let (Some((from, start)), Some((to, line))) = (self.place_of(side, first), self.place_of(side, last)) else {
            return;
        };
        // Lines picked across both sides have no common numbering: the comment is about the last one.
        let start = if from == to { start } else { line };
        self.start_comment_from(start as u32 + 1, DiffLinePosition::new(self.rel.clone(), to, line + 1), cx);
    }

    /// Starts a comment on the line of the caret, or on the selected lines.
    pub fn comment_at_caret(&mut self, cx: &mut Context<Self>) {
        if !self.takes_comments() {
            return cx.propagate();
        }
        let Some(state) = self.front(cx) else { return };
        let side = self.shown().map(|p| if p.left.state == state { DiffSide::Original } else { DiffSide::Modified });
        let rows = selected_rows(&state, cx);
        self.comment_on_rows(side, rows.start, rows.end - 1, cx);
    }

    fn add_button(
        &self,
        state: &Entity<EditorState>,
        side: Option<DiffSide>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let Some(picked) = self.picked.filter(|p| p.editor == state.entity_id() && self.takes_comments()) else {
            return Vec::new();
        };
        let p = *theme::palette(cx);
        let s = state.read(cx);
        let line = f32::from(crate::shell::viewopts::code_line_height());
        let inset = self.inset(state, cx);
        let top = super::panes::top_of(s, picked.row) + inset;
        let drawn = picked.from.filter(|from| *from != picked.row).map(|from| {
            let (first, last) = (from.min(picked.row), from.max(picked.row));
            let (top, bottom) = (super::panes::top_of(s, first), super::panes::bottom_of(s, last));
            let band = div().absolute().left_0().right_0().top(px(top + inset)).h(px(bottom - top));
            band.bg(p.accent.opacity(0.12)).into_any_element()
        });
        let (released, outside) = (state.clone(), state.clone());
        let button = div()
            .absolute()
            .left(px(1.))
            .top(px(top + line / 2. - 10.))
            .child(
                crate::edit::find::icon_button("diff-add-comment", "plus", "Add Comment".into(), false, cx)
                    .debug_selector(|| "diff-add-comment".to_owned())
                    .bg(p.popup)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|t, _, _, cx| {
                            cx.stop_propagation();
                            if let Some(picked) = &mut t.picked {
                                picked.from = Some(picked.row);
                            }
                        }),
                    )
                    .on_mouse_up(MouseButton::Left, cx.listener(move |t, _, _, cx| t.lines_picked(&released, side, cx)))
                    .on_mouse_up_out(
                        MouseButton::Left,
                        cx.listener(move |t, _, _, cx| t.lines_picked(&outside, side, cx)),
                    ),
            )
            .into_any_element();
        drawn.into_iter().chain([button]).collect()
    }
}

/// The rows of the selection, or that of the caret. A selection that ends before the first character of a line does not
/// have that line.
pub(super) fn selected_rows(state: &Entity<EditorState>, cx: &App) -> std::ops::Range<usize> {
    use gpui_kit::component::input::RopeExt as _;
    let s = state.read(cx);
    let (range, text) = (s.selected_range(), s.text());
    let (first, last) = (text.offset_to_point(range.start), text.offset_to_point(range.end));
    let end = if last.column == 0 && last.row > first.row { last.row } else { last.row + 1 };
    first.row..end
}

/// The lines of a thread on several.
fn thread_lines(thread: &ReviewThread) -> Option<String> {
    let (from, to) = thread.start.zip(thread.line).filter(|(from, to)| from < to)?;
    Some(crate::app::locale::messages(
        "Lines {from}\u{2013}{to}",
        &[("from", &from.to_string()), ("to", &to.to_string())],
    ))
}

fn comment(c: &ReviewComment, p: &theme::Palette) -> Div {
    // A plugin gives a date to be shown as it is.
    let day = c.created_at.split_once('T').filter(|(day, _)| day.len() == 10).map_or(&*c.created_at, |d| d.0);
    let day = day.to_owned();
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(c.author.clone()))
                .child(div().text_color(p.fg_muted).child(day)),
        )
        .child(div().whitespace_normal().child(c.body.clone()))
}

fn field(
    key: String,
    input: Option<Entity<InputState>>,
    action: &'static str,
    thread: Option<u64>,
    me: WeakEntity<DiffTab>,
    posting: bool,
    cancel: bool,
) -> Div {
    let Some(input) = input else { return div() };
    let (post, submit) = (me.clone(), me.clone());
    div()
        .capture_key_down(move |e: &KeyDownEvent, window, cx| {
            let m = e.keystroke.modifiers;
            if e.keystroke.key == "enter" && m.secondary(cx) && !m.shift && !m.alt {
                cx.stop_propagation();
                submit.update(cx, |t, cx| t.post_review(thread, window, cx)).ok();
            }
        })
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .child(div().flex_1().debug_selector(move || format!("{key}-input")).child(Input::new(&input).small()))
        .child(
            Button::new(SharedString::from(format!("review-post-{}", thread.unwrap_or(0))))
                .small()
                .primary()
                .label(crate::app::locale::text(action))
                .disabled(posting)
                .on_click(move |_, window, cx| {
                    post.update(cx, |t, cx| t.post_review(thread, window, cx)).ok();
                }),
        )
        .when(cancel, |d| {
            d.child(Button::new("review-cancel").small().label(crate::app::locale::text("Cancel")).on_click(
                move |_, _, cx| {
                    me.update(cx, |t, cx| if thread.is_some() { t.cancel_edit(cx) } else { t.cancel_comment(cx) }).ok();
                },
            ))
        })
}

fn render_note(note: &Note, me: WeakEntity<DiffTab>, posting: bool, error: Option<String>, cx: &mut App) -> AnyElement {
    let p = *theme::palette(cx);
    let frame = |key: String| {
        let selector = key.clone();
        div()
            .debug_selector(move || selector.clone())
            .mx_2()
            .my_1()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border)
            .bg(p.island)
            .text_size(metrics::fs_ui())
            .font_family(theme::UI_FONT)
    };
    let error = |d: Div| d.children(error.clone().map(|e| div().text_color(p.danger).child(e)));
    match note {
        Note::Thread(thread, input) if thread.can_edit => {
            let (id, key) = (thread.id, format!("review-thread-{}", thread.id));
            if input.is_some() {
                return error(frame(key.clone()))
                    .child(field(key, input.clone(), "Save", Some(id), me, posting, true))
                    .into_any_element();
            }
            let (edit, remove) = (me.clone(), me);
            let button = |name: &'static str, label: &'static str| {
                Button::new(SharedString::from(format!("review-{name}-{id}")))
                    .small()
                    .ghost()
                    .label(crate::app::locale::text(label))
                    .disabled(posting)
            };
            error(frame(key).children(thread_lines(thread).map(|l| div().text_color(p.fg_muted).child(l))))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal()
                                .children(thread.comments.iter().map(|c| c.body.clone())),
                        )
                        .child(div().debug_selector(move || format!("review-edit-{id}")).child(
                            button("edit", "Edit").on_click(move |_, window, cx| {
                                edit.update(cx, |t, cx| t.edit_comment(id, window, cx)).ok();
                            }),
                        ))
                        .child(div().debug_selector(move || format!("review-remove-{id}")).child(
                            button("remove", "Remove").on_click(move |_, window, cx| {
                                remove.update(cx, |t, cx| t.remove_comment(id, window, cx)).ok();
                            }),
                        )),
                )
                .into_any_element()
        }
        Note::Thread(thread, input) => {
            let key = format!("review-thread-{}", thread.id);
            let (id, resolved) = (thread.id, thread.resolved);
            let lines = thread_lines(thread);
            let owner = me.clone();
            let resolve = thread.can_resolve.then(|| {
                let label = if resolved { "Unresolve" } else { "Resolve" };
                div().debug_selector(move || format!("review-resolve-{id}")).child(
                    Button::new(SharedString::from(format!("review-resolve-{id}")))
                        .small()
                        .ghost()
                        .label(crate::app::locale::text(label))
                        .disabled(posting)
                        .on_click(move |_, window, cx| {
                            owner.update(cx, |t, cx| t.set_resolved(id, !resolved, window, cx)).ok();
                        }),
                )
            });
            let reply = field(key.clone(), input.clone(), "Reply", Some(id), me, posting, false);
            error(
                frame(key)
                    .when(resolved, |d| d.opacity(0.75))
                    .children(lines.map(|l| div().text_color(p.fg_muted).child(l)))
                    .children(thread.comments.iter().map(|c| comment(c, &p))),
            )
            .child(div().flex().flex_row().items_center().gap_1().child(reply.flex_1()).children(resolve))
            .into_any_element()
        }
        Note::Outdated(threads) => frame("review-outdated".into())
            .children(threads.iter().map(|t| {
                let line = match t.original_line {
                    _ if t.whole_file => crate::app::locale::text("On the whole file").to_string(),
                    Some(l) => format!("Outdated, line {l}"),
                    None => "Outdated".into(),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_color(p.fg_muted).child(line))
                    .children(t.comments.iter().map(|c| comment(c, &p)))
            }))
            .into_any_element(),
        Note::Draft(input) => error(frame("review-draft".into()).child(field(
            "review-draft".into(),
            input.clone(),
            "Add Comment",
            None,
            me,
            posting,
            true,
        )))
        .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn c(id: u64, reply: Option<u64>, path: &str, line: Option<u32>, side: &str) -> ide_github::PrReviewComment {
        ide_github::PrReviewComment {
            id,
            in_reply_to: reply,
            path: path.into(),
            line,
            original_line: Some(3),
            start_line: None,
            whole_file: false,
            side: side.into(),
            body: format!("c{id}"),
            author: "alice".into(),
            created_at: "2024-01-01T00:00:00Z".into(),
            url: String::new(),
            diff_hunk: String::new(),
        }
    }

    #[test]
    fn replies_join_the_thread_they_answer() {
        let threads = threads_of(&[
            c(1, None, "a.txt", Some(2), "RIGHT"),
            c(2, None, "b.txt", None, "LEFT"),
            c(3, Some(1), "a.txt", Some(2), "RIGHT"),
            c(4, Some(3), "a.txt", Some(2), "RIGHT"),
        ]);
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].comments.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 3, 4], "a reply to a reply too");
        assert_eq!((threads[0].side, threads[0].line), (DiffSide::Modified, Some(2)));
        assert_eq!((threads[1].side, threads[1].line), (DiffSide::Original, None));
    }
}
