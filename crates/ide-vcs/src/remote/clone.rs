//! Cloning a repository.

use crate::cli;
use crate::cli::execution::ExecutionScope;
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::Path;

/// What `git clone` takes besides the URL and the folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CloneOptions {
    /// A shallow clone of at most this many commits.
    pub depth: Option<u32>,
    /// The branch (or tag) to check out instead of the remote's HEAD.
    pub branch: Option<String>,
    pub recurse_submodules: bool,
}

pub(super) fn clone_args(no_hooks: String, url: &str, dest: &str, options: &CloneOptions) -> IdeResult<Vec<String>> {
    if options.depth == Some(0) {
        return Err(IdeError::invalid("clone depth must be greater than zero"));
    }
    let mut args = vec!["-c".into(), no_hooks, "clone".into(), "--progress".into()];
    if options.recurse_submodules {
        args.push("--recurse-submodules".into());
    }
    if let Some(depth) = options.depth {
        args.extend(["--depth".into(), depth.to_string()]);
    }
    if let Some(branch) = options.branch.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        if branch.starts_with('-') || branch.chars().any(char::is_whitespace) {
            return Err(IdeError::invalid(format!("invalid branch name: {branch}")));
        }
        args.extend(["--branch".into(), branch.into()]);
    }
    args.extend(["--".into(), url.into(), dest.into()]);
    Ok(args)
}

/// Clones `url` into `dest` (which must not exist or be empty), streaming progress.
/// `depth` creates a shallow clone containing at most that many commits.
pub fn clone(
    url: &str,
    dest: &Path,
    depth: Option<u32>,
    recurse_submodules: bool,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    clone_with(url, dest, &CloneOptions { depth, branch: None, recurse_submodules }, cancel, on_output)
}

/// [`clone`] with every option. A clone that fails or is cancelled leaves no folder behind when `dest` did not
/// exist before (a killed `git clone` cannot remove what it created).
pub fn clone_with(
    url: &str,
    dest: &Path,
    options: &CloneOptions,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    clone_with_env(url, dest, options, &[], cancel, on_output)
}

/// [`clone_with`] with extra environment for git, e.g. `GIT_CONFIG_*` entries that authenticate one
/// server for this clone only.
pub fn clone_with_env(
    url: &str,
    dest: &Path,
    options: &CloneOptions,
    env: &[(String, String)],
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let dest = if dest.is_absolute() { dest.to_path_buf() } else { std::env::current_dir()?.join(dest) };
    // The folder is reserved atomically: when two clones race for the same absent folder only one creates it, and
    // only that one may remove it after a failure.
    let created = match std::fs::create_dir(&dest) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
        Err(e) => return Err(e.into()),
    };
    let env: Vec<(&str, &std::ffi::OsStr)> = env.iter().map(|(k, v)| (k.as_str(), std::ffi::OsStr::new(v))).collect();
    let result = run_clone(url, &dest, options, &env, cancel, on_output);
    if result.is_err() && created && dest.exists() {
        let _ = std::fs::remove_dir_all(&dest);
    }
    result
}

fn run_clone(
    url: &str,
    dest: &Path,
    options: &CloneOptions,
    env: &[(&str, &std::ffi::OsStr)],
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    #[cfg(windows)]
    if let Some(target) = wsl_clone_target(dest) {
        let args = clone_args(cli::no_hooks_wsl(), url, &target.dest, options)?;
        let mut cmd = cli::wsl_git_command(&target.distro, &target.cwd, env);
        cmd.args(&args);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        return cli::run_streaming_prepared(cmd, &args, cancel, on_output);
    }
    let args = clone_args(cli::no_hooks(), url, &dest.to_string_lossy(), options)?;
    // Cloning must not inherit an enclosing project's executable Git settings.
    let cwd = tempfile::tempdir()?;
    // No repository's config applies in that empty folder, so the user's git runs as it is.
    let _scope = ExecutionScope::enter(true);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    cli::run_streaming_env(cwd.path(), &args, env, cancel, on_output)
}

/// Where a clone into a WSL distro's share (`\\wsl.localhost\<distro>\…`) runs: that distro's
/// git, in the Linux parent of the destination.
#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(super) struct WslCloneTarget {
    pub(super) distro: String,
    pub(super) cwd: String,
    pub(super) dest: String,
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn wsl_clone_target(dest: &Path) -> Option<WslCloneTarget> {
    let wsl = ide_core::wsl::parse(dest)?;
    if !ide_core::wsl::is_valid_distro(&wsl.distro) || wsl.path == "/" {
        return None;
    }
    let cwd = match wsl.path.rsplit_once('/') {
        Some(("", _)) | None => "/".to_owned(),
        Some((parent, _)) => parent.to_owned(),
    };
    Some(WslCloneTarget { distro: wsl.distro, cwd, dest: wsl.path })
}
