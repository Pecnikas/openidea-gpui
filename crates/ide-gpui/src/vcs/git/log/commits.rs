//! The list of commits: its rows with graph, chips and columns, and the selection in it.

use super::*;

/// The height of a branch or tag chip.
const CHIP: f32 = 18.;

/// `--log-subject-min` of the web, 10ch.
const SUBJECT_MIN: f32 = 70.;

/// The least the commit column keeps, chips and message: in a narrow window the text columns give way to it.
const COMMIT_MIN: f32 = 140.;

pub const LANE: f32 = 14.;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Col {
    Author,
    Date,
    Hash,
    Signature,
    Checks,
    Pipelines,
}

impl Col {
    fn title(self) -> &'static str {
        match self {
            Col::Author => "Author",
            Col::Date => "Date",
            Col::Hash => "Hash",
            Col::Signature => "Signature",
            Col::Checks => "GitHub Commit Checks",
            Col::Pipelines => "GitLab Pipelines",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Col::Author => "git-resize-author",
            Col::Date => "git-resize-date",
            Col::Hash => "git-resize-hash",
            Col::Signature => "git-resize-signature",
            Col::Checks => "git-resize-checks",
            Col::Pipelines => "git-resize-pipelines",
        }
    }

    pub(super) fn default_width(self) -> f32 {
        match self {
            Col::Author => 130.,
            Col::Date => 140.,
            Col::Hash => 72.,
            Col::Signature => 100.,
            Col::Checks | Col::Pipelines => 44.,
        }
    }
}

const MIN_COL: f32 = 40.;

const MAX_COL: f32 = 800.;

struct ColDrag;

#[derive(Clone, Copy)]
pub(super) struct ColResize {
    start_x: f32,
    col: Col,
    start_w: f32,
    prev: Option<(Col, f32)>,
}

struct Ghost;

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl LogPanel {
    /// The commits an action of the menu applies to: the picked ones when `id` is among them.
    pub fn selection_of(&self, id: &str) -> Vec<String> {
        if self.picks.iter().any(|p| p == id) { self.picks.clone() } else { vec![id.to_owned()] }
    }

    pub fn pick(&mut self, id: String, shift: bool, toggle: bool, cx: &mut Context<Self>) {
        let (shown, ids): (Option<String>, Vec<String>) = {
            let g = self.git.read(cx);
            (g.selected.clone(), g.log.iter().map(|c| c.id.clone()).collect())
        };
        if toggle {
            if self.picks.is_empty() {
                self.picks.extend(shown);
            }
            match self.picks.iter().position(|p| *p == id) {
                Some(i) => {
                    self.picks.remove(i);
                }
                None => self.picks.push(id),
            }
        } else if let (true, Some(from)) = (shift, shown.and_then(|s| ids.iter().position(|i| *i == s))) {
            if let Some(to) = ids.iter().position(|i| *i == id) {
                self.picks = ids[from.min(to)..=from.max(to)].to_vec();
            }
        } else {
            self.picks.clear();
            self.git.update(cx, |g, cx| g.show_commit(id, cx));
        }
        cx.notify();
    }

    pub(super) fn commit_rows(&self, id: &str, cx: &App) -> Vec<Row> {
        let many = self.selection_of(id).len() > 1;
        let git = self.git.read(cx);
        let commit = git.log.iter().find(|c| c.id == id);
        if git.shows_svn() {
            return vec![
                Row::item(0, "Copy Revision Number"),
                Row::Sep,
                Row::item(4, if many { "Reverse Merge Revisions" } else { "Reverse Merge Revision" }),
            ];
        }
        let on_head = git.branch_name();
        let heads: Vec<&String> = commit
            .map(|c| {
                c.refs
                    .iter()
                    .filter(|r| git.branches.iter().any(|b| !b.remote && !b.current && &b.name == *r))
                    .collect()
            })
            .unwrap_or_default();
        let short: String = id.chars().take(8).collect();
        let mut checkout: Vec<Row> = heads.iter().enumerate().map(|(i, b)| Row::data(100 + i, (*b).clone())).collect();
        checkout.push(Row::item(8, format!("Revision '{short}'")));
        let remotes: Vec<&str> = git.remotes.iter().map(|r| r.name.as_str()).take(TAG_REMOTES).collect();
        let tags: Vec<Row> = commit
            .map(|c| crate::vcs::git::remotes::tags_of(&c.refs))
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, tag)| {
                let mut rows = vec![Row::item(TAG_DELETE + i, "Delete Tag\u{2026}")];
                if !remotes.is_empty() {
                    rows.push(Row::Sep);
                }
                rows.extend(
                    remotes.iter().enumerate().map(|(r, name)| Row::item(tag_push(i, r), format!("Push to {name}"))),
                );
                Row::Sub { label: format!("Tag '{tag}'"), rows }
            })
            .collect();
        let tag_rows = if tags.is_empty() || many { Vec::new() } else { [vec![Row::Sep], tags].concat() };
        let mut rows = vec![
            Row::item(0, "Copy Revision Number"),
            Row::item(15, "Copy Commit Message"),
            Row::item(1, "Cherry-Pick"),
            Row::Sep,
            Row::Sub { label: "Checkout".into(), rows: checkout },
            Row::item(2, "New Branch\u{2026}"),
            Row::Sep,
            Row::item(13, "Show Repository at Revision").when(!many),
            Row::item(3, "Reset Current Branch to Here\u{2026}"),
            Row::item(4, "Revert Commit"),
            Row::item(5, format!("Rebase '{}' onto Selected Commit\u{2026}", on_head.unwrap_or("HEAD")))
                .when(on_head.is_some()),
            Row::Sep,
            Row::item(9, "Create Patch\u{2026}"),
            Row::item(10, "New Tag\u{2026}"),
            Row::item(11, if many { "Drop Commits" } else { "Drop Commit" }),
            Row::item(12, "Squash Commits\u{2026}").when(many),
            Row::item(14, "Interactively Rebase from Here\u{2026}").when(!many && on_head.is_some()),
            Row::Sep,
            Row::item(6, "Go to Parent Commit").when(commit.is_some_and(|c| !c.parents.is_empty())),
            Row::item(7, "Go to Child Commit"),
        ];
        rows.extend(tag_rows);
        let entries = ui::git_menu(ui::GIT_LOG, &git.backend, cx);
        if !entries.is_empty() {
            rows.push(Row::Sep);
            rows.extend(ui::rows(&entries, PLUGIN));
        }
        rows
    }

    fn graph_cell(&self, row: Option<graph::GraphRow>, head: bool, width: f32, cx: &App) -> impl IntoElement {
        let p = *theme::palette(cx);
        div().w(px(width)).h(px(ROW)).flex_none().child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let Some(row) = &row else { return };
                    let x = |lane: usize| bounds.origin.x + px(LANE / 2. + lane as f32 * LANE);
                    let (top, mid, bottom) =
                        (bounds.origin.y, bounds.origin.y + px(ROW / 2.), bounds.origin.y + px(ROW));
                    let mut line = |from: (Pixels, Pixels), to: (Pixels, Pixels), color: usize| {
                        let mut path = PathBuilder::stroke(px(1.4));
                        path.move_to(point(from.0, from.1));
                        path.line_to(point(to.0, to.1));
                        if let Ok(path) = path.build() {
                            window.paint_path(path, graph::lane_color(color, &p));
                        }
                    };
                    for s in &row.up {
                        line((x(s.from), top), (x(s.to), mid), s.color);
                    }
                    for s in &row.down {
                        line((x(s.from), mid), (x(s.to), bottom), s.color);
                    }
                    let color = graph::lane_color(row.color, &p);
                    let circle = |r: f32, color: Hsla, window: &mut Window| {
                        let at = point(x(row.lane), mid);
                        window.paint_quad(
                            fill(Bounds::centered_at(at, size(px(2. * r), px(2. * r))), color).corner_radii(px(r)),
                        );
                    };
                    circle(if head { 5. } else { 3.8 }, color, window);
                    if head {
                        circle(3., p.island, window);
                        circle(1.8, color, window);
                    }
                },
            )
            .size_full(),
        )
    }

    pub(super) fn chips(&self, refs: &[String], remotes: &HashSet<String>, cx: &App) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        graph::ref_labels(refs, remotes)
            .into_iter()
            .map(|l| {
                let color = match l.kind {
                    RefKind::Head => p.warning,
                    RefKind::Local => p.vcs_added,
                    RefKind::Remote => p.link,
                    RefKind::Tag => p.fg_subtle,
                };
                div()
                    .flex_none()
                    .h(px(CHIP))
                    .line_height(px(CHIP - 2.))
                    .px(px(5.))
                    .rounded(px(3.))
                    .border_1()
                    .border_color(color)
                    .text_color(color)
                    .text_size(metrics::fs_tiny())
                    .child(l.text)
                    .into_any_element()
            })
            .collect()
    }

    fn commit_row(
        &self,
        i: usize,
        graph_width: f32,
        remotes: &HashSet<String>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let git = self.git.read(cx);
        let c = git.log.get(i)?;
        let selected = git.selected.as_deref() == Some(c.id.as_str()) || self.picks.contains(&c.id);
        let head = c.refs.iter().any(|r| r == "HEAD");
        let cell = self.graph_cell(git.graph.get(i).cloned(), head, graph_width, cx);
        let chips = self.chips(&c.refs, remotes, cx);
        let (id, id_right) = (c.id.clone(), c.id.clone());
        let signature = self.signatures.get(&c.id).cloned();
        let check = self.checks.check(&c.id);
        let (summary, author, when, short) = (c.summary.clone(), c.author.clone(), date(c.time_ms), c.short_id.clone());
        Some(
            div()
                .id(("git-row", i))
                .w_full()
                .h(px(ROW))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.))
                .px(px(8.))
                .cursor_pointer()
                .when(selected, |d| d.bg(p.selected))
                .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                .when(self.cherry.as_ref().is_some_and(|unpicked| !unpicked.contains(&c.id)), |d| d.opacity(0.5))
                .child(cell)
                .child(
                    div()
                        .flex_1()
                        .min_w(px(COMMIT_MIN))
                        .overflow_hidden()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .child(
                            // A chip that does not fit wraps out of the row's height: it is left out whole, not cut.
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .gap(px(4.))
                                .content_start()
                                .h(px(CHIP))
                                .max_w(relative(0.7))
                                .overflow_hidden()
                                .children(chips),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(SUBJECT_MIN))
                                .truncate()
                                .debug_selector(move || format!("git-row-summary-{i}"))
                                .child(summary),
                        ),
                )
                .children(self.shown().into_iter().map(|col| {
                    if col == Col::Pipelines {
                        return crate::vcs::gitlab::commit_status::cell(
                            i,
                            self.width(col),
                            self.pipelines.get(&id),
                            cx,
                        );
                    }
                    if col == Col::Checks {
                        let cell = div().w(px(self.width(col))).flex_none().flex().items_center();
                        return match check {
                            Some(check) => cell
                                .id(("git-check", i))
                                .debug_selector(move || format!("git-check-{i}-{}", check.name()))
                                .child(icons::icon(check.icon(), metrics::ICON, cx))
                                .tooltip(theme::tooltip(check.label().to_owned()))
                                .into_any_element(),
                            None => cell.into_any_element(),
                        };
                    }
                    if col == Col::Signature {
                        let code = signature.as_deref().filter(|c| *c != "N");
                        let cell = div().w(px(self.width(col))).flex_none().flex().items_center();
                        return match code {
                            Some(code) => cell
                                .id(("git-signature", i))
                                .debug_selector(move || format!("git-sig-{i}"))
                                .child(icons::icon(
                                    match code {
                                        "G" => "success",
                                        "B" => "error",
                                        _ => "warning",
                                    },
                                    metrics::ICON,
                                    cx,
                                ))
                                .tooltip(theme::tooltip(signature_label(code).to_owned()))
                                .into_any_element(),
                            None => cell.into_any_element(),
                        };
                    }
                    let (text, color) = match col {
                        Col::Author => (author.clone(), p.fg),
                        Col::Date => (when.clone(), p.fg_muted),
                        Col::Hash => (short.clone(), p.fg_muted),
                        Col::Signature | Col::Checks | Col::Pipelines => unreachable!(),
                    };
                    div().w(px(self.width(col))).min_w_0().truncate().text_color(color).child(text).into_any_element()
                }))
                .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    let m = e.modifiers();
                    this.pick(id.clone(), m.shift, m.platform || m.control, cx)
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                        this.menu = Some(Menu::Commit(id_right.clone(), e.position));
                        cx.notify();
                    }),
                )
                .into_any_element(),
        )
    }

    fn width(&self, col: Col) -> f32 {
        match col {
            Col::Author => self.author_width,
            Col::Date => self.date_width,
            Col::Hash => self.hash_width,
            Col::Signature => self.signature_width,
            Col::Checks => self.checks_width,
            Col::Pipelines => self.pipelines_width,
        }
    }

    pub(super) fn set_width(&mut self, col: Col, width: f32) {
        match col {
            Col::Author => self.author_width = width,
            Col::Date => self.date_width = width,
            Col::Hash => self.hash_width = width,
            Col::Signature => self.signature_width = width,
            Col::Checks => self.checks_width = width,
            Col::Pipelines => self.pipelines_width = width,
        }
    }

    pub(super) fn is_shown(&self, col: Col) -> bool {
        match col {
            Col::Author => self.show_author,
            Col::Date => self.show_date,
            Col::Hash => self.show_hash,
            Col::Signature => self.show_signature,
            Col::Checks => self.show_checks,
            Col::Pipelines => self.show_pipelines && self.gitlab_linked,
        }
    }

    pub(super) fn shown(&self) -> Vec<Col> {
        self.order.iter().copied().filter(|c| self.is_shown(*c)).collect()
    }

    pub fn width_of(&self, title: &str) -> Option<f32> {
        [Col::Author, Col::Date, Col::Hash, Col::Signature, Col::Checks, Col::Pipelines]
            .into_iter()
            .find(|c| c.title() == title)
            .map(|c| self.width(c))
    }

    /// The titles of the columns shown, left to right.
    pub fn columns(&self) -> Vec<&'static str> {
        self.shown().into_iter().map(Col::title).collect()
    }

    pub(super) fn move_column(&mut self, col: Col, right: bool) {
        let shown = self.shown();
        let Some(at) = shown.iter().position(|c| *c == col) else { return };
        let Some(over) = (if right { at.checked_add(1) } else { at.checked_sub(1) }).and_then(|i| shown.get(i)) else {
            return;
        };
        let (a, b) = (self.order.iter().position(|c| *c == col), self.order.iter().position(|c| c == over));
        if let Some((a, b)) = a.zip(b) {
            self.order.swap(a, b);
        }
    }

    fn handle(&self, col: Col, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.width(col);
        let shown = self.shown();
        let prev = shown
            .iter()
            .position(|c| *c == col)
            .and_then(|i| i.checked_sub(1))
            .map(|i| (shown[i], self.width(shown[i])));
        div()
            .id(col.id())
            .absolute()
            .left(px(-6.))
            .top_0()
            .h_full()
            .w(px(6.))
            .debug_selector(move || col.id().to_owned())
            .cursor_col_resize()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, _| {
                    this.resize = Some(ColResize { start_x: f32::from(e.position.x), col, start_w: width, prev })
                }),
            )
            .on_drag(ColDrag, |_, _, _, cx| cx.new(|_| Ghost))
    }

    fn header(&self, graph_width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div()
            .id("git-log-header")
            .h(px(ROW))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .border_b_1()
            .border_color(p.border)
            .text_color(p.fg_muted)
            .text_size(metrics::fs_small())
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<ColDrag>, _, cx| {
                let Some(ColResize { start_x, col, start_w, prev }) = this.resize else { return };
                let dx = f32::from(e.event.position.x) - start_x;
                match prev {
                    Some((left, left_w)) => {
                        let new_left = (left_w + dx).clamp(MIN_COL, MAX_COL);
                        this.set_width(left, new_left);
                        this.set_width(col, (start_w - (new_left - left_w)).clamp(MIN_COL, MAX_COL));
                    }
                    None => this.set_width(col, (start_w - dx).clamp(MIN_COL, MAX_COL)),
                }
                cx.notify();
            }))
            .child(div().w(px(graph_width)).flex_none())
            .child(div().flex_1().min_w(px(COMMIT_MIN)).child("Commit"))
            .children(self.shown().into_iter().map(|col| {
                div()
                    .id(col.id().replace("resize", "col"))
                    .debug_selector(move || col.id().replace("resize", "col"))
                    .relative()
                    .w(px(self.width(col)))
                    .h_full()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .when(!matches!(col, Col::Author | Col::Date | Col::Hash), |d| d.flex_none())
                    .child(div().min_w_0().truncate().child(col.title()))
                    .child(self.handle(col, cx))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.menu = Some(Menu::Column(col, e.position));
                            cx.notify();
                        }),
                    )
            }))
    }

    pub fn show_columns(&self) -> (bool, bool) {
        (self.show_author, self.show_date)
    }

    pub(super) fn commit_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let git = self.git.read(cx);
        let (count, empty) = (git.log.len(), git.log.is_empty());
        let graph_width = git.graph.iter().map(|r| r.width).max().unwrap_or(1).max(1) as f32 * LANE;
        let p = *theme::palette(cx);
        let list = uniform_list(
            "git-log-rows",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let (more, len) = {
                    let g = this.git.read(cx);
                    (g.log_more, g.log.len())
                };
                if more && range.end + 10 >= len {
                    this.git.update(cx, |g, cx| g.load_log(false, cx));
                }
                let remotes: HashSet<String> =
                    this.git.read(cx).branches.iter().filter(|b| b.remote).map(|b| b.name.clone()).collect();
                this.ask_signatures(range.clone(), cx);
                this.ask_checks(range.clone(), cx);
                this.ask_pipelines(range.clone(), cx);
                range.filter_map(|i| this.commit_row(i, graph_width, &remotes, cx)).collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        .min_h_0();
        div()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .debug_selector(|| "git-log-column".to_owned())
            .child(self.filter_bar(cx))
            .child(self.header(graph_width, cx))
            .child(if empty {
                div().p_2().text_color(p.fg_muted).child("No commits").into_any_element()
            } else {
                list.into_any_element()
            })
    }
}
