//! Starting a task.

use super::AgentManager;
use crate::manager::changes::{git_enabled, vcs};
use crate::manager::config::model_of;
use crate::model::{AgentStatus, AgentTask, Isolation, NewAgentTask, ScheduledTurnMeta};
use crate::task::store::TaskFile;
use crate::task::turn::prompt::clean;
use crate::task::turn::title_of;
use crate::task::{Task, config, now_ms};
use crate::{automation, worktree};
use ide_core::{IdeError, IdeResult, IpcPath};
use ide_vcs::Repo;
use std::collections::{BTreeMap, BTreeSet};

impl AgentManager {
    /// Creates the task (and its worktree) and sends `req.prompt` as its first message, unless
    /// `req.idle`.
    pub async fn create(&self, req: NewAgentTask) -> IdeResult<AgentTask> {
        self.create_with_meta(req, None, None, None).await
    }

    /// Creates an automated task with an explicit display title and [`automation::AgentTaskAutomation`] provenance.
    pub async fn create_automated(
        &self,
        req: NewAgentTask,
        title: String,
        automation: automation::AgentTaskAutomation,
    ) -> IdeResult<AgentTask> {
        self.create_with_meta(req, Some(title), Some(automation), None).await
    }

    pub(crate) async fn create_with_meta(
        &self,
        req: NewAgentTask,
        explicit_title: Option<String>,
        automation_meta: Option<automation::AgentTaskAutomation>,
        comparison: Option<String>,
    ) -> IdeResult<AgentTask> {
        let spec = self
            .shared
            .spec(&req.provider)
            .ok_or_else(|| IdeError::invalid(format!("unknown agent {}", req.provider)))?;
        let prompt = clean(req.prompt).ok_or_else(|| IdeError::invalid("describe the task first"))?;
        let custom_title = explicit_title.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        let title_renamed = custom_title.is_some();
        let title = custom_title.unwrap_or_else(|| title_of(&prompt));
        let root = req.project_root.clone().map(|p| p.0).unwrap_or_else(|| self.shared.paths.project_root.clone());
        let project_root = Some(IpcPath(root.clone()));
        let id = uuid::Uuid::new_v4().simple().to_string();
        let (cwd, branch, base, base_commit, snapshot) = match req.isolation {
            Isolation::Worktree => {
                if !git_enabled(&self.shared) {
                    return Err(IdeError::invalid(
                        "worktrees need Git, which is disabled: run the task in the local checkout",
                    ));
                }
                // The UI offers worktrees for git projects only; state it when it isn't one.
                let Some(repo) = Repo::discover(&root)? else {
                    return Err(IdeError::invalid(
                        "worktrees need a git repository: run the task in the local checkout",
                    ));
                };
                let canon_repo = dunce::canonicalize(repo.root())?;
                if let Some(check) = self.shared.repo_trust.read().clone()
                    && !check(&canon_repo)
                {
                    return Err(IdeError::invalid(format!(
                        "Git repository {} is not trusted: trust the repository root before creating a worktree",
                        canon_repo.display()
                    )));
                }
                let dir = self.shared.paths.worktrees_dir.clone();
                let (t, b, task_id) = (title.clone(), req.base.clone(), id.clone());
                let c = vcs(&self.shared, move || worktree::create_for_task(&root, &dir, &task_id, &t, b.as_deref()))
                    .await?;
                (
                    c.cwd,
                    Some(c.branch),
                    Some(c.base),
                    Some(c.base_commit),
                    crate::worktree::copies::CheckoutSnapshot::default(),
                )
            }
            Isolation::Local => {
                let r = root.clone();
                let (head, before) = if git_enabled(&self.shared) {
                    vcs(&self.shared, move || {
                        Ok((worktree::head_of(&r).ok(), worktree::snapshot_with_untracked(&r).unwrap_or_default()))
                    })
                    .await?
                } else {
                    (None, crate::worktree::copies::CheckoutSnapshot::default())
                };
                let (base, commit) = head.unzip();
                (root, None, base, commit, before)
            }
        };
        // Until the session reports its own, show what the agent offered last time with the choices applied.
        let catalog = self.shared.paths.catalogs.cached(&self.shared, &spec.id);
        let mut levels = self.shared.thought_levels_for_new_task(catalog.thought_levels, &spec.id);
        let mut config = self.shared.config_for_new_task(catalog.config, &spec.id);
        let mut wanted = req.config;
        for choice in &wanted {
            if let Some(o) = config.iter_mut().find(|o| o.id == choice.id) {
                if o.category.as_deref() == Some("model")
                    && !o.values.iter().any(|v| v.value == choice.value)
                    && self.shared.accepts_any_model(&spec.id)
                {
                    o.values.push(config::unlisted_model(&choice.value));
                }
                o.current = Some(choice.value.clone());
            }
        }
        if let Some(model) = model_of(&config)
            && let Some(levels) = levels.remove(&model)
        {
            config.extend(levels.into_iter().map(|mut o| {
                if let Some(choice) =
                    wanted.iter().find(|c| c.id == o.id && o.values.iter().any(|v| v.value == c.value))
                {
                    o.current = Some(choice.value.clone());
                }
                o
            }));
        }
        if let Some(meta) = &automation_meta {
            let interactive = self
                .shared
                .new_task_approvals
                .read()
                .as_ref()
                .map(|h| h())
                .unwrap_or(ide_core::settings::NewTaskApprovals::Bypass);
            let mode = Some(meta.permissions.unwrap_or_default());
            config::clamp_automation_permissions(spec.base_id(), mode, interactive, &mut config, &mut wanted);
        }
        let now = now_ms();
        // Copies of the files the user had changed already, for rolling back the task's changes to them.
        let saved = if snapshot.before.is_empty() {
            None
        } else {
            let name = format!("{id}.before");
            let (dir, at, files) = (self.shared.paths.store_dir.join(&name), cwd.clone(), snapshot.clone());
            match vcs(&self.shared, move || worktree::save_before(&at, &files, &dir)).await {
                Ok(saved) => saved.then_some(name),
                Err(e) => {
                    tracing::warn!("saving the changed files of agent task {id}: {e}");
                    None
                }
            }
        };
        let before = snapshot.before;
        let task = AgentTask {
            turn_ended: false,
            imported: false,
            prompt_suggestions: Box::default(),
            comparison,
            expired_checkpoints: None,
            project_root,
            id,
            title,
            provider: spec.id.clone(),
            model: model_of(&config),
            status: if req.idle { AgentStatus::Ready } else { AgentStatus::Starting },
            isolation: req.isolation,
            cwd: IpcPath(cwd),
            branch,
            base,
            base_commit,
            error: None,
            created_ms: now,
            updated_ms: now,
            config,
            commands: self.shared.known_commands(&spec.id),
            usage: None,
            queue: Vec::new(),
            steering: Vec::new(),
            capabilities: self.shared.probes.lock().get(&spec.id).map(|p| p.capabilities).unwrap_or_default(),
            resets_ms: None,
            retry: None,
            background: Box::default(),
            mcp_overrides: req.mcp_overrides,
            skill_overrides: req.skill_overrides,
            memory_overrides: req.memory_overrides.filter(|m| !m.is_empty()).map(Box::new),
            stats: Box::default(),
            interrupted: None,
            unread: false,
            recovery_window_mins: None,
            automation: automation_meta.clone().map(Box::new),
        };
        let initial_scheduled = automation_meta.as_ref().map(|m| ScheduledTurnMeta {
            permissions: m.permissions,
            extra_choices: wanted.clone(),
            automation_id: Some(m.automation_id.clone()),
            session_schedule_id: None,
        });
        let file = TaskFile {
            task: task.clone(),
            session_id: None,
            entries: Vec::new(),
            wanted,
            pending_model: None,
            pending_switch: None,
            before,
            saved,
            touched: (req.isolation == Isolation::Local).then(BTreeSet::new),
            ide_saves: BTreeMap::new(),
            turn: None,
            turns: Vec::new(),
            unsent_turns: BTreeSet::new(),
            subagents: Vec::new(),
            pending_rollback: 0,
            title_renamed,
            auto_title: None,
            ephemeral: req.ephemeral,
            pending_native_fork: None,
            context_usage: None,
        };
        let handle = Task::restore(file, self.shared.clone());
        {
            let mut s = handle.state.lock();
            s.busy = !req.idle;
            if !req.idle {
                s.pending_prompt = Some(prompt.clone());
                s.active_scheduled_turn = initial_scheduled.clone();
            }
        }
        let epoch = {
            let mut tasks = self.tasks.write();
            let epoch = self.shared.shutdown_epoch();
            tasks.insert(task.id.clone(), handle.clone());
            epoch
        };
        handle.emit_task();
        handle.persist();
        if !req.idle {
            self.shared.runtime.spawn(async move { handle.run_scheduled(prompt, initial_scheduled, epoch).await });
        }
        Ok(task)
    }
}
