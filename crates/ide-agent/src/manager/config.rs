//! Changing the settings of a task.

use super::AgentManager;
use crate::model::{AgentConfigChoice, AgentConfigOption, AgentStatus};
use crate::task::update::sync_usage_context_size;
use crate::task::{Task, config};
use ide_core::{IdeError, IdeResult};
use serde_json::{Value, json};

impl AgentManager {
    /// Changes a session setting (model, mode…): right away when the agent runs, else when it next starts.
    pub async fn set_config(&self, id: &str, option: &str, value: String) -> IdeResult<()> {
        let task = self.task(id)?;
        let provider = task.state.lock().task.provider.clone();
        let discovered = self
            .shared
            .paths
            .catalogs
            .cached(&self.shared, &provider)
            .config
            .iter()
            .find(|o| o.id == option && o.category.as_deref() == Some("model"))
            .cloned();
        let (target, change) = {
            let mut s = task.state.lock();
            let busy = s.busy;
            let archived = s.task.status == AgentStatus::Archived;
            if let Some(pending) = &mut s.pending_model
                && let Some(target) = pending.options.iter().find(|o| o.id == option)
            {
                if archived || busy {
                    return Err(IdeError::invalid("The pending model settings cannot be changed now"));
                }
                if !target.values.iter().any(|v| v.value == value) {
                    return Err(IdeError::invalid(format!("{} has no value {value}", target.name)));
                }
                pending.choices.retain(|c| c.id != option);
                pending.choices.push(AgentConfigChoice { id: option.to_owned(), value });
                drop(s);
                task.persist();
                task.emit_task();
                return Ok(());
            }
            let session_target = s.task.config.iter().find(|o| o.id == option).cloned();
            let recovered_model = session_target.is_none();
            let target = match session_target {
                Some(target) => target,
                None if discovered.is_some() => discovered.unwrap(),
                None if option == "model" && task.shared.accepts_any_model(&provider) => config::unreported_model(),
                None => return Err(IdeError::not_found("no such setting")),
            };
            if s.pending_model.is_some() && config::is_per_model_option(&target) {
                return Err(IdeError::invalid("This setting is not available on the selected model"));
            }
            if recovered_model {
                (target, None)
            } else if !target.values.iter().any(|v| v.value == value) {
                if target.category.as_deref() != Some("model") {
                    return Err(IdeError::invalid(format!("{} has no value {value}", target.name)));
                }
                (target, None)
            } else {
                let switching_model = target.category.as_deref() == Some("model");
                if switching_model {
                    if s.pending_model.is_some() && s.busy {
                        return Err(IdeError::invalid("The pending model settings cannot be changed now"));
                    }
                    s.model_choice += 1;
                    s.pending_model = None;
                    s.discovering_model = None;
                }
                let previous_levels = (switching_model && target.current.as_deref() != Some(value.as_str()))
                    .then(|| s.task.config.extract_if(.., |o| config::is_per_model_option(o)).collect::<Vec<_>>());
                s.wanted.retain(|c| c.id != option);
                s.wanted.push(AgentConfigChoice { id: option.to_owned(), value: value.clone() });
                s.task.config.iter_mut().find(|o| o.id == option).expect("selected setting").current =
                    Some(value.clone());
                s.task.model = model_of(&s.task.config).or(s.task.model.take());
                (target, Some((s.model_choice, previous_levels)))
            }
        };
        let Some((model_choice, previous_levels)) = change else {
            return task.switch_discovered_model(target, value).await;
        };
        let previous = target.current.clone();
        let approvals = config::is_approval_option(&target) || target.id == "collaboration_mode";
        if approvals {
            task.sync_review_mode().await?;
        }
        // Cursor's `session/set_config_option` (Fast, effort) can take seconds. Show the
        // choice first so the switch and slider move immediately.
        task.persist();
        task.emit_task();

        let live = task.live.lock().clone().filter(|l| !l.peer.is_closed());
        // The task's copy holds its model's per-model options unless a model switch the agent
        // never reported dropped them: caching that copy would erase the model's known levels.
        let mut model_options = (target.category.as_deref() != Some("model")
            || previous.as_deref() == Some(value.as_str()))
            && task.state.lock().task.config.iter().any(config::is_per_model_option);
        if live.is_none()
            && target.category.as_deref() == Some("model")
            && (previous.as_deref() != Some(value.as_str()) || !model_options)
        {
            let provider = task.state.lock().task.provider.clone();
            let levels = self.shared.paths.catalogs.load_levels(&self.shared, &provider, &value).await;
            // Another selection may have superseded this discovery while it was waiting.
            if task.state.lock().model_choice != model_choice {
                return Ok(());
            }
            let levels = match levels {
                Ok(levels) => levels,
                Err(error) => {
                    restore_config_choice(&task, &target, &value, previous.as_deref(), model_choice, previous_levels);
                    task.persist();
                    task.emit_task();
                    return Err(IdeError::unavailable(error));
                }
            };
            let mut s = task.state.lock();
            if s.model_choice != model_choice {
                return Ok(());
            }
            s.task.config.retain(|o| !config::is_per_model_option(o));
            s.task.config.extend(levels);
            model_options = true;
        }
        let mut fresh_reported = false;
        if let Some(live) = live.filter(|_| !config::is_client_approval(option)) {
            let (method, mut params) = config::set_request(&target, &value);
            params["sessionId"] = json!(live.session);
            let reply: Value = match live.peer.request(method, params, None).await {
                Ok(reply) => reply,
                Err(e) => {
                    restore_config_choice(&task, &target, &value, previous.as_deref(), model_choice, previous_levels);
                    if approvals {
                        task.sync_review_mode().await?;
                    }
                    task.persist();
                    task.emit_task();
                    return Err(IdeError::internal(task.describe(e)));
                }
            };
            if target.category.as_deref() == Some("model") && task.state.lock().model_choice != model_choice {
                return Ok(());
            }
            if let Some(options) = reply.get("configOptions") {
                task.merge_session_config(&mut task.state.lock(), options, Some(live.driver));
                model_options = true;
                fresh_reported = true;
            } else if target.category.as_deref() == Some("model") {
                // Old model controls were removed above, so these came from an update
                // that preceded the response.
                model_options = task.state.lock().task.config.iter().any(config::is_per_model_option);
            }
        }
        let changes_context = target.category.as_deref() == Some("model") || config::is_context_option(&target.id);
        let mut context_changed = false;
        {
            let mut s = task.state.lock();
            if target.category.as_deref() == Some("model") && s.model_choice != model_choice {
                return Ok(());
            }
            if !model_options && target.category.as_deref() == Some("model") {
                s.task.config.retain(|o| !config::is_per_model_option(o));
            }
            if !fresh_reported && let Some(o) = s.task.config.iter_mut().find(|o| o.id == option) {
                o.current = Some(value.clone());
            }
            s.task.model = model_of(&s.task.config).or(s.task.model.take());
            sync_usage_context_size(&mut s.task);
            if changes_context && previous.as_deref() != Some(value.as_str()) {
                s.bump_context_usage_epoch();
                context_changed = true;
            }
            let provider = s.task.provider.clone();
            let config = s.task.config.clone();
            let model = s.task.model.clone().filter(|_| model_options);
            drop(s);
            task.shared.remember(&provider, Some(&config), None, model.as_deref());
        }
        if approvals || fresh_reported {
            task.sync_review_mode().await?;
        }
        task.approve_pending();
        task.persist();
        task.emit_task();
        if context_changed {
            let epoch = task.shared.shutdown_epoch();
            task.refresh_context_usage(epoch);
        }
        Ok(())
    }
}

fn restore_config_choice(
    task: &Task,
    target: &AgentConfigOption,
    value: &str,
    previous: Option<&str>,
    model_choice: u64,
    previous_levels: Option<Vec<AgentConfigOption>>,
) {
    let option = target.id.as_str();
    let is_model = target.category.as_deref() == Some("model");
    let mut s = task.state.lock();
    if (is_model && s.model_choice != model_choice)
        || !s.task.config.iter().any(|o| o.id == option && o.current.as_deref() == Some(value))
    {
        return;
    }
    s.wanted.retain(|c| c.id != option);
    if let Some(previous) = previous {
        s.wanted.push(AgentConfigChoice { id: option.to_owned(), value: previous.to_owned() });
    }
    if let Some(o) = s.task.config.iter_mut().find(|o| o.id == option) {
        o.current = previous.map(str::to_owned);
    }
    if let Some(levels) = previous_levels {
        s.task.config.retain(|o| !config::is_per_model_option(o));
        s.task.config.extend(levels);
    }
    s.task.model = model_of(&s.task.config).or(s.task.model.take());
}

pub(crate) fn model_of(config: &[AgentConfigOption]) -> Option<String> {
    config.iter().find(|o| o.category.as_deref() == Some("model")).and_then(|o| o.current.clone())
}
