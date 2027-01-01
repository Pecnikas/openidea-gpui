//! Opening, loading, forking and configuring threads.

use super::{CodexShim, ResponseError, apply_thread_config, error, from_codex, invalid, str_param, translate};
use crate::native::codex::discover::initialize_params;
use crate::native::codex::translate::{ModelInfo, Settings};
use ide_jsonrpc::codes;
use serde_json::{Value, json};
use std::time::Duration;

impl CodexShim {
    pub(super) async fn initialize(&self) -> Result<Value, ResponseError> {
        let info = self.call("initialize", initialize_params()).await?;
        self.codex().notify("initialized", Value::Null).map_err(from_codex)?;
        self.state.lock().initialized = true;
        // `<client>/<codex version> (<platform>) …`
        let version = info
            .get("userAgent")
            .and_then(Value::as_str)
            .and_then(|ua| ua.split_whitespace().next())
            .and_then(|first| first.split_once('/'))
            .map(|(_, v)| v.to_owned());
        Ok(json!({
            "protocolVersion": 1,
            "agentCapabilities": {
                "loadSession": true,
                "promptCapabilities": { "image": true, "audio": false, "embeddedContext": true },
                "mcpCapabilities": { "http": true, "sse": false, "stdio": true },
                "sessionCapabilities": { "fork": {}, "close": {}, "additionalDirectories": {} },
                "_meta": { "openidea": { "rollback": true, "steer": true, "backgroundTasks": true } },
            },
            "agentInfo": { "name": "codex", "title": "Codex", "version": version },
            "authMethods": [],
        }))
    }

    pub(super) async fn publish_skills(&self, session: &str) {
        let _listing = self.skills.lock().await;
        let cwd = self.state.lock().threads.get(session).and_then(|t| t.cwd.clone());
        let Some(cwd) = cwd else { return };
        let result =
            tokio::time::timeout(Duration::from_secs(5), self.call("skills/list", json!({ "cwds": [cwd] }))).await;
        if let Ok(Ok(result)) = result
            && let Some(update) = translate::skill_commands(&result)
            && self.state.lock().threads.contains_key(session)
        {
            self.emit(session, update);
        }
    }

    /// Hands the session's staged skills to the app-server: the farm's `codex` tree joins
    /// its discovery roots. Best-effort: a CLI version without `skills/extraRoots/set`
    /// (the method arrived later than some pinned installs) runs without the farm, as
    /// before.
    async fn apply_skill_roots(&self, session: &str, params: &Value) {
        let roots = params
            .pointer("/_meta/openidea/skills/codexExtraRoots")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default();
        if roots.is_empty() {
            return;
        }
        let set = tokio::time::timeout(
            Duration::from_secs(5),
            self.call("skills/extraRoots/set", json!({ "extraRoots": roots })),
        )
        .await;
        match set {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => tracing::info!("codex session {session}: could not set the extra skill roots: {}", e.message),
            Err(e) => tracing::info!("codex session {session}: could not set the extra skill roots: {e}"),
        }
    }

    /// Registers a thread codex opened for a session of its own; returns its `configOptions`.
    fn open_thread(&self, result: &Value, models: &[ModelInfo], settings: Option<Settings>) -> (String, Value) {
        let thread = result.get("thread").unwrap_or(&Value::Null);
        let id = thread.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let settings = settings.unwrap_or_else(|| Settings::of(result, models));
        let options = translate::config_options(models, &settings);
        let cwd = result.get("cwd").or(thread.get("cwd")).and_then(Value::as_str).map(str::to_owned);
        let mut state = self.state.lock();
        let t = state.threads.entry(id.clone()).or_default();
        t.parent = None;
        t.settings = Some(settings);
        t.cwd = cwd;
        t.named = thread.get("name").and_then(Value::as_str).is_some_and(|n| !n.trim().is_empty());
        (id, options)
    }

    pub(super) async fn new_session(&self, params: &Value) -> Result<Value, ResponseError> {
        let models = self.models().await?;
        self.prepare_project_trust(params).await;
        let mut request = json!({ "cwd": params.get("cwd") });
        apply_thread_config(params, &mut request);
        // Not written to `~/.codex/sessions`, so it isn't listed among the past threads.
        if params.pointer("/_meta/openidea/ephemeral").and_then(Value::as_bool) == Some(true) {
            request["ephemeral"] = json!(true);
        }
        let result = self.call("thread/start", request).await?;
        let mut settings = Settings::of(&result, &models);
        settings.fast_override = params.pointer("/_meta/openidea/codexFast").and_then(Value::as_bool);
        let (id, options) = self.open_thread(&result, &models, Some(settings));
        if id.is_empty() {
            return Err(error(codes::INTERNAL_ERROR, "codex started no thread"));
        }
        self.apply_skill_roots(&id, params).await;
        self.publish_skills(&id).await;
        Ok(json!({ "sessionId": id, "configOptions": options }))
    }

    /// Resumes the thread and replays its history before answering.
    pub(super) async fn load_session(&self, params: &Value) -> Result<Value, ResponseError> {
        let id = str_param(params, "sessionId")?;
        let models = self.models().await?;
        self.prepare_project_trust(params).await;
        let mut request = json!({ "threadId": id, "cwd": params.get("cwd") });
        apply_thread_config(params, &mut request);
        let result = self.call("thread/resume", request).await?;
        let mut settings = Settings::of(&result, &models);
        settings.fast_override = params.pointer("/_meta/openidea/codexFast").and_then(Value::as_bool);
        let (_, options) = self.open_thread(&result, &models, Some(settings));
        let cwd = self.state.lock().threads.get(id).and_then(|t| t.cwd.clone());
        let thread = result.get("thread").unwrap_or(&Value::Null);
        for update in translate::history(thread, cwd.as_deref()) {
            self.emit(id, update);
        }
        self.apply_skill_roots(id, params).await;
        self.publish_skills(id).await;
        Ok(json!({ "configOptions": options }))
    }

    pub(super) async fn fork_session(&self, params: &Value) -> Result<Value, ResponseError> {
        let source = str_param(params, "sessionId")?;
        let models = self.models().await?;
        self.prepare_project_trust(params).await;
        let settings = self.state.lock().threads.get(source).and_then(|t| t.settings.clone());
        let mut request = json!({ "threadId": source, "cwd": params.get("cwd") });
        apply_thread_config(params, &mut request);
        if let Some(s) = &settings {
            request["model"] = json!(s.model_slug(&models));
            request["approvalPolicy"] = json!(s.mode.approval_policy());
            request["sandbox"] = json!(s.mode.sandbox_mode());
            if let Some(reviewer) = s.approvals_reviewer() {
                request["approvalsReviewer"] = json!(reviewer);
            }
        }
        let result = self.call("thread/fork", request).await?;
        let (id, options) = self.open_thread(&result, &models, settings);
        // Cut by what the fork holds: a turn the source runs now may or may not be in it.
        let wanted = params.pointer("/_meta/openidea/forkTurns").and_then(Value::as_u64);
        let held = result.pointer("/thread/turns").and_then(Value::as_array).map(|t| t.len() as u64);
        let mut kept = None;
        if let (Some(turns), Some(held)) = (wanted, held)
            && turns <= held
        {
            let dropped = held - turns;
            if dropped > 0 {
                self.rollback(&json!({ "sessionId": id, "turns": dropped })).await?;
            }
            kept = Some(turns);
        }
        self.apply_skill_roots(&id, params).await;
        self.publish_skills(&id).await;
        let mut reply = json!({ "sessionId": id, "configOptions": options });
        if let Some(turns) = kept {
            reply["_meta"] = json!({ "openidea": { "forkTurns": turns } });
        }
        Ok(reply)
    }

    pub(super) async fn set_config(&self, params: &Value) -> Result<Value, ResponseError> {
        let session = str_param(params, "sessionId")?;
        let option = str_param(params, "configId")?;
        let value = str_param(params, "value")?;
        let models = self.models().await?;
        let mut state = self.state.lock();
        let settings = state
            .threads
            .get_mut(session)
            .and_then(|t| t.settings.as_mut())
            .ok_or_else(|| invalid(format!("no session {session}")))?;
        if option == translate::MODEL
            && crate::task::config::asks_for_unlisted_model(params)
            && !models.iter().any(|m| m.id == value)
        {
            settings.set_unlisted_model(value);
        } else {
            settings.set(&models, option, value).map_err(invalid)?;
        }
        Ok(json!({ "configOptions": translate::config_options(&models, settings) }))
    }

    /// Stops following the session's thread (codex unloads it once nothing follows it).
    pub(super) async fn close(&self, params: &Value) -> Result<Value, ResponseError> {
        let session = str_param(params, "sessionId")?;
        let threads: Vec<String> = {
            let state = self.state.lock();
            state
                .threads
                .iter()
                .filter(|(id, t)| *id == session || t.parent.as_deref() == Some(session))
                .map(|(id, _)| id.clone())
                .collect()
        };
        self.clean_terminals(&threads).await;
        let known = self.state.lock().threads.remove(session).is_some();
        if known && let Err(e) = self.call("thread/unsubscribe", json!({ "threadId": session })).await {
            tracing::debug!("codex: unsubscribing from {session}: {}", e.message);
        }
        Ok(json!({}))
    }
}
