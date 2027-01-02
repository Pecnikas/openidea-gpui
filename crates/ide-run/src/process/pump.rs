//! Batching output to the UI until the run has ended.

use super::{Entry, resolve_cwd};
use crate::process::environment::{apply_env, launch_env};
use crate::process::exit::{Exit, describe_exit};
use crate::process::invocation::invocation;
use crate::process::output::{BATCH_BYTES, Msg, Stream, batch_interval, chunk, emit, input_writer, spawn_reader};
use crate::process::stop::EXIT_DRAIN;
#[cfg(windows)]
use crate::process::stop::group_alive;
#[cfg(unix)]
use crate::process::stop::{current_group_alive, deliver_interrupt};
use crate::process::utf8::OutputDecoder;
use crate::{OutputChunk, RunConfig};
use ide_core::IdeEvent;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{RecvTimeoutError, SyncSender};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// The environment a configuration's process gets on top of the inherited one: `.env`
/// files, then the configured variables (later wins).
pub(super) fn run_followup(
    root: &Path,
    config: &RunConfig,
    cwd: &Path,
    entry: &Entry,
    tx: &SyncSender<Msg>,
) -> std::io::Result<ExitStatus> {
    let mut pid = entry.pid.lock();
    if entry.stopping.load(Ordering::Acquire) {
        return Err(std::io::Error::other("run stopped after build"));
    }
    let inv = invocation(config, cwd);
    let mut cmd = Command::new(&inv.program);
    cmd.args(&inv.args).current_dir(cwd).stdout(Stdio::piped()).stderr(Stdio::piped());
    match config.extras.stdin_file.as_deref() {
        Some(file) => {
            cmd.stdin(std::fs::File::open(resolve_cwd(root, Some(Path::new(file))))?);
        }
        None => {
            cmd.stdin(Stdio::piped());
        }
    }
    let env = launch_env(root, config).map_err(|e| std::io::Error::other(e.to_string()))?;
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
        cmd.creation_flags(ide_core::process::CREATE_NO_WINDOW);
    }
    entry.emit_output(OutputChunk::System { text: format!("{}\n", inv.display) });
    let mut child = cmd.spawn()?;
    // The follow-up run continues the same launch: it joins the run's job, so a Stop
    // reaches its tree too.
    #[cfg(windows)]
    if let Some(job) = entry.job.as_ref() {
        job.assign_pid(child.id());
    }
    *pid = Some(child.id());
    *entry.stdin.lock() = (|| -> std::io::Result<_> {
        Ok(match child.stdin.take() {
            Some(pipe) => {
                #[cfg(unix)]
                let wait_writable = {
                    use std::os::fd::AsRawFd;
                    ide_core::input::nonblocking(pipe.as_raw_fd())?
                };
                Some(input_writer(
                    entry.id,
                    Box::new(pipe),
                    #[cfg(unix)]
                    wait_writable,
                )?)
            }
            None => None,
        })
    })()
    .inspect_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
    })?;
    drop(pid);
    let readers = (|| {
        if let Some(out) = child.stdout.take() {
            spawn_reader(
                entry.id,
                Stream::Stdout,
                out,
                tx.clone(),
                #[cfg(unix)]
                None,
            )?;
        }
        if let Some(err) = child.stderr.take() {
            spawn_reader(
                entry.id,
                Stream::Stderr,
                err,
                tx.clone(),
                #[cfg(unix)]
                None,
            )?;
        }
        Ok::<_, std::io::Error>(())
    })();
    if let Err(e) = readers {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    child.wait()
}

/// Merges both streams in arrival order, batching consecutive output of the same stream.
/// `decoders` decode stdout and stderr.
pub(super) fn spawn_pump(
    rx: mpsc::Receiver<Msg>,
    entry: Arc<Entry>,
    decoders: [OutputDecoder; 2],
    notice: Option<String>,
) -> std::io::Result<()> {
    std::thread::Builder::new().name(format!("openidea-run-pump-{}", entry.id.0)).spawn(move || {
        let [mut out_dec, mut err_dec] = decoders;
        // "Picked up JAVA_TOOL_OPTIONS: …" from every JVM given the console encoding, on
        // either stream (`spring-boot:run` copies its fork's stderr to Maven's stdout).
        let filter = || notice.clone().map(ide_core::output_encoding::NoticeFilter::new);
        let (mut out_notice, mut err_notice) = (filter(), filter());
        let mut decoded = String::new();
        let mut pending = String::new();
        let mut pending_stream = Stream::Stdout;
        let mut batch_started: Option<Instant> = None;
        // Since when a decoder holds part of a line back to tell its encoding.
        let mut held_since: Option<Instant> = None;
        let mut status: Option<Exit> = None;
        let mut drain_deadline: Option<Instant> = None;

        let flush = |pending: &mut String, stream: Stream, started: &mut Option<Instant>| {
            if !pending.is_empty() {
                entry.emit_output(chunk(stream, std::mem::take(pending)));
            }
            *started = None;
        };

        loop {
            let now = Instant::now();
            if drain_deadline.is_some_and(|d| now >= d) {
                break;
            }
            let wait = [
                batch_started.map(|t| (t + batch_interval()).saturating_duration_since(now)),
                held_since.map(|t| (t + batch_interval()).saturating_duration_since(now)),
                drain_deadline.map(|t| t.saturating_duration_since(now)),
            ]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(Duration::from_secs(3600));
            match rx.recv_timeout(wait) {
                Ok(Msg::Data(stream, bytes)) => {
                    if stream != pending_stream {
                        flush(&mut pending, pending_stream, &mut batch_started);
                        pending_stream = stream;
                    }
                    let (dec, notice) = match stream {
                        Stream::Stdout => (&mut out_dec, &mut out_notice),
                        Stream::Stderr => (&mut err_dec, &mut err_notice),
                    };
                    emit(|out| dec.decode_into(&bytes, out), notice, &mut decoded, &mut pending);
                    held_since = if out_dec.holds() || err_dec.holds() { held_since.or(Some(now)) } else { None };
                    if !pending.is_empty() && batch_started.is_none() {
                        batch_started = Some(Instant::now());
                    }
                    if pending.len() >= BATCH_BYTES {
                        flush(&mut pending, pending_stream, &mut batch_started);
                    }
                }
                Ok(Msg::Exited(s)) => {
                    status = Some(s);
                    drain_deadline = Some(Instant::now() + EXIT_DRAIN);
                }
                Err(RecvTimeoutError::Timeout) => {
                    if drain_deadline.is_some_and(|d| Instant::now() >= d) {
                        break;
                    }
                    // Nothing more came: show a held prompt.
                    if held_since.is_some_and(|t| t.elapsed() >= batch_interval()) {
                        held_since = None;
                        for (stream, dec, notice) in [
                            (Stream::Stdout, &mut out_dec, &mut out_notice),
                            (Stream::Stderr, &mut err_dec, &mut err_notice),
                        ] {
                            if dec.holds() {
                                if stream != pending_stream {
                                    flush(&mut pending, pending_stream, &mut batch_started);
                                    pending_stream = stream;
                                }
                                emit(|out| dec.release(out), notice, &mut decoded, &mut pending);
                            }
                        }
                        if !pending.is_empty() && batch_started.is_none() {
                            batch_started = Some(Instant::now());
                        }
                    }
                    if batch_started.is_some_and(|t| t.elapsed() >= batch_interval()) {
                        flush(&mut pending, pending_stream, &mut batch_started);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        flush(&mut pending, pending_stream, &mut batch_started);
        for (stream, dec, notice) in
            [(Stream::Stdout, &mut out_dec, &mut out_notice), (Stream::Stderr, &mut err_dec, &mut err_notice)]
        {
            let mut rest = dec.finish();
            if let Some(filter) = notice {
                let tail = std::mem::take(&mut rest);
                filter.filter(&tail, &mut rest);
                rest.push_str(&filter.finish());
            }
            if !rest.is_empty() {
                entry.emit_output(chunk(stream, rest));
            }
        }

        let (code, message) = describe_exit(status);
        entry.emit_output(OutputChunk::System { text: format!("\n{message}\n") });
        entry.stdin.lock().take();
        if let Some(pty) = &entry.pty {
            pty.lock().take();
        }
        // A stopped run is over when the whole process group (Unix) or the whole job
        // (Windows) is gone, not when the child we spawned exits: a shell or `mvn` can
        // end while the application it started keeps its port, and reporting "finished"
        // then would let Run start into an occupied port. A second Stop kills the group
        // or the job, which ends this wait.
        #[cfg(unix)]
        {
            if entry.stopping.load(Ordering::Acquire) {
                while current_group_alive(&entry) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                if entry.waits_for_daemon_app() {
                    // The group is gone, so its id may go to another process while this waits.
                    *entry.pid.lock() = None;
                    while entry.waits_for_daemon_app() {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        }
        // Without a job the exited flag is the only probe, and it always reads "alive"
        // here: this thread is the one that sets it.
        #[cfg(windows)]
        if entry.stopping.load(Ordering::Acquire) && entry.job.is_some() {
            while group_alive(0, &entry) {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        // A separate stop command (e.g. compose down) can outlive the launch group.
        // Release the lock while waiting so a second Stop can still force the group down.
        let mut done = entry.stop_done.lock();
        if let Some(rx) = done.take() {
            drop(done);
            let _ = rx.recv();
            done = entry.stop_done.lock();
        }
        *entry.code.lock() = code;
        entry.exited.store(true, Ordering::Release);
        drop(done);
        tracing::debug!(id = %entry.id, ?code, "run exited");
        let target_sink = entry.sink.lock().clone();
        target_sink.emit(IdeEvent::RunExited { run: entry.id, code });
    })?;
    Ok(())
}
