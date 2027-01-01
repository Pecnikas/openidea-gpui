//! Ending a run: asking first, then the whole process tree.

#[cfg(all(test, unix))]
use super::tests;
use super::{DetachedProcessKills, Entry, LaunchEnv, ProcessManager};
use crate::OutputChunk;
use crate::process::environment::apply_env;
use crate::process::invocation::{Invocation, shell_invocation};
use ide_core::{IdeError, IdeResult, RunId};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// After the main process exits, how long to wait for pipes still held by
/// orphaned descendants before reporting the exit.
pub(super) const EXIT_DRAIN: Duration = Duration::from_millis(500);

/// Delay between SIGINT and SIGKILL on [`ProcessManager::stop`].
const STOP_GRACE: Duration = Duration::from_secs(10);

/// Longest a configuration's stop command (e.g. `docker stop`) may take before signals follow.
const STOP_COMMAND_TIMEOUT: Duration = Duration::from_secs(60);

/// A shell-free stop command (executable + argv) authorized by the host.
#[derive(Clone)]
pub struct DirectStop {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub display: String,
    /// Re-verified right before executing the stop command (e.g. plugin `process:` grant & pin).
    pub verify: Option<Arc<dyn Fn() -> Result<PathBuf, String> + Send + Sync>>,
}

impl std::fmt::Debug for DirectStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectStop")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("display", &self.display)
            .field("verify", &self.verify.is_some())
            .finish()
    }
}

pub(super) enum StopKind {
    Shell(String),
    Direct(DirectStop),
}

/// A configuration's stop command and where it runs.
pub(super) struct StopCommand {
    pub(super) kind: StopKind,
    pub(super) cwd: PathBuf,
    pub(super) env: LaunchEnv,
}

impl ProcessManager {
    /// Requests a graceful shutdown of the whole launch. A second Stop forces exit.
    pub fn stop(&self, id: RunId) -> IdeResult<()> {
        self.stop_with_grace(id, STOP_GRACE)
    }

    /// [`Self::stop`] with an explicit grace period for the configured stop command
    /// and, on Windows, for the console interrupt before terminating the job.
    pub fn stop_with_grace(&self, id: RunId, grace: Duration) -> IdeResult<()> {
        let entry = self.entry(id)?;
        let (already_stopping, stop_guard) = entry.begin_stop();
        if already_stopping {
            entry.stop_waiting_for_daemon_app();
        }
        if entry.pid.lock().is_none() {
            return Ok(());
        }
        // A run that ended by itself can leave members of its group behind: a Stop must
        // still be able to reach them.
        if entry.exited.load(Ordering::Acquire) && !current_group_alive(&entry) {
            return Ok(());
        }
        let entry = entry.clone();
        std::thread::Builder::new()
            .name(format!("openidea-run-stop-{}", id.0))
            .spawn(move || {
                if already_stopping {
                    kill_tree(&entry, true);
                    return;
                }
                let exits_within = |limit: Duration| {
                    let deadline = Instant::now() + limit;
                    while Instant::now() < deadline {
                        if !current_group_alive(&entry) {
                            return true;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    !current_group_alive(&entry)
                };
                if let Some(stop) = &entry.stop {
                    run_stop_command(stop, &entry);
                    drop(stop_guard);
                    if exits_within(grace) {
                        return;
                    }
                }
                #[cfg(windows)]
                {
                    // Read the pid on its own: a guard held through the chain would deadlock
                    // `exits_within`, which locks the pid again.
                    let pid = *entry.pid.lock();
                    let interrupted = if entry.pty.is_some() {
                        // Typed into the terminal, ^C reaches the program as Ctrl+C.
                        entry.stdin.lock().as_ref().is_some_and(|stdin| stdin.write(b"\x03").is_ok())
                    } else {
                        pid.is_some_and(|pid| {
                            entry.job.as_ref().is_some_and(|job| crate::process::windows_console::interrupt(job, pid))
                        })
                    };
                    if interrupted && exits_within(grace) {
                        return;
                    }
                    if current_group_alive(&entry) {
                        kill_tree(&entry, true);
                    }
                }
                #[cfg(unix)]
                {
                    // Looked up while the client still runs: the daemon ends the application with it.
                    let client = *entry.pid.lock();
                    if entry.stop.is_none()
                        && let (Some(token), Some(client)) = (entry.run_token(), client)
                    {
                        let jvm = ide_jvm_attach::DaemonJvm::find(token, client);
                        *entry.daemon_app.jvm.lock() =
                            jvm.filter(|_| !entry.daemon_app.shares_token.load(Ordering::Acquire));
                    }
                    kill_tree(&entry, false);
                }
                // On Unix a first Stop only asks the process tree to exit, as IDEA does: it waits for
                // the shutdown to finish (a Spring Boot app can take seconds) and a second Stop
                // is what kills. Killing on a timer here cut shutdown logs off with SIGKILL.
                while current_group_alive(&entry) {
                    std::thread::sleep(Duration::from_millis(50));
                }
            })
            .map_err(|e| IdeError::internal(format!("failed to start stop thread: {e}")))?;
        Ok(())
    }

    /// Collects every running process tree for `root` and marks it stopping so the actual
    /// termination can run on a background thread without blocking the UI thread or racing
    /// processes started later.
    pub fn detach_project_kills(&self, root: &Path) -> DetachedProcessKills {
        let mut targets = Vec::new();
        for entry in self.runs.lock().values().filter(|e| e.project_root == root) {
            entry.stop_waiting_for_daemon_app();
            if !entry.exited.load(Ordering::Acquire) && entry.pid.lock().is_some() {
                entry.stopping.store(true, Ordering::Release);
                targets.push(entry.clone());
            }
        }
        DetachedProcessKills(targets)
    }

    /// Kills every running process tree at once (shutting down).
    pub fn kill_project(&self, root: &Path) {
        self.detach_project_kills(root).kill();
    }

    pub fn kill_all(&self) {
        for entry in self.runs.lock().values() {
            entry.stopping.store(true, Ordering::Release);
            entry.stop_waiting_for_daemon_app();
            if !entry.exited.load(Ordering::Acquire) && entry.pid.lock().is_some() {
                kill_tree(entry, true);
            }
        }
    }

    /// Honor external service stop actions (for example `docker compose down`) before
    /// forcing run processes to exit.
    pub async fn shutdown(&self) {
        let entries: Vec<_> = self.runs.lock().values().cloned().collect();
        let mut stops = tokio::task::JoinSet::new();
        for entry in entries {
            entry.stop_waiting_for_daemon_app();
            if entry.pid.lock().is_none() {
                continue;
            }
            if entry.exited.load(Ordering::Acquire) && !current_group_alive(&entry) {
                continue;
            }
            stops.spawn_blocking(move || {
                let (already_stopping, stop_guard) = entry.begin_stop();
                if !already_stopping && let Some(stop) = &entry.stop {
                    run_stop_command(stop, &entry);
                }
                drop(stop_guard);
                if current_group_alive(&entry) {
                    kill_tree(&entry, true);
                }
            });
        }
        while let Some(result) = stops.join_next().await {
            if let Err(e) = result {
                tracing::warn!("could not stop a run during shutdown: {e}");
            }
        }
    }
}

/// Runs `stop` and waits for it (bounded), echoing it and any error output to the console.
pub(super) fn run_stop_command(stop: &StopCommand, entry: &Entry) {
    let (inv, display) = match &stop.kind {
        StopKind::Shell(line) => (shell_invocation(line, cfg!(windows), std::env::var("COMSPEC").ok()), line.clone()),
        StopKind::Direct(direct) => {
            let program = match &direct.verify {
                Some(verify) => match verify() {
                    Ok(pinned) => pinned,
                    Err(reason) => {
                        entry.emit_output(OutputChunk::Stderr { text: format!("Stop command refused: {reason}\n") });
                        return;
                    }
                },
                None => direct.program.clone(),
            };
            (
                Invocation {
                    program,
                    args: direct.args.clone(),
                    raw_args: false,
                    shell: false,
                    display: direct.display.clone(),
                },
                direct.display.clone(),
            )
        }
    };
    entry.emit_output(OutputChunk::System { text: format!("{display}\n") });
    let mut cmd = Command::new(&inv.program);
    ide_core::process::prepare(&mut cmd);
    ide_core::process::own_group(&mut cmd);
    if inv.raw_args {
        add_raw_args(&mut cmd, &inv.args);
    } else {
        cmd.args(&inv.args);
    }
    cmd.current_dir(&stop.cwd).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    apply_env(&mut cmd, &stop.env);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            entry.emit_output(OutputChunk::Stderr { text: format!("Cannot run the stop command: {e}\n") });
            return;
        }
    };
    let stderr = child.stderr.take().map(|mut pipe| {
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            let _ = send.send(String::from_utf8_lossy(&buf).into_owned());
        });
        receive
    });
    let deadline = Instant::now() + STOP_COMMAND_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                ide_core::process::kill_tree(&mut child);
                let _ = child.wait();
                break None;
            }
        }
    };
    if !status.is_some_and(|s| s.success()) {
        let err = stderr.and_then(|r| r.recv_timeout(Duration::from_millis(100)).ok()).unwrap_or_default();
        let detail = status.map_or_else(|| "timed out".to_string(), |s| s.to_string());
        tracing::warn!("run stop command failed: {detail}");
        entry.emit_output(OutputChunk::Stderr { text: format!("Stop command failed ({detail})\n{err}") });
    }
}

pub(super) fn current_group_alive(entry: &Entry) -> bool {
    match *entry.pid.lock() {
        Some(pid) => group_alive(pid, entry),
        None => false,
    }
}

#[cfg(unix)]
pub(super) fn group_alive(pid: u32, _entry: &Entry) -> bool {
    // Signal 0 probes the group; it fails with ESRCH once every member is gone.
    unsafe { libc::kill(-(pid as libc::pid_t), 0) == 0 }
}

#[cfg(windows)]
pub(super) fn group_alive(_pid: u32, entry: &Entry) -> bool {
    // The job sees what an exited launcher left behind; without one (the assignment
    // failed), a run is over when the launcher itself is.
    match entry.job.as_ref() {
        Some(job) => job.is_running(),
        None => !entry.exited.load(Ordering::Acquire),
    }
}

#[cfg(not(any(unix, windows)))]
pub(super) fn group_alive(_pid: u32, entry: &Entry) -> bool {
    !entry.exited.load(Ordering::Acquire)
}

#[cfg(unix)]
fn unix_kill(pid: libc::pid_t, sig: libc::c_int) -> libc::c_int {
    #[cfg(test)]
    tests::record_kill(pid, sig);
    // SAFETY: plain syscall; a stale pid yields ESRCH rather than affecting this process.
    unsafe { libc::kill(pid, sig) }
}

/// Lets the SIGINT of a first Stop reach the program although the IDE was started with it ignored
/// (in the background of a script, say): programs inherit that, and a JVM leaves it so.
#[cfg(unix)]
pub(super) fn deliver_interrupt(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    let mut current = std::mem::MaybeUninit::<libc::sigaction>::uninit();
    // SAFETY: a null new action only reads the current one into `current`.
    let ignored = unsafe {
        libc::sigaction(libc::SIGINT, std::ptr::null(), current.as_mut_ptr()) == 0
            && current.assume_init().sa_sigaction == libc::SIG_IGN
    };
    if ignored {
        // SAFETY: `signal` is async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                Ok(())
            });
        }
    }
}

#[cfg(unix)]
pub(super) fn kill_tree(entry: &Entry, force: bool) {
    let sig = if force { libc::SIGKILL } else { libc::SIGINT };
    // Hold the pid lock so `run_followup` cannot swap in a new leader between the
    // read and the signal. Only the process group is signaled: once it is gone the
    // bare pid may already belong to another process. `process_group(0)` makes the
    // child a group leader before exec, so a live unreaped leader still has a group.
    let pid = entry.pid.lock();
    let Some(pid) = *pid else { return };
    let pid = pid as libc::pid_t;
    if pid <= 0 {
        return;
    }
    unix_kill(-pid, sig);
}

#[cfg(windows)]
pub(super) fn add_raw_args(cmd: &mut Command, args: &[String]) {
    use std::os::windows::process::CommandExt;
    for a in args {
        cmd.raw_arg(a);
    }
}

#[cfg(not(windows))]
pub(super) fn add_raw_args(cmd: &mut Command, args: &[String]) {
    cmd.args(args);
}

#[cfg(windows)]
pub(super) fn kill_tree(entry: &Entry, _force: bool) {
    use std::os::windows::process::CommandExt;
    // The job ends the whole launch kernel-side, members included that the launcher
    // started after any snapshot would have been taken.
    if entry.job.as_ref().is_some_and(|job| job.terminate()) {
        return;
    }
    // Without a job the tree can only be found from the tracked root's pid.
    let Some(pid) = *entry.pid.lock() else { return };
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .creation_flags(ide_core::process::CREATE_NO_WINDOW)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}
