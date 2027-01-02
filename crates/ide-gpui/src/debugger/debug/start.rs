//! Starting a session: from a configuration, on a device, by attaching to a process, and installing a missing adapter.

use super::*;

/// The variables of `config` with those of its environment files under them, as the session gets them.
async fn whole_env(
    host: &ide_host::Host,
    w: &str,
    config: &ide_run::RunConfig,
) -> ide_core::IdeResult<BTreeMap<String, String>> {
    let mut env = if config.extras.env_files.iter().any(|f| !f.trim().is_empty()) {
        ops::run::run_env_files(host, w, config.clone()).await?
    } else {
        BTreeMap::new()
    };
    env.extend(config.env.clone());
    Ok(env)
}

impl Debugger {
    /// Attaches the debugger of a process Attach to Process listed; the editor's breakpoints go with it.
    pub fn attach_process(&mut self, process: ide_dap::attach::AttachableProcess, cx: &mut Context<Self>) {
        if self.starting {
            return;
        }
        let root = self
            .workspace
            .as_ref()
            .and_then(|w| w.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok())
            .flatten();
        self.message = None;
        self.missing = None;
        self.attach_history.retain(|n| *n != process.name);
        self.attach_history.insert(0, process.name.clone());
        self.attach_history.truncate(8);
        self.starting = true;
        self.show(cx);
        let launch = crate::debugger::attachdlg::launch(&process, root.as_deref());
        let files = self.breakpoints.read(cx).for_host();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let launch = if launch.adapter == crate::lang::jvm::java::javadebug::JAVA_ADAPTER {
                let root = root.unwrap_or_default();
                if ops::java::java_debug_adapter(&host, &w, PathBuf::new()).await?
                    == crate::lang::jvm::java::javadebug::JAVA_ANALYZER
                {
                    crate::debugger::attachdlg::with_analyzer(launch, &root)
                } else {
                    let server = ops::java::java_debug_server(&host, &w, PathBuf::new()).await?;
                    crate::debugger::attachdlg::with_debug_server(
                        launch,
                        server,
                        Some(crate::lang::jvm::java::javadebug::java_project_name(&root)),
                    )
                }
            } else {
                launch
            };
            let mut launch = launch;
            crate::lang::py::python::apply_debugger_settings(
                &mut launch,
                &crate::backend::effective_settings(&host, &w).debugger,
            );
            ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
            let adapter = launch.adapter.clone();
            match ops::debug::debug_start(&host, &w, launch).await {
                Ok(id) => Ok(Started::Session(id, None, None)),
                Err(e) => match missing_tool(&host, &w, &adapter).await {
                    Some(info) => Ok(Started::Missing(Box::new(info))),
                    None => Err(e),
                },
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|mut e| {
                let scope = std::fs::read_to_string("/proc/sys/kernel/yama/ptrace_scope").ok();
                e.message.push_str(attach_hint(&e.message, scope.as_deref()));
                e
            });
            this.update(cx, |this, cx| this.started(result, None, cx)).ok();
        })
        .detach();
    }

    /// Debugs the configuration the Run picker shows.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.start_with(None, cx)
    }

    /// Debugs `config` as the Debug action would, and tells `report` the session it started or why it did not.
    pub fn start_reporting(&mut self, config: ide_run::RunConfig, report: DebugReport, cx: &mut Context<Self>) {
        if self.starting || self.steps_running {
            return report(Err("A debug session is already starting".to_owned()), cx);
        }
        self.report = Some(report);
        self.start_with(Some(config), cx);
    }

    /// Debugs `config`, or the configuration the Run picker shows.
    pub fn start_with(&mut self, config: Option<ide_run::RunConfig>, cx: &mut Context<Self>) {
        self.start_checked(config, true, false, cx)
    }

    /// Debugs `config` whose before launch steps have just run; the session keeps them for a rerun.
    pub fn start_after_steps(
        &mut self,
        config: ide_run::RunConfig,
        rundir: Option<crate::exec::runtypes::RunDir>,
        cx: &mut Context<Self>,
    ) {
        if self.starting {
            return;
        }
        self.pending_rundir = rundir;
        self.start_checked(Some(config), false, true, cx)
    }

    /// `check`: a native program that is still running is found first, since the build would rewrite its binary.
    fn start_checked(
        &mut self,
        config: Option<ide_run::RunConfig>,
        check: bool,
        steps_done: bool,
        cx: &mut Context<Self>,
    ) {
        if self.starting || (self.steps_running && !steps_done) {
            return;
        }
        if steps_done {
            self.steps_running = false;
        }
        let Some(workspace) = self.workspace.clone() else { return };
        self.message = None;
        self.missing = None;
        let Ok(Some((root, trusted, run))) = workspace.read_with(cx, |w, cx| {
            w.project().map(|p| (p.root.clone(), p.trusted, w.run_bar().read(cx).run().clone()))
        }) else {
            return;
        };
        if !trusted {
            return self.fail(RESTRICTED.into(), cx);
        }
        let Some(config) = config.or_else(|| run.read(cx).selected_config().cloned()) else {
            return self.fail("No run configuration selected.".into(), cx);
        };
        if !self.backend.is_remote() || !crate::exec::targets::takes_cargo_options(&config) {
            let (host, window) = (&self.backend.host, &self.backend.window);
            let config = crate::exec::targets::with_project_cargo_options(config, host, window);
            return self.start_ready(config, root, run, check, steps_done, cx);
        }
        // The project's machine has the options.
        self.starting = true;
        cx.notify();
        let options = self
            .backend
            .call_trusted(cx, |host, w| async move { ide_host::ops::cargo::cargo_run_options(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let options = options.await;
            this.update(cx, |this, cx| {
                this.starting = false;
                match options {
                    Ok(options) => {
                        let config = crate::exec::targets::with_run_options(config, &options);
                        this.start_ready(config, root, run, check, steps_done, cx)
                    }
                    Err(e) => this.fail(e.message, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// [`Self::start_checked`] with the configuration as the project has it run.
    fn start_ready(
        &mut self,
        config: ide_run::RunConfig,
        root: PathBuf,
        run: Entity<crate::exec::run::Run>,
        check: bool,
        steps_done: bool,
        cx: &mut Context<Self>,
    ) {
        let mut config = crate::lang::native::swift::for_debug(config);
        // Rerun prepares it again: a Flutter session reruns on the device chosen then, not the one it ran on.
        let rerun = config.clone();
        crate::lang::mobile::flutter::prepare(&mut config, run.read(cx).flutter_device());
        if !steps_done && !config.extras.before_launch.is_empty() {
            if config.kind != "xcode"
                && config.debug_adapter.is_none()
                && !crate::lang::jvm::jvmagent::debuggable(&config)
            {
                return self.fail(
                    format!(
                        "\"{}\" has no debugger. Debugging is not supported yet for this kind of configuration.",
                        config.name
                    ),
                    cx,
                );
            }
            // A program that is still running would be rebuilt over: its session stops before the steps run.
            let stale: Vec<DebugSessionId> = self
                .sessions
                .iter()
                .filter(|s| s.config.as_ref().is_some_and(|c| c.id == config.id))
                .map(|s| s.id)
                .collect();
            for id in stale {
                self.stop_session(id, cx);
            }
            // The steps run first (a build, another configuration); the session starts when they succeed.
            // Until they end (or are dropped unfinished), another press does not run them again.
            self.steps_running = true;
            let (ended, end) = futures::channel::oneshot::channel::<bool>();
            cx.spawn(async move |this, cx| {
                end.await.ok();
                this.update(cx, |d, _| d.steps_running = false).ok();
            })
            .detach();
            let done =
                Box::new(move |_: &mut crate::exec::run::Run, ok: bool, _: &mut Context<crate::exec::run::Run>| {
                    ended.send(ok).ok();
                });
            return run.update(cx, |r, cx| r.debug_after_steps(rerun, done, cx));
        }
        let asks_first = check
            && !matches!(config.kind.as_str(), "xcode" | "xcode-test")
            && matches!(config.debug_adapter.as_deref(), Some("codelldb" | "lldb-dap" | "gdb"));
        if let Some(device) = self.device.take() {
            crate::exec::run::devices::on_device(&mut config, &device, true);
        } else if let Some(chosen) = run.read(cx).chosen_device(&config).filter(|_| !asks_first) {
            return self.start_on_device(rerun, chosen, run, cx);
        }
        if config.kind == "xcode" || config.kind == "xcode-test" && config.debug_adapter.is_some() {
            return self.start_xcode(config, root, run, cx);
        }
        if crate::lang::dotnet::dotnettests::is_test_run(&config)
            && config.debug_adapter.as_deref() == Some("netcoredbg")
        {
            return self.start_dotnet_tests(config, root, run, cx);
        }
        if crate::lang::go::godebugtarget::target_of(&config).is_some() {
            return self.start_go_target(config, root, run, cx);
        }
        if config.debug_adapter.is_none() && crate::lang::jvm::jvmagent::debuggable(&config) {
            return self.start_agent(config, root, run, cx);
        }
        if asks_first {
            return self.check_running(config, &root, cx);
        }
        let files = self.breakpoints.read(cx).for_host();
        self.show(cx);
        self.starting = true;
        // A program that is still running would be rebuilt over: its session stops first.
        let stale: Vec<DebugSessionId> = self
            .sessions
            .iter()
            .filter(|s| s.config.as_ref().is_some_and(|c| c.id == config.id))
            .map(|s| s.id)
            .collect();
        let launched = rerun;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            stop_and_wait(&host, &w, &stale).await?;
            let mut config = crate::lang::py::python::with_project_interpreter(&host, &w, config).await;
            config.env = whole_env(&host, &w, &config).await?;
            if crate::exec::run::is_local_dotnet(&config) && config.debug_adapter.as_deref() == Some("netcoredbg") {
                config = ops::run::run_dotnet_resolve(&host, &w, config, true).await?;
            }
            let root = root.to_string_lossy();
            let jvm = crate::lang::jvm::java::javarun::needs_resolve(&config)
                && config.debug_adapter.as_deref().is_none_or(crate::lang::jvm::java::javadebug::is_jvm_adapter);
            let mut module = None;
            let mut launch = if jvm {
                match crate::lang::jvm::java::javadebug::java_launch(
                    &host,
                    &w,
                    Path::new(root.as_ref()),
                    config.clone(),
                    crate::lang::jvm::java::javadebug::has_kotlin_breakpoint(&files),
                )
                .await
                {
                    Ok((launch, m)) => {
                        module = Some(m);
                        launch
                    }
                    Err(e) if e.message.contains("java-debug") => {
                        return Ok(match missing_tool(&host, &w, "java-debug").await {
                            Some(info) => Started::Missing(Box::new(info)),
                            None => return Err(e),
                        });
                    }
                    Err(e) => return Err(e),
                }
            } else {
                launch::launch_config(&config, &root).map_err(IdeError::unavailable)?
            };
            // CodeLLDB is what a detected configuration names; the host picks lldb-dap for its own adapter.
            let mut codelldb_missing = None;
            if launch.adapter == "codelldb" {
                codelldb_missing = missing_tool(&host, &w, "codelldb").await;
                if codelldb_missing.is_some() {
                    config.debug_adapter = Some("lldb-dap".into());
                    launch = launch::launch_config(&config, &root).map_err(IdeError::unavailable)?;
                }
            }
            if matches!(config.kind.as_str(), "cargo" | "rustc")
                && crate::backend::effective_settings(&host, &w).languages.rust.debug_raw_view
            {
                launch::raw_rust_values(&mut launch);
            }
            crate::lang::py::python::apply_debugger_settings(
                &mut launch,
                &crate::backend::effective_settings(&host, &w).debugger,
            );
            let adapter = launch.adapter.clone();
            // The session starts with exactly this window's list, even if a push is still on its way.
            ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
            match ops::debug::debug_start(&host, &w, launch).await {
                Ok(id) => {
                    let rust = matches!(config.kind.as_str(), "cargo" | "rustc");
                    Ok(Started::Session(id, module, codelldb_missing.filter(|_| rust).map(Box::new)))
                }
                Err(e) => {
                    let tool = match codelldb_missing {
                        Some(info) => e.message.starts_with(ide_dap::native::NO_NATIVE_DEBUGGER).then_some(info),
                        None => match crate::lang::py::python::missing_debugpy(&host, &w, &e.message).await {
                            Some(info) => Some(info),
                            None => missing_tool(&host, &w, &adapter).await,
                        },
                    };
                    tool.map_or(Err(e), |info| Ok(Started::Missing(Box::new(info))))
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.started(result, Some(launched), cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// Gets the device ready and then starts the session of `config`, whose steps have run.
    fn start_on_device(
        &mut self,
        config: ide_run::RunConfig,
        chosen: crate::exec::run::devices::Chosen,
        run: Entity<crate::exec::run::Run>,
        cx: &mut Context<Self>,
    ) {
        self.starting = true;
        let task = run.update(cx, |r, cx| r.prepare_device(chosen, cx));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.starting = false;
                match result {
                    Ok(device) => {
                        this.device = Some(device);
                        this.start_checked(Some(config), false, true, cx);
                        this.device = None;
                    }
                    Err(e) => this.fail(crate::exec::run::devices::prepare_failed(&config.name, &e), cx),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Asks to stop the processes of the binary `config` builds or starts, then debugs it. lldb-dap can hang when
    /// the build rewrites a binary that is still running (#32).
    fn check_running(&mut self, config: ide_run::RunConfig, root: &Path, cx: &mut Context<Self>) {
        let Ok(mut launch) = launch::launch_config(&config, &root.to_string_lossy()) else {
            return self.start_checked(Some(config), false, false, cx);
        };
        // Starting until the look ends: Debug pressed again meanwhile asks nothing twice.
        self.starting = true;
        cx.notify();
        // A program one of the IDE's own sessions debugs is not asked about: a session of the same configuration is
        // replaced (and stopped) anyway, and one of another configuration keeps running. The program of a session
        // that is over may take a moment to exit: that is waited for.
        let of = config.clone();
        let found = self.backend.call(cx, move |host, w| async move {
            launch.env = whole_env(&host, &w, &of).await?;
            let found = ide_dap::rebuild::running_debuggees(&launch).await?;
            if found.is_empty() {
                return Ok(found);
            }
            let (ours, ending) = (host.debugger.debuggee_pids(), host.debugger.ending_debuggees());
            let (ended, mut found): (Vec<_>, Vec<_>) = found.into_iter().partition(|d| ending.contains(&d.pid));
            found.retain(|d| !ours.contains(&d.pid));
            if let Err(e) = ide_dap::rebuild::settle(ended.clone(), EXIT_GRACE).await {
                tracing::debug!("a program of an ended session still runs: {}", e.message);
                found.extend(ended);
            }
            Ok(found)
        });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| match found {
                Ok(list) if !list.is_empty() => {
                    this.starting = false;
                    cx.notify();
                    this.ask_stop_running(config, list, cx)
                }
                Ok(_) => {
                    this.starting = false;
                    this.start_checked(Some(config), false, false, cx)
                }
                Err(e) => {
                    tracing::debug!("cannot look for a running debuggee: {}", e.message);
                    this.starting = false;
                    this.start_checked(Some(config), false, false, cx)
                }
            })
            .ok();
        })
        .detach();
    }

    fn ask_stop_running(
        &mut self,
        config: ide_run::RunConfig,
        running: Vec<ide_dap::rebuild::RunningDebuggee>,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.clone() else { return };
        let (Some(handle), Ok(overlay)) =
            (Workspace::window_of(&workspace, cx), workspace.read_with(cx, |w, _| w.overlay().clone()))
        else {
            return;
        };
        let file = |d: &ide_dap::rebuild::RunningDebuggee| {
            d.exe.file_name().map_or_else(|| d.exe.display().to_string(), |n| n.to_string_lossy().into_owned())
        };
        let pids: Vec<String> = running.iter().map(|d| d.pid.to_string()).collect();
        let prompt = crate::ui::prompt::Prompt {
            title: crate::app::locale::message("\"{name}\" is running", "name", &file(&running[0])),
            body: crate::app::locale::messages(
                "Debugging builds {exe} again while it runs (process {pids}). Stop it and debug?",
                &[("exe", &running[0].exe.display().to_string()), ("pids", &pids.join(", "))],
            ),
            input: None,
            choices: vec![
                crate::ui::prompt::Choice::new("Stop and Debug", {
                    let debugger = cx.entity();
                    move |_, _, cx| debugger.update(cx, |d, cx| d.stop_then_start(config, running, cx))
                })
                .primary(),
                crate::ui::prompt::Choice::cancel(),
            ],
        };
        cx.spawn(async move |_, cx| {
            handle.update(cx, |_, window, cx| overlay.update(cx, |o, cx| o.ask(prompt, window, cx))).ok();
        })
        .detach();
    }

    fn stop_then_start(
        &mut self,
        config: ide_run::RunConfig,
        running: Vec<ide_dap::rebuild::RunningDebuggee>,
        cx: &mut Context<Self>,
    ) {
        if self.starting {
            return;
        }
        self.starting = true;
        let stopped = self.backend.call(cx, move |_, _| async move {
            let pids = ide_dap::rebuild::recheck(running).await?;
            ide_dap::rebuild::stop_debuggees(pids, DEBUGGEE_GRACE).await
        });
        cx.spawn(async move |this, cx| {
            let stopped = stopped.await;
            this.update(cx, |this, cx| {
                this.starting = false;
                match stopped {
                    Ok(()) => this.start_checked(Some(config), false, false, cx),
                    Err(e) => this.fail(format!("Cannot debug: {}", e.message), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// `config`: what Rerun starts again; an attach has none.
    pub(super) fn started(
        &mut self,
        result: IdeResult<Started>,
        config: Option<ide_run::RunConfig>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(Started::Session(id, module, codelldb)) => {
                self.starting = false;
                if let Some(report) = self.report.take() {
                    report(Ok(Some(id)), cx);
                }
                if let Some(info) = codelldb {
                    self.missing = Some(Missing::lldb_dap_instead(&info));
                }
                let rundir = self.pending_rundir.take();
                if self.ended.contains(&id) {
                    // A program that exits at once ends its session before the start is reported;
                    // Rerun still needs its configuration.
                    if let Some(finished) = self.finished.as_mut().filter(|_| self.ended.last() == Some(&id)) {
                        finished.config = config;
                    }
                    return cx.notify();
                }
                let session = self.session_mut(id);
                session.config = config;
                session.module = module;
                session.rundir = rundir;
                self.activate(Some(id));
                self.finished = None;
                cx.notify();
            }
            Ok(Started::Missing(info)) => {
                self.starting = false;
                self.pending_rundir = None;
                if let Some(report) = self.report.take() {
                    report(Err(format!("{} is not installed", info.display_name)), cx);
                }
                self.prune(cx);
                let mut missing = Missing::of(&info);
                if missing.tool == "js-debug"
                    && missing.can_install
                    && let Some(config) = config
                    && let Ok(root) = self.backend.host.project_root(&self.backend.window)
                {
                    missing.retry = Some(Rc::new((root, config)));
                    missing.note = "Install the debugger to retry this configuration.".into();
                }
                self.missing = Some(missing);
                cx.notify();
            }
            Err(e) => {
                self.starting = false;
                self.pending_rundir = None;
                self.prune(cx);
                self.fail(format!("Cannot debug: {}", e.message), cx)
            }
        }
    }

    /// Debugs a Maven or Gradle run: the build tool starts the JVM with a waiting agent, and the debugger attaches to
    /// each port the output announces.
    fn start_agent(&mut self, config: ide_run::RunConfig, root: PathBuf, run: Entity<Run>, cx: &mut Context<Self>) {
        self.show(cx);
        self.starting = true;
        let same = |c: &Option<ide_run::RunConfig>| c.as_ref().is_some_and(|c| c.id == config.id);
        let stale: Vec<DebugSessionId> = self.sessions.iter().filter(|s| same(&s.config)).map(|s| s.id).collect();
        // Their processes may still hold a port the new one needs.
        let finished =
            self.finished.iter().filter(|f| same(&f.config)).filter_map(|f| Some(f.process.as_ref()?.0.clone()));
        let sessions = self.sessions.iter().filter(|s| same(&s.config)).filter_map(|s| s.launch.clone());
        let previous: Vec<crate::exec::run::Launch> = sessions.chain(finished).collect();
        previous.iter().for_each(|l| l.stop(cx));
        let prepared = config.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            stop_and_wait(&host, &w, &stale).await?;
            let pinned = match crate::lang::jvm::jvmagent::needs_pinned_port(&prepared) {
                true => Some(ops::debug::debug_free_port(&host, &w).await?),
                false => None,
            };
            let script = match crate::lang::jvm::jvmagent::needs_script(&prepared) {
                true => Some(
                    ops::run::run_gradle_init_script(
                        &host,
                        crate::lang::jvm::jvmagent::GRADLE_SCRIPT_NAME.into(),
                        crate::lang::jvm::jvmagent::gradle_script(),
                    )
                    .await?,
                ),
                false => None,
            };
            let launch = crate::lang::jvm::jvmagent::launch(&prepared, pinned, script.as_deref())
                .ok_or_else(|| IdeError::unavailable(format!("\"{}\" starts no JVM to debug.", prepared.name)))?;
            Ok((launch, pinned))
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            let (launch, pinned) = match task.await {
                Ok(prepared) => prepared,
                Err(e) => {
                    this.update(cx, |this, cx| this.started(Err(e), Some(config.clone()), cx)).ok();
                    return;
                }
            };
            // As long as it takes: a second Stop kills it.
            while this.update(cx, |_, cx| previous.iter().any(|l| l.is_running(cx))).unwrap_or(false) {
                cx.background_executor().timer(ENDED_POLL).await;
            }
            let (tx, mut ports) = futures::channel::mpsc::unbounded();
            let Ok((mut stop, process)) =
                this.update(cx, |_, cx| run.update(cx, |r, cx| r.start_watched(launch, tx, pinned, cx)))
            else {
                return;
            };
            let mut seen = Vec::new();
            let forks = Rc::new(Forks::default());
            while let Some(port) = ports.next().await {
                if Some(port) == pinned {
                    this.update(cx, |this, cx| {
                        this.attach_test_fork(config.clone(), root.clone(), port, process.clone(), forks.clone(), cx)
                    })
                    .ok();
                } else if !seen.contains(&port) {
                    seen.push(port);
                    this.update(cx, |this, cx| {
                        let process = (config.kind != "android").then(|| process.clone());
                        this.attach_jvm(config.clone(), root.clone(), port, stop.take(), process, cx)
                    })
                    .ok();
                }
            }
            if let Some(request) = forks.waiting.take() {
                this.update(cx, |this, _| ops::project::cancel_request(&this.backend.host, request)).ok();
            }
            if seen.is_empty() && !forks.attached.get() {
                let none = IdeError::unavailable(match pinned {
                    Some(_) => {
                        "no test JVM waited for the debugger. The build may set its own debug options for the tests."
                    }
                    None => "the run ended without starting a JVM that waits for a debugger",
                });
                this.update(cx, |this, cx| this.started(Err(none), Some(config.clone()), cx)).ok();
            }
        })
        .detach();
        cx.notify();
    }

    /// Attaches to the JVM Surefire or Failsafe is starting on the pinned `port` once it listens: no debugger retries
    /// a refused connect. Waits as long as the run goes on.
    fn attach_test_fork(
        &mut self,
        config: ide_run::RunConfig,
        root: PathBuf,
        port: u16,
        process: crate::exec::run::Launch,
        forks: Rc<Forks>,
        cx: &mut Context<Self>,
    ) {
        if forks.waiting.get().is_some() {
            return;
        }
        let request = ide_core::RequestId::next();
        forks.waiting.set(Some(request));
        let waited = self.backend.call_trusted(cx, move |host, w| async move {
            ops::debug::debug_wait_for_jvm(&host, &w, request, port).await
        });
        cx.spawn(async move |this, cx| {
            let relay = waited.await;
            if forks.waiting.take().is_none() {
                return; // the run ended
            }
            let port = match relay {
                Ok(Some(relay)) => relay,
                // A test printed the banner: its JVM has the debugger.
                Ok(None) => return,
                Err(e) => return tracing::warn!("waiting for the test JVM: {}", e.message),
            };
            forks.attached.set(true);
            this.update(cx, |this, cx| this.attach_jvm(config, root, port, None, Some(process), cx)).ok();
        })
        .detach();
    }

    pub(crate) fn attach_android(
        &mut self,
        config: ide_run::RunConfig,
        root: PathBuf,
        port: u16,
        stop: crate::exec::run::StopAndroidRun,
        cx: &mut Context<Self>,
    ) {
        if self.starting {
            return stop(cx);
        }
        self.starting = true;
        self.message = None;
        self.missing = None;
        self.attach_jvm(config, root, port, Some(stop), None, cx);
    }

    fn attach_jvm(
        &mut self,
        config: ide_run::RunConfig,
        root: PathBuf,
        port: u16,
        stop_android_run: Option<crate::exec::run::StopAndroidRun>,
        process: Option<crate::exec::run::Launch>,
        cx: &mut Context<Self>,
    ) {
        let files = self.breakpoints.read(cx).for_host();
        let kotlin_breakpoint = crate::lang::jvm::java::javadebug::has_kotlin_breakpoint(&files);
        // Attaching to an already running app does not give Rerun permission to reinstall it.
        let launched = (config.id != "android:attach").then(|| config.clone());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let (launch, module) = match crate::lang::jvm::java::javadebug::attach_launch(
                &host,
                &w,
                &root,
                &config,
                port,
                kotlin_breakpoint,
            )
            .await
            {
                Ok(attach) => attach,
                Err(e) if e.message.contains("java-debug") => {
                    return Ok(match missing_tool(&host, &w, "java-debug").await {
                        Some(info) => Started::Missing(Box::new(info)),
                        None => return Err(e),
                    });
                }
                Err(e) => return Err(e),
            };
            let mut launch = launch;
            crate::lang::py::python::apply_debugger_settings(
                &mut launch,
                &crate::backend::effective_settings(&host, &w).debugger,
            );
            ops::debug::debug_replace_breakpoints(&host, &w, files).await?;
            Ok(Started::Session(
                ops::debug::debug_start(&host, &w, launch).await?,
                Some(Module { dir: module, ..Default::default() }),
                None,
            ))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(stop) = stop_android_run {
                    match &result {
                        Ok(Started::Session(id, ..)) if !this.ended.contains(id) => {
                            this.session_mut(*id).stop_run = Some(stop);
                        }
                        _ => stop(cx),
                    }
                }
                if let Ok(Started::Session(id, ..)) = &result
                    && !this.ended.contains(id)
                {
                    this.session_mut(*id).launch = process;
                }
                this.started(result, launched, cx);
            })
            .ok();
        })
        .detach();
    }

    /// A start that failed can leave the sessions its events announced: keep only what the host still has.
    pub(super) fn prune(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move { ops::debug::debug_sessions(&host, &w) });
        cx.spawn(async move |this, cx| {
            let Ok(live) = task.await else { return };
            this.update(cx, |this, cx| {
                let (kept, gone) =
                    std::mem::take(&mut this.sessions).into_iter().partition(|s| live.iter().any(|l| l.id == s.id));
                this.sessions = kept;
                gone.iter().for_each(|s: &Session| this.forget(s.id));
                if this.active.is_none_or(|a| !this.sessions.iter().any(|s| s.id == a)) {
                    this.active = this.sessions.first().map(|s| s.id);
                }
                let alive = this.is_live();
                this.breakpoints.update(cx, |b, cx| b.set_live(alive, cx));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Installs the debugger the last start missed; this is the only place that downloads anything.
    pub fn install_missing(&mut self, cx: &mut Context<Self>) {
        let Some(m) = self.missing.as_mut().filter(|m| m.can_install && !m.installing) else { return };
        let request = ide_core::RequestId::next();
        m.request = Some(request);
        m.installing = true;
        m.error = None;
        m.progress = Some("Starting\u{2026}".into());
        let name = m.tool.clone();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ide_tools::InstallEvent>();
        let task = self.backend.call(cx, move |host, w| async move {
            let channel = ops::Channel::new(move |e| {
                tx.unbounded_send(e).ok();
            });
            ops::tools::tools_install(&host, &w, name, request, channel).await.map(|_| ())
        });
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(event) = rx.next().await {
                let text = match event {
                    ide_tools::InstallEvent::Line { text } => text,
                    ide_tools::InstallEvent::Progress { message, .. } => message,
                };
                this.update(cx, |this, cx| {
                    if let Some(m) = this.missing.as_mut().filter(|m| m.request == Some(request)) {
                        m.progress = Some(text);
                    }
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.install_done(request, result.map_err(|e| e.message), cx)).ok();
        })
        .detach();
        cx.notify();
    }

    fn install_done(&mut self, request: ide_core::RequestId, result: Result<(), String>, cx: &mut Context<Self>) {
        // The user may have selected another configuration during the install.
        let Some(missing) = self.missing.as_mut().filter(|m| m.request == Some(request)) else { return };
        match result {
            Ok(()) => {
                let retry = missing.retry.take();
                let tool = missing.tool.clone();
                self.missing = None;
                if let Some(retry) = retry
                    && self.backend.host.project_root(&self.backend.window).is_ok_and(|p| p == retry.0)
                {
                    // Before-launch tasks ran on the first attempt.
                    self.start_after_steps(retry.1.clone(), None, cx);
                } else {
                    self.tell(Level::Info, format!("{tool} installed. Press Debug to start."), cx);
                }
            }
            Err(e) => {
                missing.request = None;
                missing.installing = false;
                missing.error = Some(e);
            }
        }
        cx.notify();
    }

    /// An install of js-debug that offered `retry` ends with `result`, without downloading anything.
    #[doc(hidden)]
    pub fn finish_install_for_test(
        &mut self,
        retry: (PathBuf, ide_run::RunConfig),
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        let request = ide_core::RequestId::next();
        self.missing = Some(Missing {
            tool: "js-debug".into(),
            title: String::new(),
            note: String::new(),
            can_install: true,
            installing: true,
            request: Some(request),
            retry: Some(Rc::new(retry)),
            progress: None,
            error: None,
        });
        self.install_done(request, result, cx);
    }
}

/// What to change when the system refused an attach: Yama's `ptrace_scope` on Linux (`scope`: the file's text),
/// Developer Mode on macOS.
pub(super) fn attach_hint(message: &str, scope: Option<&str>) -> &'static str {
    let m = message.to_lowercase();
    if !["not permitted", "ptrace", "permission", "denied"].iter().any(|w| m.contains(w)) {
        return "";
    }
    if cfg!(target_os = "macos") {
        return " Enable Developer Mode for debugging: sudo DevToolsSecurity -enable.";
    }
    match scope.map(str::trim) {
        Some(s) if s != "0" => {
            " The kernel allows tracing only child processes (/proc/sys/kernel/yama/ptrace_scope is not 0): \
             run sudo sysctl kernel.yama.ptrace_scope=0, or debug the program from the IDE."
        }
        _ => " The process may belong to another user.",
    }
}

/// The adapters the host can install; `lldb-dap` and the like come with the system.
pub(super) async fn missing_tool(host: &ide_host::Host, window: &str, name: &str) -> Option<ide_tools::ToolInfo> {
    if !matches!(name, "codelldb" | "debugpy" | "js-debug" | "delve" | "java-debug") {
        return None;
    }
    let list = ops::tools::tools_list(host, window, Some(vec![name.to_owned()])).await.ok()?;
    list.into_iter().find(|t| t.name == name && t.status == ide_tools::ToolStatus::Missing)
}

impl Missing {
    /// A Rust program debugged with lldb-dap because CodeLLDB is not installed: it works, but evaluates C.
    fn lldb_dap_instead(info: &ide_tools::ToolInfo) -> Self {
        Self {
            title: crate::app::locale::message(
                "Debugging with lldb-dap: {tool} is not installed",
                "tool",
                &info.display_name,
            ),
            note: "lldb-dap evaluates breakpoint conditions and watches as C, so Rust expressions such as \
                   `v.len()` are refused. Install it to use Rust expressions from the next session."
                .into(),
            ..Self::of(info)
        }
    }

    pub(super) fn of(info: &ide_tools::ToolInfo) -> Self {
        let how = match (info.can_install, &info.unavailable_reason, &info.install_hint) {
            (true, ..) => crate::app::locale::text("It can be installed from here.").to_string(),
            (false, reason, hint) => [reason.clone(), hint.as_ref().map(|h| format!("To get it: {h}"))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" "),
        };
        Self {
            tool: info.name.clone(),
            title: crate::app::locale::message("{tool} is not installed", "tool", &info.display_name),
            note: how,
            can_install: info.can_install,
            installing: false,
            request: None,
            retry: None,
            progress: None,
            error: None,
        }
    }
}

/// Handlers of the debug actions on the workspace root, each present only while it can run (so the
/// menu greys the rest). They run later, outside the workspace's own update, because the debugger
/// reads the workspace.
pub fn attach(mut root: Div, ws: &Workspace, cx: &Context<Workspace>) -> Div {
    let debugger = ws.debugger().clone();
    let (stopped, movable, live, rerunnable, can_stop) = {
        let d = debugger.read(cx);
        (d.is_stopped(), d.can_move(), d.is_live(), d.can_rerun(), d.can_stop(cx))
    };
    let (can_run, ..) = ws.run_state(cx);
    let editor = ws.active_editor(cx).is_some();
    macro_rules! on {
        ($cond:expr, $action:ty, $call:expr) => {
            if $cond {
                let debugger = debugger.clone();
                root = root.on_action(cx.listener(move |_, _: &$action, window, cx| {
                    let debugger = debugger.clone();
                    window.defer(cx, move |_, cx| debugger.update(cx, $call));
                }));
            }
        };
    }
    on!(editor, ToggleBreakpoint, |d, cx| d.toggle_at_cursor(cx));
    on!(editor, ToggleFieldWatchpoint, |d, cx| d.toggle_field_watchpoint(cx));
    let swift = ws.active_editor(cx).is_some_and(|v| v.read(cx).language.as_str() == "swift");
    on!(swift, ToggleMethodBreakpoint, |d, cx| d.toggle_method_breakpoint(cx));
    if ws.project().is_some() {
        let debugger = debugger.clone();
        root = root.on_action(cx.listener(move |_, _: &AttachToProcess, window, cx| {
            let debugger = debugger.clone();
            window.defer(cx, move |window, cx| {
                crate::debugger::attachdlg::open(debugger, window, cx);
            });
        }));
    }
    on!(can_run, StartDebug, |d, cx| d.start(cx));
    on!(movable, StepOver, |d, cx| d.step(StepKind::Over, cx));
    on!(movable, StepInto, |d, cx| d.step(StepKind::Into, cx));
    on!(movable, StepOut, |d, cx| d.step(StepKind::Out, cx));
    on!(movable, Resume, |d, cx| d.resume(cx));
    on!(live && !stopped, PauseDebug, |d, cx| d.pause(cx));
    on!(can_stop, StopDebug, |d, cx| d.stop(cx));
    on!(movable && editor, RunToCursor, |d, cx| d.run_to_cursor(cx));
    on!(movable && editor, SetNextStatement, |d, cx| d.set_next_statement(cx));
    on!(live, ReloadChangedClasses, |d, cx| d.reload_changed_classes(cx));
    on!(rerunnable, RerunDebug, |d, cx| d.rerun(cx));
    root = root.on_action(cx.listener({
        let debugger = debugger.clone();
        move |_, _: &ViewBreakpoints, window, cx| {
            let debugger = debugger.clone();
            window.defer(cx, move |window, cx| open_breakpoints(debugger, window, cx));
        }
    }));
    if stopped {
        let debugger = debugger.clone();
        root = root.on_action(cx.listener(move |_, _: &EvaluateDialog, window, cx| {
            let debugger = debugger.clone();
            window.defer(cx, move |window, cx| open_evaluate(debugger, None, window, cx));
        }));
    }
    if stopped && editor {
        let debugger = debugger.clone();
        root = root.on_action(cx.listener(move |_, _: &AddInlineWatch, window, cx| {
            let debugger = debugger.clone();
            window.defer(cx, move |window, cx| inline::add(debugger, window, cx));
        }));
    }
    on!(stopped, ShowExecutionPoint, |d, cx| d.show_execution_point(cx));
    root
}
