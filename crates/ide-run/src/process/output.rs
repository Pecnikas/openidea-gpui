//! Reading output and writing input.

use super::DEFAULT_PTY;
use crate::OutputChunk;
use crate::process::exit::Exit;
use ide_core::RunId;
use portable_pty::PtySize;
use std::collections::VecDeque;
use std::io::Read;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, mpsc};
use std::time::Duration;

const BATCH_INTERVAL: Duration = Duration::from_millis(8);

/// The batch interval at the current Max FPS setting (`ide_core::output_rate`).
pub(super) fn batch_interval() -> Duration {
    ide_core::output_rate::batch_interval(BATCH_INTERVAL)
}

pub(super) const BATCH_BYTES: usize = 64 * 1024;

/// Size of one pipe read, so the most one queued [`Msg::Data`] holds.
pub(super) const READ_BUF: usize = 16 * 1024;

/// Chunks the readers may queue ahead of the pump (at most `OUTPUT_QUEUE_CHUNKS * READ_BUF`,
/// 2 MiB). A process printing faster than the console takes its output waits on its full
/// pipe, as it would on a terminal, instead of piling the flood up in memory here.
pub(super) const OUTPUT_QUEUE_CHUNKS: usize = 128;

/// Bounded console scrollback retained per run for reattaching across window reconnects.
const MAX_BUFFERED_OUTPUT: usize = 256 * 1024;

pub(super) type OutputFn = Arc<dyn Fn(OutputChunk) + Send + Sync>;

pub(super) struct RunOutputState {
    pub(super) buffered: VecDeque<OutputChunk>,
    buffered_bytes: usize,
    pub(super) on_output: OutputFn,
}

impl RunOutputState {
    pub(super) fn new(on_output: OutputFn) -> Self {
        Self { buffered: VecDeque::new(), buffered_bytes: 0, on_output }
    }

    pub(super) fn emit(&mut self, chunk: OutputChunk) {
        let len = chunk_len(&chunk);
        self.buffered_bytes += len;
        self.buffered.push_back(chunk.clone());
        while self.buffered_bytes > MAX_BUFFERED_OUTPUT && self.buffered.len() > 1 {
            if let Some(removed) = self.buffered.pop_front() {
                self.buffered_bytes = self.buffered_bytes.saturating_sub(chunk_len(&removed));
            }
        }
        (self.on_output)(chunk);
    }
}

fn chunk_len(chunk: &OutputChunk) -> usize {
    match chunk {
        OutputChunk::Stdout { text } | OutputChunk::Stderr { text } | OutputChunk::System { text } => text.len(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Stream {
    Stdout,
    Stderr,
}

pub(super) enum Msg {
    Data(Stream, Vec<u8>),
    Exited(Exit),
}

/// The queue from the readers (and the waiter) to the pump: bounded, so the readers wait
/// while the pump is behind.
pub(super) fn output_queue() -> (SyncSender<Msg>, mpsc::Receiver<Msg>) {
    mpsc::sync_channel(OUTPUT_QUEUE_CHUNKS)
}

pub(super) fn pty_size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: if cols == 0 { DEFAULT_PTY.0 } else { cols },
        rows: if rows == 0 { DEFAULT_PTY.1 } else { rows },
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Reads `pipe` into `tx` until EOF. It waits in `send` while the pump is a full queue behind
/// (the process then waits on its pipe). The pump dropping its receiver fails the `send`
/// and ends the reader, so no reader stays blocked once the pump is gone.
pub(super) fn spawn_reader(
    id: RunId,
    stream: Stream,
    mut pipe: impl Read + Send + 'static,
    tx: SyncSender<Msg>,
    #[cfg(unix)] mut wait_readable: Option<Box<dyn FnMut() -> std::io::Result<()> + Send>>,
) -> std::io::Result<()> {
    let label = if stream == Stream::Stdout { "out" } else { "err" };
    std::thread::Builder::new().name(format!("openidea-run-{label}-{}", id.0)).spawn(move || {
        let mut buf = vec![0u8; READ_BUF];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(Msg::Data(stream, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    #[cfg(unix)]
                    if let Some(wait) = &mut wait_readable {
                        if let Err(e) = wait()
                            && e.kind() != std::io::ErrorKind::Interrupted
                        {
                            tracing::warn!(%id, "run read: {e}");
                            break;
                        }
                        continue;
                    }
                    std::thread::sleep(BATCH_INTERVAL);
                }
                #[cfg(unix)]
                Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
                Err(e) => {
                    tracing::warn!(%id, "run read: {e}");
                    break;
                }
            }
        }
    })?;
    Ok(())
}

pub(super) fn chunk(stream: Stream, text: String) -> OutputChunk {
    match stream {
        Stream::Stdout => OutputChunk::Stdout { text },
        Stream::Stderr => OutputChunk::Stderr { text },
    }
}

/// Appends what `decode` writes to `pending`, through the notice filter when there is one.
pub(super) fn emit(
    decode: impl FnOnce(&mut String),
    notice: &mut Option<ide_core::output_encoding::NoticeFilter>,
    decoded: &mut String,
    pending: &mut String,
) {
    match notice {
        Some(filter) => {
            decode(decoded);
            filter.filter(decoded, pending);
            decoded.clear();
        }
        None => decode(pending),
    }
}

pub(super) fn input_writer(
    id: RunId,
    writer: Box<dyn std::io::Write + Send>,
    #[cfg(unix)] wait_writable: impl FnMut() -> std::io::Result<()> + Send + 'static,
) -> std::io::Result<ide_core::input::InputWriter> {
    ide_core::input::InputWriter::new(
        format!("openidea-run-input-{}", id.0),
        writer,
        #[cfg(unix)]
        wait_writable,
        move |e| {
            tracing::warn!(%id, "run input: {e}");
        },
    )
}
