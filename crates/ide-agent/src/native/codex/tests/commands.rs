use super::{Scenario, command_transcript, load, replay_transcript, result, sent, session_of, turn_command_transcript};
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread")]
async fn compact_is_started_through_its_app_server_method() {
    // Play the ordinary-turn fixture with the request swapped: the notifications are the
    // same, while this pins the user-visible command to `thread/compact/start`, not a prompt.
    let mut transcript = load(Scenario::Simple.file());
    let start = transcript
        .frames
        .iter_mut()
        .find(|(out, frame)| *out && frame["method"] == "turn/start")
        .expect("the scenario starts a turn");
    start.1["method"] = json!("thread/compact/start");
    let (results, _client, frames, _meta, _codex) = replay_transcript(Scenario::Compact, transcript).await;

    assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({"stopReason": "end_turn"}));
    assert!(sent(&frames, "turn/start").is_empty());
    assert_eq!(sent(&frames, "thread/compact/start").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn review_commands_start_the_matching_review_target() {
    for (prompt, target) in [
        ("/review", json!({ "type": "uncommittedChanges" })),
        ("/review focus on errors", json!({ "type": "custom", "instructions": "focus on errors" })),
        ("/review-branch origin/main", json!({ "type": "baseBranch", "branch": "origin/main" })),
        ("/review-commit abc123", json!({ "type": "commit", "sha": "abc123", "title": null })),
    ] {
        let (results, _client, frames, _meta, _codex) =
            replay_transcript(Scenario::Command(prompt), turn_command_transcript("review/start")).await;
        assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({ "stopReason": "end_turn" }), "{prompt}");
        assert!(sent(&frames, "turn/start").is_empty(), "{prompt}");
        assert_eq!(sent(&frames, "review/start")[0]["params"]["target"], target, "{prompt}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_toggles_collaboration_mode_and_updates_the_composer() {
    let (results, client, _frames, _meta, _codex) =
        replay_transcript(Scenario::Command("/plan"), command_transcript(&[])).await;
    let session = session_of(&results, "new");
    assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({ "stopReason": "end_turn" }));
    let update = client.of(&session).into_iter().find(|u| u["sessionUpdate"] == "config_option_update").unwrap();
    let plan =
        update["configOptions"].as_array().unwrap().iter().find(|o| o["category"] == "collaboration_mode").unwrap();
    assert_eq!(plan["currentValue"], "plan");
}

#[tokio::test(flavor = "multi_thread")]
async fn plan_applies_to_the_next_normal_turn() {
    let (results, _client, frames, _meta, _codex) =
        replay_transcript(Scenario::PlanThenPrompt, load(Scenario::Simple.file())).await;
    assert_eq!(result(&results, "plan").as_ref().unwrap(), &json!({ "stopReason": "end_turn" }));
    assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({ "stopReason": "end_turn" }));
    let start = sent(&frames, "turn/start")[0];
    assert_eq!(start["params"]["collaborationMode"]["mode"], "plan");
    assert_eq!(start["params"]["collaborationMode"]["settings"]["model"], "gpt-5.6-luna");
}

#[tokio::test(flavor = "multi_thread")]
async fn toggling_plan_off_sends_an_explicit_default_once() {
    let (results, _client, frames, _meta, _codex) =
        replay_transcript(Scenario::PlanToggleThenPrompt, load(Scenario::Simple.file())).await;
    assert_eq!(result(&results, "default").as_ref().unwrap(), &json!({ "stopReason": "end_turn" }));
    let start = sent(&frames, "turn/start")[0];
    assert_eq!(start["params"]["collaborationMode"]["mode"], "default");
}

#[tokio::test(flavor = "multi_thread")]
async fn informational_commands_report_skills_mcp_and_status() {
    let skills = json!({ "data": [{ "skills": [
        { "name": "review", "enabled": true, "description": "Review changes" },
        { "name": "hidden", "enabled": false, "description": "Hidden" }
    ] }] });
    let servers = json!({ "data": [
        { "name": "github", "runtimeStatus": "connected", "authStatus": "oAuth", "tools": { "search": {} } },
        { "name": "docs", "runtimeStatus": "failed", "authStatus": "unknown", "tools": {} }
    ] });
    for (prompt, method, response, expected) in [
        ("/skills", "skills/list", skills, "Available skills:\n- review: Review changes"),
        (
            "/mcp",
            "mcpServerStatus/list",
            servers,
            "MCP servers:\n- github: connected, 1 tools\n- docs: failed, 0 tools",
        ),
        ("/status", "", Value::Null, "**Session:**"),
        ("/status", "", Value::Null, "**Reviewer:** user"),
    ] {
        let calls: &[(&str, Value)] = if method.is_empty() { &[] } else { &[(method, response)] };
        let calls: Vec<(&'static str, Value)> = calls
            .iter()
            .map(|(method, response)| {
                let method = match *method {
                    "skills/list" => "skills/list",
                    "mcpServerStatus/list" => "mcpServerStatus/list",
                    other => panic!("unexpected method {other}"),
                };
                (method, response.clone())
            })
            .collect();
        let (results, client, _frames, _meta, _codex) =
            replay_transcript(Scenario::Command(prompt), command_transcript(&calls)).await;
        let session = session_of(&results, "new");
        assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({ "stopReason": "end_turn" }));
        assert!(client.text(&session, "agent_message_chunk").contains(expected), "{prompt}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rename_and_logout_use_their_app_server_actions() {
    let (results, client, frames, _meta, _codex) = replay_transcript(
        Scenario::Command("/rename Better name"),
        command_transcript(&[("thread/name/set", json!({}))]),
    )
    .await;
    let session = session_of(&results, "new");
    assert_eq!(sent(&frames, "thread/name/set")[0]["params"], json!({ "threadId": session, "name": "Better name" }));
    let info = client.of(&session).into_iter().find(|u| u["sessionUpdate"] == "session_info_update").unwrap();
    assert_eq!((info["title"].as_str(), info["userNamed"].as_bool()), (Some("Better name"), Some(true)));

    let (results, client, frames, _meta, _codex) =
        replay_transcript(Scenario::Command("/logout"), command_transcript(&[("account/logout", json!({}))])).await;
    let session = session_of(&results, "new");
    assert_eq!(sent(&frames, "account/logout").len(), 1);
    assert!(
        client
            .of(&session)
            .iter()
            .any(|u| u["sessionUpdate"] == crate::acp::openidea::LIMITS_UPDATE && u["signedOut"] == true)
    );
    assert_eq!(client.text(&session, "agent_message_chunk"), "Logged out from Codex account.");
}

#[tokio::test(flavor = "multi_thread")]
async fn goal_commands_set_pause_resume_and_clear_through_app_server() {
    for (prompt, method, params, result) in [
        (
            "/goal fix the failing tests",
            "thread/goal/set",
            json!({ "threadId": "s", "objective": "fix the failing tests", "status": "active", "origin": "user" }),
            json!({ "goal": { "status": "active" } }),
        ),
        (
            "/goal pause",
            "thread/goal/set",
            json!({ "threadId": "s", "status": "paused", "origin": "user" }),
            json!({ "goal": { "status": "paused" } }),
        ),
        (
            "/goal resume",
            "thread/goal/set",
            json!({ "threadId": "s", "status": "active", "origin": "user" }),
            json!({ "goal": { "status": "active" } }),
        ),
        ("/goal clear", "thread/goal/clear", json!({ "threadId": "s" }), json!({ "cleared": true })),
    ] {
        let (results, _client, frames, _meta, _codex) =
            replay_transcript(Scenario::Command(prompt), command_transcript(&[(method, result)])).await;
        let session = session_of(&results, "new");
        let sent = sent(&frames, method);
        assert_eq!(sent.len(), 1, "{prompt}");
        let mut expected = params;
        expected["threadId"] = json!(session);
        assert_eq!(sent[0]["params"], expected, "{prompt}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn memories_commands_read_toggle_and_reset_through_app_server() {
    for (prompt, method, has_thread_id, expected_params, result, expected_text) in [
        (
            "/memories",
            "thread/memory/read",
            true,
            json!({ "threadId": "s" }),
            json!({ "summary": "Remembered: run targeted tests first." }),
            "Remembered: run targeted tests first.",
        ),
        (
            "/memories show",
            "thread/memory/read",
            true,
            json!({ "threadId": "s" }),
            json!({ "summary": null }),
            "No consolidated memories for this thread yet.",
        ),
        (
            "/memories on",
            "thread/memoryMode/set",
            true,
            json!({ "threadId": "s", "mode": "enabled" }),
            json!({}),
            "Memory generation enabled for this thread.",
        ),
        (
            "/memories off",
            "thread/memoryMode/set",
            true,
            json!({ "threadId": "s", "mode": "disabled" }),
            json!({}),
            "Memory generation disabled for this thread.",
        ),
        ("/memories reset", "memory/reset", false, Value::Null, json!({}), "Reset local Codex memories."),
    ] {
        let (results, client, frames, _meta, _codex) =
            replay_transcript(Scenario::Command(prompt), command_transcript(&[(method, result)])).await;
        let session = session_of(&results, "new");
        let sent = sent(&frames, method);
        assert_eq!(sent.len(), 1, "{prompt}");
        let mut expected = expected_params;
        if has_thread_id {
            expected["threadId"] = json!(session);
            assert_eq!(sent[0]["params"], expected, "{prompt}");
        }
        assert_eq!(client.text(&session, "agent_message_chunk"), expected_text, "{prompt}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_review_arguments_print_usage_without_starting_a_turn() {
    for prompt in ["/review-branch", "/review-commit", "/rename", "/goal"] {
        let (results, client, frames, _meta, _codex) =
            replay_transcript(Scenario::Command(prompt), command_transcript(&[])).await;
        let session = session_of(&results, "new");
        assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({ "stopReason": "end_turn" }));
        assert!(sent(&frames, "turn/start").is_empty());
        assert!(client.text(&session, "agent_message_chunk").starts_with("Command \""), "{prompt}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mcp_reconnect_reloads_before_reporting_status() {
    let servers =
        json!({ "data": [{ "name": "github", "runtimeStatus": "connected", "authStatus": "oAuth", "tools": {} }] });
    let (results, client, frames, _meta, _codex) = replay_transcript(
        Scenario::Command("/mcp reconnect"),
        command_transcript(&[("config/mcpServer/reload", json!({})), ("mcpServerStatus/list", servers)]),
    )
    .await;
    let session = session_of(&results, "new");
    assert_eq!(sent(&frames, "config/mcpServer/reload").len(), 1);
    assert_eq!(sent(&frames, "mcpServerStatus/list").len(), 1);
    assert!(client.text(&session, "agent_message_chunk").contains("github: connected"));
}
