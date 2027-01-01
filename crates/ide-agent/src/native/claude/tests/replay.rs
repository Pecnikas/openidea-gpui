use super::{Frame, Harness, Replay, load_fixture, replay, replay_cli, replay_frames};
use crate::native::claude::cli::{Cli, Launch, OnStderr};
use crate::native::claude::{cli, history};
use crate::security;
use ide_jsonrpc::RpcError;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn replay_simple() {
    let r = replay("simple").await;
    assert_eq!(r.stop("prompt"), "end_turn");
    assert!(r.h.text(&r.session, "agent_message_chunk").to_lowercase().contains("hello there"));
    // Streamed as it came, and not again from the whole message.
    assert!(
        r.h.updates(&r.session, "agent_message_chunk").len() > 1
            || r.h.text(&r.session, "agent_message_chunk").len() < 20
    );
    let usage = r.h.updates(&r.session, "usage_update");
    assert!(usage.last().is_some_and(|u| u["used"].as_u64() > Some(0) && u["size"].as_u64() > Some(0)), "{usage:?}");
    let commands = r.h.updates(&r.session, "available_commands_update");
    assert!(commands.iter().any(|c| c["availableCommands"].as_array().is_some_and(|a| !a.is_empty())));
    // The process ran as the Agent SDK runs it, with the session's id.
    let args = r.cli.launched.lock()[0].clone();
    assert!(args.windows(2).any(|w| w == ["--session-id", r.session.as_str()]), "{args:?}");
    assert!(args.contains(&"--permission-prompt-tool".to_owned()));
    assert!(!args.contains(&"--no-session-persistence".to_owned()));
    let user = r.sent(0).into_iter().find(|m| m["type"] == "user").unwrap();
    assert_eq!(user["message"]["content"][0]["text"], "Reply with exactly: hello there");
}

/// The app closing the connection (an idle task released, archived or deleted) stops the
/// CLI processes of its sessions, idle ones included.
#[tokio::test(flavor = "multi_thread")]
async fn closing_the_connection_stops_the_processes() {
    let r = replay("simple").await;
    assert!(r.cli.kills.lock().iter().all(|k| !k.is_cancelled()));
    r.h.client.kill();
    let kills = r.cli.kills.lock().clone();
    tokio::time::timeout(Duration::from_secs(5), async {
        for k in kills {
            k.cancelled().await;
        }
    })
    .await
    .expect("every process was stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_without_a_title_get_one_generated() {
    let mut processes = load_fixture("simple");
    processes[0].extend([
        Frame::Shim(json!({"type": "control_request", "request_id": "req_3",
            "request": {"subtype": "generate_session_title"}})),
        Frame::Cli(json!({"type": "control_response",
            "response": {"subtype": "success", "request_id": "req_3", "response": {"title": "Say hello"}}})),
    ]);
    let cli = replay_cli(processes);
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cwd_path = std::fs::canonicalize(cwd.path()).unwrap();
    let h = Harness::connect(
        cli.clone(),
        config.path().into(),
        config.path().join("pending"),
        cwd_path.clone(),
        Vec::new(),
    )
    .await;
    let session = h.new_session().await;
    // The transcript Claude Code writes, without the title it gives sessions in a terminal.
    let dir = config.path().join("projects").join(history::escape(&cwd_path));
    std::fs::create_dir_all(&dir).unwrap();
    let prompt = json!({"type": "user", "uuid": "u1", "parentUuid": null,
        "message": {"role": "user", "content": "Reply with exactly: hello there"}});
    std::fs::write(dir.join(format!("{session}.jsonl")), format!("{prompt}\n")).unwrap();

    h.prompt(&session, "Reply with exactly: hello there").await.unwrap();
    let mut titles = Vec::new();
    for _ in 0..100 {
        titles = h.updates(&session, "session_info_update");
        if !titles.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(cli.errors.lock().is_empty(), "{:?}", cli.errors.lock());
    assert_eq!(titles.iter().map(|t| t["title"].clone()).collect::<Vec<_>>(), [json!("Say hello")]);
    let sent = cli.sent.lock()[0].clone();
    let request =
        sent.iter().find(|m| m.pointer("/request/subtype") == Some(&json!("generate_session_title"))).unwrap();
    assert_eq!(request["request"]["description"], "Reply with exactly: hello there");
    assert_eq!(request["request"]["persist"], true);
}

/// The summary Claude Code writes after a compaction is a `user` entry the user never typed.
#[tokio::test(flavor = "multi_thread")]
async fn a_loaded_session_hides_its_compaction_summary() {
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cwd_path = std::fs::canonicalize(cwd.path()).unwrap();
    let id = "11111111-1111-4111-8111-111111111111";
    let dir = config.path().join("projects").join(history::escape(&cwd_path));
    std::fs::create_dir_all(&dir).unwrap();
    let lines = [
        json!({"type": "system", "subtype": "compact_boundary", "uuid": "b1", "parentUuid": null, "content": "Conversation compacted"}),
        json!({"type": "user", "uuid": "s1", "parentUuid": "b1", "isCompactSummary": true, "isVisibleInTranscriptOnly": true,
            "message": {"role": "user", "content": "This session is being continued from a previous conversation."}}),
        json!({"type": "user", "uuid": "u1", "parentUuid": "s1", "message": {"role": "user", "content": "after"}}),
    ];
    std::fs::write(dir.join(format!("{id}.jsonl")), lines.map(|l| l.to_string()).join("\n")).unwrap();
    let h = Harness::connect(
        replay_cli(load_fixture("simple")),
        config.path().into(),
        config.path().join("pending"),
        cwd_path.clone(),
        Vec::new(),
    )
    .await;
    let load = json!({ "sessionId": id, "cwd": cwd_path, "mcpServers": [] });
    let _: Result<Value, _> = h.client.request("session/load", load, None).await;
    let shown: Vec<Value> = h.updates(id, "user_message_chunk").iter().map(|u| u["content"]["text"].clone()).collect();
    assert_eq!(shown, [json!("after")]);
}

/// A compaction that doesn't report what the context holds now (no `post_tokens`): the
/// driver asks Claude Code, and the meter shows that instead of the count from before.
#[tokio::test(flavor = "multi_thread")]
async fn a_compaction_without_its_token_count_reads_the_context_usage() {
    let mut processes = load_fixture("simple");
    processes[0].extend([
        Frame::Cli(json!({"type": "system", "subtype": "compact_boundary",
            "compact_metadata": {"trigger": "manual", "pre_tokens": 120000}})),
        Frame::Shim(json!({"type": "control_request", "request_id": "req_3",
            "request": {"subtype": "get_context_usage"}})),
        Frame::Cli(json!({"type": "control_response", "response": {"subtype": "success", "request_id": "req_3",
            "response": {"categories": [], "totalTokens": 4200, "maxTokens": 200000, "model": "claude"}}})),
    ]);
    let cli = replay_cli(processes);
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cwd_path = std::fs::canonicalize(cwd.path()).unwrap();
    let h =
        Harness::connect(cli.clone(), config.path().into(), config.path().join("pending"), cwd_path, Vec::new()).await;
    let session = h.new_session().await;
    h.prompt(&session, "Reply with exactly: hello there").await.unwrap();
    // The meter and the compaction's row learn it in two updates.
    let (mut usage, mut row) = (Vec::new(), None);
    for _ in 0..500 {
        usage = h.updates(&session, "usage_update");
        row = h.updates(&session, "tool_call_update").pop();
        if usage.last().is_some_and(|u| u["used"] == 4200) && row.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(cli.errors.lock().is_empty(), "{:?}", cli.errors.lock());
    assert_eq!(usage.last().map(|u| (u["used"].clone(), u["size"].clone())), Some((json!(4200), json!(200000))));
    let row = row.expect("the compaction's row");
    assert_eq!(row["_meta"]["openidea"]["compaction"]["postTokens"], 4200);
}

/// A reloaded session shows the compaction its transcript records, once.
#[tokio::test(flavor = "multi_thread")]
async fn a_loaded_session_shows_its_compaction() {
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cwd_path = std::fs::canonicalize(cwd.path()).unwrap();
    let id = "11111111-1111-4111-8111-111111111111";
    let dir = config.path().join("projects").join(history::escape(&cwd_path));
    std::fs::create_dir_all(&dir).unwrap();
    let lines = [
        json!({"type": "user", "uuid": "u0", "parentUuid": null, "message": {"role": "user", "content": "before"}}),
        json!({"type": "system", "subtype": "compact_boundary", "uuid": "b1", "parentUuid": null, "logicalParentUuid": "u0",
            "content": "Conversation compacted", "level": "info",
            "compactMetadata": {"trigger": "auto", "preTokens": 120000, "postTokens": 32000, "durationMs": 14000}}),
        json!({"type": "user", "uuid": "u1", "parentUuid": "b1", "message": {"role": "user", "content": "after"}}),
    ];
    std::fs::write(dir.join(format!("{id}.jsonl")), lines.map(|l| l.to_string()).join("\n")).unwrap();
    let h = Harness::connect(
        replay_cli(load_fixture("simple")),
        config.path().into(),
        config.path().join("pending"),
        cwd_path.clone(),
        Vec::new(),
    )
    .await;
    let load = json!({ "sessionId": id, "cwd": cwd_path, "mcpServers": [] });
    let _: Result<Value, _> = h.client.request("session/load", load, None).await;
    let rows = h.updates(id, "tool_call");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0]["toolCallId"].as_str(), rows[0]["status"].as_str()),
        (Some("compaction:b1"), Some("completed"))
    );
    assert_eq!(
        rows[0]["_meta"]["openidea"]["compaction"],
        json!({"preTokens": 120000, "postTokens": 32000, "durationMs": 14000})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn replay_multi_turn() {
    let r = replay("multi_turn").await;
    assert_eq!((r.stop("first"), r.stop("second")), ("end_turn".into(), "end_turn".into()));
    assert!(r.h.text(&r.session, "agent_message_chunk").contains("PEACH"));
}

/// A session's ultracode switch, as the recorded CLI reports it: listed because the CLI offers
/// it, turned on and off with `apply_flag_settings`, and left as it was when the CLI refuses.
#[tokio::test(flavor = "multi_thread")]
async fn the_ultracode_switch_follows_the_cli() {
    // The recorded start of a session, then the switch turned on, refused, an effort change,
    // and the switch turned off.
    let mut process = load_fixture("simple").remove(0);
    process.truncate(5);
    let request = |id: &str, settings: Value| {
        Frame::Shim(json!({"type": "control_request", "request_id": id,
            "request": {"subtype": "apply_flag_settings", "settings": settings}}))
    };
    let answer = |id: &str| {
        Frame::Cli(
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {}}}),
        )
    };
    process.extend([
        request("req_3", json!({ "ultracode": true })),
        answer("req_3"),
        request("req_4", json!({ "ultracode": false })),
        Frame::Cli(json!({"type": "control_response", "response": {
            "subtype": "error", "request_id": "req_4", "error": "ultracode is not available for this session"}})),
        request("req_5", json!({ "effortLevel": "high" })),
        answer("req_5"),
        request("req_6", json!({ "ultracode": false })),
        answer("req_6"),
    ]);
    let cli = Arc::new(Replay {
        processes: Mutex::new(VecDeque::from([process])),
        sent: Arc::default(),
        launched: Mutex::default(),
        errors: Arc::default(),
        kills: Mutex::default(),
    });
    let (dir, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let h = Harness::connect(cli.clone(), dir.path().into(), dir.path().join("p"), cwd.path().into(), Vec::new()).await;
    let r = h.request("session/new", json!({ "cwd": h.cwd, "mcpServers": [] })).await.unwrap();
    let session = r["sessionId"].as_str().unwrap().to_owned();
    let switch = |r: &Value| {
        r["configOptions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|o| o["id"] == "ultracode")
            .map(|o| o["currentValue"].clone())
    };
    assert_eq!(switch(&r), Some(json!(false)), "{r}");

    // The IDE sends a boolean option's value as a JSON bool.
    let set = |config_id: &'static str, value: Value| {
        let session = session.clone();
        let h = &h;
        async move {
            h.request(
                "session/set_config_option",
                json!({ "sessionId": session, "configId": config_id, "value": value }),
            )
            .await
        }
    };
    let r = set("ultracode", json!(true)).await.unwrap();
    assert_eq!(switch(&r), Some(json!(true)));

    // Refused by the CLI: an error, and the switch keeps its state.
    let refused = set("ultracode", json!(false)).await;
    assert!(
        matches!(&refused, Err(RpcError::Server { message, .. }) if message.contains("not available")),
        "{refused:?}"
    );
    let r = set("effort", json!("high")).await.unwrap();
    assert_eq!(switch(&r), Some(json!(true)));

    let r = set("ultracode", json!(false)).await.unwrap();
    assert_eq!(switch(&r), Some(json!(false)));
    assert!(cli.errors.lock().is_empty(), "{:?}", cli.errors.lock());
    // What reached the CLI, in order: a JSON bool for the switch, as for the effort level.
    let sent: Vec<(String, Value)> = cli.sent.lock()[0]
        .iter()
        .skip(2)
        .map(|m| (m["request_id"].as_str().unwrap().to_owned(), m["request"]["settings"].clone()))
        .collect();
    assert_eq!(
        sent,
        [
            ("req_3".into(), json!({ "ultracode": true })),
            ("req_4".into(), json!({ "ultracode": false })),
            ("req_5".into(), json!({ "effortLevel": "high" })),
            ("req_6".into(), json!({ "ultracode": false })),
        ]
    );
}

/// Claude Code answers for a model it doesn't list: it runs and stays listed, or its refusal is
/// returned and the session keeps the model it had.
#[tokio::test(flavor = "multi_thread")]
async fn a_model_claude_code_does_not_list_is_sent_as_typed() {
    let mut process = load_fixture("simple").remove(0);
    process.truncate(5);
    let request = |id: &str, model: &str| {
        Frame::Shim(json!({"type": "control_request", "request_id": id,
            "request": {"subtype": "set_model", "model": model}}))
    };
    process.extend([
        request("req_3", "relay/glm-6"),
        Frame::Cli(json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": "req_3", "response": {}}})),
        request("req_4", "typo"),
        Frame::Cli(json!({"type": "control_response", "response": {
            "subtype": "error", "request_id": "req_4", "error": "model typo not found"}})),
        request("req_5", "relay/glm-6"),
        Frame::Cli(json!({"type": "control_response", "response": {
            "subtype": "success", "request_id": "req_5", "response": {}}})),
    ]);
    let cli = replay_cli(vec![process]);
    let (dir, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let h = Harness::connect(cli.clone(), dir.path().into(), dir.path().join("p"), cwd.path().into(), Vec::new()).await;
    let r = h.request("session/new", json!({ "cwd": h.cwd, "mcpServers": [] })).await.unwrap();
    let session = r["sessionId"].as_str().unwrap().to_owned();
    let set = |model: &'static str| {
        h.request("session/set_config_option", {
            let mut params = json!({ "sessionId": session, "configId": "model", "value": model });
            params["_meta"] = json!({ "openidea": { "unlistedModel": true } });
            params
        })
    };
    for _ in 0..2 {
        let r = set("relay/glm-6").await.unwrap();
        let options = r["configOptions"].as_array().unwrap();
        let model = options.iter().find(|o| o["id"] == "model").unwrap();
        assert_eq!(model["currentValue"], "relay/glm-6");
        let listed = model["options"].as_array().unwrap().iter().filter(|v| v["value"] == "relay/glm-6").count();
        assert_eq!(listed, 1);
        assert!(!options.iter().any(|o| o["id"] == "effort"), "no effort is made up for it");
        if cli.sent.lock()[0].len() < 5 {
            let refused = set("typo").await;
            assert!(
                matches!(&refused, Err(RpcError::Server { message, .. }) if message.contains("model typo not found")),
                "{refused:?}"
            );
        }
    }
    assert!(cli.errors.lock().is_empty(), "{:?}", cli.errors.lock());
}

/// A Claude Code that doesn't offer ultracode for the session lists no switch and refuses the choice.
#[tokio::test(flavor = "multi_thread")]
async fn without_ultracode_the_switch_is_not_listed() {
    let mut process = load_fixture("simple").remove(0);
    process.truncate(5);
    // Claude Code that predates the field, and one that reports it unavailable.
    for applied in [
        json!({ "model": "claude-haiku-5-5", "effort": "medium" }),
        json!({ "model": "claude-haiku-5-5", "ultracode": false, "ultracodeAvailable": false }),
    ] {
        if let Some(Frame::Cli(reply)) = process.get_mut(4) {
            reply["response"]["response"] = json!({ "applied": applied });
        }
        let cli = Arc::new(Replay {
            processes: Mutex::new(VecDeque::from([process.clone()])),
            sent: Arc::default(),
            launched: Mutex::default(),
            errors: Arc::default(),
            kills: Mutex::default(),
        });
        let (dir, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let h =
            Harness::connect(cli.clone(), dir.path().into(), dir.path().join("p"), cwd.path().into(), Vec::new()).await;
        let r = h.request("session/new", json!({ "cwd": h.cwd, "mcpServers": [] })).await.unwrap();
        assert!(!r["configOptions"].as_array().unwrap().iter().any(|o| o["id"] == "ultracode"), "{applied}: {r}");
        // The choice is refused here, before anything reaches the CLI.
        let refused = h
            .request(
                "session/set_config_option",
                json!({ "sessionId": r["sessionId"].as_str().unwrap(), "configId": "ultracode", "value": true }),
            )
            .await;
        assert!(
            matches!(&refused, Err(RpcError::Server { message, .. }) if message == "ultracode has no value true"),
            "{applied}: {refused:?}"
        );
        assert!(
            cli.sent.lock()[0]
                .iter()
                .all(|m| m.pointer("/request/subtype").and_then(Value::as_str) != Some("apply_flag_settings")),
            "{applied}"
        );
        assert!(cli.errors.lock().is_empty(), "{:?}", cli.errors.lock());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn replay_tool_approval() {
    let r = replay("tool_approval").await;
    assert_eq!(r.stop("prompt"), "end_turn");
    let asked = r.h.seen.lock().asked.clone();
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert_eq!(asked[0]["toolCall"]["kind"], "edit");
    assert!(asked[0]["toolCall"]["title"].as_str().unwrap().starts_with("Write"));
    let kinds: Vec<&str> =
        asked[0]["options"].as_array().unwrap().iter().map(|o| o["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["allow_once", "allow_always", "reject_once"]);
    let calls = r.h.updates(&r.session, "tool_call");
    let write = calls.iter().find(|c| c["title"].as_str().is_some_and(|t| t.starts_with("Write"))).unwrap();
    let id = write["toolCallId"].as_str().unwrap();
    let done: Vec<Value> =
        r.h.updates(&r.session, "tool_call_update").into_iter().filter(|u| u["toolCallId"] == id).collect();
    assert!(done.iter().any(|u| u["status"] == "completed"
        && u["content"][0]["type"] == "diff"
        && u["content"][0]["newText"] == "one"));
    let edit =
        r.h.updates(&r.session, "tool_call_update")
            .into_iter()
            .find(|u| u["status"] == "failed" && u["toolCallId"] != id);
    assert!(edit.is_some(), "the refused edit failed");
    // The CLI got an allow, then a deny.
    let answers: Vec<Value> = r
        .sent(0)
        .into_iter()
        .filter(|m| m["type"] == "control_response")
        .map(|m| m["response"]["response"]["behavior"].clone())
        .collect();
    assert_eq!(answers, [json!("allow"), json!("deny")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn replay_interrupt() {
    let r = replay("interrupt").await;
    assert_eq!(r.stop("cancelled"), "cancelled");
    assert_eq!(r.stop("again"), "end_turn");
    assert!(r.sent(0).iter().any(|m| m["request"]["subtype"] == "interrupt"));
}

const TAKEN: &str = "_openidea/steer_taken";

const DROPPED: &str = "_openidea/steer_dropped";

#[tokio::test(flavor = "multi_thread")]
async fn replay_steer() {
    let r = replay("steer").await;
    assert_eq!(r.result("steer"), &Ok(json!({ "waits": true })));
    assert_eq!(r.stop("prompt"), "end_turn");
    assert!(r.h.text(&r.session, "agent_message_chunk").contains("BANANA"));
    let steer = r.sent(0).into_iter().filter(|m| m["type"] == "user").nth(1).unwrap();
    assert_eq!(steer["priority"], "next");
    assert!(steer["uuid"].as_str().unwrap().ends_with(history::STEER_MARK));
    // Taken when the tool finished, before the answer that heeds it.
    let seen = r.h.seen.lock();
    let [(method, id, at)] = seen.steers.as_slice() else { panic!("{:?}", seen.steers) };
    assert_eq!((method.as_str(), id.as_str()), (TAKEN, "s1"));
    let (before, after) = seen.updates.split_at(*at);
    assert!(before.iter().any(|(_, u)| u["sessionUpdate"] == "tool_call_update" && u["status"] == "completed"));
    let text = |updates: &[(String, Value)]| -> String {
        updates.iter().filter_map(|(_, u)| u["content"]["text"].as_str()).collect()
    };
    assert!(!text(before).contains("BANANA") && text(after).contains("BANANA"));
}

#[tokio::test(flavor = "multi_thread")]
async fn replay_steer_stop() {
    let r = replay("steer_stop").await;
    assert_eq!(r.result("steer"), &Ok(json!({ "waits": true })));
    assert_eq!(r.stop("prompt"), "cancelled");
    assert!(!r.h.text(&r.session, "agent_message_chunk").contains("BANANA"));
    let interrupt = r.sent(0).into_iter().find(|m| m["request"]["subtype"] == "interrupt").unwrap();
    assert_eq!(interrupt["request"]["cancel_queued"], true);
    assert_eq!(r.steers(), [(DROPPED.to_owned(), "s1".to_owned())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn replay_steer_send_now() {
    let r = replay("steer_send_now").await;
    assert_eq!(r.result("steer"), &Ok(json!({ "waits": true })));
    assert!(r.result("now").as_ref().is_ok_and(|now| now["send_now"] == "delivering"), "{:?}", r.result("now"));
    assert_eq!(r.stop("prompt"), "end_turn");
    let sent = r.sent(0);
    let steer = sent.iter().filter(|m| m["type"] == "user").nth(1).unwrap();
    let interrupt = sent.iter().find(|m| m["request"]["subtype"] == "interrupt").unwrap();
    assert_eq!(interrupt["request"]["send_now"], true);
    assert_eq!(interrupt["request"]["message_uuid"], steer["uuid"]);
    assert_eq!(r.steers(), [(TAKEN.to_owned(), "s1".to_owned())]);
}

/// A turn that ends while Claude Code still holds a steer withdraws it, so it can't run on
/// its own later, and the client hears it was dropped.
#[tokio::test(flavor = "multi_thread")]
async fn steers_claude_never_took_are_withdrawn_when_the_turn_ends() {
    let mut process = load_fixture("steer").remove(0);
    let steer = process
        .iter()
        .find_map(|f| match f {
            Frame::Shim(m) if m["priority"] == "next" => m["uuid"].as_str().map(str::to_owned),
            _ => None,
        })
        .unwrap();
    // The CLI never starts it, and its result names no message.
    process.retain(|f| !matches!(f, Frame::Cli(m) if m["command_uuid"] == steer.as_str()));
    let result = process.iter().position(|f| matches!(f, Frame::Cli(m) if m["type"] == "result")).unwrap();
    if let Frame::Cli(m) = &mut process[result] {
        let m = m.as_object_mut().unwrap();
        m.remove("user_message_uuids");
        m.remove("user_message_uuid");
    }
    process.splice(
        result + 1..result + 1,
        [
            Frame::Shim(json!({"type": "control_request", "request_id": "withdraw",
                "request": {"subtype": "cancel_async_message", "message_uuid": steer}})),
            Frame::Cli(
                json!({"type": "control_response", "response": {"subtype": "success", "request_id": "withdraw"}}),
            ),
        ],
    );
    let r = replay_frames("steer", vec![process]).await;
    assert_eq!(r.stop("prompt"), "end_turn");
    let sent = r.sent(0);
    let steer = &sent.iter().filter(|m| m["type"] == "user").nth(1).unwrap()["uuid"];
    let withdraw = sent.iter().find(|m| m["request"]["subtype"] == "cancel_async_message").unwrap();
    assert_eq!(&withdraw["request"]["message_uuid"], steer);
    assert_eq!(r.steers(), [(DROPPED.to_owned(), "s1".to_owned())]);
}

#[tokio::test(flavor = "multi_thread")]
async fn replay_subagent() {
    let r = replay("subagent").await;
    assert_eq!(r.stop("prompt"), "end_turn");
    let subs = r.h.updates(&r.session, "subagent_update");
    let child = subs.first().expect("a subagent")["sessionId"].as_str().unwrap().to_owned();
    assert_eq!(subs[0]["state"]["state"], "running");
    assert!(subs.iter().any(|u| u["state"]["state"] == "idle" && u["state"]["stopReason"] == "end_turn"), "{subs:?}");
    let messages = r.h.updates(&r.session, "session_message");
    assert!(messages.iter().any(|m| m["recipientSessionId"] == child));
    let answer = messages.iter().find(|m| m["senderSessionId"] == child).expect("the answer");
    assert_eq!(answer["content"][0]["text"], "sub");
    // Its own work is in its own session.
    assert!(!r.h.updates(&child, "tool_call").is_empty() || !r.h.updates(&child, "agent_message_chunk").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reloaded_session_knows_its_subagents() {
    for status in ["completed", "async_launched"] {
        let mut process = load_fixture("resume").pop().unwrap();
        let at = process.iter().position(|f| matches!(f, Frame::Cli(m) if m["type"] == "result")).unwrap();
        process.splice(
            at..at,
            [
                Frame::Cli(json!({"type": "system", "subtype": "task_started", "task_type": "local_agent",
                "task_id": "a1", "run_id": "second", "tool_use_id": "send", "is_backgrounded": true})),
                Frame::Cli(json!({"type": "control_request", "request_id": "ask", "request": {
                "subtype": "can_use_tool", "agent_id": "a1", "tool_use_id": "bash", "tool_name": "Bash",
                "input": {"command": "sleep 1"},
                "decision_reason": "confirm", "decision_reason_type": "hook"}})),
                Frame::Shim(json!({"type": "control_response"})),
            ],
        );
        let cli = replay_cli(vec![process]);
        let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let cwd_path = std::fs::canonicalize(cwd.path()).unwrap();
        let dir = config.path().join("projects").join(history::escape(&cwd_path));
        std::fs::create_dir_all(&dir).unwrap();
        let launch = json!({"type": "assistant", "uuid": "u1", "message": {"role": "assistant", "content": [
            {"type": "tool_use", "id": "child", "name": "Agent", "input": {"prompt": "Reply one",
                "run_in_background": status == "async_launched"}}]}});
        let result = json!({"type": "user", "uuid": "u2", "parentUuid": "u1",
            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "child", "content": "OK"}]},
            "toolUseResult": {"agentId": "a1", "status": status}});
        std::fs::write(dir.join("root.jsonl"), format!("{launch}\n{result}\n")).unwrap();
        let h =
            Harness::connect(cli.clone(), config.path().into(), config.path().join("p"), cwd_path, Vec::new()).await;
        h.request("session/load", json!({"sessionId": "root", "cwd": h.cwd, "mcpServers": []})).await.unwrap();
        h.prompt("root", "Continue").await.unwrap();
        assert!(cli.errors.lock().is_empty());
        let seen = h.seen.lock();
        assert_eq!(seen.asked.len(), 1);
        assert_eq!(seen.asked[0]["sessionId"], "child", "{status}");
        assert_eq!(security::explicit_ask(&seen.asked[0]), Some(&json!({"reason": "confirm"})));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn replay_resume() {
    let r = replay("resume").await;
    assert_eq!(r.stop("first"), "end_turn");
    assert!(r.result("load").is_ok(), "{:?}", r.result("load"));
    assert_eq!(r.stop("second"), "end_turn");
    // History came back before the load answered, the prompt included.
    assert!(r.h.text(&r.session, "user_message_chunk").contains("MANGO"));
    assert!(r.h.text(&r.session, "agent_message_chunk").contains("MANGO"));
    let args = r.cli.launched.lock()[1].clone();
    assert!(args.windows(2).any(|w| w == ["--resume", r.session.as_str()]), "{args:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn fork_session_can_start_a_recorded_session_under_the_hosts_id() {
    /// Registering a fork must not start a process: its first prompt does.
    struct NoLaunch;
    impl Cli for NoLaunch {
        fn launch(&self, _: &Launch, _: OnStderr) -> std::io::Result<cli::CliIo> {
            panic!("session/fork must not launch the CLI")
        }
    }

    let config = tempfile::tempdir().unwrap();
    let pending = tempfile::tempdir().unwrap();
    let h = Harness::connect(
        Arc::new(NoLaunch),
        config.path().to_path_buf(),
        pending.path().to_path_buf(),
        std::env::temp_dir(),
        Vec::new(),
    )
    .await;
    let source = "11111111-1111-4111-8111-111111111111";
    let target = "22222222-2222-4222-8222-222222222222";
    let reply = h
        .request(
            "session/fork",
            json!({
                "sessionId": source,
                "cwd": h.cwd,
                "mcpServers": [],
                "_meta": { "openidea": { "forkSessionId": target } }
            }),
        )
        .await
        .unwrap();
    assert_eq!(reply["sessionId"], target);
    // The host chose this id for the fork: the next process must fork the recorded
    // session under exactly it.
    let saved: Value =
        serde_json::from_slice(&std::fs::read(pending.path().join(format!("{target}.json"))).unwrap()).unwrap();
    assert_eq!(saved, json!({ "fork": source, "id": target, "at": null }));
}

#[tokio::test(flavor = "multi_thread")]
async fn fork_session_pins_the_cut_to_the_kept_turns() {
    struct NoLaunch;
    impl Cli for NoLaunch {
        fn launch(&self, _: &Launch, _: OnStderr) -> std::io::Result<cli::CliIo> {
            panic!("session/fork must not launch the CLI")
        }
    }

    let config = tempfile::tempdir().unwrap();
    let pending = tempfile::tempdir().unwrap();
    let h = Harness::connect(
        Arc::new(NoLaunch),
        config.path().to_path_buf(),
        pending.path().to_path_buf(),
        std::env::temp_dir(),
        Vec::new(),
    )
    .await;
    let source = "11111111-1111-4111-8111-111111111111";
    // Two finished turns and a third still running.
    let dir = config.path().join("projects").join(history::escape(&h.cwd));
    std::fs::create_dir_all(&dir).unwrap();
    let mut parent = Value::Null;
    let mut lines = String::new();
    for (uuid, kind, text) in [
        ("u1", "user", "one"),
        ("a1", "assistant", "1"),
        ("u2", "user", "two"),
        ("a2", "assistant", "2"),
        ("u3", "user", "three"),
        ("a3", "assistant", "partial"),
    ] {
        let entry = json!({"type": kind, "uuid": uuid, "parentUuid": parent,
            "message": {"role": kind, "content": [{"type": "text", "text": text}]}});
        lines += &format!("{entry}\n");
        parent = json!(uuid);
    }
    std::fs::write(dir.join(format!("{source}.jsonl")), lines).unwrap();

    let fork = |target: &'static str, turns: u64| {
        h.request(
            "session/fork",
            json!({
                "sessionId": source,
                "cwd": h.cwd,
                "mcpServers": [],
                "_meta": { "openidea": { "forkSessionId": target, "forkTurns": turns } }
            }),
        )
    };
    let saved = |target: &str| -> Value {
        serde_json::from_slice(&std::fs::read(pending.path().join(format!("{target}.json"))).unwrap()).unwrap()
    };

    let target = "22222222-2222-4222-8222-222222222222";
    let reply = fork(target, 2).await.unwrap();
    assert_eq!(reply.pointer("/_meta/openidea/forkTurns"), Some(&json!(2)));
    assert_eq!(saved(target), json!({ "fork": source, "id": target, "at": "a2" }));

    // More turns than the transcript holds: left to the host to settle.
    let target = "33333333-3333-4333-8333-333333333333";
    let reply = fork(target, 4).await.unwrap();
    assert_eq!(reply.pointer("/_meta/openidea/forkTurns"), None);
    assert_eq!(saved(target), json!({ "fork": source, "id": target, "at": null }));
}

#[tokio::test(flavor = "multi_thread")]
async fn fork_session_rejects_a_requested_id_that_is_not_canonical() {
    struct NoLaunch;
    impl Cli for NoLaunch {
        fn launch(&self, _: &Launch, _: OnStderr) -> std::io::Result<cli::CliIo> {
            panic!("no process")
        }
    }

    let config = tempfile::tempdir().unwrap();
    let pending = tempfile::tempdir().unwrap();
    let h = Harness::connect(
        Arc::new(NoLaunch),
        config.path().to_path_buf(),
        pending.path().to_path_buf(),
        std::env::temp_dir(),
        Vec::new(),
    )
    .await;
    for rejected in ["../../x", "AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA", ""] {
        let error = h
            .request(
                "session/fork",
                json!({
                    "sessionId": "11111111-1111-4111-8111-111111111111",
                    "cwd": h.cwd,
                    "mcpServers": [],
                    "_meta": { "openidea": { "forkSessionId": rejected } }
                }),
            )
            .await
            .expect_err("only a canonical id may name the fork");
        assert!(error.to_string().contains("canonical"), "{rejected}: {error}");
    }
}
