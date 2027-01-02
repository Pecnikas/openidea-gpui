//! Closing windows and quitting: unsaved files, running processes, and the session and recovery data kept for next time.

use super::*;

impl Workspace {
    /// Writes the editor session shortly after the last change.
    pub(super) fn schedule_session_save(&mut self, cx: &mut Context<Self>) {
        if self.session_root.is_none() {
            return;
        }
        self.session_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            this.update(cx, |this, cx| this.save_session(cx)).ok();
        }));
    }

    /// Writes the editor session of the project now. Not while a restore is still opening files.
    pub fn save_session(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.session_root.clone() else { return };
        if self.editors.read(cx).restoring() {
            return;
        }
        let open = [self.left.is_some() || self.left_low.is_some(), self.bottom.is_some(), self.right.is_some()];
        for (i, open) in open.into_iter().enumerate() {
            let (split, ix) = self.split_of(i);
            let size = split.read(cx).sizes().get(ix).map(|s| f32::from(*s)).filter(|s| open && *s > 0.);
            if self.sizes_pending[i].is_none() && size.is_some() {
                self.sizes[i] = size;
            }
        }
        let sizes = self.sizes;
        let mut session = self.editors.read(cx).snapshot(cx).unwrap_or_else(crate::app::session::Session::empty);
        session.tools = Some(crate::app::session::Tools {
            left: self.left.map(|t| t.name().to_owned()).or_else(|| self.absent_tools[0].clone()),
            left_low: self.left_low.map(|t| t.name().to_owned()).or_else(|| self.absent_tools[1].clone()),
            bottom: self.bottom.map(|t| t.name().to_owned()).or_else(|| self.absent_tools[2].clone()),
            right: self.right.map(|t| t.name().to_owned()).or_else(|| self.absent_tools[3].clone()),
            left_size: sizes[0],
            bottom_size: sizes[1],
            right_size: sizes[2],
            window: self.window_place,
            pinned: Some(
                ToolId::ALL.into_iter().filter(|t| self.pinned.contains(t)).map(|t| t.label().to_owned()).collect(),
            ),
            hidden: {
                let mut hidden: Vec<String> = self.hidden_tools.iter().cloned().collect();
                hidden.sort();
                hidden
            },
        });
        crate::app::session::store(&self.backend.dirs.data, &root, Some(&session));
    }

    pub(super) fn restore_session(&mut self, root: &Path, window: &mut Window, cx: &mut Context<Self>) {
        // A Cargo project shows the Cargo tool window's button, unless a saved layout lists the buttons shown.
        if self.backend.is_file(&root.join("Cargo.toml")) {
            self.pinned.insert(ToolId::Cargo);
        }
        if crate::lang::native::iostools::is_ios_project(root, |file| self.backend.is_file(file)) {
            self.pinned.insert(ToolId::IosTools);
        }
        let Some(session) = crate::app::session::load(&self.backend.dirs.data, root) else { return };
        if let Some(tools) = &session.tools {
            let all = self.tools();
            let find = |name: &Option<String>| all.iter().copied().find(|t| Some(t.name()) == name.as_deref());
            let left = find(&tools.left).filter(|t| t.is_left());
            self.left = left.filter(|t| !t.is_left_low());
            self.left_low = find(&tools.left_low).or(left).filter(|t| t.is_left_low());
            self.bottom = find(&tools.bottom).filter(|t| !t.is_left() && !t.is_right());
            self.right = find(&tools.right).filter(|t| t.is_right());
            self.sizes = [tools.left_size, tools.bottom_size, tools.right_size];
            self.sizes_pending = self.sizes;
            let absent = |name: &Option<String>| {
                name.clone().filter(|n| n.starts_with("plugin.") && !all.iter().any(|t| t.name() == n))
            };
            self.absent_tools =
                [absent(&tools.left), absent(&tools.left_low), absent(&tools.bottom), absent(&tools.right)];
            self.hidden_tools = tools.hidden.iter().cloned().collect();
            if let Some(names) = &tools.pinned {
                self.pinned = ToolId::ALL.into_iter().filter(|t| names.iter().any(|n| n == t.label())).collect();
            }
            let shown = self.plugin_tools.iter().filter(|t| !self.hidden_tools.contains(t.name()));
            self.pinned.extend(shown.copied());
            self.pinned.retain(|t| !self.hidden_tools.contains(t.name()));
        }
        if !self.is_sharing() {
            self.editors.update(cx, |a, cx| a.restore(&session, window, cx));
        }
    }

    /// Runs `then` once no tab holds unsaved work, asking what to do with it first.
    pub fn guard_unsaved(
        &mut self,
        then: impl FnOnce(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_unsent_comments(cx) {
            let this = cx.weak_entity();
            let go_on = move |window: &mut Window, cx: &mut App| {
                this.update(cx, |this, cx| this.guard_files(then, window, cx)).ok();
            };
            return self.overlay.update(cx, |o, cx| o.ask(discard_comments(go_on), window, cx));
        }
        self.guard_files(then, window, cx);
    }

    fn guard_files(
        &mut self,
        then: impl FnOnce(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dirty = self.editors.read(cx).unsaved(cx);
        if dirty == 0 {
            return window.defer(cx, then);
        }
        self.editors.update(cx, |a, cx| a.drop_idle_saves(cx));
        let (save_editors, discard_editors, then) =
            (self.editors.clone(), self.editors.clone(), std::rc::Rc::new(std::cell::RefCell::new(Some(then))));
        let (skip, run) = (then.clone(), then);
        let prompt = Prompt {
            title: crate::app::locale::message(
                if dirty == 1 { "{count} file with unsaved changes" } else { "{count} files with unsaved changes" },
                "count",
                &dirty.to_string(),
            ),
            body: "Save them before continuing?".into(),
            input: None,
            choices: vec![
                Choice::new("Save All", move |_, window, cx| {
                    if let Some(then) = run.borrow_mut().take() {
                        save_editors.update(cx, |a, cx| a.save_everything_then(then, window, cx));
                    }
                })
                .primary(),
                Choice::new("Don't Save", move |_, window, cx| {
                    discard_editors.update(cx, |a, cx| a.discard_recovery(cx));
                    if let Some(then) = skip.borrow_mut().take() {
                        then(window, cx);
                    }
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn request_quit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.spawn(async move |_, cx| {
            cx.update(Workspace::quit);
        })
        .detach();
    }

    /// Asks window by window about unsaved files, then quits. Cancel (or Escape) anywhere ends the
    /// chain and nothing is lost; a second quit while a prompt is up does nothing.
    pub fn quit(cx: &mut App) {
        let windows = Workspace::live(cx);
        let asking =
            windows.iter().any(|(_, ws)| ws.read_with(cx, |w, cx| w.overlay.read(cx).is_open()).unwrap_or(false));
        let state = cx.default_global::<Windows>();
        if state.closing || (state.quitting && asking) {
            return;
        }
        state.quitting = true;
        for (_, ws) in &windows {
            ws.update(cx, |w, cx| w.editors.update(cx, |a, cx| a.drop_idle_saves(cx))).ok();
        }
        Workspace::ask_next(windows.into_iter().collect(), cx);
    }

    fn ask_next(mut queue: VecDeque<(AnyWindowHandle, WeakEntity<Workspace>)>, cx: &mut App) {
        while let Some((handle, ws)) = queue.pop_front() {
            if ws
                .read_with(cx, |w, cx| w.editors.read(cx).unsaved(cx) == 0 && !w.has_unsent_comments(cx))
                .unwrap_or(true)
            {
                continue;
            }
            handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    ws.update(cx, |w, cx| w.guard_unsaved(move |_, cx| Workspace::ask_next(queue, cx), window, cx))
                })
                .ok();
            return;
        }
        Workspace::finish_quit(cx);
    }

    fn finish_quit(cx: &mut App) {
        match cx.default_global::<Windows>().quit.clone() {
            Some(quit) => quit(cx),
            None => Workspace::shutdown_and_quit(cx),
        }
    }

    /// Writes the unsaved text still waiting, stops the host (children, language servers) for at most
    /// `SHUTDOWN_LIMIT`, then quits. A second call does nothing.
    pub fn shutdown_and_quit(cx: &mut App) {
        let core = Backend::core(cx);
        if !core.begin_quit() {
            return;
        }
        cx.default_global::<Windows>().closing = true;
        Workspace::flush_recovery(cx);
        cx.spawn(async move |cx| {
            core.shutdown(crate::backend::SHUTDOWN_LIMIT).await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// Hands every window's pending recovery text to the writer and waits briefly for it.
    pub fn flush_recovery(cx: &mut App) {
        for (_, ws) in Workspace::live(cx) {
            ws.update(cx, |w, cx| {
                w.save_session(cx);
                w.editors.update(cx, |a, cx| a.flush_recovery(cx))
            })
            .ok();
        }
        Backend::store(cx).sync(RECOVERY_LIMIT);
    }

    /// Replaces what the end of a quit does; the headless test platform ignores `App::quit`.
    pub fn on_quit(cx: &mut App, quit: impl Fn(&mut App) + 'static) {
        cx.default_global::<Windows>().quit = Some(Rc::new(quit));
    }

    /// Closes this window after the unsaved work was dealt with.
    pub fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        self.guard_unsaved(
            move |window, cx| {
                this.update(cx, |this, cx| this.leave(window, cx)).ok();
            },
            window,
            cx,
        );
    }

    /// What closing does with a running remote server: `None` when there is none, or it is kept without asking.
    fn server_on_close(&self, cx: &App) -> Option<String> {
        self.remote.as_ref().filter(|s| s.read(cx).is_connected())?;
        let choice = self.backend.host.global_settings.effective().general.close_remote_window;
        (choice != "keep").then_some(choice)
    }

    /// Closes the window for good, once it is settled what happens to the server of a remote project.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.server_on_close(cx) else { return window.remove_window() };
        if choice == "stop" {
            return self.stop_server_and_close(window, cx);
        }
        let host = self.remote.as_ref().map(|s| s.read(cx).label()).unwrap_or_default();
        let remember = std::rc::Rc::new(std::cell::Cell::new(false));
        let save = |choice: &'static str, remember: &std::rc::Rc<std::cell::Cell<bool>>, backend: &Backend| {
            if remember.get() {
                let (key, value) = ("general.closeRemoteWindow".into(), format!("\"{choice}\""));
                let scope = ide_workspace::SettingsScope::Global;
                if let Err(e) = ops::project::settings_set(&backend.host, &backend.window, scope, key, value) {
                    tracing::warn!("cannot remember what closing a remote window does: {}", e.message);
                }
            }
        };
        let (keep, stop, this) = (remember.clone(), remember.clone(), cx.weak_entity());
        let (keeping, stopping) = (self.backend.clone(), self.backend.clone());
        let prompt = Prompt {
            title: "Close Remote Development Window".into(),
            body: crate::app::locale::message(
                "Keep the IDE backend on {host} running so you can reconnect later, or stop it and end its terminals, runs and agent tasks.",
                "host",
                &host,
            ),
            input: None,
            choices: vec![
                Choice::new("Keep Backend Running", move |_, window, _| {
                    save("keep", &keep, &keeping);
                    window.remove_window();
                })
                .primary(),
                Choice::new("Stop Backend", move |_, window, cx| {
                    save("stop", &stop, &stopping);
                    this.update(cx, |this, cx| this.stop_server_and_close(window, cx)).ok();
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask_with_check(prompt, "Don't ask again", remember, window, cx));
    }

    fn stop_server_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = self.backend.host.remote_link().cloned() else { return window.remove_window() };
        let task = self.backend.call(cx, move |_, _| async move { link.stop_server().await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => window.remove_window(),
                Err(e) => {
                    let text =
                        format!("{}: {}", crate::app::locale::text("Could not stop the remote backend"), e.message);
                    this.overlay.update(cx, |o, cx| o.notify(Level::Error, text, cx));
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.save_session(cx);
        if self.editors.read(cx).unsaved(cx) == 0 && self.server_on_close(cx).is_none() && !self.has_unsent_comments(cx)
        {
            return true;
        }
        self.close_window(window, cx);
        false
    }

    /// Unsaved text a crashed or killed session left behind for this project: one question for all files.
    pub(super) fn offer_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.claim.clone() else { return };
        let store = self.backend.store.clone();
        let task = self.backend.call(cx, move |_, _| async move { Ok(store.scan(&root)) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(found) = task.await else { return };
            if !found.is_empty() {
                this.update_in(cx, |this, window, cx| this.ask_recovery(found, window, cx)).ok();
            }
        })
        .detach();
    }

    fn ask_recovery(&mut self, found: Vec<Found>, window: &mut Window, cx: &mut Context<Self>) {
        let (editors, store, files) = (
            self.editors.clone(),
            self.backend.store.clone(),
            found.iter().map(|f| f.file.clone()).collect::<Vec<_>>(),
        );
        let n = found.len();
        let prompt = Prompt {
            title: crate::app::locale::message(
                if n == 1 {
                    "Unsaved changes of {count} file was recovered"
                } else {
                    "Unsaved changes of {count} files were recovered"
                },
                "count",
                &n.to_string(),
            ),
            body: "Restore them as unsaved edits, or discard them. Closing this keeps them for the next start.".into(),
            input: None,
            choices: vec![
                Choice::new("Restore", move |_, window, cx| {
                    editors.update(cx, |a, cx| found.into_iter().for_each(|f| a.open_recovered(f, window, cx)));
                })
                .primary(),
                Choice::new("Discard", move |_, _, _| files.iter().for_each(|f| store.remove_file(f))).danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }
}
