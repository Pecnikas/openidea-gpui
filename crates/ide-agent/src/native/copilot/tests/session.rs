use super::{CollectUpdates, FakeCopilotServer, copilot_event};
use crate::native::copilot::attach;
use crate::task::config;
use ide_jsonrpc::{Framing, Handler, Peer, codes};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shim_creates_session_with_copilot_defaults_switches_tiers_and_streams_turns() {
    let server =
        Arc::new(FakeCopilotServer { peer: OnceLock::new(), calls: Mutex::new(Vec::new()), background_shell: false });
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let server_clone = server.clone();
    let client = attach(updates.clone(), move |events| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let srv_peer = Peer::connect_framed(br, bw, server_clone.clone(), Framing::ContentLength);
        let _ = server_clone.peer.set(srv_peer);
        Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
    })
    .unwrap();

    let init: Value = client.request("initialize", json!({}), None).await.unwrap();
    assert_eq!(init["agentInfo"]["version"], "1.0.112");
    assert_eq!(init["agentCapabilities"]["_meta"]["openidea"]["steer"], true);

    let created: Value = client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [] }), None).await.unwrap();
    assert_eq!(created["sessionId"], "cop-sess-1");

    // Verify `session.create` sent `"trustWorkingDirectory": "session"`, `gemini-4-carbon`,
    // and Copilot's own defaults (`reasoningEffort: "medium"` and `contextTier: "default"`).
    {
        let calls = server.calls.lock();
        let (_, create_params) = calls.iter().find(|(m, _)| m == "session.create").unwrap();
        assert_eq!(create_params["trustWorkingDirectory"], "session");
        assert_eq!(create_params["model"], "gemini-4-carbon");
        assert_eq!(create_params["reasoningEffort"], "medium");
        assert_eq!(create_params["contextTier"], "default");
    }

    // Switch Context Size up to 1M (`long_context`) and Effort to `high` live via `session/set_config_option`.
    let _: Value = client
        .request(
            "session/set_config_option",
            json!({
                "sessionId": "cop-sess-1",
                "configId": "reasoning_effort",
                "value": "high"
            }),
            None,
        )
        .await
        .unwrap();
    let switched_1m: Value = client
        .request(
            "session/set_config_option",
            json!({
                "sessionId": "cop-sess-1",
                "configId": "context_tier",
                "value": "long_context"
            }),
            None,
        )
        .await
        .unwrap();
    let opts_1m = config::options_of(&switched_1m);
    assert_eq!(opts_1m.iter().find(|o| o.id == "context_tier").unwrap().current.as_deref(), Some("long_context"));

    // Run a turn and verify 1M usage_update + streamed message chunk.
    let prompt_res: Value = client
        .request(
            "session/prompt",
            json!({
                "sessionId": "cop-sess-1",
                "prompt": [{ "type": "text", "text": "Explain architecture" }]
            }),
            None,
        )
        .await
        .unwrap();
    assert_eq!(prompt_res["stopReason"], "end_turn");
    {
        let seen = updates.0.lock();
        assert!(
            seen.iter().any(|u| u["sessionUpdate"] == "usage_update" && u["size"] == 1_000_000 && u["used"] == 42_000)
        );
        assert!(
            seen.iter().any(
                |u| u["sessionUpdate"] == "agent_message_chunk" && u["content"]["text"] == "Hello from 1M context!"
            )
        );
    }

    // Switch Context Size back down to 200K (`default`) live via `session/set_config_option`.
    let switched: Value = client
        .request(
            "session/set_config_option",
            json!({
                "sessionId": "cop-sess-1",
                "configId": "context_tier",
                "value": "default"
            }),
            None,
        )
        .await
        .unwrap();
    let opts = config::options_of(&switched);
    assert_eq!(opts.iter().find(|o| o.id == "context_tier").unwrap().current.as_deref(), Some("default"));
    {
        let calls = server.calls.lock();
        let (_, sw_params) = calls.iter().rfind(|(m, _)| m == "session.model.switchTo").unwrap();
        assert_eq!(sw_params["modelId"], "gemini-4-carbon");
        assert_eq!(sw_params["reasoningEffort"], "high");
        assert_eq!(sw_params["contextTier"], "default");
    }
    // Switching context_tier immediately emits an updated `usage_update` with `size: 200_000`.
    assert!(
        updates
            .0
            .lock()
            .iter()
            .any(|u| u["sessionUpdate"] == "usage_update" && u["size"] == 200_000 && u["used"] == 42_000)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shim_loads_and_replays_copilot_history() {
    let server =
        Arc::new(FakeCopilotServer { peer: OnceLock::new(), calls: Mutex::new(Vec::new()), background_shell: false });
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let server_clone = server.clone();
    let client = attach(updates.clone(), move |events| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let srv_peer = Peer::connect_framed(br, bw, server_clone.clone(), Framing::ContentLength);
        let _ = server_clone.peer.set(srv_peer);
        Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
    })
    .unwrap();

    let init: Value = client.request("initialize", json!({}), None).await.unwrap();
    assert!(init["agentCapabilities"]["sessionCapabilities"]["fork"].is_object());
    let loaded: Value = client
        .request("session/load", json!({ "sessionId": "cop-sess-1", "cwd": "/tmp", "mcpServers": [] }), None)
        .await
        .unwrap();
    assert_eq!(loaded["sessionId"], "cop-sess-1");

    assert!(
        server
            .calls
            .lock()
            .iter()
            .any(|(method, params)| { method == "session.getMessages" && params["sessionId"] == "cop-sess-1" })
    );
    let seen = updates.0.lock();
    assert!(
        seen.iter().any(|u| u["sessionUpdate"] == "user_message_chunk" && u["content"]["text"] == "Fix the parser")
    );
    assert!(
        seen.iter().any(
            |u| u["sessionUpdate"] == "agent_thought_chunk" && u["content"]["text"] == "Inspect the grammar first."
        )
    );
    assert!(
        seen.iter()
            .any(|u| u["sessionUpdate"] == "agent_message_chunk" && u["content"]["text"] == "I fixed the parser.")
    );
    assert!(seen.iter().any(|u| u["sessionUpdate"] == "tool_call" && u["toolCallId"] == "history-tool"));
    assert!(seen.iter().any(|u| u["sessionUpdate"] == "tool_call_update" && u["toolCallId"] == "history-tool"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shim_forks_copilot_sessions_and_resumes_the_new_id() {
    let server =
        Arc::new(FakeCopilotServer { peer: OnceLock::new(), calls: Mutex::new(Vec::new()), background_shell: false });
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let server_clone = server.clone();
    let client = attach(updates, move |events| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let srv_peer = Peer::connect_framed(br, bw, server_clone.clone(), Framing::ContentLength);
        let _ = server_clone.peer.set(srv_peer);
        Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
    })
    .unwrap();

    let _: Value = client.request("initialize", json!({}), None).await.unwrap();
    let forked: Value = client
        .request("session/fork", json!({ "sessionId": "cop-sess-1", "cwd": "/tmp", "mcpServers": [] }), None)
        .await
        .unwrap();
    assert_eq!(forked["sessionId"], "cop-sess-fork");
    let calls = server.calls.lock();
    assert!(calls.iter().any(|(method, params)| method == "sessions.fork" && params["sessionId"] == "cop-sess-1"));
    assert!(calls.iter().any(|(method, params)| method == "session.resume" && params["sessionId"] == "cop-sess-fork"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shim_forwards_disabled_mcp_servers_on_create_and_resume() {
    let server =
        Arc::new(FakeCopilotServer { peer: OnceLock::new(), calls: Mutex::new(Vec::new()), background_shell: false });
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let server_clone = server.clone();
    let client = attach(updates, move |events| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let srv_peer = Peer::connect_framed(br, bw, server_clone.clone(), Framing::ContentLength);
        let _ = server_clone.peer.set(srv_peer);
        Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
    })
    .unwrap();

    let _: Value = client.request("initialize", json!({}), None).await.unwrap();
    let disabled = json!(["datadog", "github-mcp-server", "linear", "playwright", "slack-official"]);
    let _: Value = client
        .request(
            "session/new",
            json!({
                "cwd": "/tmp",
                "mcpServers": [],
                "_meta": { "openidea": { "mcpServersOff": disabled } }
            }),
            None,
        )
        .await
        .unwrap();
    let _: Value = client
        .request(
            "session/load",
            json!({
                "sessionId": "cop-sess-1",
                "cwd": "/tmp",
                "mcpServers": [],
                "_meta": { "openidea": { "mcpServersOff": disabled } }
            }),
            None,
        )
        .await
        .unwrap();

    let calls = server.calls.lock();
    let (_, create_params) = calls.iter().find(|(m, _)| m == "session.create").unwrap();
    assert_eq!(create_params["disabledMcpServers"], disabled);
    let (_, resume_params) = calls.iter().find(|(m, _)| m == "session.resume").unwrap();
    assert_eq!(resume_params["disabledMcpServers"], disabled);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_idle_ends_turn_with_background_shells_and_autonomous_turns_steer_and_abort() {
    let server =
        Arc::new(FakeCopilotServer { peer: OnceLock::new(), calls: Mutex::new(Vec::new()), background_shell: true });
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let server_clone = server.clone();
    let client = attach(updates.clone(), move |events| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let srv_peer = Peer::connect_framed(br, bw, server_clone.clone(), Framing::ContentLength);
        let _ = server_clone.peer.set(srv_peer);
        Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
    })
    .unwrap();
    let init: Value = client.request("initialize", json!({}), None).await.unwrap();
    assert_eq!(init["agentCapabilities"]["_meta"]["openidea"]["backgroundTasks"], true);
    let _: Value = client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [] }), None).await.unwrap();

    // `assistant.idle` finishes the turn even though `session.idle` is deferred while `shell-1` runs.
    let res: Value = tokio::time::timeout(
        Duration::from_secs(5),
        client.request(
            "session/prompt",
            json!({ "sessionId": "cop-sess-1", "prompt": [{ "type": "text", "text": "watch CI" }] }),
            None,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(res["stopReason"], "end_turn");
    assert!(!server.calls.lock().iter().any(|(m, _)| m == "session.abort"));

    // The running shell still shows as a background task on the Ready session and can be stopped.
    let mut shown = None;
    for _ in 0..500 {
        shown = updates
            .0
            .lock()
            .iter()
            .find(|u| u["sessionUpdate"] == crate::acp::openidea::BACKGROUND_TASKS_UPDATE)
            .cloned();
        if shown.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        shown.unwrap()["tasks"],
        json!([{ "task_id": "shell-1", "task_type": "local_bash", "description": "gh pr checks 3819 --watch" }])
    );

    let _: Value = client
        .request("_openidea/stop_task", json!({ "sessionId": "cop-sess-1", "taskId": "shell-1" }), None)
        .await
        .unwrap();
    assert!(
        server
            .calls
            .lock()
            .iter()
            .any(|(m, p)| m == "session.tasks.cancel" && p["sessionId"] == "cop-sess-1" && p["id"] == "shell-1")
    );

    // When the shell wakes the main loop autonomously, steering joins it and Stop aborts it.
    let peer = server.peer.get().unwrap();
    let event = |kind: &str| {
        peer.notify("session.event", copilot_event("cop-sess-1", json!({"type": kind, "data": {}}))).unwrap();
    };
    let wait = async |state: &str| {
        tokio::time::timeout(Duration::from_secs(3), async {
            while !updates
                .0
                .lock()
                .iter()
                .any(|u| u["sessionUpdate"] == crate::acp::openidea::SESSION_STATE_UPDATE && u["state"] == state)
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    };
    event("assistant.turn_start");
    wait("running").await;
    let _: Value = client
        .request(
            "_openidea/steer",
            json!({ "sessionId": "cop-sess-1", "prompt": [{ "type": "text", "text": "check logs too" }] }),
            None,
        )
        .await
        .unwrap();
    assert!(
        server
            .calls
            .lock()
            .iter()
            .any(|(m, p)| { m == "session.send" && p["prompt"] == "check logs too" && p["mode"] == "immediate" })
    );
    client.notify("session/cancel", json!({ "sessionId": "cop-sess-1" })).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !server.calls.lock().iter().any(|(m, p)| m == "session.abort" && p["sessionId"] == "cop-sess-1") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Stop must abort the autonomous turn");
    event("session.idle");
    wait("idle").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn autopilot_ignores_intermediate_assistant_idle_and_cancel_marks_assistant_idle_aborted() {
    struct ManualCopilotServer {
        peer: OnceLock<Peer>,
        calls: Mutex<Vec<(String, Value)>>,
    }
    impl Handler for ManualCopilotServer {
        fn on_notification(&self, _: &str, _: Value) {}
        fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
            self.calls.lock().push((method.to_owned(), params));
            match method {
                "ping" => Ok(json!({ "protocolVersion": 3, "serverVersion": "1.0.129" })),
                "models.list" => Ok(json!({
                    "models": [{
                        "id": "gemini-4-neon",
                        "name": "Gemini 4 Neon",
                        "capabilities": { "limits": { "max_context_window_tokens": 200_000 } }
                    }]
                })),
                "models.listTokenPriceUnits" => Ok(json!({ "units": {} })),
                "user.settings.get" => Ok(json!({})),
                "session.create" => Ok(json!({ "sessionId": "cop-manual-1" })),
                "session.mode.set" | "session.permissions.setApproveAll" | "session.abort" => Ok(json!({})),
                "session.send" => Ok(json!({ "messageId": "msg-1" })),
                "commands.list" => Ok(json!({ "commands": [] })),
                "skills.discover" => Ok(json!({ "skills": [] })),
                _ => Err((codes::METHOD_NOT_FOUND, format!("unexpected {method}"))),
            }
        }
    }

    let server = Arc::new(ManualCopilotServer { peer: OnceLock::new(), calls: Mutex::new(Vec::new()) });
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let server_clone = server.clone();
    let client = attach(updates, move |events| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let srv_peer = Peer::connect_framed(br, bw, server_clone.clone(), Framing::ContentLength);
        let _ = server_clone.peer.set(srv_peer);
        Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
    })
    .unwrap();
    let _: Value = client.request("initialize", json!({}), None).await.unwrap();
    let _: Value = client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [] }), None).await.unwrap();

    // 1) In interactive mode, cancelling before `assistant.idle` reports `cancelled` even if `data` omits `aborted`.
    let prompt_client = client.clone();
    let interactive_turn = tokio::spawn(async move {
        prompt_client
            .request::<_, Value>(
                "session/prompt",
                json!({ "sessionId": "cop-manual-1", "prompt": [{ "type": "text", "text": "work" }] }),
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while !server.calls.lock().iter().any(|(m, _)| m == "session.send") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    client.notify("session/cancel", json!({ "sessionId": "cop-manual-1" })).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !server.calls.lock().iter().any(|(m, _)| m == "session.abort") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let peer = server.peer.get().unwrap();
    peer.notify("session.event", copilot_event("cop-manual-1", json!({ "type": "assistant.idle", "data": {} })))
        .unwrap();
    let res = tokio::time::timeout(Duration::from_secs(3), interactive_turn).await.unwrap().unwrap().unwrap();
    assert_eq!(res["stopReason"], "cancelled");

    // 2) The `session.idle` of that turn may come after the next prompt: it must not end the new turn.
    let prompt_client = client.clone();
    let next_turn = tokio::spawn(async move {
        prompt_client
            .request::<_, Value>(
                "session/prompt",
                json!({ "sessionId": "cop-manual-1", "prompt": [{ "type": "text", "text": "next" }] }),
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while server.calls.lock().iter().filter(|(m, _)| m == "session.send").count() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let event = |kind: &str| {
        peer.notify("session.event", copilot_event("cop-manual-1", json!({ "type": kind, "data": {} }))).unwrap();
    };
    event("session.idle");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!next_turn.is_finished(), "the previous turn's session.idle must not end the new turn");
    event("assistant.turn_start");
    event("session.idle");
    let res = tokio::time::timeout(Duration::from_secs(3), next_turn).await.unwrap().unwrap().unwrap();
    assert_eq!(res["stopReason"], "end_turn");

    // 3) In autopilot mode, intermediate `assistant.idle` must NOT terminate the turn early.
    let _: Value = client
        .request(
            "session/set_config_option",
            json!({ "sessionId": "cop-manual-1", "configId": "mode", "value": "autopilot" }),
            None,
        )
        .await
        .unwrap();
    let prompt_client = client.clone();
    let autopilot_turn = tokio::spawn(async move {
        prompt_client
            .request::<_, Value>(
                "session/prompt",
                json!({ "sessionId": "cop-manual-1", "prompt": [{ "type": "text", "text": "auto" }] }),
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while server.calls.lock().iter().filter(|(m, _)| m == "session.send").count() < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    peer.notify("session.event", copilot_event("cop-manual-1", json!({ "type": "assistant.idle", "data": {} })))
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!autopilot_turn.is_finished(), "autopilot turn must survive intermediate assistant.idle");
    peer.notify(
        "session.event",
        copilot_event(
            "cop-manual-1",
            json!({ "type": "session.autopilot_stopped", "data": { "reason": "task_complete" } }),
        ),
    )
    .unwrap();
    let res = tokio::time::timeout(Duration::from_secs(3), autopilot_turn).await.unwrap().unwrap().unwrap();
    assert_eq!(res["stopReason"], "end_turn");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_new_and_load_forward_staged_skill_directories_and_disabled_skills() {
    let server =
        Arc::new(FakeCopilotServer { peer: OnceLock::new(), calls: Mutex::new(Vec::new()), background_shell: false });
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let server_clone = server.clone();
    let client = attach(updates, move |events| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let srv_peer = Peer::connect_framed(br, bw, server_clone.clone(), Framing::ContentLength);
        let _ = server_clone.peer.set(srv_peer);
        Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
    })
    .unwrap();
    let _: Value = client.request("initialize", json!({}), None).await.unwrap();
    let meta = json!({
        "openidea": {
            "skills": {
                "copilotSkillDirectories": ["/farm/task-1/copilot"],
                "copilotDisabledSkills": ["muted", "off"],
            }
        }
    });
    let _: Value =
        client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [], "_meta": meta }), None).await.unwrap();
    let _: Value = client
        .request(
            "session/load",
            json!({ "sessionId": "cop-sess-1", "cwd": "/tmp", "mcpServers": [], "_meta": meta }),
            None,
        )
        .await
        .unwrap();

    let calls = server.calls.lock();
    for method in ["session.create", "session.resume"] {
        let params = calls.iter().find_map(|(m, p)| (m == method).then_some(p)).expect(method);
        assert_eq!(params["skillDirectories"], json!(["/farm/task-1/copilot"]), "{method}: {params}");
        assert_eq!(params["disabledSkills"], json!(["muted", "off"]), "{method}: {params}");
        assert!(params.get("enableConfigDiscovery").is_none(), "{method} must not auto-enable workspace MCP discovery");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_new_and_load_apply_copilot_memory_gating_and_system_message() {
    let server =
        Arc::new(FakeCopilotServer { peer: OnceLock::new(), calls: Mutex::new(Vec::new()), background_shell: false });
    let updates = Arc::new(CollectUpdates(Mutex::new(Vec::new())));
    let server_clone = server.clone();
    let client = attach(updates, move |events| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let srv_peer = Peer::connect_framed(br, bw, server_clone.clone(), Framing::ContentLength);
        let _ = server_clone.peer.set(srv_peer);
        Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
    })
    .unwrap();
    let _: Value = client.request("initialize", json!({}), None).await.unwrap();
    let meta = json!({
        "openidea": {
            "memory": {
                "autoMemory": "readOnly",
                "copilotExcludeStoreMemory": true,
                "copilotDisableCustomInstructions": true,
                "copilotSystemMessage": "## Memory (shared)\nRun targeted tests."
            }
        }
    });
    let _: Value =
        client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [], "_meta": meta }), None).await.unwrap();
    let _: Value = client
        .request(
            "session/load",
            json!({ "sessionId": "cop-sess-1", "cwd": "/tmp", "mcpServers": [], "_meta": meta }),
            None,
        )
        .await
        .unwrap();

    let calls = server.calls.lock();
    for method in ["session.create", "session.resume"] {
        let params = calls.iter().find_map(|(m, p)| (m == method).then_some(p)).expect(method);
        assert_eq!(params["excludedTools"], json!(["store_memory"]), "{method}: {params}");
        assert_eq!(params["customInstructions"], json!(false), "{method}: {params}");
        assert_eq!(
            params["systemMessage"],
            json!({ "mode": "append", "content": "## Memory (shared)\nRun targeted tests." }),
            "{method}: {params}"
        );
    }
}
