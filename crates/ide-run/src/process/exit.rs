//! How a process ended, in words.

use std::process::ExitStatus;

pub(super) enum Exit {
    Pipes(std::io::Result<ExitStatus>),
    Pty(std::io::Result<portable_pty::ExitStatus>),
}

#[cfg(unix)]
fn signal_name(sig: i32) -> &'static str {
    match sig {
        libc::SIGHUP => "SIGHUP",
        libc::SIGINT => "SIGINT",
        libc::SIGQUIT => "SIGQUIT",
        libc::SIGILL => "SIGILL",
        libc::SIGTRAP => "SIGTRAP",
        libc::SIGABRT => "SIGABRT",
        libc::SIGBUS => "SIGBUS",
        libc::SIGFPE => "SIGFPE",
        libc::SIGKILL => "SIGKILL",
        libc::SIGUSR1 => "SIGUSR1",
        libc::SIGSEGV => "SIGSEGV",
        libc::SIGUSR2 => "SIGUSR2",
        libc::SIGPIPE => "SIGPIPE",
        libc::SIGALRM => "SIGALRM",
        libc::SIGTERM => "SIGTERM",
        _ => "signal",
    }
}

/// IDEA wording: `Process finished with exit code 130 (interrupted by signal 2:SIGINT)`.
pub(super) fn describe_exit(status: Option<Exit>) -> (Option<i32>, String) {
    match status {
        Some(Exit::Pipes(Ok(s))) => {
            if let Some(code) = s.code() {
                return (Some(code), format!("Process finished with exit code {code}"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                if let Some(sig) = s.signal() {
                    return signalled(sig);
                }
            }
            (None, "Process finished".to_owned())
        }
        Some(Exit::Pty(Ok(s))) => match s.signal() {
            None => {
                let code = s.exit_code() as i32;
                (Some(code), format!("Process finished with exit code {code}"))
            }
            Some(name) => match signal_number(name) {
                Some(sig) => signalled(sig),
                None => (None, format!("Process finished ({name})")),
            },
        },
        Some(Exit::Pipes(Err(e)) | Exit::Pty(Err(e))) => {
            (None, format!("Process finished with unknown exit status: {e}"))
        }
        None => (None, "Process finished".to_owned()),
    }
}

#[cfg(unix)]
fn signalled(sig: i32) -> (Option<i32>, String) {
    let code = 128 + sig;
    (Some(code), format!("Process finished with exit code {code} (interrupted by signal {sig}:{})", signal_name(sig)))
}

#[cfg(not(unix))]
fn signalled(sig: i32) -> (Option<i32>, String) {
    (Some(128 + sig), format!("Process finished with exit code {}", 128 + sig))
}

/// The number of a signal from the `strsignal` description portable-pty reports.
#[cfg(unix)]
fn signal_number(description: &str) -> Option<i32> {
    (1..32).find(|&sig| {
        // SAFETY: `strsignal` returns a pointer to a NUL-terminated C string that stays
        // valid until the next call on this thread; it is copied before that.
        let name = unsafe { libc::strsignal(sig) };
        !name.is_null() && unsafe { std::ffi::CStr::from_ptr(name) }.to_string_lossy() == description
    })
}

#[cfg(not(unix))]
fn signal_number(_description: &str) -> Option<i32> {
    None
}
