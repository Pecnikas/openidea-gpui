//! Coding agents (Claude Code, Codex, Gemini CLI…) driven over the Agent Client Protocol.
//!
//! A task is one agent conversation, working in its own git worktree or in the project
//! checkout. Each task runs its agent's ACP server as a child process (newline-delimited
//! JSON-RPC over stdio), folds `session/update` notifications into a timeline, and streams
//! timeline and status changes to the subscribed window. Tasks are saved under the
//! project's store directory and survive restarts; the agent session is reloaded on the
//! next prompt when the agent supports `session/load`.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

mod acp;
pub mod automation;
mod conversation;
mod extensions;
mod manager;
mod model;
mod native;
mod providers;
pub mod review;
pub mod security;
pub mod statusline;
mod task;
#[cfg(test)]
mod tests;
mod worktree;

pub use crate::automation::*;
pub use crate::model::*;
pub use extensions::skill_installer::{
    InstallRemoteSkillRequest, RemoteSkillBrowseResult, RemoteSkillCandidate, RemoteSkillFile, RemoteSkillPreview,
    SkillScanWarning, SkillScanWarningKind,
};
pub use extensions::{mcp, memory, plugins, skill_installer, skills};
pub use ide_ai::SecretStore as EnvSecrets;
pub use manager::hooks::{
    AgentSink, DispatchTrustHook, GitEnabledHook, GitExecutableHook, IdleReleaseHook, LimitsChangedHook,
    McpExecutableFn, McpServersFn, MemoryPolicyFn, NewTaskApprovalsHook, PluginsPolicyFn, RecoverySettingsHook,
    RepoTrustHook, ScheduledBlockedHook, SecurityHook, SkillsPolicy, SkillsPolicyFn, WorkspaceRootsHook,
};
pub use manager::providers::{
    base_provider_id_without_project, claude_auth_status_without_project, copilot_auth_status_with,
    login_launch_without_project, login_launch_without_project_and_host,
};
pub use manager::recorded::external::ExternalSession;
pub use manager::{AgentManager, AgentPaths, McpCallerSession};
pub use providers::catalogs::AgentCatalogs;
pub use providers::cli_update::{AgentCliInstallResult, AgentCliOffer, AgentCliUpdateResult};
pub use providers::provider::github::{gh_authenticated_accounts, gh_login_launch};
pub use providers::provider::sign_in::LoginLaunch;
pub use providers::{hermes, registry};
pub use worktree::canonical_repo_root;
