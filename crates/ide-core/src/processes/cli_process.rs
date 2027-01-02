//! Runs a tool's CLI (`docker`, `gh`, `adb`) as a child process: bounded runs that collect
//! its output, and cancellable streams that hand over its output line by line.
//!
//! Every child leads its own process group ([`own_group`]), so cancelling or timing out
//! reaches what it started in turn (`gh` → `git`, `docker` → CLI plugins such as compose).
//! They get [`KILL_GRACE`] to exit on `SIGTERM` and clean up (git removes its lock files)
//! before `SIGKILL`.

use crate::process::{own_group, prepare, terminate_tree};
use crate::{CancellationToken, IdeError, IdeResult};
use parking_lot::Mutex;
use std::borrow::Cow;
use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// How long a cancelled or timed-out child's process group gets to exit on `SIGTERM`
/// before `SIGKILL`.
const KILL_GRACE: Duration = Duration::from_millis(20);

/// How long output may keep arriving after the child exits before a run stops reading it.
/// Absolute: a descendant that keeps writing must not hold the call open.
pub const OUTPUT_AFTER_EXIT: Duration = Duration::from_secs(1);

/// How many of a streamed child's last non-blank stderr lines are kept for its error message.
const STDERR_TAIL: usize = 20;

/// How a tool's output bytes become text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decoding {
    /// [`decode_tool_output`](crate::output_encoding::decode_tool_output): UTF-8, and on
    /// Windows the system code page for what is not.
    ToolOutput,
    /// UTF-8, invalid bytes replaced by U+FFFD.
    Utf8Lossy,
}

impl Decoding {
    fn decode(self, bytes: &[u8]) -> Cow<'_, str> {
        match self {
            Decoding::ToolOutput => Cow::Owned(crate::output_encoding::decode_tool_output(bytes)),
            Decoding::Utf8Lossy => String::from_utf8_lossy(bytes),
        }
    }
}

/// What a child's stdin is fed with, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input<'a> {
    /// Written before the output is read, then closed: only for input small enough
    /// (a password) to fit the pipe, as a full pipe blocks the caller.
    Inline(&'a str),
    /// Written by a thread of its own, then closed: a large body must not block on a full
    /// pipe while the child is not reading yet.
    Threaded(&'a str),
}

/// How a streamed child's `\r` is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarriageReturn {
    /// Ends a line like `\n`: progress output rewrites its line in place.
    EndsLine,
    /// Is dropped; only `\n` ends a line.
    Dropped,
}

/// What a bounded run collected.
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
}

/// Which pipe a streamed line came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// One tool's CLI: its name for error messages and how its output is decoded.
#[derive(Clone, Copy, Debug)]
pub struct CliTool {
    name: &'static str,
    decoding: Decoding,
    log_args: bool,
}

/// A running child as the log names it.
struct Started {
    tool: CliTool,
    pid: u32,
    at: Instant,
}

impl Started {
    fn ended(&self, status: ExitStatus) {
        tracing::debug!(pid = self.pid, %status, ms = self.at.elapsed().as_millis() as u64, "{} ended", self.tool.name);
    }

    fn stopped(&self, why: &str) {
        tracing::debug!(pid = self.pid, ms = self.at.elapsed().as_millis() as u64, "{} stopped: {why}", self.tool.name);
    }
}

impl CliTool {
    pub const fn new(name: &'static str, decoding: Decoding) -> Self {
        Self { name, decoding, log_args: false }
    }

    /// The log gets the arguments too, at level debug: for a tool that never has a secret among them.
    pub const fn with_args_in_log(self) -> Self {
        Self { log_args: true, ..self }
    }

    fn spawn(self, cmd: &mut Command) -> IdeResult<(Child, Started)> {
        let child = cmd.spawn().map_err(|e| IdeError::unavailable(format!("could not run {}: {e}", self.name)))?;
        let pid = child.id();
        if self.log_args {
            tracing::debug!(pid, args = ?cmd.get_args().collect::<Vec<_>>(), "{} started", self.name);
        } else {
            tracing::debug!(pid, "{} started", self.name);
        }
        Ok((child, Started { tool: self, pid, at: Instant::now() }))
    }

    /// Pipes stdout and stderr, closes stdin and starts the child in its own process group.
    fn configure(cmd: &mut Command) {
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        prepare(own_group(cmd));
    }

    /// Runs `cmd` to completion. Fails when it outlives `timeout` or `cancel` fires;
    /// a non-zero exit is reported in [`Output::success`], not as an error.
    pub fn run(self, cmd: Command, timeout: Duration, cancel: Option<&CancellationToken>) -> IdeResult<Output> {
        self.run_with_input(cmd, None, timeout, cancel)
    }

    /// [`run`](Self::run) with `input` written to the child's stdin and then closed.
    pub fn run_with_input(
        self,
        mut cmd: Command,
        input: Option<Input>,
        timeout: Duration,
        cancel: Option<&CancellationToken>,
    ) -> IdeResult<Output> {
        Self::configure(&mut cmd);
        if input.is_some() {
            cmd.stdin(Stdio::piped());
        }
        let (mut child, started) = self.spawn(&mut cmd)?;
        match (input, child.stdin.take()) {
            (Some(Input::Inline(text)), Some(mut stdin)) => {
                // Dropping `stdin` afterwards closes it, so the CLI sees EOF.
                let _ = stdin.write_all(text.as_bytes());
            }
            (Some(Input::Threaded(text)), Some(mut stdin)) => {
                let text = text.to_owned();
                std::thread::spawn(move || {
                    let _ = stdin.write_all(text.as_bytes());
                });
            }
            _ => {}
        }
        let decoding = self.decoding;
        let out = child.stdout.take().map(read_shared);
        let err = child.stderr.take().map(read_shared);
        let deadline = Instant::now() + timeout;
        let status = loop {
            if let Some(status) = child.try_wait()? {
                started.ended(status);
                break status;
            }
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                started.stopped("cancelled");
                terminate_tree(&mut child, KILL_GRACE);
                return Err(IdeError::cancelled());
            }
            if Instant::now() >= deadline {
                started.stopped("no answer in time");
                terminate_tree(&mut child, KILL_GRACE);
                return Err(IdeError::unavailable(format!("{} did not respond in time", self.name)));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let drain_until = Instant::now() + OUTPUT_AFTER_EXIT;
        Ok(Output {
            stdout: collect_shared(out, drain_until, decoding),
            stderr: collect_shared(err, drain_until, decoding),
            success: status.success(),
        })
    }

    /// Runs `cmd`, handing every output line to `on_line` until it exits or `cancel`
    /// fires. Returns whether it exited successfully plus the last stderr lines.
    pub fn stream(
        self,
        cmd: Command,
        cancel: &CancellationToken,
        on_line: &mut dyn FnMut(Stream, String),
    ) -> IdeResult<(bool, Vec<String>)> {
        let mut lines = self.lines(cmd, cancel, CarriageReturn::EndsLine)?;
        let mut stderr_tail: Vec<String> = Vec::new();
        loop {
            match lines.poll(cancel, Duration::from_millis(50))? {
                Poll::Line(stream, line) => {
                    if stream == Stream::Stderr && !line.trim().is_empty() {
                        keep_stderr_line(&mut stderr_tail, line.clone());
                    }
                    on_line(stream, line);
                }
                Poll::Closed | Poll::Timeout => {}
                Poll::Finished => break,
            }
        }
        Ok((lines.finish(cancel)?.success(), stderr_tail))
    }

    /// Starts `cmd` with a reader thread per pipe, for a caller that drives the loop itself
    /// (see [`Lines::poll`]). Fails when `cancel` has already fired, without starting it.
    pub fn lines(self, mut cmd: Command, cancel: &CancellationToken, cr: CarriageReturn) -> IdeResult<Lines> {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        Self::configure(&mut cmd);
        let (mut child, started) = self.spawn(&mut cmd)?;
        let (tx, rx) = mpsc::channel::<Event>();
        let mut open = 0;
        if let Some(out) = child.stdout.take() {
            spawn_reader(out, tx.clone(), Stream::Stdout, self.decoding, cr);
            open += 1;
        }
        if let Some(err) = child.stderr.take() {
            spawn_reader(err, tx.clone(), Stream::Stderr, self.decoding, cr);
            open += 1;
        }
        drop(tx);
        Ok(Lines { child, started, rx, open, exited_at: None })
    }
}

/// Appends a stderr line to `tail`, which keeps only the last [`STDERR_TAIL`].
pub fn keep_stderr_line(tail: &mut Vec<String>, line: String) {
    tail.push(line);
    if tail.len() > STDERR_TAIL {
        tail.remove(0);
    }
}

/// A pipe of a child that is read while the child runs, for a caller that drives its own loop. A thread that reads to
/// the end and is joined waits for ever when a program the child left running holds the pipe.
pub struct PipeReader(SharedPipe);

impl PipeReader {
    pub fn start(pipe: impl Read + Send + 'static) -> Self {
        Self(read_shared(pipe))
    }

    /// What the child wrote; call it once the child has exited.
    pub fn finish(self) -> Vec<u8> {
        collect_bytes(self.0, Instant::now() + OUTPUT_AFTER_EXIT)
    }
}

type SharedPipe = (Arc<Mutex<Vec<u8>>>, mpsc::Receiver<()>);

fn read_shared(mut pipe: impl Read + Send + 'static) -> SharedPipe {
    let buf = Arc::new(Mutex::new(Vec::new()));
    let out = buf.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut tmp = [0u8; 8192];
        loop {
            match pipe.read(&mut tmp) {
                Ok(0) | Err(_) => break,
                Ok(n) => out.lock().extend_from_slice(&tmp[..n]),
            }
        }
        let _ = tx.send(());
    });
    (buf, rx)
}

fn collect_shared(pipe: Option<SharedPipe>, deadline: Instant, decoding: Decoding) -> String {
    pipe.map_or_else(String::new, |pipe| decoding.decode(&collect_bytes(pipe, deadline)).into_owned())
}

fn collect_bytes((buf, rx): SharedPipe, deadline: Instant) -> Vec<u8> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        let _ = rx.try_recv();
    } else {
        let _ = rx.recv_timeout(left);
    }
    std::mem::take(&mut *buf.lock())
}

enum Event {
    Line(Stream, String),
    Closed,
}

fn spawn_reader(
    mut pipe: impl Read + Send + 'static,
    tx: mpsc::Sender<Event>,
    stream: Stream,
    decoding: Decoding,
    cr: CarriageReturn,
) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        let mut pending: Vec<u8> = Vec::new();
        let flush = |pending: &mut Vec<u8>| {
            if !pending.is_empty() {
                let line = decoding.decode(pending).trim_end().to_string();
                pending.clear();
                let _ = tx.send(Event::Line(stream, line));
            }
        };
        loop {
            match pipe.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    for &b in &buf[..n] {
                        if b == b'\n' || (b == b'\r' && cr == CarriageReturn::EndsLine) {
                            flush(&mut pending);
                        } else if b != b'\r' {
                            pending.push(b);
                        }
                    }
                }
            }
        }
        flush(&mut pending);
        let _ = tx.send(Event::Closed);
    });
}

/// A running child whose output lines are read by threads: see [`CliTool::lines`].
pub struct Lines {
    child: Child,
    started: Started,
    rx: mpsc::Receiver<Event>,
    /// Pipes whose reader has not reported its end yet.
    open: usize,
    /// When [`Child::try_wait`] first reported that the child had exited.
    exited_at: Option<Instant>,
}

/// What [`Lines::poll`] saw.
pub enum Poll {
    Line(Stream, String),
    /// A pipe reached its end.
    Closed,
    /// Nothing arrived within the wait.
    Timeout,
    /// Every pipe is at its end.
    Finished,
}

impl Lines {
    /// Waits up to `wait` for the next line. Fails, after killing the child, when `cancel` has fired.
    /// After the child exits, reading stops after a short absolute drain even if a descendant still
    /// holds a pipe.
    pub fn poll(&mut self, cancel: &CancellationToken, wait: Duration) -> IdeResult<Poll> {
        if self.open == 0 {
            return Ok(Poll::Finished);
        }
        if cancel.is_cancelled() {
            self.started.stopped("cancelled");
            terminate_tree(&mut self.child, KILL_GRACE);
            return Err(IdeError::cancelled());
        }
        self.note_exit()?;
        if self.drain_expired() {
            return Ok(Poll::Finished);
        }
        let wait = match self.exited_at {
            Some(at) => wait.min(OUTPUT_AFTER_EXIT.saturating_sub(at.elapsed())),
            None => wait,
        };
        match self.rx.recv_timeout(wait) {
            Ok(Event::Line(stream, line)) => Ok(Poll::Line(stream, line)),
            Ok(Event::Closed) => {
                self.open -= 1;
                Ok(Poll::Closed)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.note_exit()?;
                if self.drain_expired() { Ok(Poll::Finished) } else { Ok(Poll::Timeout) }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                self.open = 0;
                Ok(Poll::Finished)
            }
        }
    }

    fn note_exit(&mut self) -> IdeResult<()> {
        if self.exited_at.is_none() && self.child.try_wait()?.is_some() {
            self.exited_at = Some(Instant::now());
        }
        Ok(())
    }

    fn drain_expired(&self) -> bool {
        self.exited_at.is_some_and(|at| at.elapsed() >= OUTPUT_AFTER_EXIT)
    }

    /// Waits for the child to exit and returns how it exited. Fails, after killing it, when
    /// `cancel` fires first.
    pub fn finish(mut self, cancel: &CancellationToken) -> IdeResult<ExitStatus> {
        let status = loop {
            if let Some(status) = self.child.try_wait()? {
                self.started.ended(status);
                break status;
            }
            if cancel.is_cancelled() {
                self.started.stopped("cancelled");
                terminate_tree(&mut self.child, KILL_GRACE);
                return Err(IdeError::cancelled());
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        Ok(status)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::error::ErrorKind;
    use crate::process::process_alive;

    const TOOL: CliTool = CliTool::new("sh", Decoding::Utf8Lossy);
    const LONG: Duration = Duration::from_secs(30);

    fn sh(script: &str) -> Command {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    }

    fn finish_within<T: Send + 'static>(limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        rx.recv_timeout(limit).unwrap_or_else(|_| panic!("did not return within {limit:?}"))
    }

    /// What `work` writes to the log at level debug, without the times.
    fn logged(work: impl FnOnce()) -> String {
        #[derive(Clone, Default)]
        struct Buffer(Arc<Mutex<Vec<u8>>>);
        impl Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let buffer = Buffer::default();
        let writer = buffer.clone();
        let log = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(log, work);
        String::from_utf8(buffer.0.lock().clone()).unwrap()
    }

    #[test]
    fn the_log_has_how_a_run_ended_and_the_arguments_only_where_asked() {
        let cancel = CancellationToken::new();
        let run = logged(|| {
            TOOL.run(sh("exit 3"), LONG, None).unwrap();
        });
        assert!(run.contains("sh ended") && run.contains("status=exit status: 3"), "{run}");
        assert!(!run.contains("exit 3"), "the arguments of a tool may hold a secret: {run}");

        let stream = logged(|| {
            TOOL.with_args_in_log().stream(sh("exit 4"), &cancel, &mut |_, _| {}).unwrap();
        });
        assert!(stream.contains(r#"args=["-c", "exit 4"]"#) && stream.contains("status=exit status: 4"), "{stream}");

        let late = logged(|| {
            assert!(TOOL.run(sh("sleep 30"), Duration::from_millis(20), None).is_err());
        });
        assert!(late.contains("sh stopped: no answer in time"), "{late}");
    }

    fn kill_recorded_pid(pid_file: &std::path::Path) {
        if let Ok(text) = std::fs::read_to_string(pid_file)
            && let Ok(pid) = text.trim().parse::<i32>()
        {
            // SAFETY: SIGKILL of the leftover descendant this test started.
            unsafe {
                libc::kill(pid, libc::SIGKILL);
            }
        }
    }

    struct KillRecordedPid(std::path::PathBuf);
    impl Drop for KillRecordedPid {
        fn drop(&mut self) {
            kill_recorded_pid(&self.0);
        }
    }

    #[test]
    fn a_run_returns_when_a_descendant_holds_the_pipe() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let cmd = sh(&format!("echo hi; (sleep 30 & echo $! > '{}'); exit 0", pid_file.display()));
        let _cleanup = KillRecordedPid(pid_file);
        let started = Instant::now();
        let out = finish_within(Duration::from_secs(3), move || TOOL.run(cmd, Duration::from_secs(5), None).unwrap());
        assert_eq!(out.stdout, "hi\n");
        assert!(out.success);
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    }

    #[test]
    fn a_run_returns_when_a_descendant_keeps_writing() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let cmd = sh(&format!(
            "echo hi; (while :; do echo y; sleep 0.05; done & echo $! > '{}'); exit 0",
            pid_file.display()
        ));
        let _cleanup = KillRecordedPid(pid_file);
        let started = Instant::now();
        let out = finish_within(Duration::from_secs(3), move || TOOL.run(cmd, Duration::from_secs(5), None).unwrap());
        assert!(out.stdout.starts_with("hi\n"), "{:?}", out.stdout);
        assert!(out.success);
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    }

    #[test]
    fn a_stream_returns_when_a_descendant_holds_the_pipe() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let cmd = sh(&format!("echo hi; (sleep 30 & echo $! > '{}'); exit 0", pid_file.display()));
        let _cleanup = KillRecordedPid(pid_file);
        let started = Instant::now();
        let (ok, lines) = finish_within(Duration::from_secs(3), move || {
            let mut lines = Vec::new();
            let (ok, _) = TOOL.stream(cmd, &CancellationToken::new(), &mut |_, line| lines.push(line)).unwrap();
            (ok, lines)
        });
        assert!(ok);
        assert_eq!(lines, ["hi"]);
        assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
    }

    /// A script that records its pid in `name`'s file, then runs `rest`.
    fn recording_pid(name: &str, rest: &str) -> (Command, std::path::PathBuf) {
        let file = std::env::temp_dir().join(format!("openidea-process-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        (sh(&format!("echo $$ > '{0}.tmp' && mv '{0}.tmp' '{0}'; {rest}", file.display())), file)
    }

    fn recorded_pid(file: &std::path::Path) -> u32 {
        let pid = std::fs::read_to_string(file).unwrap().trim().parse().unwrap();
        let _ = std::fs::remove_file(file);
        pid
    }

    /// Cancels `cancel` once the script has recorded its pid.
    fn cancel_when_recorded(file: &std::path::Path, cancel: &CancellationToken) {
        let (file, cancel) = (file.to_owned(), cancel.clone());
        std::thread::spawn(move || {
            while !file.exists() {
                std::thread::sleep(Duration::from_millis(5));
            }
            cancel.cancel();
        });
    }

    fn assert_gone(pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while process_alive(pid) {
            assert!(Instant::now() < deadline, "process {pid} survived");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn the_exit_status_is_reported_not_raised() {
        assert!(TOOL.run(sh("exit 0"), LONG, None).unwrap().success);
        assert!(!TOOL.run(sh("exit 3"), LONG, None).unwrap().success);
    }

    #[test]
    fn both_streams_are_captured_separately_and_in_order() {
        let out = TOOL.run(sh("printf 'a\\nb\\nc\\n'; printf 'x\\ny\\n' >&2"), LONG, None).unwrap();
        assert_eq!(out.stdout, "a\nb\nc\n");
        assert_eq!(out.stderr, "x\ny\n");
        assert!(out.success);
    }

    #[test]
    fn invalid_utf8_is_replaced_in_collected_output() {
        let out = TOOL.run(sh("printf 'ok\\n\\377\\n'; printf 'a\\377b' >&2"), LONG, None).unwrap();
        assert_eq!(out.stdout, "ok\n\u{FFFD}\n");
        assert_eq!(out.stderr, "a\u{FFFD}b");
    }

    #[test]
    fn without_input_stdin_is_closed() {
        assert_eq!(TOOL.run(sh("cat; echo done"), LONG, None).unwrap().stdout, "done\n");
    }

    #[test]
    fn input_reaches_the_child_stdin_and_is_then_closed() {
        for input in [Input::Inline("secret\nmore"), Input::Threaded("secret\nmore")] {
            let out = TOOL.run_with_input(sh("cat"), Some(input), LONG, None).unwrap();
            assert_eq!(out.stdout, "secret\nmore");
            assert!(out.success);
        }
    }

    #[test]
    fn a_body_larger_than_the_pipe_does_not_block_the_child_output() {
        let body = "0123456789abcdef".repeat(64 * 1024);
        let out = TOOL.run_with_input(sh("cat"), Some(Input::Threaded(&body)), LONG, None).unwrap();
        assert_eq!(out.stdout.len(), body.len());
    }

    #[test]
    fn a_missing_program_is_unavailable() {
        let err = TOOL.run(Command::new("/nonexistent/openidea-tool"), LONG, None).err().unwrap();
        assert_eq!(err.kind, ErrorKind::Unavailable);
        assert_eq!(err.message, "could not run sh: No such file or directory (os error 2)");
    }

    #[test]
    fn a_run_past_its_timeout_fails_and_the_child_is_killed() {
        let (cmd, file) = recording_pid("timeout", "exec sleep 30");
        let err = TOOL.run(cmd, Duration::from_secs(1), None).err().unwrap();
        assert_eq!(err.kind, ErrorKind::Unavailable);
        assert_eq!(err.message, "sh did not respond in time");
        assert_gone(recorded_pid(&file));
    }

    #[test]
    fn a_cancelled_run_fails_and_the_child_is_killed() {
        let (cmd, file) = recording_pid("cancel", "exec sleep 30");
        let cancel = CancellationToken::new();
        cancel_when_recorded(&file, &cancel);
        let err = TOOL.run(cmd, LONG, Some(&cancel)).err().unwrap();
        assert_eq!(err.kind, ErrorKind::Cancelled);
        assert_eq!(err.message, "cancelled");
        assert_gone(recorded_pid(&file));
    }

    fn collect(script: &str) -> (bool, Vec<(Stream, String)>, Vec<String>) {
        let mut lines = Vec::new();
        let (ok, tail) = TOOL.stream(sh(script), &CancellationToken::new(), &mut |s, l| lines.push((s, l))).unwrap();
        (ok, lines, tail)
    }

    fn of(lines: &[(Stream, String)], which: Stream) -> Vec<&str> {
        lines.iter().filter(|(s, _)| *s == which).map(|(_, l)| l.as_str()).collect()
    }

    #[test]
    fn a_stream_splits_lines_at_lf_cr_and_crlf_and_trims_their_ends() {
        let (ok, lines, _) = collect("printf 'a\\nb\\r\\nc\\rd  \\n\\n\\ne'");
        assert!(ok);
        assert_eq!(of(&lines, Stream::Stdout), ["a", "b", "c", "d", "e"]);
        assert!(of(&lines, Stream::Stderr).is_empty());
    }

    #[test]
    fn a_stream_labels_each_line_with_its_pipe() {
        let (_, lines, _) = collect("echo out1; echo err1 >&2; echo out2");
        assert_eq!(of(&lines, Stream::Stdout), ["out1", "out2"]);
        assert_eq!(of(&lines, Stream::Stderr), ["err1"]);
    }

    #[test]
    fn a_stream_reports_the_exit_status() {
        assert!(collect("exit 0").0);
        assert!(!collect("exit 2").0);
    }

    #[test]
    fn a_stream_replaces_invalid_utf8() {
        let (_, lines, _) = collect("printf 'a\\377b\\n'");
        assert_eq!(of(&lines, Stream::Stdout), ["a\u{FFFD}b"]);
    }

    #[test]
    fn a_stream_keeps_the_last_twenty_non_blank_stderr_lines() {
        let (_, lines, tail) = collect("echo '   ' >&2; i=1; while [ $i -le 25 ]; do echo e$i >&2; i=$((i+1)); done");
        let expected: Vec<String> = (6..=25).map(|i| format!("e{i}")).collect();
        assert_eq!(tail, expected);
        assert_eq!(of(&lines, Stream::Stderr).len(), 26, "blank lines are still handed over");
    }

    #[test]
    fn a_stream_cancelled_before_it_starts_does_not_spawn() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let err = TOOL.stream(Command::new("/nonexistent/openidea-tool"), &cancel, &mut |_, _| {}).err().unwrap();
        assert_eq!(err.kind, ErrorKind::Cancelled);
        assert_eq!(err.message, "cancelled");
    }

    #[test]
    fn a_stream_cancelled_while_running_fails_and_the_child_is_killed() {
        let (cmd, file) = recording_pid("stream-cancel", "echo started; exec sleep 30");
        let cancel = CancellationToken::new();
        let err = TOOL.stream(cmd, &cancel, &mut |_, _| cancel.cancel()).err().unwrap();
        assert_eq!(err.kind, ErrorKind::Cancelled);
        assert_eq!(err.message, "cancelled");
        assert_gone(recorded_pid(&file));
    }

    #[test]
    fn a_missing_program_cannot_be_streamed() {
        let err = TOOL
            .stream(Command::new("/nonexistent/openidea-tool"), &CancellationToken::new(), &mut |_, _| {})
            .err()
            .unwrap();
        assert_eq!(err.kind, ErrorKind::Unavailable);
        assert_eq!(err.message, "could not run sh: No such file or directory (os error 2)");
    }
}
