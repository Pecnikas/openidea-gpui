//! Whether a shell runs a command.

#[cfg(unix)]
use crate::manager::Io;
use crate::manager::Session;
use crate::shell::find_in_path;
#[cfg(windows)]
use crate::win;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Whether each of `sessions` runs a command (see [`TerminalManager::is_busy`]). On Windows
/// this takes one process snapshot for all of them.
pub(crate) fn busy_sessions(sessions: &[Arc<Session>]) -> Vec<bool> {
    #[cfg(windows)]
    let processes = if sessions.iter().any(|s| s.info.pid.is_some()) { win::processes() } else { Vec::new() };
    sessions
        .iter()
        .map(|session| {
            let Some(pid) = session.info.pid else { return false };
            #[cfg(unix)]
            {
                let Io::Pty { master, .. } = &session.io else { return false };
                let leader = master.lock().process_group_leader();
                leader.is_some_and(|fg| u32::try_from(fg).ok() != Some(pid))
            }
            #[cfg(windows)]
            {
                let at_prompt = session.output.lock().scrollback.at_prompt;
                runs_command(&processes, pid, session.launcher, at_prompt)
            }
            #[cfg(not(any(unix, windows)))]
            {
                let _ = pid;
                false
            }
        })
        .collect()
}

/// Whether the shell `pid` runs a command, given every process as `(pid, parent pid)`: it
/// has a child. A `launcher` runs the real shell as its only child, whose children count, unless
/// that shell says it is `at_prompt`: Git Bash's prompt forks (`__git_ps1`), and Windows still lists
/// such a child for a moment after the prompt is drawn.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn runs_command(processes: &[(u32, u32)], pid: u32, launcher: bool, at_prompt: bool) -> bool {
    let children = |parent: u32| processes.iter().filter(move |&&(p, pp)| pp == parent && p != parent).map(|&(p, _)| p);
    if launcher && at_prompt {
        return false;
    }
    if launcher {
        let mut direct = children(pid);
        if let (Some(shell), None) = (direct.next(), direct.next()) {
            return children(shell).next().is_some();
        }
    }
    children(pid).next().is_some()
}

/// Whether `shell` is Git for Windows' `bin\bash.exe` (or `bin\sh.exe`): a small launcher
/// that runs `usr\bin\bash.exe` as its child, so that child, not the launcher, is the shell
/// whose children mean a command runs. Relative names are looked up on `PATH`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_git_launcher(shell: &str) -> bool {
    let path = if Path::new(shell).is_absolute() { Some(PathBuf::from(shell)) } else { find_in_path(shell) };
    let Some(path) = path else { return false };
    let (Some(name), Some(bin)) = (path.file_name(), path.parent()) else { return false };
    bin.file_name().is_some_and(|b| b.eq_ignore_ascii_case("bin"))
        && bin.parent().is_some_and(|git| git.join("usr").join("bin").join(name).is_file())
}
