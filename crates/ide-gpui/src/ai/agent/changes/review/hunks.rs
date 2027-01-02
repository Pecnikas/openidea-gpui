//! The edits waiting in one editor's file, moved along with its text until the next answer.

use super::{End, MOVED_ON, Queue, QueueEvent, WORKING, paint, sentence};
use crate::edit::editor::{DocView, HostText};
use crate::edit::paint::decor;
use crate::ui::prompt::Level;
use gpui_kit::component::input::{
    EditorState, LineDecoration, LineDecorationProvider, OverviewRulerDecoration, OverviewRulerDecorationCollection,
    OverviewRulerLane, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, Rope, RopeExt as _, Spacer,
};
use gpui_kit::*;
use ide_agent::review::{AgentReviewHunks, AgentReviewKeep, AgentReviewLines};
use ide_host::ops;
use ide_vcs::LineHunk;
use std::cell::RefCell;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// As for the Git markers: an answer is asked for once typing pauses.
const AFTER_EDIT: Duration = Duration::from_millis(300);
const SOON: Duration = Duration::from_millis(30);

/// One edit of the agent, or of its neighbours the user changed, against the text before the agent.
pub struct Edit {
    /// As the backend answered: Keep and the comparison of Undo name it by these.
    pub(super) hunk: LineHunk,
    pub(super) new_text: String,
    /// Bytes of the current text; equal where lines were only removed.
    pub(super) from: usize,
    pub(super) to: usize,
    /// The first and last line in the current text.
    pub(super) rows: (usize, usize),
    /// A deletion after the last line: its removed lines stand below that line.
    pub(super) below: bool,
    /// The changed words of the removed text.
    pub(super) old_words: Vec<Range<usize>>,
    /// Bytes from the edit's start to its first changed word, where a move lands.
    word: usize,
    /// The visual row after each removed line.
    pub(super) ends: Vec<usize>,
}

impl Edit {
    fn new(hunk: LineHunk, text: &Rope) -> Self {
        let rows = text.lines_len();
        let start = hunk.start as usize;
        let at = |row: usize| if row < rows { text.line_start_offset(row) } else { text.len() };
        let (from, to) = (at(start), at(start + hunk.lines as usize));
        let new_text = text.slice(from..to).to_string();
        let (old_words, new_words) = match hunk.old_text.is_empty() || new_text.is_empty() {
            true => Default::default(),
            false => crate::vcs::difftab::changed_words(&hunk.old_text, &new_text),
        };
        let word = new_words.first().map_or(0, |w| {
            let blank = new_text[w.clone()].len() - new_text[w.clone()].trim_start().len();
            w.start + blank.min(w.len())
        });
        let ends = (1..=removed(&hunk.old_text).count()).collect();
        let mut edit = Self { below: start >= rows, hunk, new_text, from, to, rows: (0, 0), old_words, word, ends };
        edit.settle(text);
        edit
    }

    fn settle(&mut self, text: &Rope) {
        let row = |at: usize| text.offset_to_point(at.min(text.len())).row;
        let first = row(self.from);
        self.rows = (first, if self.to > self.from { row(self.to - 1).max(first) } else { first });
    }

    pub(super) fn deletion(&self) -> bool {
        self.to <= self.from
    }

    /// How many rows its removed lines take.
    pub(super) fn removed_rows(&self) -> usize {
        self.ends.last().copied().unwrap_or(0)
    }

    fn landing(&self) -> usize {
        (self.from + self.word).min(self.to.max(self.from))
    }
}

/// The lines of a removed text.
pub(super) fn removed(old: &str) -> impl Iterator<Item = &str> {
    let some = !old.is_empty();
    old.strip_suffix('\n').unwrap_or(old).split('\n').filter(move |_| some)
}

/// What is drawn, shared with the providers the editor asks while it lays itself out.
#[derive(Default)]
pub struct Shown {
    pub(super) edits: Vec<Edit>,
    pub(super) current: Option<usize>,
    pub(super) working: bool,
    /// A change of this file still waits to learn who made it: nothing can be decided meanwhile.
    pub(super) pending: bool,
    pub(super) hits: Vec<paint::Hit>,
}

impl Shown {
    /// The rows the edits put between the lines, before the ones of others at the same place.
    pub fn spacers(&self, lines: &Range<usize>, cx: &App) -> Vec<Spacer> {
        let red = paint::removed_line(cx);
        let mut out = Vec::new();
        for e in &self.edits {
            let old = e.removed_rows();
            let buttons = usize::from(!self.pending);
            let (above, below) = match (e.deletion(), e.below) {
                (false, _) => ([old, 0], [0, buttons]),
                (true, false) => ([old, buttons], [0, 0]),
                (true, true) => ([0, 0], [old, buttons]),
            };
            let rows = above.into_iter().map(|n| Spacer::above(e.rows.0, n));
            for (i, spacer) in rows.chain(below.into_iter().map(|n| Spacer::below(e.rows.1, n))).enumerate() {
                if spacer.rows() > 0 && lines.contains(&spacer.line()) {
                    out.push(if i % 2 == 0 { spacer.with_background(red) } else { spacer });
                }
            }
        }
        out
    }

    /// How many of those rows stand above line `row`.
    fn rows_above(&self, row: usize) -> usize {
        let buttons = usize::from(!self.pending);
        self.edits
            .iter()
            .map(|e| {
                let removed = if e.below || e.rows.0 > row { 0 } else { e.removed_rows() };
                let answers = if e.deletion() { !e.below && e.rows.0 <= row } else { e.rows.1 < row };
                removed + if answers { buttons } else { 0 }
            })
            .sum()
    }

    /// The edit line `row` is in; a deletion holds the line its removed lines stand above.
    fn at_row(&self, row: usize) -> Option<usize> {
        self.edits.iter().position(|e| (e.rows.0..=e.rows.1).contains(&row))
    }
}

struct Lines(Rc<RefCell<Shown>>);

impl LineDecorationProvider for Lines {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let green = paint::added_line(cx);
        let shown = self.0.borrow();
        let in_view = |e: &&Edit| !e.deletion() && e.rows.0 < rows.end && e.rows.1 >= rows.start;
        shown
            .edits
            .iter()
            .filter(in_view)
            .flat_map(|e| e.rows.0.max(rows.start)..=e.rows.1.min(rows.end.saturating_sub(1)))
            .map(|row| LineDecoration::new(row).with_background(green))
            .collect()
    }
}

struct Marks {
    words: RangeDecorationCollection,
    ruler: OverviewRulerDecorationCollection,
    /// The colour `words` has now.
    word: Hsla,
}

/// Review in one editor.
#[derive(Default)]
pub struct Review {
    pub(crate) shown: Rc<RefCell<Shown>>,
    revision: u32,
    /// The queue's revision last asked about.
    asked: Option<u32>,
    marks: Option<Marks>,
    /// What the removed lines were last measured for: the wrap width and the font size.
    measured: Option<(Option<Pixels>, Pixels, usize)>,
    pub(super) menu: Option<Point<Pixels>>,
    task: Option<Task<()>>,
    deciding: Option<Task<()>>,
}

impl Review {
    pub fn shown(&self) -> Rc<RefCell<Shown>> {
        self.shown.clone()
    }

    pub fn revision(&self) -> u32 {
        self.revision
    }

    pub fn word_colour(&self) -> Option<Hsla> {
        self.marks.as_ref().map(|m| m.word)
    }

    pub fn count(&self) -> usize {
        self.shown.borrow().edits.len()
    }

    /// The edit under the caret of `view`, or the nearest one below, going round.
    pub fn current(&self) -> Option<usize> {
        self.shown.borrow().current
    }

    pub fn at_caret(&self, view: &DocView, cx: &App) -> Option<usize> {
        self.shown.borrow().at_row(caret_row(view, cx))
    }

    /// One change of the text, in bytes.
    pub fn moved(&mut self, start: usize, old_end: usize, new_end: usize, len: usize) {
        // Text typed at the start of the following line stays outside; text appended to an unterminated last line
        // belongs to the edit.
        let map = |at: usize, after: bool| match at {
            at if at < start || (at == start && !(after && start == old_end)) => at,
            at if at >= old_end => at - old_end + new_end,
            _ => start,
        };
        for e in &mut self.shown.borrow_mut().edits {
            let from = map(e.from, false);
            let open = e.to > e.from && !e.new_text.ends_with('\n') && e.to + new_end == len + old_end;
            e.to = if e.to == e.from { from } else { map(e.to, open).max(from) };
            e.from = from;
        }
    }
}

fn caret_row(view: &DocView, cx: &App) -> usize {
    let s = view.state.read(cx);
    s.text().offset_to_point(s.cursor()).row
}

/// The view opened, or the queue changed: asks for the edits of its file when they are others than the ones shown.
pub fn refresh(view: &mut DocView, cx: &mut Context<DocView>) {
    let (file, working) = {
        let queue = view.reviews.read(cx);
        (queue.file(&view.path).map(|f| (f.revision, f.pending)), queue.working())
    };
    let Some((revision, pending)) = file else {
        view.review.asked = None;
        view.review.task = None;
        if view.review.count() > 0 {
            show(view, None, cx);
        }
        return;
    };
    let changed = {
        let mut shown = view.review.shown.borrow_mut();
        let changed = (shown.pending, shown.working) != (pending, working);
        let rows = shown.pending != pending;
        (shown.pending, shown.working) = (pending, working);
        changed.then_some(rows)
    };
    if let Some(rows) = changed {
        view.state.update(cx, |s, cx| if rows { s.refresh_spacers(cx) } else { cx.notify() });
    }
    if view.review.asked != Some(revision) {
        view.review.asked = Some(revision);
        ask(view, SOON, cx);
    } else if view.review.revision == revision && view.reviews.read(cx).arriving(&view.path).is_some() {
        // An editor kept from before has its answer already.
        view.reviews.update(cx, |_, cx| cx.emit(QueueEvent::Shown));
    }
}

/// The text changed: the rows follow, and the answer is asked again once typing pauses.
pub fn edited(view: &mut DocView, cx: &mut Context<DocView>) {
    if view.review.count() > 0 {
        let text = view.state.read(cx).text().clone();
        view.review.shown.borrow_mut().edits.iter_mut().for_each(|e| e.settle(&text));
    }
    if view.reviews.read(cx).file(&view.path).is_some() {
        ask(view, AFTER_EDIT, cx);
    }
}

fn ask(view: &mut DocView, delay: Duration, cx: &mut Context<DocView>) {
    let path = view.reviews.read(cx).queue_path(&view.path);
    view.review.task = Some(decor::fetch(
        cx,
        delay,
        true,
        |_, _| (),
        move |host, w, _, ()| async move { ops::agent::agent_review_hunks(&host, &w, path).await },
        |view, answer, cx| match answer {
            // Its line numbers are for the text it was made from: one the editor has yet to take over asks again.
            Some(answer) if *view.state.read(cx).text() != *answer.text => {}
            answer => show(view, answer, cx),
        },
    ));
}

fn show(view: &mut DocView, answer: Option<AgentReviewHunks>, cx: &mut Context<DocView>) {
    let text = view.state.read(cx).text().clone();
    let caret = caret_row(view, cx);
    let before = view.review.shown.borrow().rows_above(caret);
    let (had, revision) = (view.review.count() > 0, answer.as_ref().map_or(0, |a| a.revision));
    let edits: Vec<Edit> =
        answer.map(|a| a.hunks.into_iter().map(|h| Edit::new(h, &text)).collect()).unwrap_or_default();
    let has = !edits.is_empty();
    view.review.revision = revision;
    view.review.measured = None;
    view.review.shown.borrow_mut().edits = edits;
    follow_caret(view, cx);
    marks(view, cx);
    let after = view.review.shown.borrow().rows_above(caret);
    let line = crate::shell::viewopts::code_line_height();
    let bar = match (had, has) {
        (false, true) => super::BAR,
        (true, false) => -super::BAR,
        _ => px(0.),
    };
    let moving = view.reviews.read(cx).arriving(&view.path).is_some();
    view.state.update(cx, |s, cx| {
        s.refresh_spacers(cx);
        // The caret's line, the one being worked on, stays where it is on screen: rows above it come and go.
        let seen = s.visible_row_range().is_some_and(|rows| rows.contains(&caret));
        let shift = f64::from(line) * (after as f64 - before as f64) + f64::from(bar);
        if seen && !moving && shift != 0. && s.scroll_y_f64() < 0. {
            s.set_scroll_y_f64((s.scroll_y_f64() - shift).min(0.), cx);
        }
    });
    if has {
        view.reviews.update(cx, |_, cx| cx.emit(QueueEvent::Shown));
    }
    cx.notify();
}

/// The colours of the changed words and the marks beside the scroll bar; the editor moves them with its text.
fn marks(view: &mut DocView, cx: &mut Context<DocView>) {
    let shown = view.review.shown.clone();
    if view.review.marks.is_none() {
        if shown.borrow().edits.is_empty() {
            return;
        }
        view.review.marks = Some(view.state.update(cx, |s, cx| {
            s.create_line_decorations_collection(Rc::new(Lines(shown.clone())), cx);
            Marks {
                words: s.create_range_decorations_collection(Vec::new(), cx),
                ruler: s.create_overview_ruler_decorations_collection(Vec::new(), cx),
                word: Hsla::default(),
            }
        }));
    }
    let Some(marks) = &mut view.review.marks else { return };
    let (word, accent) = (paint::added_word(cx), crate::ui::theme::palette(cx).accent);
    marks.word = word;
    let shown = shown.borrow();
    let words = shown.edits.iter().filter(|e| !e.hunk.old_text.is_empty()).flat_map(|e| {
        let words = crate::vcs::difftab::changed_words(&e.hunk.old_text, &e.new_text).1;
        words.into_iter().map(|w| e.from + w.start..e.from + w.end)
    });
    let fill = |r| RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(word);
    let words = words.filter(|w| !w.is_empty()).map(fill).collect();
    let ruler = shown
        .edits
        .iter()
        .map(|e| OverviewRulerDecoration::new(e.from..e.to).with_lane(OverviewRulerLane::Full).with_color(accent));
    let ruler = ruler.collect();
    marks.words.set(words, cx);
    marks.ruler.set(ruler, cx);
}

/// The theme changed.
pub fn recolour(view: &mut DocView, cx: &mut Context<DocView>) {
    if view.review.marks.is_some() {
        marks(view, cx);
    }
}

fn follow_caret(view: &DocView, cx: &App) {
    let row = caret_row(view, cx);
    let mut shown = view.review.shown.borrow_mut();
    let next = shown.edits.iter().position(|e| e.rows.1 >= row);
    shown.current = next.or((!shown.edits.is_empty()).then_some(0));
}

/// The rows the removed lines take where the text wraps.
fn measure(view: &mut DocView, window: &Window, cx: &mut Context<DocView>) {
    if view.review.count() == 0 {
        return;
    }
    let size = crate::shell::viewopts::code_size();
    let wrap = paint::wrap_width(&view.state, cx);
    let key = (wrap, size, view.tab_size);
    if view.review.measured == Some(key) {
        return;
    }
    view.review.measured = Some(key);
    let mut changed = false;
    for e in &mut view.review.shown.borrow_mut().edits {
        let ends = paint::row_ends(&e.hunk.old_text, wrap, view.tab_size, window, cx);
        changed |= e.ends != ends;
        e.ends = ends;
    }
    if changed {
        view.state.update(cx, |s, cx| s.refresh_spacers(cx));
    }
}

/// Called from render: the edit the caret is at, and the wrap width, as they are now.
pub fn tick(view: &mut DocView, window: &Window, cx: &mut Context<DocView>) {
    if view.review.count() > 0 {
        follow_caret(view, cx);
        measure(view, window, cx);
    }
}

fn jump(view: &mut DocView, at: usize, cx: &mut Context<DocView>) {
    view.state.update(cx, |s, cx| {
        let at = at.min(s.text().len());
        let position = s.text().offset_to_position(at);
        s.unfold_at(position, cx);
        s.set_selected_range(at..at, cx);
    });
    view.show_caret(cx);
}

/// Goes to the edit before or after the caret; whether there is one.
pub fn step(view: &mut DocView, forward: bool, cx: &mut Context<DocView>) -> bool {
    let row = caret_row(view, cx);
    let to = {
        let shown = view.review.shown.borrow();
        let here = shown.at_row(row);
        let edits = shown.edits.iter().enumerate();
        let other = |(i, _): &(usize, &Edit)| Some(*i) != here;
        let found = match forward {
            true => edits.filter(other).find(|(_, e)| e.rows.0 > row),
            false => edits.filter(other).rfind(|(_, e)| e.rows.1 < row),
        };
        found.map(|(_, e)| e.landing())
    };
    let Some(at) = to else { return false };
    jump(view, at, cx);
    true
}

pub fn go_to_end(view: &mut DocView, end: End, cx: &mut Context<DocView>) {
    let at = {
        let shown = view.review.shown.borrow();
        match end {
            End::First => shown.edits.first(),
            End::Last => shown.edits.last(),
        }
        .map(Edit::landing)
    };
    if let Some(at) = at {
        jump(view, at, cx);
    }
}

/// Moves to the edit the file was opened for, if this editor shows its edits as the queue has them.
pub fn arrive(view: &mut DocView, cx: &mut Context<DocView>) {
    let queue = view.reviews.read(cx);
    let Some(end) = queue.arriving(&view.path) else { return };
    if view.review.count() == 0 || queue.file(&view.path).is_none_or(|f| f.revision != view.review.revision) {
        return;
    }
    view.reviews.update(cx, |q, _| q.arrived());
    go_to_end(view, end, cx);
}

/// Waits until the host holds the editor's text; false when it cannot get there.
pub async fn settled(view: &WeakEntity<DocView>, cx: &mut AsyncApp) -> bool {
    loop {
        // What an input method is still composing is in the editor alone: such a text does not get there.
        let wait = view.update(cx, |v, cx| {
            let has = v.sync_state(v.state.read(cx).text().len())?;
            Some((!has).then(|| v.host_has(HostText::Latest)))
        });
        let Ok(Some(wait)) = wait else { return false };
        // Looked at once more after the wait: text may have been typed since.
        match wait {
            None => return true,
            Some(has) => {
                if has.await != Ok(true) {
                    return false;
                }
            }
        }
    }
}

/// Where Keep or Undo of an edit leads, worked out before it, so the edit acted on counts and not the caret.
struct After {
    /// In this file: the place, and whether it is below the edit.
    here: Option<(usize, bool)>,
    file: Option<PathBuf>,
    /// What the user had done, and where they were: a move is made only if that has not changed.
    acted: u64,
    edits: u64,
    caret: Range<usize>,
}

impl After {
    fn plan(view: &DocView, index: Option<usize>, cx: &App) -> Self {
        let queue = view.reviews.read(cx);
        let shown = view.review.shown.borrow();
        let next = index.and_then(|i| shown.edits.get(i + 1)).map(|e| (e.landing(), true));
        let file = if next.is_some() { None } else { queue.adjacent(Some(&view.path), true) };
        // Only edits of this file are left, above the one answered: the end of the queue's round.
        let first = (next.is_none() && file.is_none() && index.is_some_and(|i| i > 0))
            .then(|| shown.edits.first().map(|e| (e.landing(), false)))
            .flatten();
        Self {
            here: next.or(first),
            file,
            acted: queue.acted,
            edits: view.edits,
            caret: view.state.read(cx).selected_range(),
        }
    }

    fn untouched(&self, view: &DocView, cx: &App) -> bool {
        view.reviews.read(cx).acted == self.acted
            && view.edits == self.edits
            && view.state.read(cx).selected_range() == self.caret
    }

    fn go(self, view: &mut DocView, cx: &mut Context<DocView>) {
        if !self.untouched(view, cx) {
            return;
        }
        if let Some((at, _)) = self.here {
            jump(view, at, cx);
        } else if let Some(file) = self.file {
            view.reviews.update(cx, |q, cx| q.open(file, End::First, cx));
        }
    }
}

fn warn(view: &DocView, title: &str, body: &str, cx: &mut Context<DocView>) {
    view.say(Level::Warning, sentence(title, body), cx);
}

/// Keeps edit `index`, or every edit of the file, as the editor shows them; no file is written.
pub fn keep(view: &mut DocView, index: Option<usize>, cx: &mut Context<DocView>) {
    let hunk = {
        let shown = view.review.shown.borrow();
        if shown.pending || shown.edits.is_empty() {
            return;
        }
        index.and_then(|i| shown.edits.get(i)).map(|e| AgentReviewLines { start: e.hunk.start, lines: e.hunk.lines })
    };
    // Of the answer on screen: a file that moved on since is refused.
    let revision = view.review.revision;
    let path = view.reviews.read(cx).queue_path(&view.path);
    let after = After::plan(view, index, cx);
    view.review.deciding = Some(cx.spawn(async move |this, cx| {
        if !settled(&this, cx).await {
            return;
        }
        let Ok(backend) = this.read_with(cx, |v, _| v.backend.clone()) else { return };
        let targets = vec![AgentReviewKeep { path: path.into(), revision, hunk }];
        let call = cx.update(|cx| {
            backend.call(cx, |host, w| async move { ops::agent::agent_review_keep(&host, &w, targets).await })
        });
        let result = call.await;
        this.update(cx, |view, cx| match result {
            Ok(refused) if refused.is_empty() => after.go(view, cx),
            Ok(_) => {
                warn(view, MOVED_ON, "", cx);
                ask(view, Duration::ZERO, cx);
            }
            Err(e) => warn(view, "Couldn't keep the agent's changes", &e.message, cx),
        })
        .ok();
    }));
}

/// Undoes edit `index`, or every edit of the file, as a single edit of the editor that Undo takes back.
pub fn undo(view: &mut DocView, index: Option<usize>, window: &mut Window, cx: &mut Context<DocView>) {
    let Some(file) = view.reviews.read(cx).file(&view.path).cloned() else { return };
    if view.read_only || view.review.shown.borrow().pending {
        return;
    }
    if view.reviews.read(cx).working() {
        return warn(view, WORKING, "", cx);
    }
    // Without the agent there was no file: only the backend can delete it.
    if file.new_file {
        return view.reviews.update(cx, |_, cx| cx.emit(QueueEvent::UndoFiles(vec![file], false)));
    }
    let chosen = {
        let shown = view.review.shown.borrow();
        let key = |e: &Edit| (e.from..e.to, e.hunk.old_text.clone(), e.new_text.clone());
        index.and_then(|i| shown.edits.get(i)).map(key)
    };
    let after = After::plan(view, index, cx);
    // Asked by the buffer's own path, which it is saved by: a folder replaced by a link may lead it elsewhere by now.
    let path = view.path.clone();
    view.review.deciding = Some(cx.spawn_in(window, async move |this, cx| {
        if !settled(&this, cx).await {
            return;
        }
        let Ok(backend) = this.read_with(cx, |v, _| v.backend.clone()) else { return };
        let Ok(call) = cx.update(|_, cx| {
            backend.call(cx, |host, w| async move { ops::agent::agent_review_hunks(&host, &w, path).await })
        }) else {
            return;
        };
        let answer = call.await;
        this.update_in(cx, |view, window, cx| {
            const FAILED: &str = "Couldn't undo the agent's changes";
            let answer = match answer {
                Ok(answer) => answer,
                Err(e) => return warn(view, FAILED, &e.message, cx),
            };
            let text = view.state.read(cx).text().clone();
            // Edits of another text than the buffer's would replace the wrong lines.
            let same = answer.path == file.path && text == *answer.text;
            if same && !answer.exact {
                let why = "The encoding, BOM or line endings changed, or the earlier text can't be read in full";
                return warn(view, FAILED, why, cx);
            }
            // What is pending now, not what was last drawn.
            let mut edits: Vec<(Range<usize>, String)> = Vec::new();
            if same && !answer.pending {
                for e in answer.hunks.iter().map(|h| Edit::new(h.clone(), &text)) {
                    let wanted = chosen.as_ref().is_none_or(|(range, old, new)| {
                        (e.from..e.to) == *range && e.hunk.old_text == *old && e.new_text == *new
                    });
                    if wanted {
                        edits.push((e.from..e.to, e.hunk.old_text));
                    }
                }
            }
            if edits.is_empty() {
                if same {
                    show(view, Some(answer), cx);
                }
                return warn(view, MOVED_ON, "", cx);
            }
            put_back(view, edits, after, window, cx);
        })
        .ok();
    }));
}

fn put_back(
    view: &mut DocView,
    edits: Vec<(Range<usize>, String)>,
    after: After,
    window: &mut Window,
    cx: &mut Context<DocView>,
) {
    let clean = !view.is_dirty();
    let grown: isize = edits.iter().map(|(r, old)| old.len() as isize - r.len() as isize).sum();
    let follow = after.untouched(view, cx);
    view.state.update(cx, |s: &mut EditorState, cx| {
        let sels = crate::edit::actions::selections(s)
            .into_iter()
            .map(|sel| {
                let land = |at| crate::edit::editor::shift_through(&edits, at);
                crate::edit::actions::Sel { anchor: land(sel.anchor), head: land(sel.head) }
            })
            .collect();
        crate::edit::actions::apply(s, crate::edit::actions::Out { edits, sels }, window, cx);
    });
    if follow {
        match (after.here, after.file) {
            (Some((at, below)), _) => jump(view, if below { at.saturating_add_signed(grown) } else { at }, cx),
            (None, Some(file)) => view.reviews.update(cx, |q, cx| q.open(file, End::First, cx)),
            _ => {}
        }
    }
    // Written as it is: no action on save may reformat the lines beside the edit. The view learns of the edit from an
    // event still to come; a save asked for before it would write the old text.
    if clean {
        let me = cx.entity();
        cx.defer(move |cx| me.update(cx, |v, cx| v.save_as_it_is(cx)));
    }
}

pub fn queue_of(view: &DocView) -> &Entity<Queue> {
    &view.reviews
}
