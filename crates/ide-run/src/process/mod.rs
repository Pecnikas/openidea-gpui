//! Process lifecycle for run configurations: spawn (on pipes, or on a pseudo-terminal
//! for "Emulate terminal in output console"), stream output, stdin, stop.

mod environment;
mod exit;
mod invocation;
mod output;
mod pump;
mod stop;
#[cfg(test)]
mod tests;
mod utf8;
#[cfg(windows)]
pub(crate) mod windows_console;
pub mod wrap;

use crate::reports::junit::{ReportSnapshot, TestCaseReport};
use crate::{OutputChunk, RunAttach, RunConfig, RunInfo};
use environment::{apply_env, launch_env};
pub(crate) use environment::{configure_environment, configured_env, env_file_vars, inherited_env, resolved_env};
use exit::Exit;
use ide_core::pty::native_pty_system;
use ide_core::{IdeError, IdeResult, RunId, SharedSink};
use invocation::{
    Invocation, TempFile, invocation, invocation_in, match_console_encoding, sh_for_unexecutable, shorten_java,
    tee_output,
};
use output::{Msg, OutputFn, RunOutputState, Stream, input_writer, output_queue, pty_size, spawn_reader};
use parking_lot::Mutex;
use portable_pty::{CommandBuilder, MasterPty};
use pump::{run_followup, spawn_pump};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;
pub use stop::DirectStop;
#[cfg(unix)]
use stop::deliver_interrupt;
use stop::{StopCommand, StopKind, add_raw_args, current_group_alive, kill_tree, run_stop_command};
use utf8::OutputDecoder;

/// Finished runs kept for [`ProcessManager::list`].
const MAX_FINISHED: usize = 20;

/// PTY size until the console reports its own.
const DEFAULT_PTY: (u16, u16) = (120, 30);

/// Environment of a launched process: the inherited one (unless cleared) plus `vars`.
#[derive(Clone, Debug, Default)]
struct LaunchEnv {
    clear: bool,
    vars: BTreeMap<String, String>,
}

struct Entry {
    project_root: PathBuf,
    test_reports: Option<Arc<ReportSnapshot>>,
    id: RunId,
    config: RunConfig,
    config_id: String,
    name: String,
    pid: Mutex<Option<u32>>,
    stdin: Mutex<Option<ide_core::input::InputWriter>>,
    /// The PTY master of a terminal-emulated run (resize; dropped on exit).
    pty: Option<Mutex<Option<Box<dyn MasterPty + Send>>>>,
    /// The Windows job over the launch: everything it starts joins the job, so a Stop
    /// reaches the tree even when the launcher exited first (and took the tracked pid's
    /// meaning along). `None` when the assignment failed; the kill then falls back to
    /// `taskkill /T /F` from the pid.
    #[cfg(windows)]
    job: Option<ide_core::process::Job>,
    stop: Option<StopCommand>,
    output: Mutex<RunOutputState>,
    sink: Mutex<SharedSink>,
    exited: AtomicBool,
    code: Mutex<Option<i32>>,
    stopping: AtomicBool,
    stop_done: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    #[cfg(unix)]
    daemon_app: DaemonApp,
}

/// The application a Gradle daemon forked for a run. It is outside the run's process group, which
/// holds only the Gradle client.
#[cfg(unix)]
#[derive(Default)]
struct DaemonApp {
    /// Found when the run is stopped.
    jvm: Mutex<Option<ide_jvm_attach::DaemonJvm>>,
    /// A second Stop or a kill came: the run no longer waits for `jvm`.
    forced: AtomicBool,
    /// Another run of the configuration was active beside this one: the token names both.
    shares_token: AtomicBool,
}

impl Entry {
    // Register before spawning: the main process can exit before the stop thread starts.
    // Dropping the sender also releases the waiter on early return or spawn failure.
    fn begin_stop(&self) -> (bool, Option<std::sync::mpsc::Sender<()>>) {
        let mut done = self.stop_done.lock();
        let already_stopping = self.stopping.swap(true, Ordering::AcqRel);
        let guard = (!already_stopping && self.stop.is_some()).then(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            *done = Some(rx);
            tx
        });
        (already_stopping, guard)
    }

    #[cfg(unix)]
    fn waits_for_daemon_app(&self) -> bool {
        !self.daemon_app.forced.load(Ordering::Acquire)
            && self.daemon_app.jvm.lock().as_ref().is_some_and(|jvm| jvm.is_running())
    }

    fn stop_waiting_for_daemon_app(&self) {
        #[cfg(unix)]
        self.daemon_app.forced.store(true, Ordering::Release);
    }

    /// Set for a run delegated to a Gradle daemon; the same for every run of the configuration.
    #[cfg(unix)]
    fn run_token(&self) -> Option<&str> {
        self.config.args.iter().find_map(|arg| arg.strip_prefix(ide_jvm_attach::RUN_TOKEN_PROPERTY))
    }

    fn emit_output(&self, chunk: OutputChunk) {
        self.output.lock().emit(chunk);
    }

    fn info(&self) -> RunInfo {
        RunInfo {
            id: self.id,
            config_id: self.config_id.clone(),
            name: self.name.clone(),
            pid: *self.pid.lock(),
            running: !self.exited.load(Ordering::Acquire),
            pty: self.pty.is_some(),
        }
    }
}

/// The selected Python executable and the conda environment to activate for it.
#[derive(Clone, Debug)]
pub struct CondaEnvironment {
    pub interpreter: PathBuf,
    pub prefix: PathBuf,
}

/// Environment variables with a secret; their values are never printed.
#[derive(Clone, Default)]
pub struct SecretEnv(pub BTreeMap<String, String>);

impl std::fmt::Debug for SecretEnv {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// Per-start options taken from settings.
#[derive(Clone, Debug, Default)]
pub struct StartOptions {
    /// Output encoding label (`UTF-8`, `GBK`, `windows-1252`…); `None` = UTF-8.
    pub encoding: Option<String>,
    /// Project content and source roots added to Python launch environments.
    pub python_paths: Vec<PathBuf>,
    /// Where the Ruby test reporter is installed (see [`crate::ruby_reporter`]); Ruby test runs load it.
    pub ruby_reporter: Option<PathBuf>,
    /// Python and R hooks for the Plots tool window (see [`crate::plots`]).
    pub plots: Option<crate::scripting::plots::Plots>,
    /// JUnit XML snapshot captured before this test run starts.
    pub junit_report_snapshot: Option<Arc<ReportSnapshot>>,
    /// The conda environment of a Python run's interpreter, activated for the run.
    pub conda: Option<CondaEnvironment>,
    /// Shell-free stop command (argv) authorized by the host (used for plugin-owned configs).
    pub direct_stop: Option<DirectStop>,
    /// Set by `ide-host` after authorizing a plugin-owned run configuration.
    pub plugin_authorized: bool,
    /// Variables for the process alone: they are in no configuration, list or message.
    pub secret_env: SecretEnv,
}

/// Owns the run process trees and kills any remaining processes on drop.
#[derive(Default)]
pub struct ProcessManager {
    runs: Mutex<BTreeMap<RunId, Arc<Entry>>>,
}

/// Where the programs that configurations start by name say how to install them.
const INSTALL_PAGES: &[(&str, &str)] = &[
    ("bun", "https://bun.sh/docs/installation"),
    ("cargo", "https://rustup.rs"),
    ("dart", "https://dart.dev/get-dart"),
    ("deno", "https://docs.deno.com/runtime/getting_started/installation/"),
    ("docker", "https://docs.docker.com/get-started/get-docker/"),
    ("flutter", "https://docs.flutter.dev/get-started"),
    ("go", "https://go.dev/doc/install"),
    ("gradle", "https://gradle.org/install/"),
    ("just", "https://just.systems/man/en/packages.html"),
    ("mvn", "https://maven.apache.org/install.html"),
    ("node", "https://nodejs.org/en/download"),
    ("npm", "https://nodejs.org/en/download"),
    ("npx", "https://nodejs.org/en/download"),
    ("poetry", "https://python-poetry.org/docs/#installation"),
    ("terraform", "https://developer.hashicorp.com/terraform/install"),
    ("uv", "https://docs.astral.sh/uv/getting-started/installation/"),
];

fn not_found(command: &str) -> IdeError {
    let page = INSTALL_PAGES.iter().find(|(name, _)| *name == command);
    IdeError::unavailable(match page {
        Some((_, page)) => format!("command not found: {command}. How to install it: {page}"),
        None => format!("command not found: {command}"),
    })
}

fn resolve_cwd(root: &Path, cwd: Option<&Path>) -> PathBuf {
    match cwd {
        Some(c) if c.is_absolute() => c.to_path_buf(),
        Some(c) if !c.as_os_str().is_empty() => root.join(c),
        _ => root.to_path_buf(),
    }
}

impl ProcessManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a run; its `IdeEvent::RunExited` goes to `sink` (the starter's) only.
    pub fn start(
        &self,
        root: &Path,
        config: &RunConfig,
        options: &StartOptions,
        sink: SharedSink,
        on_output: Box<dyn Fn(OutputChunk) + Send + Sync>,
    ) -> IdeResult<RunInfo> {
        if config.command.trim().is_empty() {
            return Err(IdeError::invalid("run configuration has no command"));
        }
        let approved = if crate::config::external::is_plugin_owned(config) {
            if options.plugin_authorized {
                None
            } else if config.detected && config.id.starts_with(crate::config::external::EXTERNAL_PREFIX) {
                if config.extras.stop_command.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                    return Err(IdeError::new(
                        ide_core::error::ErrorKind::PermissionDenied,
                        "plugin stop commands must be authorized by the plugin host",
                    ));
                }
                match crate::config::external::approved(config) {
                    Some(Ok(c)) => Some(c),
                    Some(Err(e)) => return Err(IdeError::new(ide_core::error::ErrorKind::PermissionDenied, e)),
                    None => None,
                }
            } else {
                return Err(IdeError::new(
                    ide_core::error::ErrorKind::PermissionDenied,
                    "plugin run configurations must be authorized by the plugin host",
                ));
            }
        } else {
            None
        };
        let config = approved.as_ref().unwrap_or(config);
        let plan = crate::go::plan(root, config)?;
        let followup = plan.as_ref().and_then(|p| p.run.as_ref()).map(|run| {
            let cwd = resolve_cwd(root, run.cwd.as_deref());
            (run.clone(), cwd)
        });
        let config = plan.as_ref().map_or(config, |p| &p.build);
        let cwd = resolve_cwd(root, config.cwd.as_deref());
        if !cwd.is_dir() {
            return Err(IdeError::not_found(format!("working directory does not exist: {}", cwd.display())));
        }
        crate::detect::cmake::prepare(config, &cwd)?;
        let extras = &config.extras;
        if extras.emulate_terminal && extras.stdin_file.is_some() {
            return Err(IdeError::invalid("input cannot be redirected from a file when emulating a terminal"));
        }
        let mut env = launch_env(root, config)?;
        env.vars.extend(options.secret_env.0.clone());
        let python = crate::is_python_kind(&config.kind);
        let conda = options.conda.as_ref().filter(|_| python);
        if python {
            crate::scripting::python_path::extend(&mut env.vars, &options.python_paths, !env.clear)?;
            if let Some(conda) = conda {
                let user_set = |key: &str| config.env.contains_key(key);
                crate::scripting::python_path::activate_conda(&mut env.vars, &conda.prefix, !env.clear, user_set)?;
            }
        }
        if let Some(plots) = &options.plots {
            let inherit_in = (!env.clear).then_some(cwd.as_path());
            if crate::is_python_kind(&config.kind) {
                crate::scripting::plots::add(&mut env.vars, plots, inherit_in)?;
            } else if config.kind == "r" {
                crate::scripting::plots::add_r(&mut env.vars, plots, inherit_in);
            }
        }
        if let Some(dir) = options.ruby_reporter.as_deref().filter(|_| crate::scripting::ruby_reporter::applies(config))
        {
            crate::scripting::ruby_preload::add(
                &mut env.vars,
                dir,
                crate::scripting::ruby_reporter::FEATURE,
                !env.clear,
            );
            env.vars.insert("OPENIDEA_TEST_REPORT".into(), "1".into());
        }
        let mut inv = if let Some(conda) = conda {
            let search = env.vars.get("PATH").map(OsStr::new);
            invocation_in(config, &cwd, search, Some(&conda.interpreter))
        } else {
            invocation(config, &cwd)
        };
        if (options.plugin_authorized || approved.is_some()) && inv.shell {
            return Err(IdeError::invalid("plugin run configurations must launch an executable directly"));
        }
        let on_output: OutputFn = Arc::from(on_output);
        let on_output = match extras.output_file.as_deref() {
            Some(file) => tee_output(&resolve_cwd(root, Some(Path::new(file))), on_output)?,
            None => on_output,
        };
        let stop = if let Some(direct) = options.direct_stop.clone() {
            Some(StopCommand { kind: StopKind::Direct(direct), cwd: cwd.clone(), env: env.clone() })
        } else {
            extras.stop_command.as_deref().map(str::trim).filter(|l| !l.is_empty()).map(|line| StopCommand {
                kind: StopKind::Shell(line.to_owned()),
                cwd: cwd.clone(),
                env: env.clone(),
            })
        };
        // A terminal re-encodes output itself; pipes carry the process's bytes as they are.
        let notice =
            if extras.emulate_terminal { None } else { match_console_encoding(&mut inv, &mut env, config, options) };
        let temp = shorten_java(&mut inv, config, &cwd)?;
        sh_for_unexecutable(&mut inv);
        if extras.emulate_terminal && followup.is_some() {
            return Err(IdeError::invalid("Go build and run requires the output console"));
        }
        if extras.emulate_terminal {
            return self.start_pty(root, config, &inv, &cwd, &env, stop, options, sink, on_output, temp);
        }

        let mut cmd = Command::new(&inv.program);
        if inv.raw_args {
            add_raw_args(&mut cmd, &inv.args);
        } else {
            cmd.args(&inv.args);
        }
        cmd.current_dir(&cwd).stdout(Stdio::piped()).stderr(Stdio::piped());
        let redirected = match extras.stdin_file.as_deref() {
            Some(file) => {
                let path = resolve_cwd(root, Some(Path::new(file)));
                let f = std::fs::File::open(&path)
                    .map_err(|e| IdeError::not_found(format!("cannot redirect input from {}: {e}", path.display())))?;
                cmd.stdin(Stdio::from(f));
                true
            }
            None => {
                cmd.stdin(Stdio::piped());
                false
            }
        };
        apply_env(&mut cmd, &env);
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
            deliver_interrupt(&mut cmd);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // A private hidden console isolates Ctrl+C. CREATE_NEW_PROCESS_GROUP
            // would disable Ctrl+C in the child and its descendants.
            cmd.creation_flags(ide_core::process::CREATE_NO_WINDOW);
            windows_console::let_children_be_interrupted();
        }

        let test_reports = options.junit_report_snapshot.clone();
        let mut child = cmd.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => not_found(&config.command),
            _ => IdeError::from(e),
        })?;
        // The job follows the launch's tree kernel-side; Stop reaches what the launcher
        // started even after the launcher itself is gone.
        #[cfg(windows)]
        let job = ide_core::process::Job::for_child(&child);

        let id = RunId::next();
        let stdin = (|| -> std::io::Result<_> {
            Ok(match child.stdin.take() {
                Some(pipe) if !redirected => {
                    #[cfg(unix)]
                    let wait_writable = {
                        use std::os::fd::AsRawFd;
                        ide_core::input::nonblocking(pipe.as_raw_fd())?
                    };
                    Some(input_writer(
                        id,
                        Box::new(pipe),
                        #[cfg(unix)]
                        wait_writable,
                    )?)
                }
                _ => None,
            })
        })()
        .inspect_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
        })?;
        let entry = Arc::new(Entry {
            project_root: root.to_path_buf(),
            id,
            test_reports,
            config: config.clone(),
            config_id: config.id.clone(),
            name: config.name.clone(),
            pid: Mutex::new(Some(child.id())),
            stdin: Mutex::new(stdin),
            pty: None,
            #[cfg(windows)]
            job,
            stop,
            output: Mutex::new(RunOutputState::new(on_output)),
            sink: Mutex::new(sink),
            exited: AtomicBool::new(false),
            code: Mutex::new(None),
            stopping: AtomicBool::new(false),
            stop_done: Mutex::new(None),
            #[cfg(unix)]
            daemon_app: DaemonApp::default(),
        });
        self.register(entry.clone());

        entry.emit_output(OutputChunk::System { text: format!("{}\n", inv.display) });

        let (tx, rx) = output_queue();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let result = (|| -> std::io::Result<()> {
            if let Some(out) = stdout {
                spawn_reader(
                    id,
                    Stream::Stdout,
                    out,
                    tx.clone(),
                    #[cfg(unix)]
                    None,
                )?;
            }
            if let Some(err) = stderr {
                spawn_reader(
                    id,
                    Stream::Stderr,
                    err,
                    tx.clone(),
                    #[cfg(unix)]
                    None,
                )?;
            }
            let decoder = || OutputDecoder::for_pipes(options.encoding.as_deref());
            spawn_pump(rx, entry.clone(), [decoder(), decoder()], notice)?;
            Ok(())
        })();
        if let Err(e) = result {
            let _ = child.kill();
            let _ = child.wait();
            entry.exited.store(true, Ordering::Release);
            return Err(IdeError::internal(format!("failed to start output threads: {e}")));
        }
        // The waiter owns the child; it must exist for the pump to ever finish.
        let waiter_tx = tx;
        let waiter_entry = entry.clone();
        let run_root = root.to_path_buf();
        std::thread::Builder::new()
            .name(format!("openidea-run-wait-{}", id.0))
            .spawn(move || {
                let mut status = child.wait();
                if status.as_ref().is_ok_and(ExitStatus::success)
                    && let Some((run, cwd)) = followup
                {
                    status = run_followup(&run_root, &run, &cwd, &waiter_entry, &waiter_tx);
                }
                drop(temp);
                let _ = waiter_tx.send(Msg::Exited(Exit::Pipes(status)));
            })
            .map_err(|e| IdeError::internal(format!("failed to start waiter thread: {e}")))?;

        tracing::debug!(%id, config = %config.id, pid = ?entry.pid, "run started");
        Ok(entry.info())
    }

    /// [`Self::start`] on a pseudo-terminal: one merged output stream of raw terminal data.
    #[allow(clippy::too_many_arguments)]
    fn start_pty(
        &self,
        root: &Path,
        config: &RunConfig,
        inv: &Invocation,
        cwd: &Path,
        env: &LaunchEnv,
        stop: Option<StopCommand>,
        options: &StartOptions,
        sink: SharedSink,
        on_output: OutputFn,
        temp: TempFile,
    ) -> IdeResult<RunInfo> {
        let pair = native_pty_system()
            .openpty(pty_size(DEFAULT_PTY.0, DEFAULT_PTY.1))
            .map_err(|e| IdeError::internal(format!("openpty failed: {e}")))?;
        let mut cmd = CommandBuilder::new(&inv.program);
        cmd.args(&inv.args);
        cmd.cwd(cwd);
        // See #6806: do not inherit portable-pty's registry-built Windows env block.
        cmd.env_clear();
        if !env.clear {
            for (k, v) in ide_core::process::spawnable_host_vars_with(cwd, env.vars.keys()) {
                cmd.env(k, v);
            }
            for (k, v) in ide_core::process::shell_env_in(cwd) {
                if ide_core::process::is_spawnable_env_pair(&k, &v) {
                    cmd.env(k, v);
                }
            }
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        for (k, v) in &env.vars {
            if ide_core::process::is_spawnable_env_pair(std::ffi::OsStr::new(k), std::ffi::OsStr::new(v)) {
                cmd.env(k, v);
            }
        }
        #[cfg(unix)]
        let wait_writable = ide_core::input::nonblocking(
            pair.master.as_raw_fd().ok_or_else(|| std::io::Error::other("PTY has no file descriptor"))?,
        )?;
        #[cfg(unix)]
        let wait_readable = ide_core::input::readable(
            pair.master.as_raw_fd().ok_or_else(|| std::io::Error::other("PTY has no file descriptor"))?,
        )?;
        let test_reports = options.junit_report_snapshot.clone();
        let mut child = pair.slave.spawn_command(cmd).map_err(|e| {
            let text = e.to_string();
            if text.contains("No such file") || text.contains("not found") {
                not_found(&config.command)
            } else {
                IdeError::unavailable(format!("failed to start `{}`: {text}", config.command))
            }
        })?;
        // The child holds its own copy of the slave; dropping ours lets reads hit EOF on exit.
        drop(pair.slave);
        let reader = pair.master.try_clone_reader().map_err(|e| IdeError::internal(format!("pty reader: {e}")))?;
        let writer = pair.master.take_writer().map_err(|e| IdeError::internal(format!("pty writer: {e}")))?;

        let id = RunId::next();
        let writer = input_writer(
            id,
            writer,
            #[cfg(unix)]
            wait_writable,
        )
        .inspect_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
        })?;
        let entry = Arc::new(Entry {
            project_root: root.to_path_buf(),
            id,
            test_reports,
            config: config.clone(),
            config_id: config.id.clone(),
            name: config.name.clone(),
            pid: Mutex::new(child.process_id()),
            stdin: Mutex::new(Some(writer)),
            pty: Some(Mutex::new(Some(pair.master))),
            // By pid, not by handle: the PTY's child exposes its id only.
            #[cfg(windows)]
            job: child.process_id().and_then(ide_core::process::Job::for_pid),
            stop,
            output: Mutex::new(RunOutputState::new(on_output)),
            sink: Mutex::new(sink),
            exited: AtomicBool::new(false),
            code: Mutex::new(None),
            stopping: AtomicBool::new(false),
            stop_done: Mutex::new(None),
            #[cfg(unix)]
            daemon_app: DaemonApp::default(),
        });
        self.register(entry.clone());
        entry.emit_output(OutputChunk::System { text: format!("{}\n", inv.display) });

        let (tx, rx) = output_queue();
        let result = spawn_reader(
            id,
            Stream::Stdout,
            reader,
            tx.clone(),
            #[cfg(unix)]
            Some(Box::new(wait_readable)),
        )
        .and_then(|_| {
            let decoder = || OutputDecoder::for_label(options.encoding.as_deref());
            spawn_pump(rx, entry.clone(), [decoder(), decoder()], None)
        });
        if let Err(e) = result {
            let _ = child.kill();
            let _ = child.wait();
            entry.exited.store(true, Ordering::Release);
            return Err(IdeError::internal(format!("failed to start output threads: {e}")));
        }
        std::thread::Builder::new()
            .name(format!("openidea-run-wait-{}", id.0))
            .spawn(move || {
                let status = child.wait();
                drop(temp);
                let _ = tx.send(Msg::Exited(Exit::Pty(status)));
            })
            .map_err(|e| IdeError::internal(format!("failed to start waiter thread: {e}")))?;
        tracing::debug!(%id, config = %config.id, pid = ?entry.pid, "run started on a pty");
        Ok(entry.info())
    }

    /// Resizes the pseudo-terminal of a terminal-emulated run.
    pub fn resize(&self, id: RunId, cols: u16, rows: u16) -> IdeResult<()> {
        let entry = self.entry(id)?;
        let Some(pty) = &entry.pty else { return Err(IdeError::invalid("the process does not run in a terminal")) };
        match pty.lock().as_ref() {
            Some(master) => {
                master.resize(pty_size(cols, rows)).map_err(|e| IdeError::internal(format!("resize failed: {e}")))
            }
            None => Ok(()),
        }
    }

    fn register(&self, entry: Arc<Entry>) {
        let mut runs = self.runs.lock();
        runs.retain(|_, e| !(e.config_id == entry.config_id && e.exited.load(Ordering::Acquire)));
        #[cfg(unix)]
        if let Some(token) = entry.run_token() {
            for other in runs.values().filter(|e| !e.exited.load(Ordering::Acquire) && e.run_token() == Some(token)) {
                other.daemon_app.shares_token.store(true, Ordering::Release);
                entry.daemon_app.shares_token.store(true, Ordering::Release);
            }
        }
        let finished: Vec<RunId> = runs.values().filter(|e| e.exited.load(Ordering::Acquire)).map(|e| e.id).collect();
        if finished.len() >= MAX_FINISHED {
            for id in &finished[..=finished.len() - MAX_FINISHED] {
                runs.remove(id);
            }
        }
        runs.insert(entry.id, entry);
    }

    fn entry(&self, id: RunId) -> IdeResult<Arc<Entry>> {
        self.runs.lock().get(&id).cloned().ok_or_else(|| IdeError::not_found(format!("no such run: {id}")))
    }

    /// Reads reports in the completed run's report folders for the same project.
    pub fn test_reports(&self, id: RunId, root: &Path, since: SystemTime) -> Vec<TestCaseReport> {
        let Ok(entry) = self.entry(id) else { return Vec::new() };
        if entry.project_root != root || !entry.exited.load(Ordering::Acquire) {
            return Vec::new();
        }
        let reports = match &entry.test_reports {
            Some(snapshot) => snapshot.read(),
            None => {
                // A client without snapshot support may have started this run before reattaching.
                let cwd = resolve_cwd(root, entry.config.cwd.as_deref());
                crate::reports::junit::read_reports(&crate::reports::junit::report_dirs(&cwd), since)
            }
        };
        // Starting the same configuration can replace the completed entry while the XML is read.
        if self.runs.lock().contains_key(&id) { reports } else { Vec::new() }
    }

    pub fn write_stdin(&self, id: RunId, data: &str) -> IdeResult<()> {
        let entry = self.entry(id)?;
        if entry.exited.load(Ordering::Acquire) {
            return Err(IdeError::invalid("process has exited"));
        }
        let stdin = entry.stdin.lock();
        let pipe = stdin.as_ref().ok_or_else(|| IdeError::invalid("stdin is closed"))?;
        pipe.write(data.as_bytes()).map_err(Into::into)
    }

    /// Closes the process's stdin (sends EOF; on a terminal, types ^D).
    pub fn close_stdin(&self, id: RunId) -> IdeResult<()> {
        let entry = self.entry(id)?;
        if entry.pty.is_some() {
            return self.write_stdin(id, "\u{4}");
        }
        if let Some(stdin) = entry.stdin.lock().as_ref() {
            stdin.finish();
        }
        Ok(())
    }

    /// The launched process's pid while it runs; `None` for an unknown or exited run, whose pid
    /// the system may already have given to something else.
    pub fn pid(&self, id: RunId) -> Option<u32> {
        let entry = self.entry(id).ok()?;
        if entry.exited.load(Ordering::Acquire) {
            return None;
        }
        let pid = entry.pid.lock();
        *pid
    }

    /// Returns `None` while running, or the exit code once output has drained.
    pub fn exit_code(&self, id: RunId) -> IdeResult<Option<Option<i32>>> {
        let entry = self.entry(id)?;
        if !entry.exited.load(Ordering::Acquire) {
            return Ok(None);
        }
        Ok(Some(*entry.code.lock()))
    }

    pub fn list(&self) -> Vec<RunInfo> {
        self.runs.lock().values().map(|e| e.info()).collect()
    }

    /// The runs started for the project at `root` (that root exactly) that have not exited.
    pub fn running_in(&self, root: &Path) -> Vec<RunInfo> {
        let runs = self.runs.lock();
        let live = runs.values().filter(|e| e.project_root == root && !e.exited.load(Ordering::Acquire));
        live.map(|e| e.info()).collect()
    }

    pub fn has_live_runs(&self) -> bool {
        self.runs.lock().values().any(|entry| !entry.exited.load(Ordering::Acquire) || current_group_alive(entry))
    }

    /// Rebinds `id`'s output stream to `on_output`, returning its buffered console chunks
    /// and configuration without dropping or duplicating output.
    pub fn reattach(
        &self,
        id: RunId,
        sink: SharedSink,
        on_output: Box<dyn Fn(OutputChunk) + Send + Sync>,
    ) -> IdeResult<RunAttach> {
        let entry = self.entry(id)?;
        *entry.sink.lock() = sink;
        let buffered = {
            let mut out = entry.output.lock();
            let chunks: Vec<OutputChunk> = out.buffered.iter().cloned().collect();
            out.on_output = Arc::from(on_output);
            chunks
        };
        Ok(RunAttach { info: entry.info(), config: entry.config.clone(), buffered })
    }

    /// Drops live client output callbacks when a remote window disconnects, keeping
    /// running processes and their console ring buffers alive.
    pub fn detach_output(&self) {
        let entries: Vec<Arc<Entry>> = self.runs.lock().values().cloned().collect();
        for entry in entries {
            entry.output.lock().on_output = Arc::new(|_| {});
        }
    }
}

/// Running process trees snapshotted from [`ProcessManager`] to be killed off the caller's thread.
pub struct DetachedProcessKills(Vec<Arc<Entry>>);

impl DetachedProcessKills {
    /// Runs each run's stop command (bounded, side by side) before killing it: what a run set up outside its
    /// process tree (a device's port forward, a container) is undone though the run itself gets no chance to.
    pub fn stop_and_kill(self) {
        std::thread::scope(|scope| {
            for entry in &self.0 {
                if let Some(stop) = entry.stop.as_ref().filter(|_| !entry.exited.load(Ordering::Acquire)) {
                    scope.spawn(move || run_stop_command(stop, entry));
                }
            }
        });
        self.kill();
    }

    pub fn kill(self) {
        for entry in self.0 {
            if !entry.exited.load(Ordering::Acquire) {
                kill_tree(&entry, true);
            }
        }
    }
}

impl Drop for ProcessManager {
    fn drop(&mut self) {
        self.kill_all();
    }
}
