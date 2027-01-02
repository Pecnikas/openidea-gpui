//! The slash commands a provider offers before it has a session.

use super::{AgentManager, blocking};
use crate::extensions::{plugins, skills};
use crate::model::{AgentCommand, AgentCommandSource};
use crate::native;
use crate::providers::hermes;
use crate::task::Task;
use ide_core::IdeResult;
use std::sync::Arc;

impl AgentManager {
    /// The slash commands to complete for `provider`, in `task`'s directory or (without one)
    /// in the project: what the agent offered last time there, unadvertised builtins,
    /// for Claude Code the skills and custom commands on disk it has not listed (for
    /// Hermes, its profile's skills), and the skills hub's active skills for every agent.
    pub async fn commands(&self, provider: &str, task: Option<&str>) -> IdeResult<Vec<AgentCommand>> {
        self.list_commands(provider, task, true).await
    }

    /// [`commands`](Self::commands) without starting the agent to ask it, which would run in the project's folder:
    /// for a project that is not trusted.
    pub async fn known_commands(&self, provider: &str, task: Option<&str>) -> IdeResult<Vec<AgentCommand>> {
        self.list_commands(provider, task, false).await
    }

    async fn list_commands(&self, provider: &str, task: Option<&str>, ask: bool) -> IdeResult<Vec<AgentCommand>> {
        let (provider, offered, cwd) = match task {
            Some(id) => {
                let task = self.task(id)?;
                let s = task.state.lock();
                // A task without a session's list yet (archived, or just unarchived) offers
                // what its agent offered last time in the project.
                let offered = if s.task.commands.is_empty() {
                    self.shared.known_commands(&s.task.provider)
                } else {
                    s.task.commands.clone()
                };
                (s.task.provider.clone(), offered, s.task.cwd.0.clone())
            }
            None => (provider.to_owned(), self.shared.known_commands(provider), self.shared.paths.project_root.clone()),
        };
        // Commands the agent implements itself and never lists (its CLI builtins):
        // merged without duplicating what `availableCommands` or the disk offer.
        let mut offered = offered;
        if ask && task.is_none() {
            let shared = self.shared.clone();
            let provider_id = provider.clone();
            let flight = blocking(move || {
                Ok(shared
                    .paths
                    .provider_specs()
                    .into_iter()
                    .find(|spec| spec.id == provider_id)
                    .and_then(|spec| shared.paths.catalogs.request(&shared, spec, false, None).1))
            })
            .await?;
            if let Some(mut ready) = flight {
                while !*ready.borrow_and_update() {
                    if ready.changed().await.is_err() {
                        break;
                    }
                }
            }
            offered = self.shared.known_commands(&provider);
        }
        let base_id = self.shared.base_id(&provider);
        for command in builtin_commands(&base_id) {
            if !offered.iter().any(|c| c.name == command.name) {
                offered.push(command);
            }
        }
        let home = self.shared.paths.home_dir.clone();
        if base_id == "hermes" || provider.starts_with("hermes-") {
            let hermes_home = home.clone();
            let hermes_provider = provider.clone();
            let hermes_base = base_id.clone();
            let found = blocking(move || {
                let profile = hermes::root(hermes_home.as_deref()).and_then(|root| {
                    hermes::profile_home(&root, &hermes_provider).or_else(|| hermes::profile_home(&root, &hermes_base))
                });
                Ok(profile.map(|p| skills::hermes(&p)).unwrap_or_default())
            })
            .await?;
            offered = skills::merge(offered, found);
        } else if base_id == "claude" || base_id == "claude-acp" {
            let claude_cwd = cwd.clone();
            let found = blocking(move || Ok(skills::discover(&claude_cwd, home.as_deref()))).await?;
            offered = skills::merge(offered, found);
        }
        // The hub's active skills complete on every agent; its `off` ones drop out here
        // (including entries `offered` already held), which is all the enforcement an ACP agent gets.
        let holder = self.task_for_commands(&provider, task);
        let states = match holder {
            Some(holder) => holder.skill_states().await,
            None => {
                let (skills_hook, plugins_hook, root, home) = {
                    let shared = &self.shared;
                    (
                        shared.skills_policy_hook.read().clone(),
                        shared.plugins_policy_hook.read().clone(),
                        shared.paths.project_root.clone(),
                        shared.paths.home_dir.clone(),
                    )
                };
                let cmd_provider = base_id.clone();
                blocking(move || {
                    let policy = skills_hook.as_ref().map(|hook| hook()).unwrap_or_default();
                    let mut p_pol = plugins_hook.as_ref().map(|hook| hook()).unwrap_or_default();
                    let roots = if policy.workspace_roots.is_empty() { vec![root] } else { policy.workspace_roots };
                    if p_pol.workspace_roots.is_empty() {
                        p_pol.workspace_roots = roots.clone();
                    }
                    let p_states =
                        plugins::resolve_plugins(plugins::discover_plugins(&roots, home.as_deref()), &p_pol, None);
                    let projected = plugins::projected_skill_roots(&p_states, Some(&cmd_provider));
                    Ok(skills::resolve(
                        skills::discover_skills_with_indexed_files(
                            &roots,
                            home.as_deref(),
                            &policy.plugin_dirs,
                            &projected,
                            &policy.indexed_skill_files,
                        ),
                        None,
                        &policy.workspace,
                        &policy.user,
                        policy.workspace_trusted,
                    ))
                })
                .await
                .unwrap_or_default()
            }
        };
        Ok(skills::menu_commands(offered, &states))
    }

    /// The task to resolve skills for, when the commands are for one and its provider matches.
    fn task_for_commands(&self, provider: &str, task: Option<&str>) -> Option<Arc<Task>> {
        let task = self.task(task?).ok()?;
        let matches = task.state.lock().task.provider == provider;
        matches.then_some(task)
    }
}

/// Commands the agent implements on its own and never lists in `availableCommands`.
fn builtin_commands(provider: &str) -> Vec<AgentCommand> {
    match provider {
        // Codex app-server has no command-list API, so the native adapter supplies its
        // stable builtins and merges the session's dynamic skills separately.
        "codex" => native::codex::builtin_commands(),
        // OpenCode ACP handles `/compact` via session.summarize but omits it from its command list.
        "opencode" => vec![AgentCommand {
            name: "compact".into(),
            description: "compact the conversation".into(),
            hint: None,
            source: AgentCommandSource::Command,
            choices: Vec::new(),
        }],
        _ => Vec::new(),
    }
}
