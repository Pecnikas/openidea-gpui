//! Running Git with its progress shown.

use super::{add_args, command, suppress_credential_prompts};
use crate::cli::capture::KILL_GRACE;
use crate::cli::errors::{failure, spawn_error};
use crate::cli::index_lock::{gate, writes_index_streaming};
use crate::cli::session::CommandSession;
use ide_core::process::{ChildTree, own_group};
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Runs a (network) command, streaming every progress line to `on_output`.
///
/// Lines are split on both `\r` and `\n` so git's in-place progress counters arrive
/// as separate updates. The child (and, on Unix, its whole process group — ssh,
/// remote helpers) is killed promptly once `cancel` fires.
pub(crate) fn run_streaming(
    root: &Path,
    args: &[&str],
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    run_streaming_env(root, args, &[], cancel, on_output)
}

/// Also feeds machine-readable stdout to the caller, separately from progress and stderr.
pub(crate) fn run_streaming_stdout(
    root: &Path,
    args: &[&str],
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
    stdout: &mut dyn FnMut(&str),
) -> IdeResult<()> {
    run_streaming_command(root, args, &[], &|| cancel.is_cancelled(), on_output, (Stream::Stdout, stdout), false)
}

/// Also feeds Git's ref status lines on stderr to the caller.
pub(crate) fn run_streaming_stderr(
    root: &Path,
    args: &[&str],
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
    stderr: &mut dyn FnMut(&str),
    silent: bool,
) -> IdeResult<()> {
    run_streaming_command(root, args, &[], &|| cancel.is_cancelled(), on_output, (Stream::Stderr, stderr), silent)
}

/// [`run_streaming`] with extra environment variables (e.g. a sequence editor).
pub(crate) fn run_streaming_env(
    root: &Path,
    args: &[&str],
    env: &[(&str, &std::ffi::OsStr)],
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    run_streaming_env_until(root, args, env, &|| cancel.is_cancelled(), on_output)
}

/// Like `run_streaming_env`, with a predicate for sessions that can stop cooperatively.
pub(crate) fn run_streaming_env_until(
    root: &Path,
    args: &[&str],
    env: &[(&str, &std::ffi::OsStr)],
    should_cancel: &dyn Fn() -> bool,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    run_streaming_command(root, args, env, should_cancel, on_output, (Stream::Stdout, &mut |_| {}), false)
}

fn run_streaming_command(
    root: &Path,
    args: &[&str],
    env: &[(&str, &std::ffi::OsStr)],
    should_cancel: &dyn Fn() -> bool,
    on_output: &dyn Fn(String),
    (capture_stream, capture): (Stream, &mut dyn FnMut(&str)),
    silent: bool,
) -> IdeResult<()> {
    if should_cancel() {
        return Err(IdeError::cancelled());
    }
    let _command = gate(root, writes_index_streaming(args));
    let mut cmd = command(root)?;
    for (k, v) in env {
        cmd.env(k, v);
    }
    let ticket = env.iter().find(|(key, _)| *key == ide_core::process::ASKPASS_SCOPE_ENV).map(|(_, value)| *value);
    if let Some(ticket) = ticket {
        // Git's environment takes precedence over even command-scoped sslVerify
        // and sslCAInfo. A forge account always requires verified TLS.
        cmd.env_remove("GIT_SSL_NO_VERIFY").env_remove("GIT_SSL_CAINFO").env_remove("GIT_SSL_CAPATH");
        // Scoped Linux requests use the authenticated local transport. Neither
        // Git nor its hooks need the unrelated interactive askpass server key.
        #[cfg(target_os = "linux")]
        if !ticket.to_string_lossy().ends_with(ide_core::process::ASKPASS_SCOPE_OPEN) {
            cmd.env_remove("OPENIDEA_ASKPASS_TOKEN");
        }
        #[cfg(not(target_os = "linux"))]
        let _ = ticket;
    }
    if silent {
        suppress_credential_prompts(&mut cmd);
    }
    add_args(&mut cmd, args);
    stream_command(cmd, args, should_cancel, on_output, (capture_stream, capture))
}

/// The distro's own git through `wsl.exe`, started in `cwd` (a Linux path): a folder inside a WSL
/// distro gets that machine's git, SSH keys and configuration, not the Windows ones. `env` reaches git too.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn wsl_git_command(distro: &str, cwd: &str, env: &[(&str, &std::ffi::OsStr)]) -> Command {
    let mut cmd = Command::new(ide_core::wsl::EXE);
    cmd.args(["-d", distro, "--cd", cwd, "--exec", "git", "-c", "core.quotepath=off", "-c", "color.ui=false"]);
    // `WSL_UTF8`: wsl.exe's own messages (an unknown distro) in UTF-8 rather than UTF-16.
    cmd.env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C").env("LANG", "C").env("WSL_UTF8", "1");
    // Windows variables reach the Linux process only when WSLENV names them.
    let mut shared = std::env::var("WSLENV").unwrap_or_default();
    cmd.envs(env.iter().copied());
    for name in ["GIT_TERMINAL_PROMPT", "LC_ALL", "LANG"].into_iter().chain(env.iter().map(|(name, _)| *name)) {
        if !shared.split(':').any(|entry| entry.split('/').next() == Some(name)) {
            if !shared.is_empty() {
                shared.push(':');
            }
            shared.push_str(name);
        }
    }
    cmd.env("WSLENV", shared);
    ide_core::process::prepare(&mut cmd);
    cmd
}

/// Streams a prepared git command (`args` are its git arguments, already added) like [`run_streaming`].
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn run_streaming_prepared(
    cmd: Command,
    args: &[&str],
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    stream_command(cmd, args, &|| cancel.is_cancelled(), on_output, (Stream::Stdout, &mut |_| {}))
}

fn stream_command(
    mut cmd: Command,
    args: &[&str],
    should_cancel: &dyn Fn() -> bool,
    on_output: &dyn Fn(String),
    (capture_stream, capture): (Stream, &mut dyn FnMut(&str)),
) -> IdeResult<()> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    own_group(&mut cmd);
    tracing::debug!(?args, "git (streaming)");
    let mut session = CommandSession::start(&mut cmd);
    let mut child = cmd.spawn().map_err(spawn_error)?;
    let tree = ChildTree::follow(&child);

    let (tx, rx) = mpsc::channel::<Event>();
    let mut readers = Vec::new();
    if let Some(out) = child.stdout.take() {
        readers.push(spawn_reader(out, tx.clone(), Stream::Stdout));
    }
    if let Some(err) = child.stderr.take() {
        readers.push(spawn_reader(err, tx.clone(), Stream::Stderr));
    }
    drop(tx);

    // Keep the tail of stderr and machine-readable failures from stdout.
    let mut stderr_tail: Vec<String> = Vec::new();
    let mut diagnostics: Vec<String> = Vec::new();
    let mut open = readers.len();
    while open > 0 {
        if should_cancel() {
            tree.terminate(&mut child, KILL_GRACE);
            for r in readers {
                let _ = r.join();
            }
            return Err(IdeError::cancelled());
        }
        match rx.recv_timeout(Duration::from_millis(40)) {
            Ok(Event::Line(stream, line)) => {
                if stream == capture_stream {
                    capture(&line);
                }
                if stream == Stream::Stderr {
                    stderr_tail.push(line.clone());
                    if stderr_tail.len() > 40 {
                        stderr_tail.remove(0);
                    }
                } else if (line.starts_with("CONFLICT") || (args.first() == Some(&"push") && line.starts_with("!\t")))
                    && diagnostics.len() < 40
                {
                    diagnostics.push(line.clone());
                }
                on_output(line);
            }
            Ok(Event::Closed) => open -= 1,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // Pipes are closed; the process is exiting. Still honour cancellation while waiting.
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if should_cancel() {
            tree.terminate(&mut child, KILL_GRACE);
            return Err(IdeError::cancelled());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    for r in readers {
        let _ = r.join();
    }
    if status.success() {
        session.finish(true, &stderr_tail.join("\n"));
        return Ok(());
    }
    let relevant: Vec<&str> =
        diagnostics.iter().chain(stderr_tail.iter()).map(String::as_str).filter(|l| !is_progress_line(l)).collect();
    let msg = relevant.join("\n");
    session.finish(false, &stderr_tail.join("\n"));
    Err(failure(args, msg.as_bytes(), b"", status.code()))
}

fn is_progress_line(line: &str) -> bool {
    let progress_prefixes = [
        "remote: Counting",
        "remote: Compressing",
        "remote: Enumerating",
        "remote: Total",
        "Counting objects",
        "Compressing objects",
        "Enumerating objects",
        "Receiving objects",
        "Resolving deltas",
        "Writing objects",
        "Delta compression",
        "Unpacking objects",
    ];
    progress_prefixes.iter().any(|p| line.starts_with(p))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stream {
    Stdout,
    Stderr,
}

enum Event {
    Line(Stream, String),
    Closed,
}

fn spawn_reader(
    mut pipe: impl Read + Send + 'static,
    tx: mpsc::Sender<Event>,
    stream: Stream,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        let mut pending: Vec<u8> = Vec::new();
        let flush = |pending: &mut Vec<u8>| {
            if !pending.is_empty() {
                let line = String::from_utf8_lossy(pending).trim_end().to_string();
                pending.clear();
                if !line.is_empty() {
                    let _ = tx.send(Event::Line(stream, line));
                }
            }
        };
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for &b in &buf[..n] {
                        if b == b'\n' || b == b'\r' {
                            flush(&mut pending);
                        } else {
                            pending.push(b);
                        }
                    }
                }
            }
        }
        flush(&mut pending);
        let _ = tx.send(Event::Closed);
    })
}
