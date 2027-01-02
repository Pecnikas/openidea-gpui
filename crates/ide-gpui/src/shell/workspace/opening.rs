//! Opening project windows, here and on a remote host, and loading a project into one.

use super::*;

/// The project folder a start path stands for, and the file to open in it.
pub(super) fn resolve_start(start: PathBuf) -> (PathBuf, Option<PathBuf>) {
    if start.is_dir() {
        return (start, None);
    }
    let parent = start.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let repo = parent.ancestors().find(|dir| dir.join(".git").exists());
    (repo.map_or(parent.clone(), |dir| dir.to_path_buf()), Some(start))
}

impl Workspace {
    /// The workspace of `window`.
    pub fn of_window(window: &Window, cx: &App) -> Option<Entity<Workspace>> {
        let handle = window.window_handle();
        Workspace::live(cx).into_iter().find(|(h, _)| *h == handle).and_then(|(_, ws)| ws.upgrade())
    }

    /// The windows that are open, oldest first.
    pub fn open_windows(cx: &App) -> Vec<WeakEntity<Workspace>> {
        Workspace::live(cx).into_iter().map(|(_, ws)| ws).collect()
    }

    pub(super) fn live(cx: &App) -> Vec<(AnyWindowHandle, WeakEntity<Workspace>)> {
        cx.try_global::<Windows>()
            .map(|w| w.list.iter().filter(|(_, ws)| ws.upgrade().is_some()).cloned().collect())
            .unwrap_or_default()
    }

    /// The window that has (or is opening) this folder, other than `except`.
    fn find_window(
        root: &Path,
        except: Option<EntityId>,
        cx: &App,
    ) -> Option<(AnyWindowHandle, WeakEntity<Workspace>)> {
        let root = canonical(root);
        Workspace::live(cx).into_iter().find(|(_, ws)| {
            Some(ws.entity_id()) != except && ws.read_with(cx, |w, _| w.claim.as_ref() == Some(&root)).unwrap_or(false)
        })
    }

    /// Brings the window that has the remote project `location` open to the front.
    pub fn show_remote(location: &str, cx: &mut App) -> bool {
        let claim = Path::new(location);
        let found = Workspace::live(cx)
            .into_iter()
            .find(|(_, ws)| ws.read_with(cx, |w, _| w.claim.as_deref() == Some(claim)).unwrap_or(false));
        let Some((handle, ws)) = found else { return false };
        Workspace::show(handle, &ws, None, cx);
        true
    }

    /// Opens a window for a remote project the connect dialog has connected to.
    pub fn open_remote(opened: crate::infra::remote::Opened, cx: &mut App) -> Option<WeakEntity<Workspace>> {
        let windows = cx.default_global::<Windows>();
        let step = px(28. * (windows.opened % 8) as f32);
        windows.opened += 1;
        let root = PathBuf::from(&opened.connected.root);
        let bounds = match crate::app::session::window_of(&opened.backend.dirs.data, &root) {
            Some([x, y, w, h]) => Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
            None => Bounds::new(point(px(60.) + step, px(60.) + step), size(px(1200.), px(800.))),
        };
        gpui_kit::open_window(crate::shell::titlebar::window_options(bounds), cx, |window, cx| {
            cx.new(|cx| {
                let mut this = Workspace::with_backend(opened.backend.clone(), None, window, cx);
                let session = cx.new(|cx| crate::infra::remote::RemoteSession::new(opened, cx));
                this.attach_remote(session, window, cx);
                let workspace = cx.entity();
                window.defer(cx, move |window, cx| {
                    workspace.update(cx, |w, cx| w.load_project(root, None, window, cx));
                });
                this
            })
        })
        .ok()?;
        Workspace::last_opened(cx)
    }

    /// The connection of a remote window.
    pub fn remote(&self) -> Option<&Entity<crate::infra::remote::RemoteSession>> {
        self.remote.as_ref()
    }

    fn attach_remote(
        &mut self,
        session: Entity<crate::infra::remote::RemoteSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.claim = Some(PathBuf::from(&session.read(cx).location));
        self._subscriptions.push(cx.observe_in(&session, window, |this, session, _, cx| {
            if !session.read(cx).is_connected() {
                this.editors.update(cx, |a, cx| a.set_offline(cx));
            }
            this.status_bar.update(cx, |_, cx| cx.notify());
            cx.notify();
        }));
        self._subscriptions.push(cx.subscribe_in(&session, window, |this, _, event, window, cx| match event {
            crate::infra::remote::SessionEvent::Reconnected { restarted } => this.reconnected(*restarted, window, cx),
        }));
        if let Ok(ports) = self.panel(ToolId::Ports).downcast::<crate::infra::remote::PortsPanel>() {
            ports.update(cx, |p, cx| p.set_session(session.clone(), cx));
        }
        self.status_bar.update(cx, |b, cx| b.set_remote(session.clone(), cx));
        self.pinned.insert(ToolId::Ports);
        self.remote = Some(session);
    }

    /// The remote project's machine is back: everything the window shows of it is brought up to date.
    fn reconnected(&mut self, restarted: bool, window: &mut Window, cx: &mut Context<Self>) {
        // Nobody told this window what changed meanwhile, and a server started again has read its files anew.
        self.backend.refresh_project_values(crate::backend::SETTINGS_FILE);
        self.editors.update(cx, |a, cx| a.reconnected(restarted, window, cx));
        self.term.update(cx, |t, cx| t.reconnected(restarted, cx));
        self.run_bar.read(cx).run().clone().update(cx, |r, cx| r.reconnected(restarted, cx));
        self.tree.update(cx, |t, cx| t.reconnected(restarted, window, cx));
        self.git_bar.read(cx).git().clone().update(cx, |g, cx| g.refresh(cx));
        self.backend.call(cx, |host, w| async move { ops::lsp::lsp_resend_diagnostics(&host, &w) }).detach();
    }

    /// New projects are made on this machine: a remote window says so instead of making them on the other one.
    pub(crate) fn elsewhere(&mut self, cx: &mut Context<Self>) -> bool {
        if self.remote.is_some() {
            let text = crate::app::locale::text("Create new projects from a window with a folder of this computer.");
            self.notify(Level::Info, text.to_string(), cx);
        }
        self.remote.is_some()
    }

    /// The bar of a remote window without a connection: why, and Reconnect.
    pub(super) fn remote_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::infra::remote::State;
        let session = self.remote.clone()?;
        let (notice, state) = (session.read(cx).notice()?, session.read(cx).state().clone());
        let p = *theme::palette(cx);
        let secret = self.remote_secret.clone();
        let asks = matches!(state, State::Credential(_));
        Some(
            div()
                .debug_selector(|| "remote-lost".into())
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
                .child(div().flex_1().min_w_0().child(notice))
                .when(asks, |d| d.child(div().w(px(180.)).child(Input::new(&self.remote_secret).small())))
                .when(state != State::Connecting, |d| {
                    let label = if state == State::HostKey { "Trust Host Key and Reconnect" } else { "Reconnect" };
                    d.child(
                        Button::new("remote-reconnect")
                            .primary()
                            .small()
                            .label(crate::app::locale::text(label))
                            .debug_selector(|| "remote-reconnect".into())
                            .on_click(move |_, window, cx| {
                                let typed = asks.then(|| secret.read(cx).value().to_string());
                                secret.update(cx, |s, cx| s.set_value("", window, cx));
                                session.update(cx, |s, cx| match state {
                                    State::HostKey => s.trust_host_key(cx),
                                    _ => s.reconnect(typed, cx),
                                });
                            }),
                    )
                })
                .into_any_element(),
        )
    }

    /// What windows and recovered text are told apart by: the folder, or a remote project's location.
    fn claim_of(&self, root: &Path, cx: &App) -> PathBuf {
        match &self.remote {
            Some(session) => PathBuf::from(&session.read(cx).location),
            None => canonical(root),
        }
    }

    /// The OS window `workspace` is shown in.
    pub fn window_of(workspace: &WeakEntity<Workspace>, cx: &App) -> Option<AnyWindowHandle> {
        Workspace::live(cx).into_iter().find(|(_, ws)| ws.entity_id() == workspace.entity_id()).map(|(h, _)| h)
    }

    /// The window whose folder contains `path`.
    pub fn find_containing(path: &Path, cx: &App) -> Option<WeakEntity<Workspace>> {
        let path = canonical(path);
        Workspace::live(cx)
            .into_iter()
            .find(|(_, ws)| {
                ws.read_with(cx, |w, _| w.claim.as_ref().is_some_and(|c| path.starts_with(c))).unwrap_or(false)
            })
            .map(|(_, ws)| ws)
    }

    /// The window opened last.
    pub fn last_opened(cx: &App) -> Option<WeakEntity<Workspace>> {
        Workspace::live(cx).pop().map(|(_, ws)| ws)
    }

    /// Opens a window for `start` (a folder, or a file with its repository or folder), or brings the
    /// window that already has that folder to the front.
    pub fn open_target(start: PathBuf, cx: &mut App) -> Option<WeakEntity<Workspace>> {
        let (root, file) = resolve_start(start.clone());
        if let Some((handle, ws)) = Workspace::find_window(&root, None, cx) {
            Workspace::show(handle, &ws, file, cx);
            return Some(ws);
        }
        Workspace::open_new(Some(start), cx)
    }

    pub(super) fn show(handle: AnyWindowHandle, ws: &WeakEntity<Workspace>, file: Option<PathBuf>, cx: &mut App) {
        handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                if let Some(file) = file {
                    ws.update(cx, |w, cx| w.open_in_project(file, None, window, cx)).ok();
                }
            })
            .ok();
    }

    /// Runs `f` on a workspace with its window, without raising the window.
    pub fn update_in_window(
        target: &WeakEntity<Workspace>,
        cx: &mut App,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
    ) {
        let handle = Workspace::live(cx).into_iter().find(|(_, w)| w.entity_id() == target.entity_id());
        if let Some((handle, _)) = handle {
            handle.update(cx, |_, window, cx| target.update(cx, |w, cx| f(w, window, cx)).ok()).ok();
        }
    }

    /// Closes every tab the way the tab's close button does: a tab with unsaved work asks first.
    pub fn close_all_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editors.update(cx, |area, cx| {
            for view in area.tabs().to_vec() {
                area.close_everywhere(&view, window, cx);
            }
        });
    }

    /// A new window, cascaded so that it does not cover the others exactly.
    /// What's New after an update: in the first window, once its project (if any) has loaded.
    pub fn show_whats_new_in_first(cx: &mut App) {
        let Some(first) = cx.default_global::<Windows>().list.first().map(|(_, ws)| ws.clone()) else { return };
        Workspace::update_in_window(&first, cx, |w, window, cx| w.open_whats_new(window, cx));
    }

    pub fn open_new(start: Option<PathBuf>, cx: &mut App) -> Option<WeakEntity<Workspace>> {
        Workspace::open_window(start, false, cx)
    }

    /// A new window for a file, which loads the file's project even when another window has it open.
    pub fn open_sharing(file: PathBuf, cx: &mut App) -> Option<WeakEntity<Workspace>> {
        Workspace::open_window(Some(file), true, cx)
    }

    pub(super) fn open_window(start: Option<PathBuf>, share: bool, cx: &mut App) -> Option<WeakEntity<Workspace>> {
        let windows = cx.default_global::<Windows>();
        let step = px(28. * (windows.opened % 8) as f32);
        windows.opened += 1;
        let kept = start.as_ref().filter(|_| !share).and_then(|s| {
            let root = resolve_start(s.clone()).0;
            crate::app::session::window_of(&Backend::data_dir(cx), &root)
        });
        let bounds = match kept {
            Some([x, y, w, h]) => Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
            None => Bounds::new(point(px(60.) + step, px(60.) + step), size(px(1200.), px(800.))),
        };
        let options = crate::shell::titlebar::window_options(bounds);
        let beside = share
            && start.as_ref().is_some_and(|s| Workspace::find_window(&resolve_start(s.clone()).0, None, cx).is_some());
        gpui_kit::open_window(options, cx, |window, cx| {
            window.on_next_frame(|_, _| {
                crate::app::startup::painted();
            });
            cx.new(|cx| {
                let Some(shared) = start.clone().filter(|_| share) else { return Workspace::new(start, window, cx) };
                let mut this = Workspace::new(None, window, cx);
                let (root, file) = resolve_start(shared);
                this.sharing = beside.then(|| canonical(&root));
                let workspace = cx.entity();
                window.defer(cx, move |window, cx| {
                    workspace.update(cx, |w, cx| w.load_project(root, file, window, cx));
                });
                this
            })
        })
        .ok()?;
        Workspace::last_opened(cx)
    }

    /// Opens a file as a tab, after the project when it is still loading; without a project, in the
    /// folder the file belongs to. The caret goes to `pos`.
    pub fn open_in_project(&mut self, file: PathBuf, pos: Option<Pos>, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_some() && !self.loading {
            self.open_file(file, pos, window, cx);
        } else if self.loading || self.claim.is_some() {
            self.pending.push((file, pos));
        } else {
            if pos.is_some() {
                self.pending.push((file.clone(), pos));
            }
            let (root, file) = resolve_start(file);
            self.open_project(root, file, window, cx);
        }
    }

    pub(super) fn browse_new_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_folder(window, cx, |path, _, cx| {
            Workspace::open_target(path, cx);
        });
    }

    /// Opens a folder as the project (after dealing with unsaved work) and then an optional file.
    /// A folder another window has open is brought to the front instead.
    /// A remote window keeps its project: a folder of this machine gets a window of its own.
    pub fn open_project(&mut self, root: PathBuf, file: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote.is_some() {
            return window.defer(cx, move |_, cx| {
                Workspace::open_target(file.unwrap_or(root), cx);
            });
        }
        if let Some((handle, other)) = Workspace::find_window(&root, Some(cx.entity_id()), cx) {
            return window.defer(cx, move |_, cx| Workspace::show(handle, &other, file, cx));
        }
        let this = cx.entity();
        let consoles = self.consoles_with_sql(cx);
        if consoles == 0 {
            return self.guard_unsaved(
                move |window, cx| this.update(cx, |this, cx| this.load_project(root, file, window, cx)),
                window,
                cx,
            );
        }
        // A query console closes with its project and keeps no file: its SQL would go without a word.
        let prompt = Prompt {
            title: crate::app::locale::message(
                if consoles == 1 {
                    "Close {count} query console with SQL?"
                } else {
                    "Close {count} query consoles with SQL?"
                },
                "count",
                &consoles.to_string(),
            ),
            body: "The SQL typed in them is lost when another project opens.".into(),
            input: None,
            choices: vec![
                Choice::new("Open Project", move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        let then = cx.entity();
                        this.guard_unsaved(
                            move |window, cx| then.update(cx, |this, cx| this.load_project(root, file, window, cx)),
                            window,
                            cx,
                        )
                    })
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn load_project(&mut self, root: PathBuf, file: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.save_session(cx);
        self.session_root = None;
        self.contexts = contexts::Tracker::default();
        self.close_detached_terminal(cx);
        self.claim = Some(self.claim_of(&root, cx));
        self.loading = true;
        let task = self.backend.call(cx, {
            let root = root.clone();
            move |host, w| async move { ops::project::open_project(&host, &w, root).await }
        });
        let backend = self.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let opened = result.is_ok();
            let updated = this.update_in(cx, |this, window, cx| {
                this.loading = false;
                match result {
                    Ok(info) => {
                        let root = info.root.to_path_buf();
                        let root_for_trust = root.clone();
                        this.claim = Some(this.claim_of(&root, cx));
                        this.recovery.set_root(this.claim.clone());
                        this.editors.update(cx, |a, cx| a.close_all(window, cx));
                        // The recent projects are folders of this machine.
                        if this.remote.is_none()
                            && let Err(e) = this.backend.recent.touch(&root, None)
                        {
                            tracing::warn!("recent projects: {e}");
                        }
                        crate::shell::wintabs::update_dock(&this.backend.recent, cx);
                        crate::ui::filecolor::invalidate(&this.backend.window, cx);
                        this.read_own_background(cx);
                        let unity = info.unity.as_ref().map(|u| (root.clone(), info.trusted, u.package));
                        this.unity.update(cx, |u, cx| u.set_project(unity, cx));
                        this.project = Some(ProjectState {
                            root: root.clone(),
                            name: info.name,
                            trusted: info.trusted,
                            banner_dismissed: false,
                            restricted_by: None,
                            linked_worktree: is_linked_worktree(&root),
                        });
                        this.update_restricted_by();
                        this.hidden = Default::default();
                        this.update_title(window, cx);
                        this.pull_requests().update(cx, |p, cx| p.reset(cx));
                        this.plots().update(cx, |p, cx| p.project_changed(cx));
                        let unity = this.unity.read(cx).is_unity();
                        this.tree.update(cx, |t, cx| {
                            t.set_unity(unity);
                            t.set_root(Some(root.clone()), window, cx)
                        });
                        this.bookmarks.update(cx, |b, cx| b.set_root(Some(root.clone()), cx));
                        this.check_bookmarks(cx);
                        if let Some(logcat) = this.made_logcat() {
                            logcat.update(cx, |l, cx| l.set_root(Some(root.clone()), cx));
                        }
                        this.lsp_console().update(cx, |p, cx| p.reset(cx));
                        this.editors.update(cx, |a, cx| a.set_root(Some(root.clone()), cx));
                        this.reset_database(window, cx);
                        this.database_panel().update(cx, |d, cx| d.offer_idea_sources(cx));
                        let (servers, ssh) = (this.deployment_settings(), this.ssh_configurations());
                        this.remote_host_panel().update(cx, |p, cx| {
                            p.choose(None, cx);
                            p.set_settings(&servers, &ssh, cx);
                        });
                        this.gitlab.update(cx, |g, cx| g.reload(cx));
                        this.restore_session(&root, window, cx);
                        // As in IDEA, a Gradle project shows the Gradle stripe button.
                        if this.remote.is_none() && crate::backend::is_gradle(&root) {
                            this.pinned.insert(ToolId::Gradle);
                        }
                        if this.backend.is_file(&root.join("pom.xml")) {
                            this.pinned.insert(ToolId::Maven);
                        }
                        if this.backend.is_file(&root.join("build.sbt")) {
                            this.pinned.insert(ToolId::Sbt);
                        }
                        this.gradle.update(cx, |g, cx| g.project_opened(root.clone(), cx));
                        this.maven.update(cx, |m, cx| m.project_opened(root.clone(), cx));
                        this.sbt.update(cx, |s, cx| s.project_opened(root.clone(), cx));
                        this.ios_tools().update(cx, |t, cx| t.project_opened(root.clone(), cx));
                        this.hierarchy().update(cx, |h, cx| h.project_opened(&root, cx));
                        if let Ok(cargo) =
                            this.panel(ToolId::Cargo).downcast::<crate::lang::rust::packages::cargo::CargoPanel>()
                        {
                            cargo.update(cx, |c, cx| c.project_changed(cx));
                        }
                        this.publish_order = None;
                        this.publish_restore = None;
                        this.session_root = (!this.is_sharing()).then_some(root);
                        let asked = file.into_iter().map(|file| (file, None));
                        for (file, pos) in asked.chain(std::mem::take(&mut this.pending)) {
                            this.open_file(file, pos, window, cx);
                        }
                        this.offer_recovery(window, cx);
                        this.check_npm_install(None, cx);
                        this.warn_invalid_settings(cx);
                        if !info.trusted {
                            this.ask_trust(root_for_trust.clone(), window, cx);
                        }
                        crate::ai::mcp::set_ready(&this.backend, info.trusted, cx).detach();
                        this.mcp_reported = None;
                        this.schedule_mcp_report(window, cx);
                        this.mcp_problems = None;
                        this.schedule_mcp_problems(cx);
                        this.agent_panel().update(cx, |a, cx| a.attach(window, cx));
                        this.whats_new = None;
                        this.welcome_plugins = None;
                        if std::mem::take(&mut this.whats_new_pending) {
                            this.open_whats_new(window, cx);
                        }
                        this.tool_prompts.update(cx, |t, cx| t.check_toolchain(cx));
                        this.sync_project_plugins(cx);
                        cx.notify();
                    }
                    Err(e) => {
                        this.claim = this.project.as_ref().map(|p| this.claim_of(&p.root, cx));
                        let own = this.project.as_ref().filter(|_| !this.is_sharing());
                        this.session_root = own.map(|p| p.root.clone());
                        this.pending.clear();
                        let text = format!("Cannot open {}: {}", root.display(), e.message);
                        this.notify(Level::Error, text, cx);
                    }
                }
            });
            // The window is gone: nobody owns the project the host just opened for its label.
            if updated.is_err() && opened {
                backend.host.close_project_detached(&backend.window);
            }
        })
        .detach();
    }
}
