//! Opening, loading, forking and configuring sessions.

use super::{
    CopilotShim, ResponseError, SessionEntry, apply_memory, apply_skills, error, fetch_user_defaults, handshake,
    invalid, models, str_param, translate,
};
use crate::native::copilot::models::{ALLOW_ALL, CONTEXT_TIER, EFFORT, MODE, MODEL, Mode, ModelEntry, Settings};
use crate::native::copilot::title::workspace_already_named;
use ide_jsonrpc::codes;
use serde_json::{Value, json};
use std::sync::Arc;

impl CopilotShim {
    pub(super) async fn handle(self: &Arc<Self>, method: &str, params: Value) -> Result<Value, ResponseError> {
        match method {
            "initialize" => self.initialize().await,
            "session/new" => self.new_session(&params).await,
            "session/load" => self.load_session(&params).await,
            "session/fork" => self.fork_session(&params).await,
            "session/set_config_option" => self.set_config(&params).await,
            "session/prompt" => self.prompt(&params, false).await,
            "_openidea/steer" => self.prompt(&params, true).await,
            "_openidea/context_usage" => self.context_usage(&params).await,
            "_openidea/stop_task" => self.stop_task(&params).await,
            "session/close" => self.close_session(&params).await,
            _ => Err(error(codes::METHOD_NOT_FOUND, format!("unsupported method {method}"))),
        }
    }

    async fn initialize(&self) -> Result<Value, ResponseError> {
        let version = handshake(self.copilot()).await?;
        Ok(json!({
            "protocolVersion": 1,
            "agentCapabilities": {
                "loadSession": true,
                "promptCapabilities": { "image": true, "audio": false, "embeddedContext": true },
                "mcpCapabilities": { "http": true, "sse": true, "stdio": true },
                "sessionCapabilities": { "fork": {}, "close": {}, "list": {} },
                "_meta": { "openidea": { "steer": true, "backgroundTasks": true, "contextUsage": true, "documents": true } },
            },
            "agentInfo": {
                "name": "copilot",
                "title": "GitHub Copilot",
                "version": version,
            },
            "authMethods": [{
                "id": "copilot-login",
                "name": "Log in with Copilot CLI",
                "description": "Run `copilot login` in the terminal",
                "type": "terminal",
                "args": ["login"],
            }],
        }))
    }

    async fn new_session(self: &Arc<Self>, params: &Value) -> Result<Value, ResponseError> {
        let cwd = str_param(params, "cwd")?;
        let catalog = self.models().await?;
        let defaults = fetch_user_defaults(self.copilot(), &self.args).await;
        let mut settings = Settings::new(&catalog, &defaults);

        let mut req = json!({
            "workingDirectory": cwd,
            "trustWorkingDirectory": "session",
            "clientName": "openidea",
            "streaming": true,
            "includeSubAgentStreamingEvents": true,
            "requestPermission": true,
            "requestUserInput": true,
            "requestExitPlanMode": true,
            "envValueMode": "direct",
        });
        if !settings.model.is_empty() {
            req["model"] = json!(settings.model);
        }
        if let Some(effort) = &settings.effort {
            req["reasoningEffort"] = json!(effort);
        }
        if let Some(tier) = &settings.context_tier {
            req["contextTier"] = json!(tier);
        }
        if let Some(mcp) = translate::wire_mcp_servers(params.get("mcpServers")) {
            req["mcpServers"] = mcp;
        }
        if let Some(disabled) = translate::wire_disabled_mcp_servers(params) {
            req["disabledMcpServers"] = disabled;
        }
        apply_skills(params, &mut req);
        apply_memory(params, &mut req);

        let created = self.call("session.create", req).await?;
        let session_id = created
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| error(codes::INTERNAL_ERROR, "Copilot returned no sessionId"))?
            .to_owned();
        if settings.mode != Mode::Agent
            && let Err(refused) = self.set_mode(&session_id, settings.mode).await
        {
            // The window shows the mode that Copilot is in, without what the refused one brought along.
            let mode = settings.mode.name();
            settings.mode = Mode::Agent;
            settings.allow_all = defaults.allow_all.unwrap_or(false);
            let text = format!("Copilot did not start in {mode} mode, it works as an agent: {}", refused.message);
            let _ = self.to_client().notify(crate::acp::openidea::WARNING_NOTIFICATION, json!({ "message": text }));
        }
        if settings.allow_all {
            self.approve_all(&session_id).await;
        }

        let ephemeral = params.pointer("/_meta/openidea/ephemeral").and_then(Value::as_bool).unwrap_or(false);
        let options = models::config_options(&catalog, &settings);
        self.state.lock().sessions.insert(session_id.clone(), SessionEntry::new(settings, ephemeral, false, false));
        self.publish_commands(&session_id, cwd);
        Ok(json!({
            "sessionId": session_id,
            "configOptions": options,
        }))
    }

    async fn set_mode(&self, session_id: &str, mode: Mode) -> Result<(), ResponseError> {
        self.call("session.mode.set", json!({ "sessionId": session_id, "mode": mode.wire() })).await.map(drop)
    }

    /// Whether Copilot runs commands without asking.
    async fn set_approve_all(&self, session_id: &str, enabled: bool) -> Result<(), ResponseError> {
        let params = json!({ "sessionId": session_id, "enabled": enabled });
        self.call("session.permissions.setApproveAll", params).await.map(drop)
    }

    /// Without it Copilot asks, and the questions are answered here (`events.rs`).
    async fn approve_all(&self, session_id: &str) {
        if let Err(refused) = self.set_approve_all(session_id, true).await {
            tracing::warn!("copilot session {session_id} does not approve by itself: {}", refused.message);
        }
    }

    async fn fork_session(self: &Arc<Self>, params: &Value) -> Result<Value, ResponseError> {
        let source = str_param(params, "sessionId")?;
        let forked = self.call("sessions.fork", json!({ "sessionId": source })).await?;
        let target = forked
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| error(codes::INTERNAL_ERROR, "Copilot fork returned no sessionId"))?
            .to_owned();
        self.resume_session(params, &target).await
    }

    pub(super) async fn resume_session(
        self: &Arc<Self>,
        params: &Value,
        session_id: &str,
    ) -> Result<Value, ResponseError> {
        let cwd = str_param(params, "cwd")?;
        let (catalog, mut needs_refresh) = self.models_for_resume().await?;
        // Local stdio read of `~/.copilot/config.json` (no network call); falls back to CLI flags/defaults.
        let defaults = fetch_user_defaults(self.copilot(), &self.args).await;
        let mut settings = Settings::new(&catalog, &defaults);

        let mut req = json!({
            "sessionId": session_id,
            "workingDirectory": cwd,
            "clientName": "openidea",
            "streaming": true,
            "includeSubAgentStreamingEvents": true,
            "requestPermission": true,
            "requestUserInput": true,
            "requestExitPlanMode": true,
            "envValueMode": "direct",
        });
        if let Some(mcp) = translate::wire_mcp_servers(params.get("mcpServers")) {
            req["mcpServers"] = mcp;
        }
        if let Some(disabled) = translate::wire_disabled_mcp_servers(params) {
            req["disabledMcpServers"] = disabled;
        }
        apply_skills(params, &mut req);
        apply_memory(params, &mut req);

        let resumed = self.call("session.resume", req).await?;
        let actual_id = resumed.get("sessionId").and_then(Value::as_str).unwrap_or(session_id).to_owned();
        if let Ok(current) = self.call("session.model.getCurrent", json!({ "sessionId": actual_id })).await {
            let model_id = current.get("modelId").or_else(|| current.get("model")).and_then(Value::as_str);
            let effort = current.get("reasoningEffort").and_then(Value::as_str);
            let tier = current.get("contextTier").and_then(Value::as_str);
            if settings.adopt_resumed(&catalog, model_id, effort, tier) {
                needs_refresh = true;
            }
        }
        let already_named = workspace_already_named(&resumed).await;
        let options = models::config_options(&catalog, &settings);
        self.state.lock().sessions.insert(
            actual_id.clone(),
            SessionEntry::new(settings, false, already_named.unwrap_or(false), already_named.is_some()),
        );
        self.publish_commands(&actual_id, cwd);
        self.sync_usage_metrics(&actual_id);
        if needs_refresh {
            self.refresh_catalog_in_background(&actual_id);
        }
        Ok(json!({
            "sessionId": actual_id,
            "configOptions": options,
        }))
    }

    pub(super) async fn replay_history(&self, session_id: &str) {
        let history = match self.call("session.getMessages", json!({ "sessionId": session_id })).await {
            Ok(history) => history,
            Err(error) => {
                tracing::warn!("copilot session {session_id}: could not load history: {}", error.message);
                return;
            }
        };
        let events = history.get("events").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let updates = {
            let mut state = self.state.lock();
            let Some(entry) = state.sessions.get_mut(session_id) else { return };
            for event in events {
                if event.get("type").and_then(Value::as_str) == Some("user.message")
                    && event.get("agentId").and_then(Value::as_str).is_none_or(str::is_empty)
                    && let Some(text) = event.pointer("/data/content").and_then(Value::as_str).map(str::trim)
                    && !text.is_empty()
                {
                    entry.first_sent_prompt.get_or_insert_with(|| text.to_owned());
                    entry.title_prompt.get_or_insert_with(|| text.to_owned());
                    if !entry.workspace_named_known {
                        entry.named = true;
                    }
                    break;
                }
            }
            events
                .iter()
                .flat_map(|event| entry.translator.translate_history(session_id, event, None).updates)
                .collect::<Vec<_>>()
        };
        for (target_session, update) in updates {
            self.send_update(&target_session, update);
        }
    }

    fn sync_usage_metrics(self: &Arc<Self>, session_id: &str) {
        let shim = self.clone();
        let sid = session_id.to_owned();
        self.runtime.spawn(async move {
            let Ok(metrics) = shim.call("session.usage.getMetrics", json!({ "sessionId": sid })).await else {
                return;
            };
            let Some(nano_aiu) = metrics.get("totalNanoAiu").and_then(Value::as_f64) else {
                return;
            };
            let catalog = shim.cached_catalog();
            let update = {
                let mut st = shim.state.lock();
                st.sessions.get_mut(&sid).and_then(|entry| {
                    entry.translator.set_total_nano_aiu(nano_aiu);
                    let used = entry.translator.last_used_tokens?;
                    let size = entry
                        .translator
                        .last_usage_snapshot
                        .as_ref()
                        .map(|s| s.token_limit)
                        .filter(|&s| s > 0)
                        .or_else(|| {
                            catalog.as_deref().and_then(|m| entry.settings.active_context_tokens(m)).filter(|&s| s > 0)
                        })?;
                    Some(entry.translator.usage_update(used, size))
                })
            };
            if let Some(update) = update {
                shim.send_update(&sid, update);
            }
        });
    }

    fn publish_commands(self: &Arc<Self>, session_id: &str, cwd: &str) {
        let shim = self.clone();
        let sid = session_id.to_owned();
        let cwd = cwd.to_owned();
        self.runtime.spawn(async move {
            let cmds: Option<Value> = shim.copilot().request("commands.list", json!({}), None).await.ok();
            let skills: Option<Value> =
                shim.copilot().request("skills.discover", json!({ "projectPaths": [cwd] }), None).await.ok();
            let list = translate::available_commands(cmds.as_ref(), skills.as_ref());
            if !list.is_empty() {
                shim.send_update(
                    &sid,
                    json!({ "sessionUpdate": "available_commands_update", "availableCommands": list }),
                );
            }
        });
    }

    async fn set_config(&self, params: &Value) -> Result<Value, ResponseError> {
        let session_id = str_param(params, "sessionId")?;
        let option = params
            .get("configId")
            .or_else(|| params.get("id"))
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("missing configId"))?;
        let value = str_param(params, "value")?;
        let _cfg = self.config_mu.lock().await;
        let mut catalog = self.models().await?;

        let attempt = |cat: &[ModelEntry]| {
            let st = self.state.lock();
            let entry = st.sessions.get(session_id).ok_or_else(|| invalid(format!("unknown session {session_id}")))?;
            let mut next = entry.settings.clone();
            next.set(cat, option, value).map_err(invalid)?;
            Ok::<_, ResponseError>((next, entry.translator.last_used_tokens))
        };
        let (next_settings, last_used) = match attempt(&catalog) {
            Ok(v) => v,
            Err(err) => {
                // Background refresh may have installed a fresh catalog right before `attempt`.
                if let Some(latest) = self.cached_catalog()
                    && !Arc::ptr_eq(&latest, &catalog)
                {
                    catalog = latest;
                    attempt(&catalog)?
                } else if self.catalog_is_stale() {
                    if let Ok(fresh) = self.refresh_catalog().await {
                        catalog = fresh;
                        attempt(&catalog)?
                    } else {
                        return Err(err);
                    }
                } else {
                    return Err(err);
                }
            }
        };

        match option {
            MODEL | EFFORT | CONTEXT_TIER => {
                let mut switch = json!({
                    "sessionId": session_id,
                    "modelId": next_settings.model,
                });
                if let Some(effort) = &next_settings.effort {
                    switch["reasoningEffort"] = json!(effort);
                }
                if let Some(tier) = &next_settings.context_tier {
                    switch["contextTier"] = json!(tier);
                }
                self.call("session.model.switchTo", switch).await?;
            }
            MODE => {
                self.set_mode(session_id, next_settings.mode).await?;
                if next_settings.mode == Mode::Autopilot {
                    self.approve_all(session_id).await;
                }
            }
            ALLOW_ALL if next_settings.allow_all => self.approve_all(session_id).await,
            ALLOW_ALL => self.set_approve_all(session_id, false).await?,
            _ => {}
        }

        let latest = self.cached_catalog().unwrap_or(catalog);
        let new_limit = next_settings.active_context_tokens(&latest);
        let options = models::config_options(&latest, &next_settings);
        let usage_update = {
            let mut st = self.state.lock();
            if let Some(entry) = st.sessions.get_mut(session_id) {
                entry.settings = next_settings;
                entry.config_seq = entry.config_seq.saturating_add(1);
                if matches!(option, MODEL | CONTEXT_TIER)
                    && let (Some(used), Some(size)) = (last_used, new_limit.filter(|&s| s > 0))
                {
                    Some(entry.translator.usage_update(used, size))
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(update) = usage_update {
            self.send_update(session_id, update);
        }
        Ok(json!({ "configOptions": options }))
    }

    async fn context_usage(&self, params: &Value) -> Result<Value, ResponseError> {
        let session_id = str_param(params, "sessionId")?;
        let catalog = self.models().await.ok();
        let (model_id, fallback_limit, snapshot) = {
            let st = self.state.lock();
            let entry = st.sessions.get(session_id).ok_or_else(|| invalid(format!("unknown session {session_id}")))?;
            let limit = catalog.as_deref().and_then(|models| entry.settings.active_context_tokens(models));
            (entry.settings.model.clone(), limit, entry.translator.last_usage_snapshot.clone())
        };

        let (attr_res, metrics_res) = tokio::join!(
            self.call("session.metadata.getContextAttribution", json!({ "sessionId": session_id })),
            self.call("session.usage.getMetrics", json!({ "sessionId": session_id })),
        );

        if let Ok(metrics) = metrics_res
            && let Some(nano_aiu) = metrics.get("totalNanoAiu").and_then(Value::as_f64)
            && let Some(entry) = self.state.lock().sessions.get_mut(session_id)
        {
            entry.translator.set_total_nano_aiu(nano_aiu);
        }

        let mut usage =
            attr_res.ok().and_then(|v| translate::context_usage_from_attribution(&v, &model_id, fallback_limit));

        if usage.is_none()
            && !model_id.is_empty()
            && let Ok(info) = self
                .call("session.metadata.contextInfo", json!({ "sessionId": session_id, "modelName": model_id }))
                .await
        {
            usage = translate::context_usage_from_context_info(&info, &model_id, fallback_limit);
        }

        let usage = usage
            .or_else(|| snapshot.as_ref().map(|snap| translate::context_usage_from_snapshot(snap, &model_id)))
            .ok_or_else(|| error(codes::INTERNAL_ERROR, "Context details are not available yet"))?;

        let meter_update = {
            let mut st = self.state.lock();
            st.sessions.get_mut(session_id).map(|entry| {
                entry.translator.last_used_tokens = Some(usage.total_tokens);
                entry.translator.usage_update(usage.total_tokens, usage.max_tokens)
            })
        };
        if let Some(update) = meter_update {
            self.send_update(session_id, update);
        }

        serde_json::to_value(usage).map_err(|e| error(codes::INTERNAL_ERROR, e.to_string()))
    }

    async fn close_session(&self, params: &Value) -> Result<Value, ResponseError> {
        let session_id = str_param(params, "sessionId")?;
        self.finish_turn_files(session_id);
        self.state.lock().sessions.remove(session_id);
        let _ = self.call("session.detach", json!({ "sessionId": session_id })).await;
        Ok(json!({}))
    }
}
