//! The skills and memories handed to an agent as it starts.

use crate::extensions::{memory, skills};
use crate::manager::blocking;
use crate::model::AgentSkillState;
use crate::task::Task;
use ide_core::IdeError;
use std::path::Path;

impl Task {
    /// The skills offered in this project: every discovery resolved against the policies
    /// and the task's overrides.
    pub(crate) async fn skill_states(&self) -> Vec<AgentSkillState> {
        let (skills_hook, overrides, task_root, project_root, home) = {
            let shared = &self.shared;
            let skills_hook = shared.skills_policy_hook.read().clone();
            let (overrides, task_root) = {
                let s = self.state.lock();
                (s.task.skill_overrides.clone(), s.task.project_root.as_ref().map(|p| p.0.clone()))
            };
            (skills_hook, overrides, task_root, shared.paths.project_root.clone(), shared.paths.home_dir.clone())
        };
        blocking(move || {
            let policy = skills_hook.as_ref().map(|hook| hook()).unwrap_or_default();
            let mut roots = Vec::new();
            if let Some(tr) = task_root {
                roots.push(tr);
            }
            roots.extend(policy.workspace_roots.iter().cloned());
            roots.push(project_root);
            Ok(skills::resolve(
                skills::discover_skills_with_indexed_files(
                    &roots,
                    home.as_deref(),
                    &policy.plugin_dirs,
                    &[],
                    &policy.indexed_skill_files,
                ),
                Some(&overrides),
                &policy.workspace,
                &policy.user,
                policy.workspace_trusted,
            ))
        })
        .await
        .unwrap_or_default()
    }

    /// Stages the session's skills into the task's farm and reports what its CLI takes.
    /// Nothing staged for an ACP agent (its `/` menu is filtered instead), and a failed
    /// stage (locked files, full disk) runs the session without the farm.
    pub(crate) async fn stage_skills(&self, provider: &str, cwd: &Path) -> Option<skills::Delivery> {
        let states = self.skill_states().await;
        let (farm, home, out_cwd) = {
            (
                skills::farm_dir(&self.shared.paths.store_dir, &self.id),
                self.shared.paths.home_dir.clone(),
                cwd.to_path_buf(),
            )
        };
        let provider = provider.to_owned();
        match blocking(move || {
            skills::stage(&farm, &provider, &states, &out_cwd, home.as_deref())
                .map_err(|e| IdeError::internal(e.to_string()))
        })
        .await
        {
            Ok(delivery) => Some(delivery),
            Err(e) => {
                tracing::warn!("agent task {}: staging its skills failed: {e}", self.id);
                None
            }
        }
    }

    /// Resolves and stages the session's memory delivery (`_meta.openidea.memory`).
    pub(crate) async fn stage_memory(&self, provider: &str, cwd: &Path) -> Option<memory::Delivery> {
        let (policy, overrides, home, roots) = {
            let shared = &self.shared;
            let mut policy = shared.memory_policy_hook.read().as_ref().map(|hook| hook()).unwrap_or_default();
            let (overrides, task_root) = {
                let s = self.state.lock();
                (s.task.memory_overrides.as_deref().cloned(), s.task.project_root.as_ref().map(|p| p.0.clone()))
            };
            let mut roots = Vec::new();
            if let Some(tr) = task_root {
                roots.push(tr);
            }
            roots.extend(policy.workspace_roots.iter().cloned());
            roots.push(shared.paths.project_root.clone());
            policy.workspace_roots = roots.clone();
            (policy, overrides, shared.paths.home_dir.clone(), roots)
        };
        let farm = memory::farm_dir(&self.shared.paths.store_dir, &self.id);
        let out_cwd = cwd.to_path_buf();
        let provider = provider.to_owned();
        match blocking(move || {
            let entries = memory::discover_memories(&roots, home.as_deref());
            let states = memory::resolve_entries(entries, overrides.as_ref(), &policy);
            let (auto_mode, _) = memory::resolve_provider_auto_memory(&provider, overrides.as_ref(), &policy);
            memory::stage(&farm, &provider, &states, auto_mode, &out_cwd, home.as_deref())
                .map_err(|e| IdeError::internal(e.to_string()))
        })
        .await
        {
            Ok(delivery) => Some(delivery),
            Err(e) => {
                tracing::warn!("agent task {}: staging its memory failed: {e}", self.id);
                None
            }
        }
    }
}
