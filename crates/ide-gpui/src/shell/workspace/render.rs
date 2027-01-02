//! The window's layout.

use super::*;

/// A drag where the gap beside a side tool window meets the gap above the bottom one.
#[derive(Clone, Copy)]
pub(super) enum CornerDrag {
    Left,
    Right,
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.gfx.drawn(window, cx);
        let services_visible =
            self.tool_shown(ToolId::Services) && self.maximized.is_none_or(|tool| tool == ToolId::Services);
        self.services_panel().update(cx, |panel, cx| panel.usage_visible(services_visible, cx));
        if let Some(path) = self.notebook_pending.take() {
            let me = cx.entity();
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.open_notebook(path, window, cx)));
        }
        if let Some(path) = self.assembly_pending.take() {
            let me = cx.entity();
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.open_assembly(path, window, cx)));
        }
        if let Some(path) = self.large_table_pending.take() {
            let me = cx.entity();
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.open_large_table(path, window, cx)));
        }
        self.http_pending(window, cx);
        self.show_clients(window, cx);
        crate::shell::look::close_splash(window, cx);
        let hidden = *self.slot(ToolId::Project) != Some(ToolId::Project);
        self.editors.update(cx, |a, _| a.project_hidden = hidden);
        self.publish_plugin_facts(cx);
        self.update_plugin_tools(cx);
        for tool in [self.left, self.left_low, self.right, self.bottom].into_iter().flatten() {
            self.make_panel(tool, window, cx);
        }
        let p = *theme::palette(cx);
        let root = div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(p.frame)
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            .on_action(cx.listener(|this, _: &CloseNotifications, window, cx| {
                if this.overlay.read(cx).log_open() {
                    this.overlay.update(cx, |o, cx| o.close_log(cx));
                } else if !this.run_plugin_escape(window, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &crate::code::lsp::RecentLocations, _, cx| {
                this.editors.update(cx, |a, cx| a.recent_locations(cx))
            }))
            .on_action(cx.listener(|this, _: &Save, _, cx| this.editors.update(cx, |a, cx| a.save_active(cx))))
            .on_action(cx.listener(|this, _: &SaveAll, window, cx| {
                let away = this.remote.as_ref().is_some_and(|s| !s.read(cx).is_connected());
                if away && this.editors.read(cx).unsaved(cx) > 0 {
                    let text = crate::app::locale::text("Not saved: not connected, the text is kept here");
                    return this.overlay.update(cx, |o, cx| o.notify(Level::Error, text, cx));
                }
                this.editors.update(cx, |a, cx| a.save_everything_then(|_, _| {}, window, cx))
            }))
            .on_action(
                cx.listener(|this, _: &CloseTab, window, cx| {
                    this.editors.update(cx, |a, cx| a.close_active(window, cx))
                }),
            )
            .on_action(cx.listener(|this, _: &crate::code::analysis::structural::SearchStructurally, window, cx| {
                crate::code::analysis::structural::show(
                    this,
                    crate::code::analysis::structural::Mode::Search,
                    window,
                    cx,
                )
            }))
            .on_action(cx.listener(|this, _: &crate::code::analysis::structural::ReplaceStructurally, window, cx| {
                crate::code::analysis::structural::show(
                    this,
                    crate::code::analysis::structural::Mode::Replace,
                    window,
                    cx,
                )
            }))
            .on_action(cx.listener(|this, _: &crate::code::analysis::structural::LocateDuplicates, window, cx| {
                crate::code::analysis::structural::show(
                    this,
                    crate::code::analysis::structural::Mode::Duplicates,
                    window,
                    cx,
                )
            }))
            .on_action(cx.listener(|this, _: &crate::code::analysis::structural::PackageCycles, window, cx| {
                crate::code::analysis::structural::show(
                    this,
                    crate::code::analysis::structural::Mode::Cycles,
                    window,
                    cx,
                )
            }))
            .on_action(cx.listener(|this, _: &crate::code::analysis::structural::DataFlowTo, window, cx| {
                crate::code::analysis::structural::show(
                    this,
                    crate::code::analysis::structural::Mode::Sources,
                    window,
                    cx,
                )
            }))
            .on_action(cx.listener(|this, _: &crate::code::analysis::structural::DataFlowFrom, window, cx| {
                crate::code::analysis::structural::show(
                    this,
                    crate::code::analysis::structural::Mode::Consumers,
                    window,
                    cx,
                )
            }))
            .on_action(cx.listener(|this, _: &crate::code::analysis::inspect::InspectCode, window, cx| {
                crate::code::analysis::inspect::choose_scope(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::code::analysis::inspect::InspectCurrentFile, window, cx| {
                crate::code::analysis::inspect::inspect_current_file(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::code::analysis::inspect::RunInspectionByName, window, cx| {
                crate::code::analysis::inspect::choose_by_name(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::lang::jvm::build::maven::ShowEffectivePom, window, cx| {
                let maven = this.maven.clone();
                // It asks the workspace for the edited file.
                window.defer(cx, move |window, cx| maven.update(cx, |m, cx| m.show_effective_pom(None, window, cx)));
            }))
            .on_action(cx.listener(|this, _: &crate::lang::jvm::build::maven::GenerateMavenWrapper, _, cx| {
                let maven = this.maven.clone();
                // It says in the workspace what it does.
                cx.defer(move |cx| maven.update(cx, |m, cx| m.generate_wrapper(None, cx)));
            }))
            .on_action(cx.listener(|this, _: &crate::lang::jvm::bytecode::ShowBytecode, window, cx| {
                crate::lang::jvm::bytecode::show(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::code::analysis::inspect::CodeCleanup, window, cx| {
                crate::code::analysis::inspect::cleanup_current(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::navigate::gototest::GotoTest, window, cx| {
                crate::navigate::gototest::run(this, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::navigate::gototest::CreateTest, window, cx| {
                crate::navigate::gototest::run(this, true, window, cx)
            }))
            .on_action(cx.listener(
                |this, _: &crate::lang::jvm::kotlin::kotlin_replace::ReplaceDeprecatedUsages, window, cx| {
                    crate::lang::jvm::kotlin::kotlin_replace::run(this, window, cx)
                },
            ))
            .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                this.editors.update(cx, |a, cx| a.reopen_closed(window, cx))
            }))
            .on_action(
                cx.listener(|this, _: &SplitRight, _, cx| {
                    this.editors.update(cx, |a, cx| a.split(Dir::Row, false, cx))
                }),
            )
            .on_action(cx.listener(|this, _: &SplitDown, _, cx| {
                this.editors.update(cx, |a, cx| a.split(Dir::Column, false, cx))
            }))
            .on_action(cx.listener(|this, _: &SplitAndMoveRight, _, cx| {
                this.editors.update(cx, |a, cx| a.split(Dir::Row, true, cx))
            }))
            .on_action(cx.listener(|this, _: &SplitAndMoveDown, _, cx| {
                this.editors.update(cx, |a, cx| a.split(Dir::Column, true, cx))
            }))
            .on_action(
                cx.listener(|this, _: &NextSplitter, _, cx| this.editors.update(cx, |a, cx| a.next_group_by(1, cx))),
            )
            .on_action(
                cx.listener(|this, _: &PrevSplitter, _, cx| this.editors.update(cx, |a, cx| a.next_group_by(-1, cx))),
            )
            .on_action(cx.listener(|this, _: &Unsplit, _, cx| {
                this.editors.update(cx, |a, cx| {
                    let id = a.focused_id();
                    a.unsplit(id, cx)
                })
            }))
            .on_action(cx.listener(|this, _: &UnsplitAll, _, cx| this.editors.update(cx, |a, cx| a.unsplit_all(cx))))
            .on_action(cx.listener(|this, _: &ChangeSplitterOrientation, _, cx| {
                this.editors.update(cx, |a, cx| a.flip_split(cx))
            }))
            .on_action(
                cx.listener(|this, _: &MaximizeEditor, _, cx| this.editors.update(cx, |a, cx| a.toggle_maximized(cx))),
            )
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.select_tab(1, window, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, window, cx| this.select_tab(-1, window, cx)))
            .on_action(cx.listener(|this, _: &lsp::NavBack, window, cx| {
                this.editors.update(cx, |a, cx| a.navigate(false, window, cx))
            }))
            .on_action(cx.listener(|this, _: &lsp::NavForward, window, cx| {
                this.editors.update(cx, |a, cx| a.navigate(true, window, cx))
            }))
            .on_action(cx.listener(|this, _: &lsp::LastEditLocation, window, cx| {
                this.editors.update(cx, |a, cx| a.go_to_edit(false, window, cx))
            }))
            .on_action(cx.listener(|this, _: &lsp::NextEditLocation, window, cx| {
                this.editors.update(cx, |a, cx| a.go_to_edit(true, window, cx))
            }))
            .on_action(cx.listener(|this, _: &crate::navigate::everywhere::SearchEverywhere, window, cx| {
                this.search_everywhere(crate::navigate::everywhere::Tab::All, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::navigate::everywhere::SearchActions, window, cx| {
                this.search_everywhere(crate::navigate::everywhere::Tab::Actions, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::navigate::quick::OpenClass, window, cx| {
                this.quick_open(Mode::Classes, window, cx)
            }))
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, window, cx| {
                let m = ev.modifiers;
                let others = m.control || m.alt || m.platform || m.function;
                let now = cx.background_executor().now();
                if this.double_shift.modifiers(m.shift, others, now) {
                    this.search_everywhere(crate::navigate::everywhere::Tab::All, window, cx);
                }
                let not_ctrl = m.shift || m.alt || m.platform || m.function;
                if this.double_ctrl.modifiers(m.control, not_ctrl, now) {
                    this.run_anything(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| this.quick_open(Mode::Files, window, cx)))
            .on_action(cx.listener(|this, _: &RecentFiles, window, cx| this.quick_open(Mode::Recent, window, cx)))
            .on_action(cx.listener(|this, _: &NavigationBar, _, cx| {
                if let Some(view) = this.editors.read(cx).active().cloned() {
                    view.update(cx, |v, cx| v.open_navigation_bar(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &OpenSymbol, window, cx| this.quick_open(Mode::Symbols, window, cx)))
            .on_action(cx.listener(|this, _: &GoToLine, window, cx| this.quick_open(Mode::Line, window, cx)))
            .on_action(cx.listener(|this, _: &crate::edit::actions::FileStructure, window, cx| {
                crate::edit::actions::file_structure(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FindInFiles, window, cx| this.find_in_files(false, window, cx)))
            .on_action(cx.listener(|this, _: &ReplaceInFiles, window, cx| this.find_in_files(true, window, cx)))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| this.browse(window, cx)))
            .on_action(cx.listener(|this, _: &OpenInNewWindow, window, cx| this.browse_new_window(window, cx)))
            .on_action(cx.listener(|this, _: &crate::lang::jvm::java::resbundle::NewResourceBundle, _, cx| {
                this.tree.update(cx, |t, cx| t.new_bundle(cx))
            }))
            .on_action(cx.listener(|this, _: &crate::lang::rust::packages::newcrate::NewCargoCrate, _, cx| {
                this.tree.update(cx, |t, cx| t.new_crate(cx))
            }))
            .on_action(cx.listener(
                |this, _: &crate::lang::py::packages::newpyproject::NewPythonProject, window, cx| {
                    this.new_python_project(window, cx)
                },
            ))
            .on_action(cx.listener(|_, _: &NewWindow, window, cx| {
                window.defer(cx, |_, cx| {
                    Workspace::open_new(None, cx);
                })
            }))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.request_quit(window, cx)))
            .on_action(
                cx.listener(|this, _: &crate::shell::whatsnew::WhatsNew, window, cx| this.open_whats_new(window, cx)),
            )
            .on_action(cx.listener(|_, _: &crate::app::log::ShowLog, _, cx| crate::app::log::show(cx)))
            .on_action(cx.listener(|this, _: &crate::shell::mainmenu::About, window, cx| this.about(window, cx)))
            .on_action(cx.listener(|this, _: &crate::shell::mainmenu::ShowMainMenu, window, cx| {
                this.toggle_main_menu(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::exec::exttools::ExternalTools, _, cx| this.choose_external_tool(cx)),
            )
            .on_action(cx.listener(|this, tool: &crate::exec::exttools::RunExternalTool, _, cx| {
                let file = this.active_editor(cx).map(|e| e.read(cx).path.clone());
                this.run_external_tool_on(&tool.0, file, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::lang::web::npm::npmversionsview::ExplainNpmVersions, _, cx| {
                crate::lang::web::npm::npmversionsview::open(this, cx)
            }))
            .when(ide_host::plugins::enabled(), |d| {
                d.on_action(cx.listener(|this, _: &crate::plugins::ShowPlugins, window, cx| {
                    this.open_plugins(window, cx);
                }))
                .on_action(cx.listener(
                    |this, _: &crate::plugins::InstallPluginFromDisk, window, cx| {
                        this.pick_plugin_source(false, window, cx)
                    },
                ))
            })
            .on_action(cx.listener(|this, _: &crate::plugins::RunPluginCommand, _, cx| this.run_plugin_command(cx)))
            .on_action(cx.listener(|this, run: &crate::plugins::ui::RunCommand, window, cx| {
                // A shortcut is bound for every window, the plugin may be off in this one's project.
                match crate::plugins::ui::runs(&run.plugin, &this.backend.window, cx) {
                    true => {
                        let run = this.tree.read(cx).about_selection(run.clone(), window, cx);
                        this.run_plugin(run, cx)
                    }
                    false => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|this, _: &crate::plugins::ImportIntellijTheme, window, cx| {
                this.pick_plugin_source(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::ai::mcp::ToggleMcpServer, _, cx| this.toggle_mcp_server(cx)))
            .on_action(
                cx.listener(|this, _: &crate::project::newproject::NewProject, window, cx| {
                    this.new_project(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &crate::project::newproject::EditFileTemplates, window, cx| {
                this.edit_file_templates(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::exec::runany::RunAnything, window, cx| this.run_anything(window, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::http::httpclient::RunHttpRequest, window, cx| {
                this.http_run_at_caret(window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::http::httpclient::SelectHttpEnvironment, window, cx| {
                this.http_choose_environment(window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::http::httpclient::ShowHttpHistory, window, cx| {
                this.http_history(window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::http::httpclient::ShowHttpCookies, window, cx| {
                crate::http::httpcookies::open(this.backend().clone(), window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::http::httpclient::ConvertToCurl, _, cx| this.http_copy_curl(cx)))
            .on_action(cx.listener(|this, _: &crate::project::scratch::NewScratchFile, window, cx| {
                this.new_scratch_file(window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::lang::rust::packages::cargo::ShowPublishOrder, window, cx| {
                let Ok(cargo) = this.panel(ToolId::Cargo).downcast::<crate::lang::rust::packages::cargo::CargoPanel>()
                else {
                    return;
                };
                if !cargo.update(cx, |c, cx| c.show_publish_order(cx)) {
                    this.show_tool(ToolId::Cargo, cx);
                    let focus = cargo.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                    if !cargo.read(cx).publish_pending() {
                        this.notify(Level::Info, "Select a workspace member in the Cargo window", cx);
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &crate::shell::entry::trust::ManageTrustedLocations, window, cx| {
                this.manage_trusted_locations(window, cx)
            }));
        let root = crate::shell::menus::attach(root, self, cx);
        let Some(project) = &self.project else {
            return root
                .child(crate::shell::titlebar::bar(window, None, cx))
                .child(div().flex_1().min_h_0().map(|d| {
                    let page: Option<(AnyView, &'static str)> = match (&self.whats_new, &self.welcome_plugins) {
                        (Some(page), _) => Some((page.clone().into(), "whats-new-close")),
                        (None, Some(page)) => Some((page.clone().into(), "plugins-close")),
                        (None, None) => None,
                    };
                    match page {
                        Some((page, close)) => d
                            .flex()
                            .flex_col()
                            .child(div().flex().flex_row().justify_end().px_2().py_1().bg(p.island).child(
                                Button::new(close).small().label("Close").on_click(cx.listener(|this, _, _, cx| {
                                    if this.whats_new.take().is_none() {
                                        this.welcome_plugins = None;
                                    }
                                    cx.notify();
                                })),
                            ))
                            .child(div().flex_1().min_h_0().child(page)),
                        None if self.editors.read(cx).diff_tab().is_some() => d.child(self.editors.clone()),
                        None => d.child(self.welcome.clone()),
                    }
                }))
                .children(self.trust_dialog.clone())
                .child(self.overlay.clone())
                .children(self.new_project.clone());
        };
        let editors = self.editors.clone();
        let editor_dialogs = editors.update(cx, |editors, cx| editors.dialog_view(cx));
        let banner = (!project.trusted && !project.banner_dismissed).then(|| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .mx(metrics::island_gap())
                .mb(metrics::island_gap())
                .px_3()
                .py_1()
                .rounded(metrics::island_radius())
                .border_1()
                .border_color(p.feedback_warning_border)
                .bg(p.feedback_warning)
                .child(div().flex_1().child(match &project.restricted_by {
                    Some(by) => SharedString::from(crate::app::locale::message(
                        "Restricted mode: running, debugging and building are off until you trust {project}.",
                        "project",
                        &by.display().to_string(),
                    )),
                    None => crate::app::locale::text(
                        "Restricted mode: running, debugging and building are off until you trust this project.",
                    ),
                }))
                .child(
                    Button::new("trust")
                        .primary()
                        .small()
                        .label(crate::app::locale::text("Trust project"))
                        .on_click(cx.listener(|this, _, _, cx| this.trust_project(cx))),
                )
                .child(
                    Button::new("restricted")
                        .small()
                        .label(crate::app::locale::text("Stay restricted"))
                        .on_click(cx.listener(|this, _, _, cx| this.stay_restricted(cx))),
                )
        });
        let lost = self.remote_banner(cx);
        let setting = cx.global::<theme::Setting>().clone();
        let layout = toolbar::layout(setting.main_toolbar.as_ref());
        // Mixed with what is behind it: the hairline colour is lost on the frame and on the project's tint.
        let border = theme::palette(cx).fg_muted.opacity(0.4);
        let separator = || {
            let line = div().debug_selector(|| "title-separator".into()).w(px(1.)).h(px(16.)).mx(px(4.)).bg(border);
            line.into_any_element()
        };
        let zone = |ids: &[String], cx: &mut Context<Self>| -> Vec<AnyElement> {
            toolbar::drawn(ids, |id| self.title_widget(id, cx))
                .into_iter()
                .map(|widget| widget.unwrap_or_else(separator))
                .collect()
        };
        let mut row = div().flex().flex_row().items_center().size_full().gap(px(4.)).px(px(10.));
        if crate::shell::mainmenu::IN_WINDOW {
            row = row.child(
                self.title_button("main-menu", "main-menu", "Main Menu", cx)
                    .debug_selector(|| "main-menu".into())
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_main_menu(window, cx))),
            );
        }
        if let Some(bar) = self.main_menu.bar() {
            let bar = div().flex_1().min_w_0().h_full().child(bar.clone());
            row = row.child(bar.debug_selector(|| "main-menu-bar".into()));
        } else if setting.show_main_toolbar {
            row = row
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        this.gear = None;
                        this.toolbar_menu = Some(e.position);
                        cx.notify();
                    }),
                )
                .children(zone(&layout.left, cx))
                .child(div().flex_1())
                .children(zone(&layout.center, cx))
                .child(div().flex_1())
                .children(zone(&layout.right, cx))
                .child(
                    self.title_button("title-gear", "settings", "IDE and Project Settings", cx)
                        .debug_selector(|| "title-gear".into())
                        .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                            // The submenu opens to the right of the menu: keep both inside the window.
                            this.gear =
                                if this.gear.is_some() { None } else { Some(e.position() - point(px(320.), px(0.))) };
                            cx.notify();
                        })),
                );
        }
        let name = project.root.file_name().map(|n| n.to_string_lossy().into_owned());
        let title = crate::shell::titlebar::bar(window, name.as_deref(), cx).child(row);
        let strip = |buttons: Vec<_>| div().flex().flex_col().gap(px(10.)).children(buttons);
        let shown = |t: &ToolId| {
            self.pinned.contains(t) || [self.left, self.left_low, self.right, self.bottom].contains(&Some(*t))
        };
        let tools = self.tools();
        // A window keeps its row when it opens, so the rows below stay in their places.
        let listed =
            |t: &ToolId| (!shown(t) || !ToolId::PINNED.contains(t)) && (*t != ToolId::Ports || self.remote.is_some());
        let more_tools: Vec<ToolId> = tools.iter().copied().filter(listed).collect();
        let mut top: Vec<_> =
            tools.iter().copied().filter(|t| t.is_left() && shown(t)).map(|t| self.stripe_button(t, cx)).collect();
        if !more_tools.is_empty() {
            top.push(
                self.title_button("stripe-more", "more", "More Tool Windows", cx)
                    .size(metrics::stripe_button())
                    .debug_selector(|| "stripe-more".into())
                    .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                        this.more = Some(e.position());
                        cx.notify();
                    })),
            );
        }
        let me = cx.entity();
        let more_menu = self.more.map(|at| {
            let rows: Vec<_> = more_tools
                .iter()
                .map(|t| {
                    let at = tools.iter().position(|x| x == t).unwrap_or(0);
                    let open = [self.left, self.left_low, self.right, self.bottom].contains(&Some(*t));
                    crate::ui::ctxpop::Row::item(at, t.title().to_string()).active(open)
                })
                .collect();
            let (pick, close, listed) = (me.clone(), me.clone(), tools.clone());
            crate::ui::ctxpop::menu(
                "stripe-more-menu",
                at,
                &rows,
                move |id| {
                    let (ws, tool) = (pick.clone(), listed[id]);
                    Box::new(move |_, _, cx| {
                        ws.update(cx, |w, cx| {
                            w.more = None;
                            w.show_tool(tool, cx);
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.more = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let bookmarks_menu = self.bookmarks_popup.map(|at| {
            let bookmarks = self.bookmarks_panel();
            let rows = bookmarks.read(cx).popup_rows(cx);
            let (pick, close) = (me.clone(), me.clone());
            crate::ui::ctxpop::menu(
                "bookmarks-popup",
                at,
                &rows,
                move |id| {
                    let ws = pick.clone();
                    let bookmarks = bookmarks.clone();
                    Box::new(move |_, window, cx| {
                        ws.update(cx, |w, cx| {
                            w.bookmarks_popup = None;
                            cx.notify();
                        });
                        bookmarks.update(cx, |b, cx| b.open(id, window, cx));
                    })
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.bookmarks_popup = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let recent_menu = self.recent.as_ref().map(|(at, entries)| {
            let root = self.project.as_ref().map(|p| p.root.clone()).unwrap_or_default();
            let rows: Vec<_> = if entries.is_empty() {
                vec![crate::ui::ctxpop::Row::item(0, "No recent changes").when(false)]
            } else {
                entries
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        crate::ui::ctxpop::Row::item(i, crate::vcs::difftab::recent_label(e, &root))
                            .hint(&crate::vcs::difftab::stamp(e.timestamp_ms))
                    })
                    .collect()
            };
            let targets: Vec<PathBuf> = entries
                .iter()
                .map(|e| if e.kind == ide_workspace::HistoryKind::Label { root.clone() } else { e.path.0.clone() })
                .collect();
            let (pick, close) = (me.clone(), me.clone());
            crate::ui::ctxpop::menu(
                "recent-changes",
                *at,
                &rows,
                move |id| {
                    let (ws, target) = (pick.clone(), targets.get(id).cloned());
                    Box::new(move |_, window, cx| {
                        ws.update(cx, |w, cx| {
                            w.recent = None;
                            if let Some(path) = target.clone() {
                                w.open_local_history(path, window, cx);
                            }
                            cx.notify();
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.recent = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let gear_menu = self.gear.map(|at| {
            use crate::app::locale::text;
            let current = cx.global::<theme::Setting>().clone();
            let shown = current.theme_id(window.appearance() == WindowAppearance::Dark);
            let mut themes: Vec<_> = theme::BUILTIN_THEMES
                .iter()
                .enumerate()
                .map(|(i, (id, label, _))| crate::ui::ctxpop::Row::item(i, *label).active(shown == *id))
                .collect();
            themes.push(crate::ui::ctxpop::Row::Sep);
            themes.push(
                crate::ui::ctxpop::Row::item(theme::BUILTIN_THEMES.len(), text("Red-Green Vision").to_string())
                    .active(current.red_green),
            );
            let (pick, close) = (me.clone(), me.clone());
            crate::ui::ctxpop::menu(
                "gear-menu",
                at,
                &[
                    crate::ui::ctxpop::Row::Sub { label: text("Theme").to_string(), rows: themes },
                    crate::ui::ctxpop::Row::Sub {
                        label: text("Customize Main Toolbar").to_string(),
                        rows: Self::toolbar_rows(10, cx),
                    },
                    crate::ui::ctxpop::Row::Sub {
                        label: text("Background Image").to_string(),
                        rows: vec![
                            crate::ui::ctxpop::Row::item(8, text("Set Background Image\u{2026}").to_string()),
                            crate::ui::ctxpop::Row::item(9, text("Remove Background Image").to_string())
                                .when(!current.background.path.is_empty()),
                        ],
                    },
                    crate::ui::ctxpop::Row::Sep,
                    crate::ui::ctxpop::Row::item(GEAR_TRUST, text("Trusted Locations\u{2026}").to_string()),
                ],
                move |id| {
                    let ws = pick.clone();
                    Box::new(move |_, window, cx| {
                        ws.update(cx, |w, cx| match id {
                            GEAR_TRUST => {
                                w.gear = None;
                                w.manage_trusted_locations(window, cx)
                            }
                            _ if id < theme::BUILTIN_THEMES.len() => {
                                w.choose_theme(theme::BUILTIN_THEMES[id].0, window, cx)
                            }
                            8 => {
                                w.gear = None;
                                w.choose_background_image(window, cx)
                            }
                            9 => {
                                w.gear = None;
                                w.set_background_image(None, window, cx)
                            }
                            _ if id < 10 => w.toggle_red_green(window, cx),
                            _ => w.pick_toolbar(id - 10, window, cx),
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.gear = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let toolbar_menu = self.toolbar_menu.map(|at| {
            let (pick, close) = (me.clone(), me.clone());
            crate::ui::ctxpop::menu(
                "toolbar-menu",
                at,
                &Self::toolbar_rows(0, cx),
                move |id| {
                    let ws = pick.clone();
                    Box::new(move |_, window, cx| ws.update(cx, |w, cx| w.pick_toolbar(id, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.toolbar_menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let options_menu = self.options_menu.map(|(tool, at)| {
            let (pick, close) = (me.clone(), me.clone());
            let maxed = self.maximized == Some(tool);
            let mut rows = vec![crate::ui::ctxpop::Row::item(0, if maxed { "Restore Size" } else { "Maximize" })];
            if tool == ToolId::Terminal {
                rows.push(crate::ui::ctxpop::Row::item(2, "Detach Terminal"));
            }
            rows.extend([crate::ui::ctxpop::Row::Sep, crate::ui::ctxpop::Row::item(1, "Hide")]);
            crate::ui::ctxpop::menu(
                "tool-options-menu",
                at - point(px(120.), px(0.)),
                &rows,
                move |id| {
                    let ws = pick.clone();
                    Box::new(move |_, window, cx| {
                        ws.update(cx, |w, cx| {
                            w.options_menu = None;
                            match id {
                                0 => w.toggle_maximized(tool, cx),
                                2 => w.detach_terminal(window, cx),
                                _ => w.toggle_tool(tool, cx),
                            }
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.options_menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let stripe_menu = self.stripe_menu.map(|(tool, at)| {
            let (pick, close) = (me.clone(), me.clone());
            crate::ui::ctxpop::menu(
                "stripe-button-menu",
                at,
                &[crate::ui::ctxpop::Row::item(0, "Hide")],
                move |_| {
                    let ws = pick.clone();
                    Box::new(move |_, _, cx| ws.update(cx, |w, cx| w.hide_stripe_button(tool, cx)))
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.stripe_menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let low: Vec<_> = tools
            .iter()
            .copied()
            .filter(|t| !t.is_left() && !t.is_right() && shown(t))
            .map(|t| self.stripe_button(t, cx))
            .collect();
        let right_buttons: Vec<_> =
            tools.iter().copied().filter(|t| t.is_right() && shown(t)).map(|t| self.stripe_button(t, cx)).collect();
        let right_strip = (!right_buttons.is_empty()).then(|| {
            div()
                .flex_none()
                .w(metrics::stripe_button() + metrics::STRIPE_PAD + metrics::island_gap())
                .flex()
                .flex_col()
                .pr(metrics::STRIPE_PAD)
                .pl(metrics::island_gap())
                .pt(px(5.))
                .child(strip(right_buttons))
        });
        let right = self.right.map(|t| div().size_full().pl(metrics::island_gap() / 2.).child(self.island(t, cx)));
        let left_strip = div()
            .flex_none()
            .w(metrics::stripe_button() + metrics::STRIPE_PAD + metrics::island_gap())
            .flex()
            .flex_col()
            .justify_between()
            .pl(metrics::STRIPE_PAD)
            .pr(metrics::island_gap())
            .pt(px(5.))
            .pb(metrics::island_gap())
            .child(strip(top))
            .child(strip(low));
        let half = metrics::island_gap() / 2.;
        let editors = div().size_full().pl(half).pb(half).child(
            div()
                .size_full()
                .overflow_hidden()
                .rounded(metrics::island_radius())
                .bg(p.island)
                .child(self.editors.clone())
                .relative()
                .children(crate::shell::look::island_outline(&p)),
        );
        let bottom = self.bottom.map(|t| div().size_full().pl(half).pt(half).child(self.island(t, cx)));
        let center =
            v_resizable("bottom-split").with_state(&self.bottom_split).child(resizable_panel().child(editors)).child(
                resizable_panel()
                    .visible(bottom.is_some())
                    .size(px(220.))
                    .size_range(px(80.)..bottom_max(window.viewport_size().height))
                    .fixed()
                    .children(bottom),
            );
        let side = match (self.left, self.left_low) {
            (None, None) => None,
            (Some(t), None) | (None, Some(t)) => Some(div().size_full().pr(half).child(self.island(t, cx))),
            (Some(a), Some(b)) => Some(
                div().size_full().pr(half).child(
                    v_resizable("left-split")
                        .with_state(&self.low_split)
                        .child(resizable_panel().child(div().size_full().pb(half).child(self.island(a, cx))))
                        .child(
                            resizable_panel()
                                .size_range(px(80.)..px(900.))
                                .child(div().size_full().pt(half).child(self.island(b, cx))),
                        ),
                ),
            ),
        };
        let maximized = self
            .maximized
            .filter(|t| [self.left, self.left_low, self.right, self.bottom].contains(&Some(*t)))
            .map(|t| div().size_full().pl(half).pb(half).child(self.island(t, cx)));
        let left_open = side.is_some();
        let panels = self.maximized.is_none() && !self.view_mode.hides_chrome();
        self.apply_sizes([left_open, self.bottom.is_some(), self.right.is_some()].map(|o| o && panels), window, cx);
        if self.view_mode.hides_chrome() {
            // The layout state is left alone, so leaving the mode brings back what it hid.
            let columns =
                self.backend.host.global_settings.read_effective(|s| s.editor.appearance.distraction_free_width);
            let column = crate::shell::modes::column_width(columns);
            return root
                .child(crate::shell::titlebar::bar(window, name.as_deref(), cx))
                .child(
                    div()
                        .debug_selector(|| "distraction-free".into())
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_row()
                        .justify_center()
                        .pb(metrics::island_gap())
                        .child(
                            div()
                                .debug_selector(|| "distraction-free-column".into())
                                .h_full()
                                .w(column)
                                .max_w_full()
                                .overflow_hidden()
                                .rounded(metrics::island_radius())
                                .bg(p.island)
                                .child(self.editors.clone())
                                .relative()
                                .children(crate::shell::look::island_outline(&p)),
                        ),
                )
                .children(crate::shell::look::background(&self.background_image(cx), window.viewport_size()))
                .children(self.quick_list_popup(window, cx))
                .children(self.debugger.read(cx).evaluate_box().cloned())
                .child(self.quick.clone())
                .child(self.everywhere.clone())
                .child(self.find_popup.clone())
                .children(editor_dialogs)
                .child(self.sync_dialog.clone())
                .children(self.gitlab_dialogs.views())
                .child(self.conflicts.clone())
                .children(self.assistant_popup(cx))
                .child(over_dialogs(self.overlay.clone(), window, cx));
        }
        let corners = self.corners([left_open, self.right.is_some()], cx);
        root.child(title)
            .children(banner)
            .children(lost)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(left_strip)
                    .child(self.corner_drags(cx).children(maximized).when(self.maximized.is_none(), |d| {
                        d.child(
                            h_resizable("side-split")
                                .with_state(&self.side_split)
                                .child(
                                    resizable_panel()
                                        .visible(side.is_some())
                                        .size(px(260.))
                                        .size_range(px(120.)..px(700.))
                                        .fixed()
                                        .children(side),
                                )
                                .child(resizable_panel().child(center))
                                .child(
                                    resizable_panel()
                                        .visible(right.is_some())
                                        .size(px(280.))
                                        .size_range(px(160.)..px(700.))
                                        .fixed()
                                        .children(right),
                                ),
                        )
                        .children(corners)
                    }))
                    .children(right_strip),
            )
            .when(setting.show_status_bar, |d| d.child(self.status_bar.clone()))
            .children(crate::shell::look::background(&self.background_image(cx), window.viewport_size()))
            .children(more_menu)
            .children(gear_menu)
            .children(toolbar_menu)
            .children(bookmarks_menu)
            .children(recent_menu)
            .children(options_menu)
            .children(stripe_menu)
            .children(self.quick_list_popup(window, cx))
            .children(self.debugger.read(cx).evaluate_box().cloned())
            .child(self.quick.clone())
            .child(self.everywhere.clone())
            .child(self.find_popup.clone())
            .children(editor_dialogs)
            .child(over_dialogs(self.chooser.clone(), window, cx))
            .child(self.sync_dialog.clone())
            .children(self.gitlab_dialogs.views())
            .child(self.conflicts.clone())
            .children(self.trust_dialog.clone())
            .children(self.publish_order.clone())
            .children(self.assistant_popup(cx))
            .child(over_dialogs(self.overlay.clone(), window, cx))
            .children(self.trust_question.clone())
            .children(self.mcp_confirm.clone())
            .children(self.new_project.clone())
            .children(self.deploy_dialog.clone())
            .when(window.is_window_active() && self.askpass.read(cx).current().is_some(), |d| {
                d.child(self.askpass.clone())
            })
    }
}

/// A question or a balloon, above an open dialog such as Settings, whose pages have actions that ask and tell.
fn over_dialogs(layer: impl IntoElement, window: &mut Window, cx: &mut App) -> AnyElement {
    // The kit draws its dialogs at 10 and their number.
    const PRIORITY: usize = 100;
    match window.has_active_dialog(cx) {
        true => deferred(layer).with_priority(PRIORITY).into_any_element(),
        false => layer.into_any_element(),
    }
}
