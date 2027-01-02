//! Terminal sessions by id.

use crate::busy::{busy_sessions, is_git_launcher};
use crate::feed::{FeedReceiver, TerminalChannel};
use crate::kill::terminate;
use crate::output::{ByteBudget, Msg, OutputReceiver, OutputSender, OutputState, spawn_pump, spawn_reader};
use crate::shell::{
    apply_powershell_env, default_chere_invoking, default_msystem, pty_size, resolve_cwd, resolve_shell, shell_kind,
    shell_title, terminal_env, wsl_shell,
};
use crate::{TerminalAttach, TerminalInfo, TerminalOptions, TerminalSessionInfo, integration, scrollback};
use ide_core::pty::native_pty_system;
use ide_core::{IdeError, IdeResult, SharedSink, TerminalId};
use parking_lot::Mutex;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Instant;

pub(crate) enum Io {
    Pty {
        // Cancel input before dropping the master (ClosePseudoConsole on Windows).
        writer: ide_core::input::InputWriter,
        master: Mutex<Box<dyn MasterPty + Send>>,
        killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    },
    Channel {
        channel: Box<dyn TerminalChannel>,
        size: Mutex<(u16, u16)>,
    },
}

pub(crate) struct Session {
    /// The window that opened it: closing that window's project closes its terminals.
    key: String,
    pub(crate) info: TerminalInfo,
    pub(crate) io: Io,
    pub(crate) output: Arc<Mutex<OutputState>>,
    sink: Arc<Mutex<SharedSink>>,
    pub(crate) exited: Arc<AtomicBool>,
    started: Instant,
    /// The first input was logged (startup diagnostics, see `spawn`).
    input_logged: AtomicBool,
    /// The process started is a launcher of the real shell (see [`is_git_launcher`]).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) launcher: bool,
    /// The fish that was started here, when the shell is fish.
    fish: Option<String>,
}

pub(crate) type Sessions = Arc<Mutex<HashMap<TerminalId, Arc<Session>>>>;

#[derive(Default)]
pub struct TerminalManager {
    sessions: Sessions,
}

/// Runs when a PTY exits, before the exit event is forwarded to the current sink.
pub type TerminalExitHook = Arc<dyn Fn(Option<i32>) + Send + Sync>;

enum Launch<'a> {
    Shell(Option<&'a str>),
    Program,
}

impl TerminalManager {
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts a shell; output goes to `on_output` from a reader thread, batched
    /// (~4ms) to limit IPC chatter and always split on UTF-8 boundaries.
    /// Calls `on_exit` if supplied and emits `IdeEvent::TerminalExited` to the current sink.
    pub fn spawn(
        &self,
        options: TerminalOptions,
        key: String,
        sink: SharedSink,
        on_output: Box<dyn Fn(String) + Send>,
        on_exit: Option<TerminalExitHook>,
    ) -> IdeResult<TerminalInfo> {
        self.spawn_impl(options, key, sink, on_output, on_exit, Launch::Shell(None))
    }

    /// Activate a trusted project's environment before the first prompt where the shell supports it.
    /// The command comes from the host, never from the terminal's IPC options.
    pub fn spawn_shell(
        &self,
        options: TerminalOptions,
        activation: Option<&str>,
        key: String,
        sink: SharedSink,
        on_output: Box<dyn Fn(String) + Send>,
    ) -> IdeResult<TerminalInfo> {
        self.spawn_impl(options, key, sink, on_output, None, Launch::Shell(activation))
    }

    /// Runs an approved absolute executable with exact arguments and cwd.
    /// A missing project directory fails instead of falling back to the home directory.
    pub fn spawn_program(
        &self,
        options: TerminalOptions,
        key: String,
        sink: SharedSink,
        on_output: Box<dyn Fn(String) + Send>,
        on_exit: Option<TerminalExitHook>,
    ) -> IdeResult<TerminalInfo> {
        if !options.shell.as_deref().is_some_and(|p| Path::new(p).is_absolute())
            || !options.cwd.is_absolute()
            || !options.cwd.is_dir()
        {
            return Err(IdeError::invalid("a program PTY requires an absolute executable and an existing cwd"));
        }
        self.spawn_impl(options, key, sink, on_output, on_exit, Launch::Program)
    }

    fn spawn_impl(
        &self,
        options: TerminalOptions,
        key: String,
        sink: SharedSink,
        on_output: Box<dyn Fn(String) + Send>,
        on_exit: Option<TerminalExitHook>,
        launch: Launch<'_>,
    ) -> IdeResult<TerminalInfo> {
        let (exact, mut activation) = match launch {
            Launch::Shell(line) => (false, line),
            Launch::Program => (true, None),
        };
        let spawn_started = Instant::now();
        let size = pty_size(options.cols, options.rows);
        let pair = native_pty_system().openpty(size).map_err(|e| IdeError::internal(format!("openpty failed: {e}")))?;

        let wsl = if cfg!(windows) && !exact { wsl_shell(&options) } else { None };
        let (shell, mut args) = if exact {
            (options.shell.clone().expect("spawn_program checked the executable"), options.args.clone())
        } else {
            wsl.clone().unwrap_or_else(|| resolve_shell(options.shell.as_deref(), &options.args))
        };
        let mut env = terminal_env(&options.env);
        if let Some(msystem) = default_msystem(&shell, &options.env, std::env::var("MSYSTEM").ok().as_deref()) {
            env.insert("MSYSTEM".to_owned(), msystem.to_owned());
        }
        if default_chere_invoking(&shell, &options.env, std::env::var("CHERE_INVOKING").ok().as_deref()) {
            env.insert("CHERE_INVOKING".to_owned(), "1".to_owned());
        }
        if options.shell_integration && !exact {
            let kind = shell_kind(&shell);
            if integration::apply(&kind, &mut args, &mut env, activation) {
                activation = None;
            }
        }
        let mut cmd = CommandBuilder::new(&shell);
        cmd.args(&args);
        // wsl.exe takes the directory through `--cd`; a UNC share is no valid process cwd.
        let cwd = if exact {
            options.cwd.0.clone()
        } else if wsl.is_some() {
            resolve_cwd(Path::new(""))
        } else {
            resolve_cwd(&options.cwd)
        };
        cmd.cwd(&cwd);
        // portable-pty starts from a base env that re-reads HKCU\Environment on
        // Windows. A REG_MULTI_SZ value's interior NULs split the environment
        // block and CreateProcessW fails with os error 87 (#6806). Build the
        // child's environment from sanitized host vars instead.
        cmd.env_clear();
        for (k, v) in ide_core::process::spawnable_host_vars_with(&cwd, env.keys()) {
            cmd.env(k, v);
        }
        for (k, v) in env {
            if ide_core::process::is_spawnable_env_pair(std::ffi::OsStr::new(&k), std::ffi::OsStr::new(&v)) {
                cmd.env(k, v);
            }
        }
        apply_powershell_env(&shell, &mut cmd);

        #[cfg(unix)]
        let wait_writable = ide_core::input::nonblocking(
            pair.master.as_raw_fd().ok_or_else(|| std::io::Error::other("PTY has no file descriptor"))?,
        )?;
        #[cfg(unix)]
        let wait_readable = ide_core::input::readable(
            pair.master.as_raw_fd().ok_or_else(|| std::io::Error::other("PTY has no file descriptor"))?,
        )?;

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| IdeError::unavailable(format!("failed to start shell `{shell}`: {e}")))?;
        // The child holds its own copy of the slave; dropping ours lets reads hit EOF on exit.
        drop(pair.slave);

        let reader = pair.master.try_clone_reader().map_err(|e| IdeError::internal(format!("pty reader: {e}")))?;
        let writer = pair.master.take_writer().map_err(|e| IdeError::internal(format!("pty writer: {e}")))?;

        let id = TerminalId::next();
        let info = TerminalInfo { id, title: shell_title(&shell), pid: child.process_id() };
        let exited = Arc::new(AtomicBool::new(false));
        let writer = ide_core::input::InputWriter::new(
            format!("openidea-term-write-{}", id.0),
            writer,
            #[cfg(unix)]
            wait_writable,
            move |e| {
                tracing::warn!(%id, "terminal input: {e}");
            },
        )
        .inspect_err(|_| {
            let _ = child.kill();
            let _ = child.wait();
        })?;
        let output = Arc::new(Mutex::new(OutputState {
            scrollback: scrollback::Scrollback::new(cwd.to_string_lossy().into_owned()),
            on_output,
        }));
        let sink = Arc::new(Mutex::new(sink));
        let session = Arc::new(Session {
            key,
            info: info.clone(),
            io: Io::Pty { writer, master: Mutex::new(pair.master), killer: Mutex::new(child.clone_killer()) },
            output: output.clone(),
            sink: sink.clone(),
            exited: exited.clone(),
            started: Instant::now(),
            input_logged: AtomicBool::new(false),
            launcher: cfg!(windows) && is_git_launcher(&shell),
            fish: (Path::new(&shell).file_name() == Some("fish".as_ref())).then(|| shell.clone()),
        });
        self.sessions.lock().insert(id, session);

        let (tx, rx) = mpsc::channel::<Msg>();
        let budget = ByteBudget::default();
        let out = OutputSender { tx, budget: budget.clone() };
        let spawned = spawn_reader(
            id,
            reader,
            out.clone(),
            #[cfg(unix)]
            wait_readable,
        )
        .and_then(|_| spawn_waiter(id, child, out))
        .and_then(|_| {
            spawn_pump(
                id,
                OutputReceiver { rx, budget: budget.clone() },
                output,
                exited,
                self.sessions.clone(),
                sink,
                on_exit,
            )
        });
        if let Err(e) = spawned {
            budget.close();
            if let Some(s) = self.sessions.lock().remove(&id) {
                terminate(&s);
            }
            return Err(IdeError::internal(format!("failed to start terminal threads: {e}")));
        }
        // Info level, with the first output and input below: a session that starts but never shows a
        // prompt can then be told apart in a user's log (no output, or no reply to the shell's query).
        // `ms`: the PTY and the shell process (not the shell's own start-up, see "first output").
        let ms = spawn_started.elapsed().as_millis();
        tracing::info!(%id, shell, pid = ?info.pid, cols = size.cols, rows = size.rows, ms, "terminal spawned");
        // Keep the existing input path for shells without startup hooks or with integration disabled.
        if let Some(line) = activation {
            let _ = self.write(id, &format!(" {line}\r"));
        }
        Ok(info)
    }

    /// Registers an opened `channel` as terminal `title`; its output (from `feed`)
    /// is batched and decoded as a PTY's is, and its exit emits `IdeEvent::TerminalExited`.
    #[allow(clippy::too_many_arguments)]
    pub fn attach(
        &self,
        title: String,
        size: (u16, u16),
        channel: Box<dyn TerminalChannel>,
        feed: FeedReceiver,
        key: String,
        sink: SharedSink,
        on_output: Box<dyn Fn(String) + Send>,
    ) -> IdeResult<TerminalInfo> {
        let id = TerminalId::next();
        let info = TerminalInfo { id, title, pid: None };
        let exited = Arc::new(AtomicBool::new(false));
        let output =
            Arc::new(Mutex::new(OutputState { scrollback: scrollback::Scrollback::new(String::new()), on_output }));
        let sink = Arc::new(Mutex::new(sink));
        let session = Arc::new(Session {
            key,
            info: info.clone(),
            io: Io::Channel { channel, size: Mutex::new(size) },
            output: output.clone(),
            sink: sink.clone(),
            exited: exited.clone(),
            started: Instant::now(),
            input_logged: AtomicBool::new(false),
            launcher: false,
            fish: None,
        });
        self.sessions.lock().insert(id, session);
        let receiver = feed.into_parts();
        let budget = receiver.budget.clone();
        if let Err(e) = spawn_pump(id, receiver, output, exited, self.sessions.clone(), sink, None) {
            budget.close();
            if let Some(s) = self.sessions.lock().remove(&id) {
                terminate(&s);
            }
            return Err(IdeError::internal(format!("failed to start terminal threads: {e}")));
        }
        tracing::info!(%id, title = info.title, "terminal attached");
        Ok(info)
    }

    pub fn write(&self, id: TerminalId, data: &str) -> IdeResult<()> {
        let session = self.session(id)?;
        if !session.input_logged.swap(true, Ordering::Relaxed) {
            let cursor_report = data.starts_with("\x1b[") && data.ends_with('R');
            let ms = session.started.elapsed().as_millis();
            tracing::info!(%id, ms, bytes = data.len(), cursor_report, "terminal first input");
        }
        match &session.io {
            Io::Pty { writer, .. } => writer.write(data.as_bytes())?,
            Io::Channel { channel, .. } => channel.write(data.as_bytes())?,
        }
        Ok(())
    }

    pub fn resize(&self, id: TerminalId, cols: u16, rows: u16) -> IdeResult<()> {
        let session = self.session(id)?;
        match &session.io {
            Io::Pty { master, .. } => master
                .lock()
                .resize(pty_size(cols, rows))
                .map_err(|e| IdeError::internal(format!("resize failed: {e}"))),
            Io::Channel { channel, size } => {
                let new = pty_size(cols, rows);
                *size.lock() = (new.cols, new.rows);
                channel.resize(new.cols, new.rows)
            }
        }
    }

    /// Detaches every terminal opened by `key` so it can be terminated on a background thread
    /// without blocking the caller or racing a new project opened in the same window.
    pub fn detach_key(&self, key: &str) -> DetachedTerminals {
        let mut sessions = self.sessions.lock();
        let ids: Vec<TerminalId> = sessions.iter().filter(|(_, s)| s.key == key).map(|(id, _)| *id).collect();
        DetachedTerminals(ids.into_iter().filter_map(|id| sessions.remove(&id)).collect())
    }

    /// Closes the terminals `key` opened: the project of that window is closing.
    pub fn kill_key(&self, key: &str) {
        self.detach_key(key).terminate();
    }

    pub fn kill(&self, id: TerminalId) -> IdeResult<()> {
        let session = self.sessions.lock().remove(&id).ok_or_else(|| not_found(id))?;
        terminate(&session);
        Ok(())
    }

    /// The fish a terminal was started with; none when its shell is another one.
    pub fn fish_program(&self, id: TerminalId) -> Option<String> {
        self.session(id).ok()?.fish.clone()
    }

    /// Whether the shell is running a command, so closing its tab should ask first
    /// (as IDEA does). On Unix: the PTY's foreground process
    /// group isn't the shell's, i.e. a job is in the foreground (background helpers
    /// such as prompt daemons don't count). On Windows: child processes or a Git Bash
    /// command reported by shell integration.
    pub fn is_busy(&self, id: TerminalId) -> IdeResult<bool> {
        let session = self.session(id)?;
        if session.exited.load(Ordering::Acquire) {
            return Ok(false);
        }
        // Git Bash can emit OSC 133;C before the MSYS process appears in the Windows snapshot.
        if session.launcher && session.output.lock().scrollback.command_running {
            return Ok(true);
        }
        Ok(busy_sessions(std::slice::from_ref(&session))[0])
    }
    /// Whether a terminal session is still registered.
    pub fn contains(&self, id: TerminalId) -> bool {
        self.sessions.lock().contains_key(&id)
    }

    pub fn list(&self) -> Vec<TerminalInfo> {
        let mut out: Vec<TerminalInfo> = self.sessions.lock().values().map(|s| s.info.clone()).collect();
        out.sort_by_key(|i| i.id);
        out
    }

    /// Live sessions belonging to `key`, with their current working directory,
    /// running-program title and busy state.
    pub fn list_key(&self, key: &str) -> Vec<TerminalSessionInfo> {
        let sessions: Vec<Arc<Session>> = self
            .sessions
            .lock()
            .values()
            .filter(|s| s.key == key && !s.exited.load(Ordering::Acquire))
            .cloned()
            .collect();
        let busy = busy_sessions(&sessions);
        let mut out: Vec<TerminalSessionInfo> =
            sessions.iter().zip(busy).map(|(s, busy)| session_info(s, busy)).collect();
        out.sort_by_key(|i| i.id);
        out
    }

    /// Rebinds `id`'s output stream to `on_output`, returning its buffered scrollback
    /// and current state without dropping or duplicating bytes between them.
    pub fn reattach(
        &self,
        id: TerminalId,
        key: &str,
        cols: u16,
        rows: u16,
        sink: SharedSink,
        on_output: Box<dyn Fn(String) + Send>,
    ) -> IdeResult<TerminalAttach> {
        let session = self.session(id)?;
        if session.key != key || session.exited.load(Ordering::Acquire) {
            return Err(not_found(id));
        }
        *session.sink.lock() = sink;
        let (buffered, cwd, app_title, osc_running, alt_screen) = {
            let mut out = session.output.lock();
            let buffered = out.scrollback.snapshot();
            let cwd = out.scrollback.cwd.clone();
            let app_title = out.scrollback.app_title.clone();
            let osc_running = out.scrollback.command_running;
            let alt_screen = out.scrollback.is_alt_screen();
            out.on_output = on_output;
            (buffered, cwd, app_title, osc_running, alt_screen)
        };
        if cols > 0 && rows > 0 {
            let _ = self.resize(id, cols, rows);
        }
        #[cfg(unix)]
        if alt_screen
            && let Io::Pty { master, .. } = &session.io
            && let Some(fg) = master.lock().process_group_leader().filter(|&fg| fg > 0)
        {
            // Full-screen TUIs (`watch`, `vim`, `htop`) repaint on SIGWINCH even when cols×rows matched.
            unsafe {
                libc::kill(-fg, libc::SIGWINCH);
            }
        }
        #[cfg(not(unix))]
        let _ = alt_screen;
        let busy = busy_sessions(std::slice::from_ref(&session))[0];
        Ok(TerminalAttach {
            session: TerminalSessionInfo {
                id: session.info.id,
                title: session.info.title.clone(),
                pid: session.info.pid,
                cwd,
                app_title,
                command_running: osc_running || busy,
            },
            buffered,
        })
    }

    /// Drops live client output callbacks when a remote window disconnects, while
    /// keeping the PTYs and their scrollback buffers running.
    pub fn detach_output(&self) {
        let sessions: Vec<Arc<Session>> = self.sessions.lock().values().cloned().collect();
        for s in sessions {
            s.output.lock().on_output = Box::new(|_| {});
        }
    }

    /// Current PTY size of a session (for diagnostics and tests).
    pub fn size(&self, id: TerminalId) -> IdeResult<(u16, u16)> {
        let session = self.session(id)?;
        match &session.io {
            Io::Pty { master, .. } => {
                let size = master.lock().get_size().map_err(|e| IdeError::internal(e.to_string()))?;
                Ok((size.cols, size.rows))
            }
            Io::Channel { size, .. } => Ok(*size.lock()),
        }
    }

    fn session(&self, id: TerminalId) -> IdeResult<Arc<Session>> {
        self.sessions.lock().get(&id).cloned().ok_or_else(|| not_found(id))
    }

    /// Terminates every session (shutting down).
    pub fn kill_all(&self) {
        let sessions: Vec<_> = self.sessions.lock().drain().map(|(_, s)| s).collect();
        for s in sessions {
            terminate(&s);
        }
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        self.kill_all();
    }
}

fn not_found(id: TerminalId) -> IdeError {
    IdeError::not_found(format!("no such terminal: {id}"))
}

/// Terminal sessions detached from [`TerminalManager`] to be terminated off the caller's thread.
pub struct DetachedTerminals(Vec<Arc<Session>>);

impl DetachedTerminals {
    pub fn terminate(self) {
        for session in self.0 {
            terminate(&session);
        }
    }
}

fn spawn_waiter(
    id: TerminalId,
    mut child: Box<dyn portable_pty::Child + Send + Sync>,
    tx: OutputSender,
) -> std::io::Result<()> {
    std::thread::Builder::new().name(format!("openidea-term-wait-{}", id.0)).spawn(move || {
        let code = match child.wait() {
            Ok(status) if status.signal().is_none() => Some(status.exit_code() as i32),
            Ok(_) => None,
            Err(e) => {
                tracing::warn!(%id, "waiting for shell failed: {e}");
                None
            }
        };
        tx.exited(code);
    })?;
    Ok(())
}

fn session_info(session: &Session, busy: bool) -> TerminalSessionInfo {
    let (cwd, app_title, osc_running) = {
        let out = session.output.lock();
        (out.scrollback.cwd.clone(), out.scrollback.app_title.clone(), out.scrollback.command_running)
    };
    TerminalSessionInfo {
        id: session.info.id,
        title: session.info.title.clone(),
        pid: session.info.pid,
        cwd,
        app_title,
        command_running: osc_running || busy,
    }
}
