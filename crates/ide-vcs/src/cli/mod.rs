//! Thin wrapper around the `git` executable used for every mutating operation.

mod batch;
mod capture;
mod errors;
pub(crate) mod execution;
mod git_binary;
mod index_lock;
pub(crate) mod index_writes;
mod restrict;
mod session;
mod stream;
#[cfg(test)]
mod tests;

#[cfg(windows)]
use batch::quoted_against_globbing;
pub(crate) use batch::{base_command_line_len, batch_paths, run_paths, run_paths_env};
pub(crate) use capture::{
    TempIndex, capture_command, run_bounded, run_bounded_env, run_bounded_with_input, run_cancellable,
    run_cancellable_lines, run_cancellable_raw, run_cancellable_stdin, run_with_saved_credentials,
};
pub(crate) use errors::failure;
#[cfg(windows)]
use git_binary::prepend_git_install_path;
use git_binary::{ASKPASS, detected_git, git_binary};
pub use git_binary::{askpass_env, detected_git_executable, git_version, set_askpass_env, set_default_git_executable};
#[cfg(target_os = "linux")]
pub use git_binary::{git_http_transport, git_lfs_program};
use ide_core::{CancellationToken, IdeError, IdeResult};
pub(crate) use index_lock::INDEX_LOCK_WAIT;
use index_lock::{IndexRefresh, gate, retryable_index_conflict, run_raw_env_once, writes_index_unretried};
#[cfg(windows)]
pub(crate) use restrict::no_hooks_wsl;
pub(crate) use restrict::{filter_overrides, no_hooks};
pub use restrict::{filter_overrides_from, restrict};
use restrict::{no_program, restrict_repository_programs};
use session::CommandSession;
pub use session::{GitCommandObserver, set_git_command_observer};

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
pub(crate) use stream::{
    run_streaming, run_streaming_env, run_streaming_env_until, run_streaming_stderr, run_streaming_stdout,
};
#[cfg(windows)]
pub(crate) use stream::{run_streaming_prepared, wsl_git_command};

/// `CreateProcessW` takes at most 32767 chars including the NUL; leave slack for quoting.
/// (The same limits as `ide_run::java_cmdline`'s shortened java command lines.)
pub(crate) const WINDOWS_LIMIT: usize = 32_000;

/// Linux caps one argument at 128 KiB (`MAX_ARG_STRLEN`); macOS the whole `ARG_MAX` (1 MiB, env included).
pub(crate) const UNIX_LIMIT: usize = 120_000;

/// The longest command line this platform's process spawning accepts.
pub(crate) fn command_line_limit() -> usize {
    if cfg!(windows) { WINDOWS_LIMIT } else { UNIX_LIMIT }
}

/// Leading options for a git whose printed commit messages or names the IDE reads: each commit is
/// converted to UTF-8 from the encoding it names, instead of being printed in
/// `i18n.logOutputEncoding`, which defaults to `i18n.commitEncoding`. Not for every git: `git stash`
/// writes HEAD's subject into its own message in that encoding.
pub(crate) const UTF8_LOG_OUTPUT: [&str; 2] = ["-c", "i18n.logOutputEncoding=UTF-8"];

/// Paths relative to the repository root whatever the user's `diff.relative` is. `--no-relative`
/// says the same but needs Git 2.28; an older Git rejects it and prints `git diff`'s usage.
pub(crate) const NO_RELATIVE_DIFF: [&str; 2] = ["-c", "diff.relative=false"];

/// Adds git arguments. On Windows an MSYS2 or Cygwin `git.exe` (`msys64\usr\bin\git.exe`) expands
/// unquoted wildcards, braces and quotes itself, turning `main^{commit}` into `main^commit`,
/// `*.rs` into file names and `don't` into `dont`, so those arguments are always quoted; any
/// other `git.exe` reads them the same.
fn add_args<I, S>(cmd: &mut Command, args: I) -> &mut Command
where
    I: IntoIterator<Item = S>,
    S: AsRef<std::ffi::OsStr>,
{
    for arg in args {
        let arg = arg.as_ref();
        #[cfg(windows)]
        if let Some(quoted) = arg.to_str().and_then(quoted_against_globbing) {
            use std::os::windows::process::CommandExt;
            cmd.raw_arg(quoted);
            continue;
        }
        cmd.arg(arg);
    }
    cmd
}

/// Builds a `git` command with the environment every invocation needs.
pub(crate) fn command(root: &Path) -> IdeResult<Command> {
    command_with_transport(root, false)
}

fn command_with_transport(root: &Path, settings_transport: bool) -> IdeResult<Command> {
    let restricted = !execution::execution_allowed();
    let binary = if restricted {
        detected_git().ok_or_else(|| IdeError::unavailable("git executable not found"))?.to_path_buf()
    } else {
        git_binary()?
    };
    let mut cmd = Command::new(&binary);
    if restricted && settings_transport {
        restrict_repository_programs(&mut cmd);
    } else if restricted {
        restrict(&mut cmd);
    }
    cmd.current_dir(root)
        .arg("-c")
        .arg("core.quotepath=off")
        .arg("-c")
        .arg("color.ui=false")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("GIT_EDITOR", "true")
        .env("GIT_SEQUENCE_EDITOR", "true")
        .env_remove(ide_core::process::ASKPASS_SILENT_ENV)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE");
    ide_core::locale::c_with_utf8(&mut cmd);
    // The unit tests read no user's `~/.gitconfig`: signing turned on there needs a key and shows in their results.
    #[cfg(all(test, unix))]
    if std::env::var_os("GIT_CONFIG_GLOBAL").is_none() {
        cmd.env("GIT_CONFIG_GLOBAL", "/dev/null");
    }
    for (k, v) in ASKPASS.read().unwrap_or_else(|e| e.into_inner()).iter() {
        cmd.env(k, v);
    }
    // The GitHub account chosen for the project authenticates its fetches and pushes.
    cmd.envs(ide_core::project_env::git_env(root));
    ide_core::process::prepare(&mut cmd);
    #[cfg(windows)]
    prepend_git_install_path(&mut cmd, &binary);
    Ok(cmd)
}

pub(crate) struct Output {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub code: Option<i32>,
}

impl Output {
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// Runs git to completion, optionally feeding `stdin`. Never fails on a non-zero exit.
pub(crate) fn run_raw(root: &Path, args: &[&str], stdin: Option<&[u8]>) -> IdeResult<Output> {
    run_raw_env(root, args, stdin, &[])
}

/// [`run_raw`] with extra environment variables (e.g. a temporary `GIT_INDEX_FILE`).
pub(crate) fn run_raw_env(
    root: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    env: &[(&str, &std::ffi::OsStr)],
) -> IdeResult<Output> {
    run_raw_env_cancellable(root, args, stdin, env, &CancellationToken::new())
}

/// [`run_raw_env`] that stops git and its process tree when `cancel` is cancelled.
pub(crate) fn run_raw_env_cancellable(
    root: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    env: &[(&str, &std::ffi::OsStr)],
    cancel: &CancellationToken,
) -> IdeResult<Output> {
    let _command = gate(root, writes_index_unretried(args));
    let first = run_raw_env_once(root, args, stdin, env, cancel)?;
    if !retryable_index_conflict(args, &first) {
        return Ok(first);
    }
    let deadline = Instant::now() + INDEX_LOCK_WAIT;
    loop {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(first);
        }
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
        if Instant::now() >= deadline {
            return Ok(first);
        }
        let out = run_raw_env_once(root, args, stdin, env, cancel)?;
        if !retryable_index_conflict(args, &out) {
            return Ok(out);
        }
    }
}

/// Options for a `git diff` that reads the working tree in Restricted Mode: git asks a submodule
/// with changes for its own status, and for its own diff when `diff.submodule` says so, and both
/// run under the submodule's config.
pub(crate) fn submodule_guards() -> &'static [&'static str] {
    if execution::execution_allowed() { &[] } else { &["--ignore-submodules=dirty", "--submodule=short"] }
}

pub(crate) fn run_with_saved_credentials_raw(
    root: &Path,
    args: &[&str],
    cancel: &CancellationToken,
) -> IdeResult<Output> {
    run_capture(root, args, None, cancel, 1 << 20, Credentials::Saved, &[])
}

fn suppress_credential_prompts(cmd: &mut Command) {
    cmd.env("GCM_INTERACTIVE", "never");
    let ide_askpass = cmd.get_envs().any(|(key, value)| key == ide_core::process::ASKPASS_PORT_ENV && value.is_some());
    if ide_askpass {
        cmd.env(ide_core::process::ASKPASS_SILENT_ENV, "1");
    } else {
        cmd.args(["-c", "credential.interactive=false"])
            .env("GIT_ASKPASS", no_program())
            .env("SSH_ASKPASS", no_program())
            .env("SSH_ASKPASS_REQUIRE", "never");
    }
}

pub(crate) fn settings_transport(
    root: &Path,
    args: &[&str],
    cancel: &CancellationToken,
    prompts: bool,
) -> IdeResult<Output> {
    let max = if prompts { usize::MAX } else { 1 << 20 };
    run_capture(root, args, None, cancel, max, Credentials::SettingsSync { prompts }, &[])
}

enum Credentials {
    SettingsSync { prompts: bool },
    Interactive,
    Saved,
}

fn run_capture(
    root: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    cancel: &CancellationToken,
    max: usize,
    credentials: Credentials,
    env: &[(&str, &std::ffi::OsStr)],
) -> IdeResult<Output> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let mut cmd = command_with_transport(root, matches!(credentials, Credentials::SettingsSync { .. }))?;
    match credentials {
        Credentials::Interactive | Credentials::SettingsSync { prompts: true } => {}
        Credentials::Saved | Credentials::SettingsSync { prompts: false } => suppress_credential_prompts(&mut cmd),
    }
    add_args(&mut cmd, args).envs(env.iter().copied());
    let refresh = IndexRefresh::before(root, args, env);
    let mut session = CommandSession::start(&mut cmd);
    let started = Instant::now();
    let out = capture_command(cmd, stdin, cancel, max, "git")?;
    tracing::debug!(?args, code = ?out.code, ms = started.elapsed().as_millis() as u64, "git ended");
    session.finish(out.code == Some(0), &String::from_utf8_lossy(&out.stderr));
    refresh.after();
    Ok(out)
}

/// Runs git and maps a non-zero exit status to an error carrying git's message.
pub(crate) fn run(root: &Path, args: &[&str], stdin: Option<&[u8]>) -> IdeResult<Output> {
    let out = run_raw(root, args, stdin)?;
    if out.code == Some(0) { Ok(out) } else { Err(failure(args, &out.stderr, &out.stdout, out.code)) }
}

/// [`run`] with extra environment variables.
pub(crate) fn run_env(
    root: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    env: &[(&str, &std::ffi::OsStr)],
) -> IdeResult<Output> {
    run_env_cancellable(root, args, stdin, env, &CancellationToken::new())
}

/// [`run_env`] that stops git and its process tree when `cancel` is cancelled.
pub(crate) fn run_env_cancellable(
    root: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    env: &[(&str, &std::ffi::OsStr)],
    cancel: &CancellationToken,
) -> IdeResult<Output> {
    let out = run_raw_env_cancellable(root, args, stdin, env, cancel)?;
    if out.code == Some(0) { Ok(out) } else { Err(failure(args, &out.stderr, &out.stdout, out.code)) }
}
