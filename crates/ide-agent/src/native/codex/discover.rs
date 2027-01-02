//! What Codex offers: its models and our commands.

use super::{CodexShim, OPT_OUT, ResponseError, error, from_codex, translate};
use crate::model::session::{AgentCommand, AgentCommandChoice, AgentCommandSource};
use crate::native::codex::commands::BUILTIN_COMMANDS;
use crate::native::codex::translate::{ModelInfo, Settings};
use crate::providers::provider::ProviderSpec;
use ide_jsonrpc::{Framing, Peer, codes};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

/// Slash-command metadata for provider discovery and sessions without an advertised list.
pub(crate) fn builtin_commands() -> Vec<AgentCommand> {
    BUILTIN_COMMANDS
        .iter()
        .map(|command| AgentCommand {
            name: command.name.to_owned(),
            description: command.description.to_owned(),
            hint: command.hint.map(str::to_owned),
            source: AgentCommandSource::Command,
            choices: command
                .choices
                .iter()
                .map(|(name, description)| AgentCommandChoice {
                    name: (*name).to_owned(),
                    description: (*description).to_owned(),
                })
                .collect(),
        })
        .collect()
}

/// A model lookup uses app-server directly: no thread, task, prompt or project MCP.
pub(crate) async fn discover(
    spec: ProviderSpec,
    cwd: std::path::PathBuf,
) -> Result<crate::providers::catalogs::Discovered, String> {
    let service_model = spec.service.as_ref().map(|s| s.model.clone());
    let spec = tokio::task::spawn_blocking({
        let cwd = cwd.clone();
        move || spec.resolve_for_launch(&cwd).prepare_node(&cwd)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.message)?;
    let peer = Peer::spawn_framed(
        &spec.command,
        &spec.args,
        &cwd,
        &spec.env,
        Arc::new(ide_jsonrpc::NoopHandler),
        Box::new(|_| {}),
        Framing::Lines,
    )
    .map_err(|e| e.to_string())?;
    let _stop = crate::providers::catalogs::KillPeer(peer.clone());
    tokio::time::timeout(Duration::from_secs(30), async {
        let _: Value = peer.request("initialize", initialize_params(), None).await.map_err(|e| e.to_string())?;
        peer.notify("initialized", Value::Null).map_err(|e| e.to_string())?;
        let mut models = list_models(&peer).await.map_err(|e| e.message)?;
        models.retain(|model| !model.hidden);
        // What the user configured, as `config/read` reports it, so the options show it
        // instead of catalog defaults. Old app-servers without the method, or a slow one,
        // keep the defaults.
        let configured = tokio::time::timeout(
            Duration::from_secs(3),
            peer.request::<Value, Value>("config/read", json!({ "cwd": &cwd }), None),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|result| result.get("config").cloned())
        .unwrap_or(Value::Null);
        let mut result = translate::config_as_thread_result(&configured);
        if let Some(model) = service_model {
            result["model"] = json!(model);
        }
        let mut settings = Settings::of(&result, &models);
        if settings.model.is_empty()
            && let Some(model) = models.first()
        {
            settings.model = model.id.clone();
            settings.fit_effort(&models);
        }
        let options = translate::config_options(&models, &settings);
        let config = crate::task::config::options_of(&json!({ "configOptions": options }));
        let levels = models
            .iter()
            .map(|model| {
                let mut settings = settings.clone();
                settings.model = model.id.clone();
                settings.fit_effort(&models);
                let options = translate::config_options(&models, &settings);
                let levels = crate::task::config::options_of(&json!({ "configOptions": options }))
                    .into_iter()
                    .filter(|o| matches!(o.category.as_deref(), Some("thought_level" | "model_config")))
                    .collect();
                (model.id.clone(), levels)
            })
            .collect();
        Ok(crate::providers::catalogs::Discovered { config, commands: None, levels })
    })
    .await
    .map_err(|_| "Codex model discovery timed out".to_owned())?
}

pub(super) fn initialize_params() -> Value {
    json!({
        "clientInfo": { "name": "openidea", "title": "OpenIDEA", "version": env!("CARGO_PKG_VERSION") },
        "capabilities": { "experimentalApi": true, "optOutNotificationMethods": OPT_OUT },
    })
}

pub(super) async fn list_models(peer: &Peer) -> Result<Vec<ModelInfo>, ResponseError> {
    let mut all = Vec::new();
    let mut cursor = Value::Null;
    let mut seen = HashSet::new();
    loop {
        let page: Value = peer.request("model/list", json!({ "cursor": cursor }), None).await.map_err(from_codex)?;
        let Some(data) = page.get("data").and_then(Value::as_array) else {
            return Err(error(codes::INTERNAL_ERROR, "Codex returned an invalid model list"));
        };
        let models = translate::models_of(&page);
        if models.len() != data.len() {
            return Err(error(codes::INTERNAL_ERROR, "Codex returned an invalid model list"));
        }
        all.extend(models);
        match page.get("nextCursor") {
            None | Some(Value::Null) => return Ok(all),
            Some(Value::String(next)) if next.is_empty() => return Ok(all),
            Some(Value::String(next)) if seen.insert(next.clone()) => cursor = json!(next),
            _ => return Err(error(codes::INTERNAL_ERROR, "Codex returned an invalid model-list cursor")),
        }
    }
}

impl CodexShim {
    /// Cache only complete, successful listings; a failed page must never become availability.
    pub(super) async fn models(&self) -> Result<Arc<Vec<ModelInfo>>, ResponseError> {
        let mut cached = self.models.lock().await;
        if let Some(models) = cached.as_ref() {
            return Ok(models.clone());
        }
        let models = Arc::new(list_models(self.codex()).await?);
        *cached = Some(models.clone());
        Ok(models)
    }
}
