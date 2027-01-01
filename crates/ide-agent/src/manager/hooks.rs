//! What the app answers for the manager: settings, trust and policies.

use super::AgentManager;
use crate::extensions::{memory, plugins};
use crate::model::{AgentEvent, Isolation, McpServer, ScheduledTurnMeta};
use crate::providers::provider;
use crate::task::Task;
use ide_core::settings::AgentSkillPolicy;
use ide_jsonrpc::{Handler, Peer};
use std::collections::BTreeMap;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Receives the events of one project's tasks.
pub type AgentSink = Arc<dyn Fn(AgentEvent) + Send + Sync>;

/// Returns the active command execution security policy for the project.
pub type SecurityHook = Arc<dyn Fn() -> ide_core::settings::AgentSecuritySettings + Send + Sync>;

/// Returns the user's choice of the approvals new tasks start with.
pub type NewTaskApprovalsHook = Arc<dyn Fn() -> ide_core::settings::NewTaskApprovals + Send + Sync>;

/// Checks whether a canonical Git repository root is trusted before creating a worktree in it.
pub type RepoTrustHook = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// Re-checks persisted workspace/repo trust right before a scheduled turn dispatches (including
/// when popped from `AgentTask::queue` after waiting behind an active turn).
pub type DispatchTrustHook = Arc<dyn Fn(&Path, Isolation) -> Result<(), String> + Send + Sync>;

/// Notified when a queued scheduled turn is blocked at dispatch time (e.g. Restricted Mode or
/// unconfirmed approval ceiling) so the host can pause the owning schedule and surface why.
pub type ScheduledBlockedHook = Arc<dyn Fn(&ScheduledTurnMeta, &str) + Send + Sync>;

/// Returns the roots of the project's workspace an agent may work in: the project and the
/// attached projects the user trusts.
pub type WorkspaceRootsHook = Arc<dyn Fn() -> Vec<PathBuf> + Send + Sync>;

/// Returns the project's git executable (`None`: the default), which the tasks' git runs.
pub type GitExecutableHook = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// Whether the project's Git integration is on (Settings › Version Control › Git).
pub type GitEnabledHook = Arc<dyn Fn() -> bool + Send + Sync>;

/// Returns the user's transient network retry window and cold-reopen recovery policy.
pub type RecoverySettingsHook = Arc<
    dyn Fn() -> (ide_core::settings::NetworkRetryWindow, ide_core::settings::ResumeInterruptedPolicy) + Send + Sync,
>;

/// Returns how long an idle resumable agent stays alive after its turn (`None`: never release on idle).
pub type IdleReleaseHook = Arc<dyn Fn() -> Option<Duration> + Send + Sync>;

/// Starts the ACP server of a provider in a directory, speaking to `client`.
pub(crate) type Connector = Arc<
    dyn Fn(&provider::ProviderSpec, &Path, Arc<dyn Handler>, Box<dyn Fn(String) + Send + Sync>) -> std::io::Result<Peer>
        + Send
        + Sync,
>;

/// Returns the configured MCP servers (User and Workspace) for this project.
pub type McpServersFn = dyn Fn() -> Vec<McpServer> + Send + Sync;

/// Returns the executable of the running built-in MCP server, if any.
pub type McpExecutableFn = dyn Fn() -> Option<PathBuf> + Send + Sync;

/// The `[agents.skills.<name>]` policies a session resolves against: the user's (global
/// `settings.toml`), the workspace's (`.openidea/settings.toml`), and whether the workspace
/// is trusted (an untrusted one can only turn skills off).
#[derive(Clone, Debug)]
pub struct SkillsPolicy {
    pub user: BTreeMap<String, AgentSkillPolicy>,
    pub workspace: BTreeMap<String, AgentSkillPolicy>,
    pub workspace_trusted: bool,
    /// All workspace folders (the project root plus any multi-repo workspace members).
    pub workspace_roots: Vec<PathBuf>,
    /// Validated `<dir>` folders contributed by live OpenIDEA plugins (`[[contributes.skills]]`).
    pub plugin_dirs: Vec<PathBuf>,
    /// Non-ignored `SKILL.md` file paths surfaced by the project file index, enabling discovery
    /// of deeply nested workspace skills beyond the 2-level direct directory walk.
    pub indexed_skill_files: Vec<PathBuf>,
}

impl Default for SkillsPolicy {
    fn default() -> Self {
        Self {
            user: BTreeMap::new(),
            workspace: BTreeMap::new(),
            workspace_trusted: true,
            workspace_roots: Vec::new(),
            plugin_dirs: Vec::new(),
            indexed_skill_files: Vec::new(),
        }
    }
}

/// Returns the skill policies for this project.
pub type SkillsPolicyFn = dyn Fn() -> SkillsPolicy + Send + Sync;

/// Returns the memory policies for this project.
pub type MemoryPolicyFn = dyn Fn() -> memory::MemoryPolicy + Send + Sync;

/// Returns the agent plugin policies for this project.
pub type PluginsPolicyFn = dyn Fn() -> plugins::PluginsPolicy + Send + Sync;

/// Invoked when a provider's cached usage limits change or are cleared.
pub type LimitsChangedHook = Arc<dyn Fn(&str) + Send + Sync>;

impl AgentManager {
    /// Sets the callback used to read the active command execution security policy.
    pub fn set_security_hook(&self, hook: SecurityHook) {
        *self.shared.security.write() = Some(hook);
    }

    /// Sets the callback invoked when a provider's cached usage limits change or are cleared.
    pub fn set_limits_changed_hook(&self, hook: LimitsChangedHook) {
        *self.shared.limits_changed_hook.write() = Some(hook);
    }

    /// Sets the callback that reads which approvals new tasks start with.
    pub fn set_new_task_approvals_hook(&self, hook: NewTaskApprovalsHook) {
        *self.shared.new_task_approvals.write() = Some(hook);
    }

    /// Sets the callback that verifies whether a canonical Git repository root is trusted
    /// before creating a worktree in it.
    pub fn set_repo_trust_hook(&self, hook: RepoTrustHook) {
        *self.shared.repo_trust.write() = Some(hook);
    }

    /// Sets the callback that re-checks persisted trust right before dispatching a scheduled turn.
    pub fn set_dispatch_trust_hook(&self, hook: DispatchTrustHook) {
        *self.shared.dispatch_trust.write() = Some(hook);
    }

    /// Sets the callback invoked when a queued scheduled turn is blocked at dispatch time.
    pub fn set_scheduled_blocked_hook(&self, hook: ScheduledBlockedHook) {
        *self.shared.scheduled_blocked.write() = Some(hook);
    }

    /// Sets the callback that reads session recovery and transient network retry settings.
    pub fn set_recovery_settings_hook(&self, hook: RecoverySettingsHook) {
        *self.shared.recovery_settings.write() = Some(hook);
    }

    /// Sets the callback that reads how long an idle resumable agent stays alive (`None`: never).
    pub fn set_idle_release_hook(&self, hook: IdleReleaseHook) {
        *self.shared.idle_release_hook.write() = Some(hook);
    }

    /// Returns the currently configured idle-release delay (`None`: disabled).
    pub fn idle_release_delay(&self) -> Option<Duration> {
        self.shared.idle_release_delay()
    }

    /// Sets the callback that lists the workspace roots offered to agents besides a task's own.
    pub fn set_workspace_roots_hook(&self, hook: WorkspaceRootsHook) {
        *self.shared.workspace_roots.write() = Some(hook);
    }

    /// Sets the callback that reads the project's git executable.
    pub fn set_git_executable_hook(&self, hook: GitExecutableHook) {
        *self.shared.git_executable.write() = Some(hook);
    }

    /// Sets the callback that tells whether Git integration is on; off, tasks run no git.
    pub fn set_git_enabled_hook(&self, hook: GitEnabledHook) {
        *self.shared.git_enabled.write() = Some(hook);
    }

    /// Provides the user and workspace MCP servers configured in settings.
    pub fn set_mcp_servers_hook(&self, hook: Box<McpServersFn>) {
        *self.shared.mcp_servers_hook.write() = Some(Arc::from(hook));
    }

    /// Provides the executable of the running built-in MCP server for this host.
    pub fn set_mcp_executable_hook(&self, hook: Box<McpExecutableFn>) {
        *self.shared.mcp_executable_hook.write() = Some(Arc::from(hook));
    }

    /// Provides the user and workspace skill policies and the workspace's trust.
    pub fn set_skills_policy_hook(&self, hook: Box<SkillsPolicyFn>) {
        *self.shared.skills_policy_hook.write() = Some(Arc::from(hook));
    }

    /// Provides the user and workspace memory policies and the workspace's trust.
    pub fn set_memory_policy_hook(&self, hook: Box<MemoryPolicyFn>) {
        *self.shared.memory_policy_hook.write() = Some(Arc::from(hook));
    }

    /// Provides the user and workspace agent plugin policies and the workspace's trust.
    pub fn set_plugins_policy_hook(&self, hook: Box<PluginsPolicyFn>) {
        *self.shared.plugins_policy_hook.write() = Some(Arc::from(hook));
    }

    /// Re-evaluates idle release for currently idle tasks after the timeout setting changes.
    pub fn notify_idle_release_changed(&self) {
        let tasks: Vec<Arc<Task>> = self.tasks.read().values().cloned().collect();
        let live_tasks: Vec<Arc<Task>> = tasks
            .into_iter()
            .filter(|task| task.live.lock().as_ref().is_some_and(|l| l.resumable && !l.peer.is_closed()))
            .collect();
        if live_tasks.is_empty() {
            return;
        }
        let delay = self.shared.idle_release_delay();
        for task in live_tasks {
            task.schedule_idle_release_with(delay, true, None);
        }
    }
}
