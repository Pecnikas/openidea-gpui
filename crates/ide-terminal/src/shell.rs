//! Which shell to start, where and with which environment.

use crate::TerminalOptions;
use portable_pty::{CommandBuilder, PtySize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(crate) fn pty_size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: if cols == 0 { 80 } else { cols },
        rows: if rows == 0 { 24 } else { rows },
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// `wsl.exe` in the distro of a `\\wsl.localhost\...` folder, so its terminal is a Linux
/// shell and not PowerShell (#925). An explicitly chosen shell or arguments win.
pub(crate) fn wsl_shell(options: &TerminalOptions) -> Option<(String, Vec<String>)> {
    if options.shell.as_deref().is_some_and(|s| !s.trim().is_empty()) || !options.args.is_empty() {
        return None;
    }
    let w = ide_core::wsl::parse(&options.cwd)?;
    Some((ide_core::wsl::EXE.into(), vec!["-d".into(), w.distro, "--cd".into(), w.path]))
}

pub(crate) fn resolve_cwd(cwd: &Path) -> PathBuf {
    if cwd.is_dir() {
        return cwd.to_path_buf();
    }
    home_dir().filter(|h| h.is_dir()).unwrap_or_else(|| PathBuf::from("/"))
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let var = "USERPROFILE";
    #[cfg(not(windows))]
    let var = "HOME";
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// The shell a terminal starts with when no shell path is configured.
pub fn default_shell_path() -> String {
    default_shell()
}

/// Installed shells for "New Predefined Session", the login shell first. On
/// Unix: `/etc/shells` plus `$PATH`, so Homebrew shells show up too.
pub fn available_shells() -> Vec<String> {
    let mut found: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        let key = p.canonicalize().unwrap_or_else(|_| p.clone());
        if p.is_file() && !found.iter().any(|f| f.canonicalize().unwrap_or_else(|_| f.clone()) == key) {
            found.push(p);
        }
    };
    add(PathBuf::from(default_shell()));
    #[cfg(unix)]
    {
        const NAMES: [&str; 5] = ["zsh", "bash", "fish", "nu", "pwsh"];
        let listed = std::fs::read_to_string("/etc/shells").unwrap_or_default();
        for name in NAMES {
            for line in listed.lines().map(str::trim).filter(|l| l.starts_with('/')) {
                if shell_title(line) == name {
                    add(PathBuf::from(line));
                }
            }
            if let Some(p) = find_in_path(name) {
                add(p);
            }
        }
    }
    #[cfg(windows)]
    {
        for exe in ["pwsh.exe", "powershell.exe", "cmd.exe", ide_core::wsl::EXE] {
            if let Some(p) = find_in_path(exe) {
                add(p);
            }
        }
        for var in ["ProgramFiles", "ProgramW6432"] {
            if let Some(dir) = std::env::var_os(var) {
                add(PathBuf::from(dir).join("Git").join("bin").join("bash.exe"));
            }
        }
    }
    found.into_iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

/// Picks the shell binary and its arguments. A default (or explicitly chosen but
/// argument-less) POSIX shell is started as a login shell, like Terminal.app,
/// the Git Bash shortcut and IDEA: login start-up is what loads the completions
/// and prompts users expect (`/etc/profile`, Git for Windows' git-completion).
/// `OPENIDEA_SKIP_SHELL_ENV` disables the implicit login argument; explicit
/// arguments still take precedence, and interactive startup files still run.
pub fn resolve_shell(shell: Option<&str>, args: &[String]) -> (String, Vec<String>) {
    let shell = shell.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).unwrap_or_else(default_shell);
    if !args.is_empty() {
        return (shell, args.to_vec());
    }
    let login = std::env::var_os("OPENIDEA_SKIP_SHELL_ENV").is_none()
        && matches!(shell_kind(&shell).as_str(), "zsh" | "bash" | "sh" | "fish" | "ksh" | "dash" | "tcsh" | "csh");
    let args = if login { vec!["-l".to_owned()] } else { Vec::new() };
    (shell, args)
}

/// The account's login shell comes first: `$SHELL` is inherited from whatever
/// launched the app (a terminal running another shell, `tauri dev`), so it may
/// not be the shell the user picked.
#[cfg(unix)]
fn default_shell() -> String {
    let usable = |s: &String| !s.is_empty() && Path::new(s).exists();
    if let Some(shell) = login_shell().filter(usable).or_else(|| std::env::var("SHELL").ok().filter(usable)) {
        return shell;
    }
    ["/bin/zsh", "/bin/bash", "/bin/sh"].into_iter().find(|p| Path::new(p).exists()).unwrap_or("/bin/sh").to_owned()
}

/// `pw_shell` of the current user's passwd entry.
#[cfg(unix)]
pub(crate) fn login_shell() -> Option<String> {
    let mut buf = vec![0 as libc::c_char; 4096];
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: every pointer refers to a live local buffer of the stated size.
    let rc = unsafe { libc::getpwuid_r(libc::getuid(), &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result) };
    if rc != 0 || result.is_null() || pwd.pw_shell.is_null() {
        return None;
    }
    // SAFETY: on success `pw_shell` is a NUL-terminated string inside `buf`.
    let shell = unsafe { std::ffi::CStr::from_ptr(pwd.pw_shell) };
    Some(shell.to_string_lossy().into_owned())
}

#[cfg(windows)]
fn default_shell() -> String {
    for candidate in ["pwsh.exe", "powershell.exe"] {
        if let Some(path) = find_in_path(candidate) {
            return path.to_string_lossy().into_owned();
        }
    }
    std::env::var("COMSPEC").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "cmd.exe".to_owned())
}

pub(crate) fn find_in_path(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|dir| dir.join(exe)).find(|p| p.is_file())
}

/// Shell basename without extension, e.g. `zsh`, `pwsh`.
pub(crate) fn shell_title(shell: &str) -> String {
    let name = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
    let name = match name.len().checked_sub(4) {
        Some(stem) if name.is_char_boundary(stem) && name[stem..].eq_ignore_ascii_case(".exe") => &name[..stem],
        _ => name,
    };
    if name.is_empty() { shell.to_owned() } else { name.to_owned() }
}

/// `shell_title` to compare with a known shell's name: Windows file names ignore case
/// (`Bash.exe` is bash).
pub(crate) fn shell_kind(shell: &str) -> String {
    let title = shell_title(shell);
    if cfg!(windows) { title.to_ascii_lowercase() } else { title }
}

/// Variables layered over the inherited process environment.
pub(crate) fn terminal_env(user: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    env.insert("TERM".to_owned(), "xterm-256color".to_owned());
    env.insert("COLORTERM".to_owned(), "truecolor".to_owned());
    env.insert("TERM_PROGRAM".to_owned(), "OpenIDEA".to_owned());
    env.insert("TERM_PROGRAM_VERSION".to_owned(), env!("CARGO_PKG_VERSION").to_owned());
    // Linux: the IDE's own environment has a UTF-8 locale that is installed ([`ide_core::locale`]). `en_US.UTF-8` often
    // is not, and would put programs back to ASCII.
    let has_lang = user.contains_key("LANG") || std::env::var_os("LANG").is_some_and(|v| !v.is_empty());
    if !has_lang && !cfg!(target_os = "linux") {
        env.insert("LANG".to_owned(), "en_US.UTF-8".to_owned());
    }
    env.extend(user.iter().map(|(k, v)| (k.clone(), v.clone())));
    env
}

/// Older pwsh versions can crash while formatting a localized update banner
/// (PowerShell/PowerShell#28131). Keep explicit preferences in the final environment.
pub(crate) fn apply_powershell_env(shell: &str, cmd: &mut CommandBuilder) {
    let name = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
    if cfg!(windows)
        && (name.eq_ignore_ascii_case("pwsh") || name.eq_ignore_ascii_case("pwsh.exe"))
        && cmd.get_env("POWERSHELL_UPDATECHECK").is_none_or(|v| v.is_empty())
    {
        cmd.env("POWERSHELL_UPDATECHECK", "Off");
    }
}

/// Git Bash's MSYSTEM profile on Windows, when nobody chose one. A bare
/// `bash.exe` would run with the `MSYS` default, whose PATH leaves `git` and
/// the mingw64 tools out unless `<Git>\cmd` happens to be inherited — the Git
/// Bash shortcut instead sets `MSYSTEM=MINGW64`, and that is the environment
/// users expect from a "git bash" terminal (needed for git's Tab completion).
/// `None` for other shells and on Unix, or when the user or the launching
/// process already set `MSYSTEM`.
pub(crate) fn default_msystem(
    shell: &str,
    user: &BTreeMap<String, String>,
    inherited: Option<&str>,
) -> Option<&'static str> {
    if !cfg!(windows) || !matches!(shell_kind(shell).as_str(), "bash" | "sh") {
        return None;
    }
    let set = |v: Option<&str>| v.is_some_and(|v| !v.is_empty());
    if set(user.get("MSYSTEM").map(String::as_str)) || set(inherited) {
        return None;
    }
    Some("MINGW64")
}

/// MSYS2 login shells `cd "$HOME"` in `/etc/profile` unless `CHERE_INVOKING`
/// is set, so without it a login `bash` / `sh` project terminal (MSYS2's
/// `bash.exe`, Git for Windows included) would open in the home directory
/// instead of the project. `false` for other shells and on Unix, or when the
/// user or the launching process already set it.
pub(crate) fn default_chere_invoking(shell: &str, user: &BTreeMap<String, String>, inherited: Option<&str>) -> bool {
    if !cfg!(windows) || !matches!(shell_kind(shell).as_str(), "bash" | "sh") {
        return false;
    }
    let set = |v: Option<&str>| v.is_some_and(|v| !v.is_empty());
    !set(user.get("CHERE_INVOKING").map(String::as_str)) && !set(inherited)
}
