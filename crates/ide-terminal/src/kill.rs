//! Ending a shell and what it started.

use crate::manager::{Io, Session};
#[cfg(all(test, unix))]
use crate::tests;
use std::sync::atomic::Ordering;
#[cfg(unix)]
use std::time::{Duration, Instant};

/// Grace period between SIGHUP and SIGKILL on [`TerminalManager::kill`].
#[cfg(unix)]
const KILL_GRACE: Duration = Duration::from_millis(1500);

/// Hangs up the shell (and its process group), escalating to SIGKILL if it lingers.
pub(crate) fn terminate(session: &Session) {
    let (writer, killer) = match &session.io {
        Io::Pty { writer, killer, .. } => (writer, killer),
        Io::Channel { channel, .. } => {
            if !session.exited.load(Ordering::Acquire) {
                channel.close();
            }
            return;
        }
    };
    writer.close();
    if session.exited.load(Ordering::Acquire) {
        return;
    }
    if let Err(e) = killer.lock().kill() {
        tracing::debug!(id = %session.info.id, "terminal kill: {e}");
    }
    #[cfg(unix)]
    if let Some(pid) = session.info.pid.and_then(|p| i32::try_from(p).ok()).filter(|p| *p > 0) {
        // The shell is a session leader, so its pid is also its process group id.
        unsafe {
            libc::kill(-pid, libc::SIGHUP);
        }
        let exited = session.exited.clone();
        let _ = std::thread::Builder::new().name("openidea-term-reaper".into()).spawn(move || {
            let deadline = Instant::now() + KILL_GRACE;
            while Instant::now() < deadline {
                if exited.load(Ordering::Acquire) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            if !exited.load(Ordering::Acquire) {
                force_kill_group(pid);
            }
        });
    }
}

/// SIGKILL the shell's process group. The bare pid is not signaled: after the leader
/// is reaped that id may already belong to another process.
#[cfg(unix)]
pub(crate) fn force_kill_group(pid: i32) {
    unix_kill(-pid, libc::SIGKILL);
}

#[cfg(unix)]
fn unix_kill(pid: libc::pid_t, sig: libc::c_int) {
    #[cfg(test)]
    tests::record_kill(pid, sig);
    // SAFETY: plain syscall; a stale pid yields ESRCH rather than affecting this process.
    unsafe {
        libc::kill(pid, sig);
    }
}
