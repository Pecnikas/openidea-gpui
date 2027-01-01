//! Running the program in a terminal for the adapter.

use super::Session;
use crate::session::events::as_typed;
use ide_core::IdeEvent;
use ide_core::event::DebugEvent;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

/// A `runInTerminal` program and the pseudo-terminal it runs in.
pub(crate) struct ProgramTerminal {
    writer: Arc<ide_core::input::InputWriter>,
    killer: Box<dyn portable_pty::ChildKiller + Send + Sync>,
    #[cfg_attr(not(unix), allow(dead_code))]
    pid: Option<u32>,
    /// The exit code and signal, set once the program has exited and been reaped.
    exit: ProgramExit,
    _master: Box<dyn portable_pty::MasterPty + Send>,
}

impl ProgramTerminal {
    pub(crate) fn write(&mut self, text: &str) -> std::io::Result<()> {
        self.writer.write(as_typed(text).as_bytes())
    }

    /// The program's process id while it runs.
    #[cfg_attr(not(unix), allow(dead_code))]
    pub(crate) fn process_id(&self) -> Option<u32> {
        if self.exit.get().is_some() { None } else { self.pid }
    }

    pub(crate) fn kill(&mut self) {
        // After the reap the pid may belong to another process.
        if self.exit.get().is_none() {
            let _ = self.killer.kill();
        }
    }
}

/// Reaps the program as soon as it exits. Until then it stays a zombie that `kill(pid, 0)` still
/// finds: js-debug polls the `processId` it was given and keeps the session (and its terminal)
/// open while that process looks alive, and Stop would wait for it as for a running program.
pub(super) fn reap_on_exit(mut child: Box<dyn portable_pty::Child + Send + Sync>, exit: ProgramExit) {
    let _ = std::thread::Builder::new().name("openidea-debug-reap".into()).spawn(move || {
        let status = child.wait();
        let _ = exit.set(status.map_or((1, None), |status| exit_of(&status)));
    });
}

/// Exit code and signal of a `runInTerminal` program, once it has been reaped.
pub(super) type ProgramExit = Arc<std::sync::OnceLock<(i32, Option<i32>)>>;

/// Exit code and signal as the Run console reports them: a signalled program exits with 128 + signal.
fn exit_of(status: &portable_pty::ExitStatus) -> (i32, Option<i32>) {
    #[cfg(unix)]
    if let Some(sig) = status.signal().and_then(signal_number) {
        return (128 + sig, Some(sig));
    }
    (status.exit_code() as i32, None)
}

/// The number of a signal from the `strsignal` description portable-pty reports.
#[cfg(unix)]
fn signal_number(description: &str) -> Option<i32> {
    (1..32).find(|&sig| {
        // SAFETY: `strsignal` returns a NUL-terminated C string valid until the next call on this
        // thread; it is copied before that.
        let name = unsafe { libc::strsignal(sig) };
        !name.is_null() && unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy() == description
    })
}

/// How long the end of a session waits for the `runInTerminal` program to exit by itself: the
/// adapter may report `terminated` as soon as its debug connection to the program closes.
const PROGRAM_EXIT_WAIT: Duration = Duration::from_secs(2);

/// Waits briefly for the `runInTerminal` program to exit, unless the adapter reported its exit;
/// returns its exit code and signal once it has.
pub(crate) async fn wait_for_program(s: &Arc<Session>) -> Option<(i32, Option<i32>)> {
    let exit = s.program.lock().as_ref().map(|p| p.exit.clone())?;
    let deadline = tokio::time::Instant::now() + PROGRAM_EXIT_WAIT;
    while exit.get().is_none() && !s.exited.load(Ordering::Acquire) && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    exit.get().copied()
}

/// Reports how the `runInTerminal` program exited when its adapter sends `terminated` without
/// `exited` (java-analyzer runs the JVM this way and never reports its exit). The IDE started that
/// program, so its real exit status is known. An adapter-reported exit is never duplicated.
pub(crate) async fn report_program_exit(s: &Arc<Session>) {
    if let Some((code, signal)) = wait_for_program(s).await
        && !s.exited.swap(true, Ordering::AcqRel)
    {
        s.emit(DebugEvent::Exited { code, signal });
    }
}

/// `runInTerminal`: starts the debuggee on a pseudo-terminal, as an IDE terminal would (CodeLLDB
/// starts a launcher that gives the program its terminal, and the program reads input only from
/// a terminal), forwards its output to the console, and keeps the terminal for typed input.
pub(crate) fn run_in_terminal(s: &Arc<Session>, args: &Value) -> Result<Value, String> {
    use ide_core::pty::native_pty_system;
    use portable_pty::{CommandBuilder, PtySize};
    let argv: Vec<String> = args
        .get("args")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    let Some((program, rest)) = argv.split_first() else {
        return Err("runInTerminal without args".into());
    };
    let pair = native_pty_system()
        .openpty(PtySize { rows: 24, cols: 200, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| format!("cannot open a terminal for {program}: {e}"))?;
    #[cfg(unix)]
    let wait_writable = ide_core::input::nonblocking(
        pair.master.as_raw_fd().ok_or_else(|| format!("terminal of {program}: PTY has no file descriptor"))?,
    )
    .map_err(|e| format!("terminal of {program}: {e}"))?;
    #[cfg(unix)]
    let wait_readable = ide_core::input::readable(
        pair.master.as_raw_fd().ok_or_else(|| format!("terminal of {program}: PTY has no file descriptor"))?,
    )
    .map_err(|e| format!("terminal of {program}: {e}"))?;
    let mut cmd = CommandBuilder::new(program);
    // CodeLLDB's launcher clears the terminal first; the console keeps the session's earlier output.
    cmd.args(rest.iter().filter(|a| *a != "--clear-screen"));
    let cwd = args.get("cwd").and_then(Value::as_str).filter(|c| !c.is_empty()).map_or(s.spec.cwd.as_path(), Path::new);
    // See #6806: do not inherit portable-pty's registry-built Windows env block.
    cmd.env_clear();
    let own = args.get("env").and_then(Value::as_object).into_iter().flat_map(|env| env.keys());
    for (k, v) in ide_core::process::spawnable_host_vars_with(cwd, own) {
        cmd.env(k, v);
    }
    for (k, v) in ide_core::process::shell_env_in(cwd) {
        if ide_core::process::is_spawnable_env_pair(&k, &v) {
            cmd.env(k, v);
        }
    }
    cmd.env("TERM", "xterm-256color");
    cmd.cwd(cwd);
    if let Some(env) = args.get("env").and_then(Value::as_object) {
        for (k, v) in env {
            match v.as_str() {
                Some(v)
                    if ide_core::process::is_spawnable_env_pair(std::ffi::OsStr::new(k), std::ffi::OsStr::new(v)) =>
                {
                    cmd.env(k, v)
                }
                Some(_) => {}
                None => cmd.env_remove(k),
            };
        }
    }
    let reader = pair.master.try_clone_reader().map_err(|e| format!("terminal of {program}: {e}"))?;
    let writer = pair.master.take_writer().map_err(|e| format!("terminal of {program}: {e}"))?;
    let writer = ide_core::input::InputWriter::new(
        format!("openidea-debug-input-{}", s.id.0),
        writer,
        #[cfg(unix)]
        wait_writable,
        |e| {
            tracing::warn!("debug input: {e}");
        },
    )
    .map_err(|e| format!("terminal input worker: {e}"))?;
    let writer = Arc::new(writer);
    // java-analyzer's JVM writes UTF-8, whatever code page the pseudo-console reads.
    #[cfg(windows)]
    let (reader, mute) = {
        let mute = crate::session::utf8_console::Mute::new();
        let switch = s.adapter == crate::adapter::JAVA_ANALYZER
            && ide_core::output_encoding::console_code_page().is_some()
            && crate::session::utf8_console::writes_utf8(&argv);
        let reader: Box<dyn std::io::Read + Send> = if switch { Box::new(mute.reader(reader)) } else { reader };
        (reader, switch.then_some(mute))
    };
    forward_terminal_output(
        s,
        reader,
        writer.clone(),
        #[cfg(unix)]
        wait_readable,
    );
    #[cfg(windows)]
    if let Some(mute) = mute {
        mute.switch_to_utf8(&*pair.slave);
    }
    let child = pair.slave.spawn_command(cmd).map_err(|e| format!("failed to start {program}: {e}"))?;
    // The program joins the session's job, so Stop reaches what it starts (its children),
    // though only the program itself is the session's child.
    #[cfg(windows)]
    if let Some(pid) = child.process_id()
        && let Some(job) = s.job.lock().as_ref()
    {
        job.assign_pid(pid);
    }
    drop(pair.slave);
    let pid = child.process_id();
    let killer = child.clone_killer();
    let exit = ProgramExit::default();
    reap_on_exit(child, exit.clone());
    let program = ProgramTerminal { writer, killer, pid, exit, _master: pair.master };
    if let Some(mut previous) = s.program.lock().replace(program) {
        previous.kill();
    }
    s.owner.sink.emit(IdeEvent::Debug { session: s.id, event: DebugEvent::ProgramInput });
    Ok(json!({ "processId": pid }))
}

/// A terminal's cursor position query (DSR). ConPTY sends one when it starts and runs the program
/// only once the terminal answers; programs that lay out a prompt ask it too.
const CURSOR_QUERY: &[u8] = b"\x1b[6n";

/// `chunk` without its cursor position queries, and how many there were.
pub(crate) fn take_cursor_queries(chunk: &[u8]) -> (Vec<u8>, usize) {
    let mut out = Vec::with_capacity(chunk.len());
    let mut queries = 0;
    let mut rest = chunk;
    while let Some(at) = rest.windows(CURSOR_QUERY.len()).position(|w| w == CURSOR_QUERY) {
        out.extend_from_slice(&rest[..at]);
        rest = &rest[at + CURSOR_QUERY.len()..];
        queries += 1;
    }
    out.extend_from_slice(rest);
    (out, queries)
}

/// Length of the end of `pending` that may begin a cursor position query the next read completes.
pub(crate) fn partial_cursor_query(pending: &[u8]) -> usize {
    (1..CURSOR_QUERY.len()).rev().find(|&n| pending.ends_with(&CURSOR_QUERY[..n])).unwrap_or(0)
}

/// The program's terminal output, as stdout lines (`\r\n` as `\n`; colours are kept). The debug
/// console is no terminal, so cursor position queries are answered here (top-left corner).
fn forward_terminal_output(
    s: &Session,
    mut reader: Box<dyn std::io::Read + Send>,
    answer: Arc<ide_core::input::InputWriter>,
    #[cfg(unix)] mut wait_readable: impl FnMut() -> std::io::Result<()> + Send + 'static,
) {
    let session = s.id;
    let sink = s.owner.sink.clone();
    let _ = std::thread::Builder::new().name(format!("openidea-debuggee-{}", session.0)).spawn(move || {
        let mut buf = vec![0u8; 8192];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => pending.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    #[cfg(unix)]
                    if let Err(e) = wait_readable()
                        && e.kind() != std::io::ErrorKind::Interrupted
                    {
                        tracing::warn!(%session, "debug terminal read: {e}");
                        break;
                    }
                    #[cfg(not(unix))]
                    std::thread::sleep(std::time::Duration::from_millis(4));
                    continue;
                }
                #[cfg(unix)]
                Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
                Err(e) => {
                    tracing::warn!(%session, "debug terminal read: {e}");
                    break;
                }
            }
            let (rest, queries) = take_cursor_queries(&pending);
            pending = rest;
            for _ in 0..queries {
                if let Err(e) = answer.write(b"\x1b[1;1R") {
                    tracing::warn!(%session, "debug terminal cursor position: {e}");
                }
            }
            // Keep incomplete UTF-8 sequences, a `\r` that may start a `\r\n`, and the start of
            // a cursor position query for the next chunk.
            let keep = partial_cursor_query(&pending);
            let mut valid = match std::str::from_utf8(&pending[..pending.len() - keep]) {
                Ok(_) => pending.len() - keep,
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                Err(_) => pending.len() - keep,
            };
            if valid > 0 && pending[valid - 1] == b'\r' {
                valid -= 1;
            }
            let output = String::from_utf8_lossy(&pending[..valid]).replace("\r\n", "\n");
            pending.drain(..valid);
            if !output.is_empty() {
                sink.emit(IdeEvent::Debug { session, event: DebugEvent::Output { category: "stdout".into(), output } });
            }
        }
        if !pending.is_empty() {
            let output = String::from_utf8_lossy(&pending).replace("\r\n", "\n");
            sink.emit(IdeEvent::Debug { session, event: DebugEvent::Output { category: "stdout".into(), output } });
        }
    });
}

pub(super) fn forward_output<R: AsyncRead + Unpin + Send + 'static>(
    s: &Session,
    mut stream: R,
    category: &'static str,
) {
    let session = s.id;
    let sink = s.owner.sink.clone();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 8192];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    pending.extend_from_slice(&buf[..n]);
                    // Keep incomplete UTF-8 sequences for the next chunk.
                    let valid = match std::str::from_utf8(&pending) {
                        Ok(_) => pending.len(),
                        Err(e) if e.error_len().is_none() => e.valid_up_to(),
                        Err(_) => pending.len(),
                    };
                    let text = String::from_utf8_lossy(&pending[..valid]).into_owned();
                    pending.drain(..valid);
                    if !text.is_empty() {
                        sink.emit(IdeEvent::Debug {
                            session,
                            event: DebugEvent::Output { category: category.into(), output: text },
                        });
                    }
                }
            }
        }
        if !pending.is_empty() {
            let output = String::from_utf8_lossy(&pending).into_owned();
            sink.emit(IdeEvent::Debug { session, event: DebugEvent::Output { category: category.into(), output } });
        }
    });
}
