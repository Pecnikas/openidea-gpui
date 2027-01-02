//! The steps before a launch: builds, other configurations, and programs of the user.

use super::*;

impl Run {
    pub(super) fn supported(&self, config: &RunConfig, debug: bool, depth: usize) -> Result<(), String> {
        let name = &config.name;
        if depth > 8 {
            return Err(format!("The compound '{name}' includes itself."));
        }
        if let Some(step) = config.extras.before_launch.iter().find(|t| !STEPS.contains(&t.kind.as_str())) {
            return Err(format!(
                "The before launch step '{}' of '{name}' is not supported here yet; it was not started.",
                step.kind
            ));
        }
        let root = self.key.as_ref().map(|k| PathBuf::from(&k.0)).unwrap_or_default();
        // What a run needs is on the project's machine, which says so itself when something is missing.
        let elsewhere = self.backend.is_remote();
        if elsewhere && config.kind == "rustc" {
            let why = "'{name}' is compiled on this computer: it cannot run in a window on another machine.";
            return Err(crate::app::locale::message(why, "name", name));
        }
        rustc_found(config, || self.rustc().is_some())?;
        let has_sh = || elsewhere || runtypes::finds_sh(config, &root);
        if let Some(why) = runtypes::unavailable(config, debug, cfg!(windows), has_sh) {
            return Err(why.to_owned());
        }
        if !elsewhere && let Some(why) = runtypes::kotlin_unavailable(config, &root) {
            return Err(why);
        }
        let has_dx = || elsewhere || ide_dap::adapter::resolve_binary(&config.command, &root).is_some();
        if let Some(why) = runtypes::gpui_unavailable(config, &root, has_dx) {
            return Err(why);
        }
        if config.kind == "compound" {
            for id in &config.extras.compound {
                let member = self.configs.iter().find(|c| &c.id == id);
                member
                    .ok_or_else(|| format!("A configuration of '{name}' no longer exists."))
                    .and_then(|m| self.supported(m, debug, depth + 1))?;
            }
        }
        Ok(())
    }

    /// The before launch steps in order: a step that runs a process gets its own tab, the next one starts when it exits
    /// with 0, the first failure stops the launch.
    pub(super) fn steps(&mut self, config: RunConfig, at: usize, mut job: Job, cx: &mut Context<Self>) {
        if let Some(state) = &job.automatic
            && self.scheduled_tab(state).is_none_or(|i| self.tabs[i].exit.is_none())
        {
            return job.finish(self, false, cx);
        }
        let mut config = config;
        let compiles = config
            .extras
            .before_launch
            .iter()
            .any(|t| t.kind == "command" && runtypes::rustc_compiles(&config.extras.params, &t.target));
        if config.kind == "rustc" && compiles && job.rundir.is_none() {
            match runtypes::RunDir::create() {
                Ok(dir) => {
                    config.command = dir.binary(config.extras.params.get("file").map_or("", |f| f.trim()));
                    job.rundir = Some(dir);
                }
                Err(e) => {
                    let why = format!("Cannot create the output folder: {e}");
                    return self.step_failed(&config.name, "Rust Single File", &why, job, cx);
                }
            }
        }
        if config.kind == "cmake"
            && config.args.first().is_some_and(|a| a == "--install")
            && let Some(profile) = config.extras.params.get("cmakeProfile")
            && self.cmake_profile() != Some(profile.as_str())
        {
            return self.step_failed(
                &config.name,
                "CMake Install",
                &format!("Select the saved CMake profile '{profile}' before installing."),
                job,
                cx,
            );
        }
        // These start after Debug ran the steps.
        let debugger_ran_them = matches!(job.watch, Some(OutputWatch::Delve(_) | OutputWatch::Dotnet(..)));
        let Some(task) = config.extras.before_launch.get(at).filter(|_| !debugger_ran_them).cloned() else {
            return self.proceed(config, job, cx);
        };
        let root = self.key.as_ref().map(|k| k.0.clone()).unwrap_or_default();
        let label = step_label(&task, &self.configs);
        let target = task.target.clone();
        let sub = match task.kind.as_str() {
            "run" if self.configs.iter().any(|c| c.id == target && cmake::is_build(c)) => {
                let build = crate::exec::build::Job::Project {
                    kind: ide_build::compile::BuildKind::Build,
                    cmake: Some(target),
                };
                return self.build_step(config, at, build, label, job, cx);
            }
            "build" => {
                let cmake = Some(target).filter(|t| !t.is_empty());
                let build = crate::exec::build::Job::Project { kind: ide_build::compile::BuildKind::Build, cmake };
                return self.build_step(config, at, build, label, job, cx);
            }
            "dotnetBuild" => match dotnet_build(&config, &root, job.debug) {
                Some(build) => return self.build_step(config, at, build, label, job, cx),
                None => Err("Select a .NET project".to_owned()),
            },
            "run" => match self.configs.iter().find(|c| c.id == target).cloned() {
                _ if job.chain.contains(&target) => Err("The before launch tasks run in a cycle".to_owned()),
                Some(other) => Ok(other),
                None => Err(format!("Configuration '{target}' no longer exists")),
            },
            "command" if target.trim().is_empty() => Err("No command".to_owned()),
            "command" => {
                let line = match config.kind.as_str() {
                    "cc" => runtypes::cc_step(&config.extras.params, &target),
                    "rustc" => {
                        let rustc = self.rustc();
                        let file = config.extras.params.get("file").map_or("", |f| f.trim());
                        let out = job.rundir.as_ref().map(|d| d.binary(file)).unwrap_or_default();
                        runtypes::rustc_step(
                            &config.extras.params,
                            &target,
                            rustc.as_deref().and_then(|p| p.to_str()),
                            &out,
                        )
                    }
                    _ => target,
                };
                let mut step = step_config(&config, &line, &line, Vec::new(), config.cwd.clone());
                if config.kind == "kotlin-file" {
                    // kotlinc needs the configuration's PATH and the JAVA_HOME of the project JDK, here.
                    let local = crate::exec::targets::with_project_jdk(
                        config.clone(),
                        &self.backend.host,
                        &self.backend.window,
                    );
                    step.env = if local.extras.target.as_deref().is_none_or(str::is_empty) {
                        local.env
                    } else {
                        config.env.clone()
                    };
                }
                Ok(step)
            }
            kind @ ("maven" | "gradle") => {
                let dir = task.project_dir.as_deref().filter(|d| !d.is_empty()).map(|d| root.join(d));
                let dir = dir.unwrap_or(root.clone());
                let args = build_tool_args(kind, &target);
                if args.is_empty() {
                    Err("The build tool project is unavailable or the command line is empty".to_owned())
                } else {
                    let windows = cfg!(windows) && !self.backend.is_remote();
                    let program = before_launch_program(&dir, kind, windows, |path| self.backend.exists(path));
                    Ok(step_config(&config, &label, &program, args, Some(dir.into())))
                }
            }
            kind => Err(format!("Unknown before launch task '{kind}'")),
        };
        match sub {
            Err(why) => self.step_failed(&config.name, &label, &why, job, cx),
            Ok(sub) => {
                let (name, failed) = (config.name.clone(), sub.name.clone());
                let quiet = job.quiet;
                let chain = job.chain.clone();
                let done: Done = Box::new(move |this, ok, cx| {
                    if ok {
                        this.steps(config, at + 1, job, cx);
                    } else {
                        this.step_failed(&name, &label, &format!("'{failed}' failed"), job, cx);
                    }
                });
                self.start_job(sub, Job { quiet, chain, done: Some(done), step: true, ..Job::default() }, cx);
            }
        }
    }

    /// A before launch build in the Build tool window; the next step starts when it succeeds.
    fn build_step(
        &mut self,
        config: RunConfig,
        at: usize,
        build: crate::exec::build::Job,
        label: String,
        job: Job,
        cx: &mut Context<Self>,
    ) {
        let name = config.name.clone();
        let then = move |this: &mut Run, ok: bool, cx: &mut Context<Run>| {
            if ok {
                this.steps(config, at + 1, job, cx);
            } else {
                this.step_failed(&name, &label, "Build failed", job, cx);
            }
        };
        let run = cx.entity();
        let Ok(panel) = self.workspace.read_with(cx, |w, _| w.build().clone()) else { return };
        let then = move |ok: bool, cx: &mut Context<crate::exec::build::BuildPanel>| {
            cx.defer(move |cx| run.update(cx, |r, cx| then(r, ok, cx)))
        };
        panel.update(cx, |b, cx| b.run_job(build, Box::new(then), cx));
    }

    fn step_failed(&mut self, name: &str, label: &str, why: &str, job: Job, cx: &mut Context<Self>) {
        let text = format!("'{name}' was not started. Before launch: {label}: {why}");
        self.tell(text.clone(), cx);
        job.fail(self, text, cx);
    }

    /// Runs the before launch steps of `config`, then debugs it; `done` learns whether the steps succeeded.
    pub fn debug_after_steps(&mut self, config: RunConfig, done: Done, cx: &mut Context<Self>) {
        self.start_job(config, Job { debug: true, done: Some(done), ..Job::default() }, cx);
    }

    /// Runs the before launch steps of `config`, then `then` instead of the configuration itself.
    pub fn after_steps(
        &mut self,
        config: RunConfig,
        then: impl FnOnce(&mut Run, RunConfig, &mut Context<Run>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.start_job(config, Job { then: Some(Box::new(then)), ..Job::default() }, cx);
    }

    fn proceed(&mut self, config: RunConfig, mut job: Job, cx: &mut Context<Self>) {
        if let Some(then) = job.then.take() {
            then(self, config, cx);
            return job.finish(self, true, cx);
        }
        if job.debug {
            // The steps have run: the session starts without running them again.
            let rundir = job.rundir.take();
            if let Ok(debugger) = self.workspace.read_with(cx, |w, _| w.debugger().clone()) {
                cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_after_steps(config, rundir, cx)));
            }
            return job.finish(self, true, cx);
        }
        if is_local_dotnet(&config) {
            let task = self.backend.call_trusted(cx, move |host, w| async move {
                ops::run::run_dotnet_resolve(&host, &w, config, false).await
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| match result {
                    Ok(config) => this.ready(runtypes::dotnet_resolved(config), job, cx),
                    Err(e) => {
                        this.tell(e.message.clone(), cx);
                        job.fail(this, e.message, cx);
                    }
                })
                .ok();
            })
            .detach();
            return;
        }
        let classpath = crate::lang::jvm::java::javarun::needs_resolve(&config);
        let covered = job.coverage.is_some();
        // The classes of a JAR are read once the steps before the launch have built it.
        if !classpath && !(covered && config.kind == "jar-application") {
            return self.ready(config, job, cx);
        }
        let root = self.key.as_ref().map(|k| PathBuf::from(&k.0)).unwrap_or_default();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let config = match classpath {
                true => match crate::lang::jvm::java::javarun::resolve(&host, &w, &root, config).await? {
                    Ok(resolved) => resolved.config,
                    Err(why) => return Ok(Err(why)),
                },
                false => config,
            };
            if !covered {
                return Ok(Ok((config, None)));
            }
            use ide_coverage::CoveragePrepared;
            Ok(match ops::coverage::coverage_prepare(&host, &w, config).await {
                Ok(CoveragePrepared::Ready { launch, report, .. }) => Ok((*launch, Some(report))),
                Ok(CoveragePrepared::Unsupported { reason }) => Err(reason),
                Ok(CoveragePrepared::MissingTool { message, .. }) => Err(message),
                Err(e) => Err(e.message),
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok((config, report))) => {
                    if let Some(slot) = &job.coverage {
                        *slot.borrow_mut() = report;
                    }
                    this.ready(config, job, cx)
                }
                Ok(Err(why)) => {
                    this.tell(why.clone(), cx);
                    job.fail(this, why, cx);
                }
                Err(e) => {
                    let text = format!("Cannot resolve the classpath: {}", e.message);
                    this.tell(text.clone(), cx);
                    job.fail(this, text, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

const STEPS: [&str; 6] = ["build", "run", "command", "maven", "gradle", "dotnetBuild"];

fn step_label(task: &ide_run::BeforeLaunchTask, configs: &[RunConfig]) -> String {
    let name = |id: &str| configs.iter().find(|c| c.id == id).map_or(id.to_owned(), |c| c.name.clone());
    match task.kind.as_str() {
        "run" => format!("Run '{}'", name(&task.target)),
        "build" if !task.target.is_empty() => name(&task.target),
        "build" => "Build Project".to_owned(),
        "command" => format!("Run '{}'", task.target),
        "dotnetBuild" => "Build Project".to_owned(),
        "maven" => format!("Run Maven Goal: {}", task.target),
        "gradle" => format!("Run Gradle Task: {}", task.target),
        other => other.to_owned(),
    }
}

/// The Build window's part of a .NET configuration: `dotnet build` of its own project. The debugger starts the Debug output.
fn dotnet_build(config: &RunConfig, root: &Path, debug: bool) -> Option<crate::exec::build::Job> {
    let get = |key: &str| config.extras.params.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let mut options = Vec::new();
    if let Some(framework) = get("framework") {
        options.extend(["--framework".to_owned(), framework.to_owned()]);
    }
    if let Some(configuration) = if debug { Some("Debug") } else { get("configuration") } {
        options.extend(["--configuration".to_owned(), configuration.to_owned()]);
    }
    Some(crate::exec::build::Job::DotnetBuild { file: root.join(get("project")?), options })
}

/// A .NET project that runs on this machine: its launch profile is applied before it starts.
pub(crate) fn is_local_dotnet(config: &RunConfig) -> bool {
    config.kind == "dotnet"
        && config.extras.target.as_deref().is_none_or(str::is_empty)
        && config.extras.params.get("project").is_some_and(|p| !p.trim().is_empty())
}

/// The program of a Maven or Gradle step: the build's wrapper as `./mvnw` / `./gradlew` in `dir` (the
/// start maps it to the `.cmd` / `.bat` on Windows, so a WSL, SSH or container target gets the script),
/// else the tool on PATH. `exists` asks the project's machine, and `windows` says what that is.
pub(super) fn before_launch_program(dir: &Path, kind: &str, windows: bool, exists: impl Fn(&Path) -> bool) -> String {
    let name = if kind == "maven" { "mvnw" } else { "gradlew" };
    if exists(&dir.join(ide_core::process::wrapper_file(name, windows))) {
        format!("./{name}")
    } else {
        kind.replace("maven", "mvn")
    }
}

/// The arguments of a typed Maven or Gradle line: a leading `mvn`, `mvnw`, `mvnd` (the Maven Daemon) or `gradlew` is the
/// command, not a goal.
pub(super) fn build_tool_args(kind: &str, line: &str) -> Vec<String> {
    let mut args = split_args(line);
    // As typed: the split reads the backslash of `.\mvnw.cmd` as an escape.
    let command = line.split_whitespace().next().unwrap_or_default().trim_matches('"').to_lowercase();
    let local = command.strip_prefix("./").or_else(|| command.strip_prefix(".\\")).unwrap_or(&command);
    let is_command = if kind == "maven" {
        matches!(local, "mvn" | "mvn.cmd" | "mvnw" | "mvnw.cmd")
            || matches!(command.as_str(), "mvnd" | "mvnd.cmd" | "mvnd.exe" | "mvnd.sh")
    } else {
        matches!(local, "gradle" | "gradle.bat" | "gradlew" | "gradlew.bat")
    };
    if is_command {
        args.remove(0);
    }
    args
}

/// The process of a before launch step, named as the step.
fn step_config(
    of: &RunConfig,
    name: &str,
    command: &str,
    args: Vec<String>,
    cwd: Option<ide_core::IpcPath>,
) -> RunConfig {
    RunConfig {
        id: format!("before-launch:{}:{name}", of.id),
        name: name.to_owned(),
        kind: "shell".to_owned(),
        command: command.to_owned(),
        args,
        cwd,
        env: Default::default(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}
