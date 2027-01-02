//! The process being debugged: remembering it, and ending it.

use super::Session;
use crate::session::terminal::ProgramTerminal;
use ide_core::event::DebugEvent;
#[cfg(unix)]
use ide_core::process::process_tree;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// How long Stop waits for a launched program to exit before reporting the session ended.
pub(crate) const DEBUGGEE_EXIT_WAIT: Duration = Duration::from_secs(10);

/// How long a stop waits for a killed program to be gone (Windows ends processes asynchronously).
#[cfg(windows)]
const DEBUGGEE_KILL_WAIT: Duration = Duration::from_secs(5);

/// Remembers the program the adapter named, as `pid`, when that is a process of this computer that belongs to the
/// session. Stop signals it and what it started, and the memory view attaches to it. An adapter on another computer
/// or in a container names an id of its own system, which here is nobody's or somebody else's; Stop then asks the
/// adapter to end its program.
pub(crate) fn program_named(s: &Session, pid: i64, local: bool) {
    let Some(pid) = ide_core::process::signal_target(pid) else { return };
    if !local || s.spec.server_host.is_some() || !belongs_to(s, pid.unsigned_abs()) {
        tracing::info!(session = s.id.0, pid, "the debugged program does not run on this computer");
        return;
    }
    s.debuggee_pid.store(pid.into(), Ordering::Release);
}

/// Whether `pid` is the process the user asked to attach to, or was started by the session. An adapter the session
/// only connected to (java-debug in jdtls, the server js-debug's child sessions share) has to be one the IDE started.
fn belongs_to(s: &Session, pid: u32) -> bool {
    if s.attach_pid.get() == Some(&pid) {
        return true;
    }
    let mut roots = started_processes(s);
    if roots.is_empty() {
        roots.push(std::process::id());
    }
    ide_core::process::started_by(pid, &roots)
}

pub(crate) async fn remember_debuggee(s: &Arc<Session>) {
    #[cfg(windows)]
    {
        let Ok(pid) = u32::try_from(s.debuggee_pid.load(Ordering::Acquire)) else { return };
        if s.request != "launch" || pid == 0 || s.stop_tree.lock().is_some() {
            return;
        }
        if let Ok(tree) = tokio::task::spawn_blocking(move || ide_core::process::ProcessTree::capture(pid)).await {
            s.stop_tree.lock().get_or_insert(tree);
        }
    }
    #[cfg(not(windows))]
    let _ = s;
}

/// Asks the program itself to exit (`force` = SIGKILL) without ending the adapter session:
/// its output keeps flowing over DAP while it shuts down. The first call remembers the pid
/// tree, because the reported pid may die before its program does.
pub(crate) async fn signal_debuggee(s: &Arc<Session>, force: bool) {
    if s.request != "launch" {
        return;
    }
    #[cfg(not(windows))]
    let pid = s.debuggee_pid.load(Ordering::Acquire);
    #[cfg(unix)]
    {
        let needs_tree = pid > 0 && s.stop_pids.lock().is_empty();
        if needs_tree {
            let tree = tokio::task::spawn_blocking(move || process_tree(pid as i32)).await.unwrap_or_default();
            *s.stop_pids.lock() = tree;
        }
        let known = s.stop_pids.lock();
        let signal = if force { libc::SIGKILL } else { libc::SIGTERM };
        if pid > 0 {
            s.stop_signal.store(signal, Ordering::Release);
            s.stop_exit_code.store(128 + signal, Ordering::Release);
        }
        if force {
            // A forced stop kills the launch: every root the session spawned leads its own
            // process group (`own_group` at spawn), so one signal reaches the program and
            // everything it started, even processes born after the snapshot below was
            // taken — the adapter's program is in the adapter's group. The session's own
            // JVM roots (Kotlin) and `runInTerminal` programs lead groups of their own.
            // The roots are unreaped until the session drops them, so their ids (and the
            // groups named by them) cannot have been reused yet.
            for group in launch_groups(s) {
                // SAFETY: plain syscalls on the processes this session started.
                if unsafe { libc::kill(-group, libc::SIGKILL) } != 0 {
                    unsafe { libc::kill(group, libc::SIGKILL) };
                }
            }
        }
        // Children first: the shell that started the program would otherwise reparent it.
        for p in known.iter().rev() {
            // SAFETY: plain syscall on the processes this session started.
            unsafe {
                libc::kill(*p, signal);
            }
        }
    }
    #[cfg(windows)]
    {
        // The graceful path (`windows_console::interrupt`) has already asked the program
        // itself to exit; a forced stop has no external signal left, so the job ends the
        // program and everything it started, members included that the captured tree
        // never saw.
        if force {
            s.stop_exit_code.store(1, Ordering::Release);
            if let Some(job) = s.job.lock().as_ref() {
                job.terminate();
            }
            // A separately spawned program may have rejected assignment to the adapter's job.
            if let Some(tree) = s.stop_tree.lock().as_ref() {
                tree.terminate();
            }
        }
    }
    #[cfg(not(any(unix, windows)))]
    let _ = (pid, force);
}

/// Reports how the IDE's Stop ended a launched program when its adapter sends `terminated`
/// without `exited` (java-debug after a signal). An adapter-reported exit is never duplicated.
pub(crate) fn report_stop_exit(s: &Arc<Session>) {
    let code = s.stop_exit_code.load(Ordering::Acquire);
    if code <= 0 || s.exited.swap(true, Ordering::AcqRel) {
        return;
    }
    let signal = s.stop_signal.load(Ordering::Acquire);
    s.emit(DebugEvent::Exited { code, signal: (signal > 0).then_some(signal) });
}

/// The roots the session spawned, while they run: the adapter, the JVMs the session started itself, the
/// `runInTerminal` program.
fn started_processes(s: &Session) -> Vec<u32> {
    let mut roots: Vec<u32> =
        s.adapter_process.lock().as_ref().and_then(tokio::process::Child::id).into_iter().collect();
    roots.extend(s.debuggees.lock().iter().filter_map(tokio::process::Child::id));
    roots.extend(s.program.lock().as_ref().and_then(ProgramTerminal::process_id));
    roots
}

/// The process groups of [`started_processes`]; the program an adapter launched is in the adapter's.
#[cfg(unix)]
pub(super) fn launch_groups(s: &Session) -> Vec<libc::pid_t> {
    started_processes(s).into_iter().filter_map(|pid| libc::pid_t::try_from(pid).ok()).filter(|g| *g > 0).collect()
}

/// Whether the launch is still running: the stop's captured tree when there is one,
/// otherwise the session's job (the adapter and everything it started).
#[cfg(windows)]
fn launch_running(s: &Arc<Session>) -> bool {
    if let Some(tree) = s.stop_tree.lock().as_ref() {
        tree.is_running()
    } else {
        s.job.lock().as_ref().is_some_and(|job| job.is_running())
    }
}

/// Waits until the program a `launch` session started is gone; a second Stop kills it.
pub(crate) async fn wait_for_debuggee(s: &Arc<Session>, terminate: bool) {
    if !terminate || s.request != "launch" {
        return;
    }
    let pid = s.debuggee_pid.load(Ordering::Acquire);
    if pid <= 0 {
        return;
    }
    tracing::info!(session = s.id.0, pid, "stop: waiting for the debugged program to exit");
    #[cfg(unix)]
    {
        use std::time::Instant;
        let mut targets = s.stop_pids.lock().clone();
        if targets.is_empty() {
            targets = tokio::task::spawn_blocking(move || process_tree(pid as i32)).await.unwrap_or_default();
        }
        let alive = || targets.iter().any(|p| unsafe { libc::kill(*p, 0) } == 0);
        let deadline = Instant::now() + DEBUGGEE_EXIT_WAIT;
        while alive() {
            if s.stop_force.swap(false, Ordering::AcqRel) {
                signal_debuggee(s, true).await;
            }
            if Instant::now() >= deadline {
                // The program ignored the terminate: do not leave it running.
                signal_debuggee(s, true).await;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    #[cfg(windows)]
    {
        use std::time::Instant;
        remember_debuggee(s).await;
        // A console program can run its signal handlers if asked nicely first: send
        // Ctrl+C the way Run does (`windows_console::interrupt`), and the loop below
        // forces the job only when the program ignores it or the wait runs out. A program
        // suspended at a breakpoint cannot handle the interrupt, so it keeps the old
        // behaviour: the force below ends it.
        if !s.suspended.get()
            && let Ok(pid) = u32::try_from(pid)
            && pid > 0
        {
            // `interrupt` spawns a helper process and waits for it: run that wait off the
            // async threads, taking the job lock inside the blocking task.
            let session = s.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Some(job) = session.job.lock().as_ref() {
                    let _ = ide_run::interrupt(job, pid);
                }
            })
            .await;
        }
        let deadline = Instant::now() + DEBUGGEE_EXIT_WAIT;
        let mut killed: Option<Instant> = None;
        // The captured tree is the oracle when it was captured; otherwise the job (every
        // process the launch started) is, so a failed capture can no longer end the wait
        // while the program still holds its port.
        while launch_running(s) {
            let now = Instant::now();
            if s.stop_force.swap(false, Ordering::AcqRel) || (killed.is_none() && now >= deadline) {
                signal_debuggee(s, true).await;
                killed.get_or_insert(now);
            }
            // Termination is asynchronous, and a process TerminateProcess can't end (stuck in
            // the kernel) would hold the stop forever: give up on it, as on Unix.
            if killed.is_some_and(|at| now.duration_since(at) >= DEBUGGEE_KILL_WAIT) {
                tracing::warn!(session = s.id.0, pid, "stop: the debugged program did not exit after it was killed");
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
    }
}
