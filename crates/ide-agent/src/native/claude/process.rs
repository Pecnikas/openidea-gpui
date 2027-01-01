//! The Claude Code process: starting, reading and ending it.

use super::{CONTROL_TIMEOUT, Proc, cli};
use crate::native::claude::cli::OnStderr;
use ide_core::CancellationToken;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::oneshot;

/// Lines of the process's own output kept for the message when it exits.
pub(super) const OUTPUT_TAIL: usize = 20;

pub(super) fn keep_output(output: &Mutex<VecDeque<String>>, line: &str) {
    let mut output = output.lock();
    if output.len() == OUTPUT_TAIL {
        output.pop_front();
    }
    output.push_back(line.trim_end().to_owned());
}

/// One stdout line as raw bytes. `false` on EOF or I/O error (not on invalid UTF-8).
pub(super) async fn read_stdout_line<R: AsyncRead + Unpin>(reader: &mut BufReader<R>, buf: &mut Vec<u8>) -> bool {
    buf.clear();
    match reader.read_until(b'\n', buf).await {
        Ok(0) => false,
        Ok(_) => true,
        Err(_) => false,
    }
}

pub(super) fn stdout_diagnostic(line: &[u8]) -> Option<String> {
    let text = ide_jsonrpc::output::decode(ide_jsonrpc::output::trim_line_end(line));
    if text.trim().is_empty() { None } else { Some(text) }
}

pub(super) fn emit_stdout_diagnostic(line: &[u8], on_stderr: &OnStderr) {
    if let Some(text) = stdout_diagnostic(line) {
        on_stderr(text);
    }
}

/// Whether the exited process said it refuses bypass mode as root. Its stderr is read apart from
/// stdout, so the line may arrive just after stdout ended.
pub(super) async fn refused_root(output: &Mutex<VecDeque<String>>) -> bool {
    for _ in 0..10 {
        if cli::refuses_root(output.lock().iter()) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}

/// "Claude Code exited.", with its last lines of output when it printed any (why it stopped:
/// not signed in, a crash, a missing dependency).
pub(super) fn exit_message(output: &VecDeque<String>) -> String {
    if output.is_empty() {
        "Claude Code exited.".into()
    } else {
        format!("Claude Code exited:\n{}", output.iter().map(String::as_str).collect::<Vec<_>>().join("\n"))
    }
}

/// Kills a process started in [`Session::launch`] when the handshake fails before it is stored.
pub(super) struct LaunchGuard {
    proc: Arc<Proc>,
    kill: CancellationToken,
    armed: bool,
}

impl LaunchGuard {
    pub(super) fn new(proc: Arc<Proc>, kill: CancellationToken) -> Self {
        Self { proc, kill, armed: true }
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for LaunchGuard {
    fn drop(&mut self) {
        if self.armed {
            self.kill.cancel();
            self.proc.end();
        }
    }
}

impl Proc {
    pub(super) fn send(&self, msg: &Value) -> bool {
        !self.gone.load(Ordering::Acquire) && self.tx.send(msg.to_string()).is_ok()
    }

    pub(super) async fn control(&self, request: Value) -> Result<Value, String> {
        let id = format!("req_{}", self.next.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.pending.lock().insert(id.clone(), tx);
        if !self.send(&json!({ "type": "control_request", "request_id": id, "request": request })) {
            self.pending.lock().remove(&id);
            return Err("Claude Code is not running".into());
        }
        match tokio::time::timeout(CONTROL_TIMEOUT, rx).await {
            Ok(Ok(r)) => r,
            Ok(Err(_)) => Err("Claude Code exited".into()),
            Err(_) => {
                self.pending.lock().remove(&id);
                Err("Claude Code did not answer".into())
            }
        }
    }

    pub(super) fn end(&self) {
        self.gone.store(true, Ordering::Release);
        for (_, tx) in self.pending.lock().drain() {
            let _ = tx.send(Err("Claude Code exited".into()));
        }
        for (_, t) in self.asks.lock().drain() {
            t.cancel();
        }
    }
}
