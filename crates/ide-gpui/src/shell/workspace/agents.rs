//! What agents do in the window: their tasks and terminals, the files they change, and the requests of the MCP server.

use super::*;

/// How long changes of the editors and of the problems are collected before the MCP server hears of them.
const MCP_REPORT_AFTER: Duration = Duration::from_millis(300);

/// Asks before `then` loses review comments that no message has.
pub(super) fn discard_comments(then: impl FnOnce(&mut Window, &mut App) + 'static) -> Prompt {
    let then = std::cell::RefCell::new(Some(then));
    Prompt {
        title: crate::app::locale::text("Discard the review comments?").into(),
        body: "They were not added to a message.".into(),
        input: None,
        choices: vec![
            Choice::new("Discard", move |_, window, cx| {
                if let Some(then) = then.borrow_mut().take() {
                    window.defer(cx, then);
                }
            })
            .danger(),
            Choice::cancel(),
        ],
    }
}

impl Workspace {
    /// A request of the MCP server for this window: a confirmation waits in line for its dialog; the rest is carried
    /// out as the user's own action would be, and answered once it started or failed.
    pub(super) fn mcp_request(
        &mut self,
        id: u32,
        request: ide_core::event::McpUiRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use ide_core::event::McpUiRequest as R;
        match &request {
            R::Confirm { .. } => {
                self.mcp_queue.push((id, request));
                if self.mcp_confirm.is_none() {
                    self.mcp_next(window, cx);
                }
            }
            R::OpenFile { path, line, column, end_line, end_column, focus, preview } => {
                let at = |line: u32, col: Option<u32>| ide_core::Pos {
                    line: line.saturating_sub(1),
                    col: col.unwrap_or(1).saturating_sub(1),
                };
                let start = line.map(|l| at(l, *column));
                let end = end_line.map(|l| at(l, *end_column));
                self.mcp_open_file(id, path.0.clone(), start, end, *focus, *preview, window, cx);
            }
            R::RunConfiguration { config } => match serde_json::from_value::<ide_run::RunConfig>(config.clone()) {
                Ok(mut config) => {
                    // The server ran the before launch tasks already.
                    config.extras.before_launch.clear();
                    let backend = self.backend.clone();
                    let run = self.run_bar.read(cx).run().clone();
                    self.open_tool(ToolId::Run, window, cx);
                    // Deferred: starting reads the workspace, which this update holds.
                    cx.defer(move |cx| {
                        run.update(cx, |r, cx| {
                            r.start_reporting(
                                config,
                                Box::new(move |_, result, cx| answer(&backend, id, result, cx)),
                                cx,
                            )
                        })
                    });
                }
                Err(e) => answer(&self.backend, id, Err(format!("Not a run configuration: {e}")), cx),
            },
            R::DebugConfiguration { config } => match serde_json::from_value::<ide_run::RunConfig>(config.clone()) {
                Ok(config) => {
                    let backend = self.backend.clone();
                    let report =
                        Box::new(move |result: Result<Option<ide_core::DebugSessionId>, String>, cx: &mut App| {
                            let (allow, error, value) = match result {
                                Ok(session) => (true, None, session.map(|s| s.0.to_string())),
                                Err(e) => (false, Some(e), None),
                            };
                            crate::ai::mcp::respond_with(&backend, id, allow, error, value, cx).detach();
                        });
                    let debugger = self.debugger.clone();
                    cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_reporting(config, report, cx)));
                }
                Err(e) => answer(&self.backend, id, Err(format!("Not a run configuration: {e}")), cx),
            },
            R::RunPoints { path, text, line } => {
                let (path, text, line) = (path.0.clone(), text.clone(), line.map(|l| l.saturating_sub(1)));
                let root = self.project.as_ref().map(|p| p.root.clone());
                let rel = root
                    .as_ref()
                    .and_then(|r| path.strip_prefix(r).ok())
                    .unwrap_or(&path)
                    .to_string_lossy()
                    .into_owned();
                let backend = self.backend.clone();
                let found = cx.background_spawn(async move {
                    crate::exec::targets::run_points(&path, &rel, &text, line)
                        .into_iter()
                        .map(|p| serde_json::json!({ "line": p.row + 1, "elementText": p.name, "config": p.config }))
                        .collect::<Vec<_>>()
                });
                cx.spawn(async move |_, cx| {
                    let points = serde_json::Value::from(found.await).to_string();
                    cx.update(|cx| crate::ai::mcp::respond_with(&backend, id, true, None, Some(points), cx).detach());
                })
                .detach();
            }
            R::FileProblems { path } => {
                let found = self.editors.update(cx, |e, cx| e.inspect_file(path.0.clone(), window, cx));
                let backend = self.backend.clone();
                cx.spawn(async move |_, cx| {
                    let (error, value) = match found.await.map(|found| serde_json::to_string(&found)) {
                        Some(Ok(found)) => (None, Some(found)),
                        Some(Err(e)) => (Some(e.to_string()), None),
                        None => (Some("The file could not be opened".to_owned()), None),
                    };
                    let allow = error.is_none();
                    cx.update(|cx| crate::ai::mcp::respond_with(&backend, id, allow, error, value, cx).detach());
                })
                .detach();
            }
            R::SetBreakpoint { path, breakpoint } => {
                let bp = crate::debugger::breakpoints::Bp {
                    line: breakpoint.line.saturating_sub(1),
                    enabled: breakpoint.enabled,
                    condition: breakpoint.condition.clone(),
                    hit_condition: breakpoint.hit_condition.clone(),
                    log_message: breakpoint.log_message.clone(),
                    description: None,
                    state: None,
                };
                let (path, backend) = (std::path::PathBuf::from(path), self.backend.clone());
                self.breakpoints.update(cx, |b, cx| {
                    b.put(&path, bp, cx);
                    b.when_flushed(move |result, cx| answer(&backend, id, result, cx), cx);
                });
            }
            R::RemoveBreakpoints { path, line } => {
                let (path, line, backend) = (path.clone().map(std::path::PathBuf::from), *line, self.backend.clone());
                self.breakpoints.update(cx, |b, cx| {
                    match (&path, line) {
                        (Some(path), Some(line)) => b.remove(path, line.saturating_sub(1), cx),
                        (path, _) => b.clear(path.as_deref(), cx),
                    }
                    b.when_flushed(move |result, cx| answer(&backend, id, result, cx), cx);
                });
            }
            R::FlushBreakpoints => {
                let backend = self.backend.clone();
                self.breakpoints
                    .update(cx, |b, cx| b.when_flushed(move |result, cx| answer(&backend, id, result, cx), cx));
            }
            R::AgentRun { name, command, cwd, env, target } => {
                let (name, command, cwd, env, target) =
                    (name.clone(), command.clone(), cwd.clone(), env.clone(), target.clone());
                let backend = self.backend.clone();
                let run = self.run_bar.read(cx).run().clone();
                if run.read(cx).is_running(&format!("mcp-agent:{name}")) {
                    answer(&backend, id, Err(format!("{name} is still running")), cx);
                    return;
                }
                self.open_tool(ToolId::Run, window, cx);
                let terminal = self
                    .backend
                    .call(cx, |host, w| async move { Ok(crate::backend::effective_settings(&host, &w).terminal) });
                cx.spawn(async move |_, cx| {
                    let terminal = terminal.await.unwrap_or_default();
                    let config = crate::ai::mcp::agent_config(&name, &command, cwd, &env, &target, &terminal);
                    run.update(cx, |r, cx| {
                        r.start_reporting(config, Box::new(move |_, result, cx| answer(&backend, id, result, cx)), cx)
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Shows a file for `open_file_in_editor`. The focus stays with an agent that has it unless the call says
    /// otherwise, and an agent's own tab stays in view: the file opens beside it. The answer names the tab's state.
    #[allow(clippy::too_many_arguments)]
    fn mcp_open_file(
        &mut self,
        id: u32,
        path: PathBuf,
        start: Option<Pos>,
        end: Option<Pos>,
        focus: Option<bool>,
        preview: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_panel = self.agent_panel().read(cx).focus_handle(cx).contains_focused(window, cx);
        let area = self.editors.read(cx);
        let in_tab = area.front_extra().is_some_and(|key| crate::ai::agent::tasks::tab::tab_task(&key).is_some());
        let focus = focus.unwrap_or(!in_panel && !in_tab);
        let asked = end.is_some() || preview.is_some();
        if crate::lang::py::notebook::is_notebook(&path) || (focus && !asked) {
            self.open_file(path, start, window, cx);
            crate::ai::mcp::respond(&self.backend, id, true, None, cx).detach();
            return;
        }
        let already = area.tabs().iter().any(|t| t.read(cx).path == path);
        self.editors.update(cx, |area, cx| {
            area.open_shown(path.clone(), focus, preview == Some(true), !focus && in_tab, window, cx)
        });
        let (backend, editors) = (self.backend.clone(), self.editors.downgrade());
        let (failed, shown) = (backend.clone(), path.clone());
        self.with_synced_view(
            path.clone(),
            focus,
            window,
            cx,
            move |view, _, cx| {
                let selection = start.map(|start| {
                    view.update(cx, |v, cx| v.select_range(ide_core::Range { start, end: end.unwrap_or(start) }, cx));
                    let state = view.read(cx).state.read(cx);
                    let range = crate::edit::actions::selections(state).first().map_or(0..0, |s| s.range());
                    let (from, to) = (lsp::pos_at(state.text(), range.start), lsp::pos_at(state.text(), range.end));
                    serde_json::json!({
                        "startLine": from.line + 1,
                        "startColumn": from.col + 1,
                        "endLine": to.line + 1,
                        "endColumn": to.col + 1,
                    })
                });
                let in_preview =
                    editors.read_with(cx, |a, cx| a.preview_path(cx).as_ref() == Some(&path)).unwrap_or_default();
                let mut state = serde_json::json!({ "alreadyOpen": already, "preview": in_preview });
                if let Some(selection) = selection {
                    state["selection"] = selection;
                }
                crate::ai::mcp::respond_with(&backend, id, true, None, Some(state.to_string()), cx).detach();
            },
            move |cx| {
                let error = format!("{} was not opened", shown.display());
                crate::ai::mcp::respond(&failed, id, false, Some(error), cx).detach();
            },
        );
    }

    /// Tells the MCP server the open editors and the focused one's selection, once edits settle.
    pub(super) fn schedule_mcp_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.editors.read(cx);
        if let Some(view) = area.active() {
            self.mcp_last_text = Some((view.downgrade(), area.tab_of(view, cx).downgrade()));
        }
        self.mcp_report = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(MCP_REPORT_AFTER).await;
            this.update_in(cx, |this, window, cx| this.report_mcp_editors(window, cx)).ok();
        }));
    }

    /// The text tab used last, while an agent's tab is in front of it and it is still open.
    fn text_behind_agent(&self, cx: &App) -> Option<Entity<DocView>> {
        let area = self.editors.read(cx);
        crate::ai::agent::tasks::tab::tab_task(&area.front_extra()?)?;
        let (view, tab) = self.mcp_last_text.as_ref()?;
        let tab = tab.upgrade().filter(|t| area.tabs().contains(t))?;
        Some(view.upgrade().unwrap_or(tab))
    }

    fn report_mcp_editors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.mcp_report = None;
        if !self.project().is_some_and(|p| p.trusted) {
            return;
        }
        let area = self.editors.read(cx);
        let mut paths: Vec<PathBuf> = Vec::new();
        for view in area.tabs() {
            let path = view.read(cx).path.clone();
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        let active = area.active().cloned();
        let agent_fallback = active.is_none();
        let active = active.or_else(|| self.text_behind_agent(cx));
        let focused = active.as_ref().map(|view| {
            let v = view.read(cx);
            let state = v.state.read(cx);
            let text = state.text().to_string();
            let sel = crate::edit::actions::selections(state).first().map_or(0..0, |s| s.range());
            ide_host::mcp::FocusedEditor { agent_fallback, ..crate::ai::mcp::focused_editor(&v.path, &text, sel) }
        });
        match &active {
            Some(view) => {
                let state = view.read(cx).state.clone();
                if self.mcp_watch.as_ref().is_none_or(|(id, _)| *id != state.entity_id()) {
                    let sub = cx.observe_in(&state, window, |this, _, window, cx| this.schedule_mcp_report(window, cx));
                    self.mcp_watch = Some((state.entity_id(), sub));
                }
            }
            None => self.mcp_watch = None,
        }
        let window_focused = window.is_window_active();
        let key = serde_json::to_string(&(&paths, &focused, window_focused)).unwrap_or_default();
        if self.mcp_reported.as_ref() == Some(&key) {
            return;
        }
        self.mcp_reported = Some(key);
        let task = crate::ai::mcp::report_editors(&self.backend, paths, focused, window_focused, cx);
        cx.spawn(async move |this, cx| {
            if task.await.is_err() {
                this.update(cx, |this, _| this.mcp_reported = None).ok();
            }
        })
        .detach();
    }

    /// Tells the MCP server what the Problems window shows, a while after it changed and one report after the other.
    pub(super) fn schedule_mcp_problems(&mut self, cx: &mut Context<Self>) {
        if self.mcp_problems_report.is_some() {
            return;
        }
        self.mcp_problems_report = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(MCP_REPORT_AFTER).await;
                let Ok(Some(report)) = this.update(cx, |this, cx| this.report_mcp_problems(cx)) else { return };
                if report.await.is_err() {
                    let _ = this.update(cx, |this, _| (this.mcp_problems, this.mcp_problems_report) = (None, None));
                    return;
                }
            }
        }));
    }

    /// `None` when there is nothing to tell, which ends the reports until the next change.
    fn report_mcp_problems(&mut self, cx: &mut Context<Self>) -> Option<Task<ide_core::IdeResult<()>>> {
        let trusted = self.project().is_some_and(|p| p.trusted);
        if !trusted || self.mcp_problems.as_ref().is_some_and(HashSet::is_empty) {
            self.mcp_problems_report = None;
            return None;
        }
        let intel = self.intel.read(cx);
        let changed = self.mcp_problems.replace(HashSet::new());
        let reset = changed.is_none();
        let files = match changed {
            Some(paths) => paths.into_iter().map(|p| (p.clone(), intel.diagnostics_for(&p))).collect(),
            None => intel.files(),
        };
        Some(crate::ai::mcp::report_problems(&self.backend, reset, files, cx))
    }

    /// Shows the next queued confirmation.
    pub(super) fn mcp_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp_queue.is_empty() {
            return;
        }
        let (id, request) = self.mcp_queue.remove(0);
        if !matches!(request, ide_core::event::McpUiRequest::Confirm { .. }) {
            return self.mcp_next(window, cx);
        }
        let confirm = cx.new(|cx| crate::ai::mcp::Confirm::new(id, &request, cx).expect("a confirmation"));
        cx.subscribe_in(&confirm, window, |this, _, event: &crate::ai::mcp::ConfirmEvent, window, cx| {
            let crate::ai::mcp::ConfirmEvent::Answer(id, allow) = *event;
            let error = (!allow).then(|| "The user denied the tool call".to_owned());
            crate::ai::mcp::respond(&this.backend, id, allow, error, cx).detach();
            this.mcp_confirm = None;
            this.mcp_next(window, cx);
            if this.mcp_confirm.is_none() {
                match this.editors.read(cx).active().cloned() {
                    Some(view) => view.update(cx, |v, cx| v.request_focus(cx)),
                    None => window.focus(&this.focus, cx),
                }
            }
            cx.notify();
        })
        .detach();
        let focus = confirm.read(cx).focus_handle();
        window.focus(&focus, cx);
        self.mcp_confirm = Some(confirm);
        cx.notify();
    }

    /// The Allow / Deny dialog in front, for tests.
    pub fn mcp_confirm(&self) -> Option<&Entity<crate::ai::mcp::Confirm>> {
        self.mcp_confirm.as_ref()
    }

    /// Tools › MCP Server: turns the IDE's MCP server on or off.
    pub fn toggle_mcp_server(&mut self, cx: &mut Context<Self>) {
        let on = !crate::ai::mcp::enabled(&self.backend);
        let task = crate::ai::mcp::set_enabled(&self.backend, on, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => cx.set_menus(crate::shell::menus::menus()),
                    Err(e) => this.notify(Level::Error, format!("MCP server: {}", e.message), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A task's change with its review comments; a comment being written in the diff it replaces is asked about.
    fn open_agent_diff(
        &mut self,
        path: PathBuf,
        sides: (String, String),
        names: (String, String),
        of: crate::ai::agent::changes::diffcomments::DiffOf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = cx.weak_entity();
        let open = move |_: &mut Window, cx: &mut App| {
            me.update(cx, |w, cx| {
                let (git, weak) = (w.git(cx), cx.weak_entity());
                let (at, texts) = (path.clone(), sides.clone());
                let tab = cx.new(|cx| crate::vcs::difftab::DiffTab::texts(git, weak, at, texts, names, cx));
                crate::ai::agent::changes::diffcomments::attach(&tab, &w.agent_panel(), of, path, sides, cx);
                w.editors.update(cx, |a, cx| a.open_diff(tab, cx));
            })
            .ok();
        };
        let written = self.editors.read(cx).shown_diff().is_some_and(|d| d.read(cx).has_unsent_comment(cx));
        if !written {
            return window.defer(cx, open);
        }
        self.overlay.update(cx, |o, cx| o.ask(discard_comments(open), window, cx));
    }

    /// Whether closing loses review comments on an agent's changes, or one being written in a diff.
    pub(super) fn has_unsent_comments(&self, cx: &App) -> bool {
        self.agent_panel().read(cx).has_diff_comments()
            || self
                .editors
                .read(cx)
                .diffs()
                .any(|d| d.read(cx).agent_diff.is_some() && d.read(cx).has_unsent_comment(cx))
    }

    /// Opens agent task `task` in the Agent window.
    pub fn open_agent_task(&mut self, task: String, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tool(ToolId::Agent, cx);
        self.agent_panel().update(cx, |a, cx| a.select(Some(task), cx));
        let focus = self.agent_panel().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// What the Agent window, or a task's editor tab, asks of the workspace.
    pub(super) fn agent_event(
        &mut self,
        event: &crate::ai::agent::AgentPanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::ai::agent::AgentPanelEvent as E;
        match event {
            E::OpenFile { path, line, column } => {
                let pos = line
                    .map(|l| ide_core::Pos { line: l.saturating_sub(1), col: column.unwrap_or(1).saturating_sub(1) });
                self.open_file(path.clone(), pos, window, cx);
            }
            E::OpenUrl(url) => {
                let (url, me) = (url.clone(), cx.weak_entity());
                cx.defer(move |cx| crate::plugins::links::open(&url, Some(&me), cx))
            }
            E::Attention { task, title, reason, shown } => {
                self.agent_attention(task.clone(), title, *reason, *shown, cx)
            }
            E::Counts => cx.notify(),
            E::KeepFiles { paths } => self.reviews.update(cx, |q, cx| q.keep_files(paths, cx)),
            E::SavesKept { files } => {
                let text = crate::app::locale::message(
                    "Files saved in the IDE were kept during rollback: {files}",
                    "files",
                    &files.join(", "),
                );
                self.notify(Level::Warning, text, cx);
            }
            E::Connected => self.reviews.update(cx, |q, cx| q.load(cx)),
            E::Review { files, left_out } => {
                self.reviews.update(cx, |q, cx| q.receive(files.clone(), *left_out, cx));
                cx.notify();
            }
            E::Working(working) => self.reviews.update(cx, |q, cx| q.set_working(*working, cx)),
            E::OpenDiff { path, sides, names, of } => {
                self.open_agent_diff(path.clone(), sides.clone(), names.clone(), of.clone(), window, cx)
            }
            E::DiffComments => {}
            E::Recovered { interrupted, resumed } => self.agent_recovered(interrupted.clone(), resumed.clone(), cx),
            E::PickTurn { panel, task, turns } => {
                let items = turns.iter().map(|(_, text)| crate::ui::chooser::Item::new(text.as_str())).collect();
                let (panel, task) = (panel.clone(), task.clone());
                let at: Vec<usize> = turns.iter().map(|(i, _)| *i).collect();
                self.chooser.update(cx, |c, cx| {
                    c.show(
                        "Go to Turn",
                        "Message",
                        items,
                        false,
                        move |picked, _, cx| {
                            let crate::ui::chooser::Picked::Item(i) = picked else { return };
                            panel.update(cx, |p, cx| p.show_turn(&task, at[i], cx)).ok();
                        },
                        window,
                        cx,
                    );
                });
            }
            E::OpenInEditor { task } => self.open_agent_tab(task.clone(), window, cx),
            E::Settled { task, read } => self.agent_settled(task, *read, cx),
            E::Removed { task } => {
                self.agent_settled(task, true, cx);
                let key = crate::ai::agent::tasks::tab::tab_key(task);
                self.agent_tabs.remove(&key);
                self.editors.update(cx, |a, cx| a.close_extra(&key, cx));
            }
            E::SignIn { agent, name, enterprise_host } => {
                self.open_tool(ToolId::Terminal, window, cx);
                let (agent, name, host) = (agent.clone(), name.clone(), enterprise_host.clone());
                self.in_terminal_window(window, cx, move |t, window, cx| t.sign_in_tab(agent, &name, host, window, cx));
            }
        }
    }

    /// Shows `task` in an editor tab: a panel of its own, kept in step with the Agent window through the backend. The
    /// tab's title and dot follow the task.
    pub fn open_agent_tab(&mut self, task: String, window: &mut Window, cx: &mut Context<Self>) {
        let key = crate::ai::agent::tasks::tab::tab_key(&task);
        let title =
            self.agent_panel().read(cx).task(&task).map_or_else(|| "Agent Task".to_owned(), |t| t.title.clone());
        if self.editors.read(cx).extra(&key).is_none() {
            let (backend, overlay) = (self.backend.clone(), self.overlay.clone());
            let id = task.clone();
            let panel = cx.new(|cx| crate::ai::agent::AgentPanel::pinned(backend, overlay, id, window, cx));
            let editors = self.editors.clone();
            panel.update(cx, |a, cx| a.follow_editors(&editors, cx));
            panel.update(cx, |p, cx| p.attach(window, cx));
            let tab_key = key.clone();
            let subscriptions = vec![
                cx.subscribe_in(&panel, window, |this, _, event, window, cx| this.agent_event(event, window, cx)),
                cx.observe(&panel, move |this, panel, cx| {
                    let Some((title, mark)) = panel.read(cx).tab_state() else { return };
                    this.editors.update(cx, |a, cx| {
                        a.set_extra_title(&tab_key, title, cx);
                        a.set_extra_mark(&tab_key, mark, cx);
                    });
                }),
            ];
            self.agent_tabs.insert(key.clone(), subscriptions);
            let view: AnyView = panel.into();
            self.editors.update(cx, |a, cx| a.open_extra(&key, title, "toolwindow-agents", move |_| view, cx));
        } else {
            self.editors.update(cx, |a, cx| a.open_extra(&key, title, "toolwindow-agents", |_| unreachable!(), cx));
        }
        if let Some(view) = self.editors.read(cx).extra(&key)
            && let Ok(panel) = view.downcast::<crate::ai::agent::AgentPanel>()
        {
            let composer = panel.read(cx).composer().clone();
            composer.update(cx, |c, cx| c.focus(window, cx));
        }
    }

    /// A balloon for a task that finished, needs input or failed, unless the user is looking at it.
    fn agent_attention(
        &mut self,
        task: String,
        title: &str,
        reason: ide_agent::AgentAttentionReason,
        shown: bool,
        cx: &mut Context<Self>,
    ) {
        if shown && self.tool_shown(ToolId::Agent) {
            return;
        }
        if self.editors.read(cx).front_extra() == Some(crate::ai::agent::tasks::tab::tab_key(&task)) {
            return;
        }
        let level = match reason {
            ide_agent::AgentAttentionReason::Failed => Level::Error,
            ide_agent::AgentAttentionReason::Input => Level::Warning,
            ide_agent::AgentAttentionReason::Finished => Level::Info,
        };
        let text = crate::ai::agent::tasks::organize::attention_text(title, reason);
        let (ws, about) = (cx.entity().downgrade(), task.clone());
        let open = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
            ws.update(cx, |w, cx| w.open_agent_task(task.clone(), window, cx)).ok();
        });
        let id = self.overlay.update(cx, |o, cx| o.notify_with(level, text, vec![("Open", open as _)], cx));
        self.agent_balloons.insert(about, (id, reason == ide_agent::AgentAttentionReason::Input));
    }

    /// Closes the balloon of a task that was read or deleted, or answered when it asked for that.
    fn agent_settled(&mut self, task: &str, read: bool, cx: &mut Context<Self>) {
        if self.agent_balloons.get(task).is_some_and(|(_, asks)| read || *asks)
            && let Some((id, _)) = self.agent_balloons.remove(task)
        {
            self.overlay.update(cx, |o, cx| o.dismiss_balloon(id, cx));
        }
    }

    /// Reports the agent tasks a reopened project found interrupted (Resume / Resume All, Review), and those its
    /// recovery policy resumed (View, Stop / Stop All).
    fn agent_recovered(&mut self, interrupted: Vec<String>, resumed: Vec<String>, cx: &mut Context<Self>) {
        let (stopped, resuming) = crate::ai::agent::tasks::recovery::report_text(interrupted.len(), resumed.len());
        let ws = cx.entity().downgrade();
        let agent = self.agent_panel();
        type Action = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;
        let open = |task: String| -> Action {
            let ws = ws.clone();
            std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                ws.update(cx, |w, cx| w.open_agent_task(task.clone(), window, cx)).ok();
            })
        };
        if let (Some(text), Some(first)) = (resuming, resumed.first()) {
            let (panel, tasks) = (agent.clone(), resumed.clone());
            let stop: Action = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                panel.update(cx, |p, cx| tasks.iter().for_each(|t| p.stop_task(t, cx)));
            });
            let label = if resumed.len() == 1 { "Stop" } else { "Stop All" };
            self.overlay.update(cx, |o, cx| {
                o.notify_with(Level::Info, text, vec![("View", open(first.clone())), (label, stop)], cx)
            });
        }
        if let (Some(text), Some(first)) = (stopped, interrupted.first()) {
            let panel = agent.clone();
            let resume: Action = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                panel.update(cx, |p, cx| p.resume_all(cx));
            });
            let label = if interrupted.len() == 1 { "Resume" } else { "Resume All" };
            self.overlay.update(cx, |o, cx| {
                o.offer(Level::Info, text, vec![(label, resume), ("Review", open(first.clone()))], cx)
            });
        }
    }
}
