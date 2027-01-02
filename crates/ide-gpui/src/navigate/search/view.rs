//! Drawing the panel: its fields, tabs, results and preview.

use super::*;

impl SearchPanel {
    /// The head of a list of usages: no search form, only what it lists and, from a caret, a way to ask again.
    fn usages_header(&mut self, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let rerun = self.origin.clone().filter(|_| !self.running).map(|(path, at)| {
            div().debug_selector(|| "rerun-usages".to_owned()).child(
                Button::new("rerun-usages").small().label("Rerun").on_click(cx.listener(move |this, _, _, cx| {
                    this.intel.update(cx, |i, cx| i.rerun_usages(path.clone(), at, cx));
                })),
            )
        });
        let cancel = self.running.then(|| {
            div().debug_selector(|| "cancel-usages".to_owned()).child(
                Button::new("cancel-usages").small().label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                    this.cancel();
                    cx.notify();
                })),
            )
        });
        let classified = self.groups.iter().flat_map(|g| &g.hits).any(|h| {
            matches!(h.access, Some(ReferenceAccess::Read | ReferenceAccess::Write | ReferenceAccess::ReadWrite))
        });
        let access = classified.then(|| {
            [
                ("show-read-access", "Show read accesses", false, self.access.0),
                ("show-write-access", "Show write accesses", true, self.access.1),
            ]
            .map(|(icon, tip, write, on)| {
                div().debug_selector(move || icon.to_owned()).child(
                    Button::new(icon)
                        .ghost()
                        .small()
                        .selected(on)
                        .tooltip(tip)
                        .child(crate::ui::icons::icon(icon, crate::ui::theme::metrics::ICON, cx))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_access(write, cx))),
                )
            })
        });
        let imports = self.groups.iter().flat_map(|g| &g.hits).any(|h| is_import_statement(&h.text)).then(|| {
            div().debug_selector(|| "show-import-statements".to_owned()).child(
                Button::new("show-import-statements")
                    .ghost()
                    .small()
                    .selected(self.imports)
                    .tooltip("Show import statements")
                    .child(crate::ui::icons::icon("show-import-statements", crate::ui::theme::metrics::ICON, cx))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_imports(cx))),
            )
        });
        let scope = USAGE_SCOPES.iter().find(|s| s.0 == self.usage_scope).map_or("", |s| s.1);
        let scope = div().debug_selector(|| "usages-scope".to_owned()).child(
            Button::new("usages-scope")
                .ghost()
                .small()
                .selected(self.usage_scope != UsageScope::All)
                .label(crate::app::locale::text(scope))
                .tooltip("Scope")
                .on_click(self.opens_menu(Menu::UsageScope, cx)),
        );
        let options = self.options_button(cx);
        let note = self.cut_short.then(|| {
            div()
                .debug_selector(|| "usages-incomplete".to_owned())
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(crate::app::locale::text("The search ended early, so usages may be missing."))
        });
        let row = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_1()
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.title.clone().unwrap_or_default()),
                    )
                    .child(
                        div()
                            .debug_selector(|| "usages-count".to_owned())
                            .flex_none()
                            .text_color(crate::ui::theme::palette(cx).fg_muted)
                            .child(self.found()),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(scope)
                    .children(access.into_iter().flatten())
                    .children(imports)
                    .children(rerun)
                    .children(cancel)
                    .child(options),
            );
        div()
            .debug_selector(|| "usages-header".to_owned())
            .flex()
            .flex_col()
            .p_1()
            .border_b_1()
            .border_color(border)
            .child(row)
            .children(note)
    }

    fn controls(&mut self, cx: &mut Context<Self>) -> Div {
        let toggles = [
            Self::toggle("Aa", self.case, cx, |t| &mut t.case),
            Self::toggle("W", self.word, cx, |t| &mut t.word),
            Self::toggle(".*", self.regex, cx, |t| &mut t.regex),
        ];
        let theme = cx.theme();
        let (border, muted) = (theme.border, theme.muted_foreground);
        let action = if self.running {
            Button::new("cancel").small().label(crate::app::locale::text("Cancel")).on_click(cx.listener(
                |this, _, _, cx| {
                    this.cancel();
                    cx.notify();
                },
            ))
        } else {
            Button::new("go")
                .primary()
                .small()
                .label(crate::app::locale::text(if self.groups.is_empty() { "Search" } else { "Rerun" }))
                .on_click(cx.listener(|this, _, window, cx| this.start(window, cx)))
        };
        let scopes = SCOPES.iter().map(|&(scope, label)| {
            Button::new(label)
                .ghost()
                .small()
                .selected(self.scope == scope)
                .label(crate::app::locale::text(label))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let named = this.named;
                    this.set_scope(scope, named, cx)
                }))
        });
        let named = NAMED.iter().find(|(n, _)| *n == self.named).map_or("", |(_, l)| *l);
        let next = NAMED[(NAMED.iter().position(|(n, _)| *n == self.named).unwrap_or(0) + 1) % NAMED.len()].0;
        let replace = self.replacing || !self.popup;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .p_1()
            .border_b_1()
            .border_color(border)
            .when(self.popup, |d| {
                d.child(div().font_weight(FontWeight::SEMIBOLD).child(crate::app::locale::text(if self.replacing {
                    "Replace in Files"
                } else {
                    "Find in Files"
                })))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .items_center()
                    .child(div().flex_1().child(Input::new(&self.query)))
                    .child(
                        div().debug_selector(|| "search-history".to_owned()).child(
                            Button::new("search-history")
                                .ghost()
                                .small()
                                .label("\u{25be}")
                                .on_click(self.opens_menu(Menu::History, cx)),
                        ),
                    )
                    .children(toggles)
                    .when(!self.popup, |d| d.child(action)),
            )
            .child(
                div().flex().flex_row().gap_1().children(scopes).child(
                    div().debug_selector(|| "search-context".to_owned()).child(
                        Button::new("search-context")
                            .ghost()
                            .small()
                            .selected(self.context != SearchContext::Any)
                            .label(crate::app::locale::text(
                                CONTEXTS.iter().find(|c| c.0 == self.context).map_or("", |c| c.1),
                            ))
                            .on_click(cx.listener(|this, _, window, cx| this.next_context(window, cx))),
                    ),
                ),
            )
            .when(self.scope == Scope::Directory, |d| d.child(Input::new(&self.directory)))
            .when(self.scope == Scope::Named, |d| {
                d.child(
                    Button::new("named")
                        .small()
                        .label(crate::app::locale::text(named))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_scope(Scope::Named, next, cx))),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        Checkbox::new("search-mask-on")
                            .label(crate::app::locale::text("File mask"))
                            .checked(self.mask_on)
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_mask(window, cx))),
                    )
                    .child(div().flex_1().child(Input::new(&self.include)))
                    .child(
                        Button::new("search-masks")
                            .ghost()
                            .small()
                            .label("\u{25be}")
                            .on_click(self.opens_menu(Menu::Masks, cx)),
                    )
                    .when(!self.popup, |d| d.child(div().flex_1().child(Input::new(&self.exclude)))),
            )
            .when(replace, |d| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child(div().flex_1().child(Input::new(&self.replace)))
                        .child(Self::toggle("Preserve case", self.preserve_case, cx, |t| &mut t.preserve_case))
                        .child(
                            Button::new("replace-all")
                                .small()
                                .label(crate::app::locale::text("Replace all"))
                                .on_click(cx.listener(|this, _, window, cx| this.replace_all(window, cx))),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(div().flex_1().min_w_0().truncate().text_sm().text_color(muted).child(self.status()))
                    .when(!self.popup, |d| d.child(self.options_button(cx))),
            )
    }

    fn tab_strip(&mut self, cx: &mut Context<Self>) -> Option<Div> {
        if self.tabs.len() < 2 {
            return None;
        }
        let live = self.live_label(cx);
        let tabs: Vec<_> = (0..self.tabs.len())
            .map(|i| {
                let label = if i == self.live { live.clone() } else { self.tab_label(i) };
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new(("find-tab", i))
                            .ghost()
                            .small()
                            .selected(i == self.live)
                            .label(label)
                            .on_click(cx.listener(move |this, _, _, cx| this.select_tab(i, cx))),
                    )
                    .child(
                        Button::new(("find-tab-close", i))
                            .ghost()
                            .small()
                            .label("\u{d7}")
                            .on_click(cx.listener(move |this, _, _, cx| this.close_tab(i, cx))),
                    )
            })
            .collect();
        Some(
            div().flex().flex_row().gap_2().px_1().children(tabs).child(
                Button::new("close-others")
                    .ghost()
                    .small()
                    .label("Close other tabs")
                    .on_click(cx.listener(|this, _, _, cx| this.close_other_tabs(cx))),
            ),
        )
    }

    /// The colour of a match (`--bg-search-match`).
    pub fn hit_color(cx: &App) -> Hsla {
        crate::ui::theme::palette(cx).search_match
    }

    pub fn preview_styles(&self) -> Vec<crate::edit::paint::syntax::LineStyles> {
        self.preview.as_ref().map(|p| p.styles.clone()).unwrap_or_default()
    }

    fn preview_pane(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let pane = |cx: &App| {
            div()
                .id("search-preview")
                .debug_selector(|| "search-preview".to_owned())
                .h(px(160.))
                .min_h(px(40.))
                .flex_shrink(1.)
                .border_t_1()
                .border_color(cx.theme().border)
        };
        let place = self.preview_place();
        if let Some(preview) = &self.editor_preview {
            let view = preview.update(cx, |p, cx| {
                let Some(place) = place else {
                    p.clear(cx);
                    return None;
                };
                let path = place.path.clone();
                p.show(place, window, cx);
                p.view(&path).cloned()
            });
            if let Some(view) = view {
                let open = cx.listener(|this, _: &ResultOpen, _, cx| this.open_from_preview(cx));
                return Some(pane(cx).overflow_hidden().on_action(open).child(view));
            }
        }
        let p = self.preview.as_ref()?;
        let theme = cx.theme();
        let lines = p.lines.iter().zip(&p.styles).enumerate().map(|(n, (text, styles))| {
            let line = p.first + n as u32;
            div()
                .flex()
                .flex_row()
                .gap_2()
                .px_2()
                .flex_none()
                .min_h(px(18.))
                .when(!p.wrap, |d| d.h(px(18.)).whitespace_nowrap())
                .when(line == p.hit, |d| {
                    d.debug_selector(|| "search-preview-hit".to_owned()).bg(crate::ui::theme::palette(cx).current_line)
                })
                .child(div().w(px(36.)).flex_none().text_color(theme.muted_foreground).child(format!("{}", line + 1)))
                .child(
                    div()
                        .when(p.wrap, |d| d.flex_1().min_w_0())
                        .child(StyledText::new(text.clone()).with_highlights(styles.clone())),
                )
        });
        Some(
            pane(cx)
                .flex()
                .flex_col()
                .font_family(theme.mono_font_family.clone())
                .overflow_x_hidden()
                .overflow_y_scroll()
                .track_scroll(&self.preview_scroll)
                .children(lines),
        )
    }
}

/// `runs` (sorted, apart) with `background` laid under the `marks` only: the syntax colours stay on the match.
pub(super) fn with_background(
    runs: crate::edit::paint::syntax::LineStyles,
    marks: &[std::ops::Range<usize>],
    len: usize,
    background: Hsla,
) -> crate::edit::paint::syntax::LineStyles {
    let mut cuts: Vec<usize> = [0, len].into_iter().chain(marks.iter().flat_map(|m| [m.start, m.end])).collect();
    cuts.extend(runs.iter().flat_map(|(r, _)| [r.start, r.end]));
    cuts.retain(|c| *c <= len);
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|w| {
            let (a, b) = (w[0], w[1]);
            let mut style = runs.iter().find(|(r, _)| r.start <= a && b <= r.end).map(|(_, s)| *s).unwrap_or_default();
            if marks.iter().any(|m| m.start <= a && b <= m.end) {
                style.background_color = Some(background);
            }
            (style != HighlightStyle::default()).then_some((a..b, style))
        })
        .collect()
}

impl Render for SearchPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_query) {
            self.query.update(cx, |q, cx| {
                q.focus(window, cx);
                q.select_all(window, cx);
            });
        }
        let top = if self.title.is_some() {
            self.usages_header(cx).into_any_element()
        } else {
            self.controls(cx).into_any_element()
        };
        let tabs = self.tab_strip(cx);
        let preview = self.preview_pane(window, cx);
        let marking = self.replacing || !(self.popup || self.title.is_some());
        let popup = self.popup;
        let list = uniform_list(
            "search-rows",
            self.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                if popup {
                    this.want_functions(range.clone(), cx);
                }
                let theme = cx.theme();
                range
                    .filter_map(|i| this.rows.get(i).copied().map(|row| (i, row)))
                    .map(|(i, row)| match row {
                        Row::Head(g) => {
                            let name = this.groups[g].rel.rsplit('/').next().unwrap_or_default().to_owned();
                            let off = (0..this.groups[g].hits.len()).all(|h| this.excluded.contains(&(g, h)));
                            div()
                                .id(("head", i))
                                .debug_selector(|| "search-head".to_owned())
                                .w_full()
                                .h(px(22.))
                                .px_2()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .items_center()
                                .font_weight(FontWeight::SEMIBOLD)
                                .when(marking, |d| {
                                    d.child(
                                        Checkbox::new(("skip-file", i))
                                            .checked(!off)
                                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_exclude(i, cx))),
                                    )
                                })
                                .child(crate::ui::icons::file_icon(&name, crate::ui::theme::metrics::ICON, cx))
                                .child(div().flex_1().min_w_0().truncate().child(format!(
                                    "{} ({})",
                                    this.groups[g].rel,
                                    this.groups[g].hits.len()
                                )))
                                .on_mouse_down(MouseButton::Right, this.opens_row_menu(i, cx))
                                .into_any_element()
                        }
                        Row::Hit(g, h) => {
                            let hit = &this.groups[g].hits[h];
                            let trimmed = hit.text.trim_start();
                            let cut = hit.text.len() - trimmed.len();
                            let marks: Vec<_> = hit
                                .ranges
                                .iter()
                                .filter_map(|&(a, b)| {
                                    let (a, b) = (lsp::utf16_to_byte(&hit.text, a), lsp::utf16_to_byte(&hit.text, b));
                                    (a >= cut && b > a).then(|| {
                                        let style = HighlightStyle {
                                            background_color: Some(Self::hit_color(cx)),
                                            ..Default::default()
                                        };
                                        (a - cut..b - cut, style)
                                    })
                                })
                                .collect();
                            let kept = !this.excluded.contains(&(g, h));
                            div()
                                .id(("hit", i))
                                .debug_selector(move || format!("search-hit-{i}"))
                                .on_mouse_down(MouseButton::Right, this.opens_row_menu(i, cx))
                                .w_full()
                                .h(px(22.))
                                .pl_6()
                                .pr_2()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .items_center()
                                .cursor_pointer()
                                .overflow_hidden()
                                .when(i == this.selected, |d| d.bg(theme.list_active))
                                .when(i != this.selected, |d| d.hover(|d| d.bg(theme.list_hover)))
                                .when(marking, |d| {
                                    d.child(
                                        div().debug_selector(|| "skip-hit".to_owned()).child(
                                            Checkbox::new(("skip-hit", i)).checked(kept).on_click(
                                                cx.listener(move |this, _, _, cx| this.toggle_exclude(i, cx)),
                                            ),
                                        ),
                                    )
                                })
                                .child(div().text_color(theme.muted_foreground).child(format!("{}", hit.line + 1)))
                                .child(
                                    div()
                                        .debug_selector(move || format!("search-hit-text-{i}"))
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(StyledText::new(trimmed.to_owned()).with_highlights(marks)),
                                )
                                .children(this.function_of(g, h).filter(|_| popup).map(|name| {
                                    let name: SharedString = name.to_owned().into();
                                    div()
                                        .id(("hit-function", i))
                                        .debug_selector(move || format!("search-function-{i}"))
                                        .flex_none()
                                        .max_w(relative(0.2))
                                        .truncate()
                                        .text_color(theme.muted_foreground)
                                        .tooltip({
                                            let name = name.clone();
                                            move |window, cx| Tooltip::new(name.clone()).build(window, cx)
                                        })
                                        .child(name)
                                }))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    window.focus(&this.focus, cx);
                                    if popup {
                                        this.select_row(i, cx);
                                    } else {
                                        this.open_row(i, cx);
                                    }
                                }))
                                .into_any_element()
                        }
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .flex_1()
        // At the default height of the window the preview gives way: five rows of results stay.
        .min_h(px(110.));
        let menu = self.menu.map(|(kind, at)| {
            let list = cx.default_global::<Recent>();
            let recent = if kind == Menu::Masks { list.masks.clone() } else { list.finds.clone() };
            let rows = self.menu_rows(kind, &recent);
            let (pick, close) = (cx.entity(), cx.entity());
            crate::ui::ctxpop::menu(
                "search-recent",
                at,
                &rows,
                move |id| {
                    let (panel, recent) = (pick.clone(), recent.clone());
                    Box::new(move |_, window, cx| panel.update(cx, |p, cx| p.run_menu(kind, id, &recent, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |p, cx| {
                        p.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .key_context("SearchResults")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &ResultUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &ResultDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &ResultOpen, _, cx| this.open_selected(cx)))
            .size_full()
            .flex()
            .flex_col()
            .child(top)
            .children(tabs)
            .child(list)
            .children(preview)
            .children(menu)
    }
}
