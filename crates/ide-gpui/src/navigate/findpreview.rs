//! The editor of the preview below search results and usages: a second view of the file's document, so unsaved
//! text, undo and save are those of its tab. Until it is ready, and for what has no document, the panel shows a copy.

use crate::edit::editor::{DocView, EditorArea};
use gpui_kit::component::input::{RangeDecoration, RangeDecorationCollection, RangeDecorationStyle};
use gpui_kit::prelude::*;
use gpui_kit::*;
use ide_core::Pos;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

/// Rows walked over with the arrow keys do not each open their file.
const DELAY: Duration = Duration::from_millis(150);

/// The place the preview is about: the line and the UTF-16 columns of its matches.
#[derive(Clone, PartialEq)]
pub struct Place {
    pub path: PathBuf,
    pub line: u32,
    pub ranges: Vec<(u32, u32)>,
}

struct Mounted {
    view: Entity<DocView>,
    marks: RangeDecorationCollection,
}

pub struct FindPreview {
    editors: Entity<EditorArea>,
    place: Option<Place>,
    /// Keeps the document open.
    claim: Option<Rc<()>>,
    mounted: Option<Mounted>,
    waiting: bool,
    delay: Option<Task<()>>,
    subs: Vec<Subscription>,
}

impl FindPreview {
    pub fn new(editors: Entity<EditorArea>) -> Self {
        Self { editors, place: None, claim: None, mounted: None, waiting: false, delay: None, subs: Vec::new() }
    }

    /// The editor, when it shows `path`.
    pub fn view(&self, path: &std::path::Path) -> Option<&Entity<DocView>> {
        self.mounted.as_ref().filter(|_| self.place.as_ref().is_some_and(|p| p.path == path)).map(|m| &m.view)
    }

    pub fn show(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if self.place.as_ref() == Some(&place) {
            return;
        }
        let same = self.place.as_ref().is_some_and(|p| p.path == place.path);
        self.place = Some(place);
        if same {
            return self.reveal(cx);
        }
        self.release();
        self.delay = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(DELAY).await;
            this.update_in(cx, |this, window, cx| this.open(window, cx)).ok();
        }));
        cx.notify();
    }

    /// The matches moved with the text around them: the caret stays where the user types.
    pub fn moved(&mut self, place: Place) {
        if self.place.as_ref().is_some_and(|p| p.path == place.path) {
            self.place = Some(place);
        }
    }

    /// Lets go of the document: nothing is shown any more.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if self.place.take().is_some() {
            self.release();
            cx.notify();
        }
    }

    fn release(&mut self) {
        (self.mounted, self.claim, self.delay, self.waiting) = (None, None, None, false);
        self.subs.clear();
    }

    fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.place.as_ref().map(|p| p.path.clone()) else { return };
        self.editors.clone().update(cx, |a, cx| a.open_behind(path, window, cx));
        self.subs.push(cx.observe_in(&self.editors.clone(), window, |this, _, window, cx| this.attach(window, cx)));
        self.attach(window, cx);
    }

    fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mounted.is_some() || self.waiting {
            return;
        }
        let Some(path) = self.place.as_ref().map(|p| p.path.clone()) else { return };
        let editors = self.editors.clone();
        let Some(tab) = editors.read(cx).tabs().iter().find(|t| t.read(cx).path == path).cloned() else { return };
        let claim = match &self.claim {
            Some(claim) => claim.clone(),
            None => {
                self.subs.push(cx.observe_in(&tab, window, |this, _, window, cx| this.attach(window, cx)));
                self.claim.insert(editors.update(cx, |a, cx| a.claim_hidden(&tab, cx))).clone()
            }
        };
        self.waiting = true;
        let task = editors.update(cx, |a, cx| a.diff_sibling(tab, &claim, window, cx));
        drop(claim);
        cx.spawn_in(window, async move |this, cx| {
            let view = task.await;
            this.update(cx, |this, cx| {
                // Another file was asked for meanwhile: its own document is on the way.
                if this.place.as_ref().is_none_or(|p| p.path != path) {
                    return;
                }
                this.waiting = false;
                if let Some(view) = view {
                    this.mount(view, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn mount(&mut self, view: Entity<DocView>, cx: &mut Context<Self>) {
        let state = view.update(cx, |v, _| {
            v.in_preview = true;
            v.state.clone()
        });
        let marks = state.update(cx, |s, cx| s.create_range_decorations_collection(Vec::new(), cx));
        self.mounted = Some(Mounted { view, marks });
        self.reveal(cx);
    }

    /// Marks the matches of the place and puts the caret on the first; the keyboard stays in the list.
    fn reveal(&mut self, cx: &mut Context<Self>) {
        let (Some(m), Some(place)) = (&self.mounted, &self.place) else { return };
        let text = m.view.read(cx).state.read(cx).text().clone();
        let color = crate::ui::theme::palette(cx).search_result;
        let marks = place.ranges.iter().map(|&(a, b)| {
            let range = crate::code::lsp::offset_of(&text, Pos::new(place.line, a))
                ..crate::code::lsp::offset_of(&text, Pos::new(place.line, b));
            RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(color)
        });
        m.marks.set(marks.collect(), cx);
        let at = Pos::new(place.line, place.ranges.first().map_or(0, |r| r.0));
        m.view.update(cx, |v, cx| v.show_at(at, cx));
        cx.notify();
    }

    /// The marked ranges of the text.
    pub fn marked(&self, cx: &App) -> Vec<std::ops::Range<usize>> {
        self.mounted.as_ref().map(|m| m.marks.get_ranges(cx)).unwrap_or_default()
    }
}
