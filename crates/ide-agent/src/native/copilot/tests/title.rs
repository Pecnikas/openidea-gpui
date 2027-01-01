use super::{CollectUpdates, copilot_event, sample_models_list, sample_price_units};
use crate::native::copilot::{attach, translate};
use ide_jsonrpc::{Framing, Handler, Peer, codes};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[test]
fn title_helpers_filter_prompt_echoes_and_clean_generated_titles() {
    let prompt = "first line of request\n\n[Image #1: sess-abc.png]\nsecond line";
    assert!(translate::is_prompt_echo(prompt, prompt));
    assert!(translate::is_prompt_echo(&prompt.replace('\n', "\r\n"), prompt));
    let long_prompt = format!("{} tail", "word ".repeat(120));
    let truncated = format!("{}...", &long_prompt[..500]);
    assert!(translate::is_prompt_echo(&truncated, &long_prompt));
    assert!(translate::is_prompt_echo(&format!("{}…", &long_prompt[..500]), &long_prompt));
    assert!(!translate::is_prompt_echo("OpenIDEA task naming parity", prompt));
    assert!(!translate::is_prompt_echo("first line", prompt));
    assert!(!translate::is_prompt_echo("", prompt));

    assert_eq!(translate::sanitize_title("  Fix\n  notification\ticon  ").as_deref(), Some("Fix notification icon"));
    assert_eq!(translate::sanitize_title("   \n  "), None);

    assert_eq!(
        translate::generated_title("Title: \"OpenIDEA task naming parity.\"\nExtra explanation").as_deref(),
        Some("OpenIDEA task naming parity")
    );
    assert_eq!(translate::generated_title("**Git Log 分支切换问题。**").as_deref(), Some("Git Log 分支切换问题"));
    assert_eq!(translate::generated_title("I'm sorry, I can't assist with that."), None);

    assert_eq!(
        translate::preferred_utility_model(&json!({
            "models": [
                { "id": "gemini-4-carbon" },
                { "id": "gpt-4o-mini", "utility": true },
                { "id": "gpt-5.4-nano", "utility": true, "supportedReasoningEfforts": ["none", "low", "medium"] }
            ]
        })),
        Some(translate::UtilityModel { id: "gpt-4o-mini".into(), reasoning_effort: None })
    );
    assert_eq!(
        translate::preferred_utility_model(&json!({
            "models": [
                { "id": "gpt-5.4-nano", "utility": true, "supportedReasoningEfforts": ["none", "low", "medium"] }
            ]
        })),
        Some(translate::UtilityModel { id: "gpt-5.4-nano".into(), reasoning_effort: Some("none".into()) })
    );
    assert_eq!(translate::preferred_utility_model(&sample_models_list()), None);

    assert!(translate::title_source("", "", &["parser.rs".into()]).is_none());
    let with_files = translate::title_source("fix crash", "Fixed null check", &["parser.rs".into()]).unwrap();
    assert!(with_files.contains("fix crash"));
    assert!(with_files.contains("Attached files: parser.rs"));
    assert!(with_files.contains("Assistant reply:\nFixed null check"));
    let long_user = "Investigate why session titles are not summarized in Copilot headless mode";
    let without_reply = translate::title_source(long_user, "Should be omitted", &[]).unwrap();
    assert!(without_reply.contains(long_user));
    assert!(!without_reply.contains("Assistant reply:"));
}

struct TitleFakeCopilotServer {
    peer: OnceLock<Peer>,
    calls: Mutex<Vec<(String, Value)>>,
    utility_reply: Mutex<String>,
    fail_next_utility: std::sync::atomic::AtomicBool,
    emit_echo_title: std::sync::atomic::AtomicBool,
    emit_external_title: Mutex<Option<String>>,
    workspace_path: Mutex<Option<String>>,
    history_prompt: Mutex<Option<String>>,
    next_id: std::sync::atomic::AtomicUsize,
}

impl TitleFakeCopilotServer {
    fn new(utility_reply: &str) -> Arc<Self> {
        Arc::new(Self {
            peer: OnceLock::new(),
            calls: Mutex::new(Vec::new()),
            utility_reply: Mutex::new(utility_reply.to_owned()),
            fail_next_utility: std::sync::atomic::AtomicBool::new(false),
            emit_echo_title: std::sync::atomic::AtomicBool::new(true),
            emit_external_title: Mutex::new(None),
            workspace_path: Mutex::new(None),
            history_prompt: Mutex::new(None),
            next_id: std::sync::atomic::AtomicUsize::new(1),
        })
    }
}

impl Handler for TitleFakeCopilotServer {
    fn on_notification(&self, _method: &str, _params: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        self.calls.lock().push((method.to_owned(), params.clone()));
        match method {
            "connect" => Ok(json!({ "ok": true, "protocolVersion": 3, "version": "1.0.127" })),
            "models.list" => {
                let mut list = sample_models_list();
                if params.get("includeUtilityModels").and_then(Value::as_bool) == Some(true)
                    && let Some(models) = list.get_mut("models").and_then(Value::as_array_mut)
                {
                    models.push(json!({ "id": "gpt-4o-mini", "name": "GPT-4o mini", "utility": true }));
                }
                Ok(list)
            }
            "models.listTokenPriceUnits" => Ok(sample_price_units()),
            "user.settings.get" => Ok(json!({ "settings": { "model": "gemini-4-carbon" } })),
            "commands.list" => Ok(json!({ "commands": [] })),
            "skills.discover" => Ok(json!({ "skills": [] })),
            "mcp.discover" => Ok(json!({ "servers": [{ "name": "local-mcp" }] })),
            "session.create" => {
                let n = self.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let sid = if params.get("model").and_then(Value::as_str) == Some("gpt-4o-mini") {
                    format!("util-sess-{n}")
                } else {
                    format!("main-sess-{n}")
                };
                Ok(json!({ "sessionId": sid }))
            }
            "session.resume" => {
                let mut res = json!({ "sessionId": params["sessionId"] });
                if let Some(ws) = self.workspace_path.lock().clone() {
                    res["workspacePath"] = json!(ws);
                }
                Ok(res)
            }
            "session.getMessages" => {
                let events = match self.history_prompt.lock().clone() {
                    Some(prompt) => vec![json!({ "type": "user.message", "data": { "content": prompt } })],
                    None => Vec::new(),
                };
                Ok(json!({ "events": events }))
            }
            "session.model.getCurrent" => Ok(json!({ "modelId": "gemini-4-carbon" })),
            "session.usage.getMetrics" => Ok(json!({})),
            "session.name.set" => {
                if let Some(peer) = self.peer.get().cloned()
                    && let (Some(sid), Some(name)) =
                        (params.get("sessionId").and_then(Value::as_str), params.get("name").and_then(Value::as_str))
                {
                    let _ = peer.notify(
                        "session.event",
                        copilot_event(
                            sid,
                            json!({ "type": "session.title_changed", "data": { "title": name }, "ephemeral": true }),
                        ),
                    );
                }
                Ok(Value::Null)
            }
            "session.detach" | "session.delete" | "session.abort" => Ok(json!({ "success": true })),
            "session.send" => {
                if let Some(peer) = self.peer.get().cloned() {
                    let sid = params["sessionId"].as_str().unwrap_or_default().to_owned();
                    let prompt = params["prompt"].as_str().unwrap_or_default().to_owned();
                    if sid.starts_with("util-sess-") {
                        let fail = self.fail_next_utility.swap(false, std::sync::atomic::Ordering::Relaxed);
                        let reply = self.utility_reply.lock().clone();
                        std::thread::spawn(move || {
                            if fail {
                                let _ = peer.notify(
                                    "session.event",
                                    copilot_event(
                                        &sid,
                                        json!({ "type": "session.error", "data": { "message": "temporary error" } }),
                                    ),
                                );
                                return;
                            }
                            let _ = peer.notify(
                                "session.event",
                                copilot_event(
                                    &sid,
                                    json!({
                                        "type": "assistant.message_delta",
                                        "data": { "messageId": "um1", "deltaContent": reply }
                                    }),
                                ),
                            );
                            let _ = peer.notify(
                                "session.event",
                                copilot_event(
                                    &sid,
                                    json!({ "type": "session.idle", "data": { "mode": "interactive" } }),
                                ),
                            );
                        });
                    } else {
                        let emit_echo = self.emit_echo_title.load(std::sync::atomic::Ordering::Relaxed);
                        let external_title = self.emit_external_title.lock().take();
                        std::thread::spawn(move || {
                            if emit_echo && !prompt.trim().is_empty() {
                                let _ = peer.notify(
                                    "session.event",
                                    copilot_event(
                                        &sid,
                                        json!({
                                            "type": "session.title_changed",
                                            "data": { "title": prompt },
                                            "ephemeral": true
                                        }),
                                    ),
                                );
                            }
                            if let Some(ext) = external_title {
                                // Subagent title_changed must be ignored; main-session title_changed wins.
                                let _ = peer.notify(
                                    "session.event",
                                    copilot_event(
                                        &sid,
                                        json!({
                                            "type": "session.title_changed",
                                            "agentId": "sub-1",
                                            "data": { "title": "Subagent Noise" }
                                        }),
                                    ),
                                );
                                let _ = peer.notify(
                                    "session.event",
                                    copilot_event(
                                        &sid,
                                        json!({
                                            "type": "session.title_changed",
                                            "data": { "title": ext }
                                        }),
                                    ),
                                );
                            }
                            let _ = peer.notify(
                                "session.event",
                                copilot_event(
                                    &sid,
                                    json!({ "type": "assistant.turn_start", "data": { "turnId": "t1" } }),
                                ),
                            );
                            let _ = peer.notify(
                                "session.event",
                                copilot_event(
                                    &sid,
                                    json!({
                                        "type": "assistant.message_delta",
                                        "data": { "messageId": "m1", "deltaContent": "Main reply about notification icon." }
                                    }),
                                ),
                            );
                            let _ = peer.notify(
                                "session.event",
                                copilot_event(
                                    &sid,
                                    json!({ "type": "session.idle", "data": { "mode": "interactive" } }),
                                ),
                            );
                        });
                    }
                }
                Ok(json!({ "messageId": "msg-1" }))
            }
            _ => Err((codes::METHOD_NOT_FOUND, format!("unexpected {method}"))),
        }
    }
}

fn attach_title_fake(server: &Arc<TitleFakeCopilotServer>, updates: &Arc<CollectUpdates>) -> Peer {
    let srv = server.clone();
    attach(updates.clone(), move |events| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let srv_peer = Peer::connect_framed(br, bw, srv.clone(), Framing::ContentLength);
        let _ = srv.peer.set(srv_peer);
        Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
    })
    .unwrap()
}

async fn wait_for_condition(desc: &str, mut cond: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while !cond() {
        assert!(std::time::Instant::now() < deadline, "timed out waiting for: {desc}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unnamed_session_ignores_raw_prompt_echo_and_generates_title_via_utility_model() {
    let server = TitleFakeCopilotServer::new("\"OpenIDEA task naming parity.\"");
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let client = attach_title_fake(&server, &updates);

    let _: Value = client.request("initialize", json!({ "protocolVersion": 1 }), None).await.unwrap();
    let new_res: Value = client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [] }), None).await.unwrap();
    let sid = new_res["sessionId"].as_str().unwrap().to_owned();

    let raw_prompt = "vscode's agent feature will automatically name a task by summarizing the first paragraph.\ndo we have parity in openidea?";
    let _: Value = client
        .request(
            "session/prompt",
            json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": raw_prompt }] }),
            None,
        )
        .await
        .unwrap();

    wait_for_condition("utility session deleted and session_info_update delivered", || {
        let has_delete = server.calls.lock().iter().any(|(m, p)| {
            m == "session.delete" && p["sessionId"].as_str().is_some_and(|s| s.starts_with("util-sess-"))
        });
        let has_title = updates
            .0
            .lock()
            .iter()
            .any(|u| u["sessionUpdate"] == "session_info_update" && u["title"] == "OpenIDEA task naming parity");
        has_delete && has_title
    })
    .await;

    // A second turn must not trigger another title generation.
    let _: Value = client
        .request(
            "session/prompt",
            json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "follow up" }] }),
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let info_updates: Vec<Value> =
        updates.0.lock().iter().filter(|u| u["sessionUpdate"] == "session_info_update").cloned().collect();
    assert_eq!(info_updates.len(), 1, "expected exactly one generated title update, got: {info_updates:?}");
    assert_eq!(info_updates[0]["title"], "OpenIDEA task naming parity");

    // Utility session output must never leak to the client's agent message stream.
    let chunks: String = updates
        .0
        .lock()
        .iter()
        .filter(|u| u["sessionUpdate"] == "agent_message_chunk")
        .filter_map(|u| u.pointer("/content/text").and_then(Value::as_str))
        .collect();
    assert!(!chunks.contains("OpenIDEA task naming parity"), "utility reply leaked into chat: {chunks}");

    let calls = server.calls.lock();
    let util_creates: Vec<&Value> =
        calls.iter().filter(|(m, p)| m == "session.create" && p["model"] == "gpt-4o-mini").map(|(_, p)| p).collect();
    assert_eq!(util_creates.len(), 1, "expected exactly one utility session across two turns");
    assert_eq!(util_creates[0]["availableTools"], json!([]));
    assert_eq!(util_creates[0]["enableConfigDiscovery"], json!(false));
    assert_eq!(util_creates[0]["infiniteSessions"]["enabled"], json!(false));
    assert_eq!(util_creates[0]["skipCustomInstructions"], json!(true));
    assert_eq!(util_creates[0]["enableHostHooks"], json!(false));
    assert_eq!(util_creates[0]["enableRepositoryHooks"], json!(false));
    let disabled_mcp = util_creates[0]["disabledMcpServers"].as_array().unwrap();
    assert!(disabled_mcp.contains(&json!("github-mcp-server")));
    assert!(disabled_mcp.contains(&json!("local-mcp")));

    assert!(calls.iter().any(|(m, p)| {
        m == "session.name.set" && p["sessionId"] == sid && p["name"] == "OpenIDEA task naming parity"
    }));
    assert!(calls.iter().any(|(m, p)| {
        m == "session.detach" && p["sessionId"].as_str().is_some_and(|s| s.starts_with("util-sess-"))
    }));
    assert!(calls.iter().any(|(m, p)| {
        m == "session.delete" && p["sessionId"].as_str().is_some_and(|s| s.starts_with("util-sess-"))
    }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ephemeral_session_skips_automatic_title_generation() {
    let server = TitleFakeCopilotServer::new("Should Not Run");
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let client = attach_title_fake(&server, &updates);

    let _: Value = client.request("initialize", json!({ "protocolVersion": 1 }), None).await.unwrap();
    let new_res: Value = client
        .request(
            "session/new",
            json!({ "cwd": "/tmp", "mcpServers": [], "_meta": { "openidea": { "ephemeral": true } } }),
            None,
        )
        .await
        .unwrap();
    let sid = new_res["sessionId"].as_str().unwrap().to_owned();
    let _: Value = client
        .request(
            "session/prompt",
            json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "Rewrite prompt" }] }),
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let calls = server.calls.lock();
    assert!(!calls.iter().any(|(m, p)| m == "models.list" && p["includeUtilityModels"] == json!(true)));
    assert!(!calls.iter().any(|(m, p)| m == "session.create" && p["model"] == "gpt-4o-mini"));
    assert!(!updates.0.lock().iter().any(|u| u["sessionUpdate"] == "session_info_update"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_echo_title_changed_is_sanitized_and_skips_regeneration() {
    let server = TitleFakeCopilotServer::new("Generated Fallback");
    *server.emit_external_title.lock() = Some("  Custom\n  Title  ".into());
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let client = attach_title_fake(&server, &updates);

    let _: Value = client.request("initialize", json!({ "protocolVersion": 1 }), None).await.unwrap();
    let new_res: Value = client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [] }), None).await.unwrap();
    let sid = new_res["sessionId"].as_str().unwrap().to_owned();
    let _: Value = client
        .request(
            "session/prompt",
            json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "Hello\nworld" }] }),
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;

    let info_updates: Vec<Value> =
        updates.0.lock().iter().filter(|u| u["sessionUpdate"] == "session_info_update").cloned().collect();
    assert_eq!(info_updates.len(), 1, "{info_updates:?}");
    assert_eq!(info_updates[0]["title"], "Custom Title");
    assert!(!server.calls.lock().iter().any(|(m, p)| m == "session.create" && p["model"] == "gpt-4o-mini"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn image_only_prompt_titles_from_assistant_reply_after_turn_completes() {
    let server = TitleFakeCopilotServer::new("Notification icon layout");
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let client = attach_title_fake(&server, &updates);

    let _: Value = client.request("initialize", json!({ "protocolVersion": 1 }), None).await.unwrap();
    let new_res: Value = client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [] }), None).await.unwrap();
    let sid = new_res["sessionId"].as_str().unwrap().to_owned();
    let _: Value = client.request("session/prompt", json!({ "sessionId": sid, "prompt": [] }), None).await.unwrap();

    wait_for_condition("image-only session titled from assistant reply", || {
        updates
            .0
            .lock()
            .iter()
            .any(|u| u["sessionUpdate"] == "session_info_update" && u["title"] == "Notification icon layout")
    })
    .await;

    let calls = server.calls.lock();
    let (_, util_send) = calls
        .iter()
        .find(|(m, p)| m == "session.send" && p["sessionId"].as_str().is_some_and(|s| s.starts_with("util-sess-")))
        .unwrap();
    assert!(util_send["prompt"].as_str().unwrap().contains("Main reply about notification icon."));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumed_session_respects_workspace_yaml_user_named_state() {
    let tmp = tempfile::tempdir().unwrap();
    let named_dir = tmp.path().join("named");
    let unnamed_dir = tmp.path().join("unnamed");
    std::fs::create_dir_all(&named_dir).unwrap();
    std::fs::create_dir_all(&unnamed_dir).unwrap();
    std::fs::write(
        named_dir.join("workspace.yaml"),
        "id: s-named\nclient_name: openidea\nname: Existing Title\nuser_named: true\n",
    )
    .unwrap();
    std::fs::write(
        unnamed_dir.join("workspace.yaml"),
        "id: s-unnamed\nclient_name: openidea\nname: |-\n  raw prompt\nuser_named: false\n",
    )
    .unwrap();

    let server = TitleFakeCopilotServer::new("Summarized old session");
    *server.history_prompt.lock() = Some("Investigate original first prompt in session".into());
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let client = attach_title_fake(&server, &updates);

    let _: Value = client.request("initialize", json!({ "protocolVersion": 1 }), None).await.unwrap();

    // 1. Already-named session must not regenerate a title on follow-up turns.
    *server.workspace_path.lock() = Some(named_dir.to_string_lossy().into_owned());
    let _: Value = client
        .request("session/load", json!({ "sessionId": "s-named", "cwd": "/tmp", "mcpServers": [] }), None)
        .await
        .unwrap();
    let _: Value = client
        .request(
            "session/prompt",
            json!({ "sessionId": "s-named", "prompt": [{ "type": "text", "text": "more" }] }),
            None,
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!server.calls.lock().iter().any(|(m, p)| m == "session.create" && p["model"] == "gpt-4o-mini"));

    // 2. Previously untitled OpenIDEA session generates a title from its original first prompt.
    *server.workspace_path.lock() = Some(unnamed_dir.to_string_lossy().into_owned());
    let _: Value = client
        .request("session/load", json!({ "sessionId": "s-unnamed", "cwd": "/tmp", "mcpServers": [] }), None)
        .await
        .unwrap();
    let _: Value = client
        .request(
            "session/prompt",
            json!({ "sessionId": "s-unnamed", "prompt": [{ "type": "text", "text": "yes" }] }),
            None,
        )
        .await
        .unwrap();

    wait_for_condition("untitled resumed session generated title", || {
        updates
            .0
            .lock()
            .iter()
            .any(|u| u["sessionUpdate"] == "session_info_update" && u["title"] == "Summarized old session")
    })
    .await;

    let calls = server.calls.lock();
    let (_, util_send) = calls
        .iter()
        .find(|(m, p)| m == "session.send" && p["sessionId"].as_str().is_some_and(|s| s.starts_with("util-sess-")))
        .unwrap();
    assert!(util_send["prompt"].as_str().unwrap().contains("Investigate original first prompt in session"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_utility_title_generation_cleans_up_and_retries_on_next_turn() {
    let server = TitleFakeCopilotServer::new("Retry succeeded title");
    server.fail_next_utility.store(true, std::sync::atomic::Ordering::Relaxed);
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let client = attach_title_fake(&server, &updates);

    let _: Value = client.request("initialize", json!({ "protocolVersion": 1 }), None).await.unwrap();
    let new_res: Value = client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [] }), None).await.unwrap();
    let sid = new_res["sessionId"].as_str().unwrap().to_owned();

    // Turn 1: utility session errors out, must still detach+delete and emit no title update.
    let _: Value = client
        .request(
            "session/prompt",
            json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "Fix flaky build" }] }),
            None,
        )
        .await
        .unwrap();
    wait_for_condition("failed utility session deleted", || {
        server
            .calls
            .lock()
            .iter()
            .any(|(m, p)| m == "session.delete" && p["sessionId"].as_str().is_some_and(|s| s.starts_with("util-sess-")))
    })
    .await;
    assert!(!updates.0.lock().iter().any(|u| u["sessionUpdate"] == "session_info_update"));

    // Turn 2: retries naming and succeeds.
    let _: Value = client
        .request(
            "session/prompt",
            json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": "try again" }] }),
            None,
        )
        .await
        .unwrap();
    wait_for_condition("second turn succeeded in naming session", || {
        updates
            .0
            .lock()
            .iter()
            .any(|u| u["sessionUpdate"] == "session_info_update" && u["title"] == "Retry succeeded title")
    })
    .await;

    let deleted_util_sessions = server
        .calls
        .lock()
        .iter()
        .filter(|(m, p)| m == "session.delete" && p["sessionId"].as_str().is_some_and(|s| s.starts_with("util-sess-")))
        .count();
    assert_eq!(deleted_util_sessions, 2);
}
