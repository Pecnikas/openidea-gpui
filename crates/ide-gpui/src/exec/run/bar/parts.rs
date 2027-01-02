//! The buttons and the menus of the run widget.

use super::*;
use ide_core::event::FlutterDeviceList;

/// The configuration Run starts, and what its process does now.
pub(super) struct Chosen {
    config: Option<RunConfig>,
    name: Option<String>,
    running: bool,
    starting: bool,
    stopping: bool,
}

impl Chosen {
    /// `message` with the configuration's name, or `plain` without one.
    fn named(&self, plain: &str, message: &str) -> String {
        match &self.name {
            Some(n) => crate::app::locale::message(message, "name", n),
            None => crate::app::locale::text(plain).to_string(),
        }
    }

    fn quoted(&self) -> &str {
        self.name.as_deref().unwrap_or_default()
    }
}

fn enabled(on: bool, d: Stateful<Div>) -> Stateful<Div> {
    if on { d } else { d.opacity(0.4).cursor_default() }
}

fn menu_row(id: &'static str, text: &str, on: bool, cx: &App) -> Stateful<Div> {
    enabled(on, crate::shell::titlebar::popup_row(id, None, text.into(), None, cx))
}

fn tip(label: String, action: &dyn Action, cx: &App) -> String {
    crate::shell::ctxmenu::tip(&label, action, cx)
}

impl RunBar {
    pub(super) fn chosen(&self, cx: &App) -> Chosen {
        let run = self.run.read(cx);
        let config = run.selected_config().cloned();
        Chosen {
            name: config.as_ref().map(|c| run.label_of(c)),
            running: config.as_ref().is_some_and(|c| run.runs_here(c)),
            starting: config.as_ref().is_some_and(|c| run.is_starting(&c.id)),
            stopping: config.as_ref().is_some_and(|c| run.is_stopping(&c.id)),
            config,
        }
    }

    /// A button that shows what is chosen and opens `menu` to choose another.
    fn switcher(&self, id: &'static str, menu: Menu, width: Pixels, cx: &Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        div()
            .id(id)
            .debug_selector(|| id.into())
            .h(metrics::toolbar_widget())
            .max_w(width)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .rounded(metrics::toolbar_button_radius())
            .cursor_pointer()
            .when(self.menu == Some(menu), |d| d.bg(p.toolbar_hover))
            .hover(|d| d.bg(p.toolbar_hover))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_menu(menu, cx)))
    }

    pub(super) fn chooser_button(&self, chosen: &Chosen, cx: &Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        self.switcher("run-chooser", Menu::Chooser, px(260.), cx)
            .children(chosen.config.as_ref().map(|c| {
                div().relative().flex_none().child(icons::icon(config_icon(&c.kind, c.is_test), px(16.), cx)).children(
                    chosen.running.then(|| {
                        div()
                            .debug_selector(|| "run-status-dot".into())
                            .absolute()
                            .top(px(-2.))
                            .right(px(-2.))
                            .size(px(7.))
                            .rounded_full()
                            .bg(p.success)
                    }),
                )
            }))
            .child(div().truncate().child(
                chosen.name.clone().unwrap_or_else(|| crate::app::locale::text("Select Configuration").to_string()),
            ))
            .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
            .tooltip(theme::tooltip("Run/Debug Configurations"))
    }

    /// CLion's CMake profile switcher, in projects whose configurations come from a profile.
    pub(super) fn profiles_button(&self, active: String, cx: &Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        self.switcher("cmake-profile", Menu::Profiles, px(160.), cx)
            .child(icons::icon("settings", px(16.), cx))
            .child(div().truncate().child(active))
            .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
            .tooltip(theme::tooltip("CMake Profile"))
    }

    pub(super) fn flutter_button(&self, active: String, cx: &Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        self.switcher("flutter-devices", Menu::Devices, px(180.), cx)
            .child(icons::icon("file-dart", px(16.), cx))
            .child(div().truncate().child(active))
            .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
            .tooltip(theme::tooltip("Flutter Device"))
    }

    pub(super) fn plugin_device_button(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let p = *theme::palette(cx);
        let (name, tip, muted) = self.plugin_device(cx)?;
        Some(
            self.switcher("run-devices", Menu::PluginDevices, px(180.), cx)
                .child(div().truncate().when(muted, |d| d.text_color(p.fg_muted)).child(name))
                .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
                .tooltip(theme::tooltip(tip)),
        )
    }

    /// Run, Rerun while the configuration runs, or a spinner while it starts.
    pub(super) fn run_button(&self, chosen: &Chosen, cx: &Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let go = chosen.config.is_some();
        let run_tip = tip(chosen.named("Run", "Run '{name}'"), &crate::shell::menus::RunSelected, cx);
        let rerun_tip = tip(format!("Rerun '{}'", chosen.quoted()), &crate::shell::menus::RunSelected, cx);
        let spinner = |id: &'static str| {
            div()
                .id(id)
                .size(metrics::titlebar_button())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(gpui_kit::component::spinner::Spinner::new().with_size(gpui_kit::component::Size::Small))
        };
        if chosen.starting {
            spinner("run-starting").debug_selector(|| "run-starting".into()).into_any_element()
        } else if chosen.running {
            enabled(!chosen.stopping, self.icon_button("run-rerun", "rerun", rerun_tip, Some(p.success), cx))
                .debug_selector(|| "run-rerun".into())
                .when(!chosen.stopping, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.show_output(cx);
                        this.run.update(cx, |run, cx| run.rerun_selected(cx));
                    }))
                })
                .into_any_element()
        } else {
            enabled(go, self.icon_button("run-start", "run", run_tip, Some(if go { p.success } else { p.fg_icon }), cx))
                .debug_selector(|| "run-start".into())
                .when(go, |d| d.on_click(cx.listener(|this, _, _, cx| this.start(cx))))
                .into_any_element()
        }
    }

    pub(super) fn resume_button(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let paused = self.debugger.read(cx).is_stopped();
        let resume_tip = tip("Resume Program".into(), &crate::debugger::debug::Resume, cx);
        paused.then(|| {
            let debugger = self.debugger.clone();
            self.icon_button("run-resume", "resume", resume_tip, None, cx)
                .debug_selector(|| "run-resume".into())
                .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.resume(cx)))
        })
    }

    pub(super) fn debug_button(&self, chosen: &Chosen, cx: &Context<Self>) -> Div {
        let can_start = chosen.config.is_some() && !chosen.running && !chosen.starting;
        let debug_tip = tip(chosen.named("Debug", "Debug '{name}'"), &crate::debugger::debug::StartDebug, cx);
        div().debug_selector(|| "run-debug".into()).child(
            enabled(can_start, self.icon_button("run-debug", "debug", debug_tip, None, cx)).when(can_start, |d| {
                // Not a listener: the debugger reads this bar, which must not be in an update then.
                let debugger = self.debugger.clone();
                d.on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.start(cx)))
            }),
        )
    }

    pub(super) fn stop_button(&self, chosen: &Chosen, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let p = *theme::palette(cx);
        let stop_tip = tip(format!("Stop '{}'", chosen.quoted()), &crate::shell::menus::StopSelected, cx);
        chosen.running.then(|| {
            let tip = if chosen.stopping { "Kill process".to_string() } else { stop_tip };
            div()
                .id("run-stop-bar")
                .debug_selector(|| "run-stop-bar".into())
                .size(metrics::titlebar_button())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .mx(px(2.))
                .rounded(metrics::toolbar_button_radius())
                .bg(p.danger)
                .cursor_pointer()
                .child(if chosen.stopping {
                    gpui_kit::component::spinner::Spinner::new()
                        .with_size(gpui_kit::component::Size::XSmall)
                        .color(p.on_accent)
                        .into_any_element()
                } else {
                    icons::icon_tinted("stop", metrics::ICON, Some(p.on_accent), cx)
                })
                .tooltip(theme::tooltip(tip))
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        })
    }

    /// The open menu. Each opens under its own button.
    pub(super) fn popup(&self, menu: Menu, chosen: &Chosen, cx: &mut Context<Self>) -> Deferred {
        let frame = crate::shell::titlebar::popup_frame("run-popup", false, px(260.), cx)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)))
            .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, _, cx| this.close_menu(cx)));
        deferred(match menu {
            Menu::Devices => match self.flutter_device(cx) {
                Some((_, list)) => self.device_popup(frame, &list, cx),
                None => frame,
            },
            Menu::PluginDevices => self.plugin_device_popup(frame, cx),
            Menu::Chooser => self.chooser_popup(frame, chosen, cx),
            Menu::Profiles => self.profiles_popup(frame, cx),
            Menu::More => self.more_popup(frame, chosen, cx),
        })
    }

    /// The Flutter device chosen and the list to choose from, in a project that runs Flutter.
    pub(super) fn flutter_device(&self, cx: &App) -> Option<(String, FlutterDeviceList)> {
        let run = self.run.read(cx);
        (run.flutter_config().is_some() && matches!(run.key, Some((_, true))))
            .then(|| (run.flutter.label(), run.flutter.list.clone()))
    }

    fn chooser_popup(&self, frame: Stateful<Div>, chosen: &Chosen, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        let has_any = !self.run.read(cx).configs().is_empty();
        frame
            .children(self.chooser_rows(chosen.config.as_ref().map(|c| c.id.as_str()), cx))
            .when(!has_any, |d| d.child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("No configurations")))
            .child(
                crate::shell::titlebar::popup_row(
                    "run-edit-configs",
                    Some("edit"),
                    "Edit Configurations\u{2026}".into(),
                    None,
                    cx,
                )
                .debug_selector(|| "run-edit-configs".into())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.menu = None;
                    this.edit(false, window, cx)
                })),
            )
    }

    fn profiles_popup(&self, frame: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        let active = self.run.read(cx).cmake_profile().map(str::to_owned).unwrap_or_default();
        let header = div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("CMake Profile");
        let names = match &self.profiles {
            Some(Ok(names)) => names.clone(),
            _ => Vec::new(),
        };
        let note = match &self.profiles {
            None => Some("Loading\u{2026}".to_owned()),
            Some(Err(problem)) => Some(problem.clone()),
            Some(Ok(_)) => None,
        };
        frame
            .child(header)
            .children(names.into_iter().enumerate().map(|(i, name)| {
                let checked = name == active;
                let chosen = name.clone();
                crate::shell::titlebar::popup_row(("cmake-profile-row", i), None, name, None, cx)
                    .debug_selector(move || format!("cmake-profile-{i}"))
                    .child(
                        div()
                            .size(metrics::ICON)
                            .flex_none()
                            .when(checked, |d| d.child(icons::icon("check", metrics::ICON, cx))),
                    )
                    .when(checked, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        let name = chosen.clone();
                        this.run.update(cx, |r, cx| r.select_cmake_profile(name, cx));
                        cx.notify();
                    }))
            }))
            .children(note.map(|n| div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child(n)))
            .child(crate::shell::titlebar::popup_rule(cx))
            .child(menu_row("cmake-reload", "Reload CMake Project", true, cx).on_click(cx.listener(
                |this, _, _, cx| {
                    this.menu = None;
                    this.run.update(cx, |r, cx| r.reload_cmake(false, cx));
                },
            )))
            .child(menu_row("cmake-reset", "Reset Cache and Reload Project", true, cx).on_click(cx.listener(
                |this, _, _, cx| {
                    this.menu = None;
                    this.run.update(cx, |r, cx| r.reload_cmake(true, cx));
                },
            )))
    }

    fn more_popup(&self, frame: Stateful<Div>, chosen: &Chosen, cx: &Context<Self>) -> Stateful<Div> {
        let has_any = !self.run.read(cx).configs().is_empty();
        frame
            .when_some(
                chosen.config.clone().filter(crate::exec::coverage::supports).filter(|_| !chosen.running),
                |d, config| {
                    let text = format!("Run '{}' with Coverage", config.name);
                    d.child(
                        crate::shell::titlebar::popup_row("run-coverage", Some("run-coverage"), text, None, cx)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.menu = None;
                                let config = config.clone();
                                this.workspace.update(cx, |w, cx| crate::exec::coverage::run(w, config, cx)).ok();
                            })),
                    )
                },
            )
            .when_some(
                chosen.config.clone().filter(crate::exec::profiler::supports).filter(|_| !chosen.running),
                |d, config| {
                    let text = format!("Profile '{}'", config.name);
                    d.child(crate::shell::titlebar::popup_row("run-profile", Some("profile"), text, None, cx).on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.menu = None;
                            let config = config.clone();
                            this.workspace
                                .update(cx, |w, cx| {
                                    crate::exec::profiler::run(w, config, ide_profiler::ProfileMode::Cpu, cx)
                                })
                                .ok();
                        }),
                    ))
                },
            )
            .child(menu_row("run-new", "New Configuration\u{2026}", true, cx).on_click(cx.listener(
                |this, _, window, cx| {
                    this.menu = None;
                    this.edit(true, window, cx)
                },
            )))
            .child(menu_row("run-edit", "Edit Configuration\u{2026}", has_any, cx).when(has_any, |d| {
                d.on_click(cx.listener(|this, _, window, cx| {
                    this.menu = None;
                    this.edit(false, window, cx)
                }))
            }))
            .child(menu_row("run-templates", "Edit Configuration Templates\u{2026}", true, cx).on_click(cx.listener(
                |this, _, window, cx| {
                    this.menu = None;
                    this.edit_templates(window, cx)
                },
            )))
            .child(menu_row("run-delete", "Delete Configuration\u{2026}", has_any, cx).when(has_any, |d| {
                d.on_click(cx.listener(|this, _, window, cx| {
                    this.menu = None;
                    this.ask_delete(window, cx)
                }))
            }))
    }
}
