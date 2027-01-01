//! The run widget of the toolbar: the chosen configuration, its menu and buttons, and the dialog of all configurations.

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Chooser,
    Devices,
    PluginDevices,
    More,
    /// CLion's CMake profile switcher.
    Profiles,
}

/// The icon of a configuration kind in the chooser (`configIcon` of the web version).
pub fn config_icon(kind: &str, is_test: bool) -> &'static str {
    match kind {
        "make" => "file-makefile",
        "cmake" => "file-cmake",
        "compound" => "gutter-run-all",
        unity::CONSOLE => "unity-connected",
        "program" | "jar-application" => "file-binary",
        "spring-boot" => "spring-boot",
        "tomcat" => "tomcat",
        "npm" => "file-npm",
        "bun" => "file-bun",
        "deno" => "file-ts",
        "cargo" => "file-cargo",
        "gpui" | "diesel" => "file-rust",
        "gradle" => "file-gradle",
        "android" => "file-kotlin",
        "flutter" => "file-dart",
        "maven" => "file-maven",
        "dotnet" | "dotnet-test" => "file-csharp",
        "go" => "file-go",
        "rebar3" | "escript" => "file-erlang",
        "mix" => "file-elixir",
        "node" => "file-js",
        "application" => "symbol-class",
        "java-file" => "file-java",
        "rustc" => "file-rust",
        "cc" | "cmake-application" | "meson-application" => "file-cpp",
        "shell" => "file-shell",
        "ruby" => "file-ruby",
        "php" => "file-php",
        "perl" => "file-perl",
        "lua" => "file-lua",
        "r" => "file-r",
        "swift" | "swiftpm" => "file-swift",
        "dart" => "file-dart",
        "elixir" => "file-elixir",
        "scala-cli" | "sbt" => "file-scala",
        "kotlinc" | "kotlin-file" => "file-kotlin",
        "kotlin" => "file-kotlin-script",
        "zig" | "zig-application" => "file-zig",
        "native" => "file-binary",
        "python" | "pytest" | "unittest" | "doctest" | "django" | "sphinx" => "file-python",
        "phpunit" | "composer" => "file-php",
        "dart-command" => "file-dart",
        _ if is_test => "check",
        _ => "toolwindow-terminal",
    }
}

/// The title bar widget: configuration chooser, Run, Debug and Stop icon buttons, and the "more" menu.
pub struct RunBar {
    pub(super) run: Entity<Run>,
    workspace: WeakEntity<Workspace>,
    debugger: Entity<Debugger>,
    form: Option<Entity<ConfigForm>>,
    pub(super) menu: Option<Menu>,
    /// The folded groups of the chooser, read when it opens.
    folded: Vec<String>,
    /// The enabled CMake profiles, read when their menu opens; the error when they cannot be read.
    profiles: Option<Result<Vec<String>, String>>,
    _subscriptions: Vec<Subscription>,
}

impl RunBar {
    pub fn new(
        run: Entity<Run>,
        workspace: WeakEntity<Workspace>,
        debugger: Entity<Debugger>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![cx.observe(&run, |_, run, cx| {
            run.update(cx, |r, cx| r.list_devices_once(cx));
            cx.notify()
        })];
        Self {
            run,
            workspace,
            debugger,
            form: None,
            menu: None,
            folded: Vec::new(),
            profiles: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    pub fn toggle_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = if self.menu == Some(menu) { None } else { Some(menu) };
        if self.menu == Some(Menu::Profiles) {
            self.load_profiles(cx);
        } else if self.menu == Some(Menu::Devices) {
            self.run.update(cx, |r, cx| r.load_devices(false, cx));
        } else if self.menu == Some(Menu::Chooser) {
            self.folded = self.run.read(cx).folded_groups();
        } else if self.menu == Some(Menu::PluginDevices) {
            self.run.update(cx, |r, cx| r.list_devices(cx));
        }
        cx.notify();
    }

    pub(super) fn toggle_group(&mut self, kind: &str, cx: &mut Context<Self>) {
        self.run.update(cx, |r, cx| r.toggle_group(kind, cx));
        self.folded = self.run.read(cx).folded_groups();
        cx.notify();
    }

    /// The configurations by type, each type under a header that folds it (IDEA's chooser).
    fn chooser_rows(&self, selected: Option<&str>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let run = self.run.read(cx);
        let configs = run.configs().to_vec();
        let groups = chooser::groups(&configs);
        let mut rows = Vec::new();
        for group in groups {
            let folded = self.folded.contains(&group.kind);
            let (kind, key) = (group.kind.clone(), group.kind.clone());
            let label = crate::app::locale::text(&group.label);
            let tip = if folded { "Expand {name}" } else { "Collapse {name}" };
            let toggle = cx.listener(move |this, _, _, cx| this.toggle_group(&kind, cx));
            rows.push(
                div()
                    .id(SharedString::from(format!("run-group-{key}")))
                    .debug_selector(move || format!("run-group-{key}"))
                    .tab_index(0)
                    .h(px(24.))
                    .flex_none()
                    .px(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .hover(|d| d.bg(p.hover))
                    .focus_visible(|d| d.bg(p.hover))
                    .child(icons::icon(if folded { "chevron-right" } else { "chevron-down" }, px(14.), cx))
                    .child(div().truncate().child(label.clone()))
                    .child(group.configs.len().to_string())
                    .tooltip(theme::tooltip(crate::app::locale::message(tip, "name", &label)))
                    .on_click(toggle)
                    .into_any_element(),
            );
            for config in group.configs.iter().filter(|_| !folded) {
                let (id, row) = (config.id.clone(), config.id.clone());
                rows.push(
                    crate::shell::titlebar::popup_row(
                        SharedString::from(format!("run-config-{row}")),
                        Some(config_icon(&config.kind, config.is_test)),
                        chooser::label(config, &configs),
                        None,
                        cx,
                    )
                    .debug_selector(move || format!("run-config-{row}"))
                    .flex_none()
                    .when(Some(id.as_str()) == selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.run.update(cx, |run, cx| run.select(&id, cx));
                        cx.notify();
                    }))
                    .into_any_element(),
                );
            }
        }
        rows
    }

    /// Lists the enabled profiles afresh (saved ones, then presets), as the web chooser does when it opens.
    fn load_profiles(&mut self, cx: &mut Context<Self>) {
        self.profiles = None;
        let backend = self.workspace.read_with(cx, |w, _| w.backend().clone());
        let Ok(backend) = backend else { return };
        let task = backend.call(cx, |host, w| async move { ops::build::cmake_profiles(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.profiles = Some(
                    result
                        .map(|list| list.profiles.into_iter().filter(|p| p.enabled).map(|p| p.name).collect())
                        .map_err(|e| e.message),
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn profile_names(&self) -> Option<&[String]> {
        self.profiles.as_ref().and_then(|p| p.as_ref().ok()).map(Vec::as_slice)
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn run(&self) -> &Entity<Run> {
        &self.run
    }

    pub fn form(&self) -> Option<&Entity<ConfigForm>> {
        self.form.as_ref()
    }

    fn show_output(&self, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| w.show_tool(ToolId::Run, cx)).ok();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.run.update(cx, |run, cx| run.stop_selected(cx));
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.show_output(cx);
        self.run.update(cx, |run, cx| run.run_selected(cx));
    }

    /// Asks before removing the selected configuration.
    pub fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = self.run.read(cx).selected_config().cloned() else { return };
        let Some(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()).ok() else { return };
        let run = self.run.clone();
        let prompt = Prompt {
            title: crate::app::locale::message("Delete \"{name}\"?", "name", &config.name),
            body: if config.detected {
                "It is detected from the project and will be hidden.".into()
            } else {
                "The saved configuration is removed from the project.".into()
            },
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, _, cx| run.update(cx, |run, cx| run.delete(&config.id, cx))).danger(),
                Choice::cancel(),
            ],
        };
        overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Opens the editor dialog on the selected configuration, or on a blank one.
    pub fn edit(&mut self, blank: bool, window: &mut Window, cx: &mut Context<Self>) {
        let base = if blank { None } else { self.run.read(cx).selected_config().cloned() };
        self.edit_base(base, window, cx);
    }

    /// Run > Open Core Dump: the Run/Debug Configurations dialog with a new Core Dump configuration, whose Debug opens
    /// the dump.
    pub fn open_core_dump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ty) = runtypes::type_for("core-dump") else { return };
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let blank = RunConfig {
            id: format!("user:{stamp:x}"),
            name: "Core Dump".into(),
            kind: "core-dump".into(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let config = ty.apply(blank, ty.new_params());
        self.edit_base(Some(config), window, cx);
    }

    /// The Run/Debug Configurations dialog with `config` (new or saved) in the form, as the Gradle and test trees'
    /// Modify Run Configuration opens it.
    pub fn edit_with(&mut self, config: RunConfig, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_base(Some(config), window, cx);
    }

    fn edit_base(&mut self, base: Option<RunConfig>, window: &mut Window, cx: &mut Context<Self>) {
        let templates = self.run.read(cx).templates.clone();
        let all = self.run.read(cx).configs().to_vec();
        let bar = cx.entity();
        let run = self.run.clone();
        let workspace = self.workspace.clone();
        let dialog_state = cx.new(|cx| ConfigDialog::new(bar, workspace, run.clone(), base, window, cx));
        self.form = Some(dialog_state.read(cx).form.clone());
        let _ = (templates, all);
        window.open_dialog(cx, move |dialog, _, _| {
            let (state, save_run) = (dialog_state.clone(), run.clone());
            dialog
                .title(crate::app::locale::text("Run/Debug Configurations"))
                .width(px(860.))
                .child(dialog_state.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("cfg-cancel")
                                .label(crate::app::locale::text("Cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("cfg-save").primary().label(crate::app::locale::text("Save")).on_click(
                            move |_, window, cx| {
                                let form = state.read(cx).form.clone();
                                let config = form.read(cx).config(cx);
                                if form.read(cx).is_complete(cx) {
                                    save_run.update(cx, |run, cx| run.save(config, cx));
                                    window.close_dialog(cx);
                                }
                            },
                        )),
                )
        });
    }
}

/// The Run/Debug Configurations dialog: the configurations at the left, the form of the chosen one at the right.
struct ConfigDialog {
    bar: Entity<RunBar>,
    workspace: WeakEntity<Workspace>,
    run: Entity<Run>,
    form: Entity<ConfigForm>,
    chosen: Option<String>,
    _run: Subscription,
}

impl ConfigDialog {
    pub(super) fn new(
        bar: Entity<RunBar>,
        workspace: WeakEntity<Workspace>,
        run: Entity<Run>,
        base: Option<RunConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let chosen = base.as_ref().map(|c| c.id.clone());
        let form = Self::form_for(&workspace, &run, base, window, cx);
        let _run = cx.observe(&run, |_, _, cx| cx.notify());
        Self { bar, workspace, run, form, chosen, _run }
    }

    fn form_for(
        workspace: &WeakEntity<Workspace>,
        run: &Entity<Run>,
        base: Option<RunConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ConfigForm> {
        let (templates, all, backend) = {
            let r = run.read(cx);
            (r.templates.clone(), r.configs().to_vec(), r.backend.clone())
        };
        let root = workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        cx.new(|cx| {
            let mut form = ConfigForm::new(base, templates, all, backend, false, window, cx);
            form.set_root(root);
            form
        })
    }

    pub(super) fn show(&mut self, base: Option<RunConfig>, window: &mut Window, cx: &mut Context<Self>) {
        self.chosen = base.as_ref().map(|c| c.id.clone());
        self.form = Self::form_for(&self.workspace, &self.run, base, window, cx);
        let form = self.form.clone();
        self.bar.update(cx, |b, _| b.form = Some(form));
        cx.notify();
    }

    pub(super) fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut config) =
            self.chosen.as_ref().and_then(|id| self.run.read(cx).configs().iter().find(|c| &c.id == id).cloned())
        else {
            return;
        };
        config.id = format!(
            "user:{:x}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        );
        config.name = format!("{} copy", config.name);
        config.detected = false;
        self.show(Some(config), window, cx);
    }

    pub(super) fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.chosen.clone() else { return };
        let next = self.run.read(cx).configs().iter().find(|c| c.id != id).cloned();
        self.run.update(cx, |r, cx| r.delete(&id, cx));
        self.show(next, window, cx);
    }
}

impl Render for ConfigDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let configs = self.run.read(cx).configs().to_vec();
        let all = configs.clone();
        let tool = |id: &'static str, icon: &'static str, tip: &'static str, enabled: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .p(px(4.))
                .rounded(metrics::control_radius())
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .child(icons::icon(icon, px(14.), cx))
                .tooltip(theme::tooltip(tip))
        };
        let has = self.chosen.is_some();
        let list = div()
            .w(px(220.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        tool("cfg-add", "plus", "Add New Configuration", true)
                            .on_click(cx.listener(|this, _, window, cx| this.show(None, window, cx))),
                    )
                    .child(
                        tool("cfg-remove", "minus", "Remove Configuration", has)
                            .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
                    )
                    .child(
                        tool("cfg-copy", "copy", "Copy Configuration", has)
                            .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
                    )
                    .child(
                        tool("cfg-sort", "sort", "Sort Configurations", configs.iter().any(|c| !c.detected)).on_click(
                            cx.listener(|this, _, _, cx| {
                                let chosen = this.chosen.clone();
                                this.run.update(cx, |r, cx| r.sort_configs(chosen.as_deref(), cx));
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .children(configs.into_iter().enumerate().map(|(i, c)| {
                let on = self.chosen.as_ref() == Some(&c.id);
                let id = format!("cfg-list-{i}");
                div()
                    .id(SharedString::from(id.clone()))
                    .debug_selector(move || id.clone())
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .when(on, |d| d.bg(p.tab_selected))
                    .when(!on, |d| d.hover(|d| d.bg(p.toolbar_hover)))
                    .child(icons::icon(config_icon(&c.kind, c.is_test), px(14.), cx))
                    .child(div().min_w_0().child(chooser::label(&c, &all)))
                    .on_click(cx.listener(move |this, _, window, cx| this.show(Some(c.clone()), window, cx)))
            }));
        div().flex().flex_row().gap_3().child(list).child(div().flex_1().min_w_0().child(self.form.clone()))
    }
}

impl RunBar {
    /// Opens the templates of the configuration types: what a new configuration of a type starts with.
    pub fn edit_templates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let templates = self.run.read(cx).templates.clone();
        let backend = self.run.read(cx).backend.clone();
        let root = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        let form = cx.new(|cx| {
            let first = templates.iter().find(|t| runtypes::type_for(&t.kind).is_some()).cloned();
            let mut form = ConfigForm::new(first, templates, Vec::new(), backend, true, window, cx);
            if form.kind() == "shell" && form.base.is_none() {
                form.set_kind("shell", window, cx);
            }
            form.set_root(root);
            form
        });
        self.form = Some(form.clone());
        let run = self.run.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (save_form, save_run) = (form.clone(), run.clone());
            dialog.title(crate::app::locale::text("Run configuration templates")).child(form.clone()).footer(
                DialogFooter::new()
                    .child(
                        Button::new("cfg-cancel")
                            .label(crate::app::locale::text("Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(Button::new("cfg-save").primary().label(crate::app::locale::text("Save")).on_click(
                        move |_, window, cx| {
                            let config = save_form.read(cx).config(cx);
                            save_run.update(cx, |run, cx| run.save_template(config, cx));
                            window.close_dialog(cx);
                        },
                    )),
            )
        });
    }

    fn icon_button(&self, id: &'static str, icon: &str, tip: String, tint: Option<Hsla>, cx: &App) -> Stateful<Div> {
        let p = theme::palette(cx);
        div()
            .id(id)
            .size(metrics::titlebar_button())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::toolbar_button_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.toolbar_hover))
            .child(icons::icon_tinted(icon, metrics::ICON, tint, cx))
            .tooltip(theme::tooltip(tip))
    }
}

impl Render for RunBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.run.read(cx).window.set(Some(window.window_handle()));
        self.run.update(cx, |run, cx| run.sync(cx));
        self.debugger.update(cx, |d, cx| d.sync(cx));
        let p = *theme::palette(cx);
        let run = self.run.read(cx);
        let selected = run.selected_config().cloned();
        let running = selected.as_ref().is_some_and(|c| run.runs_here(c));
        let has_any = !run.configs().is_empty();
        let name = selected.as_ref().map(|c| run.label_of(c));
        let profile = run.cmake_profile().map(str::to_owned);
        let flutter = (run.flutter_config().is_some() && matches!(run.key, Some((_, true))))
            .then(|| (run.flutter.label(), run.flutter.list.clone()));
        let enabled = |on: bool, d: Stateful<Div>| if on { d } else { d.opacity(0.4).cursor_default() };
        // CLion's CMake profile switcher, in projects whose configurations come from a profile.
        let profiles = profile.clone().map(|active| {
            div()
                .id("cmake-profile")
                .debug_selector(|| "cmake-profile".into())
                .h(metrics::toolbar_widget())
                .max_w(px(160.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(metrics::toolbar_button_radius())
                .cursor_pointer()
                .when(self.menu == Some(Menu::Profiles), |d| d.bg(p.toolbar_hover))
                .hover(|d| d.bg(p.toolbar_hover))
                .child(icons::icon("settings", px(16.), cx))
                .child(div().truncate().child(active))
                .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
                .tooltip(theme::tooltip("CMake Profile"))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Profiles, cx)))
        });
        let device = flutter.as_ref().map(|(active, _)| {
            div()
                .id("flutter-devices")
                .debug_selector(|| "flutter-devices".into())
                .h(metrics::toolbar_widget())
                .max_w(px(180.))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(metrics::toolbar_button_radius())
                .cursor_pointer()
                .when(self.menu == Some(Menu::Devices), |d| d.bg(p.toolbar_hover))
                .hover(|d| d.bg(p.toolbar_hover))
                .child(icons::icon("file-dart", px(16.), cx))
                .child(div().truncate().child(active.clone()))
                .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
                .tooltip(theme::tooltip("Flutter Device"))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Devices, cx)))
        });
        let plugin_device = self.plugin_device(cx).map(|(name, tip, muted)| {
            div()
                .id("run-devices")
                .debug_selector(|| "run-devices".into())
                .h(metrics::toolbar_widget())
                .max_w(px(180.))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(metrics::toolbar_button_radius())
                .cursor_pointer()
                .when(self.menu == Some(Menu::PluginDevices), |d| d.bg(p.toolbar_hover))
                .hover(|d| d.bg(p.toolbar_hover))
                .child(div().truncate().when(muted, |d| d.text_color(p.fg_muted)).child(name))
                .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
                .tooltip(theme::tooltip(tip))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::PluginDevices, cx)))
        });
        let chooser = div()
            .id("run-chooser")
            .debug_selector(|| "run-chooser".into())
            .h(metrics::toolbar_widget())
            .max_w(px(260.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .rounded(metrics::toolbar_button_radius())
            .cursor_pointer()
            .when(self.menu == Some(Menu::Chooser), |d| d.bg(p.toolbar_hover))
            .hover(|d| d.bg(p.toolbar_hover))
            .children(selected.as_ref().map(|c| {
                div().relative().flex_none().child(icons::icon(config_icon(&c.kind, c.is_test), px(16.), cx)).children(
                    running.then(|| {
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
            .child(
                div().truncate().child(
                    name.clone().unwrap_or_else(|| crate::app::locale::text("Select Configuration").to_string()),
                ),
            )
            .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
            .tooltip(theme::tooltip("Run/Debug Configurations"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Chooser, cx)));
        let starting = selected.as_ref().is_some_and(|c| run.is_starting(&c.id));
        let stopping = selected.as_ref().is_some_and(|c| run.is_stopping(&c.id));
        let paused = self.debugger.read(cx).is_stopped();
        let quoted = name.clone().unwrap_or_default();
        let with_keys = |label: String, action: &dyn Action| crate::shell::ctxmenu::tip(&label, action, cx);
        let named = |plain: &str, message: &str| match &name {
            Some(n) => crate::app::locale::message(message, "name", n),
            None => crate::app::locale::text(plain).to_string(),
        };
        let run_tip = with_keys(named("Run", "Run '{name}'"), &crate::shell::menus::RunSelected);
        let debug_tip = with_keys(named("Debug", "Debug '{name}'"), &crate::debugger::debug::StartDebug);
        let rerun_tip = with_keys(format!("Rerun '{quoted}'"), &crate::shell::menus::RunSelected);
        let resume_tip = with_keys("Resume Program".into(), &crate::debugger::debug::Resume);
        let stop_tip = with_keys(format!("Stop '{quoted}'"), &crate::shell::menus::StopSelected);
        let go = selected.is_some();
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
        let run_button = if starting {
            spinner("run-starting").debug_selector(|| "run-starting".into()).into_any_element()
        } else if running {
            enabled(!stopping, self.icon_button("run-rerun", "rerun", rerun_tip, Some(p.success), cx))
                .debug_selector(|| "run-rerun".into())
                .when(!stopping, |d| {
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
        };
        let resume_button = paused.then(|| {
            let debugger = self.debugger.clone();
            self.icon_button("run-resume", "resume", resume_tip, None, cx)
                .debug_selector(|| "run-resume".into())
                .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.resume(cx)))
        });
        let debug_button = div().debug_selector(|| "run-debug".into()).child(
            enabled(go && !running && !starting, self.icon_button("run-debug", "debug", debug_tip, None, cx)).when(
                go && !running && !starting,
                |d| {
                    // Not a listener: the debugger reads this bar, which must not be in an update then.
                    let debugger = self.debugger.clone();
                    d.on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.start(cx)))
                },
            ),
        );
        let stop_button = running.then(|| {
            let tip = if stopping { "Kill process".to_string() } else { stop_tip };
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
                .child(if stopping {
                    gpui_kit::component::spinner::Spinner::new()
                        .with_size(gpui_kit::component::Size::XSmall)
                        .color(p.on_accent)
                        .into_any_element()
                } else {
                    icons::icon_tinted("stop", metrics::ICON, Some(p.on_accent), cx)
                })
                .tooltip(theme::tooltip(tip))
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        });
        let more = self
            .icon_button("run-more", "more", "More Actions".into(), None, cx)
            .debug_selector(|| "run-more".into())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::More, cx)));
        let mut popup = self.menu.map(|menu| {
            let frame = crate::shell::titlebar::popup_frame("run-popup", false, px(260.), cx)
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)))
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, _, cx| this.close_menu(cx)));
            let row = |id: &'static str, text: &str, on: bool, cx: &App| {
                enabled(on, crate::shell::titlebar::popup_row(id, None, text.into(), None, cx))
            };
            let frame = match menu {
                Menu::Devices => match &flutter {
                    Some((_, list)) => self.device_popup(frame, list, cx),
                    None => frame,
                },
                Menu::PluginDevices => self.plugin_device_popup(frame, cx),
                Menu::Chooser => frame
                    .children(self.chooser_rows(selected.as_ref().map(|c| c.id.as_str()), cx))
                    .when(!has_any, |d| {
                        d.child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("No configurations"))
                    })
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
                    ),
                Menu::Profiles => {
                    let active = profile.clone().unwrap_or_default();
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
                        .child(row("cmake-reload", "Reload CMake Project", true, cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.menu = None;
                                this.run.update(cx, |r, cx| r.reload_cmake(false, cx));
                            },
                        )))
                        .child(row("cmake-reset", "Reset Cache and Reload Project", true, cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.menu = None;
                                this.run.update(cx, |r, cx| r.reload_cmake(true, cx));
                            },
                        )))
                }
                Menu::More => frame
                    .when_some(
                        selected.clone().filter(crate::exec::coverage::supports).filter(|_| go && !running),
                        |d, config| {
                            let text = format!("Run '{}' with Coverage", config.name);
                            d.child(
                                crate::shell::titlebar::popup_row("run-coverage", Some("run-coverage"), text, None, cx)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.menu = None;
                                        let config = config.clone();
                                        this.workspace
                                            .update(cx, |w, cx| crate::exec::coverage::run(w, config, cx))
                                            .ok();
                                    })),
                            )
                        },
                    )
                    .when_some(
                        selected.clone().filter(crate::exec::profiler::supports).filter(|_| go && !running),
                        |d, config| {
                            let text = format!("Profile '{}'", config.name);
                            d.child(
                                crate::shell::titlebar::popup_row("run-profile", Some("profile"), text, None, cx)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.menu = None;
                                        let config = config.clone();
                                        this.workspace
                                            .update(cx, |w, cx| {
                                                crate::exec::profiler::run(
                                                    w,
                                                    config,
                                                    ide_profiler::ProfileMode::Cpu,
                                                    cx,
                                                )
                                            })
                                            .ok();
                                    })),
                            )
                        },
                    )
                    .child(row("run-new", "New Configuration\u{2026}", true, cx).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.menu = None;
                            this.edit(true, window, cx)
                        },
                    )))
                    .child(row("run-edit", "Edit Configuration\u{2026}", has_any, cx).when(has_any, |d| {
                        d.on_click(cx.listener(|this, _, window, cx| {
                            this.menu = None;
                            this.edit(false, window, cx)
                        }))
                    }))
                    .child(row("run-templates", "Edit Configuration Templates\u{2026}", true, cx).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.menu = None;
                            this.edit_templates(window, cx)
                        }),
                    ))
                    .child(row("run-delete", "Delete Configuration\u{2026}", has_any, cx).when(has_any, |d| {
                        d.on_click(cx.listener(|this, _, window, cx| {
                            this.menu = None;
                            this.ask_delete(window, cx)
                        }))
                    })),
            };
            deferred(frame)
        });
        // Each menu opens under its own button.
        let (mut profile_popup, mut chooser_popup, mut device_popup, mut plugin_popup) = (None, None, None, None);
        match self.menu {
            Some(Menu::Profiles) => profile_popup = popup.take(),
            Some(Menu::Chooser) => chooser_popup = popup.take(),
            Some(Menu::Devices) => device_popup = popup.take(),
            Some(Menu::PluginDevices) => plugin_popup = popup.take(),
            _ => {}
        }
        div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .children(self.destination(cx))
            .children(profiles.map(|d| div().relative().child(d).children(profile_popup)))
            .children(device.map(|d| div().relative().child(d).children(device_popup)))
            .child(div().relative().child(chooser).children(chooser_popup))
            .children(plugin_device.map(|d| div().relative().child(d).children(plugin_popup)))
            .children(resume_button)
            .child(run_button)
            .child(debug_button)
            .children(stop_button)
            .child(more)
            .children(popup)
    }
}

/// The name of a run's reports pane: CLion's Valgrind tab for a run under Memcheck, else Sanitizers.
pub(super) fn reports_label(tab: Option<&RunTab>, cx: &App) -> &'static str {
    let memcheck = tab.is_some_and(|t| {
        t.sanitizers.1.read(cx).reports().iter().any(|r| r.sanitizer == sanitizers::Sanitizer::Valgrind)
    });
    if memcheck { "Memcheck" } else { "Sanitizers" }
}
