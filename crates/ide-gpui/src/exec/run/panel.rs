//! The Run tool window: its tabs, console and toolbar.

use super::*;

#[derive(Clone)]
struct DraggedTab(usize, String);

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div().px(px(8.)).py(px(3.)).rounded(metrics::TAB_RADIUS).bg(p.tab_selected).child(self.1.clone())
    }
}

/// A run that ended without an exit code and was not stopped never started (the launch failed): it is an error too.
pub(super) fn tab_icon(exit: Option<Option<i32>>, stopping: bool, is_test: bool) -> &'static str {
    let failed = match exit {
        Some(Some(code)) => code != 0,
        Some(None) => !stopping,
        None => false,
    };
    match exit {
        None if is_test => "check",
        None => "run",
        Some(_) if failed => "error",
        Some(_) if is_test => "check",
        Some(_) => "success",
    }
}

impl Run {
    #[allow(clippy::too_many_arguments, reason = "Toolbar buttons take display attributes and GPUI bindings together")]
    pub(super) fn tool(
        &self,
        id: &'static str,
        icon: &str,
        tip: &str,
        pressed: bool,
        enabled: bool,
        tint: Option<Hsla>,
        cx: &App,
    ) -> Stateful<Div> {
        let p = theme::palette(cx);
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .size(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::control_radius())
            .when(pressed, |d| d.bg(p.tab_selected))
            .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
            .when(!enabled, |d| d.opacity(0.4))
            .child(icons::icon_tinted(icon, metrics::ICON, tint, cx))
            .tooltip(theme::tooltip(tip.to_owned()))
    }

    fn test_output(&self, lines: Vec<String>, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let panel = self.tabs.get(self.active).and_then(|t| t.tests.as_ref()).map(|t| t.1.clone());
        let diffs = panel.as_ref().map(|panel| (panel.clone(), panel.read(cx).selected_diffs()));
        let diffs = diffs.into_iter().flat_map(|(panel, found)| {
            found.into_iter().enumerate().map(move |(n, (test, name))| {
                let panel = panel.clone();
                let text = crate::app::locale::text("<Click to see difference>");
                div()
                    .id(("tests-diff", n))
                    .debug_selector(move || format!("tests-diff-{n}"))
                    .tab_index(0)
                    .cursor_pointer()
                    .text_color(p.link)
                    .focus_visible(|d| d.underline())
                    .child(name.map_or_else(|| text.to_string(), |name| format!("{name}: {text}")))
                    .on_click(move |_, _, cx| panel.update(cx, |p, cx| p.show_diff(test, cx)))
            })
        });
        let diffs: Vec<_> = diffs.collect();
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("tests-show-all")
                    .debug_selector(|| "tests-show-all".into())
                    .flex_none()
                    .px_2()
                    .cursor_pointer()
                    .text_color(p.link)
                    .child("Show all output")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(panel) = &panel {
                            panel.update(cx, |p, cx| p.show_all_output(cx));
                        }
                    })),
            )
            .child(
                div()
                    .id("tests-output")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .font_family(cx.theme().mono_font_family.clone())
                    .font_features(crate::ui::theme::code_features(false))
                    .children(lines.into_iter().map(|l| div().child(l)))
                    .children(diffs),
            )
    }

    /// The context menu of the console shown.
    fn console_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        const COPY: usize = 0;
        const SELECT_ALL: usize = 1;
        const COMPARE: usize = 2;
        const CLEAR: usize = 3;
        use crate::ui::ctxpop::Row;
        let at = self.console_at?;
        let view = self.tabs.get(self.active)?.view.clone();
        let selection = view.read(cx).selection();
        let rows = [
            Row::item(COPY, "Copy").when(selection.is_some()),
            Row::item(SELECT_ALL, "Select All"),
            Row::Sep,
            Row::item(COMPARE, "Compare with Clipboard").when(crate::vcs::compare::clipboard_has_text(cx)),
            Row::Sep,
            Row::item(CLEAR, "Clear All"),
        ];
        let (run, close) = (cx.entity(), cx.entity());
        let pick = move |id: usize| -> crate::ui::ctxpop::Pick {
            let (run, view, selection) = (run.clone(), view.clone(), selection.clone());
            Box::new(move |_, window, cx| {
                let workspace = run.update(cx, |r, cx| {
                    r.console_at = None;
                    cx.notify();
                    r.workspace.clone()
                });
                window.focus(&view.focus_handle(cx), cx);
                match id {
                    COPY => view.update(cx, |v, cx| v.copy(cx)),
                    SELECT_ALL => view.update(cx, |v, cx| v.select_all(cx)),
                    COMPARE => {
                        let selected = selection.is_some();
                        let output = selection.clone().unwrap_or_else(|| view.read(cx).text().trim_end().to_owned());
                        workspace.update(cx, |w, cx| w.compare_output(output, selected, window, cx)).ok();
                    }
                    _ => run.update(cx, |r, cx| r.clear(r.active, cx)),
                }
            })
        };
        let close = move |_: &mut Window, cx: &mut App| {
            close.update(cx, |r, cx| {
                r.console_at = None;
                cx.notify()
            })
        };
        Some(crate::ui::ctxpop::menu("run-console-menu", at, &rows, pick, close, cx).into_any_element())
    }

    fn find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<FindBar>> {
        let view = self.tabs.get(self.active)?.view.clone();
        if !self.find.as_ref().is_some_and(|(bar, _)| bar.read(cx).view_id() == view.entity_id()) {
            if let Some((old, _)) = self.find.take() {
                old.update(cx, |b, cx| b.release(cx));
            }
            let bar = cx.new(|cx| FindBar::new(view, window, cx));
            let sub = cx.subscribe(&bar, |this, _, _: &Closed, cx| {
                this.find_open = false;
                this.find = None;
                cx.notify();
            });
            self.find = Some((bar, sub));
        }
        self.find.as_ref().map(|(bar, _)| bar.clone())
    }
}

impl Render for Run {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let wrap = self.soft_wrap;
        let console_menu = self.console_menu(cx);
        self.window.set(Some(window.window_handle()));
        if let Some(tab) = self.tabs.get(self.active) {
            tab.view.update(cx, |v, cx| v.set_soft_wrap(wrap, cx));
        }
        let find = if self.find_open { self.find_bar(window, cx) } else { None };
        let panel = self.tabs.get(self.active).and_then(|t| t.tests.as_ref()).map(|t| t.1.clone());
        let selected_output = panel.as_ref().and_then(|p| p.read(cx).selected_output());
        let output_el = selected_output.map(|l| self.test_output(l, cx).into_any_element());
        let plugin_tools = self.tabs.get(self.active).map(|t| {
            let id = t.id.get().map_or_else(|| t.serial.to_string(), |id| id.0.to_string());
            (id, t.config.clone(), t.exit.is_none())
        });
        let plugin_tools = plugin_tools.map(|(id, config, running)| {
            crate::plugins::ui::run_toolbar(id, &config, running, false, &self.backend, cx)
        });
        let plugin_tools = plugin_tools.unwrap_or_default();
        let theme = cx.theme();
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let icon = tab_icon(tab.exit, tab.stopping, tab.config.is_test);
                let name = self.label_of(&tab.config);
                let ghost = DraggedTab(i, name.clone());
                div()
                    .id(("run-tab", i))
                    .debug_selector(move || format!("run-tab-{i}"))
                    .flex_none()
                    .h(px(22.))
                    .px(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .rounded(metrics::TAB_RADIUS)
                    .cursor_pointer()
                    .when(i == self.active, |d| d.bg(p.tab_selected))
                    .when(i != self.active, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .on_drag(ghost, |d, _, _, cx| cx.new(|_| d.clone()))
                    .on_drop(cx.listener(move |this, d: &DraggedTab, _, cx| this.move_tab(d.0, i, cx)))
                    .child(icons::icon(icon, px(14.), cx))
                    .child(name)
                    .when(tab.sanitizers.1.read(cx).count() > 0, |d| {
                        d.child(
                            div()
                                .id(("run-tab-sanitizers", i))
                                .debug_selector(move || format!("run-tab-sanitizers-{i}"))
                                .child(icons::icon("warning", px(12.), cx))
                                .tooltip(theme::tooltip("Sanitizer reports".to_owned())),
                        )
                    })
                    .child(
                        div()
                            .id(("run-close", i))
                            .debug_selector(move || format!("run-close-{i}"))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .hover(|d| d.bg(p.toolbar_hover))
                            .child(icons::icon("close", px(12.), cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_tab(i, cx)
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active = i;
                        cx.notify();
                    }))
            })
            .collect();
        let active = self.tabs.get(self.active);
        // CLion's Sanitizers tab, next to the console once the run reported something.
        let reports = active.map_or(0, |t| t.sanitizers.1.read(cx).count());
        let showing_reports = reports > 0 && active.is_some_and(|t| t.show_sanitizers);
        let panes = (reports > 0).then(|| {
            let pane = |id: &'static str, label: String, sanitizers: bool| {
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .px_2()
                    .py_0p5()
                    .cursor_pointer()
                    .rounded(px(4.))
                    .when(showing_reports == sanitizers, |d| d.bg(p.tab_selected))
                    .when(showing_reports != sanitizers, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_sanitizers(this.active, sanitizers, cx);
                        if let Some(tab) = this.tabs.get(this.active).filter(|_| sanitizers) {
                            let focus = tab.sanitizers.1.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                        }
                    }))
            };
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap_0p5()
                .px_1()
                .py(px(2.))
                .border_b_1()
                .border_color(theme.border)
                .child(pane("run-pane-console", "Console".into(), false))
                .child(pane("run-pane-sanitizers", format!("{} ({reports})", reports_label(active, cx)), true))
        });
        let running = active.is_some_and(|t| t.exit.is_none());
        let has = active.is_some();
        let ran = self.active_ran();
        let at_end = active.is_some_and(|t| t.view.read(cx).following());
        let rerun = active.map(|t| (t.config.clone(), t.cargo_rerun.clone()));
        let empty = self.message.clone().unwrap_or_else(|| "Pick a configuration and press Run.".into());
        let toolbar = div()
            .flex_none()
            .min_w(px(32.))
            .h_full()
            .py(px(4.))
            .flex()
            .flex_col()
            .flex_wrap()
            .items_center()
            .gap(px(1.))
            .overflow_hidden()
            .border_r_1()
            .border_color(theme.border)
            .child(self.tool("run-rerun", "rerun", "Rerun", false, ran && !running, None, cx).when(
                ran && !running,
                |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        if let Some((config, cargo_rerun)) = rerun.clone() {
                            this.start_job(config, Job { cargo_rerun, ..Job::default() }, cx)
                        }
                    }))
                },
            ))
            .when(self.can_auto_run(), |d| {
                let on = active.is_some_and(|t| t.automatic.is_some());
                let label = if on { "Stop Automatic Reruns" } else { "Rerun Automatically…" };
                d.child(
                    self.tool("run-automatic", "refresh", label, on, true, None, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.auto_prompt(window, cx))),
                )
            })
            .child(
                self.tool("run-debug", "debug", "Debug", false, ran, None, cx)
                    .when(ran, |d| d.on_click(cx.listener(|this, _, _, cx| this.debug_active(cx)))),
            )
            .when(running && active.is_some_and(|t| t.flutter.is_some()), |d| {
                d.child(
                    self.tool("run-flutter-reload", "refresh", "Hot Reload", false, true, None, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.flutter_restart(false, false, cx))),
                )
                .child(
                    self.tool("run-flutter-restart", "rerun", "Hot Restart", false, true, None, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.flutter_restart(true, false, cx))),
                )
            })
            .child(
                self.tool("run-stop", "stop", "Stop", false, running, running.then_some(p.danger), cx)
                    .when(running, |d| d.on_click(cx.listener(|this, _, _, cx| this.stop(this.active, cx)))),
            )
            .when(self.dotnet_running().is_some(), |d| {
                let (counters, heap) = ("Show .NET Counters", "Capture .NET Heap Snapshot");
                d.child(self.tool("run-dotnet-counters", "counters", counters, false, true, None, cx).on_click(
                    |_, window, cx| {
                        window.dispatch_action(crate::lang::dotnet::dotnetdiag::ShowDotnetCounters.boxed_clone(), cx)
                    },
                ))
                .child(
                    self.tool("run-dotnet-heap", "heap-snapshot", heap, false, true, None, cx).on_click(
                        |_, window, cx| {
                            window.dispatch_action(
                                crate::lang::dotnet::dotnetdiag::CaptureDotnetHeapSnapshot.boxed_clone(),
                                cx,
                            )
                        },
                    ),
                )
            })
            .child(div().w(px(16.)).h(px(1.)).my(px(3.)).bg(p.border))
            .child(
                self.tool("run-trace-up", "arrow-up", "Up the Stack Trace", false, has, None, cx)
                    .when(has, |d| d.on_click(cx.listener(|this, _, _, cx| this.step_trace(-1, cx)))),
            )
            .child(
                self.tool("run-trace-down", "arrow-down", "Down the Stack Trace", false, has, None, cx)
                    .when(has, |d| d.on_click(cx.listener(|this, _, _, cx| this.step_trace(1, cx)))),
            )
            .child(
                self.tool("run-find", "search", "Find\u{2026}", self.find_open, has, None, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_find(cx))),
            )
            .child(
                self.tool("run-scroll-end", "scroll-to-end", "Scroll to End", at_end, has, None, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.scroll_to_end(this.active, cx))),
            )
            .child(
                self.tool("run-soft-wrap", "soft-wrap", "Soft-Wrap", wrap, true, None, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.set_soft_wrap(!this.soft_wrap, cx))),
            )
            .child(
                self.tool("run-clear", "trash", "Clear All", false, has, None, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.clear(this.active, cx))),
            )
            .children(plugin_tools)
            .child(
                self.tool(
                    "run-more-actions",
                    "more-horizontal",
                    "More Actions",
                    self.more_at.is_some(),
                    true,
                    None,
                    cx,
                )
                .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                    this.more_at = Some(e.position() + point(px(10.), px(0.)));
                    cx.notify();
                })),
            );
        let more_menu = self.more_at.map(|at| {
            let (pick, close) = (cx.entity(), cx.entity());
            let rows = [crate::ui::ctxpop::Row::item(0, "Edit Configurations\u{2026}").when(has)];
            crate::ui::ctxpop::menu(
                "run-more-menu",
                at,
                &rows,
                move |_| {
                    let run = pick.clone();
                    Box::new(move |_, window, cx| {
                        run.update(cx, |r, cx| {
                            r.more_at = None;
                            cx.notify()
                        });
                        window.dispatch_action(crate::shell::menus::EditConfiguration.boxed_clone(), cx);
                    })
                },
                move |_, cx| {
                    close.update(cx, |r, cx| {
                        r.more_at = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &ClearConsole, _, cx| this.clear(this.active, cx)))
            .on_action(cx.listener(|this, _: &crate::terminal::term::Find, window, cx| {
                this.find_open = true;
                cx.notify();
                if let Some(bar) = this.find.as_ref().map(|(bar, _)| bar.clone()) {
                    window.defer(cx, move |window, cx| bar.update(cx, |b, cx| b.focus(window, cx)));
                }
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .border_b_1()
                    .border_color(theme.border)
                    .children(tabs),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(toolbar)
                    .when_some(panel, |d, panel| {
                        d.child(div().flex_none().w(px(320.)).border_r_1().border_color(theme.border).child(panel))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .children(panes)
                            .when_some(find.filter(|_| !showing_reports), |d, input| d.child(input))
                            .child(div().flex_1().min_h_0().p_1().map(|d| match (active, output_el) {
                                (Some(tab), _) if showing_reports => d.child(tab.sanitizers.1.clone()),
                                (Some(_), Some(output)) => d.child(output),
                                (Some(tab), None) => {
                                    let view = tab.view.clone();
                                    d.debug_selector(|| "run-console".into()).child(view.clone()).on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                            // A program that tracks the mouse gets the click, unless Shift is held.
                                            if e.modifiers.shift || !view.read(cx).takes_mouse() {
                                                this.console_at = Some(e.position);
                                                cx.notify();
                                            }
                                        }),
                                    )
                                }
                                (None, _) => d.text_color(theme.muted_foreground).child(empty),
                            })),
                    ),
            )
            .children(more_menu)
            .children(console_menu)
    }
}
