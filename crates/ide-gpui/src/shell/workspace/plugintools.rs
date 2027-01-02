//! The tool windows of plugins in the window's layout.
use super::*;
use crate::plugins::ui;
use crate::plugins::view::{self, PluginViewPanel};

impl Workspace {
    /// Every tool window, the plugins' after the app's own.
    pub fn tools(&self) -> Vec<ToolId> {
        ToolId::ALL.into_iter().chain(self.plugin_tools.iter().copied()).collect()
    }

    pub fn plugin_panel(&self, key: &str) -> Option<&Entity<PluginViewPanel>> {
        self.plugin_panels.get(key)
    }

    pub fn view_badge(&self, plugin: &str, view: &str) -> Option<String> {
        self.view_badges.get(&(plugin.to_owned(), view.to_owned())).cloned()
    }

    pub(crate) fn plugin_tool_badge(&self, tool: &view::PluginTool, cx: &App) -> Option<String> {
        let views = view::views_of(&tool.key, &self.backend, cx);
        let badge = |v: &view::DeclaredView| self.view_badge(&v.plugin, &v.id);
        let badges: Vec<String> = views.iter().filter_map(badge).collect();
        view::sum_badges(badges.iter().map(String::as_str))
    }

    /// Shows, moves and takes away the plugins' tool windows: a plugin, or what a view's `when` is about, changed.
    pub(crate) fn update_plugin_tools(&mut self, cx: &mut Context<Self>) {
        let tools = view::tools(&self.backend, cx);
        if tools == self.plugin_tools {
            return;
        }
        let gone: Vec<ToolId> = self.plugin_tools.iter().copied().filter(|t| !tools.contains(t)).collect();
        for (i, slot) in [&mut self.left, &mut self.left_low, &mut self.bottom, &mut self.right].into_iter().enumerate()
        {
            // It opens again when the plugin is back.
            if let Some(tool) = slot.take_if(|t| gone.contains(t)) {
                self.absent_tools[i] = Some(tool.name().to_owned());
            }
        }
        self.maximized.take_if(|t| gone.contains(t));
        self.pinned.retain(|t| !gone.contains(t));
        self.plugin_panels.retain(|key, _| tools.iter().any(|t| t.name() == key));
        let weak = cx.entity().downgrade();
        for tool in &tools {
            let key = tool.name().to_owned();
            if !self.hidden_tools.contains(&key) {
                self.pinned.insert(*tool);
            }
            let backend = &self.backend;
            self.plugin_panels
                .entry(key.clone())
                .or_insert_with(|| cx.new(|cx| PluginViewPanel::new(key, backend.clone(), weak.clone(), cx)));
        }
        self.plugin_tools = tools;
        for i in 0..self.absent_tools.len() {
            let name = self.absent_tools[i].as_deref();
            if let Some(tool) = self.plugin_tools.iter().copied().find(|t| Some(t.name()) == name) {
                self.absent_tools[i] = None;
                let slot = self.slot(tool);
                slot.get_or_insert(tool);
            }
        }
        if let Some(plugins) = self.backend.plugins() {
            let badges = plugins.view_badges_snapshot(&self.backend.window);
            self.view_badges = badges.into_iter().map(|b| ((b.plugin_id, b.view), b.badge)).collect();
        }
        ui::set_tools(&self.backend.window, self.plugin_tools.clone(), cx);
        cx.notify();
    }

    pub(crate) fn reveal_plugin_view(&mut self, plugin: &str, view: &str, window: &mut Window, cx: &mut Context<Self>) {
        let tool = self.plugin_tools.iter().copied().find(|t| {
            let views = view::views_of(t.name(), &self.backend, cx);
            views.iter().any(|v| v.plugin == plugin && v.id == view)
        });
        let Some(tool) = tool else { return };
        if let Some(panel) = self.plugin_panels.get(tool.name()) {
            panel.update(cx, |p, cx| p.choose(view, cx));
        }
        self.open_tool(tool, window, cx);
    }
}

impl Workspace {
    /// Help › What's New: the notes of the running version in an editor tab (in place of Welcome without a project).
    pub fn open_whats_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            self.whats_new_pending = true;
            return;
        }
        let version = crate::shell::whatsnew::VERSION.to_owned();
        let backend = self.backend.clone();
        if self.project.is_none() {
            self.whats_new = Some(cx.new(|_| crate::shell::whatsnew::WhatsNewPage::new(backend, version)));
            cx.notify();
            return;
        }
        self.editors.update(cx, |a, cx| {
            a.open_extra(
                &crate::shell::whatsnew::tab_key(&version),
                "What's New",
                "info",
                |cx| cx.new(|_| crate::shell::whatsnew::WhatsNewPage::new(backend, version)).into(),
                cx,
            );
        });
        window.focus(&self.focus, cx);
    }

    pub fn whats_new_page(&self) -> Option<&Entity<crate::shell::whatsnew::WhatsNewPage>> {
        self.whats_new.as_ref()
    }

    /// The Plugins page: an editor tab, or in place of the Welcome screen while no project is open.
    pub fn open_plugins(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<crate::plugins::PluginsPage> {
        let backend = self.backend.clone();
        let page = if self.project.is_none() {
            let page = self
                .welcome_plugins
                .get_or_insert_with(|| cx.new(|cx| crate::plugins::PluginsPage::new(backend, cx)))
                .clone();
            cx.notify();
            page
        } else {
            let view = self.editors.update(cx, |a, cx| {
                a.open_extra(
                    crate::plugins::TAB_KEY,
                    "Plugins",
                    "plugin",
                    |cx| cx.new(|cx| crate::plugins::PluginsPage::new(backend, cx)).into(),
                    cx,
                )
            });
            window.focus(&self.focus, cx);
            view.downcast::<crate::plugins::PluginsPage>().expect("the Plugins tab holds the Plugins page")
        };
        if self.plugins_subscription.as_ref().is_none_or(|(id, _)| *id != page.entity_id()) {
            let subscription = cx.subscribe_in(&page, window, |this, _, event, window, cx| match event {
                crate::plugins::PluginsEvent::Install(path) => this.install_plugin(path.clone(), window, cx),
                crate::plugins::PluginsEvent::InstallSet(set) => this.ask_install_set(set.clone(), window, cx),
                crate::plugins::PluginsEvent::Changed => this.refresh_plugins(cx),
                crate::plugins::PluginsEvent::Pick { theme } => this.pick_plugin_source(*theme, window, cx),
                crate::plugins::PluginsEvent::Review(plugin) => this.review_plugin(plugin, window, cx),
                crate::plugins::PluginsEvent::Report(plugin, target) => {
                    if let Some(failure) = &plugin.last_failure {
                        this.report_plugin(plugin, failure, target, window, cx)
                    }
                }
            });
            self.plugins_subscription = Some((page.entity_id(), subscription));
        }
        page
    }

    /// The open Plugins page, if any.
    pub fn plugins_page(&self, cx: &App) -> Option<Entity<crate::plugins::PluginsPage>> {
        self.welcome_plugins.clone().or_else(|| {
            self.editors
                .read(cx)
                .extra(crate::plugins::TAB_KEY)
                .and_then(|v| v.downcast::<crate::plugins::PluginsPage>().ok())
        })
    }

    /// Reads the plugins' commands and theme again, and the Plugins page's list.
    /// Turns `plugin` on or off as the Plugins page does; asks first when plugins that are on need it.
    pub(super) fn toggle_plugin(
        &mut self,
        plugin: &ide_host::plugins::PluginInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let needing: Vec<_> = plugin.dependents.iter().filter(|d| d.enabled).map(|d| d.name.as_str()).collect();
        if !plugin.enabled || needing.is_empty() {
            return self.set_plugin_enabled(plugin, !plugin.enabled, window, cx);
        }
        let (me, target) = (cx.weak_entity(), plugin.clone());
        let disable = Choice::new("Disable", move |_, window, cx| {
            me.update(cx, |this, cx| this.set_plugin_enabled(&target, false, window, cx)).ok();
        });
        let prompt = Prompt {
            title: crate::app::locale::text("Disable plugin").to_string(),
            body: crate::app::locale::messages(
                "These plugins need {plugin} and stop while it is disabled: {plugins}. Disable it anyway?",
                &[("plugin", &plugin.name), ("plugins", &needing.join(", "))],
            ),
            input: None,
            choices: vec![disable.primary(), Choice::cancel()],
        };
        self.everywhere.update(cx, |e, cx| e.close(window, cx));
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn set_plugin_enabled(
        &mut self,
        plugin: &ide_host::plugins::PluginInfo,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(host) = self.backend.plugins() else { return };
        let key = self.backend.plugin_project().map(|root| ide_host::plugins::local_project_key(&root));
        let (id, own) = (plugin.id.clone(), plugin.project_override.is_some());
        let task = cx.background_spawn(async move {
            match key.as_deref() {
                Some(key) if own => host.set_enabled_for_project(&id, key, Some(enabled), false),
                key => host.set_enabled_in_scope(&id, enabled, key),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = task.await;
            this.update_in(cx, |this, window, cx| {
                if let Err(e) = done {
                    this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
                }
                this.refresh_plugins(cx);
                this.everywhere.update(cx, |e, cx| e.plugins_changed(window, cx));
            })
            .ok();
        })
        .detach();
    }

    pub fn refresh_plugins(&mut self, cx: &mut Context<Self>) {
        if let Some(plugins) = self.backend.plugins() {
            crate::plugins::refresh(&self.backend, &plugins, cx);
        }
        self.install_downloaded_updates(cx);
        self.refresh_plugin_events(cx);
        let trusted = self.project.as_ref().is_some_and(|p| p.trusted);
        self.plugin_navigation.update(cx, |n, cx| n.sync(trusted, cx));
        self.status_bar.update(cx, |bar, cx| bar.refresh_plugin_items(cx));
        let run = self.run_bar.read(cx).run().clone();
        run.update(cx, |r, cx| r.load_device_providers(cx));
        self.tree.update(cx, |t, cx| t.plugin_panes_changed(cx));
        if let Some(page) = self.plugins_page(cx) {
            page.update(cx, |p, cx| p.refresh(cx));
        }
        cx.notify();
    }

    /// Install from Disk… (a plugin folder or package) or Import IntelliJ Theme… (a `.jar`, `.zip` or `.theme.json`).
    pub fn pick_plugin_source(&mut self, theme: bool, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some(if theme { "Import" } else { "Install" }.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update_in(cx, |this, window, cx| {
                    if theme { this.import_intellij_theme(path, cx) } else { this.install_plugin(path, window, cx) }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Installs the plugin package at `path`, asking first when it needs consent (a first install, new permissions,
    /// an unsigned package or another signer).
    pub fn install_plugin(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let preview = cx.background_spawn({
            let plugins = plugins.clone();
            async move {
                let dir = plugin_folder(&plugins, &path)?;
                plugins.preview_install(&dir).map(|preview| (dir, preview))
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let preview = preview.await;
            this.update_in(cx, |this, window, cx| match preview {
                Err(e) => this.notify(Level::Error, format!("Could not install the plugin: {}", e.message), cx),
                Ok((path, preview)) if !preview.needs_consent => {
                    this.finish_install(path, granted_consent(&preview), cx)
                }
                Ok((path, preview)) => this.ask_install(path, preview, window, cx),
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn confirm_install(
        &mut self,
        path: PathBuf,
        preview: ide_host::plugins::InstallPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = cx.weak_entity();
        let consent = crate::plugins::consent_for(&preview);
        let prompt = Prompt {
            title: crate::app::locale::messages(
                "Install {name} {version}?",
                &[("name", &preview.name), ("version", &preview.version)],
            ),
            body: crate::plugins::consent_text(&preview),
            input: None,
            choices: vec![
                Choice::new("Install", move |_, _, cx| {
                    me.update(cx, |this, cx| this.finish_install(path, consent, cx)).ok();
                })
                .grant(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Asks about packages that install together; the plugins the chosen one can use are a choice of their own.
    pub(crate) fn confirm_install_set(
        &mut self,
        set: crate::plugins::PackageSet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, chosen)) = set.packages.iter().find(|(_, p)| p.id == set.root) else { return };
        let title = crate::app::locale::messages(
            "Install {name} {version}?",
            &[("name", &chosen.name), ("version", &chosen.version)],
        );
        let body = crate::plugins::set_text(&set);
        let (me, more) = (cx.weak_entity(), cx.weak_entity());
        let (root, optional) = (set.root.clone(), set.optional.iter().map(|o| o.id.clone()).collect::<Vec<_>>());
        let mut choices = vec![
            Choice::new("Install", move |_, _, cx| {
                me.update(cx, |this, cx| this.finish_install_set(set, cx)).ok();
            })
            .grant(),
        ];
        if !optional.is_empty() {
            let install = move |_: Option<String>, _: &mut Window, cx: &mut App| {
                more.update(cx, |this, cx| {
                    if let Some(page) = this.plugins_page(cx) {
                        page.update(cx, |p, cx| p.install_market_with(&root, optional, cx));
                    }
                })
                .ok();
            };
            choices.push(Choice::new("Install with Optional Plugins", install).grant());
        }
        choices.push(Choice::cancel());
        let prompt = Prompt { title, body, input: None, choices };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn finish_install_set(&mut self, set: crate::plugins::PackageSet, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let root = set.root;
        let packages: Vec<_> = set
            .packages
            .into_iter()
            .map(|(path, preview)| ide_host::plugins::ConsentedPackage {
                path: path.into(),
                consent: crate::plugins::consent_in_set(&preview),
            })
            .collect();
        let task = cx.background_spawn(async move { plugins.install_set(&packages) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(infos) => {
                        let (chosen, along): (Vec<_>, Vec<_>) = infos.iter().partition(|i| i.id == root);
                        let named = |list: &[&ide_host::plugins::PluginInfo]| {
                            list.iter().map(|i| format!("{} {}", i.name, i.version)).collect::<Vec<_>>().join(", ")
                        };
                        let mut text = format!("Installed {}", named(&chosen));
                        if !along.is_empty() {
                            let along = named(&along);
                            text += "\n";
                            text += &crate::app::locale::message("Installed with it: {along}", "along", &along);
                        }
                        this.notify(Level::Info, text, cx)
                    }
                    Err(e) => this.notify(Level::Error, format!("Could not install the plugin: {}", e.message), cx),
                }
                this.refresh_plugins(cx);
            })
            .ok();
        })
        .detach();
    }

    fn finish_install(&mut self, path: PathBuf, consent: ide_host::plugins::Consent, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let task = cx.background_spawn(async move { plugins.install_from_dir(&path, &consent) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(info) => this.notify(Level::Info, format!("Installed {} {}", info.name, info.version), cx),
                    Err(e) => this.notify(Level::Error, format!("Could not install the plugin: {}", e.message), cx),
                }
                this.refresh_plugins(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Imports an IntelliJ theme plugin or `.theme.json` and switches to its first theme. With plugins it becomes a theme
    /// plugin, without them it is kept as a file.
    pub fn import_intellij_theme(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let (plugins, data) = (self.backend.plugins(), Backend::data_dir(cx));
        let task = cx.background_spawn(async move {
            match plugins {
                Some(plugins) => crate::plugins::import_intellij_theme(&plugins, &path),
                None => crate::plugins::keep_intellij_theme(&data, &path),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(imported) => {
                        this.notify(Level::Info, format!("Imported {}", imported.name), cx);
                        theme::imported::forget(&imported.plugin, &imported.theme, cx);
                        crate::plugins::use_theme(&this.backend, &imported.plugin, &imported.theme, cx);
                    }
                    Err(e) => this.notify(Level::Error, format!("Could not import the theme: {}", e.message), cx),
                }
                this.refresh_plugins(cx);
            })
            .ok();
        })
        .detach();
    }
}

/// The folder of the plugin the user picked: a folder, its `plugin.toml`, or a package file to unpack.
fn plugin_folder(plugins: &ide_host::plugins::PluginHost, picked: &std::path::Path) -> ide_core::IdeResult<PathBuf> {
    match picked {
        p if p.file_name().is_some_and(|n| n == "plugin.toml") => Ok(p.parent().unwrap_or(p).to_path_buf()),
        p if p.is_file() => plugins.unpack_package(p),
        p => Ok(p.to_path_buf()),
    }
}
