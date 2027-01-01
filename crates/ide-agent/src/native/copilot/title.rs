//! Session titles written by a small model.

use super::{CopilotShim, TITLE_SYSTEM_PROMPT, TITLE_TIMEOUT, UtilityModelState, UtilitySession, translate};
use crate::native::copilot::prompt::file_path_from_uri;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::oneshot;

impl CopilotShim {
    pub(super) fn handle_utility_event(self: &Arc<Self>, session_id: &str, event: &Value) -> bool {
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or_default();
        let data = event.get("data").unwrap_or(&Value::Null);
        let (matched, finished) = {
            let mut st = self.state.lock();
            let Some(util) = st.utility_sessions.get_mut(session_id) else {
                return false;
            };
            let finished = match event_type {
                "assistant.message_delta" => {
                    if let Some(delta) = data.get("deltaContent").and_then(Value::as_str)
                        && !delta.is_empty()
                    {
                        util.reply.push_str(delta);
                        util.streamed = true;
                    }
                    None
                }
                "assistant.message" => {
                    if (!util.streamed || util.reply.is_empty())
                        && let Some(content) = data.get("content").and_then(Value::as_str)
                        && !content.is_empty()
                    {
                        util.reply = content.to_owned();
                    }
                    None
                }
                "session.idle" => util.done.take().map(|tx| (tx, Some(std::mem::take(&mut util.reply)))),
                "session.error" => util.done.take().map(|tx| (tx, None)),
                _ => None,
            };
            (true, finished)
        };
        if !matched {
            return false;
        }
        if event_type == "permission.requested"
            && data.get("resolvedByHook").and_then(Value::as_bool) != Some(true)
            && let Some(request_id) = data.get("requestId").and_then(Value::as_str).map(str::to_owned)
        {
            let shim = self.clone();
            let sid = session_id.to_owned();
            self.runtime.spawn(async move {
                let _ = shim
                    .copilot()
                    .request::<_, Value>(
                        "session.permissions.handlePendingPermissionRequest",
                        json!({
                            "sessionId": sid,
                            "requestId": request_id,
                            "result": { "kind": "denied-interactively-by-user" },
                        }),
                        None,
                    )
                    .await;
            });
        }
        if let Some((tx, reply)) = finished {
            let _ = tx.send(reply);
        }
        true
    }

    async fn utility_model(&self) -> Option<translate::UtilityModel> {
        {
            let state = self.utility_model.lock();
            match &*state {
                UtilityModelState::Model(model) => return Some(model.clone()),
                UtilityModelState::Unavailable => return None,
                UtilityModelState::Unknown => {}
            }
        }
        let _guard = self.utility_model_fetch.lock().await;
        {
            let state = self.utility_model.lock();
            match &*state {
                UtilityModelState::Model(model) => return Some(model.clone()),
                UtilityModelState::Unavailable => return None,
                UtilityModelState::Unknown => {}
            }
        }
        match self.call("models.list", json!({ "includeUtilityModels": true })).await {
            Ok(list) => match translate::preferred_utility_model(&list) {
                Some(model) => {
                    *self.utility_model.lock() = UtilityModelState::Model(model.clone());
                    Some(model)
                }
                None => {
                    *self.utility_model.lock() = UtilityModelState::Unavailable;
                    None
                }
            },
            Err(e) => {
                tracing::debug!("querying copilot utility model: {}", e.message);
                None
            }
        }
    }

    async fn disabled_mcp_servers_for_utility(&self) -> Vec<String> {
        let mut names = vec!["github-mcp-server".to_owned()];
        if let Ok(res) = self.call("mcp.discover", json!({ "includeEffectiveSource": false })).await
            && let Some(servers) = res.get("servers").and_then(Value::as_array)
        {
            for server in servers {
                if let Some(name) = server.get("name").and_then(Value::as_str).filter(|s| !s.is_empty())
                    && !names.iter().any(|existing| existing == name)
                {
                    names.push(name.to_owned());
                }
            }
        }
        names
    }

    async fn run_utility_completion(
        &self,
        model: &translate::UtilityModel,
        system: &str,
        prompt: &str,
    ) -> Result<String, ()> {
        let disabled_mcp = self.disabled_mcp_servers_for_utility().await;
        let cwd = std::env::temp_dir().to_string_lossy().into_owned();
        let mut req = json!({
            "workingDirectory": cwd,
            "clientName": "openidea",
            "model": model.id,
            "streaming": true,
            "availableTools": [],
            "systemMessage": { "mode": "replace", "content": system },
            "enableConfigDiscovery": false,
            "infiniteSessions": { "enabled": false },
            "disabledMcpServers": disabled_mcp,
            "skipCustomInstructions": true,
            "enableHostHooks": false,
            "enableRepositoryHooks": false,
        });
        if let Some(effort) = &model.reasoning_effort {
            req["reasoningEffort"] = json!(effort);
        }
        let created = self
            .call("session.create", req)
            .await
            .map_err(|e| tracing::debug!("creating copilot utility session: {}", e.message))?;
        let Some(util_sid) =
            created.get("sessionId").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
        else {
            return Err(());
        };

        let (done_tx, done_rx) = oneshot::channel();
        let gone = {
            let mut st = self.state.lock();
            if st.gone {
                true
            } else {
                st.utility_sessions.insert(
                    util_sid.clone(),
                    UtilitySession { reply: String::new(), streamed: false, done: Some(done_tx) },
                );
                false
            }
        };
        if gone {
            let _ = self.call("session.detach", json!({ "sessionId": util_sid })).await;
            let _ = self.call("session.delete", json!({ "sessionId": util_sid })).await;
            return Err(());
        }

        let mut completed_cleanly = false;
        let result = match self.call("session.send", json!({ "sessionId": util_sid, "prompt": prompt })).await {
            Ok(_) => match tokio::time::timeout(TITLE_TIMEOUT, done_rx).await {
                Ok(Ok(Some(reply))) => {
                    completed_cleanly = true;
                    Ok(reply)
                }
                Ok(Ok(None)) => {
                    completed_cleanly = true;
                    Err(())
                }
                Ok(Err(_)) => Err(()),
                Err(_) => {
                    tracing::debug!("copilot utility title generation timed out");
                    Err(())
                }
            },
            Err(e) => {
                tracing::debug!("sending copilot utility prompt: {}", e.message);
                Err(())
            }
        };

        self.state.lock().utility_sessions.remove(&util_sid);
        if !completed_cleanly {
            let _ = self.call("session.abort", json!({ "sessionId": util_sid })).await;
        }
        let _ = self.call("session.detach", json!({ "sessionId": util_sid })).await;
        let _ = self.call("session.delete", json!({ "sessionId": util_sid })).await;
        result
    }

    /// Names an unnamed Copilot session with a zero-cost utility model and persists the name
    /// back to Copilot (`session.name.set`). Without a title the next turn tries again.
    pub(super) async fn name_session(&self, session_id: &str, source: String) {
        struct ClearNaming<'a> {
            shim: &'a CopilotShim,
            session_id: &'a str,
        }
        impl Drop for ClearNaming<'_> {
            fn drop(&mut self) {
                if let Some(entry) = self.shim.state.lock().sessions.get_mut(self.session_id) {
                    entry.naming = false;
                }
            }
        }
        let _guard = ClearNaming { shim: self, session_id };

        let Some(model) = self.utility_model().await else { return };
        let reply = match self.run_utility_completion(&model, TITLE_SYSTEM_PROMPT, &source).await {
            Ok(reply) => reply,
            Err(()) => {
                if !self.state.lock().gone {
                    let mut slot = self.utility_model.lock();
                    if matches!(&*slot, UtilityModelState::Model(cached) if cached.id == model.id) {
                        *slot = UtilityModelState::Unknown;
                    }
                }
                return;
            }
        };
        let Some(title) = translate::generated_title(&reply) else { return };

        let still_unnamed = self.state.lock().sessions.get(session_id).is_some_and(|e| !e.named);
        if !still_unnamed {
            return;
        }
        if let Err(e) = self.call("session.name.set", json!({ "sessionId": session_id, "name": title })).await {
            tracing::debug!("persisting copilot session title for {session_id}: {}", e.message);
        }
        let should_emit = {
            let mut st = self.state.lock();
            match st.sessions.get_mut(session_id) {
                Some(entry) if !entry.named => {
                    entry.named = true;
                    if entry.last_title.as_deref() != Some(title.as_str()) {
                        entry.last_title = Some(title.clone());
                        true
                    } else {
                        false
                    }
                }
                _ => false,
            }
        };
        if should_emit {
            self.send_update(session_id, json!({ "sessionUpdate": "session_info_update", "title": title }));
        }
    }
}

pub(super) fn prompt_title_inputs(blocks: &[Value]) -> (String, Vec<String>) {
    let mut text_parts = Vec::new();
    let mut files = Vec::new();
    for block in blocks {
        match block.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = block.get("text").and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty()) {
                    text_parts.push(t);
                }
            }
            Some("resource") => {
                if let Some(uri) = block.pointer("/resource/uri").and_then(Value::as_str)
                    && let Some(path) = file_path_from_uri(uri)
                    && let Some(name) = Path::new(&path).file_name().and_then(|n| n.to_str())
                    && !files.iter().any(|existing| existing == name)
                {
                    files.push(name.to_owned());
                }
            }
            Some("resource_link") => {
                let name =
                    block.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned).or_else(
                        || {
                            block
                                .get("uri")
                                .and_then(Value::as_str)
                                .and_then(file_path_from_uri)
                                .and_then(|p| Path::new(&p).file_name().and_then(|n| n.to_str()).map(str::to_owned))
                        },
                    );
                if let Some(name) = name
                    && !files.iter().any(|existing| existing == &name)
                {
                    files.push(name);
                }
            }
            _ => {}
        }
    }
    (text_parts.join("\n\n"), files)
}

pub(super) async fn workspace_already_named(resumed: &Value) -> Option<bool> {
    let workspace_dir = resumed.get("workspacePath").and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let content = tokio::fs::read_to_string(Path::new(workspace_dir).join("workspace.yaml")).await.ok()?;
    let mut user_named = false;
    let mut vscode_owned = false;
    for line in content.lines() {
        if line.starts_with([' ', '\t']) {
            continue;
        }
        let Some((key, val)) = line.split_once(':') else { continue };
        let val = val.trim().trim_matches(|c| matches!(c, '"' | '\''));
        match key.trim() {
            "user_named" if val == "true" => user_named = true,
            "client_name" if val == "vscode-agent-host" => vscode_owned = true,
            _ => {}
        }
    }
    Some(user_named || vscode_owned)
}
