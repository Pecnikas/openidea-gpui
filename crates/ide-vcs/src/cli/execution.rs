//! Whether Git may run what a repository names, and which Git runs, for the work on this thread.

use crate::api::Repo;
use std::path::Path;

/// What git started on this thread may do, and which executable it is.
#[derive(Clone)]
struct Grant {
    allowed: bool,
    git: Option<std::sync::Arc<Path>>,
}

// `None`: nobody has decided yet. Git started now is restricted, and the first scope entered
// decides. The grant governs the git CLI only: gitoxide follows the repository's own flag.
thread_local! { static EXECUTION: std::cell::RefCell<Option<Grant>> = const { std::cell::RefCell::new(None) }; }

pub(crate) struct ExecutionScope(Option<Grant>);

impl ExecutionScope {
    pub(crate) fn enter(allowed: bool) -> Self {
        Self::enter_with(allowed, None)
    }
    /// The outermost scope decides; a scope inside it can only restrict.
    pub(crate) fn enter_with(allowed: bool, git: Option<std::sync::Arc<Path>>) -> Self {
        EXECUTION.with(|current| {
            let mut current = current.borrow_mut();
            let grant = match current.as_ref() {
                Some(outer) => Grant { allowed: outer.allowed && allowed, git: outer.git.clone() },
                None => Grant { allowed, git },
            };
            Self(current.replace(grant))
        })
    }
}

impl Drop for ExecutionScope {
    fn drop(&mut self) {
        EXECUTION.with(|current| *current.borrow_mut() = self.0.take());
    }
}

pub(crate) fn execution_allowed() -> bool {
    EXECUTION.with(|current| current.borrow().as_ref().is_some_and(|grant| grant.allowed))
}

/// The git executable of the repository whose scope this thread is in, when it may execute.
pub(crate) fn scoped_git_executable() -> Option<std::sync::Arc<Path>> {
    EXECUTION
        .with(|current| current.borrow().as_ref().filter(|grant| grant.allowed).and_then(|grant| grant.git.clone()))
}

thread_local! { static OPENING_GIT: std::cell::RefCell<Option<std::sync::Arc<Path>>> = const { std::cell::RefCell::new(None) }; }

/// Runs `f` with `git` (a project's Path to Git executable; `None` for the default) as the git
/// executable of every [`Repo`] opened in it on this thread, and of [`init`]: for work on behalf
/// of a project that opens its own repositories. It grants no execution.
pub fn with_git_executable<T>(git: Option<&Path>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<std::sync::Arc<Path>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            OPENING_GIT.with(|opening| *opening.borrow_mut() = self.0.take());
        }
    }
    let git = git.filter(|p| !p.as_os_str().is_empty()).map(std::sync::Arc::from);
    let _restore = Restore(OPENING_GIT.with(|opening| opening.replace(git)));
    f()
}

pub(crate) fn opening_git_executable() -> Option<std::sync::Arc<Path>> {
    OPENING_GIT.with(|opening| opening.borrow().clone())
}

impl Repo {
    /// Whether git may run what the repository's config names (hooks, filters, the fsmonitor,
    /// signature verifiers, a promisor) and use the configured git executable. A repository
    /// starts without it: only a caller that knows the project is trusted grants it.
    pub fn set_execution_allowed(&self, allowed: bool) {
        let _scope = self.execution_scope();
        if self.execution_allowed.swap(allowed, std::sync::atomic::Ordering::AcqRel) != allowed {
            *self.mailmaps.lock().unwrap_or_else(|p| p.into_inner()) = None;
        }
    }
    /// The git executable from this repository's project settings (`None` or empty: the default,
    /// see [`set_default_git_executable`]). A relative path resolves against the worktree root.
    /// Used only while execution is allowed.
    pub fn set_git_executable(&self, path: Option<&Path>) {
        let path = path.filter(|p| !p.as_os_str().is_empty()).map(std::sync::Arc::from);
        *self.git_executable.write().unwrap_or_else(|p| p.into_inner()) = path;
    }
    pub(crate) fn execution_scope(&self) -> ExecutionScope {
        let git = self.git_executable.read().unwrap_or_else(|p| p.into_inner()).clone();
        ExecutionScope::enter_with(self.execution_allowed.load(std::sync::atomic::Ordering::Acquire), git)
    }
}
