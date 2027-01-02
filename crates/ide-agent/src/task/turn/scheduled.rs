//! Turns nobody watches, and the permissions they are held to.

use crate::manager::config::model_of;
use crate::model::{AgentConfigChoice, Isolation, ScheduledTurnMeta};
use crate::task::update::sync_usage_context_size;
use crate::task::{Live, Task, config};
use crate::{automation, worktree};
use ide_core::{IdeError, IdeResult, IpcPath};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// How long a scheduled turn waits for the agent to apply a setting. A Send Later or `/loop`
/// message stays claimed until its settings are in place, and Send Now refuses while it is.
const SCHEDULED_CONFIG_TIMEOUT: Duration =
    if cfg!(test) { Duration::from_millis(500) } else { Duration::from_secs(30) };

impl Task {
    /// Verifies that a worktree task's `cwd` still resolves strictly inside its own worktree
    /// checkout root under `worktrees_dir`, canonicalizing `s.task.cwd` in place.
    pub(crate) fn verify_worktree_cwd_confined(&self) -> IdeResult<PathBuf> {
        let (isolation, cwd) = {
            let s = self.state.lock();
            (s.task.isolation, s.task.cwd.0.clone())
        };
        if isolation != Isolation::Worktree {
            return Ok(cwd);
        }
        let canon_cwd = worktree::verify_confined_worktree_cwd(&self.shared.paths.worktrees_dir, &cwd)?;
        if canon_cwd != cwd {
            self.state.lock().task.cwd = IpcPath(canon_cwd.clone());
        }
        Ok(canon_cwd)
    }

    pub(crate) async fn enforce_scheduled_permissions_inner(
        self: &Arc<Self>,
        mode: Option<automation::AutomationPermissionMode>,
        extra_choices: &[AgentConfigChoice],
    ) -> IdeResult<()> {
        let interactive = self
            .shared
            .new_task_approvals
            .read()
            .as_ref()
            .map(|h| h())
            .unwrap_or(ide_core::settings::NewTaskApprovals::Bypass);
        let base = {
            let provider = self.state.lock().task.provider.clone();
            self.shared.base_id(&provider)
        };
        {
            let mut s = self.state.lock();
            let model_opt_id =
                s.task.config.iter().find(|o| o.category.as_deref() == Some("model")).map(|o| o.id.clone());
            let current_model = model_of(&s.task.config);
            let switching_model = extra_choices.iter().any(|c| {
                (model_opt_id.as_deref() == Some(c.id.as_str()) || c.id == "model")
                    && current_model.as_deref() != Some(c.value.as_str())
            });
            if switching_model {
                let per_model_ids: HashSet<String> =
                    s.task.config.iter().filter(|o| config::is_per_model_option(o)).map(|o| o.id.clone()).collect();
                s.wanted.retain(|c| !per_model_ids.contains(&c.id) && !config::is_per_model_option_id(&c.id));
            }
            for choice in extra_choices {
                if let Some(existing) = s.wanted.iter_mut().find(|c| c.id == choice.id) {
                    existing.value = choice.value.clone();
                } else {
                    s.wanted.push(choice.clone());
                }
            }
            let mut config = s.task.config.clone();
            let mut wanted = s.wanted.clone();
            config::clamp_automation_permissions(&base, mode, interactive, &mut config, &mut wanted);
            s.wanted = wanted;
        }
        self.persist();

        let live = self.live.lock().clone().filter(|l| !l.peer.is_closed());
        if let Some(live) = live {
            self.send_scheduled_choices(&live, extra_choices).await;
            // Computed after the choices: a model switch can change the approval options.
            let to_apply = {
                let mut s = self.state.lock();
                let mut target_config = s.task.config.clone();
                let mut target_wanted = s.wanted.clone();
                config::clamp_automation_permissions(&base, mode, interactive, &mut target_config, &mut target_wanted);
                let mut diffs = Vec::new();
                for next_opt in &target_config {
                    let prev_cur =
                        s.task.config.iter().find(|o| o.id == next_opt.id).and_then(|o| o.current.as_deref());
                    if let Some(next_val) = next_opt.current.as_deref()
                        && prev_cur != Some(next_val)
                        && next_opt.values.iter().any(|v| v.value == next_val)
                    {
                        diffs.push((next_opt.id.clone(), next_val.to_owned()));
                    }
                }
                s.wanted = target_wanted;
                diffs
            };
            for (opt_id, val) in to_apply {
                let Some(target_opt) = self.state.lock().task.config.iter().find(|o| o.id == opt_id).cloned() else {
                    continue;
                };
                if config::is_client_approval(&opt_id) {
                    if let Some(o) = self.state.lock().task.config.iter_mut().find(|o| o.id == opt_id) {
                        o.current = Some(val);
                    }
                    continue;
                }
                let (method, mut params) = config::set_request(&target_opt, &val);
                params["sessionId"] = json!(live.session);
                let reply = tokio::time::timeout(SCHEDULED_CONFIG_TIMEOUT, live.peer.request(method, params, None));
                let reply: Value = reply.await.unwrap_or(Err(ide_jsonrpc::RpcError::Timeout)).map_err(|e| {
                    IdeError::internal(format!(
                        "Agent rejected required approval setting ({opt_id}={val}): {}",
                        self.describe(e)
                    ))
                })?;
                if let Some(options) = reply.get("configOptions") {
                    self.merge_session_config(&mut self.state.lock(), options, Some(live.driver));
                } else if let Some(o) = self.state.lock().task.config.iter_mut().find(|o| o.id == opt_id) {
                    o.current = Some(val);
                }
            }
            let current_cfg = self.state.lock().task.config.clone();
            config::verify_automation_ceiling(&base, mode, interactive, &current_cfg).map_err(IdeError::invalid)?;
            self.approve_pending();
            self.persist();
            self.emit_task();
        }
        Ok(())
    }

    /// Sends a scheduled turn's settings other than approvals (model, effort…) to the running
    /// agent. One it refuses or doesn't answer is logged: the turn still runs.
    async fn send_scheduled_choices(&self, live: &Live, choices: &[AgentConfigChoice]) {
        // The model first: its reply lists the per-model options (effort, context tier…) sent last.
        let mut choices = choices.to_vec();
        {
            let s = self.state.lock();
            choices.sort_by_key(|c| match s.task.config.iter().find(|o| o.id == c.id) {
                Some(o) if o.category.as_deref() == Some("model") => 0,
                Some(o) if config::is_per_model_option(o) => 2,
                None if c.id == "model" => 0,
                None if config::is_per_model_option_id(&c.id) => 2,
                _ => 1,
            });
        }
        for choice in choices {
            let Some(option) = self.state.lock().task.config.iter().find(|o| o.id == choice.id).cloned() else {
                continue;
            };
            let already = option.id != "service_tier" && option.current.as_deref() == Some(choice.value.as_str());
            if config::is_approval_option(&option)
                || config::is_approval_option_id(&option.id)
                || already
                || !option.values.iter().any(|v| v.value == choice.value)
            {
                continue;
            }
            {
                let mut sent = self.config_sent.lock();
                sent.retain(|(id, _)| id != &choice.id);
                sent.insert((choice.id.clone(), choice.value.clone()));
            }
            let (method, mut params) = config::set_request(&option, &choice.value);
            params["sessionId"] = json!(live.session);
            let reply =
                tokio::time::timeout(SCHEDULED_CONFIG_TIMEOUT, live.peer.request::<_, Value>(method, params, None));
            match reply.await.unwrap_or(Err(ide_jsonrpc::RpcError::Timeout)) {
                Ok(reply) => {
                    let mut s = self.state.lock();
                    if let Some(options) = reply.get("configOptions") {
                        self.merge_session_config(&mut s, options, Some(live.driver));
                    } else {
                        if option.category.as_deref() == Some("model")
                            && option.current.as_deref() != Some(choice.value.as_str())
                        {
                            s.task.config.retain(|o| !config::is_per_model_option(o));
                        }
                        if let Some(o) = s.task.config.iter_mut().find(|o| o.id == choice.id) {
                            o.current = Some(choice.value);
                        }
                    }
                    s.task.model = model_of(&s.task.config).or(s.task.model.take());
                    sync_usage_context_size(&mut s.task);
                }
                Err(e) => tracing::warn!(
                    "agent task {}: setting {} to {} for a scheduled turn failed: {}",
                    self.id,
                    choice.id,
                    choice.value,
                    self.describe(e)
                ),
            }
        }
    }

    pub(super) async fn check_scheduled_dispatch_guard(
        self: &Arc<Self>,
        meta: &ScheduledTurnMeta,
    ) -> Result<(), String> {
        self.verify_worktree_cwd_confined().map_err(|e| e.to_string())?;
        self.check_dispatch_trust()?;
        self.enforce_scheduled_permissions_inner(meta.permissions, &meta.extra_choices).await.map_err(|e| e.to_string())
    }

    /// Refuses while the task's project is in Restricted Mode, by the trust as it is saved now.
    pub(crate) fn check_dispatch_trust(&self) -> Result<(), String> {
        let (project_root, isolation) = {
            let s = self.state.lock();
            (
                s.task
                    .project_root
                    .as_ref()
                    .map(|p| p.0.clone())
                    .unwrap_or_else(|| self.shared.paths.project_root.clone()),
                s.task.isolation,
            )
        };
        if let Some(check) = self.shared.dispatch_trust.read().clone() {
            check(&project_root, isolation)?;
        }
        Ok(())
    }
}
