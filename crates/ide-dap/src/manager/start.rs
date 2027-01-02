//! Starting a session: the adapter, the launch and its configuration.

use super::{DebugManager, INIT_TIMEOUT, REQUEST_TIMEOUT, SessionOwner};
use crate::adapter::{
    AdapterIo, AdapterSpec, attach, cargo, debugpy, js_debug, native, rust_formatters, swiftpm, unity,
};
use crate::debug_server::take_debug_server;
use crate::jvm::jvm_memory::JVM_MEMORY_ADAPTERS;
use crate::jvm::{hot_swap, jdwp, jvm_memory, kotlin, kotlin_lsp};
use crate::launch::{
    add_flutter_device, codelldb_language, is_flutter_project, launch_arguments, rdbg_command_line,
    substitute_free_port,
};
use crate::model::{LaunchConfig, Variable};
use crate::protocol::{exit_note, is_native, remove_live_capabilities, resolve_in, unsent};
use crate::session::Session;
use crate::session::connection::{Connection, DapError};
use crate::{RUST_CRATE, adapter, session};
use futures::future::join_all;
use ide_core::{DebugSessionId, IdeError, IdeResult, RunId};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// The process an `attach` names: `pid` for the LLDB adapters, `processId` (js-debug takes text too) for the others.
fn attach_pid(request: &str, arguments: &Value) -> Option<u32> {
    let pid = arguments.get("processId").or_else(|| arguments.get("pid")).filter(|_| request == "attach")?;
    pid.as_u64().and_then(|pid| u32::try_from(pid).ok()).or_else(|| pid.as_str()?.trim().parse().ok())
}

/// debugpy hands a subprocess (`subProcess: true`, forked or spawned) over as an `attach` whose
/// `connect` is its own client listener: the child session is another connection to the running
/// adapter, as VS Code makes it, not a new adapter that would take that port for a debug server.
fn subprocess_connection(configuration: &Value, spec: &AdapterSpec) -> Option<(AdapterSpec, u16)> {
    configuration.get("subProcessId")?;
    let connect = configuration.get("connect")?;
    let port = u16::try_from(connect.get("port")?.as_u64()?).ok()?;
    let mut spec = spec.clone();
    if let Some(host) = connect.get("host").and_then(Value::as_str) {
        let loopback = host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback());
        spec.server_host = (!loopback).then(|| host.to_owned());
    }
    Some((spec, port))
}

/// The name of a child session: the adapter's, or the parent's when it gives none. js-debug
/// names a browser page's session after the page the browser starts on, before the URL
/// loads (`about:blank`, or nothing in a new profile), which says nothing about what is debugged.
pub(crate) fn child_name(configuration: &Value, parent: &str) -> String {
    match configuration.get("name").and_then(Value::as_str) {
        Some(name) if !name.trim().is_empty() && name != "about:blank" => name.to_owned(),
        _ => parent.to_owned(),
    }
}

/// `extra_json` key naming the run whose JVM an attach debugs; IDE-side, never sent to the
/// adapter.
pub const RUN_LINK: &str = "__openideaRun";

pub(crate) const XCODE_ATTACH: &str = "__openideaXcodeAttach";

fn take_run_link(arguments: &mut Value) -> Option<RunId> {
    let run = arguments.as_object_mut()?.remove(RUN_LINK)?;
    serde_json::from_value(run).ok()
}

/// Says in java-analyzer's Debug console which enabled breakpoints of Java files it can't stop at:
/// a short program is over before their icons show it.
fn report_unsupported<'a>(s: &Session, kind: &str, enabled: impl Iterator<Item = (&'a str, Option<&'a str>)>) {
    if s.adapter != adapter::JAVA_ANALYZER {
        return;
    }
    let names: Vec<&str> =
        enabled.filter(|(_, path)| path.is_some_and(|p| p.ends_with(".java"))).map(|(name, _)| name).collect();
    if !names.is_empty() {
        let output = format!("{kind} are not supported by {}: {}\n", s.adapter, names.join(", "));
        s.emit(ide_core::event::DebugEvent::Output { category: "console".into(), output });
    }
}

/// A value that cannot be computed stays lazy, so the row can still be opened by hand.
pub(super) async fn resolve_lazy(session: &Session, variable: Variable) -> Variable {
    if !variable.lazy {
        return variable;
    }
    resolve_in(session, variable.clone()).await.unwrap_or(variable)
}

impl DebugManager {
    /// [`start_with_exception_classes`](Self::start_with_exception_classes), cancelling a pending
    /// pre-launch build, adapter launch or configuration when `cancel` is triggered.
    pub async fn start_with_cancel(
        &self,
        config: LaunchConfig,
        owner: SessionOwner,
        custom_command: impl FnOnce(&str) -> Option<String>,
        exception_classes: Option<Arc<dyn ide_jvm_inspect::ExceptionClassBreakpoints>>,
        cancel: ide_core::CancellationToken,
    ) -> IdeResult<DebugSessionId> {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        // Child sessions take their parent's owner, recording included.
        let sink = self.consoles.recording(&owner.key, owner.sink);
        let owner = SessionOwner { sink, ..owner };
        let mut arguments = launch_arguments(&config)?;
        if debugpy::listens(&config.adapter, &config.request, &arguments) {
            debugpy::require_free_port(&arguments).await?;
        }
        // An IDE-side marker (never sent to the adapter): the session is a Flutter
        // one regardless of what the working directory holds.
        let force_flutter =
            arguments.as_object_mut().and_then(|o| o.remove("__flutter")).and_then(|v| v.as_bool()).unwrap_or(false);
        // Also IDE-side: the program is a test file, which the Dart and Flutter adapters run with `--test`.
        let dart_test = arguments.as_object_mut().and_then(|o| o.remove("__dartTest")).is_some_and(|v| v == true);
        // Also IDE-side: the device to run on, should this turn out to be a Flutter session.
        let flutter_device = arguments.as_object_mut().and_then(|o| o.remove("__flutterDevice"));
        let cwd = config
            .cwd
            .clone()
            .map(Into::into)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| "/".into()));
        let dbg = adapter::find_config(&self.languages, &config.adapter)
            .ok_or_else(|| IdeError::unavailable(format!("unknown debug adapter `{}`", config.adapter)))?;
        if config.adapter == "js-debug" {
            adapter::set_browser_profile(&mut arguments, &cwd);
        }
        let mut spec = adapter::resolve(&dbg, cwd.clone());
        if config.adapter == kotlin::ADAPTER
            && let Some(home) = arguments
                .as_object_mut()
                .and_then(|o| o.remove("__adapterJavaHome"))
                .and_then(|v| v.as_str().map(str::to_owned))
        {
            spec.env.push(("JAVA_HOME".into(), home));
        }
        // Delve looks up Go before applying the debuggee's launch environment.
        if config.adapter == "delve" {
            spec.env.extend(config.env.iter().map(|(key, value)| (key.clone(), value.clone())));
            // The goroutines' pprof labels in their thread names, for the Goroutines tab.
            if let Some(o) = arguments.as_object_mut() {
                o.entry("showPprofLabels").or_insert_with(|| json!(["*"]));
            }
        }
        if config.adapter == "rdbg" {
            rdbg_command_line(&mut spec, &config, &cwd)?;
        }
        // Flutter: a project depending on the Flutter SDK needs `flutter debug_adapter`
        // (the Dart adapter cannot start a program importing `dart:ui`, and hot reload
        // is Flutter-only). Plain Dart projects keep the configured `dart`. Before
        // `custom_command`, which picks the Flutter SDK setting's `flutter`.
        if config.adapter == "dart" {
            let program = arguments.get("program").and_then(Value::as_str).map(Path::new);
            if force_flutter || is_flutter_project(&cwd, program) {
                if spec.command == "dart" {
                    spec.command = "flutter".into();
                }
                if let Some(device) = flutter_device {
                    add_flutter_device(&mut arguments, device);
                }
            }
            if dart_test {
                spec.args.push("--test".into());
            }
        }
        if let Some(command) = custom_command(&spec.command) {
            spec.command = command;
        }
        // The debugger of the run configuration's toolchain (a MinGW gdb), over every other choice.
        if let Some(command) = arguments
            .as_object_mut()
            .and_then(|o| o.remove(native::ADAPTER_COMMAND))
            .and_then(|v| v.as_str().map(str::to_owned))
        {
            spec.command = command;
            spec.pinned = None;
        }
        // debugpy: run the adapter with the debuggee's interpreter (venvs carry their own debugpy),
        // or with the launcher's when the debuggee runs through a manager (`uv run python`).
        if config.adapter == "debugpy" {
            let python = match (arguments.get("debugLauncherPython"), arguments.get("python")) {
                (Some(Value::String(p)), _) | (_, Some(Value::String(p))) => Some(p.clone()),
                (_, Some(Value::Array(a))) => a.first().and_then(Value::as_str).map(str::to_owned),
                _ => None,
            };
            if let Some(python) = python {
                spec.command = python;
            }
        }
        let id = DebugSessionId::next();
        let debug_server = take_debug_server(&mut arguments)?;
        if let Some(server) = &debug_server {
            spec.server_host = server.host.clone();
            spec.server_preamble = server.preamble.clone();
        }
        if config.adapter == "gdb" && config.request == "launch" && debug_server.is_none() {
            // GDB's DAP env replaces the entire inferior environment. Ordinary run overrides
            // instead belong on the adapter process, which the inferior inherits. Explicit
            // launch JSON keeps GDB's replacement semantics.
            let explicit_env = config.extra_json.as_deref().is_some_and(|extra| {
                serde_json::from_str::<Value>(extra).is_ok_and(|extra| extra.get("env").is_some())
            });
            if !explicit_env {
                spec.env.extend(config.env.iter().map(|(k, v)| (k.clone(), v.clone())));
                if let Some(arguments) = arguments.as_object_mut() {
                    arguments.remove("env");
                }
            }
        }
        if let Some(cargo) = arguments.as_object_mut().and_then(|o| o.remove("cargo")) {
            let cargo_args: Vec<String> = cargo
                .get("args")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_else(|| vec!["build".into()]);
            let filter = cargo::CargoFilter::from_json(cargo.get("filter"));
            let sink = owner.sink.clone();
            let say = move |line| {
                sink.emit(ide_core::IdeEvent::Debug {
                    session: id,
                    event: ide_core::event::DebugEvent::Output { category: "console".into(), output: line },
                });
            };
            let mut program = cargo::build(&cwd, &cargo_args, &config.env, &filter, &cancel, say.clone()).await?;
            if let Some(list) = cargo.get("nextestList").and_then(Value::as_array) {
                let list: Vec<String> = list.iter().filter_map(|a| a.as_str().map(str::to_owned)).collect();
                let selected = cargo::nextest_selection(&cwd, &list, &config.env, &cancel).await?;
                if !selected.others.is_empty() {
                    say(format!("The filter also selects tests of {}: not debugged\n", selected.others.join(", ")));
                }
                let uncaptured = config.args.iter().any(|a| a == "--nocapture");
                arguments["args"] = json!(
                    selected.args.into_iter().chain(uncaptured.then(|| "--nocapture".into())).collect::<Vec<String>>()
                );
                program = selected.program;
            }
            if let Some(krate) = cargo::crate_name(&program) {
                arguments[RUST_CRATE] = json!(krate);
            }
            arguments["program"] = json!(program);
            if config.adapter == "lldb-dap" {
                let toolchain = cargo_args.first().filter(|a| a.starts_with('+')).map(String::as_str);
                if let Some(mut load) = rust_formatters::init_commands(&cwd, toolchain, &config.env).await {
                    if let Some(Value::Array(own)) = arguments.get("initCommands") {
                        load.extend(own.iter().filter_map(|c| c.as_str().map(str::to_owned)));
                    }
                    arguments["initCommands"] = json!(load);
                }
            }
        }
        // A Rust program built outside Cargo: lldb-dap loads the toolchain's formatters for it too.
        if arguments.as_object_mut().and_then(|o| o.remove("rustFormatters")).is_some()
            && config.adapter == "lldb-dap"
            && let Some(mut load) = rust_formatters::init_commands(&cwd, None, &config.env).await
        {
            if let Some(Value::Array(own)) = arguments.get("initCommands") {
                load.extend(own.iter().filter_map(|c| c.as_str().map(str::to_owned)));
            }
            arguments["initCommands"] = json!(load);
        }
        if let Some(spm) = arguments.as_object_mut().and_then(|o| o.remove("swiftpm")) {
            let built = swiftpm::program(&cwd, &spm, &cancel).await?;
            swiftpm::apply(&mut arguments, &spm, &built);
            if config.adapter == "lldb-dap" {
                swiftpm::stop_at_the_source(&mut arguments);
            }
        }
        // Attach to a Node process started without `--inspect`: open its inspector first.
        if config.adapter == "js-debug" && config.request == "attach" && arguments.get("port").is_none() {
            let pid = arguments.get("processId").and_then(|p| match p {
                Value::String(s) => s.split(':').next().and_then(|p| p.trim().parse::<u32>().ok()),
                other => other.as_u64().and_then(|p| u32::try_from(p).ok()),
            });
            if let Some(pid) = pid {
                let port = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(IdeError::cancelled()),
                    port = attach::enable_node_inspector(pid) => port?,
                };
                if let Some(obj) = arguments.as_object_mut() {
                    obj.remove("processId");
                    obj.insert("port".into(), port.into());
                    obj.entry("address").or_insert_with(|| "127.0.0.1".into());
                }
            }
        }
        substitute_free_port(&mut arguments, &mut || adapter::free_port().map_err(IdeError::from))?;
        // VS Code passes the workspace folder: js-debug's default `outFiles` (where it looks
        // for compiled code of a TypeScript breakpoint before it loads) is relative to it.
        if config.adapter == "js-debug" && arguments.get("__workspaceFolder").is_none() {
            arguments["__workspaceFolder"] = json!(cwd);
        }
        // Godot compares `project` with its own (resolved) project path: `/tmp/game` is
        // rejected by an editor that opened `/private/tmp/game`.
        if config.adapter == "godot"
            && let Some(project) = arguments.get("project").and_then(Value::as_str)
            && let Ok(real) = std::fs::canonicalize(project)
        {
            arguments["project"] = json!(real);
        }
        if config.adapter == "codelldb" {
            if arguments.get("sourceLanguages").is_none() {
                arguments["sourceLanguages"] = json!([codelldb_language(&cwd, &arguments)]);
            }
            // The Debug Console and Evaluate Expression take expressions, as with every other
            // debugger; LLDB commands still run with a leading backtick.
            match arguments.get_mut("_adapterSettings") {
                None => arguments["_adapterSettings"] = json!({"consoleMode": "evaluate"}),
                Some(Value::Object(settings)) => {
                    settings.entry("consoleMode").or_insert_with(|| json!("evaluate"));
                }
                Some(_) => {}
            }
        }
        let port = debug_server.map(|s| s.port);
        self.start_session(
            id,
            owner,
            config.name,
            config.adapter,
            None,
            config.request,
            arguments,
            spec,
            port,
            exception_classes,
            cancel,
            None,
        )
        .await
    }

    /// Starts an `attach` session named `name` over `io`: a debugger reached without an
    /// adapter process, such as a notebook kernel's over its control channel
    /// ([`NOTEBOOK_ADAPTER`]). `arguments` is the `attach` request's. `notebook_cells`, the
    /// prefix of a notebook's cell URIs, gives the session that notebook's cell breakpoints.
    pub async fn start_over(
        &self,
        io: AdapterIo,
        name: String,
        adapter: String,
        arguments: Value,
        owner: SessionOwner,
        notebook_cells: Option<String>,
    ) -> IdeResult<DebugSessionId> {
        let spec = AdapterSpec {
            adapter: adapter.clone(),
            command: String::new(),
            args: Vec::new(),
            transport: adapter::Transport::Stdio,
            install_hint: None,
            cwd: PathBuf::new(),
            env: Vec::new(),
            server_host: None,
            server_preamble: None,
            connect: None,
            pinned: None,
            resolve_lazy_variables: false,
            shared: false,
        };
        let cancel = ide_core::CancellationToken::new();
        self.start_session(
            DebugSessionId::next(),
            owner,
            name,
            adapter,
            None,
            "attach".into(),
            arguments,
            spec,
            None,
            None,
            cancel,
            Some((io, notebook_cells)),
        )
        .await
    }

    /// `startDebugging` reverse request: a child session on the same adapter.
    pub(crate) async fn start_child(
        &self,
        parent: &Arc<Session>,
        request: String,
        configuration: Value,
    ) -> IdeResult<()> {
        let name = child_name(&configuration, &parent.name);
        let mut configuration = configuration;
        if let Some(obj) = configuration.as_object_mut() {
            obj.entry("request").or_insert_with(|| request.clone().into());
        }
        let (spec, port) = match parent.port {
            Some(port) => (parent.spec.clone(), Some(port)),
            None => match subprocess_connection(&configuration, &parent.spec) {
                Some((spec, port)) => (spec, Some(port)),
                None => (parent.spec.clone(), None),
            },
        };
        self.start_session(
            DebugSessionId::next(),
            parent.owner.clone(),
            name,
            parent.adapter.clone(),
            Some(parent.id),
            request,
            configuration,
            spec,
            port,
            None,
            ide_core::CancellationToken::new(),
            None,
        )
        .await
        .map(|_| ())
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_session(
        &self,
        id: DebugSessionId,
        owner: SessionOwner,
        name: String,
        adapter_name: String,
        parent: Option<DebugSessionId>,
        request: String,
        mut arguments: Value,
        mut spec: AdapterSpec,
        reuse_port: Option<u16>,
        exception_classes: Option<Arc<dyn ide_jvm_inspect::ExceptionClassBreakpoints>>,
        cancel: ide_core::CancellationToken,
        connected: Option<(AdapterIo, Option<String>)>,
    ) -> IdeResult<DebugSessionId> {
        if request != "launch" && request != "attach" {
            return Err(IdeError::invalid(format!("request must be `launch` or `attach`, got `{request}`")));
        }
        // Xcode Debug attaches to the app its run launched: a shared lldb-dap server keeps the
        // system libraries it parsed, so the next attach skips that (#6665 E7).
        let xcode_attach = arguments.as_object_mut().and_then(|args| args.remove(XCODE_ATTACH));
        spec.shared = xcode_attach == Some(Value::Bool(true))
            && adapter_name == "lldb-dap"
            && request == "attach"
            && arguments.get(RUN_LINK).is_some();
        // IDE-side (never sent to the adapter): the command line of a JVM the adapter launches, for the console.
        let launch_echo = arguments
            .as_object_mut()
            .and_then(|o| o.remove("__launchEcho"))
            .and_then(|v| v.as_str().map(str::to_owned));
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let (io, notebook_cells) = match connected {
            Some((io, cells)) => (io, cells),
            None => (
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(IdeError::cancelled()),
                    io = self.launcher.launch(spec.clone(), reuse_port) => io?,
                },
                None,
            ),
        };
        let launch_after_configuration = io.launch_after_configuration && request == "launch";
        let stderr = io.stderr.clone();
        let (conn, incoming) = {
            let stderr = stderr.clone();
            Connection::start_with_output(io.reader, io.writer, Box::new(move |line| adapter::push_line(&stderr, line)))
        };
        let rdbg_pid = (adapter_name == "rdbg" && request == "launch")
            .then(|| io.child.as_ref().and_then(tokio::process::Child::id))
            .flatten();
        let mut session = Session::new(id, owner, name, adapter_name, parent, request, conn, spec, io.port, io.child);
        session.exception_classes = exception_classes;
        session.notebook_cells = notebook_cells;
        session.run = take_run_link(&mut arguments);
        session.core_dump = session.adapter == "delve" && arguments.get("mode").is_some_and(|mode| mode == "core");
        session.rust_crate =
            arguments.as_object_mut().and_then(|o| o.remove(RUST_CRATE)).and_then(|v| v.as_str().map(str::to_owned));
        let session = Arc::new(session);
        if let Some(launch_type) = arguments.get("type").and_then(Value::as_str) {
            let _ = session.launch_type.set(launch_type.to_owned());
        }
        if let Some(pid) = attach_pid(&session.request, &arguments) {
            let _ = session.attach_pid.set(pid);
        }
        // rdbg execs the debuggee in its own process and sends no DAP process event.
        if let Some(pid) = rdbg_pid {
            session.debuggee_pid.store(i64::from(pid), Ordering::Release);
        }
        let cancelled = {
            let mut sessions = self.sessions.lock();
            if cancel.is_cancelled() {
                true
            } else {
                sessions.insert(id, session.clone());
                self.order.lock().push(id);
                false
            }
        };
        if cancelled {
            session.conn.close();
            session.kill_processes();
            return Err(IdeError::cancelled());
        }
        if let Some(mut output) = io.program_output {
            session.output_drained.send_replace(false);
            let session = session.clone();
            tokio::spawn(async move {
                while let Some((category, output)) = output.recv().await {
                    session.emit(ide_core::event::DebugEvent::Output { category: category.into(), output });
                }
                session.output_drained.send_replace(true);
            });
        }
        // Announced before the event loop runs, so it precedes every adapter event.
        session.emit(ide_core::event::DebugEvent::Started {
            name: session.name.clone(),
            adapter: session.adapter.clone(),
            parent,
        });
        if let Some(echo) = launch_echo {
            session
                .emit(ide_core::event::DebugEvent::Output { category: "console".into(), output: format!("{echo}\n") });
        }
        tokio::spawn(session::event_loop(self.me.clone(), session.clone(), incoming));

        if debugpy::listens(&session.adapter, &session.request, &arguments) {
            session.debugpy_version_unchecked.store(true, Ordering::Release);
        }
        enum ConfigOutcome {
            Done(IdeResult<()>),
            Stopped,
            Cancelled,
        }
        let configured = tokio::select! {
            biased;
            _ = session.startup_cancel.cancelled() => ConfigOutcome::Stopped,
            _ = cancel.cancelled() => ConfigOutcome::Cancelled,
            result = self.configure(&session, arguments, launch_after_configuration) => ConfigOutcome::Done(result),
        };
        match configured {
            ConfigOutcome::Done(Ok(())) => Ok(id),
            ConfigOutcome::Stopped => Err(IdeError::cancelled()),
            ConfigOutcome::Cancelled => {
                let _ = self.stop(id).await;
                Err(IdeError::cancelled())
            }
            ConfigOutcome::Done(Err(e)) => {
                let e = if session.conn.is_closed() {
                    let mut msg = format!("debug adapter `{}` exited during startup", session.adapter);
                    if cfg!(windows)
                        && let Some(note) = exit_note(&session).await
                    {
                        msg.push_str(&format!(" ({note})"));
                    }
                    let tail = stderr.lock().join("\n");
                    if !tail.is_empty() {
                        msg.push_str(":\n");
                        msg.push_str(&tail);
                    }
                    if let Some(hint) = &session.spec.install_hint {
                        msg.push('\n');
                        msg.push_str(hint);
                    }
                    IdeError::unavailable(msg)
                } else {
                    e
                };
                session.terminated.store(true, Ordering::Release);
                self.shutdown(&session, true).await;
                Err(e)
            }
        }
    }

    async fn configure(&self, s: &Arc<Session>, mut arguments: Value, launch_in_config: bool) -> IdeResult<()> {
        if s.adapter == kotlin::ADAPTER {
            let project = arguments
                .get("projectRoot")
                .and_then(Value::as_str)
                .map(PathBuf::from)
                .unwrap_or_else(|| s.spec.cwd.clone());
            // `sourceRoots` (an Android variant's source folders) replaces scanning the project.
            let roots: Option<Vec<PathBuf>> = arguments
                .get("sourceRoots")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(PathBuf::from).collect());
            let mirror = tokio::task::spawn_blocking(move || match roots {
                Some(roots) => kotlin::SourceMirror::for_source_roots(&project, &roots),
                None => kotlin::SourceMirror::create(&project),
            })
            .await
            .map_err(|e| IdeError::internal(e.to_string()))??;
            arguments["projectRoot"] = json!(mirror.root());
            *s.kotlin_mirror.lock() = Some(mirror);
        }
        if s.adapter == "java-debug"
            && let Some(dirs) = arguments.as_object_mut().and_then(|a| a.remove("outputDirs"))
        {
            let paths = |v: &Value| -> Vec<PathBuf> {
                v.as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect()
            };
            let class_paths = [paths(&arguments["classPaths"]), paths(&arguments["modulePaths"])].concat();
            hot_swap::record_launch(s, class_paths, paths(&dirs)).await;
        }
        let is_kotlin_lsp = s.adapter == kotlin_lsp::ADAPTER;
        let caps = s
            .conn
            .request_timeout(
                "initialize",
                json!({
                    "clientID": "openidea",
                    "clientName": "OpenIDEA",
                    "adapterID": if is_kotlin_lsp { kotlin_lsp::DAP_ADAPTER_ID } else { s.adapter.as_str() },
                    "locale": "en",
                    "linesStartAt1": true,
                    "columnsStartAt1": true,
                    "pathFormat": "path",
                    "supportsVariableType": true,
                    "supportsVariablePaging": false,
                    "supportsRunInTerminalRequest": true,
                    "supportsStartDebuggingRequest": true,
                    "supportsProgressReporting": true,
                    // kotlin-lsp sends `invalidated` either way.
                    "supportsInvalidatedEvent": is_kotlin_lsp,
                    "supportsMemoryReferences": true,
                    "supportsArgsCanBeInterpretedByShell": false,
                }),
                INIT_TIMEOUT,
            )
            .await?;
        let mut caps = if caps.is_object() { caps } else { json!({}) };
        if s.core_dump {
            remove_live_capabilities(&mut caps);
        }
        *s.caps.lock() = caps;

        if s.adapter == adapter::JAVA_ANALYZER && s.request == "launch" {
            session::shorten_java_analyzer_classpath(s, &mut arguments)?;
        }
        // The Kotlin adapters ignore the resolved classpath and project runtime on launch.
        let request = if kotlin::is_kotlin(&s.adapter) && s.request == "launch" {
            session::start_kotlin_debuggee(s, &mut arguments).await?;
            "attach"
        } else {
            &s.request
        };
        // Both blocks below run before the Kotlin link replaces the JVM's address with its own.
        if request == "attach"
            && let Some(target) = jvm_memory::attach_target(&arguments)
        {
            let _ = s.attach_target.set(target);
        }
        if cfg!(unix)
            && s.request == "attach"
            && JVM_MEMORY_ADAPTERS.contains(&s.adapter.as_str())
            && let Some(port) = jvm_memory::local_jdwp_port(&arguments)
        {
            match jdwp::relayed_jvm(port) {
                Some(jdwp::RelayedJvm::Remote) => s.listen_relay.store(true, Ordering::Release),
                Some(jdwp::RelayedJvm::Local { port, pid }) => {
                    let _ = s.jdwp_port.set(port);
                    s.jvm_pid.store(pid.map_or(0, i64::from), Ordering::Release);
                }
                None => {
                    let finder = self.jvm_finder.lock().clone();
                    jvm_memory::find_attached_jvm(s, port, finder).await;
                }
            }
        }
        if kotlin::is_kotlin(&s.adapter) {
            let host = arguments
                .get("hostName")
                .and_then(Value::as_str)
                .ok_or_else(|| IdeError::invalid("Missing Kotlin JDWP host"))?
                .to_owned();
            let port = arguments
                .get("port")
                .and_then(Value::as_u64)
                .and_then(|p| u16::try_from(p).ok())
                .filter(|p| *p != 0)
                .ok_or_else(|| IdeError::invalid("Invalid Kotlin JDWP port"))?;
            let (link, port) = ide_jdwp::JdwpLink::start(host, port, kotlin::link_options(&s.adapter)).await?;
            *s.jvm_inspector.lock() = Some(Arc::new(ide_jdwp::LinkInspector::new(link.clone())));
            if s.adapter == kotlin::ADAPTER {
                s.kotlin.install(Arc::new(ide_jdwp::LinkInspector::new(link.clone())));
            }
            jvm_memory::watch_link(s, &link);
            *s.jdwp_link.lock() = Some(link);
            arguments["hostName"] = json!("127.0.0.1");
            arguments["port"] = json!(port);
        }
        s.jvm_located.send_replace(true);
        // Launch/attach may wait for a slow runtime or a remote target. Let the adapter report
        // failure; Stop cancels configuration and a closed connection fails the pending reply.
        // Many adapters answer only after `configurationDone`, so don't wait for the reply yet.
        // GDB 15 is the exception: its `launch` starts the program itself (14 runs at
        // `configurationDone`, 16+ defers the launch there), so its launch waits below.
        let mut launch = if launch_in_config {
            None
        } else {
            let reply = s.conn.send_request(request, arguments.clone()).await?;
            Some(Box::pin(async move { reply.await.unwrap_or(Err(DapError::Closed)) }))
        };
        let mut initialized = s.initialized.subscribe();
        let mut launch_result = None;
        let got_initialized = match launch.as_mut() {
            Some(launch) => tokio::select! {
                r = initialized.wait_for(|v| *v) => { r.map_err(|_| DapError::Closed)?; true }
                r = launch => {
                    r?;
                    launch_result = Some(());
                    false
                }
            },
            None => {
                initialized.wait_for(|v| *v).await.map_err(|_| DapError::Closed)?;
                true
            }
        };
        if !got_initialized {
            // Launched before `initialized`; give the adapter a moment to send it.
            let _ = tokio::time::timeout(INIT_TIMEOUT, initialized.wait_for(|v| *v)).await;
        }

        if s.adapter == "unity" {
            if launch_result.is_none()
                && let Some(launch) = launch.as_mut()
            {
                launch.await?;
                launch_result = Some(());
            }
            unity::wait_for_threads(s).await?;
        }

        // A fresh adapter has no breakpoints, so a file with none enabled needs no request; the
        // others go out together, as VS Code sends them, instead of one round trip per file.
        let (files, idle): (Vec<_>, Vec<_>) = self
            .breakpoints
            .lock()
            .get(&s.owner.key)
            .map(|b| b.lines.iter().map(|(p, b)| (p.clone(), b.clone())).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .filter(|(path, _)| s.takes(path))
            .partition(|(_, b)| b.iter().any(|b| b.enabled));
        let sent = join_all(files.iter().map(|(path, bps)| s.send_breakpoints(path, bps, None))).await;
        // Breakpoint states follow the owner's first session that has breakpoints.
        let first = self.live_sessions().into_iter().find(|f| f.owner.key == s.owner.key && !f.core_dump).map(|f| f.id)
            == Some(s.id);
        let idle = idle.into_iter().map(|(path, bps)| (path, Ok(unsent(&bps))));
        for (path, result) in files.into_iter().map(|(path, _)| path).zip(sent).chain(idle) {
            match result {
                Ok(states) => {
                    if first {
                        self.states.lock().insert(path.clone(), states);
                        s.emit(ide_core::event::DebugEvent::BreakpointsChanged { path: path.into() });
                    }
                }
                Err(e) if s.adapter == kotlin::ADAPTER => return Err(e.into()),
                Err(e) => tracing::debug!("setBreakpoints for {} failed: {e}", path.display()),
            }
        }
        let functions = self.function_breakpoints(&s.owner.key);
        if !s.supports("supportsFunctionBreakpoints") {
            let enabled = functions.iter().filter(|b| b.enabled).map(|b| (b.name.as_str(), b.path.as_deref()));
            report_unsupported(s, "Method breakpoints", enabled);
        } else if !functions.is_empty()
            && let Err(e) = s.send_function_breakpoints(&functions).await
        {
            tracing::debug!("setFunctionBreakpoints failed: {e}");
        }
        let data = self.data_breakpoints(&s.owner.key);
        if !s.supports("supportsDataBreakpoints") {
            let enabled = data.iter().filter(|b| b.enabled).map(|b| (b.data_id.as_str(), b.path.as_deref()));
            report_unsupported(s, "Field watchpoints", enabled);
        } else if !data.is_empty()
            && let Err(e) = s.send_data_breakpoints(&data).await
        {
            tracing::debug!("setDataBreakpoints failed: {e}");
        }
        let has_filters = s.caps.lock().get("exceptionBreakpointFilters").and_then(Value::as_array).is_some();
        {
            let _turn = s.exception_turn.lock().await;
            s.exceptions_sent.store(true, Ordering::Release);
            if has_filters {
                let _ = self.send_exception_breakpoints(s).await;
            }
            self.arm_exception_classes(s, false).await;
        }
        if s.supports("supportsConfigurationDoneRequest") {
            if s.adapter == kotlin::ADAPTER {
                drop(s.conn.send_request("configurationDone", json!({})).await?);
            } else if is_native(&s.adapter) {
                // They answer once the program's modules are loaded, about a minute for Unreal: no
                // time limit, as for the launch. After a failed launch the answer may never come.
                let done = s.conn.request("configurationDone", Value::Null);
                tokio::pin!(done);
                match launch.as_mut().filter(|_| launch_result.is_none()) {
                    Some(launch) => tokio::select! {
                        r = &mut done => { r?; }
                        r = launch => {
                            r?;
                            launch_result = Some(());
                            done.await?;
                        }
                    },
                    None => {
                        done.await?;
                    }
                }
            } else {
                s.conn.request_timeout("configurationDone", Value::Null, REQUEST_TIMEOUT).await?;
            }
        }
        s.configured.store(true, Ordering::Release);
        match launch.as_mut() {
            Some(launch) => {
                if launch_result.is_none() {
                    launch.await?;
                }
            }
            None => {
                // GDB 15: the breakpoints are in, so its `run` cannot miss them.
                let reply = s.conn.send_request(request, arguments).await?;
                reply.await.unwrap_or(Err(DapError::Closed))?;
            }
        }
        s.launched.send_replace(true);
        // A page reports its requests from here on. This is the earliest js-debug takes the
        // request (before its answer to `launch` the page has no adapter and the request is
        // never answered), and the page is already loading: its document and first scripts
        // are not in the list.
        if js_debug::is_page(s) {
            let answer = s.conn.send_request("enableNetworking", js_debug::networking_arguments()).await?;
            let session = s.clone();
            // Not waited for here: the page runs on. A refusal is told to the Network view,
            // which would otherwise wait for requests that never come.
            tokio::spawn(async move {
                if matches!(answer.await, Ok(Err(_))) {
                    session.emit(ide_core::event::DebugEvent::JsNetworkUnavailable);
                }
            });
        }
        if let Some(link) = s.jdwp_link.lock().as_ref() {
            link.release();
        }
        if s.adapter == "unity" {
            unity::settle_startup(s).await;
            s.emit(ide_core::event::DebugEvent::Initialized);
        }
        Ok(())
    }
}
