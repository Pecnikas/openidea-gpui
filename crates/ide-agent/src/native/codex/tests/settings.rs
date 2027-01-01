use super::{Client, Scenario, Transcript, load, models, replay, replay_transcript, result, sent, session_of, text};
use crate::native::codex::attach;
use crate::native::codex::prompt::status_text;
use crate::native::codex::translate::{MODE, Mode, SERVICE_TIER, Settings, config_options, models_of, thread_name};
use ide_jsonrpc::{Framing, Peer, RpcError};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

// ---- Pure translations -------------------------------------------------------------

#[test]
fn fast_is_offered_only_when_the_model_advertises_it() {
    for capability in [
        json!({ "additionalSpeedTiers": ["fast"] }),
        json!({ "serviceTiers": [{ "id": "fast", "name": "Fast", "description": "" }] }),
        json!({ "serviceTiers": [{ "id": "priority", "name": "Fast", "description": "" }] }),
    ] {
        let mut model = json!({ "id": "supported", "isDefault": true });
        model.as_object_mut().unwrap().extend(capability.as_object().unwrap().clone());
        let models = models_of(&json!({ "data": [model, { "id": "unsupported" }] }));
        let mut settings = Settings::of(&json!({}), &models);
        let options = config_options(&models, &settings);
        let fast = options.as_array().unwrap().iter().find(|o| o["id"] == "service_tier").expect("Fast option");
        assert_eq!(fast["category"], "model_config");
        assert_eq!(fast["currentValue"], "false");
        assert!(settings.set(&models, "service_tier", "true").is_ok());
        assert!(settings.set(&models, "service_tier", "invalid").is_err());
        let selected = settings.service_tier_override(&models).map(str::to_owned);
        settings.set(&models, "model", "unsupported").unwrap();
        assert!(config_options(&models, &settings).as_array().unwrap().iter().all(|o| o["id"] != "service_tier"));
        assert!(settings.set(&models, "service_tier", "true").is_err());
        assert_eq!(settings.service_tier_override(&models), Some("default"));
        settings.set(&models, "model", "supported").unwrap();
        assert_eq!(settings.service_tier_override(&models), selected.as_deref());
        let options = config_options(&models, &settings);
        assert_eq!(
            options.as_array().unwrap().iter().find(|o| o["id"] == SERVICE_TIER).unwrap()["currentValue"],
            "true"
        );
    }
    for capability in [json!({}), json!({ "additionalSpeedTiers": [] }), json!({ "serviceTiers": [] })] {
        let mut model = json!({ "id": "old", "isDefault": true });
        model.as_object_mut().unwrap().extend(capability.as_object().unwrap().clone());
        let models = models_of(&json!({ "data": [model] }));
        let settings = Settings::of(&json!({}), &models);
        assert!(config_options(&models, &settings).as_array().unwrap().iter().all(|o| o["id"] != "service_tier"));
    }
}

#[test]
fn fast_defaults_do_not_become_user_overrides() {
    let models = models_of(&json!({ "data": [{
        "id": "m", "isDefault": true, "defaultServiceTier": "fast",
        "serviceTiers": [{ "id": "fast", "name": "Fast", "description": "" }]
    }] }));
    for (reported, current) in [
        (json!({}), "true"),
        (json!({ "serviceTier": null }), "false"),
        (json!({ "serviceTier": "fast" }), "true"),
        (json!({ "serviceTier": "priority" }), "true"),
        (json!({ "serviceTier": "default" }), "false"),
    ] {
        let mut settings = Settings::of(&reported, &models);
        let options = config_options(&models, &settings);
        assert_eq!(
            options.as_array().unwrap().iter().find(|o| o["id"] == SERVICE_TIER).unwrap()["currentValue"],
            current
        );
        assert_eq!(settings.service_tier_override(&models), None);
        settings.set(&models, SERVICE_TIER, "true").unwrap();
        assert_eq!(settings.service_tier_override(&models), Some("fast"));
        settings.set(&models, SERVICE_TIER, "false").unwrap();
        assert_eq!(settings.service_tier_override(&models), Some("default"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn steering_adds_to_the_running_turn() {
    let (results, _client, frames, _) = replay(Scenario::Steer).await;
    let steer = sent(&frames, "turn/steer");
    assert_eq!(steer.len(), 1);
    assert_eq!(steer[0]["params"]["input"], text("Count to three instead."));
    assert_eq!(steer[0]["params"]["expectedTurnId"], sent(&frames, "turn/interrupt")[0]["params"]["turnId"]);
    assert!(result(&results, "steer").is_ok(), "{:?}", result(&results, "steer"));
    assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({"stopReason": "cancelled"}));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_simple_turn_streams_reasoning_text_and_usage() {
    let (results, client, _frames, _) = replay(Scenario::Simple).await;
    let session = session_of(&results, "new");
    assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({"stopReason": "end_turn"}));
    assert_eq!(client.text(&session, "agent_thought_chunk"), "**Answering**\n\nShort reply.");
    assert_eq!(client.text(&session, "agent_message_chunk"), "hi");
    let kinds: Vec<String> =
        client.of(&session).iter().map(|u| u["sessionUpdate"].as_str().unwrap().to_owned()).collect();
    assert!(kinds.contains(&"usage_update".to_owned()));
    let info = client.of(&session).into_iter().find(|u| u["sessionUpdate"] == "session_info_update").unwrap();
    assert_eq!(info["title"], "Say hi");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unnamed_thread_is_named_after_its_first_turn() {
    let mut t = load(Scenario::Simple.file());
    t.frames.retain(|(_, f)| f["method"] != "thread/name/updated");
    let thread = "01a18300-0000-7000-8000-000000000001";
    t.frames.extend([
        (true, json!({"id": 90, "method": "thread/sample"})),
        (false, json!({"id": 90, "result": {"responseId": "r", "sourceTurnId": thread, "text": "\"Say hi.\"\n"}})),
        (true, json!({"id": 91, "method": "thread/name/set"})),
        (false, json!({"id": 91, "result": {}})),
        (false, json!({"method": "thread/name/updated", "params": {"threadId": thread, "threadName": "Say hi"}})),
    ]);
    let (results, client, frames, _, _codex) = replay_transcript(Scenario::Simple, t).await;
    let session = session_of(&results, "new");
    let sample = &sent(&frames, "thread/sample")[0]["params"];
    assert_eq!((sample["threadId"].as_str(), sample["expectedTurnId"].as_str()), (Some(thread), Some(thread)));
    assert_eq!(sent(&frames, "thread/name/set")[0]["params"], json!({"threadId": thread, "name": "Say hi"}));
    let mut info = Vec::new();
    for _ in 0..100 {
        info = client.of(&session).into_iter().filter(|u| u["sessionUpdate"] == "session_info_update").collect();
        if !info.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(info.iter().map(|u| u["title"].clone()).collect::<Vec<_>>(), [json!("Say hi")]);
}

#[test]
fn thread_names_are_the_first_line_of_the_reply() {
    assert_eq!(thread_name("  \n“修复登录表单。”\nmore").as_deref(), Some("修复登录表单"));
    assert_eq!(thread_name("**Fix the login form.**").as_deref(), Some("Fix the login form"));
    assert_eq!(thread_name(" \n\"\" "), None);
    assert_eq!(thread_name(&"x".repeat(100)).map(|n| n.chars().count()), Some(80));
}

#[tokio::test(flavor = "multi_thread")]
async fn fast_selection_reaches_the_first_and_next_turn_and_standard_clears_it() {
    for (first, second, expected) in [
        (Some(true), Some(false), [Some("fast"), Some("default")]),
        (Some(false), Some(true), [Some("default"), Some("fast")]),
        (Some(true), None, [Some("fast"), Some("fast")]),
        (None, None, [None, None]),
    ] {
        let scenario = Scenario::ServiceTier { first, second };
        let mut transcript = load(scenario.file());
        for (out, frame) in &mut transcript.frames {
            if *out {
                continue;
            }
            if let Some(models) = frame.pointer_mut("/result/data").and_then(Value::as_array_mut) {
                for model in models {
                    model["serviceTiers"] = json!([{ "id": "fast", "name": "Fast", "description": "" }]);
                    model["defaultServiceTier"] = json!("fast");
                }
            }
            if frame.pointer("/result/thread").is_some() {
                frame["result"]["serviceTier"] = json!("fast");
            }
        }
        let (results, _client, frames, _meta, _codex) = replay_transcript(scenario, transcript).await;
        assert!(result(&results, "first").is_ok());
        assert!(result(&results, "second").is_ok());
        let starts = sent(&frames, "turn/start");
        assert_eq!(starts.len(), 2);
        for (start, expected) in starts.iter().zip(expected) {
            assert_eq!(start["params"].get("serviceTier"), expected.map(|value| json!(value)).as_ref());
            assert!(start["params"].get("serviceTierForTurn").is_none());
        }
        assert!(sent(&frames, "turn/settings/update").is_empty());
        assert!(sent(&frames, "config/value/write").is_empty());
    }
}

#[test]
fn a_thread_is_auto_review_only_when_it_asks_on_request_through_the_reviewer() {
    let workspace = json!({"type": "workspaceWrite"});
    for (approval, sandbox, reviewer, expected) in [
        (json!("on-request"), &workspace, Some("auto_review"), Mode::AutoReview),
        (json!("on-request"), &workspace, Some("guardian_subagent"), Mode::AutoReview),
        (json!("on-request"), &workspace, Some("user"), Mode::Auto),
        (json!("on-request"), &workspace, None, Mode::Auto),
        (json!("never"), &workspace, Some("auto_review"), Mode::Auto),
        (json!({"granular": {}}), &workspace, Some("auto_review"), Mode::Auto),
        (json!("untrusted"), &workspace, Some("auto_review"), Mode::Ask),
        (json!("on-request"), &json!({"type": "readOnly"}), Some("auto_review"), Mode::ReadOnly),
        (json!("on-request"), &json!({"type": "dangerFullAccess"}), Some("auto_review"), Mode::FullAccess),
    ] {
        assert_eq!(Mode::of(&approval, sandbox, reviewer), expected, "{approval} {sandbox} {reviewer:?}");
    }
}

#[test]
fn status_names_the_reviewer_codex_is_told_about() {
    let models = models();
    let thread = |reviewer: Option<&str>| {
        let mut result = json!({"model": "big", "approvalPolicy": "on-request", "sandbox": {"type": "workspaceWrite"}});
        if let Some(reviewer) = reviewer {
            result["approvalsReviewer"] = json!(reviewer);
        }
        Settings::of(&result, &models)
    };
    let status = |settings: &Settings| status_text("s", Some(settings), None, None, None);
    assert!(status(&thread(Some("user"))).contains("**Reviewer:** user"));
    // An app-server that never reported a reviewer is told none, and keeps its own default.
    assert!(!status(&thread(None)).contains("Reviewer"));
    let mut review = thread(None);
    review.set(&models, MODE, "auto-review").unwrap();
    assert!(status(&review).contains("**Reviewer:** auto_review"));
}

/// The simple recording, with what its thread reported about who reviews escalations replaced.
fn reviewer_transcript(reported: Option<&str>) -> Transcript {
    let mut transcript = load(Scenario::Simple.file());
    let thread = transcript
        .frames
        .iter_mut()
        .find_map(|(out, frame)| (!*out && frame["result"].get("approvalsReviewer").is_some()).then_some(frame))
        .expect("the thread reports its reviewer");
    match reported {
        Some(reviewer) => thread["result"]["approvalsReviewer"] = json!(reviewer),
        None => {
            thread["result"].as_object_mut().unwrap().remove("approvalsReviewer");
        }
    }
    transcript
}

#[tokio::test(flavor = "multi_thread")]
async fn each_mode_tells_codex_who_answers_its_escalations() {
    // `None` reported: an app-server that predates the field only gets it for Auto review.
    for (mode, reported, expected) in [
        ("auto-review", Some("user"), Some("auto_review")),
        ("auto-review", None, Some("auto_review")),
        ("auto", Some("user"), Some("user")),
        ("auto", Some("auto_review"), Some("user")),
        ("auto", None, None),
        ("read-only", Some("auto_review"), Some("user")),
        ("ask", Some("user"), Some("user")),
        ("full-access", Some("auto_review"), None),
    ] {
        let (results, _client, frames, _, _codex) =
            replay_transcript(Scenario::Mode(mode), reviewer_transcript(reported)).await;
        assert!(result(&results, "mode").is_ok(), "{mode}");
        assert!(result(&results, "prompt").is_ok(), "{mode}");
        let start = &sent(&frames, "turn/start")[0]["params"];
        assert_eq!(start.get("approvalsReviewer").and_then(Value::as_str), expected, "{mode} after {reported:?}");
        if mode == "auto-review" {
            assert_eq!(
                (start["approvalPolicy"].as_str(), &start["sandboxPolicy"]),
                (Some("on-request"), &json!({"type": "workspaceWrite"})),
                "Auto review keeps Workspace access's approvals and sandbox"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_codex_reviews_itself_opens_in_auto_review() {
    for reported in ["auto_review", "guardian_subagent"] {
        let (results, _client, frames, _, _codex) =
            replay_transcript(Scenario::Simple, reviewer_transcript(Some(reported))).await;
        let options = result(&results, "new").as_ref().unwrap()["configOptions"].as_array().unwrap().clone();
        assert_eq!(options.iter().find(|o| o["id"] == MODE).unwrap()["currentValue"], "auto-review", "{reported}");
        assert_eq!(sent(&frames, "turn/start")[0]["params"]["approvalsReviewer"], "auto_review", "{reported}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_auto_review_thread_stays_in_auto_review_and_so_does_its_fork() {
    let mut transcript = load(Scenario::Resume.file());
    let resumed = transcript
        .frames
        .iter_mut()
        .find_map(|(out, frame)| (!*out && frame["id"] == 3 && frame.get("result").is_some()).then_some(frame))
        .expect("thread/resume answers");
    resumed["result"]["sandbox"] = json!({"type": "workspaceWrite", "writableRoots": [], "networkAccess": false});
    resumed["result"]["approvalsReviewer"] = json!("auto_review");
    let (results, _client, frames, _, _codex) = replay_transcript(Scenario::Resume, transcript).await;
    let options = result(&results, "load").as_ref().unwrap()["configOptions"].as_array().unwrap().clone();
    assert_eq!(options.iter().find(|o| o["id"] == MODE).unwrap()["currentValue"], "auto-review");
    let fork = &sent(&frames, "thread/fork")[0]["params"];
    assert_eq!(
        (fork["approvalsReviewer"].as_str(), fork["sandbox"].as_str(), fork["approvalPolicy"].as_str()),
        (Some("auto_review"), Some("workspace-write"), Some("on-request"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reviewer_warning_reaches_the_client() {
    let mut transcript = load(Scenario::Simple.file());
    let at = transcript.frames.iter().position(|(out, f)| *out && f["method"] == "turn/start").unwrap();
    transcript.frames.insert(
        at,
        (
            false,
            json!({"method": "guardianWarning", "params": {
                "threadId": "01a18300-0000-7000-8000-000000000001",
                "message": "Automatic approval review is unavailable"
            }}),
        ),
    );
    let (results, client, _frames, _, _codex) = replay_transcript(Scenario::Simple, transcript).await;
    assert!(result(&results, "prompt").is_ok());
    assert_eq!(*client.warnings.lock(), [json!({"message": "Automatic approval review is unavailable"})]);
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_apply_to_the_next_turn() {
    let (results, client, frames, _) = replay(Scenario::MultiTurn).await;
    let session = session_of(&results, "new");
    assert_eq!(result(&results, "first").as_ref().unwrap(), &json!({"stopReason": "end_turn"}));
    assert_eq!(result(&results, "second").as_ref().unwrap(), &json!({"stopReason": "end_turn"}));
    let options = &result(&results, "effort").as_ref().unwrap()["configOptions"];
    assert_eq!(
        (options[0]["currentValue"].as_str(), options[1]["currentValue"].as_str()),
        (Some("gpt-5.5"), Some("high"))
    );
    let starts = sent(&frames, "turn/start");
    assert_eq!(
        (starts[0]["params"]["model"].as_str(), starts[0]["params"]["effort"].as_str()),
        (Some("gpt-5.6-luna"), Some("medium"))
    );
    assert!(starts[0]["params"].get("collaborationMode").is_none());
    assert_eq!(
        (starts[1]["params"]["model"].as_str(), starts[1]["params"]["effort"].as_str()),
        (Some("gpt-5.5"), Some("high"))
    );
    // Two messages of one turn are two paragraphs.
    assert_eq!(client.text(&session, "agent_message_chunk"), "oneOn it.\n\ntwo");
}

#[tokio::test(flavor = "multi_thread")]
async fn approvals_are_asked_and_answered() {
    let (results, client, frames, _) = replay(Scenario::Approvals).await;
    let session = session_of(&results, "new");
    assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({"stopReason": "end_turn"}));
    let asked = client.asked.lock().clone();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0]["toolCall"]["title"], "Run touch b.txt");
    let ids: Vec<&str> =
        asked[0]["options"].as_array().unwrap().iter().map(|o| o["optionId"].as_str().unwrap()).collect();
    assert_eq!(ids, ["accept", "acceptWithExecpolicyAmendment", "decline", "cancel"]);
    assert_eq!(asked[1]["toolCall"]["title"], "Create a.txt");
    assert_eq!(asked[1]["toolCall"]["content"][0]["newText"], "one\n");
    // Allowed once, then the cancelled one declined (the fixture checks the answers codex got).
    let answers: Vec<&Value> = frames.iter().filter(|f| f.get("method").is_none()).map(|f| &f["result"]).collect();
    assert_eq!(answers, [&json!({"decision": "accept"}), &json!({"decision": "decline"})]);

    let updates = client.of(&session);
    let tool = |id: &str| updates.iter().filter(|u| u["toolCallId"] == id).cloned().collect::<Vec<_>>();
    let cmd = tool("call_cmd");
    assert_eq!(cmd[0]["sessionUpdate"], "tool_call");
    assert!(cmd.iter().any(|u| u.pointer("/content/0/content/text") == Some(&json!("touched\n"))));
    assert_eq!(cmd.last().unwrap()["status"], "completed");
    let edit = tool("call_edit");
    assert_eq!(edit.last().unwrap()["status"], "failed");
    let plan = updates.iter().find(|u| u["sessionUpdate"] == "plan").unwrap();
    assert_eq!(plan["entries"][0]["status"], "completed");
}

#[tokio::test(flavor = "multi_thread")]
async fn usage_limits_fail_with_their_reset_time() {
    let (results, _client, _frames, _) = replay(Scenario::UsageLimit).await;
    match result(&results, "prompt") {
        Err(RpcError::Server { message, data, .. }) => {
            assert!(message.contains("usage limit"), "{message}");
            assert_eq!(data, &Some(json!({"openidea": {"usageLimit": {"resetsAtMs": 1_793_200_000_000.0}}})));
        }
        r => panic!("expected a usage limit, got {r:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn subagents_are_sessions_of_their_own() {
    let (results, client, _frames, meta) = replay(Scenario::Subagent).await;
    let session = session_of(&results, "new");
    let child = meta["child"].as_str().unwrap();
    assert_eq!(result(&results, "prompt").as_ref().unwrap(), &json!({"stopReason": "end_turn"}));
    let parent = client.of(&session);
    let cards: Vec<&Value> = parent.iter().filter(|u| u["sessionUpdate"] == "subagent_update").collect();
    assert_eq!(cards[0]["sessionId"], child);
    assert_eq!(cards[0]["title"], "say_hello");
    assert_eq!(cards.last().unwrap()["state"], json!({"state": "idle", "stopReason": "end_turn"}));
    let messages: Vec<&Value> = parent.iter().filter(|u| u["sessionUpdate"] == "session_message").collect();
    assert_eq!(
        (messages[0]["recipientSessionId"].as_str(), messages[0]["content"][0]["text"].as_str()),
        (Some(child), Some("Reply with: Hello"))
    );
    assert_eq!(
        (messages[1]["senderSessionId"].as_str(), messages[1]["content"][0]["text"].as_str()),
        (Some(child), Some("Hello."))
    );
    assert_eq!(client.text(child, "agent_message_chunk"), "Hello.");
    assert_eq!(client.text(&session, "agent_message_chunk"), "Hello.");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_client_going_away_stops_codex_and_codex_exiting_closes_the_client() {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let codex_side = Arc::new(Mutex::new(None::<Peer>));
    let acp = attach(Arc::new(Client::default()), |events| {
        let (or, ow) = tokio::io::split(ours);
        let peer = Peer::connect_framed(or, ow, events, Framing::Lines);
        *codex_side.lock() = Some(peer.clone());
        Ok(peer)
    })
    .unwrap();
    let codex = codex_side.lock().clone().unwrap();
    acp.kill();
    tokio::time::timeout(Duration::from_secs(5), codex.closed()).await.expect("codex is stopped");
    drop(theirs);

    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let acp = attach(Arc::new(Client::default()), |events| {
        let (or, ow) = tokio::io::split(ours);
        Ok(Peer::connect_framed(or, ow, events, Framing::Lines))
    })
    .unwrap();
    drop(theirs);
    tokio::time::timeout(Duration::from_secs(5), acp.closed()).await.expect("the client sees codex exit");
}
