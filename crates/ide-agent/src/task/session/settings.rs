//! The session's settings: what the agent reports and what the user chose.

use crate::manager::config::model_of;
use crate::manager::fork::set_openidea_meta;
use crate::model::{AgentConfigChoice, AgentConfigOption, AgentStatus};
use crate::providers::provider;
use crate::task::state::{DiscoveringModel, PendingModel, TaskState};
use crate::task::update::sync_usage_context_size;
use crate::task::{Task, config};
use ide_core::{IdeError, IdeResult};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl Task {
    pub(crate) async fn switch_discovered_model(
        self: &Arc<Self>,
        target: AgentConfigOption,
        value: String,
    ) -> IdeResult<()> {
        let provider = self.state.lock().task.provider.clone();
        let candidate =
            self.shared.paths.catalogs.selectable_model(&self.shared, &provider, &value).ok_or_else(|| {
                IdeError::invalid(format!("{} has no value {value} in the current model catalog", target.name))
            })?;
        let unlisted = self.shared.paths.catalogs.is_unlisted(&self.shared, &provider, &value);
        let no_process = self.live.lock().is_none();
        let selection = {
            let mut s = self.state.lock();
            if s.task.status == AgentStatus::Archived {
                return Err(IdeError::invalid("the task is archived"));
            }
            s.model_choice += 1;
            // Nothing to switch or resume yet, as after a failed start: the next message starts on it.
            if unlisted && !s.busy && s.session_id.is_none() && no_process {
                s.pending_model = None;
                s.discovering_model = None;
                s.task.config.retain(|o| !config::is_per_model_option(o));
                if !s.task.config.iter().any(|o| o.id == target.id) {
                    s.task.config.push(target.clone());
                }
                let model = s.task.config.iter_mut().find(|o| o.id == target.id).expect("model option");
                if !model.values.iter().any(|v| v.value == value) {
                    model.values.push(candidate);
                }
                model.current = Some(value.clone());
                s.task.model = Some(value.clone());
                s.wanted.retain(|c| c.id != target.id);
                s.wanted.push(AgentConfigChoice { id: target.id, value });
                drop(s);
                self.persist();
                self.emit_task();
                return Ok(());
            }
            s.discovering_model = Some(s.model_choice);
            DiscoveringModel { state: &self.state, generation: s.model_choice }
        };
        let model_choice = selection.generation;
        // A prompt starting during the switch must not grab the peer we're about to recycle.
        let connecting = self.connecting.lock().await;
        let previous_model = {
            let s = self.state.lock();
            if s.model_choice != model_choice {
                return Ok(());
            }
            if s.task.status == AgentStatus::Archived {
                return Err(IdeError::invalid("the task is archived"));
            }
            s.task.model.clone()
        };
        let live = self.live.lock().clone();
        let result = if let Some(live) = live.as_ref().filter(|l| !l.peer.is_closed()) {
            let (method, mut params) = config::set_request(&target, &value);
            params["sessionId"] = json!(live.session);
            if unlisted {
                set_openidea_meta(&mut params, "unlistedModel", json!(true));
            }
            match live.peer.request::<_, Value>(method, params, None).await {
                Ok(reply) if config::accepts_model(&reply, &target.id, &value) => Ok(Some(reply)),
                Ok(_) => Err(format!("The agent did not switch to model {value}.")),
                Err(e) => Err(self.describe(e)),
            }
        } else {
            Ok(None)
        };

        let refused = match result {
            Ok(Some(reply)) => {
                let (config, model, model_changed) = {
                    let mut s = self.state.lock();
                    if s.model_choice != model_choice {
                        return Ok(());
                    }
                    if s.task.status == AgentStatus::Archived {
                        return Err(IdeError::invalid("the task is archived"));
                    }
                    if let Some(options) = reply.get("configOptions") {
                        self.merge_session_config(&mut s, options, live.as_ref().map(|live| live.driver));
                    } else if s.task.model.as_deref() != Some(value.as_str()) {
                        s.task.config.retain(|o| !config::is_per_model_option(o));
                    }
                    let model =
                        if let Some(i) = s.task.config.iter().position(|o| o.category.as_deref() == Some("model")) {
                            &mut s.task.config[i]
                        } else {
                            s.task.config.push(target.clone());
                            s.task.config.last_mut().expect("just pushed")
                        };
                    if !model.values.iter().any(|v| v.value == value) {
                        model.values.push(candidate);
                    }
                    model.current = Some(value.clone());
                    let model_changed = previous_model.as_deref() != Some(value.as_str());
                    s.task.model = Some(value.clone());
                    sync_usage_context_size(&mut s.task);
                    if model_changed {
                        s.bump_context_usage_epoch();
                    }
                    s.pending_model = None;
                    s.wanted.retain(|c| c.id != target.id);
                    s.wanted.push(AgentConfigChoice { id: target.id, value });
                    let model = s.task.model.clone().filter(|_| s.task.config.iter().any(config::is_per_model_option));
                    (s.task.config.clone(), model, model_changed)
                };
                self.shared.remember(&provider, Some(&config), None, model.as_deref());
                self.persist();
                self.emit_task();
                if model_changed {
                    let epoch = self.shared.shutdown_epoch();
                    self.refresh_context_usage(epoch);
                }
                return Ok(());
            }
            refused => refused,
        };
        {
            let s = self.state.lock();
            if s.model_choice != model_choice {
                return Ok(());
            }
            // Reopening the session helps when its list is older than the catalog. The agent
            // never listed this model, so its answer stands.
            if unlisted && let Err(error) = refused {
                return Err(IdeError::unavailable(error));
            }
            if s.session_id.is_none()
                || live.as_ref().is_some_and(|l| !l.resumable)
                || self.start_fresh.load(Ordering::Acquire)
            {
                return Err(IdeError::unavailable(
                    refused.err().unwrap_or_else(|| "The agent does not support resuming this session.".into()),
                ));
            }
            if s.busy || !s.background_tasks.is_empty() || !self.permissions.lock().is_empty() {
                return Err(IdeError::invalid("wait until the agent is done"));
            }
        }
        // Catalog discovery never owns the chat session. Let a newer model choice supersede it.
        drop(connecting);
        let options = self.shared.paths.catalogs.load_levels(&self.shared, &provider, &value).await;
        let _connecting = self.connecting.lock().await;
        {
            let mut s = self.state.lock();
            if s.model_choice != model_choice {
                return Ok(());
            }
            if s.task.status == AgentStatus::Archived {
                return Err(IdeError::invalid("the task is archived"));
            }
            if s.busy || !s.background_tasks.is_empty() || !self.permissions.lock().is_empty() {
                return Err(IdeError::invalid("wait until the agent is done"));
            }
            let options = options.map_err(IdeError::unavailable)?;
            let choices = s
                .pending_model
                .take()
                .filter(|pending| pending.model.value == value)
                .map(|pending| pending.choices)
                .unwrap_or_default();
            let retained_service_tier = self
                .shared
                .spec(&provider)
                .filter(|spec| spec.driver == provider::Driver::Codex)
                .and_then(|_| s.wanted.iter().find(|c| c.id == "service_tier").cloned());
            s.pending_model = Some(PendingModel {
                retained_service_tier,
                model: AgentConfigChoice { id: target.id, value },
                candidate: Some(candidate),
                options,
                choices,
            });
        }
        self.recycle_resumable_session();
        self.persist();
        self.emit_task();
        Ok(())
    }

    /// Sends the user's choices that the session offers only now: an option advertised
    /// after the session started, or a value that appears once a model that has it runs.
    pub(in crate::task) fn apply_late_choices(self: &Arc<Self>) {
        let Some(live) = self.live.lock().clone().filter(|l| !l.peer.is_closed()) else { return };
        let due: Vec<(AgentConfigOption, String)> = {
            let s = self.state.lock();
            let mut sent = self.config_sent.lock();
            s.wanted
                .iter()
                .filter_map(|c| {
                    let o = s.task.config.iter().find(|o| o.id == c.id && !config::is_client_approval(&o.id))?;
                    let due = o.current.as_deref() != Some(c.value.as_str())
                        && o.values.iter().any(|v| v.value == c.value)
                        && sent.insert((c.id.clone(), c.value.clone()));
                    due.then(|| (o.clone(), c.value.clone()))
                })
                .collect()
        };
        if due.is_empty() {
            self.approve_pending();
            return;
        }
        let task = self.clone();
        let epoch = self.shared.shutdown_epoch();
        self.shared.runtime.spawn(async move {
            let mut context_changed = false;
            for (option, value) in due {
                if task.shared.shut_down_since(epoch) {
                    return;
                }
                let (method, mut params) = config::set_request(&option, &value);
                params["sessionId"] = json!(live.session);
                match live.peer.request::<_, Value>(method, params, None).await {
                    Ok(reply) => {
                        let mut s = task.state.lock();
                        if task.shared.shut_down_since(epoch) {
                            return;
                        }
                        if let Some(fresh) = reply.get("configOptions") {
                            task.merge_session_config(&mut s, fresh, Some(live.driver));
                        } else if option.category.as_deref() == Some("model") {
                            s.task.config.retain(|o| !config::is_per_model_option(o));
                        }
                        if let Some(o) = s.task.config.iter_mut().find(|o| o.id == option.id) {
                            o.current = Some(value);
                        }
                        s.task.model = model_of(&s.task.config).or(s.task.model.take());
                        sync_usage_context_size(&mut s.task);
                        if option.category.as_deref() == Some("model") || config::is_context_option(&option.id) {
                            s.bump_context_usage_epoch();
                            context_changed = true;
                        }
                        // As in `set_config`: a copy without per-model options can't vouch for them.
                        let model = s.task.model.clone().filter(|_| {
                            reply.get("configOptions").is_some()
                                || (option.category.as_deref() != Some("model")
                                    && s.task.config.iter().any(config::is_per_model_option))
                        });
                        let (provider, options) = (s.task.provider.clone(), s.task.config.clone());
                        drop(s);
                        task.shared.remember(&provider, Some(&options), None, model.as_deref());
                    }
                    Err(e) if task.shared.shut_down_since(epoch) => {
                        let _ = e;
                        return;
                    }
                    Err(e) => tracing::warn!("agent task {}: setting {} to {value} failed: {e}", task.id, option.id),
                }
            }
            if task.shared.shut_down_since(epoch) {
                return;
            }
            task.approve_pending();
            task.persist_soon_for_epoch(epoch);
            task.emit_task();
            if context_changed {
                task.refresh_context_usage(epoch);
            }
        });
    }

    pub(in crate::task) fn is_foreign_session(&self, session: &str) -> bool {
        if let Some(loading) = self.loading_session.lock().as_deref() {
            return session != loading;
        }
        // Before new/fork replies, neither a saved id nor a disconnected peer identifies the parent.
        self.live.lock().as_ref().is_some_and(|live| !live.peer.is_closed() && live.session != session)
    }

    pub(crate) fn merge_session_config(
        &self,
        state: &mut TaskState,
        options: &Value,
        driver: Option<provider::Driver>,
    ) {
        if let Some(mut spec) = self.shared.spec(&state.task.provider) {
            if let Some(driver) = driver {
                spec.driver = driver;
            }
            let interactive = state.active_scheduled_turn.is_none() && state.task.automation.is_none();
            let wanted = if interactive { state.wanted.as_slice() } else { &[] };
            config::merge_session_update(&spec, &mut state.task.config, options, wanted);
        } else {
            config::merge_update(&mut state.task.config, options);
        }
    }
}
