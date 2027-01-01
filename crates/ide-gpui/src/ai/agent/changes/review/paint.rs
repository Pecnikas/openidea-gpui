//! How the edits look: the removed lines and the answers in the rows between the lines, a bar beside each edit, and
//! the strip above the file.

use super::hunks::{self, Shown, removed};
use super::{
    KeepAgentFile, KeepAllAgentChanges, NextAgentChange, NextAgentFile, PreviousAgentChange, PreviousAgentFile,
    UndoAgentFile, UndoAllAgentChanges, WORKING,
};
use crate::edit::editor::DocView;
use crate::ui::ctxpop;
use crate::ui::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{EditorState, RopeExt as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;

/// The height of the strip above the file.
pub const BAR: Pixels = px(30.);
/// Below these widths of the strip the answers for the whole queue, then Undo File, move to its menu.
const WIDE: Pixels = px(640.);
const MEDIUM: Pixels = px(480.);
/// Longer removed text is not measured for wrapping: its lines run on.
const MAX_WRAPPED: usize = 100_000;
/// Room the editor's scroll bar and marks take at the right.
const LANE: Pixels = px(18.);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Undo,
    Keep,
}

pub struct Hit {
    pub bounds: Bounds<Pixels>,
    pub edit: usize,
    pub answer: Answer,
}

pub(super) fn added_line(cx: &App) -> Hsla {
    theme::palette(cx).diff_inserted_stripe.opacity(0.28)
}

pub(super) fn added_word(cx: &App) -> Hsla {
    theme::palette(cx).diff_inserted_stripe.opacity(0.6)
}

pub(super) fn removed_line(cx: &App) -> Hsla {
    theme::palette(cx).danger.opacity(0.12)
}

fn removed_word(cx: &App) -> Hsla {
    theme::palette(cx).danger.opacity(0.3)
}

/// The width a wrapped line has; `None` where lines run on.
pub(super) fn wrap_width(state: &Entity<EditorState>, cx: &App) -> Option<Pixels> {
    let [wrap, _] = crate::shell::viewopts::shown(state, cx);
    let bounds = state.read(cx).text_bounds().filter(|_| wrap)?;
    Some((bounds.size.width - LANE).max(px(1.)))
}

fn code_font(cx: &App) -> Font {
    Font { family: cx.theme().mono_font_family.clone(), ..Font::default() }
}

/// `line` with its tabs as blanks, and `words` of it moved along.
fn untabbed(line: &str, words: &[Range<usize>], tab: usize) -> (String, Vec<Range<usize>>) {
    if !line.contains('\t') {
        return (line.to_owned(), words.to_vec());
    }
    let mut out = String::with_capacity(line.len());
    let mut at = Vec::with_capacity(line.len() + 1);
    let mut column = 0;
    for c in line.chars() {
        at.extend(std::iter::repeat_n(out.len(), c.len_utf8()));
        let width = if c == '\t' { tab.max(1) - column % tab.max(1) } else { 1 };
        match c {
            '\t' => out.extend(std::iter::repeat_n(' ', width)),
            c => out.push(c),
        }
        column += width;
    }
    at.push(out.len());
    let words = words.iter().map(|w| at[w.start]..at[w.end]).collect();
    (out, words)
}

fn shape(
    line: &str,
    words: &[Range<usize>],
    wrap: Option<Pixels>,
    tab: usize,
    cx: &App,
    text: &WindowTextSystem,
) -> Option<WrappedLine> {
    let (line, words) = untabbed(line, words, tab);
    let (font, color, mark) = (code_font(cx), theme::palette(cx).editor_fg, removed_word(cx));
    let run = |len: usize, background_color: Option<Hsla>| TextRun {
        len,
        font: font.clone(),
        color,
        background_color,
        underline: None,
        strikethrough: None,
    };
    let mut runs = Vec::new();
    let mut at = 0;
    for w in words {
        runs.push(run(w.start - at, None));
        runs.push(run(w.len(), Some(mark)));
        at = w.end;
    }
    runs.push(run(line.len() - at, None));
    text.shape_text(line.into(), crate::shell::viewopts::code_size(), &runs, wrap, None).ok()?.pop()
}

/// The visual row after each line of `old` when lines wrap at `wrap`.
pub(super) fn row_ends(old: &str, wrap: Option<Pixels>, tab: usize, window: &Window, cx: &App) -> Vec<usize> {
    let wrap = wrap.filter(|_| old.len() <= MAX_WRAPPED);
    if wrap.is_none() {
        return (1..=removed(old).count()).collect();
    }
    let mut rows = 0;
    removed(old)
        .map(|line| {
            let shaped = shape(line, &[], wrap, tab, cx, window.text_system());
            rows += 1 + shaped.map_or(0, |s| s.wrap_boundaries().len());
            rows
        })
        .collect()
}

/// Draws the removed lines, the answers and the bars over the rows kept free for them.
pub fn draw(view: &DocView, cx: &App) -> impl IntoElement + use<> {
    let (state, shown, tab) = (view.state.clone(), view.review.shown.clone(), view.tab_size);
    let lenses = view.lens.rows.clone();
    let p = *theme::palette(cx);
    let ui = cx.theme().font_family.clone();
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            let mut shown = shown.borrow_mut();
            shown.hits.clear();
            if shown.edits.is_empty() {
                return;
            }
            let s = state.read(cx);
            let area = s.input_bounds();
            let Some(view_rows) = s.visible_row_range() else { return };
            let lh = s.line_height().unwrap_or(metrics::LH_CODE);
            let wrap = wrap_width(&state, cx);
            // One laid out line tells where every display row is.
            let text = s.text().clone();
            let map = s.display_map();
            let Some((row, bounds)) = view_rows.clone().find_map(|row| {
                let start = text.line_start_offset(row);
                Some((row, s.range_to_bounds(&(start..start))?))
            }) else {
                return;
            };
            let origin_row = map.buffer_line_to_display_row(row) as f32;
            let top_of = |display: usize| bounds.origin.y + lh * (display as f32 - origin_row);
            let rows_of = |line: usize| map.buffer_line_to_display_row_range(line);
            let places: Vec<_> = shown.edits.iter().map(|e| rows_of(e.rows.0).zip(rows_of(e.rows.1))).collect();
            let seen = |top: Pixels, bottom: Pixels| bottom > area.top() && top < area.bottom();
            let mouse = window.mouse_position();
            let mut hits = Vec::new();
            window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
                for (i, (e, place)) in shown.edits.iter().zip(places).enumerate() {
                    let Some((first, last)) = place else { continue };
                    let old = e.removed_rows();
                    let buttons = usize::from(!shown.pending);
                    let lens = usize::from(lenses.borrow().iter().any(|r| r.anchor as usize == e.rows.0));
                    let (old_at, buttons_at) = match (e.deletion(), e.below) {
                        (false, _) => (first.start.saturating_sub(lens + old), last.end),
                        (true, false) => {
                            let at = first.start.saturating_sub(lens + buttons);
                            (at.saturating_sub(old), at)
                        }
                        (true, true) => (last.end, last.end + old),
                    };
                    let old_top = top_of(old_at);
                    let width = if shown.current == Some(i) { px(4.) } else { px(2.) };
                    let mut bar = |top: Pixels, bottom: Pixels| {
                        let (top, bottom) = (top.max(area.top()), bottom.min(area.bottom()));
                        if bottom > top {
                            let bounds =
                                Bounds::from_corners(point(area.left(), top), point(area.left() + width, bottom));
                            window.paint_quad(fill(bounds, p.accent));
                        }
                    };
                    bar(old_top, old_top + lh * old as f32);
                    if !e.deletion() {
                        bar(top_of(first.start), top_of(last.end));
                    }
                    let (mut start, mut rows) = (0, 0);
                    for (line, end) in removed(&e.hunk.old_text).zip(&e.ends) {
                        let (top, bottom) = (old_top + lh * rows as f32, old_top + lh * *end as f32);
                        rows = *end;
                        let span = start..start + line.len();
                        start = span.end + 1;
                        if !seen(top, bottom) {
                            continue;
                        }
                        let words: Vec<_> = e
                            .old_words
                            .iter()
                            .map(|w| w.start.clamp(span.start, span.end)..w.end.clamp(span.start, span.end))
                            .filter(|w| !w.is_empty())
                            .map(|w| w.start - span.start..w.end - span.start)
                            .collect();
                        let wrap = wrap.filter(|_| e.hunk.old_text.len() <= MAX_WRAPPED);
                        let Some(shaped) = shape(line, &words, wrap, tab, cx, window.text_system()) else { continue };
                        let origin = point(bounds.origin.x, top);
                        shaped.paint_background(origin, lh, TextAlign::Left, None, window, cx).ok();
                        shaped.paint(origin, lh, TextAlign::Left, None, window, cx).ok();
                    }
                    let top = top_of(buttons_at);
                    if buttons == 0 || !seen(top, top + lh) {
                        continue;
                    }
                    let mut right = area.right() - LANE;
                    for (label, answer) in [("Keep", Answer::Keep), ("Undo", Answer::Undo)] {
                        let blocked = answer == Answer::Undo && shown.working;
                        let label = crate::app::locale::text(label);
                        let shaped = |color: Hsla, window: &Window| {
                            let run = TextRun {
                                len: label.len(),
                                font: Font { family: ui.clone(), ..Font::default() },
                                color,
                                background_color: None,
                                underline: None,
                                strikethrough: None,
                            };
                            window.text_system().shape_line(label.clone(), metrics::fs_small(), &[run], None)
                        };
                        let width = shaped(p.fg, window).width + px(16.);
                        let bounds = Bounds::new(point(right - width, top + px(1.)), size(width, lh - px(2.)));
                        right -= width + px(4.);
                        let over = bounds.contains(&mouse) && !blocked;
                        let color = match (blocked, over, answer) {
                            (true, ..) => p.fg_faint,
                            (_, true, _) => p.fg_strong,
                            (_, _, Answer::Keep) => p.fg,
                            _ => p.fg_secondary,
                        };
                        let back = if over { p.toolbar_hover } else { transparent_black() };
                        // Keep has a frame beside the plain Undo.
                        let (edge, border) = match answer {
                            Answer::Keep => (px(1.), p.border_strong),
                            Answer::Undo => (px(0.), transparent_black()),
                        };
                        window.paint_quad(quad(
                            bounds,
                            metrics::control_radius(),
                            back,
                            edge,
                            border,
                            BorderStyle::default(),
                        ));
                        let origin = point(bounds.left() + px(8.), bounds.top());
                        shaped(color, window).paint(origin, bounds.size.height, TextAlign::Left, None, window, cx).ok();
                        hits.push(Hit { bounds: bounds.intersect(&area), edit: i, answer });
                    }
                }
            });
            shown.hits = hits;
        },
    )
    .absolute()
    .size_full()
}

/// A press in the text: on Undo or Keep it answers. Returns whether it did.
pub fn click(view: &mut DocView, at: Point<Pixels>, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let hit = view.review.shown.borrow().hits.iter().find(|h| h.bounds.contains(&at)).map(|h| (h.edit, h.answer));
    let Some((edit, answer)) = hit else {
        view.reviews.update(cx, |q, _| q.acted += 1);
        return false;
    };
    match answer {
        Answer::Undo => hunks::undo(view, Some(edit), window, cx),
        Answer::Keep => hunks::keep(view, Some(edit), cx),
    }
    true
}

/// Where the buttons of edit `edit` were last drawn.
pub fn button_bounds(shown: &Shown, edit: usize, answer: Answer) -> Option<Bounds<Pixels>> {
    shown.hits.iter().find(|h| h.edit == edit && h.answer == answer).map(|h| h.bounds)
}

const UNDO_FILE: usize = 0;
const UNDO_ALL: usize = 1;
const KEEP_ALL: usize = 2;

/// The strip above a file with edits waiting: moving between them and between files, and whole-file answers.
pub fn banner(view: &DocView, cx: &mut Context<DocView>) -> Option<AnyElement> {
    let (count, current, working, pending) = {
        let shown = view.review.shown.borrow();
        (shown.edits.len(), shown.current?, shown.working, shown.pending)
    };
    let p = *theme::palette(cx);
    let queue = hunks::queue_of(view).read(cx);
    let files = queue.walked();
    let own = queue.queue_path(&view.path);
    let file = files.iter().position(|f| **f == own).unwrap_or(0);
    let total = files.len();
    let width = view.state.read(cx).input_bounds().size.width;
    let (wide, medium) = (width >= WIDE, width >= MEDIUM);
    let count_of = |long: &str, at: usize, of: usize| -> SharedString {
        let (at, of) = (at.to_string(), of.to_string());
        if wide {
            crate::app::locale::messages(long, &[("n", &at), ("m", &of)]).into()
        } else {
            format!("{at}/{of}").into()
        }
    };
    let step = |id: &'static str, icon: &'static str, label: &str, action: Box<dyn Action>, on: bool, cx: &App| {
        crate::edit::find::icon_button(id, icon, crate::shell::ctxmenu::tip(label, &*action, cx), false, cx)
            .debug_selector(move || id.to_owned())
            .when(!on, |d| d.opacity(0.4))
            .on_click(move |_, window, cx| {
                if on {
                    window.dispatch_action(action.boxed_clone(), cx)
                }
            })
    };
    let answer = |id: &'static str, label: &str, action: Box<dyn Action>, on: bool, why: Option<&str>, cx: &App| {
        let label = crate::app::locale::text(label);
        let tip = why.map_or_else(
            || crate::shell::ctxmenu::tip(&label, &*action, cx),
            |w| crate::app::locale::text(w).to_string(),
        );
        Button::new(id)
            .small()
            .label(label)
            .tooltip(tip)
            .disabled(!on)
            .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
            .debug_selector(move || id.to_owned())
    };
    let busy = working.then_some(WORKING);
    let files_label = if total == 1 { "{n} of {m} File" } else { "{n} of {m} Files" };
    let counter = |text: SharedString| div().flex_none().text_color(p.fg_secondary).child(text);
    let next_change = Box::new(NextAgentChange);
    let bar = div()
        .debug_selector(|| "agent-review-bar".into())
        .h(BAR)
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .px_2()
        .text_size(metrics::fs_small())
        .bg(p.elev)
        .border_b_1()
        .border_color(p.border)
        .child(step("review-prev", "chevron-up", "Previous Agent Change", Box::new(PreviousAgentChange), true, cx))
        .child(counter(count_of("{n} of {m}", current + 1, count)))
        .child(step("review-next", "chevron-down", "Next Agent Change", next_change, true, cx))
        .child(div().w(px(1.)).h(px(14.)).mx_1().bg(p.border_strong))
        .child(step(
            "review-prev-file",
            "chevron-left",
            "Previous File with Agent Changes",
            Box::new(PreviousAgentFile),
            total > 1,
            cx,
        ))
        .child(counter(count_of(files_label, file + 1, total)))
        .child(step(
            "review-next-file",
            "chevron-right",
            "Next File with Agent Changes",
            Box::new(NextAgentFile),
            total > 1,
            cx,
        ))
        .child(div().flex_1())
        .when(wide, |d| {
            d.child(answer("review-undo-all", "Undo All", Box::new(UndoAllAgentChanges), !working, busy, cx).ghost())
                .child(answer("review-keep-all", "Keep All", Box::new(KeepAllAgentChanges), true, None, cx).ghost())
        })
        .when(medium, |d| {
            let on = !working && !pending;
            d.child(answer("review-undo-file", "Undo File", Box::new(UndoAgentFile), on, busy, cx).ghost())
        })
        .child(answer("review-keep-file", "Keep File", Box::new(KeepAgentFile), !pending, None, cx).primary())
        .when(!wide, |d| {
            d.child(
                crate::edit::find::icon_button(
                    "review-more",
                    "more",
                    crate::app::locale::text("More Agent Review Actions").to_string(),
                    false,
                    cx,
                )
                .debug_selector(|| "review-more".into())
                .on_click(cx.listener(|view, e: &ClickEvent, _, cx| {
                    view.review.menu = Some(e.position());
                    cx.notify();
                })),
            )
        });
    let menu = view.review.menu.map(|at| {
        let mut rows = Vec::new();
        if !medium {
            rows.push(ctxpop::Row::item(UNDO_FILE, "Undo File").when(!working && !pending));
        }
        rows.push(ctxpop::Row::item(UNDO_ALL, "Undo All").when(!working));
        rows.push(ctxpop::Row::item(KEEP_ALL, "Keep All"));
        let (pick, close) = (cx.entity(), cx.entity());
        ctxpop::menu(
            "agent-review-menu",
            at,
            &rows,
            move |item| {
                let view = pick.clone();
                Box::new(move |_, window, cx| {
                    view.update(cx, |v, cx| {
                        v.review.menu = None;
                        cx.notify();
                    });
                    window.dispatch_action(
                        match item {
                            UNDO_FILE => Box::new(UndoAgentFile),
                            UNDO_ALL => Box::new(UndoAllAgentChanges),
                            _ => Box::new(KeepAllAgentChanges),
                        },
                        cx,
                    );
                })
            },
            move |_, cx| {
                close.update(cx, |v, cx| {
                    v.review.menu = None;
                    cx.notify();
                })
            },
            cx,
        )
        .into_any_element()
    });
    Some(bar.children(menu).into_any_element())
}
