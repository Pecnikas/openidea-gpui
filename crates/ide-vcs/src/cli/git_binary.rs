//! Which `git` runs, and what it can do.

use ide_core::{IdeError, IdeResult};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::sync::Mutex;
use std::sync::OnceLock;

/// Git executable of the user's global settings (`None` = auto-detect). Never a project's: a
/// project's repositories carry their own ([`crate::Repo::set_git_executable`]).
static DEFAULT: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

/// Sets (or clears, with `None` / an empty path) the git executable of repositories that have
/// none of their own, from the global settings only.
pub fn set_default_git_executable(path: Option<&Path>) {
    let path = path.filter(|p| !p.as_os_str().is_empty()).map(Path::to_path_buf);
    *DEFAULT.write().unwrap_or_else(|e| e.into_inner()) = path;
}

/// Environment that routes credential prompts (`ssh` passphrases and host keys,
/// HTTPS user names and passwords) to the UI; empty = prompts fail.
pub(super) static ASKPASS: std::sync::RwLock<Vec<(String, String)>> = std::sync::RwLock::new(Vec::new());

pub fn set_askpass_env(env: Vec<(String, String)>) {
    *ASKPASS.write().unwrap_or_else(|e| e.into_inner()) = env;
}

/// The environment [`set_askpass_env`] installed, for other tools that start `ssh`
/// (`svn+ssh://`).
pub fn askpass_env() -> Vec<(String, String)> {
    ASKPASS.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Locates the auto-detected git executable once per process.
///
/// GUI apps on macOS start with a minimal `PATH`, so a few well-known install
/// locations are probed after the `PATH` lookup.
pub(super) fn detected_git() -> Option<&'static Path> {
    static GIT: OnceLock<Option<PathBuf>> = OnceLock::new();
    GIT.get_or_init(|| {
        if let Some(explicit) = std::env::var_os("OPENIDEA_GIT").map(PathBuf::from).filter(|p| p.is_file()) {
            return Some(explicit);
        }
        #[cfg(windows)]
        let prefer_real = |found: PathBuf| prefer_real_git(found, Path::is_file);
        #[cfg(not(windows))]
        let prefer_real = |found: PathBuf| found;
        if let Ok(found) = which::which("git") {
            return Some(prefer_real(found));
        }
        let candidates: &[&str] = if cfg!(windows) {
            &[r"C:\Program Files\Git\cmd\git.exe", r"C:\Program Files (x86)\Git\cmd\git.exe"]
        } else {
            &["/opt/homebrew/bin/git", "/usr/local/bin/git", "/usr/bin/git", "/bin/git"]
        };
        candidates.iter().map(PathBuf::from).find(|p| p.is_file()).map(prefer_real)
    })
    .as_deref()
}

/// Git for Windows' `cmd\git.exe` is a launcher that sets up PATH and MSYSTEM and then starts the
/// real `mingw64\bin\git.exe`, so every git call pays a second process creation (a large share
/// of a short read on Windows). Prefer the real binary beside the launcher when it exists.
#[cfg(any(windows, test))]
pub(super) fn prefer_real_git(found: PathBuf, is_file: impl Fn(&Path) -> bool) -> PathBuf {
    let Some(root) = found
        .parent()
        .filter(|dir| dir.file_name().is_some_and(|name| name.eq_ignore_ascii_case("cmd")))
        .and_then(Path::parent)
        .filter(|_| found.file_name().is_some_and(|name| name.eq_ignore_ascii_case("git.exe")))
    else {
        return found;
    };
    ["mingw64/bin/git.exe", "clangarm64/bin/git.exe", "mingw32/bin/git.exe"]
        .into_iter()
        .map(|rel| root.join(rel))
        .find(|candidate| is_file(candidate))
        .unwrap_or(found)
}

/// Directories Git for Windows' launcher puts on the git child's PATH so hooks (`sh`), remotes
/// (`ssh`) and filters (`git-lfs`) resolve; added when git runs from an installation's real
/// binary directory instead of the launcher.
#[cfg(any(windows, test))]
pub(super) fn git_install_dirs(binary: &Path) -> Option<Vec<PathBuf>> {
    let bin = binary.parent()?;
    if !bin.file_name()?.eq_ignore_ascii_case("bin") {
        return None;
    }
    let arch = bin.parent()?;
    if !arch
        .file_name()
        .is_some_and(|name| ["mingw64", "mingw32", "clangarm64"].iter().any(|a| name.eq_ignore_ascii_case(a)))
    {
        return None;
    }
    let root = arch.parent()?;
    Some(vec![bin.to_path_buf(), root.join("usr/bin"), root.join("bin"), root.join("cmd")])
}

/// The `MSYSTEM` the launcher sets for an installation's real binary: `MINGW64` for `mingw64\bin`.
#[cfg(any(windows, test))]
pub(super) fn git_msystem(binary: &Path) -> Option<String> {
    git_install_dirs(binary)?;
    Some(binary.parent()?.parent()?.file_name()?.to_string_lossy().to_ascii_uppercase())
}

/// The auto-detected git executable, if any.
pub fn detected_git_executable() -> Option<PathBuf> {
    detected_git().map(Path::to_path_buf)
}

/// The executable of the repository this thread works in, else the default, else the detected one.
pub(crate) fn git_binary() -> IdeResult<PathBuf> {
    if let Some(own) = crate::cli::execution::scoped_git_executable() {
        return Ok(own.to_path_buf());
    }
    if let Some(default) = DEFAULT.read().unwrap_or_else(|e| e.into_inner()).clone() {
        return Ok(default);
    }
    detected_git()
        .map(Path::to_path_buf)
        .ok_or_else(|| IdeError::unavailable("git executable not found; install git and make sure it is on PATH"))
}

/// Resolve the installed transport using the same Git as the operation. In
/// particular, git-remote-https is often a symlink to git-remote-http.
#[cfg(target_os = "linux")]
pub fn git_http_transport(https: bool) -> IdeResult<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    // Every command of a project with a GitHub account asks; the answer changes only with Git itself.
    static FOUND: Mutex<Vec<((PathBuf, bool), PathBuf)>> = Mutex::new(Vec::new());
    let key = (git_binary()?, https);
    let found = FOUND.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(k, _)| *k == key).cloned();
    if let Some((_, path)) = found.filter(|(_, path)| path.is_file()) {
        return Ok(path);
    }
    let mut cmd = Command::new(&key.0);
    cmd.arg("--exec-path").stdin(Stdio::null());
    ide_core::process::prepare(&mut cmd);
    let out = cmd.output()?;
    let dir = Path::new(std::ffi::OsStr::from_bytes(out.stdout.trim_ascii()));
    if !out.status.success() || !dir.is_absolute() {
        return Err(IdeError::unavailable("Could not locate Git's HTTP transport"));
    }
    let program = if https { "git-remote-https" } else { "git-remote-http" };
    let path =
        dir.join(program).canonicalize().map_err(|_| IdeError::unavailable("Git's HTTP transport is unavailable"))?;
    let mut found = FOUND.lock().unwrap_or_else(|e| e.into_inner());
    found.retain(|(k, _)| *k != key);
    found.push((key, path.clone()));
    Ok(path)
}

/// Git LFS as Git's filters find it on `PATH`, if installed: it asks for the credentials of LFS objects itself.
#[cfg(target_os = "linux")]
pub fn git_lfs_program() -> Option<PathBuf> {
    let mut cmd = Command::new("git-lfs");
    ide_core::process::prepare(&mut cmd);
    let path = cmd.get_envs().find(|(key, _)| *key == "PATH").and_then(|(_, value)| value.map(Into::into));
    let path = path.or_else(|| std::env::var_os("PATH"))?;
    std::env::split_paths(&path).map(|dir| dir.join("git-lfs")).find(|p| p.is_file())?.canonicalize().ok()
}

/// `git --version` of `executable` (or the default / detected one), e.g. `git version 2.44.0`.
pub fn git_version(executable: Option<&Path>) -> IdeResult<String> {
    let exe = match executable.filter(|p| !p.as_os_str().is_empty()) {
        Some(p) => p.to_path_buf(),
        None => git_binary()?,
    };
    let mut cmd = Command::new(&exe);
    cmd.arg("--version").stdin(Stdio::null()).env("LC_ALL", "C");
    ide_core::process::prepare(&mut cmd);
    let out = cmd.output().map_err(|e| IdeError::unavailable(format!("cannot run {}: {e}", exe.display())))?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || !text.starts_with("git version") {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(IdeError::invalid(format!(
            "{} is not a git executable{}",
            exe.display(),
            if err.is_empty() { String::new() } else { format!(": {err}") }
        )));
    }
    Ok(text)
}

/// Puts Git for Windows' own directories before the inherited PATH when git runs from its real
/// binary, as the `cmd\git.exe` launcher does for the processes it starts.
#[cfg(windows)]
pub(super) fn prepend_git_install_path(cmd: &mut Command, binary: &Path) {
    let Some(dirs) = git_install_dirs(binary) else { return };
    let current = cmd
        .get_envs()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case("PATH"))
        .and_then(|(_, value)| value.map(std::ffi::OsStr::to_owned))
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let existing: Vec<PathBuf> = std::env::split_paths(&current).collect();
    let mut paths = dirs;
    paths.retain(|dir| {
        let dir = dir.to_string_lossy();
        !existing.iter().any(|have| have.to_string_lossy().eq_ignore_ascii_case(&dir))
    });
    paths.extend(existing);
    if let Ok(joined) = std::env::join_paths(paths) {
        cmd.env("PATH", joined);
    }
    let msystem_set = cmd.get_envs().any(|(key, value)| key.eq_ignore_ascii_case("MSYSTEM") && value.is_some());
    if !msystem_set
        && std::env::var_os("MSYSTEM").is_none()
        && let Some(msystem) = git_msystem(binary)
    {
        cmd.env("MSYSTEM", msystem);
    }
}
