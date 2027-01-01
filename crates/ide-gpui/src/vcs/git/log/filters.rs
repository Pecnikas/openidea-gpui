//! The filter bar of the log.

use super::*;
use crate::vcs::git::log::load::DAY_MS;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FilterKind {
    Branch,
    User,
    Date,
}

const DATE_PRESETS: [(&str, u32); 4] =
    [("Last 24 Hours", 1), ("Last 7 Days", 7), ("Last 30 Days", 30), ("Last Year", 365)];

impl LogPanel {
    pub(super) fn set_filter(&mut self, edit: impl FnOnce(&mut LogFilter), cx: &mut Context<Self>) {
        let mut filter = self.git.read(cx).filter.clone();
        edit(&mut filter);
        self.git.update(cx, |g, cx| g.set_filter(filter, cx));
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
    }

    pub(super) fn filter_options(&self, kind: FilterKind, cx: &App) -> Vec<String> {
        let git = self.git.read(cx);
        match kind {
            FilterKind::Branch => git.branches.iter().map(|b| b.name.clone()).collect(),
            FilterKind::User => git.people(),
            FilterKind::Date => DATE_PRESETS.iter().map(|(l, _)| (*l).to_owned()).collect(),
        }
    }

    pub(super) fn pick_filter(&mut self, kind: FilterKind, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let at = match self.menu.take() {
            Some(Menu::Filter(_, at)) => at,
            _ => Point::default(),
        };
        let options = self.filter_options(kind, cx);
        if id == options.len() + 1 && kind != FilterKind::Date {
            return self.open_chooser(kind == FilterKind::User, at, window, cx);
        }
        if id == options.len() + 1 {
            self.range_open = true;
            self.range_error = None;
            cx.notify();
            return;
        }
        let chosen = id.checked_sub(1).and_then(|i| options.get(i).cloned());
        self.set_filter(
            |f| match kind {
                FilterKind::Branch => f.set_branches(chosen.into_iter().collect()),
                FilterKind::User => f.set_authors(chosen.into_iter().collect()),
                FilterKind::Date => {
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0., |d| d.as_millis() as f64);
                    let preset = id.checked_sub(1).and_then(|i| DATE_PRESETS.get(i));
                    f.since_ms = preset.map(|(_, days)| now - f64::from(*days) * DAY_MS);
                    f.until_ms = None;
                    f.date_label = preset.map(|(label, _)| (*label).to_owned());
                }
            },
            cx,
        );
    }

    /// The inline form of the web's "Filter by Date" dialog: From and To, `YYYY-MM-DD`, either may be empty.
    pub fn apply_range(&mut self, cx: &mut Context<Self>) {
        let (from, to) = (self.from.read(cx).value().to_string(), self.to.read(cx).value().to_string());
        match day_range(&from, &to) {
            Ok((after, before)) => {
                self.range_open = false;
                self.range_error = None;
                self.set_filter(
                    |f| {
                        f.since_ms = after;
                        f.until_ms = before;
                        f.date_label = Some(range_label(after, before));
                    },
                    cx,
                );
            }
            Err(e) => self.range_error = Some(e),
        }
        cx.notify();
    }

    pub fn range_error(&self) -> Option<&'static str> {
        self.range_error
    }

    pub fn range_inputs(&self) -> (&Entity<InputState>, &Entity<InputState>) {
        (&self.from, &self.to)
    }

    pub fn open_range(&mut self, cx: &mut Context<Self>) {
        self.range_open = true;
        self.range_error = None;
        cx.notify();
    }

    fn filter_button(
        &self,
        id: &'static str,
        label: &'static str,
        value: Option<String>,
        kind: FilterKind,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let on = value.is_some();
        Button::new(id)
            .ghost()
            .small()
            .selected(on)
            .max_w(px(220.))
            .label(value.map_or_else(|| label.to_owned(), |v| format!("{label}: {v}")))
            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                let at = e.position();
                if kind == FilterKind::User {
                    this.git.update(cx, |g, cx| g.want_users(cx));
                }
                this.menu = Some(Menu::Filter(kind, point(at.x, at.y + px(8.))));
                cx.notify();
            }))
    }

    pub(super) fn filter_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let f = self.git.read(cx).filter.clone();
        let since = f.date_label.clone();
        let (compare, info) = {
            let g = self.git.read(cx);
            (g.compare.clone(), g.update_info.clone())
        };
        let ranged = compare.is_some() || info.is_some();
        let range_row = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(28.))
            .overflow_hidden()
            .debug_selector(|| "git-range-bar".to_owned())
            .border_b_1()
            .border_color(p.border)
            .when_some(info, |d, (range, count)| {
                d.child(
                    Button::new("git-update-info")
                        .ghost()
                        .small()
                        .selected(f.range.as_deref() == Some(range.as_str()))
                        .label(format!("Update Info: {count} {}", if count == 1 { "commit" } else { "commits" }))
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.show_update_info(cx)))),
                )
                .child(
                    Button::new("git-update-info-close")
                        .ghost()
                        .small()
                        .label("Close")
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.end_update_info(cx)))),
                )
            })
            .when_some(compare, |d, (other, current)| {
                let incoming = f.range.as_deref() == Some(format!("{current}..{other}").as_str());
                d.child(
                    Button::new("git-compare-in")
                        .ghost()
                        .small()
                        .selected(incoming)
                        .label(format!("In {other}, not in {current}"))
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.compare_side(true, cx)))),
                )
                .child(
                    Button::new("git-compare-out")
                        .ghost()
                        .small()
                        .selected(!incoming)
                        .label(format!("In {current}, not in {other}"))
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.compare_side(false, cx)))),
                )
                .child(
                    Button::new("git-compare-close")
                        .ghost()
                        .small()
                        .label("Close")
                        .on_click(cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.end_compare(cx)))),
                )
                .child(
                    div().debug_selector(|| "git-compare-diff".to_owned()).child(
                        Button::new("git-compare-diff").ghost().small().label("Show Branch Diff").on_click(
                            cx.listener(|this, _, _, cx| this.git.update(cx, |g, cx| g.show_branch_diff(cx))),
                        ),
                    ),
                )
            });
        let bar = div()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(32.))
            // In a narrow window the last buttons are reached by scrolling.
            .id("git-filter-bar")
            .overflow_x_scroll()
            .debug_selector(|| "git-filter-bar".to_owned())
            .border_b_1()
            .border_color(p.border)
            .child(div().flex_1().min_w(px(110.)).child(Input::new(&self.text)))
            .child(
                Button::new("git-filter-regex")
                    .ghost()
                    .small()
                    .selected(f.regex)
                    .label(".*")
                    .on_click(cx.listener(|this, _, _, cx| this.apply_toggle(true, cx))),
            )
            .child(
                Button::new("git-filter-case")
                    .ghost()
                    .small()
                    .selected(f.match_case)
                    .label("Cc")
                    .on_click(cx.listener(|this, _, _, cx| this.apply_toggle(false, cx))),
            )
            .child(self.filter_button("git-filter-branch", "Branch", joined(f.branches()), FilterKind::Branch, cx))
            .child(self.filter_button("git-filter-user", "User", joined(f.authors()), FilterKind::User, cx))
            .child(self.filter_button("git-filter-date", "Date", since, FilterKind::Date, cx))
            .child(
                div().debug_selector(|| "git-filter-paths".to_owned()).child(
                    Button::new("git-filter-paths")
                        .ghost()
                        .small()
                        .selected(f.path.is_some())
                        .label("Paths")
                        .when_some(f.path.clone(), |b, first| {
                            b.tooltip(std::iter::once(first).chain(f.more_paths.clone()).collect::<Vec<_>>().join("\n"))
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.paths_open = !this.paths_open;
                            if this.paths_open {
                                this.paths.update(cx, |i, cx| i.focus(window, cx));
                            }
                            cx.notify();
                        })),
                ),
            )
            .when(self.paths_open, |d| d.child(div().w(px(160.)).child(Input::new(&self.paths))))
            .child(div().flex_1())
            .child(
                Button::new("git-filter-refresh")
                    .ghost()
                    .small()
                    .label("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .child(
                Button::new("git-filter-cherry")
                    .ghost()
                    .small()
                    .label("Cherry-Pick")
                    .disabled(self.git.read(cx).selected.is_none())
                    .on_click(cx.listener(|this, _, _, cx| {
                        let ids = this.git.read(cx).selected.iter().cloned().collect::<Vec<_>>();
                        let ids = ids.first().map(|id| this.selection_of(id)).unwrap_or_default();
                        this.git.update(cx, |g, cx| g.cherry_pick(ids, cx));
                    })),
            )
            .child(Button::new("git-filter-sort").ghost().small().label("Sort").on_click(cx.listener(
                |this, e: &ClickEvent, _, cx| {
                    let at = e.position();
                    this.menu = Some(Menu::Sort(point(at.x, at.y + px(8.))));
                    cx.notify();
                },
            )))
            .child(Button::new("git-filter-view").ghost().small().label("View").on_click(cx.listener(
                |this, e: &ClickEvent, _, cx| {
                    let at = e.position();
                    this.menu = Some(Menu::View(point(at.x, at.y + px(8.))));
                    cx.notify();
                },
            )))
            .when(self.range_open, |d| {
                d.child(div().w(px(120.)).child(Input::new(&self.from)))
                    .child(div().w(px(120.)).child(Input::new(&self.to)))
                    .child(
                        Button::new("git-filter-range-ok")
                            .ghost()
                            .small()
                            .label("OK")
                            .on_click(cx.listener(|this, _, _, cx| this.apply_range(cx))),
                    )
                    .when_some(self.range_error, |d, e| {
                        d.child(div().text_color(p.danger).debug_selector(|| "git-range-error".to_owned()).child(e))
                    })
            });
        div().flex_none().flex().flex_col().when(ranged, |d| d.child(range_row)).child(bar)
    }

    pub fn pick_sort(&mut self, id: usize, cx: &mut Context<Self>) {
        self.menu = None;
        self.set_filter(
            |f| match id {
                0 => f.order = LogOrder::Date,
                1 => f.order = LogOrder::Topo,
                2 => f.order = LogOrder::Standard,
                3 => f.first_parent = !f.first_parent,
                _ => f.no_merges = !f.no_merges,
            },
            cx,
        );
        cx.notify();
    }

    pub fn pick_view(&mut self, id: usize, cx: &mut Context<Self>) {
        self.menu = None;
        match id {
            0 => self.show_author = !self.show_author,
            1 => self.show_date = !self.show_date,
            3 => self.show_hash = !self.show_hash,
            4 => self.show_signature = !self.show_signature,
            5 => self.show_checks = !self.show_checks,
            6 => self.show_pipelines = !self.show_pipelines,
            _ => self.set_cherry(!self.cherry_on, cx),
        }
        cx.notify();
    }

    pub(super) fn pick_column(&mut self, col: Col, id: usize, cx: &mut Context<Self>) {
        self.menu = None;
        match id {
            0 | 1 => self.move_column(col, id == 1),
            2 => self.set_width(col, col.default_width()),
            _ => match col {
                Col::Author => self.show_author = false,
                Col::Date => self.show_date = false,
                Col::Hash => self.show_hash = false,
                Col::Signature => self.show_signature = false,
                Col::Checks => self.show_checks = false,
                Col::Pipelines => self.show_pipelines = false,
            },
        }
        cx.notify();
    }

    fn apply_toggle(&mut self, regex: bool, cx: &mut Context<Self>) {
        self.set_filter(
            |f| {
                if regex {
                    f.regex = !f.regex;
                } else {
                    f.match_case = !f.match_case;
                }
            },
            cx,
        );
    }
}
