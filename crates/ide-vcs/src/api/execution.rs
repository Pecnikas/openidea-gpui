//! What a repository may make Git run, and which Git that is.

use super::Repo;
use crate::cli::execution::ExecutionScope;
use std::path::Path;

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
