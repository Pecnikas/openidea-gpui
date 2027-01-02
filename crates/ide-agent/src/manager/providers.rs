//! The configured agents: sign-in, executables, overrides and usage limits.

use super::AgentManager;
use crate::model::{
    AcpImportOutcome, AgentEvent, AgentExecutables, AgentLimit, AgentProvider, ClaudeAuthStatus, CopilotAuthStatus,
    CustomAgentInput,
};
use crate::native;
use crate::providers::provider::LoginLaunch;
use crate::providers::{cli_update, provider};
use ide_ai::SecretStore as EnvSecrets;
use ide_core::{IdeError, IdeResult};

use std::path::Path;

/// Resolves agent `id`'s interactive sign-in command without an open project.
pub fn login_launch_without_project(
    custom_agents_dir: Option<&Path>,
    secrets: Option<&dyn EnvSecrets>,
    cwd: &Path,
    id: &str,
) -> IdeResult<LoginLaunch> {
    login_launch_without_project_and_host(custom_agents_dir, secrets, cwd, id, None)
}

/// Resolves agent `id`'s interactive sign-in command without an open project, optionally
/// targeting a GitHub Enterprise host.
pub fn login_launch_without_project_and_host(
    custom_agents_dir: Option<&Path>,
    secrets: Option<&dyn EnvSecrets>,
    cwd: &Path,
    id: &str,
    enterprise_host: Option<&str>,
) -> IdeResult<LoginLaunch> {
    let spec = provider::load(custom_agents_dir, secrets)
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| IdeError::not_found(format!("unknown agent '{id}'")))?;
    spec.login_launch_with_host(cwd, None, enterprise_host)
}

/// The account Claude Code agent `id` is signed in to, without an open project; `None` when unknown.
pub fn claude_auth_status_without_project(
    custom_agents_dir: Option<&Path>,
    secrets: Option<&dyn EnvSecrets>,
    cwd: &Path,
    id: &str,
) -> Option<ClaudeAuthStatus> {
    provider::load(custom_agents_dir, secrets).into_iter().find(|p| p.id == id)?.claude_auth_status(cwd)
}

/// The built-in agent `id` is an instance of, or `id` itself, outside a project.
pub fn base_provider_id_without_project(custom_agents_dir: Option<&Path>, id: &str) -> String {
    let specs = provider::load(custom_agents_dir, None);
    specs.iter().find(|p| p.id == id).map_or(id, |p| p.base_id()).to_owned()
}

/// Queries Copilot's default CLI sign-in status alongside authenticated `gh` accounts.
pub async fn copilot_auth_status_with(
    custom_agents_dir: Option<&Path>,
    secrets: Option<&dyn EnvSecrets>,
    cwd: &Path,
) -> CopilotAuthStatus {
    let copilot_spec = provider::load(custom_agents_dir, secrets).into_iter().find(|p| p.id == "copilot");
    copilot_auth_status_for(copilot_spec, cwd).await
}

async fn copilot_auth_status_for(copilot_spec: Option<provider::ProviderSpec>, cwd: &Path) -> CopilotAuthStatus {
    let cwd_buf = cwd.to_path_buf();
    let cli_fut = async move {
        let spec = copilot_spec?;
        native::copilot::probe_auth_status(spec, cwd_buf).await
    };
    let gh_fut = tokio::task::spawn_blocking(provider::gh_authenticated_accounts);
    let (cli, gh) = tokio::join!(cli_fut, gh_fut);
    let (gh_installed, gh_accounts) = gh.unwrap_or((false, Vec::new()));
    match cli {
        Some(cli) => CopilotAuthStatus {
            authenticated: cli.authenticated,
            login: cli.login,
            auth_type: cli.auth_type,
            status_message: cli.status_message,
            gh_installed,
            gh_accounts,
        },
        None => CopilotAuthStatus { gh_installed, gh_accounts, ..CopilotAuthStatus::default() },
    }
}

impl AgentManager {
    /// Returns the latest usage-limit windows reported by `provider` for the configured account.
    pub fn usage_limits(&self, provider: &str) -> Vec<AgentLimit> {
        self.shared.usage_limits(provider)
    }

    /// Replaces the cached usage-limit windows for `provider`, notifying listeners when they change.
    pub fn set_usage_limits(&self, provider: &str, limits: Vec<AgentLimit>) {
        self.shared.record_limits(provider.to_owned(), limits, self.shared.limits_generation(provider));
    }

    /// Clears cached usage-limit windows for `provider`, notifying listeners when any were cached.
    pub fn clear_usage_limits(&self, provider: &str) {
        self.shared.clear_limits(provider);
    }

    /// The agents (custom ones re-read), whether each is installed, and what they offered last time.
    pub fn providers(&self) -> Vec<AgentProvider> {
        let (read, specs) = self.shared.read_specs();
        let prev = self.shared.providers.read().clone();
        if self.shared.keep_specs((read, specs.clone())) {
            self.shared.probes.lock().retain(|id, _| {
                let old = prev.iter().find(|p| &p.id == id);
                let new = specs.iter().find(|p| &p.id == id);
                matches!((old, new), (Some(a), Some(b)) if a.executable() == b.executable() && a.args == b.args && a.env == b.env && a.service == b.service)
            });
        }
        let in_use: std::collections::HashSet<String> =
            self.tasks.read().values().map(|t| t.state.lock().task.provider.clone()).collect();
        let terminal_auth = self.shared.terminal_auth_args.read();
        specs
            .iter()
            .filter(|p| !provider::is_unlisted(p) || in_use.contains(&p.id))
            .map(|p| {
                let mut info = provider::describe_with_login(
                    p,
                    &self.shared.paths.project_root,
                    terminal_auth.get(&p.id).map(Vec::as_slice),
                );
                if !info.installed
                    && !info.command_overridden
                    && info.can_check_cli_update
                    && let Some(pkg) = cli_update::package(&p.id)
                {
                    info.cli_install_command = cli_update::install_command(&self.shared.paths.cli_dir.join(&p.id), pkg);
                }
                let catalog = self.shared.paths.catalogs.cached(&self.shared, &p.id);
                info.config = self.shared.config_for_new_task(catalog.config, &p.id);
                info.thought_levels = self.shared.thought_levels_for_new_task(catalog.thought_levels, &p.id);
                info.commands = self.shared.known_commands(&p.id);
                info
            })
            .collect()
    }

    /// The built-in id agent `id` is an instance of, or else `id` itself.
    pub fn base_provider_id(&self, id: &str) -> String {
        self.shared.base_id(id)
    }

    /// Resolves the interactive sign-in command for agent `id`.
    pub fn login_launch(&self, id: &str) -> IdeResult<LoginLaunch> {
        self.login_launch_with_host(id, None)
    }

    /// Resolves the interactive sign-in command for agent `id`, optionally targeting a
    /// GitHub Enterprise host.
    pub fn login_launch_with_host(&self, id: &str, enterprise_host: Option<&str>) -> IdeResult<LoginLaunch> {
        let specs = self.shared.paths.provider_specs();
        let spec = specs
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| IdeError::not_found(format!("unknown agent '{id}'")))?;
        let terminal_args = self.shared.terminal_auth_args.read().get(id).cloned();
        let launch = match enterprise_host {
            Some(host) => {
                spec.login_launch_with_host(&self.shared.paths.project_root, terminal_args.as_deref(), Some(host))?
            }
            None => spec.login_launch(&self.shared.paths.project_root, terminal_args.as_deref())?,
        };
        self.shared.paths.catalogs.clear_failed_cooldown(&self.shared, id);
        self.shared.clear_limits(id);
        Ok(launch)
    }

    /// The account Claude Code agent `id` is signed in to; `None` when unknown. Runs its CLI.
    pub fn claude_auth_status(&self, id: &str) -> Option<ClaudeAuthStatus> {
        let spec = self.shared.paths.provider_specs().into_iter().find(|p| p.id == id)?;
        spec.claude_auth_status(&self.shared.paths.project_root)
    }

    /// The installs agent `id`'s Executable setting can choose (each with its `--version`,
    /// so this spawns them) and the executable used for sign-in.
    pub fn executables(&self, id: &str) -> IdeResult<AgentExecutables> {
        let spec = self
            .shared
            .paths
            .provider_specs()
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| IdeError::not_found(format!("unknown agent '{id}'")))?;
        let base = spec.base_id().to_owned();
        let managed = provider::builtin_spec(&base).zip(cli_update::package(&base)).and_then(|(builtin, pkg)| {
            cli_update::managed_cli(&self.shared.paths.cli_dir.join(&base), pkg, &builtin.command)
        });
        let terminal_args = self.shared.terminal_auth_args.read().get(id).cloned();
        let executables = spec.executables(managed, &self.shared.paths.project_root, terminal_args.as_deref());
        if executables.signed_in == Some(true) {
            // Sign-in may have completed in a terminal outside the IDE.
            self.shared.paths.catalogs.clear_failed_cooldown(&self.shared, id);
        }
        Ok(executables)
    }

    /// Queries Copilot's default CLI sign-in status alongside authenticated `gh` accounts.
    pub async fn copilot_auth_status(&self) -> CopilotAuthStatus {
        let spec = self.shared.paths.provider_specs().into_iter().find(|p| p.id == "copilot");
        let status = copilot_auth_status_for(spec, &self.shared.paths.project_root).await;
        if status.authenticated || !status.gh_accounts.is_empty() {
            self.shared.paths.catalogs.clear_failed_cooldown(&self.shared, "copilot");
        }
        status
    }

    /// Overrides built-in `id`'s command with `command` (the driver and arguments stay
    /// the built-in's) through its agent file, or returns it to auto-detection with `None`.
    pub fn set_builtin_command(&self, id: &str, command: Option<String>) -> IdeResult<()> {
        let Some(dir) = self.shared.paths.custom_agents_dir.clone() else {
            return Err(IdeError::unavailable("there is no custom agents directory"));
        };
        provider::set_builtin_command(&dir, self.shared.env_secrets(), id, command.as_deref())?;
        self.shared.clear_limits(id);
        Ok(())
    }

    /// Sets the extra arguments of a directly launched built-in ACP agent; empty resets them.
    pub fn set_builtin_additional_args(&self, id: &str, args: Vec<String>) -> IdeResult<()> {
        let Some(dir) = self.shared.paths.custom_agents_dir.as_deref() else {
            return Err(IdeError::unavailable("there is no custom agents directory"));
        };
        provider::set_builtin_additional_args(dir, self.shared.env_secrets(), id, args)
    }

    /// Sets the environment variables built-in `id` (or an instance of one) starts with; empty clears them.
    pub fn set_builtin_env(&self, id: &str, env: std::collections::BTreeMap<String, String>) -> IdeResult<()> {
        let Some(dir) = self.shared.paths.custom_agents_dir.clone() else {
            return Err(IdeError::unavailable("there is no custom agents directory"));
        };
        provider::set_builtin_env(&dir, self.shared.env_secrets(), id, env)?;
        self.shared.paths.catalogs.evict_if_idle(&self.shared, id);
        self.shared.paths.catalogs.copilot_catalogs().clear();
        self.shared.clear_limits(id);
        Ok(())
    }

    /// Saves a new custom ACP agent, or an instance of a built-in agent, through its agent file.
    pub fn save_custom_agent(&self, input: CustomAgentInput) -> IdeResult<()> {
        let Some(dir) = self.shared.paths.custom_agents_dir.clone() else {
            return Err(IdeError::unavailable("there is no custom agents directory"));
        };
        provider::save_custom(&dir, self.shared.env_secrets(), &input)?;
        *self.shared.providers.write() = self.shared.paths.provider_specs();
        self.shared.clear_limits(&input.id);
        Ok(())
    }

    /// Removes a custom agent's file (registry installs go through `registry_remove`).
    pub fn remove_custom_agent(&self, id: &str) -> IdeResult<()> {
        let Some(dir) = self.shared.paths.custom_agents_dir.clone() else {
            return Err(IdeError::unavailable("there is no custom agents directory"));
        };
        provider::remove_custom(&dir, self.shared.env_secrets(), id)?;
        *self.shared.providers.write() = self.shared.paths.provider_specs();
        self.shared.paths.catalogs.evict_if_idle(&self.shared, id);
        self.shared.clear_limits(id);
        Ok(())
    }

    /// Imports a JetBrains `acp.json` file's `agent_servers` entries as custom agents.
    pub fn import_acp_agents(&self, text: &str) -> IdeResult<Vec<AcpImportOutcome>> {
        let Some(dir) = self.shared.paths.custom_agents_dir.clone() else {
            return Err(IdeError::unavailable("there is no custom agents directory"));
        };
        provider::import_acp(&dir, self.shared.env_secrets(), text)
    }

    /// Re-reads configured/installed agents, drops cached probes, and notifies subscribers.
    pub fn reload_providers(&self) {
        self.shared.keep_specs(self.shared.read_specs());
        self.shared.probes.lock().clear();
        self.shared.copilot_acp_fallback.lock().clear();
        self.shared.paths.catalogs.copilot_catalogs().clear();
        self.shared.emit(AgentEvent::Providers);
    }
}
