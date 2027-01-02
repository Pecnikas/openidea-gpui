//! Telling an observer about each command.

use std::process::Command;

/// Called once per git child with its id, success flag, and stderr.
pub type GitCommandObserver = std::sync::Arc<dyn Fn(u64, bool, &str) + Send + Sync>;

static COMMAND_OBSERVER: std::sync::RwLock<Option<(&'static str, GitCommandObserver)>> = std::sync::RwLock::new(None);

/// Installs the completion observer and the environment variable carrying each
/// child's unique id to its credential helper.
pub fn set_git_command_observer(env_name: &'static str, observer: GitCommandObserver) {
    *COMMAND_OBSERVER.write().unwrap_or_else(|e| e.into_inner()) = Some((env_name, observer));
}

pub(super) struct CommandSession {
    pub(super) id: u64,
    observer: Option<GitCommandObserver>,
    /// Withdraws what the command authenticated to GitHub with.
    _github: Option<Box<dyn std::any::Any + Send + Sync>>,
}

/// Lets a project's GitHub account authenticate the command, unless the command came with credentials of its
/// own. Every command gets it: a checkout can download LFS objects, and a partial clone any object.
fn github_access(cmd: &mut Command) -> Option<Box<dyn std::any::Any + Send + Sync>> {
    let access = ide_core::project_env::github_access(cmd.get_current_dir()?)?;
    if cmd.get_envs().any(|(key, value)| key == "GIT_CONFIG_COUNT" && value.is_some()) {
        return None;
    }
    let git = access.git();
    cmd.envs(git.env);
    git.guard
}

impl CommandSession {
    pub(super) fn start(cmd: &mut Command) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let hook = COMMAND_OBSERVER.read().unwrap_or_else(|e| e.into_inner()).clone();
        let observer = hook.map(|(env_name, observer)| {
            cmd.env(env_name, id.to_string());
            observer
        });
        Self { id, observer, _github: github_access(cmd) }
    }

    pub(super) fn finish(&mut self, success: bool, stderr: &str) {
        if let Some(observer) = self.observer.take() {
            observer(self.id, success, stderr);
        }
    }
}

impl Drop for CommandSession {
    fn drop(&mut self) {
        // Cancellation or an I/O error discards only this child's pending answers.
        self.finish(false, "");
    }
}
