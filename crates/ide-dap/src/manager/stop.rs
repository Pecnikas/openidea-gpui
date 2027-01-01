//! Ending sessions and what they started.

use super::{DebugManager, SHUTDOWN_TIMEOUT, launched_pid};
use crate::jvm::jvm_controls;
use crate::protocol::is_native;
use crate::session::Session;
use ide_core::{DebugSessionId, IdeResult};
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Delve compiles the debuggee to `__debug_bin` in the session's cwd (in DAP mode a
/// temp-file name, `__debug_bin<digits>`; on Windows with `.exe` before the digits) and
/// removes it on a graceful exit — a shutdown it doesn't always reach, so the files pile up. Sweep
/// the leftovers once the session is down. Runs after `session_closed`, so Delve
/// has already exited or been killed and holds no file locks; a leftover of a
/// still-building run is removed on that run's own shutdown.
pub(crate) fn remove_delve_binaries(cwd: &Path) {
    let Ok(entries) = std::fs::read_dir(cwd) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // `__debug_bin`, then `.exe` on Windows, then DAP mode's temp-file digits.
        // Suffixes like `.go` are user files.
        let suffix = name.strip_prefix("__debug_bin").map(|s| s.strip_prefix(".exe").unwrap_or(s));
        let leftover = suffix.is_some_and(|s| s.chars().all(|c| c.is_ascii_digit()));
        if !leftover || entry.file_type().is_ok_and(|t| !t.is_file()) {
            continue;
        }
        // Windows: a just-killed dlv / debuggee can still hold this session's
        // binary while the previous one's lock is already gone, so one try
        // leaves exactly the current leftover behind. Retry on a short back-off
        // to outlast the handle release; a truly busy file is retried into the
        // next run's sweep anyway.
        for attempt in 0..5 {
            match std::fs::remove_file(entry.path()) {
                Ok(()) => break,
                Err(e) if attempt == 4 => {
                    tracing::debug!("could not remove Delve leftover {}: {e}", entry.path().display());
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(50 * (attempt as u64 + 1))),
            }
        }
    }
}

/// How long the program of an ended session counts as that session's.
pub(super) const ENDED_DEBUGGEE_KEPT: std::time::Duration = std::time::Duration::from_secs(30);

impl DebugManager {
    /// The connection dropped (adapter exited or `shutdown` finished).
    pub(crate) fn session_closed(&self, s: &Arc<Session>) {
        s.kill_processes();
        // Before the session leaves the list, so its program is always in one of the two.
        if let Some(pid) = launched_pid(s) {
            let mut left = self.left.lock();
            left.retain(|(other, _)| *other != pid);
            left.push((pid, std::time::Instant::now()));
        }
        let removed = self.sessions.lock().remove(&s.id).is_some();
        self.order.lock().retain(|id| *id != s.id);
        if removed && !s.terminated.swap(true, Ordering::AcqRel) {
            crate::session::report_stop_exit(s);
            s.emit(ide_core::event::DebugEvent::Terminated);
        }
    }

    /// Ends a session: `terminate` (when asked and supported) → `disconnect` → kill.
    pub(crate) async fn shutdown(&self, s: &Arc<Session>, terminate: bool) {
        jvm_controls::release(s).await;
        if terminate {
            crate::session::remember_debuggee(s).await;
        }
        // java-debug runs the program itself and pipes its stdout over DAP. A `disconnect`
        // ends that DAP session, so every line the program writes while shutting down is lost.
        // Ask the program to exit ourselves and keep the adapter attached until it has drained
        // the console (`terminated`), as IDEA does with the process it owns.
        let pid = s.debuggee_pid.load(Ordering::Acquire);
        let own_terminate = terminate && s.request == "launch" && pid > 0;
        // rdbg's terminate exits the Ruby process without terminating its children.
        let graceful =
            terminate && s.request == "launch" && s.adapter != "rdbg" && s.supports("supportsTerminateRequest");
        // A program suspended in the debugger cannot act on SIGTERM, and on macOS not even die of
        // SIGKILL while the debugger holds it: it is killed (with what it started) and the adapter
        // is told to end it. A killed program has no shutdown output to wait for.
        let killed = own_terminate && !graceful && s.suspended.get();
        if killed {
            crate::session::signal_debuggee(s, true).await;
        }
        if !s.conn.is_closed() {
            if graceful {
                let _ = s.conn.request_timeout("terminate", json!({ "restart": false }), SHUTDOWN_TIMEOUT).await;
            }
            if !graceful && (!own_terminate || killed) {
                // A native attach to a program a run started for the debugger (an Xcode app launched
                // with `simctl launch --wait-for-debugger`) ends it too: detached, the app can be
                // left stopped with the SIGTERM the run's Stop sent while it was traced, and the
                // simulator then holds its launch (and the next one) forever.
                let ends_debuggee =
                    (s.request == "launch" && !s.core_dump) || (terminate && s.run.is_some() && is_native(&s.adapter));
                let _ = s
                    .conn
                    .request_timeout(
                        "disconnect",
                        json!({ "restart": false, "terminateDebuggee": ends_debuggee }),
                        SHUTDOWN_TIMEOUT,
                    )
                    .await;
            }
        }
        if own_terminate && !graceful && !killed {
            // Signal before anything else: waiting on a request the adapter may not answer
            // would delay the shutdown the console is supposed to show.
            crate::session::signal_debuggee(s, false).await;
        }
        if graceful {
            // java-debug sends `terminated` only after it has drained the program's console
            // (it waits up to 5 s for the output pump). Close on the process id alone and the
            // last shutdown lines are dropped, so wait for that event here.
            let deadline = std::time::Instant::now() + crate::session::DEBUGGEE_EXIT_WAIT;
            while !s.terminated.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            // java-analyzer's `terminate` ends the JVM it ran in the IDE's terminal: let it exit
            // with its own status before the session's cleanup kills it.
            crate::session::wait_for_program(s).await;
        }
        // An adapter answers `disconnect` before the program it launched has exited, and that
        // program keeps its port until it is gone. Reporting the session as terminated then
        // lets Run start again into an occupied port, so wait for the program first — with the
        // connection still open, so a second Stop can find the session and kill it.
        crate::session::wait_for_debuggee(s, terminate).await;
        if terminate && s.request == "launch" && !killed {
            // The adapter reports `terminated` only after it has drained the program's console
            // (java-debug waits up to 5 s for the pump): closing before that drops the last
            // shutdown lines from the console.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
            while !s.terminated.load(Ordering::Acquire) && !s.conn.is_closed() && std::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
        if graceful && !s.conn.is_closed() {
            let _ = s
                .conn
                .request_timeout(
                    "disconnect",
                    json!({ "restart": false, "terminateDebuggee": false }),
                    SHUTDOWN_TIMEOUT,
                )
                .await;
        }
        s.conn.close();
        self.session_closed(s);
        // An opened core dump built nothing: a `__debug_bin` there may be the program it belongs to.
        if s.adapter == "delve" && s.spec.server_host.is_none() && !s.core_dump {
            let cwd = s.spec.cwd.clone();
            tokio::task::spawn_blocking(move || remove_delve_binaries(&cwd));
        }
    }

    /// `owner`'s sessions that can still stop at a method breakpoint or field watchpoint, and
    /// whether there are any but none has `capability`. One whose program has ended stays
    /// configured until its adapter disconnects.
    pub(super) fn stopping_sessions(&self, owner: &str, capability: &str) -> (Vec<Arc<Session>>, bool) {
        let mut sessions = self.configured_sessions(owner);
        sessions.retain(|s| !s.terminated.load(Ordering::Acquire));
        let running = !sessions.is_empty();
        sessions.retain(|s| s.supports(capability));
        let unsupported = running && sessions.is_empty();
        (sessions, unsupported)
    }

    /// Stops every session `key` started: the window that opened the project is closing.
    pub async fn stop_key(&self, key: &str) {
        let ids: Vec<DebugSessionId> = self.sessions(Some(key)).into_iter().map(|s| s.id).collect();
        for id in ids {
            if let Err(e) = self.stop(id).await {
                tracing::debug!("debug session {id:?} did not stop: {e}");
            }
        }
    }

    /// Stops every debug session started from `root` or below — closing a project stops the
    /// programs it launched even when the session's owner key does not name the window doing
    /// the closing (window groups, auxiliary windows).
    pub async fn stop_under(&self, root: &Path) {
        let ids: Vec<DebugSessionId> =
            self.live_sessions().into_iter().filter(|s| s.spec.cwd.starts_with(root)).map(|s| s.id).collect();
        tracing::info!(root = %root.display(), sessions = ids.len(), "closing project: stopping debug sessions");
        for id in ids {
            if let Err(e) = self.stop(id).await {
                tracing::debug!("debug session {id:?} did not stop: {e}");
            }
        }
    }

    /// Stops a session and its child sessions. A second Stop while the first one waits kills
    /// the program instead of waiting for it — even after the adapter dropped the session.
    pub async fn stop(&self, s: DebugSessionId) -> IdeResult<()> {
        {
            let in_flight = self.stopping.lock();
            if let Some(session) = in_flight.get(&s) {
                session.stop_force.store(true, Ordering::Release);
                return Ok(());
            }
        }
        let session = self.session(s)?;
        self.stopping.lock().insert(s, session.clone());
        let result = self.stop_tree(session).await;
        self.stopping.lock().remove(&s);
        result
    }

    async fn stop_tree(&self, session: Arc<Session>) -> IdeResult<()> {
        session.startup_cancel.cancel();
        let children: Vec<Arc<Session>> =
            self.live_sessions().into_iter().filter(|c| c.parent == Some(session.id)).collect();
        for child in children {
            child.startup_cancel.cancel();
            self.shutdown(&child, true).await;
        }
        self.shutdown(&session, true).await;
        Ok(())
    }
}
