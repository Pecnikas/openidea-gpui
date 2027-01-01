use super::{Harness, load_fixture, replay_cli};
use crate::conversation::timeline::Timeline;
use crate::model::entry::AgentEntry;
use crate::model::task::AgentToolStatus;
use crate::native::claude::cli::Start;
use crate::native::claude::events::{autonomous_state, failure_of, turn_end};
use crate::native::claude::launch::{
    additional_dirs, mcp_config, mcp_off, new_uuid, start_from_json, start_json, user_message, write_mcp_config,
};
use crate::native::claude::permission::{
    ask_questions, explicit_ask, permission_options, permission_result, session_updates,
};
use crate::native::claude::session::belongs;
use crate::native::claude::translate::Translator;
use crate::native::claude::{Turn, TurnEnd, Waiting, history};
use serde_json::{Value, json};
use std::path::PathBuf;

// ---------- pure translations ----------

#[test]
fn prompts_become_user_messages() {
    let m = user_message(
        &json!([
            {"type": "text", "text": "look"},
            {"type": "resource", "resource": {"uri": "file:///p/a.rs", "text": "fn a() {}"}},
            {"type": "resource_link", "uri": "file:///p/b.rs", "name": "b.rs"},
            {"type": "image", "mimeType": "image/png", "data": "AAA"}
        ]),
        "u1",
        false,
    );
    assert_eq!(m["uuid"], "u1");
    assert_eq!(m["origin"], json!({"kind": "human"}));
    assert_eq!(
        m["message"]["content"],
        json!([
            {"type": "text", "text": "look"},
            {"type": "text", "text": "[@a.rs](file:///p/a.rs)"},
            {"type": "text", "text": "[@b.rs](file:///p/b.rs)"},
            {"type": "image", "source": {"type": "base64", "data": "AAA", "media_type": "image/png"}},
            {"type": "text", "text": "\n<context ref=\"file:///p/a.rs\">\nfn a() {}\n</context>"}
        ])
    );
    assert!(new_uuid(true).ends_with(history::STEER_MARK));
    assert!(!new_uuid(false).ends_with(history::STEER_MARK));
}

#[test]
fn native_claude_translates_pdf_resource_blobs_to_document_blocks() {
    let m = user_message(
        &json!([
            {"type": "text", "text": "summarize"},
            {"type": "resource", "resource": {"uri": "file:///p/my%20spec.pdf", "mimeType": "application/pdf", "blob": "JVBERi0="}},
            {"type": "resource", "resource": {"uri": "file:///p/other.bin", "mimeType": "application/octet-stream", "blob": "AAAA"}},
        ]),
        "u2",
        false,
    );
    assert_eq!(
        m["message"]["content"],
        json!([
            {"type": "text", "text": "summarize"},
            {
                "type": "document",
                "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBERi0="},
                "title": "my spec.pdf",
            },
            {"type": "text", "text": "[@other.bin](file:///p/other.bin)"},
        ])
    );
}

#[test]
fn native_claude_passes_the_editor_context_block_as_text() {
    let m = user_message(
        &json!([
            {"type": "text", "text": "fix it"},
            {"type": "text", "text": "<ide-context>\nThe user has a.rs open in the editor.\n</ide-context>",
             "_meta": {"openidea": {"editorContext": true}}},
        ]),
        "u1",
        false,
    );
    assert_eq!(
        m["message"]["content"],
        json!([
            {"type": "text", "text": "fix it"},
            {"type": "text", "text": "<ide-context>\nThe user has a.rs open in the editor.\n</ide-context>"},
        ])
    );
}

fn turn(uuids: &[&str], cancelled: bool) -> Turn {
    Turn {
        uuids: uuids.iter().map(|u| (*u).to_owned()).collect(),
        finished: Vec::new(),
        waiting: Vec::new(),
        done: None,
        cancelled,
        failure: None,
    }
}

#[test]
fn which_result_ends_a_turn() {
    let t = turn(&["a", "b"], false);
    assert!(belongs(&t, &json!({"user_message_uuids": ["b"]})));
    assert!(!belongs(&t, &json!({"user_message_uuids": ["a"]})), "a steer superseded it");
    assert!(belongs(&t, &json!({"subtype": "error_during_execution"})), "names no message");
    assert!(!belongs(&t, &json!({"origin": {"kind": "task-notification"}})), "Claude Code's own turn");
    assert!(belongs(&t, &json!({"origin": {"kind": "human"}, "user_message_uuids": ["b"]})), "the prompt's own result");
    assert!(belongs(&turn(&["a", "b"], true), &json!({"user_message_uuids": ["a"]})));
}

#[test]
fn a_turn_waits_for_a_steer_a_later_one_overtook() {
    let waiting = |uuid: &str| Waiting { uuid: uuid.to_owned(), id: format!("id-{uuid}"), now: false };
    let mut t = turn(&["p", "x", "y"], false);
    t.waiting.push(waiting("x"));
    t.finished = vec!["p".into(), "y".into()];
    assert!(!t.over_after("y"), "x still waits");
    assert!(!belongs(&t, &json!({"user_message_uuids": ["y"]})));

    t.waiting.clear();
    t.finished.push("x".into());
    assert!(t.over_after("x"));
    assert!(t.over_after("y"));

    let mut stopped = turn(&["p", "x"], true);
    stopped.waiting.push(waiting("x"));
    stopped.finished.push("x".into());
    assert!(stopped.over_after("p"), "Stop does not wait for steers");
}

#[test]
fn how_results_end_turns() {
    let t = turn(&["a"], false);
    let end = |r: Value| turn_end(&t, &r, Some(1.5e12));
    assert_eq!(end(json!({"subtype": "success", "stop_reason": "end_turn"})), TurnEnd::Stop("end_turn"));
    assert_eq!(end(json!({"subtype": "success", "stop_reason": "max_tokens"})), TurnEnd::Stop("max_tokens"));
    assert_eq!(
        end(json!({"subtype": "error_during_execution", "is_error": true, "terminal_reason": "aborted_streaming"})),
        TurnEnd::Stop("cancelled")
    );
    assert_eq!(turn_end(&turn(&["a"], true), &json!({"subtype": "success"}), None), TurnEnd::Stop("cancelled"));
    assert_eq!(
        end(
            json!({"subtype": "success", "is_error": true, "api_error_status": 429, "result": "You've hit your limit · resets 3pm"})
        ),
        TurnEnd::Fail {
            message: "You've hit your limit · resets 3pm".into(),
            data: Some(json!({"openidea": {"usageLimit": {"resetsAtMs": 1.5e12}}})),
        }
    );
    let TurnEnd::Fail { message, .. } =
        end(json!({"is_error": true, "api_error_status": 403, "result": "API Error: 403"}))
    else {
        panic!()
    };
    assert!(message.contains("authentication"));
    let TurnEnd::Fail { message, .. } =
        end(json!({"subtype": "error_during_execution", "is_error": true, "errors": ["[ede_diagnostic] x", "boom"]}))
    else {
        panic!()
    };
    assert_eq!(message, "boom");
}

#[test]
fn failures_reported_as_assistant_messages() {
    let synthetic = |text: &str, error: Option<&str>| json!({"type": "assistant", "error": error, "message": {"model": "<synthetic>", "content": [{"type": "text", "text": text}]}});
    let limit = failure_of(&synthetic("You've hit your limit · resets 5pm", Some("rate_limit")), Some(7.0)).unwrap();
    assert_eq!(
        limit,
        TurnEnd::Fail {
            message: "You've hit your limit · resets 5pm".into(),
            data: Some(json!({"openidea": {"usageLimit": {"resetsAtMs": 7.0}}})),
        }
    );
    let TurnEnd::Fail { message, data: None } =
        failure_of(&synthetic("Invalid API key · Please run /login", Some("authentication_failed")), None).unwrap()
    else {
        panic!()
    };
    assert!(message.contains("auth"));
    let real = json!({"type": "assistant", "message": {"model": "claude-haiku-5-5", "content": [{"type": "text", "text": "You've hit your stride"}]}});
    assert_eq!(failure_of(&real, None), None);
}

/// What the CLI sends in `bypassPermissions` for a hook's `ask` and for an `ask` rule.
#[test]
fn a_hook_or_rule_that_asks_is_told_from_an_ordinary_request() {
    let hook = json!({"subtype": "can_use_tool", "tool_name": "Bash", "input": {"command": "touch probe-file"},
        "decision_reason": "confirm this command", "decision_reason_type": "hook",
        "decision_reason_hook_event": "PreToolUse", "decision_reason_hook_source": "settings"});
    assert_eq!(explicit_ask(&hook), Some(json!({"reason": "confirm this command"})));
    let rule = json!({"decision_reason_type": "rule", "decision_reason_rule_source": "userSettings"});
    assert_eq!(explicit_ask(&rule), Some(json!({"reason": null})));
    assert_eq!(explicit_ask(&json!({"tool_name": "Bash"})), None);
    let updates = [json!({"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "ls"}]})];
    let ids = |explicit| -> Vec<Value> {
        permission_options("Bash", explicit, Some(&updates))
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o["optionId"].clone())
            .collect()
    };
    assert_eq!(ids(false), ["allow", "allow-always", "reject"]);
    assert_eq!(ids(true), ["allow", "reject"]);
}

#[test]
fn permission_answers() {
    let input = json!({"command": "ls"});
    let suggestions = json!([{"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "ls"}], "behavior": "allow", "destination": "localSettings"}]);
    let updates = session_updates("Bash", Some(&suggestions));
    let always = permission_result(&input, "t", updates, Some("allow-always"));
    assert_eq!(always["behavior"], "allow");
    assert_eq!(always["updatedPermissions"][0]["destination"], "session");
    assert_eq!(always["updatedInput"], input);
    assert_eq!(permission_result(&input, "t", None, Some("reject"))["behavior"], "deny");
    assert_eq!(permission_result(&input, "t", None, None)["behavior"], "deny");
    let plan = permission_result(&json!({"plan": "p"}), "t", None, Some("plan-accept-edits"));
    assert_eq!(
        plan["updatedPermissions"][0],
        json!({"type": "setMode", "mode": "acceptEdits", "destination": "session"})
    );
}

#[test]
fn allowing_for_the_session_names_what_it_allows() {
    let always = |name: &str, suggestions: Option<&Value>| -> Option<String> {
        let updates = session_updates(name, suggestions);
        let options = permission_options(name, false, updates.as_deref());
        let option = options.as_array().unwrap().iter().find(|o| o["optionId"] == "allow-always")?.clone();
        option["name"].as_str().map(str::to_owned)
    };
    // Nothing to remember: a rule for the whole tool would allow every later command.
    assert_eq!(always("Bash", None), None);
    assert_eq!(always("Bash", Some(&json!([]))), None);
    assert_eq!(always("mcp__db__query", None).as_deref(), Some("Allow for this session: mcp__db__query"));
    let suggestions = json!([
        {"type": "addRules", "rules": [{"toolName": "Bash", "ruleContent": "touch a.txt"}], "behavior": "allow"},
        {"type": "addDirectories", "directories": ["/srv"], "destination": "userSettings"},
        {"type": "setMode", "mode": "acceptEdits", "destination": "localSettings"},
    ]);
    assert_eq!(
        always("Bash", Some(&suggestions)).as_deref(),
        Some("Allow for this session: Bash(touch a.txt), access to /srv, acceptEdits mode")
    );
    let updates = session_updates("Bash", Some(&suggestions)).unwrap();
    assert!(updates.iter().all(|u| u["destination"] == "session"));
}

#[test]
fn pending_starts_round_trip() {
    for s in [
        Start::New { id: "a".into() },
        Start::Resume { id: "a".into(), at: Some("u".into()) },
        Start::Fork { from: "a".into(), id: "b".into(), at: None },
    ] {
        assert_eq!(start_from_json(&start_json(&s)), Some(s));
    }
}

#[test]
fn api_retries_are_announced() {
    let mut t = Translator::new("s", PathBuf::from("/w"), true);
    let out = t.on_message(&json!({"type": "system", "subtype": "api_retry", "attempt": 3, "max_retries": 10,
        "retry_delay_ms": 4000, "error_status": null, "error": "Connection error."}));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].session, "s");
    assert_eq!(
        out[0].update,
        json!({"sessionUpdate": crate::acp::openidea::RETRY_UPDATE, "attempt": 3, "maxRetries": 10, "retryDelayMs": 4000,
            "error": "Connection error."})
    );
}

#[test]
fn a_turnless_session_state_is_autonomous() {
    let state = |state: &str| {
        autonomous_state(&json!({
            "type": "system", "subtype": "session_state_changed", "state": state,
        }))
    };
    assert_eq!(state("running"), Some(true));
    assert_eq!(state("idle"), Some(false));
    assert_eq!(state("requires_action"), None);
    assert_eq!(autonomous_state(&json!({"type": "system", "subtype": "task_notification"})), None);
    assert_eq!(autonomous_state(&json!({"type": "result", "origin": {"kind": "human"}})), None);
    assert_eq!(
        autonomous_state(&json!({
            "type": "system", "subtype": "status", "status": "requesting", "parent_tool_use_id": "child",
        })),
        None
    );
}

#[test]
fn background_tasks_are_announced_wholesale() {
    let mut t = Translator::new("s", PathBuf::from("/w"), true);
    let tasks = json!([{"task_id": "bsh1", "task_type": "local_bash", "description": "sleep 900"}]);
    let out = t.on_message(&json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks}));
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].session, "s");
    let mut reported = tasks;
    reported[0][crate::acp::openidea::OUTPUT_PATH] = Value::Null;
    assert_eq!(
        out[0].update,
        json!({"sessionUpdate": crate::acp::openidea::BACKGROUND_TASKS_UPDATE, "tasks": reported})
    );
    // The list is replaced with every report: an empty one says every task is done.
    let out = t.on_message(&json!({"type": "system", "subtype": "background_tasks_changed", "tasks": []}));
    assert_eq!(out[0].update, json!({"sessionUpdate": crate::acp::openidea::BACKGROUND_TASKS_UPDATE, "tasks": []}));
}

#[test]
fn streamed_text_is_not_sent_twice() {
    let mut t = Translator::new("s", PathBuf::from("/w"), true);
    let se = |event: Value| json!({"type": "stream_event", "parent_tool_use_id": null, "event": event});
    let mut out = Vec::new();
    out.extend(t.on_message(&se(
        json!({"type": "message_start", "message": {"id": "m1", "model": "x", "usage": {"input_tokens": 10}}}),
    )));
    out.extend(t.on_message(&se(
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": ""}}),
    )));
    out.extend(t.on_message(&se(
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "thinking_delta", "thinking": "hm"}}),
    )));
    out.extend(t.on_message(&se(
        json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
    )));
    out.extend(t.on_message(&se(
        json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Hel"}}),
    )));
    // The whole message: its thinking, then its text (one more piece than streamed).
    let whole = |content: Value| {
        json!({"type": "assistant", "parent_tool_use_id": null,
        "message": {"id": "m1", "model": "x", "content": content, "usage": {"input_tokens": 10, "output_tokens": 5}}})
    };
    out.extend(t.on_message(&whole(json!([{"type": "thinking", "thinking": "hm"}]))));
    out.extend(t.on_message(&whole(json!([{"type": "text", "text": "Hello"}]))));
    let texts: Vec<(&str, &str)> = out
        .iter()
        .filter_map(|u| Some((u.update["sessionUpdate"].as_str()?, u.update["content"]["text"].as_str()?)))
        .collect();
    assert_eq!(texts, [("agent_thought_chunk", "hm"), ("agent_message_chunk", "Hel"), ("agent_message_chunk", "lo")]);
    // Usage needs the window, which a result reports.
    let usage = t.on_result(&json!({"modelUsage": {"x": {"contextWindow": 1000}}}));
    assert_eq!(usage[0].update, json!({"sessionUpdate": "usage_update", "used": 15, "size": 1000}));
}

#[test]
fn a_compaction_replaces_the_context_usage() {
    let mut t = Translator::new("s", PathBuf::from("/w"), true);
    let assistant = json!({"type": "assistant", "parent_tool_use_id": null,
        "message": {"id": "m1", "model": "x", "content": [], "usage": {"input_tokens": 900, "output_tokens": 50}}});
    t.on_message(&assistant);
    let result = json!({"modelUsage": {"x": {"contextWindow": 1000}}});
    assert_eq!(t.on_result(&result)[0].update["used"], 950);
    let boundary = |meta: Value| json!({"type": "system", "subtype": "compact_boundary", "compact_metadata": meta});
    let out = t.on_message(&boundary(json!({"trigger": "manual", "pre_tokens": 950, "post_tokens": 120})));
    assert_eq!(out[0].update, json!({"sessionUpdate": "usage_update", "used": 120, "size": 1000}));
    // The `/compact` turn's result reports what compaction left, not the count from before.
    assert_eq!(t.on_result(&result)[0].update["used"], 120);
    // Without `post_tokens` nothing is known yet (the driver asks): the stale count stays out.
    let out = t.on_message(&boundary(json!({"trigger": "auto", "pre_tokens": 950})));
    assert!(out.iter().all(|u| u.update["sessionUpdate"] != "usage_update"));
    assert!(t.on_result(&result).is_empty());
}

/// The compaction rows a conversation shows after the updates of `t` for `messages`.
fn compaction_rows(t: &mut Translator, timeline: &mut Timeline, messages: &[Value]) -> Vec<AgentEntry> {
    for msg in messages {
        let updates = match msg["type"].as_str() {
            Some("system") if msg["subtype"] == "status" => t.on_compact_status(msg, false).into_iter().collect(),
            Some("result") => t.on_result(msg),
            _ => t.on_message(msg),
        };
        for u in updates {
            timeline.apply(&u.update);
        }
    }
    timeline.entries.iter().filter(|e| matches!(e, AgentEntry::Tool { compaction: Some(_), .. })).cloned().collect()
}

fn compact_status(status: Value) -> Value {
    let mut msg = json!({"type": "system", "subtype": "status", "status": null, "uuid": "s", "session_id": "s"});
    msg.as_object_mut().unwrap().extend(status.as_object().unwrap().clone());
    msg
}

fn compact_boundary(uuid: &str, meta: Value) -> Value {
    json!({"type": "system", "subtype": "compact_boundary", "uuid": uuid, "session_id": "s", "compact_metadata": meta})
}

/// (status, tokens before, tokens after, stopped, whether its duration is known) of a row.
fn compaction_state(e: &AgentEntry) -> (AgentToolStatus, Option<u32>, Option<u32>, bool, bool) {
    let AgentEntry::Tool { status, compaction: Some(c), started_ms, ended_ms, .. } = e else { panic!("{e:?}") };
    (*status, c.pre_tokens, c.post_tokens, c.stopped, started_ms.is_some() && ended_ms.is_some())
}

#[test]
fn compactions_show_as_one_row_each_with_their_tokens() {
    let (mut t, mut timeline) = (Translator::new("s", PathBuf::from("/w"), true), Timeline::default());
    let start = compact_status(json!({"status": "compacting"}));
    let done = compact_status(json!({"compact_result": "success"}));
    // Claude Code repeats `compacting` while it runs; a mode change meanwhile ends nothing.
    let mode = compact_status(json!({"permissionMode": "plan"}));
    let rows = compaction_rows(&mut t, &mut timeline, &[start.clone(), start.clone(), mode]);
    assert_eq!(
        rows.iter().map(compaction_state).collect::<Vec<_>>(),
        [(AgentToolStatus::Running, None, None, false, false)]
    );
    let first = compact_boundary("b1", json!({"trigger": "manual", "pre_tokens": 120_000, "post_tokens": 32_000}));
    let rows = compaction_rows(&mut t, &mut timeline, &[done.clone(), first]);
    let one = (AgentToolStatus::Completed, Some(120_000), Some(32_000), false, true);
    assert_eq!(rows.iter().map(compaction_state).collect::<Vec<_>>(), [one]);
    // The next one, with its boundary ahead of its result.
    let second = compact_boundary("b2", json!({"trigger": "auto", "pre_tokens": 90_000, "post_tokens": 20_000}));
    let rows = compaction_rows(&mut t, &mut timeline, &[start, second, done]);
    let two = (AgentToolStatus::Completed, Some(90_000), Some(20_000), false, true);
    assert_eq!(rows.iter().map(compaction_state).collect::<Vec<_>>(), [one, two]);
}

#[test]
fn a_compaction_nobody_saw_start_shows_only_a_reported_duration() {
    let (mut t, mut timeline) = (Translator::new("s", PathBuf::from("/w"), true), Timeline::default());
    let rows = compaction_rows(
        &mut t,
        &mut timeline,
        &[
            compact_boundary("b1", json!({"trigger": "auto", "pre_tokens": 90_000})),
            compact_boundary(
                "b2",
                json!({"trigger": "auto", "pre_tokens": 90_000, "post_tokens": 9_000, "duration_ms": 4200}),
            ),
        ],
    );
    assert_eq!(
        rows.iter().map(compaction_state).collect::<Vec<_>>(),
        [
            (AgentToolStatus::Completed, Some(90_000), None, false, false),
            (AgentToolStatus::Completed, Some(90_000), Some(9_000), false, true)
        ]
    );
    let AgentEntry::Tool { started_ms: Some(from), ended_ms: Some(to), .. } = &rows[1] else { panic!() };
    assert_eq!((to - from).round(), 4200.0);
}

#[test]
fn a_failed_compaction_says_why_and_the_next_one_gets_its_own_row() {
    let (mut t, mut timeline) = (Translator::new("s", PathBuf::from("/w"), true), Timeline::default());
    let failed =
        compact_status(json!({"compact_result": "failed", "compact_error": "Not enough messages to compact."}));
    let rows =
        compaction_rows(&mut t, &mut timeline, &[compact_status(json!({"status": "compacting"})), failed.clone()]);
    assert_eq!(rows.len(), 1);
    let AgentEntry::Tool { status, output, compaction: Some(c), .. } = &rows[0] else { panic!() };
    assert_eq!((*status, c.stopped), (AgentToolStatus::Failed, false));
    assert_eq!(output.as_deref(), Some("Not enough messages to compact."));
    // Refused before it started, in a later turn.
    t.new_turn();
    let rows = compaction_rows(&mut t, &mut timeline, &[failed]);
    assert_eq!(rows.len(), 2);
    assert_eq!(compaction_state(&rows[1]).0, AgentToolStatus::Failed);
    // The conversation goes on; a boundary now is another compaction's.
    let said = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m", "content": [{"type": "text", "text": "ok"}]}});
    let rows = compaction_rows(&mut t, &mut timeline, &[said, compact_boundary("b", json!({"pre_tokens": 9}))]);
    assert_eq!(rows.len(), 3);
}

#[test]
fn a_cut_off_compaction_stops_and_a_late_boundary_completes_it() {
    let start = compact_status(json!({"status": "compacting"}));
    let stopped = (AgentToolStatus::Failed, None, None, true, true);
    // Its turn ends with nothing more about it, or Claude Code gives up, or the user stopped it.
    for end in [
        json!({"type": "result"}),
        compact_status(json!({})),
        compact_status(json!({"compact_result": "failed", "compact_error": "aborted"})),
    ] {
        let (mut t, mut timeline) = (Translator::new("s", PathBuf::from("/w"), true), Timeline::default());
        let rows = compaction_rows(&mut t, &mut timeline, &[start.clone(), end.clone()]);
        assert_eq!(rows.iter().map(compaction_state).collect::<Vec<_>>(), [stopped], "{end}");
        let late = compact_boundary("b", json!({"pre_tokens": 100, "post_tokens": 10}));
        let rows = compaction_rows(&mut t, &mut timeline, &[late]);
        let done = (AgentToolStatus::Completed, Some(100), Some(10), false, true);
        assert_eq!(rows.iter().map(compaction_state).collect::<Vec<_>>(), [done], "{end}");
    }
    let mut t = Translator::new("s", PathBuf::from("/w"), true);
    t.on_compact_status(&start, false);
    let failed = compact_status(json!({"compact_result": "failed", "compact_error": "Request was aborted."}));
    let update = t.on_compact_status(&failed, true).unwrap().update;
    assert_eq!(update["_meta"]["openidea"]["compaction"]["stopped"], true);
    assert_eq!(update.get("content"), None);
}

#[test]
fn claude_codes_own_window_wins_over_the_results_context_window() {
    let mut t = Translator::new("s", PathBuf::from("/w"), true);
    let assistant = |model: &str| {
        json!({"type": "assistant", "parent_tool_use_id": null,
        "message": {"id": "m1", "model": model, "content": [], "usage": {"input_tokens": 900, "output_tokens": 100}}})
    };
    t.on_message(&assistant("x"));
    let result = json!({"modelUsage": {"x": {"contextWindow": 1_000_000}, "y": {"contextWindow": 200_000}}});
    assert_eq!(t.on_result(&result)[0].update["size"], 1_000_000);
    // `get_context_usage` reports the window Claude Code compacts against.
    assert_eq!(t.on_context_usage(1000, 400_000).update["size"], 400_000);
    assert_eq!(t.on_result(&result)[0].update["size"], 400_000);
    // Another model: its own window again until Claude Code reports one for it.
    t.on_message(&assistant("y"));
    assert_eq!(t.on_result(&result)[0].update["size"], 200_000);
}

#[test]
fn rate_limits_and_cost() {
    let mut t = Translator::new("s", PathBuf::from("/w"), false);
    let info = json!({"status": "allowed", "rateLimitType": "five_hour", "unifiedWindows": {
        "five_hour": {"utilization": 0.19, "resetsAt": 100, "status": "allowed"},
        "seven_day": {"utilization": 0.09, "resetsAt": 200, "status": "allowed"},
    }});
    let limits = t.on_rate_limit(&info).unwrap();
    assert_eq!(limits.session, "s");
    assert_eq!(limits.update["sessionUpdate"], crate::acp::openidea::LIMITS_UPDATE);
    let windows: Vec<(&str, i64, f64)> = limits.update["limits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["window"].as_str().unwrap(),
                l["usedPercent"].as_f64().unwrap().round() as i64,
                l["resetsMs"].as_f64().unwrap(),
            )
        })
        .collect();
    assert_eq!(windows, [("five_hour", 19, 100_000.0), ("seven_day", 9, 200_000.0)]);
    // Older versions report the window that applies, alone.
    let single = t.on_rate_limit(&json!({"rateLimitType": "seven_day", "utilization": 0.5})).unwrap();
    assert_eq!(single.update["limits"], json!([{"window": "seven_day", "usedPercent": 50.0, "resetsMs": null}]));
    assert_eq!(t.on_rate_limit(&json!({"status": "allowed", "resetsAt": 100})), None, "no utilization, no update");

    t.used = Some(10);
    let usage = t.on_result(&json!({"total_cost_usd": 0.5, "modelUsage": {"x": {"contextWindow": 1000}}}));
    assert_eq!(usage[0].update["cost"], json!({"amount": 0.5, "currency": "USD"}));
}

#[test]
fn tool_calls_plans_and_subagents() {
    let mut t = Translator::new("s", PathBuf::from("/w"), true);
    let assistant = |parent: Value, content: Value| json!({"type": "assistant", "parent_tool_use_id": parent, "message": {"id": "m", "model": "x", "content": content}});
    let user = |parent: Value, content: Value, structured: Value| json!({"type": "user", "parent_tool_use_id": parent, "message": {"role": "user", "content": content}, "tool_use_result": structured});
    let todo = t.on_message(&assistant(
        Value::Null,
        json!([{"type": "tool_use", "id": "td", "name": "TodoWrite", "input": {"todos": [{"content": "a", "status": "pending"}]}}]),
    ));
    assert_eq!(todo[0].update["sessionUpdate"], "plan");
    let launch = t.on_message(&assistant(
        Value::Null,
        json!([{"type": "tool_use", "id": "ag", "name": "Agent", "input": {"description": "Look", "subagent_type": "Explore", "prompt": "find it"}}]),
    ));
    let kinds: Vec<(&str, &str)> =
        launch.iter().map(|u| (u.session.as_str(), u.update["sessionUpdate"].as_str().unwrap())).collect();
    assert_eq!(kinds, [("s", "subagent_update"), ("s", "session_message"), ("ag", "session_message")]);
    t.on_message(&json!({"type": "system", "subtype": "task_started", "task_id": "a1", "tool_use_id": "ag", "task_type": "local_agent"}));
    assert_eq!(t.session_of_agent(Some("a1")), "ag");
    assert_eq!(t.agent_of("ag").as_deref(), Some("a1"));
    // The subagent's own tool call goes to its session.
    let inner = t.on_message(&assistant(
        json!("ag"),
        json!([{"type": "tool_use", "id": "b1", "name": "Bash", "input": {"command": "ls"}}]),
    ));
    assert_eq!((inner[0].session.as_str(), inner[0].update["sessionUpdate"].as_str()), ("ag", Some("tool_call")));
    let done = t.on_message(&user(
        json!("ag"),
        json!([{"type": "tool_result", "tool_use_id": "b1", "content": "x"}]),
        json!({"stdout": "x", "stderr": ""}),
    ));
    assert_eq!(done[0].update["status"], "completed");
    t.on_message(&assistant(json!("ag"), json!([{"type": "text", "text": "It is x"}])));
    // Launched in the background: it reports in a task notification.
    let launched = t.on_message(&user(
        Value::Null,
        json!([{"type": "tool_result", "tool_use_id": "ag", "content": "Async agent launched"}]),
        json!({"status": "async_launched"}),
    ));
    assert!(launched.is_empty());
    let finished = t.on_message(
        &json!({"type": "system", "subtype": "task_notification", "tool_use_id": "ag", "status": "completed"}),
    );
    assert_eq!(finished[0].update["state"], json!({"state": "idle", "stopReason": "end_turn"}));
    assert_eq!(finished[1].update["content"][0]["text"], "It is x");
    assert_eq!(finished[1].update["senderSessionId"], "ag");
}

#[tokio::test]
async fn questions_go_out_as_one_request() {
    let questions = json!([
        {"header": "Files", "question": "Where should they live?", "multiSelect": false,
         "options": [{"label": "Local", "description": "Kept out of git"}, {"label": "Committed", "description": "In the repo"}]},
        {"header": "Checks", "question": "Which checks?", "multiSelect": true,
         "options": [{"label": "Lint", "description": ""}, {"label": "Tests", "description": ""}]},
    ]);
    let input = json!({ "questions": questions });
    let asked = std::sync::Mutex::new(Vec::new());
    let reply = json!({"Where should they live?": ["Local"], "Which checks?": ["Lint", "Tests"]}).to_string();
    let answers = json!({"Where should they live?": "Local", "Which checks?": "Lint, Tests"});
    let result = ask_questions(&input, &json!({"toolCallId": "t"}), |call, options| {
        asked.lock().unwrap().push((call, options));
        let reply = reply.clone();
        async move { Some(reply) }
    })
    .await;
    assert_eq!(result, Some(answers));
    let asked = asked.into_inner().unwrap();
    assert_eq!(asked.len(), 1);
    let (call, options) = &asked[0];
    assert_eq!(call["title"], "Where should they live?");
    assert_eq!(call["_meta"]["questions"], questions);
    assert_eq!(options[0]["optionId"], "reject");
}

#[tokio::test]
async fn answers_keep_claude_codes_format_with_other_text() {
    let input = json!({"questions": [
        {"question": "Which cache?", "multiSelect": false, "options": [{"label": "Redis"}, {"label": "None"}]},
        {"question": "Which checks?", "multiSelect": true, "options": [{"label": "Lint"}, {"label": "Tests"}]},
        {"question": "Which stores?", "multiSelect": true, "options": [{"label": "Disk"}, {"label": "S3"}]},
    ]});
    let reply = json!({
        "Which cache?": ["Memcached, for now"],
        "Which checks?": ["Lint", "Tests"],
        "Which stores?": ["Disk", "Redis, not Memcached", "a \"cold\" tier"],
    })
    .to_string();
    let result = ask_questions(&input, &json!({}), |_, _| {
        let reply = reply.clone();
        async move { Some(reply) }
    })
    .await;
    assert_eq!(
        result,
        Some(json!({
            "Which cache?": "Memcached, for now",
            "Which checks?": "Lint, Tests",
            "Which stores?": "Disk, \"Redis, not Memcached\", \"a \\\"cold\\\" tier\"",
        }))
    );
}

#[tokio::test]
async fn skipped_questions_have_no_answers() {
    let input = json!({"questions": [{"question": "Which?", "options": [{"label": "A"}]}]});
    let skipped = ask_questions(&input, &json!({}), |_, _| async { Some("reject".to_owned()) }).await;
    assert_eq!(skipped, None);
    let cancelled = ask_questions(&input, &json!({}), |_, _| async { None }).await;
    assert_eq!(cancelled, None);
}

#[test]
fn servers_switched_off_become_disallowed_tools() {
    assert!(mcp_off(&json!({})).is_empty());
    let off = mcp_off(&json!({ "_meta": { "openidea": { "mcpServersOff": ["github", "my server.v2"] } } }));
    assert_eq!(off, ["mcp__github", "mcp__my_server_v2"]);
}

#[test]
fn mcp_servers_become_an_mcp_config() {
    assert_eq!(mcp_config(&json!({ "mcpServers": [] })), None);
    assert_eq!(mcp_config(&json!({})), None);
    let config = mcp_config(&json!({ "mcpServers": [
        { "type": "http", "name": "openidea", "url": "http://127.0.0.1:1/mcp",
          "headers": [{ "name": "Authorization", "value": "Bearer t" }] },
        { "name": "local", "command": "srv", "args": ["-x"], "env": [{ "name": "K", "value": "V" }] },
    ] }))
    .unwrap();
    let v: Value = serde_json::from_str(&config).unwrap();
    assert_eq!(
        v["mcpServers"]["openidea"],
        json!({ "type": "http", "url": "http://127.0.0.1:1/mcp", "headers": { "Authorization": "Bearer t" } })
    );
    assert_eq!(v["mcpServers"]["local"], json!({ "command": "srv", "args": ["-x"], "env": { "K": "V" } }));

    let path = write_mcp_config(&config).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), config);
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions()) & 0o077, 0);
    let kept = path.to_path_buf();
    drop(path);
    assert!(!kept.exists());
}

#[test]
fn additional_directories_are_read_from_the_session_params() {
    let params = json!({ "cwd": "/w/api", "additionalDirectories": ["/w/web", 3, "/w/docs"] });
    assert_eq!(additional_dirs(&params), ["/w/web", "/w/docs"]);
    assert!(additional_dirs(&json!({ "cwd": "/w/api" })).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ephemeral_session_is_not_saved() {
    let cli = replay_cli(load_fixture("simple"));
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cwd_path = std::fs::canonicalize(cwd.path()).unwrap();
    let h =
        Harness::connect(cli.clone(), config.path().into(), config.path().join("pending"), cwd_path, Vec::new()).await;
    let params = json!({ "cwd": h.cwd, "mcpServers": [], "_meta": { "openidea": { "ephemeral": true } } });
    h.request("session/new", params).await.unwrap();
    let args = cli.launched.lock()[0].clone();
    assert!(args.contains(&"--no-session-persistence".to_owned()), "{args:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn session_merges_skills_and_memory_into_claude_settings_and_add_dir_env() {
    let cli = replay_cli(load_fixture("simple"));
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cwd_path = std::fs::canonicalize(cwd.path()).unwrap();
    let h =
        Harness::connect(cli.clone(), config.path().into(), config.path().join("pending"), cwd_path, Vec::new()).await;
    let params = json!({
        "cwd": h.cwd,
        "mcpServers": [],
        "_meta": {
            "openidea": {
                "skills": {
                    "claudeAddDir": "/tmp/farm-skills",
                    "claudeSettings": "{\"skillOverrides\":{\"tdd\":\"user-invocable-only\"}}"
                },
                "memory": {
                    "autoMemory": "readOnly",
                    "claudeAutoMemory": false,
                    "claudeMdExcludes": ["/repo/CLAUDE.local.md"],
                    "claudeInstructionFiles": "claude-md-and-agents-md",
                    "claudeAddDir": "/tmp/farm-memory",
                    "claudeAdditionalDirsClaudeMd": true
                }
            }
        }
    });
    h.request("session/new", params).await.unwrap();
    let args = cli.launched.lock()[0].clone();
    assert!(args.windows(2).any(|w| w == ["--add-dir", "/tmp/farm-skills"]), "{args:?}");
    assert!(args.windows(2).any(|w| w == ["--add-dir", "/tmp/farm-memory"]), "{args:?}");
    let settings_idx = args.iter().position(|a| a == "--settings").expect("--settings flag");
    let parsed: Value = serde_json::from_str(&args[settings_idx + 1]).unwrap();
    assert_eq!(parsed["skillOverrides"]["tdd"], "user-invocable-only");
    assert_eq!(parsed["autoMemoryEnabled"], false);
    assert_eq!(parsed["claudeMdExcludes"], json!(["/repo/CLAUDE.local.md"]));
    assert_eq!(
        parsed["pluginConfigs"]["cc-plugin-agents-md@builtin"]["options"]["instructionFiles"],
        "claude-md-and-agents-md"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn session_merges_memory_settings_without_plugin_dir_or_plugin_config_injection() {
    let cli = replay_cli(load_fixture("simple"));
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cwd_path = std::fs::canonicalize(cwd.path()).unwrap();
    let h =
        Harness::connect(cli.clone(), config.path().into(), config.path().join("pending"), cwd_path, Vec::new()).await;
    let params = json!({
        "cwd": h.cwd,
        "mcpServers": [],
        "_meta": {
            "openidea": {
                "memory": {
                    "claudeInstructionFiles": "claude-md-and-agents-md"
                },
                "plugins": { "activePlugins": ["azure", "linear@mkt"] }
            }
        }
    });
    h.request("session/new", params).await.unwrap();
    let args = cli.launched.lock()[0].clone();
    assert!(!args.iter().any(|a| a == "--plugin-dir"), "{args:?}");
    let settings_idx = args.iter().position(|a| a == "--settings").expect("--settings flag");
    let parsed: Value = serde_json::from_str(&args[settings_idx + 1]).unwrap();
    assert_eq!(
        parsed["pluginConfigs"]["cc-plugin-agents-md@builtin"]["options"]["instructionFiles"],
        "claude-md-and-agents-md"
    );
    assert!(parsed["pluginConfigs"]["azure"].is_null());
}
