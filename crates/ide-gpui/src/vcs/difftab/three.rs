//! Both diffs use the same original. Each original line has one row, and insertions
//! between two original lines occupy as many extra rows as the longer insertion.
use super::side::{Shown, Side};
use super::*;
use gpui_kit::component::input::{EditorState, RangeDecoration, RangeDecorationStyle, RopeExt as _, Spacer};

#[derive(Clone, Copy, Default)]
struct SideLine {
    number: Option<usize>,
    changed: bool,
    start: bool,
}

#[derive(Default)]
struct Slot {
    line: SideLine,
    before: Vec<SideLine>,
}

fn align(len: usize, hunks: Vec<Hunk>) -> Vec<Slot> {
    let mut slots: Vec<Slot> = (0..=len).map(|_| Slot::default()).collect();
    let (mut i, mut j) = (0, 0);
    for Hunk { old, new } in hunks {
        while i < old.start {
            slots[i].line.number = Some(j);
            i += 1;
            j += 1;
        }
        for k in 0..old.len().max(new.len()) {
            let line = SideLine { number: (k < new.len()).then_some(new.start + k), changed: true, start: k == 0 };
            if k < old.len() {
                slots[old.start + k].line = line;
            } else {
                slots[old.end].before.push(line);
            }
        }
        (i, j) = (old.end, new.end);
    }
    for slot in &mut slots[i..len] {
        slot.line.number = Some(j);
        j += 1;
    }
    slots
}

pub(crate) struct ThreeWay {
    names: [String; 3],
    texts: [String; 3],
    rows: Vec<[SideLine; 3]>,
    pub(super) changes: Vec<usize>,
    current: Option<usize>,
}

/// The editors of the three texts.
pub(super) struct ThreeSides {
    pub(super) sides: [Side; 3],
    _subs: Vec<Subscription>,
    /// The rows of the editors' lines that the blank rows were last worked out from.
    maps: Option<[usize; 3]>,
    /// The offset all three are scrolled to.
    y: f64,
}

/// The blank rows each column needs to stand level: `height` gives the rows that a line of a column takes.
fn pads(rows: &[[SideLine; 3]], height: impl Fn(usize, usize) -> usize) -> [Vec<Spacer>; 3] {
    let mut out = [Vec::new(), Vec::new(), Vec::new()];
    let mut last = [None; 3];
    for row in rows {
        let own = std::array::from_fn::<_, 3, _>(|k| row[k].number.map(|n| height(k, n)));
        let tall = own.iter().flatten().copied().max().unwrap_or(0);
        for k in 0..3 {
            last[k] = row[k].number.or(last[k]);
            let missing = tall - own[k].unwrap_or(0);
            if missing > 0 {
                out[k].push(last[k].map_or(Spacer::above(0, missing), |n| Spacer::below(n, missing)));
            }
        }
    }
    out
}

impl ThreeWay {
    pub(crate) fn new(names: [String; 3], texts: [String; 3]) -> Self {
        let len = texts[1].split_inclusive('\n').count();
        let left = align(len, hunk_ranges(&texts[1], &texts[0], super::Ignore::None));
        let right = align(len, hunk_ranges(&texts[1], &texts[2], super::Ignore::None));
        let mut rows = Vec::new();
        let mut changes = Vec::new();
        let mut push = |l: SideLine, number: Option<usize>, r: SideLine| {
            if l.start || r.start {
                changes.push(rows.len());
            }
            rows.push([l, SideLine { number, changed: l.changed || r.changed, start: false }, r]);
        };
        for (i, (l, r)) in left.into_iter().zip(right).enumerate() {
            for k in 0..l.before.len().max(r.before.len()) {
                push(l.before.get(k).copied().unwrap_or_default(), None, r.before.get(k).copied().unwrap_or_default());
            }
            if i < len {
                push(l.line, Some(i), r.line);
            }
        }
        Self { names, texts, rows, changes, current: None }
    }

    pub(super) fn navigate(&mut self, next: bool) -> Option<usize> {
        let count = self.changes.len();
        if count == 0 {
            return None;
        }
        let at = if next {
            self.current.map_or(0, |i| (i + 1) % count)
        } else {
            self.current.unwrap_or(0).checked_sub(1).unwrap_or(count - 1)
        };
        self.current = Some(at);
        Some(self.changes[at])
    }
}

impl DiffTab {
    pub(crate) fn three_files(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        path: PathBuf,
        three: ThreeWay,
        cx: &mut Context<Self>,
    ) -> Self {
        let names = (three.names[0].clone(), three.names[2].clone());
        Self::build(git, workspace, vec![ChainFile { path, old: None }], 0, Some(names), false, None, Some(three), cx)
    }

    pub fn three_way_changes(&self) -> Option<(usize, Option<usize>)> {
        let t = self.three.as_ref()?;
        Some((t.changes.len(), t.current))
    }

    /// The texts of the three editors, once they are there.
    pub fn three_editors(&self) -> Option<[Entity<EditorState>; 3]> {
        let sides = &self.three_sides.as_ref()?.sides;
        Some(std::array::from_fn(|k| sides[k].state.clone()))
    }

    fn mount_three(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.three_sides.is_some() {
            return;
        }
        let Some(texts) = self.three.as_ref().map(|t| t.texts.clone()) else { return };
        let versions = [DiffSide::Modified, DiffSide::Original, DiffSide::Modified];
        let sides = std::array::from_fn(|k| self.new_side(Shown::Version(versions[k], &texts[k]), window, cx));
        let p = *theme::palette(cx);
        let subs = sides.iter().map(|s: &Side| cx.observe(&s.state, Self::three_moved)).collect();
        let Some(t) = &self.three else { return };
        for (k, side) in sides.iter().enumerate() {
            let starts = super::panes::starts(&t.texts[k]);
            let color = if k == 1 { p.gutter_deleted } else { p.gutter_added };
            let changed = t.rows.iter().filter(|row| row[k].changed).filter_map(|row| row[k].number);
            let fills = changed.map(|n| {
                RangeDecoration::new(super::panes::span(&starts, &(n..n + 1)))
                    .with_style(RangeDecorationStyle::Fill)
                    .with_color(color.opacity(super::panes::FILL))
            });
            side.fill.set(fills.collect(), cx);
            let shown = [self.options.soft_wrap, self.options.whitespaces];
            crate::shell::viewopts::own(&side.state, shown, window, cx);
        }
        self.three_sides = Some(ThreeSides { sides, _subs: subs, maps: None, y: 0. });
    }

    fn three_moved(&mut self, moved: Entity<EditorState>, cx: &mut Context<Self>) {
        let y = moved.read(cx).target_scroll_y_f64();
        let Some(t) = self.three_sides.as_mut() else { return };
        if (y - t.y).abs() > 0.5 {
            t.y = y;
            for side in t.sides.iter().filter(|s| s.state != moved) {
                side.state.update(cx, |s, cx| s.set_scroll_y_f64(y, cx));
            }
        }
        cx.notify();
    }

    fn level_three(&mut self, cx: &mut Context<Self>) {
        let (Some(t), Some(ThreeSides { sides, maps: known, .. })) = (&self.three, &mut self.three_sides) else {
            return;
        };
        let maps = std::array::from_fn(|k| sides[k].state.read(cx).display_map().version());
        if known.replace(maps) == Some(maps) {
            return;
        }
        let pads =
            pads(&t.rows, |k, n| sides[k].state.read(cx).display_map().visible_wrap_row_count_for_buffer_line(n));
        for (side, pads) in sides.iter().zip(pads) {
            side.keep(pads, cx);
        }
    }

    /// Scrolls the three editors to `row` of the table and puts their carets there.
    fn show_three(&mut self, row: usize, cx: &mut Context<Self>) {
        let (Some(t), Some(ThreeSides { sides, .. })) = (&self.three, &self.three_sides) else { return };
        let of = |k: usize| t.rows[row..].iter().chain(t.rows[..row].iter().rev()).find_map(|r| r[k].number);
        let states: Vec<_> = (0..3).filter_map(|k| Some((sides[k].state.clone(), of(k)?))).collect();
        for (state, line) in states {
            let y = super::panes::y_of(state.read(cx), line.saturating_sub(3), 0.);
            state.update(cx, |s, cx| {
                let at = s.text().line_start_offset(line);
                s.set_selected_range(at..at, cx);
                s.set_scroll_y_f64(y, cx);
            });
        }
    }

    pub(super) fn jump_three(&mut self, next: bool, cx: &mut Context<Self>) -> bool {
        let Some(t) = &mut self.three else { return false };
        if let Some(row) = t.navigate(next) {
            self.show_three(row, cx);
            cx.notify();
        }
        true
    }

    pub(super) fn render_three(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.mount_three(window, cx);
        let look = self.look(cx);
        let link = self.link.clone();
        for state in self.editors_shown(cx) {
            if state.read(cx).focus_handle(cx).is_focused(window) {
                self.last_focus = Some(state.entity_id());
            }
            if let Some(side) = self.side_of(&state) {
                side.tick(look, &link, cx);
            }
        }
        self.level_three(cx);
        let p = *theme::palette(cx);
        let Some(t) = &self.three else { return Empty.into_any_element() };
        let count = t.changes.len();
        let progress = match t.current {
            Some(i) => format!("{} / {count}", i + 1),
            None if count == 0 => "No differences".to_owned(),
            None => format!("{count} differences"),
        };
        let names = t.names.clone();
        let editors: Vec<_> = (self.three_sides.iter())
            .flat_map(|t| &t.sides)
            .enumerate()
            .map(|(k, side)| {
                let state = side.state.clone();
                div()
                    .debug_selector(move || format!("diff-three-{k}"))
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .border_r_1()
                    .border_color(p.border)
                    .capture_any_mouse_down(cx.listener(move |t, e: &MouseDownEvent, window, cx| {
                        t.pressed(&state, e, window, cx);
                    }))
                    .child(side.view(cx))
            })
            .collect();
        let menu = self.menu_view(window, cx);
        let root = div().key_context("DiffTab").track_focus(&self.focus);
        Self::code_actions(Self::commands(root, cx), cx)
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::code_background(cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(30.))
                    .px_2()
                    .gap_1()
                    .text_size(metrics::fs_small())
                    .child(self.action("diff-previous", "arrow-up", "Previous Difference", cx, Self::previous_change))
                    .child(self.action("diff-next", "arrow-down", "Next Difference", cx, Self::next_change))
                    .child(progress),
            )
            .children(menu)
            .child(div().flex().flex_row().border_b_1().border_color(p.border).children(
                ["Left", "Original", "Right"].into_iter().zip(names).map(|(label, name)| {
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .px_2()
                        .py_1()
                        .text_color(p.fg_muted)
                        .child(format!("{label} · {name}"))
                }),
            ))
            .child(
                div().flex_1().min_h_0().flex().flex_row().font_features(theme::code_features(false)).children(editors),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[test]
    fn aligns_insertions_deletions_and_changes_on_both_sides() {
        let mut t =
            ThreeWay::new(Default::default(), ["before\na\nb\nc\n".into(), "a\nb\nc\n".into(), "a\nc\nafter\n".into()]);
        assert_eq!(t.changes, [0, 2, 4]);
        assert_eq!(t.rows[0][1].number, None);
        assert_eq!(t.rows[2][2].number, None);
        assert_eq!(t.rows[3][1].number, Some(2));
        let blank = pads(&t.rows, |_, _| 1);
        assert_eq!(blank[0], [Spacer::below(3, 1)], "nothing beside `after`");
        assert_eq!(blank[1], [Spacer::above(0, 1), Spacer::below(2, 1)]);
        assert_eq!(blank[2], [Spacer::above(0, 1), Spacer::below(0, 1)]);
        assert_eq!(t.navigate(true), Some(0));
        assert_eq!(t.navigate(true), Some(2));
        assert_eq!(t.navigate(false), Some(0));
        assert_eq!(t.navigate(false), Some(4));
    }
}
