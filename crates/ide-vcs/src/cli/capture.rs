//! Running Git to its end and keeping the output.

use super::{Credentials, Output, add_args, command, run_capture, run_with_saved_credentials_raw};
use crate::cli::errors::failure;
use crate::cli::session::CommandSession;
use ide_core::process::{ChildTree, own_group};
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;

/// How long a cancelled git's process group (remote helpers, `ssh`, credential helpers) gets
/// to exit on `SIGTERM` before `SIGKILL`: git removes its `index.lock` on `SIGTERM`.
pub(super) const KILL_GRACE: Duration = Duration::from_millis(20);

/// Longest the wait for a captured child sleeps before it looks at cancellation again.
const POLL: Duration = Duration::from_millis(20);

/// A throwaway index file in the repository's Git directory.
pub(crate) struct TempIndex(PathBuf);

impl TempIndex {
    pub(crate) fn new(repo: &crate::api::Repo) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        Self(repo.git_dir.join(format!("openidea-index-{}-{n}", std::process::id())))
    }

    pub(crate) fn env(&self) -> [(&'static str, &std::ffi::OsStr); 1] {
        [("GIT_INDEX_FILE", self.0.as_os_str())]
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
        let _ = std::fs::remove_file(self.0.with_extension("lock"));
    }
}

/// Captures binary/NUL-delimited read output while allowing cancellation to kill git.
pub(crate) fn run_cancellable(root: &Path, args: &[&str], cancel: &CancellationToken) -> IdeResult<Output> {
    let out = run_cancellable_raw(root, args, cancel)?;
    if out.code == Some(0) { Ok(out) } else { Err(failure(args, &out.stderr, &out.stdout, out.code)) }
}

/// Cancellable capture preserving exit codes for commands with documented non-error states.
pub(crate) fn run_cancellable_raw(root: &Path, args: &[&str], cancel: &CancellationToken) -> IdeResult<Output> {
    run_cancellable_raw_stdin(root, args, None, cancel)
}

/// Like `run_cancellable`, feeding `stdin` to git. Revisions and paths passed through
/// `--stdin` are not bound by the command-line length limit (Windows: ~32K characters).
pub(crate) fn run_cancellable_stdin(
    root: &Path,
    args: &[&str],
    stdin: &[u8],
    cancel: &CancellationToken,
) -> IdeResult<Output> {
    let out = run_cancellable_raw_stdin(root, args, Some(stdin), cancel)?;
    if out.code == Some(0) { Ok(out) } else { Err(failure(args, &out.stderr, &out.stdout, out.code)) }
}

fn run_cancellable_raw_stdin(
    root: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    cancel: &CancellationToken,
) -> IdeResult<Output> {
    run_capture(root, args, stdin, cancel, usize::MAX, Credentials::Interactive, &[])
}

/// Cancellable capture with bounded stdout and stderr; stops git on overflow.
pub(crate) fn run_bounded(root: &Path, args: &[&str], cancel: &CancellationToken, max: usize) -> IdeResult<Output> {
    run_bounded_env(root, args, cancel, max, &[])
}

pub(crate) fn run_bounded_env(
    root: &Path,
    args: &[&str],
    cancel: &CancellationToken,
    max: usize,
    env: &[(&str, &std::ffi::OsStr)],
) -> IdeResult<Output> {
    let out = run_capture(root, args, None, cancel, max, Credentials::Interactive, env)?;
    if out.code == Some(0) { Ok(out) } else { Err(failure(args, &out.stderr, &out.stdout, out.code)) }
}

pub(crate) fn run_bounded_with_input(
    root: &Path,
    args: &[&str],
    input: &[u8],
    max: usize,
    env: &[(&str, &std::ffi::OsStr)],
) -> IdeResult<Output> {
    run_capture(root, args, Some(input), &CancellationToken::new(), max, Credentials::Saved, env)
}

/// Quiet transport that may still obtain credentials from the IDE's saved store.
pub(crate) fn run_with_saved_credentials(root: &Path, args: &[&str], cancel: &CancellationToken) -> IdeResult<Output> {
    let out = run_with_saved_credentials_raw(root, args, cancel)?;
    if out.code == Some(0) { Ok(out) } else { Err(failure(args, &out.stderr, &out.stdout, out.code)) }
}

pub(super) enum StdoutSink<'a> {
    Buffer { max: usize },
    Lines(&'a mut (dyn FnMut(&[u8]) + Send)),
}

pub(crate) fn capture_command(
    cmd: Command,
    stdin: Option<&[u8]>,
    cancel: &CancellationToken,
    max: usize,
    program: &str,
) -> IdeResult<Output> {
    capture_with_stdout(cmd, stdin, cancel, StdoutSink::Buffer { max }, max, true, program)
}

pub(super) fn capture_with_stdout(
    mut cmd: Command,
    stdin: Option<&[u8]>,
    cancel: &CancellationToken,
    stdout_sink: StdoutSink<'_>,
    stderr_max: usize,
    fail_on_stderr_overflow: bool,
    program: &str,
) -> IdeResult<Output> {
    use std::io::BufRead;
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let overflow = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    own_group(&mut cmd);
    cmd.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            IdeError::unavailable(format!("could not run {program}: {error}"))
        } else {
            error.into()
        }
    })?;
    let tree = ChildTree::follow(&child);
    let stdout_pipe = child.stdout.take().expect("piped stdout");
    let mut stderr_pipe = child.stderr.take().expect("piped stderr");
    let stdin_pipe = child.stdin.take();
    std::thread::scope(|scope| {
        let writer = match (stdin, stdin_pipe) {
            (Some(data), Some(mut pipe)) => Some(scope.spawn(move || {
                // A broken pipe just means git stopped reading early; its exit status tells the story.
                let _ = pipe.write_all(data);
            })),
            _ => None,
        };
        // When both readers finish, their senders disconnect the channel and wake the child wait.
        let (closed_tx, closed) = mpsc::channel::<()>();
        let out_closed = closed_tx.clone();
        let out_overflow = overflow.clone();
        let stdout_max = match stdout_sink {
            StdoutSink::Buffer { max } => max,
            StdoutSink::Lines(_) => stderr_max,
        };
        let stdout = scope.spawn(move || {
            let _closed_tx = out_closed;
            match stdout_sink {
                StdoutSink::Buffer { max } => {
                    let mut pipe = stdout_pipe;
                    let mut bytes = Vec::new();
                    (&mut pipe).take(max.saturating_add(1) as u64).read_to_end(&mut bytes)?;
                    if bytes.len() > max {
                        out_overflow.store(true, std::sync::atomic::Ordering::Release);
                        std::io::copy(&mut pipe, &mut std::io::sink())?;
                    }
                    Ok::<_, std::io::Error>(bytes)
                }
                StdoutSink::Lines(on_line) => {
                    let mut reader = std::io::BufReader::with_capacity(1 << 16, stdout_pipe);
                    let mut carry = Vec::new();
                    loop {
                        if cancel.is_cancelled() {
                            break;
                        }
                        let buf = reader.fill_buf()?;
                        if buf.is_empty() {
                            if !carry.is_empty() {
                                on_line(&carry);
                            }
                            break;
                        }
                        let mut consumed = 0;
                        while let Some(pos) = buf[consumed..].iter().position(|&b| b == b'\n') {
                            let end = consumed + pos + 1;
                            if carry.is_empty() {
                                on_line(&buf[consumed..end]);
                            } else {
                                carry.extend_from_slice(&buf[consumed..end]);
                                on_line(&carry);
                                carry.clear();
                            }
                            consumed = end;
                        }
                        if consumed < buf.len() {
                            carry.extend_from_slice(&buf[consumed..]);
                        }
                        let len = buf.len();
                        reader.consume(len);
                    }
                    Ok(Vec::new())
                }
            }
        });
        let err_overflow = overflow.clone();
        let stderr = scope.spawn(move || {
            let _closed_tx = closed_tx;
            let mut bytes = Vec::new();
            (&mut stderr_pipe).take(stderr_max.saturating_add(1) as u64).read_to_end(&mut bytes)?;
            if bytes.len() > stderr_max {
                if fail_on_stderr_overflow {
                    err_overflow.store(true, std::sync::atomic::Ordering::Release);
                } else {
                    bytes.truncate(stderr_max);
                }
                std::io::copy(&mut stderr_pipe, &mut std::io::sink())?;
            }
            Ok::<_, std::io::Error>(bytes)
        });
        let mut pipes_open = true;
        let mut backoff = Duration::from_micros(100);
        let status = loop {
            if cancel.is_cancelled() || overflow.load(std::sync::atomic::Ordering::Acquire) {
                tree.terminate(&mut child, KILL_GRACE);
                let _ = stdout.join();
                let _ = stderr.join();
                if let Some(w) = writer {
                    let _ = w.join();
                }
                return Err(if cancel.is_cancelled() {
                    IdeError::cancelled()
                } else {
                    IdeError::invalid(format!("{program} output exceeds {stdout_max} bytes"))
                });
            }
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if pipes_open {
                // Cancellation and overflow are only noticed between wake-ups, so wait at most one
                // `POLL` for them; the pipes closing ends the wait at once.
                pipes_open = !matches!(closed.recv_timeout(POLL), Err(mpsc::RecvTimeoutError::Disconnected));
            } else {
                // Reap promptly after EOF, but back off if the child keeps running without its pipes.
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(POLL);
            }
        };
        if let Some(w) = writer {
            let _ = w.join();
        }
        let join = |thread: std::thread::ScopedJoinHandle<'_, std::io::Result<Vec<u8>>>| {
            thread
                .join()
                .map_err(|_| IdeError::internal(format!("{program} output reader panicked")))?
                .map_err(IdeError::from)
        };
        let out = Output { stdout: join(stdout)?, stderr: join(stderr)?, code: status.code() };
        if out.stdout.len() > stdout_max || (fail_on_stderr_overflow && out.stderr.len() > stderr_max) {
            return Err(IdeError::invalid(format!("{program} output exceeds {stdout_max} bytes")));
        }
        Ok(out)
    })
}

/// Hands git's stdout to `on_line` one line at a time (each with its `\n`, if any) instead
/// of holding it, for output too large to keep; cancellation kills git. Fails like
/// [`run_cancellable`] on a non-zero exit status.
pub(crate) fn run_cancellable_lines(
    root: &Path,
    args: &[&str],
    cancel: &CancellationToken,
    on_line: &mut (dyn FnMut(&[u8]) + Send),
) -> IdeResult<()> {
    const STDERR_MAX: usize = 1 << 20;
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let mut cmd = command(root)?;
    add_args(&mut cmd, args);
    let mut session = CommandSession::start(&mut cmd);
    let out = capture_with_stdout(cmd, None, cancel, StdoutSink::Lines(on_line), STDERR_MAX, false, "git")?;
    session.finish(out.code == Some(0), &String::from_utf8_lossy(&out.stderr));
    if out.code == Some(0) { Ok(()) } else { Err(failure(args, &out.stderr, b"", out.code)) }
}
