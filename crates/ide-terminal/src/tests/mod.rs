//! Sessions of real shells, on each platform.

/// `resolve_shell` / `default_msystem` / `default_chere_invoking` behave the
/// same on every platform, so their Windows side (Git Bash login start-up,
/// MSYSTEM, CHERE_INVOKING) is tested everywhere.
mod shell_start_on_every_platform;
#[cfg(unix)]
mod unix;
/// Real ConPTY sessions on Windows.
#[cfg(windows)]
mod windows_busy;
/// The environment of real ConPTY sessions on Windows.
#[cfg(windows)]
mod windows_environment;
/// Real ConPTY sessions on Windows.
#[cfg(windows)]
mod windows_sessions;

use super::*;
#[cfg(unix)]
pub(crate) use unix::record_kill;
