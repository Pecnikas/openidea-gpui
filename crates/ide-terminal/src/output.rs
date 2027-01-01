//! Output of a shell: read, batched, and held back when nobody takes it.

use crate::manager::{Sessions, TerminalExitHook};
use crate::scrollback;
use ide_core::utf8::Utf8Decoder;
use ide_core::{IdeEvent, SharedSink, TerminalId};
use parking_lot::{Condvar, Mutex};
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// Output is flushed to the UI at most this long after the first unsent byte (Max FPS
/// Unlimited; a lower setting batches longer, see `ide_core::output_rate`).
const BATCH_INTERVAL: Duration = Duration::from_millis(4);

fn batch_interval() -> Duration {
    ide_core::output_rate::batch_interval(BATCH_INTERVAL)
}

/// …or as soon as this much text is pending.
const BATCH_BYTES: usize = 64 * 1024;

/// After the shell exits, how long to keep draining output still in flight.
const EXIT_DRAIN: Duration = Duration::from_millis(250);

/// High-water mark for output not yet consumed by the pump: producers (the PTY reader or a
/// remote channel) block past it, which applies kernel pipe backpressure instead of letting
/// a slow UI accumulate unbounded chunks in memory.
pub(crate) const OUTPUT_HIGH_WATER: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct BudgetState {
    pub(crate) pending: usize,
    closed: bool,
}

/// Byte budget shared by the output producers and the pump that consumes them.
#[derive(Clone, Default)]
pub(crate) struct ByteBudget(pub(crate) Arc<(Mutex<BudgetState>, Condvar)>);

impl ByteBudget {
    /// Reserves `bytes` in the queue, waiting for the pump to catch up. An oversized chunk
    /// is let through (waiting cannot free memory already allocated by its producer).
    fn acquire(&self, bytes: usize) -> bool {
        let (lock, cv) = &*self.0;
        let mut state = lock.lock();
        while !state.closed && bytes < OUTPUT_HIGH_WATER && state.pending + bytes > OUTPUT_HIGH_WATER {
            cv.wait(&mut state);
        }
        if state.closed {
            return false;
        }
        state.pending += bytes;
        true
    }

    fn release(&self, bytes: usize) {
        let (lock, cv) = &*self.0;
        let mut state = lock.lock();
        state.pending = state.pending.saturating_sub(bytes);
        cv.notify_all();
    }

    pub(crate) fn close(&self) {
        let (lock, cv) = &*self.0;
        lock.lock().closed = true;
        cv.notify_all();
    }
}

#[derive(Clone)]
pub(crate) struct OutputSender {
    pub(crate) tx: mpsc::Sender<Msg>,
    pub(crate) budget: ByteBudget,
}

pub(crate) struct OutputReceiver {
    pub(crate) rx: mpsc::Receiver<Msg>,
    pub(crate) budget: ByteBudget,
}

impl Drop for OutputReceiver {
    fn drop(&mut self) {
        // A panicking pump must not leave producers waiting on a budget nobody releases.
        self.budget.close();
    }
}

impl OutputSender {
    pub(crate) fn data(&self, data: &[u8]) -> bool {
        if !self.budget.acquire(data.len()) {
            return false;
        }
        if self.tx.send(Msg::Data(data.to_vec())).is_err() {
            self.budget.release(data.len());
            return false;
        }
        true
    }

    pub(crate) fn exited(&self, code: Option<i32>) {
        let _ = self.tx.send(Msg::Exited(code));
    }
}

pub(crate) struct OutputState {
    pub(crate) scrollback: scrollback::Scrollback,
    pub(crate) on_output: Box<dyn Fn(String) + Send>,
}

pub(crate) enum Msg {
    Data(Vec<u8>),
    Exited(Option<i32>),
}

pub(crate) fn spawn_reader(
    id: TerminalId,
    mut reader: Box<dyn Read + Send>,
    tx: OutputSender,
    #[cfg(unix)] mut wait_readable: impl FnMut() -> std::io::Result<()> + Send + 'static,
) -> std::io::Result<()> {
    std::thread::Builder::new().name(format!("openidea-term-read-{}", id.0)).spawn(move || {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    // Blocks past the byte high-water mark: a slow consumer stalls the
                    // PTY reader, which lets the kernel pipe backpressure the shell.
                    if !tx.data(&buf[..n]) {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    #[cfg(unix)]
                    if let Err(e) = wait_readable()
                        && e.kind() != std::io::ErrorKind::Interrupted
                    {
                        tracing::warn!(%id, "terminal read: {e}");
                        break;
                    }
                    #[cfg(not(unix))]
                    std::thread::sleep(BATCH_INTERVAL);
                }
                // EIO is how Linux/macOS report "slave side closed".
                #[cfg(unix)]
                Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
                Err(e) => {
                    tracing::warn!(%id, "terminal read: {e}");
                    break;
                }
            }
        }
    })?;
    Ok(())
}

pub(crate) fn spawn_pump(
    id: TerminalId,
    receiver: OutputReceiver,
    output: Arc<Mutex<OutputState>>,
    exited: Arc<AtomicBool>,
    sessions: Sessions,
    sink: Arc<Mutex<SharedSink>>,
    on_exit: Option<TerminalExitHook>,
) -> std::io::Result<()> {
    let started = Instant::now();
    std::thread::Builder::new().name(format!("openidea-term-pump-{}", id.0)).spawn(move || {
        let first_output = std::cell::Cell::new(true);
        let emit_output = |text: String| {
            if first_output.replace(false) {
                // ConPTY asks for the cursor position (`ESC[6n`) and waits for the answer.
                let cursor_query = text.contains("\x1b[6n");
                let ms = started.elapsed().as_millis();
                tracing::info!(%id, ms, bytes = text.len(), cursor_query, "terminal first output");
            }
            let mut out = output.lock();
            out.scrollback.push(&text);
            (out.on_output)(text);
        };
        let mut decoder = Utf8Decoder::new();
        let mut pending = String::new();
        let mut batch_started: Option<Instant> = None;
        let mut exit: Option<Option<i32>> = None;
        let mut drain_deadline: Option<Instant> = None;

        let flush = |pending: &mut String, batch_started: &mut Option<Instant>| {
            if !pending.is_empty() {
                emit_output(std::mem::take(pending));
            }
            *batch_started = None;
        };

        loop {
            let now = Instant::now();
            if drain_deadline.is_some_and(|d| now >= d) {
                break;
            }
            let batch_wait = batch_started.map(|t| (t + batch_interval()).saturating_duration_since(now));
            let drain_wait = drain_deadline.map(|t| t.saturating_duration_since(now));
            let wait = match (batch_wait, drain_wait) {
                (Some(a), Some(b)) => a.min(b),
                (Some(a), None) | (None, Some(a)) => a,
                (None, None) => Duration::from_secs(3600),
            };
            match receiver.rx.recv_timeout(wait) {
                Ok(Msg::Data(bytes)) => {
                    // The pump owns these bytes now; wake any producer waiting on the cap.
                    receiver.budget.release(bytes.len());
                    decoder.decode_into(&bytes, &mut pending);
                    if !pending.is_empty() && batch_started.is_none() {
                        batch_started = Some(Instant::now());
                    }
                    if pending.len() >= BATCH_BYTES {
                        flush(&mut pending, &mut batch_started);
                    }
                }
                Ok(Msg::Exited(code)) => {
                    exit = Some(code);
                    drain_deadline = Some(Instant::now() + EXIT_DRAIN);
                }
                Err(RecvTimeoutError::Timeout) => {
                    if drain_deadline.is_some_and(|d| Instant::now() >= d) {
                        break;
                    }
                    if batch_started.is_some_and(|t| t.elapsed() >= batch_interval()) {
                        flush(&mut pending, &mut batch_started);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        pending.push_str(&decoder.finish());
        flush(&mut pending, &mut batch_started);
        exited.store(true, Ordering::Release);
        receiver.budget.close();
        sessions.lock().remove(&id);
        let code = exit.flatten();
        tracing::debug!(%id, ?code, "terminal exited");
        let target_sink = sink.lock().clone();
        if let Some(on_exit) = on_exit {
            on_exit(code);
        }
        target_sink.emit(IdeEvent::TerminalExited { terminal: id, code });
    })?;
    Ok(())
}
