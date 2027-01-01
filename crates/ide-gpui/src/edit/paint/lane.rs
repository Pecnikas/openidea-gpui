//! The overview lane: 12 px right of the text with the web's own 6 px scrollbar thumb and the marks of
//! problems and changes (editor/core/cm/lanes.ts, theme.ts). A press on a mark goes to it; the thumb is left to the kit.

use crate::edit::editor::DocView;
use crate::edit::paint::decor;
use crate::ui::theme;
use gpui_kit::base::input::EditorScrollbarContext;
use gpui_kit::base::{Scrollbar, ScrollbarHandle as _, ScrollbarMode};
use gpui_kit::component::input::{EditorState, RopeExt as _};
use gpui_kit::*;
use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

pub const WIDTH: Pixels = px(12.);
const THUMB: Pixels = px(6.);
const MIN_THUMB: f32 = 32.;
const TOLERANCE: f32 = 6.;

/// What the last frame's scrollbar showed: the content height and the thumb, in px from the top of the viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub content: f32,
    pub thumb: (f32, f32),
}

#[derive(Clone, Default)]
pub struct Lane(Rc<Cell<Option<Geometry>>>);

impl Lane {
    pub fn geometry(&self) -> Option<Geometry> {
        self.0.get()
    }

    pub fn install(&self, state: &mut EditorState) {
        let seen = self.0.clone();
        state.set_overview_lane_width(Some(WIDTH));
        state.set_scrollbar_renderer(Some(Rc::new(move |context: EditorScrollbarContext, _, cx| {
            let p = *theme::palette(cx);
            let height = f32::from(context.viewport_bounds().size.height);
            seen.set(
                thumb(-context.scroll_y_f64(), context.content_height_f64(), height as f64)
                    .map(|t| Geometry { content: context.content_height_f64() as f32, thumb: (t.start, t.end) }),
            );
            Scrollbar::vertical(&context)
                .mode(ScrollbarMode::Always)
                .styles(|s| {
                    let thumb = |t: gpui_kit::base::ScrollbarThumbStyle, hover: bool| {
                        t.width(THUMB).inset(px(2.)).radius(THUMB / 2.).min_length(px(MIN_THUMB)).bg(if hover {
                            p.scrollbar_hover
                        } else {
                            p.scrollbar
                        })
                    };
                    s.track(|t| t.width(WIDTH))
                        .thumb(|t| thumb(t, false))
                        .thumb_hover(|t| thumb(t, true))
                        .thumb_active(|t| thumb(t, true))
                })
                .into_any_element()
        })));
    }
}

/// The thumb in px from the top of a track `view` high, or none when nothing scrolls.
pub fn thumb(scroll_top: f64, content: f64, view: f64) -> Option<Range<f32>> {
    let max = content - view;
    if max <= 1. || view <= 0. {
        return None;
    }
    let length = (view * view / content).max(MIN_THUMB as f64).min(view);
    let top = scroll_top.clamp(0., max) / max * (view - length);
    Some(top as f32..(top + length) as f32)
}

/// The mark (top, bottom) nearest to `y` within the tolerance.
pub fn nearest(marks: &[Range<f32>], y: f32) -> Option<usize> {
    let hit = |m: &Range<f32>| y >= m.start - TOLERANCE && y <= m.end + TOLERANCE;
    let (best, _) = marks
        .iter()
        .enumerate()
        .filter(|(_, m)| hit(m))
        .min_by(|a, b| (a.1.start - y).abs().total_cmp(&(b.1.start - y).abs()))?;
    Some(best)
}

/// A left press in the lane on a mark moves the caret there; false leaves the press to the scrollbar.
pub fn click(view: &mut DocView, position: Point<Pixels>, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let bounds = view.state.read(cx).input_bounds();
    let Some(seen) = view.decor.lane.geometry() else { return false };
    if position.x < bounds.right() - WIDTH || position.x > bounds.right() || !bounds.contains(&position) {
        return false;
    }
    let y = f32::from(position.y - bounds.top());
    if y >= seen.thumb.0 && y <= seen.thumb.1 {
        return false;
    }
    let state = view.state.read(cx);
    let text = state.text().clone();
    let height = f32::from(bounds.size.height);
    let row_y = |offset: usize| {
        let row = state.display_map().buffer_line_to_display_row(text.offset_to_position(offset).line as usize);
        height * f32::from(crate::shell::viewopts::code_line_height()) * row as f32 / seen.content
    };
    let starts = decor::lane_marks(view, cx);
    let marks: Vec<Range<f32>> = starts.iter().map(|r| row_y(r.start)..row_y(r.end)).collect();
    let Some(at) = nearest(&marks, y).map(|i| starts[i].start) else { return false };
    let at = text.offset_to_position(at);
    view.state.update(cx, |s, cx| s.set_cursor_position(at, window, cx));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_thumb_follows_the_scroll_and_never_gets_tiny() {
        assert_eq!(thumb(0., 100., 100.), None);
        assert_eq!(thumb(0., 1000., 100.), Some(0.0..32.0));
        assert_eq!(thumb(900., 1000., 100.), Some(68.0..100.0));
        assert_eq!(thumb(2000., 1000., 100.), Some(68.0..100.0));
        assert_eq!(thumb(0., 200., 100.), Some(0.0..50.0));
    }

    #[test]
    fn a_press_takes_the_nearest_mark_within_six_pixels() {
        let marks = [10.0..13.0, 20.0..23.0];
        assert_eq!(nearest(&marks, 18.), Some(1));
        assert_eq!(nearest(&marks, 15.), Some(0));
        assert_eq!(nearest(&marks, 40.), None);
    }
}
