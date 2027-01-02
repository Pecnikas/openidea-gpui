//! A side of a diff that is no document: a read-only editor of an older version, the index, or both versions in one
//! (the unified viewer). It looks as the file does in its editor; what its code means it asks the document (`link`).

use super::link::{Arrows, Asker, Places, Shared};
use super::merged::{self, Merged};
use super::{DiffSide, DiffTab, Hunk};
use crate::edit::editor::setup;
use crate::edit::paint::decor::{Brace, FoldTints, brace_at};
use crate::edit::paint::rainbow;
use crate::ui::theme;
use gpui_kit::component::input::{
    Editor, EditorState, GutterDecorationCollection, LineDecoration, LineDecorationProvider, RangeDecoration,
    RangeDecorationCollection, RangeDecorationStyle, RopeExt as _, Spacer, SpacerProvider, TextDecorationCollection,
};
use gpui_kit::*;
use std::cell::RefCell;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

/// What the rows of a side's editor are: the lines of one version, or of both.
#[derive(Default)]
pub struct Rows {
    version: Option<DiffSide>,
    lines: usize,
    merged: Option<Rc<Merged>>,
}

impl Rows {
    pub fn len(&self) -> usize {
        self.lines
    }

    pub fn place(&self, row: usize) -> Option<(DiffSide, usize)> {
        match &self.merged {
            Some(merged) => merged.place(row),
            None => self.version.map(|side| (side, row)),
        }
    }

    /// The row that shows `line` of `side`.
    pub fn row_of(&self, side: DiffSide, line: usize) -> usize {
        self.merged.as_ref().map_or(line, |m| m.row_of(side, line))
    }

    pub fn merged(&self) -> Option<&Rc<Merged>> {
        self.merged.as_ref()
    }
}

/// The colours behind whole rows of the unified viewer.
struct Bands(Places);

impl LineDecorationProvider for Bands {
    fn line_decorations(&self, rows: Range<usize>, cx: &App) -> Vec<LineDecoration> {
        let p = theme::palette(cx);
        let places = self.0.borrow();
        let Some(merged) = places.merged() else { return Vec::new() };
        rows.filter_map(|row| {
            let color = match merged.rows.get(row)? {
                [Some(_), None] => p.gutter_deleted,
                [None, Some(_)] => p.gutter_added,
                _ => return None,
            };
            Some(LineDecoration::new(row).with_background(color.opacity(super::panes::FILL)))
        })
        .collect()
    }
}

struct Kept(Rc<RefCell<Vec<Spacer>>>);

impl SpacerProvider for Kept {
    fn spacers(&self, lines: Range<usize>, _: &App) -> Vec<Spacer> {
        self.0.borrow().iter().filter(|s| lines.contains(&s.line())).cloned().collect()
    }
}

/// What the brace pair, the coloured brackets and the occurrences were last found for.
type Seen = (Range<usize>, u64, u32);

pub struct Side {
    pub state: Entity<EditorState>,
    pub(super) places: Places,
    /// The rows kept free: notes, and those that put the two sides level.
    pub(super) kept: Rc<RefCell<Vec<Spacer>>>,
    pub(super) chipless: setup::Chipless,
    pub(super) fill: RangeDecorationCollection,
    pub(super) gutter: GutterDecorationCollection,
    language: String,
    /// Counts the texts it was given.
    texts: u64,
    braces: RangeDecorationCollection,
    rainbow: TextDecorationCollection,
    occurrences: RangeDecorationCollection,
    asked: Option<Task<()>>,
    seen: Option<Seen>,
    coloured: Option<(u64, u32, rainbow::Look, bool)>,
}

/// The text of a side: one version, or both.
pub(super) enum Shown<'a> {
    Version(DiffSide, &'a str),
    Both(&'a str, &'a str, &'a [Hunk]),
}

impl Side {
    pub(super) fn new(
        shown: Shown,
        path: &Path,
        language: &str,
        link: &Shared,
        backend: &crate::backend::Backend,
        window: &mut Window,
        cx: &mut Context<DiffTab>,
    ) -> Self {
        let settings = backend.effective();
        let host = &backend.host;
        let probe = match &shown {
            Shown::Version(_, text) => *text,
            Shown::Both(_, new, _) => *new,
        };
        let plain = probe.len() as u64 > ide_vfs::LARGE_FILE_THRESHOLD;
        let detected = crate::edit::indent::detect(probe);
        let known = crate::edit::indent::convention(host, language);
        let state = setup::editor(host, setup::Kind { path, language, plain, searchable: true }, "", window, cx);
        setup::set_indent(&state, crate::edit::indent::effective(&settings, language, known, None, detected), cx);
        let chipless = setup::Chipless::default();
        setup::fold_chip(&state, &FoldTints::default(), &chipless, cx);
        let places: Places = Rc::default();
        let kept: Rc<RefCell<Vec<Spacer>>> = Rc::default();
        Asker::install(link.clone(), places.clone(), cx.weak_entity(), &state, cx);
        let unified = matches!(shown, Shown::Both(..));
        let (fill, gutter, braces, rainbow, occurrences) = state.update(cx, |s, cx| {
            s.set_readonly(true, cx);
            s.set_gutter_decorations_width(px(4.), cx);
            s.set_fold_end_arrows(settings.editor.folding.show_bottom_arrows, cx);
            s.set_spacer_provider(Some(Rc::new(Kept(kept.clone()))), cx);
            let arrows = Arrows { link: link.clone(), places: places.clone() };
            s.create_line_decorations_collection(Rc::new(arrows), cx);
            if unified {
                s.create_line_decorations_collection(Rc::new(Bands(places.clone())), cx);
            }
            (
                s.create_range_decorations_collection(Vec::new(), cx),
                s.create_gutter_decorations_collection(Vec::new(), cx),
                s.create_range_decorations_collection(Vec::new(), cx),
                s.create_decorations_collection(Vec::new(), cx),
                s.create_range_decorations_collection(Vec::new(), cx),
            )
        });
        let mut this = Self {
            state,
            places,
            kept,
            chipless,
            fill,
            gutter,
            language: language.to_owned(),
            texts: 0,
            braces,
            rainbow,
            occurrences,
            asked: None,
            seen: None,
            coloured: None,
        };
        this.show(shown, path, window, cx);
        this
    }

    /// Gives the side another text. The caret and the scroll stay where they can.
    pub(super) fn show(&mut self, shown: Shown, path: &Path, window: &mut Window, cx: &mut App) {
        let (text, rows, merged) = match shown {
            Shown::Version(side, text) => {
                let lines = text.split_inclusive('\n').count();
                (text.to_owned(), Rows { version: Some(side), lines, merged: None }, None)
            }
            Shown::Both(old, new, hunks) => {
                let merged = Rc::new(Merged::new(old, new, hunks));
                let lines = merged.rows.len();
                (merged.text.clone(), Rows { version: None, lines, merged: Some(merged.clone()) }, Some(merged))
            }
        };
        *self.places.borrow_mut() = rows;
        if self.texts > 0 && *self.state.read(cx).text() == *text {
            return;
        }
        self.texts += 1;
        (self.seen, self.coloured) = (None, None);
        let language = self.language.clone();
        self.state.update(cx, |s, cx| {
            if let Some(merged) = merged {
                let inner = setup::highlighter(&language, path)
                    .unwrap_or_else(gpui_kit::component::highlighter::input_highlighter_factory);
                s.set_highlighter_factory(merged::highlighter(merged, inner), cx);
            }
            let (caret, y) = (s.cursor(), s.scroll_y_f64());
            s.set_value(text, window, cx);
            s.clear_history();
            let at = s.text().floor_char_boundary(caret.min(s.text().len()));
            s.set_selected_range(at..at, cx);
            s.set_scroll_y_f64(y, cx);
        });
    }

    /// The braces marked at the caret.
    pub fn braces(&self, cx: &App) -> Vec<Range<usize>> {
        self.braces.get_ranges(cx)
    }

    pub fn rainbow(&self, cx: &App) -> Vec<Range<usize>> {
        self.rainbow.get_ranges(cx)
    }

    pub fn occurrences(&self, cx: &App) -> Vec<Range<usize>> {
        self.occurrences.get_ranges(cx)
    }

    /// The pair of the brace beside the caret. In the unified viewer both belong to one version: the lines of the other
    /// one between them do not count.
    fn brace(&self, cx: &App) -> Option<Brace> {
        let s = self.state.read(cx);
        if !s.selected_range().is_empty() {
            return None;
        }
        let places = self.places.borrow();
        let Some(merged) = places.merged() else {
            return brace_at(s.text(), s.cursor(), &|at| s.in_string_or_comment(at));
        };
        let caret = s.cursor();
        // At the end of a line the caret is behind its last character, which is what it stands beside.
        let (side, at) = match caret.checked_sub(1).filter(|at| s.text().char_at(*at).is_some_and(|c| c != '\n')) {
            Some(before) => merged.to_side(before).map(|(side, at)| (side, at + 1)),
            None => merged.to_side(caret),
        }?;
        let text = gpui_kit::component::input::Rope::from_str(&merged.sides[merged::index(side)]);
        let shown = |at: usize| merged.of_side(side, at);
        match brace_at(&text, at, &|at| shown(at).is_none_or(|at| s.in_string_or_comment(at)))? {
            Brace::Pair(a, b) => Some(Brace::Pair(shown(a)?, shown(b)?)),
            Brace::Lone(a) => Some(Brace::Lone(shown(a)?)),
        }
    }

    /// Follows the caret, the settings and the theme; called for every frame, it does nothing while they stay.
    pub(super) fn tick(&mut self, look: rainbow::Look, link: &Shared, cx: &mut Context<DiffTab>) {
        let generation = theme::generation();
        let p = *theme::palette(cx);
        self.colour_brackets(look, generation, cx);
        let now = (self.state.read(cx).selected_range(), self.texts, generation);
        if self.seen.as_ref() == Some(&now) {
            return;
        }
        let moved = self.seen.as_ref().is_none_or(|seen| seen.0 != now.0 || seen.1 != now.1);
        self.seen = Some(now);
        let fill = |at: usize, color: Hsla| {
            RangeDecoration::new(at..at + 1).with_style(RangeDecorationStyle::Fill).with_color(color)
        };
        let marks = match self.brace(cx) {
            Some(Brace::Pair(a, b)) => vec![fill(a, p.matched_brace), fill(b, p.matched_brace)],
            Some(Brace::Lone(a)) => vec![fill(a, p.danger.opacity(0.14))],
            None => Vec::new(),
        };
        self.braces.set(marks, cx);
        if moved {
            super::link::occurrences(self, link, cx);
        }
    }

    fn colour_brackets(&mut self, look: rainbow::Look, generation: u32, cx: &mut App) {
        // The tree of a large file comes after its text.
        let parsed = self.state.read(cx).syntax_nodes(&[0..1], 1).is_some();
        let now = (self.texts, generation, look, parsed);
        if self.coloured == Some(now) {
            return;
        }
        self.coloured = Some(now);
        let p = *theme::palette(cx);
        let guides = if look.guides { p.rainbow().to_vec() } else { Vec::new() };
        let s = self.state.read(cx);
        let places = self.places.borrow();
        let marks = match places.merged() {
            None => rainbow::coloured_brackets(
                &s.text().to_string(),
                look,
                &p,
                |at| s.in_string_or_comment(at),
                |at| s.is_angle_delimiter(at),
            ),
            Some(merged) => {
                let of = |side: DiffSide| {
                    let shown = |at: usize| merged.of_side(side, at);
                    let text = &merged.sides[merged::index(side)];
                    let found = rainbow::coloured_brackets(
                        text,
                        look,
                        &p,
                        |at| shown(at).is_none_or(|at| s.in_string_or_comment(at)),
                        |at| shown(at).is_some_and(|at| s.is_angle_delimiter(at)),
                    );
                    found.into_iter().filter_map(move |mut mark| {
                        let at = merged.of_side(side, mark.range.start)?;
                        // An unchanged line has the depth it has in the new version.
                        (merged.to_side(at)?.0 == side).then(|| {
                            mark.range = at..at + 1;
                            mark
                        })
                    })
                };
                let mut all: Vec<_> = of(DiffSide::Original).chain(of(DiffSide::Modified)).collect();
                all.sort_by_key(|mark| mark.range.start);
                all
            }
        };
        drop(places);
        self.rainbow.set(marks, cx);
        self.state.update(cx, |s, cx| s.set_indent_guide_colors(guides, cx));
    }

    pub(super) fn set_occurrences(&mut self, marks: Vec<RangeDecoration>, cx: &mut App) {
        self.occurrences.set(marks, cx);
    }

    pub(super) fn set_asked(&mut self, task: Option<Task<()>>) {
        self.asked = task;
    }

    /// Takes the rows to keep free; true when they are others than before.
    pub(super) fn keep(&self, spacers: Vec<Spacer>, cx: &mut App) -> bool {
        if *self.kept.borrow() == spacers {
            return false;
        }
        *self.kept.borrow_mut() = spacers;
        self.state.update(cx, |s, cx| s.refresh_spacers(cx));
        true
    }

    pub(super) fn view(&self, cx: &App) -> Editor {
        let mut style = theme::gutter_style(theme::palette(cx));
        if self.places.borrow().merged().is_some() {
            // The rows are not the lines of a file: the numbers of both versions are painted in their place.
            style = style
                .with_line_number_color(gpui_kit::transparent_black())
                .with_active_line_number_color(gpui_kit::transparent_black());
        }
        Editor::new(&self.state)
            .readonly(true)
            .h(relative(1.))
            .bordered(false)
            .text_size(crate::shell::viewopts::code_size())
            .line_height(crate::shell::viewopts::code_line_height())
            .gutter_style(style)
    }
}
