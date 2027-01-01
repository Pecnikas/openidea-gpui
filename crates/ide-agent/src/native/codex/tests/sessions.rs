use super::{
    Client, Scenario, Transcript, load, plain_session, play, replay, replay_transcript, request, result, sent, text,
    until,
};
use crate::acp::AUTH_REQUIRED;
use crate::model::entry::AgentEntry;
use crate::model::task::AgentToolStatus;
use crate::native::codex::discover::builtin_commands;
use crate::native::codex::translate::{MODE, mcp_config, mcp_config_with_external, skill_commands};
use crate::native::codex::{apply_thread_config, attach, from_codex};
use ide_jsonrpc::{Framing, Handler, Peer, RpcError, codes};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn configuration_warnings_before_a_session_and_runtime_warnings_reach_the_client() {
    let mut transcript = load(Scenario::Simple.file());
    transcript.frames.insert(
        0,
        (
            false,
            json!({"method": "configWarning", "params": {
                "summary": "Project-local config is disabled until the project is trusted.",
                "details": "Update the project's trust setting.", "path": "/work/.codex/config.toml"
            }}),
        ),
    );
    let at = transcript.frames.iter().position(|(out, f)| *out && f["method"] == "turn/start").unwrap();
    transcript
        .frames
        .insert(at, (false, json!({"method": "warning", "params": {"message": "MCP server unavailable"}})));
    let (results, client, frames, _, _codex) = replay_transcript(Scenario::Simple, transcript).await;
    assert!(result(&results, "new").is_ok());
    assert_eq!(
        *client.warnings.lock(),
        [
            json!({"message": "Project-local config is disabled until the project is trusted.\n\nUpdate the project's trust setting.\n\n/work/.codex/config.toml"}),
            json!({"message": "MCP server unavailable"}),
        ]
    );
    assert!(sent(&frames, "config/value/write").is_empty());
    assert!(sent(&frames, "config/batchWrite").is_empty());
}

struct TrustServer {
    cwd: String,
    disabled: bool,
    other_project: bool,
    write_error: bool,
    overridden: bool,
    calls: Mutex<Vec<(String, Value)>>,
}

impl Handler for TrustServer {
    fn on_notification(&self, _: &str, _: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        self.calls.lock().push((method.to_owned(), params));
        match method {
            "initialize" => Ok(json!({})),
            "model/list" => Ok(json!({"data": []})),
            "config/read" => {
                let cwd =
                    if self.other_project { Path::new(&self.cwd).join("other") } else { PathBuf::from(&self.cwd) };
                Ok(json!({"layers": [
                    {"name": {"type": "user", "profile": null}, "version": "original"},
                    {"name": {"type": "project", "dotCodexFolder": cwd.join(".codex")},
                        "disabledReason": self.disabled.then_some("Project config is disabled until trusted.")}
                ]}))
            }
            "config/value/write" if self.write_error => Err((-32001, "Config changed concurrently".into())),
            "config/value/write" => Ok(json!({"status": if self.overridden {"okOverridden"} else {"ok"}})),
            "thread/start" | "thread/resume" | "thread/fork" => {
                Ok(json!({"thread": {"id": "s", "turns": []}, "cwd": self.cwd}))
            }
            "skills/list" => Ok(json!({"data": []})),
            _ => Err((codes::METHOD_NOT_FOUND, method.to_owned())),
        }
    }
}

/// Forks a thread holding two finished turns and one cut off by the fork.
#[derive(Default)]
struct ForkServer {
    calls: Mutex<Vec<(String, Value)>>,
}

impl Handler for ForkServer {
    fn on_notification(&self, _: &str, _: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        self.calls.lock().push((method.to_owned(), params));
        match method {
            "initialize" | "thread/rollback" => Ok(json!({})),
            "model/list" | "skills/list" => Ok(json!({"data": []})),
            "config/read" => Ok(json!({"layers": []})),
            "thread/fork" => Ok(json!({"thread": {"id": "copy", "turns": [
                {"id": "t1", "status": "completed"},
                {"id": "t2", "status": "completed"},
                {"id": "t3", "status": "interrupted"},
            ]}})),
            _ => Err((codes::METHOD_NOT_FOUND, method.to_owned())),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn fork_keeps_the_asked_turns_of_what_the_fork_holds() {
    for (turns, rolled_back, kept) in [(Some(2), Some(1), Some(2)), (Some(3), None, Some(3)), (Some(4), None, None)] {
        let server = Arc::new(ForkServer::default());
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (read, write) = tokio::io::split(theirs);
        let native = Peer::connect_framed(read, write, server.clone(), Framing::Lines);
        let acp = attach(Arc::new(Client::default()), |events| {
            let (read, write) = tokio::io::split(ours);
            Ok(Peer::connect_framed(read, write, events, Framing::Lines))
        })
        .unwrap();
        request(&acp, "initialize", json!({})).await.unwrap();
        let params = json!({"cwd": "/tmp", "sessionId": "source", "mcpServers": [],
            "_meta": {"openidea": {"forkTurns": turns}}});
        let reply = request(&acp, "session/fork", params).await.unwrap();
        assert_eq!(reply["sessionId"], "copy");
        assert_eq!(reply.pointer("/_meta/openidea/forkTurns").and_then(Value::as_u64), kept);
        let rollbacks: Vec<Value> =
            server.calls.lock().iter().filter(|(m, _)| m == "thread/rollback").map(|(_, p)| p.clone()).collect();
        assert_eq!(
            rollbacks,
            rolled_back.map(|n| json!({"threadId": "copy", "numTurns": n})).into_iter().collect::<Vec<_>>()
        );
        acp.kill();
        native.kill();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn project_trust_is_confirmed_before_new_resumed_and_forked_sessions() {
    for method in ["session/new", "session/load", "session/fork"] {
        for (answer, disabled, other_project, write_error, overridden) in [
            (Some("codex-trust-project"), true, false, false, false),
            (Some("codex-keep-untrusted"), true, false, false, false),
            (None, true, false, false, false),
            (Some("codex-trust-project"), false, false, false, false),
            (Some("codex-trust-project"), true, true, false, false),
            (Some("codex-trust-project"), true, false, true, false),
            (Some("codex-trust-project"), true, false, false, true),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let cwd = tmp.path().join("project.with.dots-项目").to_string_lossy().into_owned();
            let server = Arc::new(TrustServer {
                cwd: cwd.clone(),
                disabled,
                other_project,
                write_error,
                overridden,
                calls: Mutex::default(),
            });
            let client = Arc::new(Client::default());
            client.answers.lock().push_back(answer);
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            let (read, write) = tokio::io::split(theirs);
            let native = Peer::connect_framed(read, write, server.clone(), Framing::Lines);
            let acp = attach(client.clone(), |events| {
                let (read, write) = tokio::io::split(ours);
                Ok(Peer::connect_framed(read, write, events, Framing::Lines))
            })
            .unwrap();
            request(&acp, "initialize", json!({})).await.unwrap();
            let params = json!({"cwd": cwd, "sessionId": "source", "mcpServers": []});
            request(&acp, method, params.clone()).await.unwrap();
            // The same connection must not ask repeatedly after a decline.
            request(&acp, method, params).await.unwrap();
            let approved = answer == Some("codex-trust-project") && disabled && !other_project;
            {
                let asked = client.asked.lock();
                assert_eq!(asked.len(), usize::from(disabled && !other_project));
                if let Some(permission) = asked.first() {
                    assert!(permission["toolCall"]["title"].as_str().unwrap().contains(&cwd));
                    assert_eq!(
                        permission["toolCall"]["kind"], "edit",
                        "side conversations must deny persistent trust changes"
                    );
                    assert_eq!(
                        permission["options"][0]["kind"], "allow_always",
                        "task bypass must not grant permanent trust"
                    );
                }
                let calls = server.calls.lock();
                let writes: Vec<_> = calls.iter().filter(|(m, _)| m == "config/value/write").collect();
                assert_eq!(writes.len(), usize::from(approved));
                if let Some((_, write)) = writes.first() {
                    assert_eq!(
                        *write,
                        json!({"keyPath": format!("projects.{}.trust_level", json!(cwd)), "value": "trusted", "mergeStrategy": "replace", "expectedVersion": "original"})
                    );
                    let written = calls.iter().position(|(m, _)| m == "config/value/write").unwrap();
                    let started = calls.iter().position(|(m, _)| m.starts_with("thread/")).unwrap();
                    assert!(written < started, "the session must load config after the write");
                }
            }
            // Drain notifications sent before the last response.
            tokio::time::sleep(Duration::from_millis(20)).await;
            if approved && (write_error || overridden) {
                assert!(!client.warnings.lock().is_empty());
            }
            acp.kill();
            native.kill();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auth_failure_names_auth() {
    let (results, _client, frames, _) = replay(Scenario::AuthFailure).await;
    let init = result(&results, "initialize").as_ref().unwrap();
    assert_eq!(init["agentCapabilities"]["loadSession"], true);
    assert_eq!(
        init["agentCapabilities"]["_meta"]["openidea"],
        json!({"rollback": true, "steer": true, "backgroundTasks": true})
    );
    assert!(init["agentCapabilities"]["sessionCapabilities"]["fork"].is_object());
    let new = result(&results, "new").as_ref().unwrap();
    let categories: Vec<&str> =
        new["configOptions"].as_array().unwrap().iter().map(|o| o["category"].as_str().unwrap()).collect();
    // The model the user's codex config names; codex doesn't list it, so its efforts are unknown.
    assert_eq!(categories, ["model", "mode", "collaboration_mode"]);
    let model = new["configOptions"][0]["currentValue"].as_str().unwrap();
    assert_eq!(model, "gpt-6-luna");
    assert!(new["configOptions"][0]["options"].as_array().unwrap().iter().any(|o| o["value"] == model));

    match result(&results, "prompt") {
        Err(RpcError::Server { code, message, .. }) => {
            assert_eq!(*code, AUTH_REQUIRED);
            assert!(message.to_lowercase().contains("auth"), "{message}");
        }
        r => panic!("expected an auth failure, got {r:?}"),
    }
    let start = sent(&frames, "turn/start")[0];
    assert_eq!(start["params"]["model"], model);
    assert!(start["params"]["approvalPolicy"].is_string() && start["params"]["sandboxPolicy"].is_object());
    assert_eq!(start["params"]["input"], json!([{"type": "text", "text": "Reply with the single word: hi"}]));
    assert!(start.get("jsonrpc").is_some(), "codex accepts the jsonrpc field");
}

#[test]
fn request_errors_classify_authentication_without_matching_author_or_protocol_errors() {
    for (code, message, expected) in [
        (codes::INTERNAL_ERROR, "Missing author field", codes::INTERNAL_ERROR),
        (codes::INTERNAL_ERROR, "Unknown authority", codes::INTERNAL_ERROR),
        (codes::INTERNAL_ERROR, "Authentication failed: expired token", AUTH_REQUIRED),
        (codes::INTERNAL_ERROR, "Unauthorized", AUTH_REQUIRED),
        (codes::METHOD_NOT_FOUND, "authentication method not found", codes::METHOD_NOT_FOUND),
        (AUTH_REQUIRED, "Account is not eligible", AUTH_REQUIRED),
    ] {
        let response = from_codex(RpcError::Server { code, message: message.into(), data: Some(json!({"detail": 1})) });
        assert_eq!(response.code, expected, "{message}");
        assert_eq!(response.message, message);
        assert_eq!(response.data, Some(json!({"detail": 1})));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_sent_right_after_the_prompt_interrupts_the_turn() {
    let (results, _client, frames, _) = replay(Scenario::Interrupt).await;
    let options = result(&results, "mode").as_ref().unwrap()["configOptions"].as_array().unwrap().clone();
    assert_eq!(options.iter().find(|o| o["id"] == MODE).unwrap()["currentValue"], "read-only");
    assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({"stopReason": "cancelled"}));
    let start = sent(&frames, "turn/start")[0];
    assert_eq!(
        (start["params"]["approvalPolicy"].as_str(), &start["params"]["sandboxPolicy"]),
        (Some("on-request"), &json!({"type": "readOnly"}))
    );
    let interrupt = sent(&frames, "turn/interrupt");
    assert_eq!(interrupt.len(), 1);
    assert!(interrupt[0]["params"]["turnId"].as_str().is_some_and(|t| !t.is_empty()));
}

#[tokio::test(flavor = "multi_thread")]
async fn configured_http_mcp_server_reaches_codex_thread_config() {
    let (results, _, _, _) = replay(Scenario::Simple).await;
    let init = crate::acp::Negotiated::from_initialize(result(&results, "initialize").as_ref().unwrap());
    let server = ide_core::settings::AgentMcpServer {
        transport: ide_core::settings::McpTransport::Http,
        url: Some("https://example.com/mcp".into()),
        headers: [("X-Project".into(), "demo".into())].into(),
        agents: vec!["codex".into()],
        ..Default::default()
    };
    let configured =
        crate::extensions::mcp::servers_from_settings(&[("docs".into(), server)].into(), &Default::default());
    let servers = crate::extensions::mcp::acp_mcp_servers(&configured, "codex", &init, &Default::default());
    assert_eq!(
        mcp_config_with_external(&json!({"mcpServers": servers}), &Default::default()),
        Some(
            json!({"mcp_servers": {"docs": {"url": "https://example.com/mcp", "http_headers": {"X-Project": "demo"}}}})
        )
    );
}

#[test]
fn session_mcp_servers_become_thread_configuration() {
    assert!(mcp_config(&json!({"mcpServers":[]})).is_none());
    assert_eq!(
        mcp_config(&json!({"mcpServers":[{"name":"OpenIDEA","command":"/app/openidea",
        "args":["--mcp-stdio","--project","/project"],"env":[{"name":"K","value":"V"}]}]})),
        Some(
            json!({"mcp_servers":{"OpenIDEA":{"command":"/app/openidea","args":["--mcp-stdio","--project","/project"],"env":{"K":"V"}}}})
        )
    );
    let external = std::collections::BTreeSet::from(["linear".to_owned()]);
    assert_eq!(
        crate::native::codex::translate::mcp_config_with_external(
            &json!({
                "mcpServers": [],
                "_meta": { "openidea": { "mcpServersOff": ["linear", "not-in-codex"] } }
            }),
            &external,
        ),
        Some(json!({ "mcp_servers": { "linear": { "enabled": false } } }))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn skills_are_listed_for_sessions_and_refreshed_on_change() {
    for (method, native) in
        [("session/new", "thread/start"), ("session/load", "thread/resume"), ("session/fork", "thread/fork")]
    {
        for initial in [
            json!({"result": {"data": [{"cwd": "/work", "errors": [], "skills": [
                {"name": "review", "enabled": true, "description": "Review", "path": "/work/SKILL.md", "scope": "repo"}
            ]}]}}),
            json!({"error": {"code": -32601, "message": "unsupported"}}),
            json!({"result": {}}),
        ] {
            let listed = initial.pointer("/result/data").is_some();
            let mut initial = initial;
            initial["id"] = json!(4);
            let transcript = Transcript {
                meta: Value::Null,
                frames: vec![
                    (true, json!({"id": 1, "method": "initialize"})),
                    (false, json!({"id": 1, "result": {}})),
                    (true, json!({"method": "initialized"})),
                    (true, json!({"id": 2, "method": "model/list"})),
                    (false, json!({"id": 2, "result": {"data": []}})),
                    (true, json!({"id": 3, "method": native})),
                    (
                        false,
                        json!({"id": 3, "result": {"thread": {"id": "s", "cwd": "/work", "turns": []}, "cwd": "/work"}}),
                    ),
                    (true, json!({"id": 4, "method": "skills/list"})),
                    (false, initial),
                    (true, json!({"id": 5, "method": "turn/start"})),
                    (false, json!({"id": 5, "error": {"code": -32602, "message": "no model in this test"}})),
                    (false, json!({"method": "skills/changed", "params": {}})),
                    (true, json!({"id": 6, "method": "skills/list"})),
                    (false, json!({"id": 6, "result": {"data": [{"cwd": "/work", "skills": [], "errors": []}]}})),
                    (false, json!({"method": "skills/changed", "params": {}})),
                    (true, json!({"id": 7, "method": "skills/list"})),
                    (false, json!({"id": 7, "error": {"code": -32603, "message": "listing failed"}})),
                    (false, json!({"method": "skills/changed", "params": {}})),
                    (true, json!({"id": 8, "method": "skills/list"})),
                    (false, json!({"id": 8, "result": {"data": []}})),
                ],
            };
            let (ours, theirs) = tokio::io::duplex(1 << 16);
            let client = Arc::new(Client::default());
            let acp = attach(client.clone(), |events| {
                let (read, write) = tokio::io::split(ours);
                Ok(Peer::connect_framed(read, write, events, Framing::Lines))
            })
            .unwrap();
            let (read, write) = tokio::io::split(theirs);
            let player = tokio::spawn(async move { play(&transcript, read, write).await });
            request(&acp, "initialize", json!({})).await.unwrap();
            request(&acp, method, json!({"sessionId": "s", "cwd": "/work"})).await.unwrap();
            let initial_updates = client.of("s");
            assert_eq!(initial_updates.len(), usize::from(listed), "{method}");
            if listed {
                assert_eq!(initial_updates[0]["availableCommands"][0]["name"], "$review");
                assert_eq!(initial_updates[0]["availableCommands"][0]["source"], "skill");
            }
            assert!(
                request(&acp, "session/prompt", json!({"sessionId": "s", "prompt": text("/$review check this")}))
                    .await
                    .is_err()
            );
            let (frames, _read, _write) = player.await.unwrap();
            for frame in sent(&frames, "skills/list") {
                assert_eq!(frame["params"], json!({"cwds": ["/work"]}));
            }
            assert_eq!(
                sent(&frames, "turn/start")[0]["params"]["input"],
                json!([{"type": "text", "text": "/$review check this"}])
            );
            tokio::time::timeout(Duration::from_secs(5), async {
                while client.of("s").len() < usize::from(listed) + 2 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let updates = client.of("s");
            assert_eq!(updates.len(), usize::from(listed) + 2);
            assert_eq!(updates.last().unwrap()["availableCommands"], json!([]));
            acp.kill();
        }
    }
}

#[test]
fn skills_become_commands_with_their_invocation_names() {
    let update = skill_commands(&json!({"data": [{"skills": [
        {"name": "review", "enabled": true, "description": "Long", "shortDescription": "Short"},
        {"name": "review", "enabled": true, "description": "Duplicate"},
        {"name": "hidden", "enabled": false, "description": "Disabled"},
        {"name": "modern", "enabled": true, "description": "Long", "interface": {"shortDescription": "Modern"}},
        {"name": "full", "enabled": true, "description": "Full description"},
        {"name": "", "enabled": true}, {"description": "No name"}
    ]}]}))
    .unwrap();
    assert_eq!(
        update,
        json!({"sessionUpdate": "available_commands_update", "availableCommands": [
            {"name": "$review", "description": "Short", "source": "skill", "input": null},
            {"name": "$modern", "description": "Modern", "source": "skill", "input": null},
            {"name": "$full", "description": "Full description", "source": "skill", "input": null}
        ]})
    );
    let commands = crate::task::config::commands_of(&update, "codex");
    assert!(commands.iter().all(|c| c.source == crate::AgentCommandSource::Skill));
    assert_eq!(commands[0].name, "$review");
    let builtins = builtin_commands();
    let goal = builtins.iter().find(|c| c.name == "goal").unwrap();
    assert_eq!(goal.choices.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["clear", "pause", "resume"]);
    let memories = builtins.iter().find(|c| c.name == "memories").unwrap();
    assert_eq!(memories.choices.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["show", "on", "off", "reset"]);
    let mcp = builtins.iter().find(|c| c.name == "mcp").unwrap();
    assert_eq!(mcp.choices.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["reconnect"]);
    assert!(skill_commands(&json!({"data": []})).unwrap()["availableCommands"].as_array().unwrap().is_empty());
    assert!(skill_commands(&json!({})).is_none());
}

#[test]
fn workspace_roots_join_the_thread_roots() {
    let params = json!({ "cwd": "/w/api", "mcpServers": [], "additionalDirectories": ["/w/web"] });
    let mut request = json!({});
    apply_thread_config(&params, &mut request);
    assert_eq!(request["runtimeWorkspaceRoots"], json!(["/w/api", "/w/web"]));
    let mut request = json!({});
    apply_thread_config(&json!({ "cwd": "/w/api", "mcpServers": [] }), &mut request);
    assert!(request.get("runtimeWorkspaceRoots").is_none());

    let mut mem_req = json!({});
    apply_thread_config(
        &json!({
            "cwd": "/w/api",
            "mcpServers": [],
            "_meta": {
                "openidea": {
                    "skills": { "codexOff": [["noisy", "/repo/.agents/skills/noisy/SKILL.md"]] },
                    "memory": {
                        "codexUseMemories": true,
                        "codexGenerateMemories": false,
                        "codexDeveloperInstructions": "## Memory (style)\nUse targeted selectors."
                    }
                }
            }
        }),
        &mut mem_req,
    );
    assert_eq!(mem_req["config"]["memories"], json!({ "use_memories": true, "generate_memories": false }));
    assert_eq!(mem_req["config"]["developer_instructions"], "## Memory (style)\nUse targeted selectors.");
    assert_eq!(mem_req["config"]["skills"]["config"][0]["enabled"], false);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ephemeral_session_starts_an_ephemeral_thread() {
    for ephemeral in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().to_string_lossy().into_owned();
        let server = Arc::new(TrustServer {
            cwd: cwd.clone(),
            disabled: false,
            other_project: false,
            write_error: false,
            overridden: false,
            calls: Mutex::default(),
        });
        let client = Arc::new(Client::default());
        let (ours, theirs) = tokio::io::duplex(1 << 16);
        let (read, write) = tokio::io::split(theirs);
        let native = Peer::connect_framed(read, write, server.clone(), Framing::Lines);
        let acp = attach(client.clone(), |events| {
            let (read, write) = tokio::io::split(ours);
            Ok(Peer::connect_framed(read, write, events, Framing::Lines))
        })
        .unwrap();
        request(&acp, "initialize", json!({})).await.unwrap();
        let mut params = json!({"cwd": cwd, "mcpServers": []});
        if ephemeral {
            params["_meta"] = json!({"openidea": {"ephemeral": true}});
        }
        request(&acp, "session/new", params).await.unwrap();
        let calls = server.calls.lock();
        let (_, start) = calls.iter().find(|(m, _)| m == "thread/start").unwrap();
        assert_eq!(start.get("ephemeral"), ephemeral.then_some(&Value::Bool(true)), "{start}");
        drop(calls);
        acp.kill();
        native.kill();
    }
}

/// How a compaction's row ends when its item completes, and when its turn ends without that.
#[tokio::test(flavor = "multi_thread")]
async fn a_compaction_ends_with_its_item_or_its_turn() {
    let failed = json!({"id": "t1", "status": "failed", "error": {"message": "Stream disconnected"}});
    for (completes, turn, expected) in [
        (true, json!({"id": "t1", "status": "completed"}), (AgentToolStatus::Completed, false, None)),
        (false, json!({"id": "t1", "status": "completed"}), (AgentToolStatus::Completed, false, None)),
        (false, json!({"id": "t1", "status": "interrupted"}), (AgentToolStatus::Failed, true, None)),
        (false, failed, (AgentToolStatus::Failed, false, Some("Stream disconnected".to_owned()))),
    ] {
        let client = Arc::new(Client::default());
        let (native, acp) = plain_session(client.clone()).await;
        let item = json!({"threadId": "s", "turnId": "t1", "item": {"type": "contextCompaction", "id": "k"}});
        native.notify("item/started", item.clone()).unwrap();
        if completes {
            native.notify("item/completed", item).unwrap();
        }
        native.notify("turn/completed", json!({"threadId": "s", "turn": turn})).unwrap();
        until("the compaction to end", || client.of("s").iter().any(|u| u["sessionUpdate"] == "tool_call_update"))
            .await;
        let mut timeline = crate::conversation::timeline::Timeline::default();
        client.of("s").iter().for_each(|u| drop(timeline.apply(u)));
        let [AgentEntry::Tool { status, output, compaction: Some(c), started_ms, ended_ms, .. }] =
            &timeline.entries[..]
        else {
            panic!("{:?}", timeline.entries)
        };
        assert_eq!((*status, c.stopped, output.clone()), expected, "{turn}");
        assert!(started_ms.is_some() && ended_ms.is_some());
        acp.kill();
        native.kill();
    }
}
