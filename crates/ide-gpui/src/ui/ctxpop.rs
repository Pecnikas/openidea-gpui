//! A right-click menu drawn inside the window (the kit's native menu cannot be driven by a test or follow the theme):
//! rows with a stable id, separators and submenus that open to the side when the pointer comes over their row and stay until it comes over another one.

use crate::ui::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;

#[derive(Clone)]
pub enum Row {
    Item {
        id: usize,
        label: String,
        hint: Option<String>,
        enabled: bool,
        active: bool,
        raw: bool,
        key: Option<String>,
        lead: bool,
    },
    Sub {
        label: String,
        rows: Vec<Row>,
    },
    Sep,
}

impl Row {
    pub fn item(id: usize, label: impl Into<String>) -> Self {
        Row::Item {
            id,
            label: label.into(),
            hint: None,
            enabled: true,
            active: false,
            raw: false,
            key: None,
            lead: false,
        }
    }

    /// A row that is data (a branch, a file, a device): shown as it is, never translated.
    pub fn data(id: usize, label: impl Into<String>) -> Self {
        Row::Item {
            id,
            label: label.into(),
            hint: None,
            enabled: true,
            active: false,
            raw: true,
            key: None,
            lead: false,
        }
    }

    pub fn hint(mut self, text: &str) -> Self {
        if let Row::Item { hint, .. } = &mut self {
            *hint = Some(crate::ui::ctxpop::key_names(text));
        }
        self
    }

    /// The selector of the row in tests, in place of its number in the menu.
    pub fn key(mut self, name: impl Into<String>) -> Self {
        if let Row::Item { key, .. } = &mut self {
            *key = Some(name.into());
        }
        self
    }

    /// The first character of the label, a mnemonic or a space, stands in a column of its own, two spaces before the rest.
    pub fn led(mut self) -> Self {
        if let Row::Item { lead, .. } = &mut self {
            *lead = true;
        }
        self
    }

    pub fn active(mut self, on: bool) -> Self {
        if let Row::Item { active, .. } = &mut self {
            *active = on;
        }
        self
    }

    pub fn when(mut self, on: bool) -> Self {
        if let Row::Item { enabled, .. } = &mut self {
            *enabled = on;
        }
        self
    }
}

/// The submenu that is open, as the path of its row; empty for none. One menu is on screen at a time.
#[derive(Default)]
struct OpenSub(String);

impl Global for OpenSub {}

/// The keyboard's place in the menu on screen: the rows from the top level inward, the last one being the highlighted row and
/// the ones before it the submenus that are open.
#[derive(Default)]
struct Keys {
    root: String,
    trail: Vec<usize>,
    /// What was typed in each open level, from the top one inward: its rows are filtered by it.
    queries: Vec<String>,
    active: Option<Active>,
    watch: Option<Subscription>,
}

impl Global for Keys {}

/// What the keyboard needs of the menu that painted last.
struct Active {
    window: gpui::AnyWindowHandle,
    root: String,
    rows: Vec<Row>,
    picks: std::rc::Rc<Vec<(usize, Pick)>>,
    close: CloseMenu,
}

impl Keys {
    fn here(&self, root: &str, pos: &[usize]) -> Option<usize> {
        (self.root == root && self.trail.len() == pos.len() + 1 && self.trail.starts_with(pos))
            .then(|| self.trail[pos.len()])
    }

    /// The filter of the level at `pos`; empty for none.
    fn query(&self, root: &str, pos: &[usize]) -> &str {
        let here = self.root == root && self.trail.starts_with(pos);
        self.queries.get(pos.len()).filter(|_| here).map_or("", String::as_str)
    }

    fn inside(&self, root: &str, pos: &[usize], n: usize) -> bool {
        self.root == root
            && self.trail.len() > pos.len() + 1
            && self.trail.starts_with(pos)
            && self.trail[pos.len()] == n
    }
}

/// The right button that opened the menu is still held and has left the place of the press: its release runs the row under it.
struct RightDrag;

impl Global for RightDrag {}

/// The left button went down outside the menu on screen: its release closes the menu. The release of a press that opened
/// the menu does not.
struct LeftPress;

impl Global for LeftPress {}

/// How far the held right button moves before it counts as a drag.
const RIGHT_DRAG: f32 = 4.;

fn end_right_drag(cx: &mut App) -> bool {
    let on = cx.has_global::<RightDrag>();
    if on {
        cx.remove_global::<RightDrag>();
    }
    on
}

/// The menu is gone (a pick, a close, or its owner stopped painting it): no row is highlighted, no submenu is open.
fn release(cx: &mut App) {
    end_right_drag(cx);
    if cx.has_global::<LeftPress>() {
        cx.remove_global::<LeftPress>();
    }
    cx.set_global(OpenSub::default());
    if cx.has_global::<Keys>() {
        let keys = cx.global_mut::<Keys>();
        keys.trail.clear();
        keys.queries.clear();
        keys.active = None;
    }
}

/// Puts the keyboard's place on row `row` of the menu `prefix`, which is about to open.
pub fn preselect(prefix: &str, row: usize, cx: &mut App) {
    if !cx.has_global::<Keys>() {
        cx.set_global(Keys::default());
    }
    let keys = cx.global_mut::<Keys>();
    keys.root = prefix.to_owned();
    keys.trail = vec![row];
    keys.queries = vec![String::new()];
}

fn selectable(row: &Row) -> bool {
    matches!(row, Row::Item { enabled: true, .. } | Row::Sub { .. })
}

fn label(row: &Row) -> SharedString {
    match row {
        Row::Item { label, raw: true, .. } => label.clone().into(),
        Row::Item { label, .. } | Row::Sub { label, .. } => crate::app::locale::text(label),
        Row::Sep => "".into(),
    }
}

/// Where the mnemonic and the rest of the label of a row made by [`Row::led`] are.
fn lead(row: &Row, label: &str) -> Option<(Range<usize>, Range<usize>)> {
    let Row::Item { lead: true, .. } = row else { return None };
    let first = label.chars().next()?.len_utf8();
    let rest = label[first..].strip_prefix("  ")?;
    Some((0..first, label.len() - rest.len()..label.len()))
}

/// The rows of the level the trail's last row belongs to.
fn level<'a>(list: &'a [Row], trail: &[usize]) -> &'a [Row] {
    let mut rows = list;
    for &n in &trail[..trail.len().saturating_sub(1)] {
        match rows.get(n) {
            Some(Row::Sub { rows: inner, .. }) => rows = inner,
            _ => break,
        }
    }
    rows
}

/// The trail's place in a level where no row matches the filter.
const NONE: usize = usize::MAX;

/// Where `query` matches `text` (byte ranges): as a part of it, or by the starts of its words ("np" in "New Project").
fn matches(query: &str, text: &str) -> Option<Vec<Range<usize>>> {
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let query: Vec<char> = query.chars().map(fold).collect();
    let text: Vec<(usize, char)> = text.char_indices().collect();
    let at = |i: usize| fold(text[i].1);
    let starts = |i: usize| text[i].1.is_alphanumeric() && (i == 0 || !text[i - 1].1.is_alphanumeric());
    fn by_words(
        query: &[char],
        from: usize,
        n: usize,
        at: &dyn Fn(usize) -> char,
        starts: &dyn Fn(usize) -> bool,
    ) -> Option<Vec<usize>> {
        if query.is_empty() {
            return Some(Vec::new());
        }
        (from..n).filter(|&i| starts(i)).find_map(|i| {
            let run = (0..query.len().min(n - i)).take_while(|&k| at(i + k) == query[k]).count();
            (1..=run).rev().find_map(|k| {
                let mut hit: Vec<usize> = (i..i + k).collect();
                hit.extend(by_words(&query[k..], i + k, n, at, starts)?);
                Some(hit)
            })
        })
    }
    let part =
        (0..(text.len() + 1).saturating_sub(query.len())).find(|&i| (0..query.len()).all(|k| at(i + k) == query[k]));
    let hit = match part {
        Some(i) => (i..i + query.len()).collect(),
        None => by_words(&query, 0, text.len(), &at, &starts)?,
    };
    Some(hit.into_iter().map(|i| text[i].0..text[i].0 + text[i].1.len_utf8()).collect())
}

/// Whether the filter `query` keeps `row`; separators show only without one.
fn kept(row: &Row, query: &str) -> bool {
    query.is_empty() || !matches!(row, Row::Sep) && matches(query, &label(row)).is_some()
}

/// The next selectable row `query` keeps from `from` in `step` direction, wrapping; `None` when there is none.
fn walk(rows: &[Row], query: &str, from: Option<usize>, step: isize) -> Option<usize> {
    let n = rows.len() as isize;
    let mut i = from.filter(|&i| i != NONE).map_or(if step > 0 { -1 } else { 0 }, |i| i as isize);
    for _ in 0..n {
        i = (i + step).rem_euclid(n);
        if selectable(&rows[i as usize]) && kept(&rows[i as usize], query) {
            return Some(i as usize);
        }
    }
    None
}

enum Move {
    Stay,
    Close,
    Run(usize),
}

/// One key of the menu: arrows and Home/End move (wrapping), Right opens a submenu, Left closes one,
/// Enter or Space runs the row, typed text filters the open level and Backspace edits it, Escape clears the filter, then
/// closes the menu.
fn step(
    list: &[Row],
    trail: &mut Vec<usize>,
    queries: &mut Vec<String>,
    key: &str,
    typed: Option<&str>,
) -> Option<Move> {
    let rows = level(list, trail);
    let at = trail.last().copied();
    queries.resize(trail.len().max(1), String::new());
    let query = queries.last().cloned().unwrap_or_default();
    let to = |i: Option<usize>, trail: &mut Vec<usize>| {
        if let Some(i) = i {
            match trail.last_mut() {
                Some(last) => *last = i,
                None => trail.push(i),
            }
        }
        Some(Move::Stay)
    };
    let enter = |trail: &mut Vec<usize>, queries: &mut Vec<String>| match at.and_then(|i| rows.get(i)) {
        Some(Row::Sub { rows: inner, .. }) => {
            if let Some(first) = walk(inner, "", None, 1) {
                trail.push(first);
                queries.push(String::new());
            }
            Some(Move::Stay)
        }
        Some(Row::Item { id, enabled: true, .. }) => Some(Move::Run(*id)),
        _ => Some(Move::Stay),
    };
    // The first row that starts with the text is highlighted, else the first one it matches.
    let filter = |query: String, trail: &mut Vec<usize>, queries: &mut Vec<String>| {
        let typed = query.to_lowercase();
        let first = rows.iter().position(|r| selectable(r) && label(r).to_lowercase().starts_with(&typed));
        to(first.or_else(|| walk(rows, &query, None, 1)).or(Some(NONE)), trail);
        if let Some(last) = queries.last_mut() {
            *last = query;
        }
        Some(Move::Stay)
    };
    match key {
        "down" => to(walk(rows, &query, at, 1), trail),
        "up" => to(walk(rows, &query, at, -1), trail),
        "home" => to(walk(rows, &query, None, 1), trail),
        "end" => to(walk(rows, &query, Some(0), -1), trail),
        "right" => match at.and_then(|i| rows.get(i)) {
            Some(Row::Sub { .. }) => enter(trail, queries),
            _ => Some(Move::Stay),
        },
        "left" => {
            if trail.len() > 1 {
                trail.pop();
                queries.pop();
            }
            Some(Move::Stay)
        }
        "enter" => enter(trail, queries),
        "space" if query.is_empty() => enter(trail, queries),
        "escape" if !query.is_empty() => filter(String::new(), trail, queries),
        "escape" => Some(Move::Close),
        "tab" => Some(Move::Stay),
        "backspace" if !query.is_empty() => {
            let mut query = query;
            query.pop();
            filter(query, trail, queries)
        }
        _ => {
            let typed = if key == "space" { " " } else { typed? };
            filter(query + typed, trail, queries)
        }
    }
}

/// The pointer came over a row: what is open now is `path`, so a sibling's submenu closes.
fn over(path: String) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    move |entered, window, cx| {
        if *entered && cx.try_global::<OpenSub>().is_none_or(|o| o.0 != path) {
            cx.set_global(OpenSub(path.clone()));
            window.refresh();
        }
    }
}

pub type Pick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type CloseMenu = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

fn rows(
    root: &str,
    prefix: &str,
    level: &str,
    pos: &[usize],
    list: &[Row],
    pick: &dyn Fn(usize) -> Pick,
    cx: &App,
) -> Vec<AnyElement> {
    let p = theme::palette(cx);
    let opened = cx.try_global::<OpenSub>().map_or("", |o| o.0.as_str());
    let keys = cx.try_global::<Keys>();
    let steered = keys.is_some_and(|k| k.root == root && !k.trail.is_empty());
    let marked = keys.and_then(|k| k.here(root, pos));
    let query = keys.map_or("", |k| k.query(root, pos));
    let none = !list.iter().any(|r| kept(r, query));
    let text = |row: &Row| {
        let label = label(row);
        let hits = if query.is_empty() { None } else { matches(query, &label) }.unwrap_or_default();
        let style = HighlightStyle { background_color: Some(p.search_match), ..Default::default() };
        let part = |at: Range<usize>| {
            let shown = hits.iter().filter(|r| at.start <= r.start && r.end <= at.end);
            let shown: Vec<_> = shown.map(|r| (r.start - at.start..r.end - at.start, style)).collect();
            StyledText::new(label[at].to_owned()).with_highlights(shown)
        };
        let Some((lead, rest)) = lead(row, &label) else { return part(0..label.len()).into_any_element() };
        div()
            .flex()
            .flex_row()
            .child(div().w(metrics::ICON).flex_none().child(part(lead)))
            .child(div().min_w_0().truncate().child(part(rest)))
            .into_any_element()
    };
    let typed = (!query.is_empty()).then(|| {
        let key = format!("{prefix}-query");
        div()
            .debug_selector(move || key)
            .flex_none()
            .h(px(QUERY))
            .px(px(8.))
            .text_size(metrics::fs_small())
            .text_color(if none { p.danger } else { p.fg_muted })
            .child(query.to_owned())
            .into_any_element()
    });
    let rows = list.iter().enumerate().filter(|(_, row)| kept(row, query)).map(|(n, row)| match row {
        Row::Sep => div().flex_none().h(px(1.)).mx(px(4.)).my(px(4.)).bg(p.border_popup).into_any_element(),
        Row::Item { id, hint, enabled, active, key, .. } => {
            let key = key.clone().unwrap_or_else(|| format!("{prefix}-{id}"));
            let check = format!("{key}-check");
            let base = div()
                .id(SharedString::from(key.clone()))
                .debug_selector(move || key.clone())
                .on_hover(over(level.to_owned()))
                .flex_none()
                .h(px(ROW))
                .px(px(8.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(16.))
                .rounded(metrics::control_radius())
                .child(div().flex_1().truncate().child(text(row)))
                .when(*active, |d| d.child(div().debug_selector(move || check.clone()).child("\u{2713}")))
                .children(hint.clone().map(|h| div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(h)));
            let lit = if steered { marked == Some(n) } else { *active };
            let base = if lit { base.bg(p.hover) } else { base };
            if *enabled {
                let run = pick(*id);
                base.cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .on_click(pick(*id))
                    .on_mouse_up(MouseButton::Right, move |_, window, cx| {
                        if end_right_drag(cx) {
                            run(&ClickEvent::default(), window, cx)
                        }
                    })
                    .into_any_element()
            } else {
                base.text_color(p.fg_muted).into_any_element()
            }
        }
        Row::Sub { rows: inner, .. } => {
            let group = SharedString::from(format!("{prefix}-sub-{n}"));
            let path = format!("{level}{prefix}-sub-{n}/");
            let open = opened.starts_with(&path) || keys.is_some_and(|k| k.inside(root, pos, n));
            let lit = marked == Some(n) && steered;
            let mut deeper = pos.to_vec();
            deeper.push(n);
            div()
                .id(group.clone())
                .on_hover(over(path.clone()))
                .on_mouse_up(MouseButton::Left, {
                    let path = path.clone();
                    move |_, window, cx| {
                        cx.set_global(Hold);
                        cx.set_global(OpenSub(path.clone()));
                        window.refresh();
                    }
                })
                .debug_selector({
                    let key = group.to_string();
                    move || key
                })
                .relative()
                .flex_none()
                .h(px(ROW))
                .px(px(8.))
                .flex()
                .flex_row()
                .items_center()
                .rounded(metrics::control_radius())
                .when(open || lit, |d| d.bg(p.hover))
                .hover(|d| d.bg(p.hover))
                .child(div().flex_1().child(text(row)))
                .child(icons_chevron(cx))
                .when(open, |d| {
                    d.child(
                        div().absolute().left_full().top(px(-4.)).child(
                            deferred(anchored().snap_to_window_with_margin(px(8.)).child(Level::new(
                                &format!("{prefix}-{n}"),
                                inner,
                                keys.map_or("", |k| k.query(root, &deeper)),
                                frame(Vec::new(), cx).on_mouse_up(MouseButton::Right, |_, _, cx| {
                                    end_right_drag(cx);
                                }),
                                rows(root, &format!("{prefix}-{n}"), &path, &deeper, inner, pick, cx),
                            )))
                            .with_priority(3),
                        ),
                    )
                })
                .into_any_element()
        }
    });
    typed.into_iter().chain(rows).collect()
}

fn icons_chevron(cx: &App) -> impl IntoElement {
    div().text_color(theme::palette(cx).fg_muted).child("\u{203A}")
}

pub fn frame(children: Vec<AnyElement>, cx: &App) -> Div {
    let p = theme::palette(cx);
    div()
        .min_w(px(200.))
        .occlude()
        .flex()
        .flex_col()
        .p(px(4.))
        .rounded(metrics::POPUP_RADIUS)
        .border_1()
        .border_color(p.border_popup)
        .bg(p.popup)
        .shadow(theme::popup_shadow(theme::is_dark(cx)))
        .text_color(p.fg)
        .text_size(metrics::fs_ui())
        .children(children)
}

/// The menu at `at` (window coordinates); `pick(id)` makes the click handler of an item, `close` runs on a click outside.
/// While it is shown it answers the keyboard (see [`step`]) before anything else sees a key, so typed text does not reach
/// the editor behind it.
pub fn menu(
    prefix: &str,
    at: Point<Pixels>,
    list: &[Row],
    pick: impl Fn(usize) -> Pick,
    close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    // A submenu hangs outside the bounds of the menu. Closing on the press would take its item away before the click,
    // so the left button closes on release, in the same event that runs the item.
    let close = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
        release(cx);
        close(window, cx)
    });
    let mut ids = Vec::new();
    collect(list, &mut ids);
    let picks: std::rc::Rc<Vec<(usize, Pick)>> = std::rc::Rc::new(ids.into_iter().map(|id| (id, pick(id))).collect());
    let pick = |id| -> Pick {
        let run = pick(id);
        Box::new(move |event, window, cx| {
            release(cx);
            run(event, window, cx)
        })
    };
    let (on_press, on_drop) = (close.clone(), close.clone());
    let (root, rows_now, key_close) = (prefix.to_owned(), list.to_vec(), close.clone());
    let first_lit = list.iter().position(|r| matches!(r, Row::Item { active: true, .. }));
    let opening = scroll_of(prefix);
    let body = frame(Vec::new(), cx)
        .id(SharedString::from(format!("{prefix}-scroll")))
        .debug_selector({
            let key = prefix.to_owned();
            move || key
        })
        .on_mouse_down_out(move |event, window, cx| {
            if event.button == MouseButton::Left { cx.set_global(LeftPress) } else { on_press(window, cx) }
        })
        .on_mouse_up(MouseButton::Right, |_, _, cx| {
            end_right_drag(cx);
        })
        .on_mouse_up_out(MouseButton::Right, move |_, window, cx| {
            // A submenu lies outside these bounds: its own handlers, which run after this one, end the drag.
            let close = on_drop.clone();
            window.defer(cx, move |window, cx| {
                if end_right_drag(cx) {
                    close(window, cx)
                }
            })
        })
        .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
            if !cx.has_global::<LeftPress>() {
                return;
            }
            // A click on a submenu row keeps the menu: its own handler, which runs after this one, says so.
            let close = close.clone();
            window.defer(cx, move |window, cx| {
                if cx.has_global::<Hold>() {
                    cx.remove_global::<Hold>();
                } else {
                    close(window, cx)
                }
            })
        })
        .child(
            canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Capture {
                        } else if event.pressed_button != Some(MouseButton::Right) {
                            end_right_drag(cx);
                        } else if (event.position - at).magnitude() > RIGHT_DRAG.into() {
                            cx.set_global(RightDrag);
                        }
                    });
                    let name = root.clone();
                    let away = key_close.clone();
                    let guard =
                        window.use_keyed_state(SharedString::from(format!("{root}-keys")), cx, move |window, cx| {
                            if let Some(row) = first_lit {
                                opening.scroll_to_item(row);
                                window.defer(cx, |window, _| window.refresh());
                            }
                            let leave = away.clone();
                            cx.observe_window_activation(window, move |_, window, cx| {
                                if !window.is_window_active() {
                                    leave(window, cx);
                                }
                            })
                            .detach();
                            let gone = name.clone();
                            cx.on_release(move |_: &mut Guard, cx| {
                                // Its submenus are kept under names that begin with its own.
                                SCROLLS.with(|s| s.borrow_mut().retain(|name, _| !name.starts_with(&gone)));
                                if cx
                                    .try_global::<Keys>()
                                    .and_then(|k| k.active.as_ref())
                                    .is_some_and(|a| a.root == name)
                                {
                                    release(cx);
                                }
                            })
                            .detach();
                            Guard
                        });
                    let _ = guard;
                    let active = Active {
                        window: window.window_handle(),
                        root: root.clone(),
                        rows: rows_now.clone(),
                        picks: picks.clone(),
                        close: key_close.clone(),
                    };
                    listen(active, cx);
                },
            )
            .absolute()
            .size_0(),
        );
    let query = cx.try_global::<Keys>().map_or("", |k| k.query(prefix, &[]));
    let body = Level::new(prefix, list, query, body, rows(prefix, prefix, "", &[], list, &pick, cx));
    // The pointer is over the menu from the start, so what opened it neither stays lit nor shows its tooltip.
    let at = at - point(px(2.), px(2.));
    deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(body)).with_priority(2)
}

struct Guard;

/// The heights of a row, of a separator with its margins, and of the line that shows the typed filter.
const ROW: f32 = 28.;
const SEPARATOR: f32 = 9.;
const QUERY: f32 = 22.;
/// The strip above and below rows that scroll.
const EDGE: f32 = 14.;

fn scroll_of(prefix: &str) -> ScrollHandle {
    SCROLLS.with(|s| s.borrow_mut().entry(prefix.to_owned()).or_default().clone())
}

/// One level of a menu, never taller than the window. Rows that do not fit scroll between two edges, whose arrows
/// say on which side there are more.
#[derive(IntoElement)]
struct Level<E: ParentElement + IntoElement + 'static> {
    prefix: String,
    height: f32,
    frame: E,
    rows: Vec<AnyElement>,
}

impl<E: ParentElement + IntoElement + 'static> Level<E> {
    fn new(prefix: &str, list: &[Row], query: &str, frame: E, rows: Vec<AnyElement>) -> Self {
        let shown = || list.iter().filter(|r| kept(r, query));
        let separators = shown().filter(|r| matches!(r, Row::Sep)).count();
        let items = shown().count() - separators;
        let typed = if query.is_empty() { 0. } else { QUERY };
        let height = items as f32 * ROW + separators as f32 * SEPARATOR + typed;
        Self { prefix: prefix.to_owned(), height, frame, rows }
    }
}

impl<E: ParentElement + IntoElement + 'static> RenderOnce for Level<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // The margins to the window, and the padding and border of the frame.
        let most = f32::from(window.viewport_size().height) - 2. * 8. - 10.;
        let scroll = scroll_of(&self.prefix);
        let list = div()
            .id(SharedString::from(format!("{}-rows", self.prefix)))
            .flex()
            .flex_col()
            .track_scroll(&scroll)
            .children(self.rows);
        if self.height <= most {
            return self.frame.child(list);
        }
        let view = (most - 2. * EDGE).max(ROW);
        let above = -f32::from(scroll.offset().y);
        let p = *theme::palette(cx);
        let edge = |name: &'static str, icon: &'static str, more: bool| {
            let key = format!("{}-{name}", self.prefix);
            let arrow = more.then(|| {
                let icon = crate::ui::icons::icon_tinted(icon, px(12.), Some(p.fg_muted), cx);
                div().debug_selector(move || key).child(icon)
            });
            let strip = div().flex_none().h(px(EDGE)).flex().items_center().justify_center();
            strip.border_color(p.border_popup).children(arrow)
        };
        self.frame
            .child(edge("above", "chevron-up", above > 1.).border_b_1())
            .child(list.h(px(view)).overflow_y_scroll())
            .child(edge("below", "chevron-down", above + view < self.height - 1.).border_t_1())
    }
}

thread_local! {
    static SCROLLS: std::cell::RefCell<std::collections::HashMap<String, ScrollHandle>> = Default::default();
}

struct Hold;

impl Global for Hold {}

fn collect(list: &[Row], ids: &mut Vec<usize>) {
    for row in list {
        match row {
            Row::Item { id, enabled: true, .. } => ids.push(*id),
            Row::Sub { rows, .. } => collect(rows, ids),
            _ => {}
        }
    }
}

/// Called while the menu paints: remembers the menu for the keyboard and installs the one key interceptor of the app.
fn listen(active: Active, cx: &mut App) {
    if !cx.has_global::<Keys>() {
        cx.set_global(Keys::default());
    }
    let first = cx.global::<Keys>().watch.is_none();
    cx.global_mut::<Keys>().active = Some(active);
    if first {
        let watch = cx.intercept_keystrokes(on_key);
        cx.global_mut::<Keys>().watch = Some(watch);
    }
}

/// The enabled row of the open levels that shows the shortcut `key`, from the innermost level outward: it runs in place of
/// the app's binding, which would act on what has the focus.
fn own_row(list: &[Row], trail: &[usize], key: &Keystroke) -> Option<usize> {
    let pressed = crate::shell::ctxmenu::keystroke_label(key);
    (0..=trail.len().saturating_sub(1)).rev().find_map(|depth| {
        level(list, &trail[..trail.len().min(depth + 1)]).iter().find_map(|row| match row {
            Row::Item { id, hint: Some(hint), enabled: true, .. } if *hint == pressed => Some(*id),
            _ => None,
        })
    })
}

fn run_row(id: usize, picks: std::rc::Rc<Vec<(usize, Pick)>>, window: &mut Window, cx: &mut App) {
    cx.stop_propagation();
    if let Some((_, run)) = picks.iter().find(|(i, _)| *i == id) {
        run(&ClickEvent::default(), window, cx);
    }
}

fn on_key(event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
    let Some(keys) = cx.try_global::<Keys>() else { return };
    let Some(active) = keys.active.as_ref() else { return };
    if active.window != window.window_handle() {
        return;
    }
    let key = &event.keystroke;
    let mut trail = if keys.root == active.root { keys.trail.clone() } else { Vec::new() };
    let mut queries = if trail.is_empty() { Vec::new() } else { keys.queries.clone() };
    let erase = key.key == "backspace" && queries.last().is_some_and(|q| !q.is_empty());
    if erase && (key.modifiers.alt || key.modifiers.control) {
        // The last word goes; the key itself then takes the space before it.
        if let Some(query) = queries.last_mut() {
            let first = query.chars().next().map_or(0, char::len_utf8);
            query.truncate(query.trim_end().rfind(' ').map_or(first, |i| i + 1));
        }
    } else if erase && key.modifiers.platform {
        if let Some(query) = queries.last_mut() {
            *query = query.chars().take(1).collect();
        }
    } else if key.modifiers.platform || key.modifiers.control || key.modifiers.alt {
        if let Some(id) = own_row(&active.rows, &trail, key) {
            return run_row(id, active.picks.clone(), window, cx);
        }
        // Shortcuts of the app still run, and the menu closes. Those that edit the text behind it do not.
        let close = active.close.clone();
        if matches!(key.key.as_str(), "x" | "v" | "z" | "y" | "backspace" | "delete") {
            cx.stop_propagation();
        }
        return close(window, cx);
    }
    let typed = key.key_char.as_deref().or(Some(key.key.as_str())).filter(|c| c.chars().count() == 1);
    if typed.is_none()
        && !erase
        && let Some(id) = own_row(&active.rows, &trail, key)
    {
        return run_row(id, active.picks.clone(), window, cx);
    }
    if trail.is_empty() {
        let lit = active.rows.iter().position(|r| matches!(r, Row::Item { active: true, .. }));
        trail.extend(lit);
    }
    let (root, rows, picks, close) =
        (active.root.clone(), active.rows.clone(), active.picks.clone(), active.close.clone());
    cx.stop_propagation();
    let Some(next) = step(&rows, &mut trail, &mut queries, &key.key, typed) else { return };
    match next {
        Move::Close => return close(window, cx),
        Move::Run(id) => {
            if let Some((_, run)) = picks.iter().find(|(i, _)| *i == id) {
                run(&ClickEvent::default(), window, cx);
            }
            return;
        }
        Move::Stay => {}
    }
    let innermost = level(&rows, &trail);
    let mut level = String::new();
    let mut sub = root.clone();
    for &n in &trail[..trail.len().saturating_sub(1)] {
        level = format!("{level}{sub}-sub-{n}/");
        sub = format!("{sub}-{n}");
    }
    cx.set_global(OpenSub(level));
    if let (Some(row), Some(handle)) = (trail.last(), SCROLLS.with(|s| s.borrow().get(&sub).cloned())) {
        let query = queries.last().map_or("", String::as_str);
        let above = innermost.iter().take(*row).filter(|r| kept(r, query)).count();
        handle.scroll_to_item(above + usize::from(!query.is_empty()));
    }
    let keys = cx.global_mut::<Keys>();
    keys.root = root;
    keys.trail = trail;
    keys.queries = queries;
    window.refresh();
}

/// `text` with the key symbols of macOS written as the names of the keys elsewhere: `⇧F6` is `Shift+F6`.
pub fn key_names(text: &str) -> String {
    if cfg!(target_os = "macos") { text.to_owned() } else { spelled(text) }
}

fn spelled(text: &str) -> String {
    const MODIFIERS: [(&str, &str); 3] = [("\u{2303}\u{2318}", "Ctrl+"), ("\u{2325}", "Alt+"), ("\u{21E7}", "Shift+")];
    let mut out = String::new();
    let mut held = [false; 3];
    for c in text.chars() {
        if let Some(i) = MODIFIERS.iter().position(|(symbols, _)| symbols.contains(c)) {
            held[i] = true;
            continue;
        }
        for (held, (_, name)) in held.iter_mut().zip(MODIFIERS) {
            if std::mem::take(held) {
                out.push_str(name);
            }
        }
        match c {
            '\u{21A9}' => out.push_str("Enter"),
            '\u{238B}' => out.push_str("Esc"),
            '\u{232B}' => out.push_str("Backspace"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn key_symbols_are_spelled_out() {
        assert_eq!(super::spelled("\u{21e7}F6"), "Shift+F6");
        assert_eq!(super::spelled("Reformat (\u{21e7}\u{2318}L)"), "Reformat (Ctrl+Shift+L)");
        assert_eq!(super::spelled("Next (\u{21a9}), \u{238b}"), "Next (Enter), Esc");
    }

    #[core::prelude::v1::test]
    fn a_data_row_named_like_a_catalog_key_keeps_its_name_in_russian() {
        crate::app::locale::set("ru");
        let rows = [Row::item(1, "Update"), Row::data(2, "Update"), Row::data(3, "Delete")];
        let shown: Vec<_> = rows.iter().map(|r| label(r).to_string()).collect();
        let mut trail = Vec::new();
        let by_letter = step(&rows, &mut trail, &mut Vec::new(), "u", Some("u"));
        crate::app::locale::set("en");
        assert_eq!(shown, ["Обновить", "Update", "Delete"]);
        assert!(matches!(by_letter, Some(Move::Stay)) && trail == [1]);
    }

    #[core::prelude::v1::test]
    fn typing_matches_a_part_or_the_starts_of_words() {
        assert_eq!(matches("ew", "New Project"), Some(vec![1..2, 2..3]));
        assert_eq!(matches("np", "New Project"), Some(vec![0..1, 4..5]));
        assert_eq!(matches("nepr", "New Project"), Some(vec![0..1, 1..2, 4..5, 5..6]));
        assert_eq!(matches("удл", "Удалить"), None);
        assert_eq!(matches("УДА", "Удалить").map(|m| m.len()), Some(3));
        assert_eq!(matches("wj", "New Project"), None);
    }

    #[core::prelude::v1::test]
    fn typed_text_filters_the_open_level_and_escape_clears_it_first() {
        let inner = vec![Row::item(5, "Copy Path"), Row::item(6, "Copy Reference")];
        let rows =
            [Row::item(1, "Cut"), Row::Sep, Row::Sub { label: "Copy".into(), rows: inner }, Row::item(3, "Paste")];
        let (mut trail, mut queries) = (vec![0], Vec::new());
        let mut press = |key: &str, typed: Option<&str>| {
            let next = step(&rows, &mut trail, &mut queries, key, typed);
            (matches!(next, Some(Move::Close)), trail.clone(), queries.clone())
        };
        assert_eq!(press("c", Some("c")).1, [0], "the first one that starts with it");
        assert_eq!(press("o", Some("o")).1, [2]);
        assert_eq!(press("down", None).1, [2], "the arrows pass over hidden rows");
        assert_eq!(press("right", None), (false, vec![2, 0], vec!["co".into(), String::new()]));
        assert_eq!(press("f", Some("f")).1, [2, 1], "a submenu filters its own rows");
        assert_eq!(press("x", Some("x")).1, [2, NONE]);
        assert_eq!(press("backspace", None).1, [2, 1]);
        assert_eq!(press("left", None), (false, vec![2], vec!["co".into()]));
        assert_eq!(press("escape", None), (false, vec![0], vec![String::new()]));
        assert!(press("escape", None).0);
    }
}
