use super::{Client, Scenario, load, models, replay_transcript, result, text};
use crate::model::entry::AgentEntry;
use crate::model::task::AgentToolStatus;
use crate::native::codex::commands::BuiltinCommand;
use crate::native::codex::translate::{
    COLLABORATION_MODE, DEFAULT_COLLABORATION_MODE, EFFORT, Failure, MAX_OUTPUT, MODE, MODEL, Mode,
    PLAN_COLLABORATION_MODE, Settings, answer_of, classify, collaboration_mode, command_approval_title, config_options,
    decisions, error_message, file_approval_title, history, plan, reasoning_text, tail, tool_call, usage, user_input,
};
use crate::native::codex::turn::stop_reason;
use crate::native::codex::{CodexShim, Thread, commands};
use ide_jsonrpc::{RpcError, codes};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

#[test]
fn settings_follow_the_thread_and_the_models() {
    let models = models();
    let result = json!({"model": "big", "reasoningEffort": null, "approvalPolicy": "untrusted",
        "sandbox": {"type": "workspaceWrite"}});
    let mut s = Settings::of(&result, &models);
    assert_eq!(
        s,
        Settings {
            model: "big".into(),
            effort: Some("low".into()),
            service_tier: None,
            fast_override: None,
            mode: Mode::Ask,
            reports_reviewer: false,
            collaboration_mode: DEFAULT_COLLABORATION_MODE.into(),
            collaboration_mode_override: None,
        }
    );

    let options = config_options(&models, &s);
    let ids: Vec<&str> = options.as_array().unwrap().iter().map(|o| o["id"].as_str().unwrap()).collect();
    assert_eq!(ids, [MODEL, EFFORT, MODE, COLLABORATION_MODE]);
    // The modes carry the names IntelliJ IDEA gives Codex's modes; their ids are what tasks store.
    let modes: Vec<(&str, &str)> = options[2]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| (o["value"].as_str().unwrap(), o["name"].as_str().unwrap()))
        .collect();
    assert_eq!(
        modes,
        [
            ("read-only", "Read-only"),
            ("ask", "Ask"),
            ("auto", "Workspace access"),
            ("auto-review", "Auto review"),
            ("full-access", "Full access"),
        ]
    );
    assert_eq!(options[0]["options"].as_array().unwrap().len(), 2, "hidden models are left out");
    assert_eq!(options[1]["category"], "thought_level");
    assert_eq!(options[1]["options"][1]["name"], "Extra high");
    assert_eq!(options[2]["currentValue"], "ask");
    assert_eq!(options[3]["currentValue"], "default");

    // A model without efforts drops the option; its slug is what codex gets.
    s.set(&models, MODEL, "plain").unwrap();
    assert_eq!((s.effort.as_deref(), s.model_slug(&models).as_str()), (None, "plain-slug"));
    assert_eq!(config_options(&models, &s).as_array().unwrap().len(), 3);
    assert!(s.set(&models, EFFORT, "low").is_err());
    assert!(s.set(&models, MODEL, "nope").is_err());
    // A typed model codex doesn't list (a relay's) is sent as written, without another model's effort.
    let mut relay = Settings::of(&result, &models);
    relay.set_unlisted_model("relay/glm-6");
    assert_eq!((relay.effort.as_deref(), relay.model_slug(&models).as_str()), (None, "relay/glm-6"));
    let options = config_options(&models, &relay);
    assert_eq!(options[0]["currentValue"], "relay/glm-6");
    assert_eq!(options[0]["options"][2], json!({"value": "relay/glm-6", "name": "relay/glm-6"}));
    assert_eq!(options[1]["id"], MODE, "no effort is made up for it");
    s.set(&models, MODE, "full-access").unwrap();
    assert_eq!((s.mode.approval_policy(), s.mode.sandbox_policy()), ("never", json!({"type": "dangerFullAccess"})));
    s.set(&models, COLLABORATION_MODE, PLAN_COLLABORATION_MODE).unwrap();
    assert_eq!(collaboration_mode(&s, &models)["mode"], PLAN_COLLABORATION_MODE);
    s.set(&models, COLLABORATION_MODE, DEFAULT_COLLABORATION_MODE).unwrap();
    assert_eq!(collaboration_mode(&s, &models)["mode"], DEFAULT_COLLABORATION_MODE);

    // A model codex runs that it doesn't list is still offered.
    let s = Settings::of(&json!({"model": "custom", "sandbox": {"type": "readOnly"}}), &models);
    assert_eq!(s.mode, Mode::ReadOnly);
    let options = config_options(&models, &s);
    assert_eq!(options[0]["options"][2], json!({"value": "custom", "name": "custom"}));
}

#[test]
fn prompts_become_user_input() {
    let input = user_input(&json!([
        {"type": "text", "text": "fix it"},
        {"type": "resource", "resource": {"uri": "file:///p/a%20b.rs", "text": "fn x() {}"}},
        {"type": "resource_link", "uri": "file:///p/big.bin", "name": "big.bin"},
        {"type": "image", "mimeType": "image/jpeg", "data": "AAA"},
        {"type": "audio", "data": "x"}
    ]));
    assert_eq!(
        input,
        vec![
            json!({"type": "text", "text": "fix it"}),
            json!({"type": "text", "text": "<file path=\"/p/a b.rs\">\nfn x() {}\n</file>"}),
            json!({"type": "text", "text": "/p/big.bin"}),
            json!({"type": "image", "url": "data:image/jpeg;base64,AAA"}),
        ]
    );

    // Blob resources fall back to their file path rather than being dropped.
    let blob_input = user_input(&json!([
        {"type": "resource", "resource": {"uri": "file:///p/my%20spec.pdf", "mimeType": "application/pdf", "blob": "JVBERi0="}},
    ]));
    assert_eq!(blob_input, vec![json!({"type": "text", "text": "/p/my spec.pdf"})]);
}

#[test]
fn native_codex_passes_the_editor_context_block_as_text() {
    let input = user_input(&json!([
        {"type": "text", "text": "fix it"},
        {"type": "text", "text": "<ide-context>\nThe user has a.rs open in the editor.\n</ide-context>",
         "_meta": {"openidea": {"editorContext": true}}},
    ]));
    assert_eq!(
        input,
        vec![
            json!({"type": "text", "text": "fix it"}),
            json!({"type": "text", "text": "<ide-context>\nThe user has a.rs open in the editor.\n</ide-context>"}),
        ]
    );
}

#[test]
fn compact_is_recognized_with_completion_whitespace_and_attachments() {
    // Completion leaves trailing whitespace and images can remain in the prompt. The first
    // text block still names the command; unknown slash-shaped text continues normally.
    assert_eq!(commands::parse(&text("/compact")).unwrap().command, BuiltinCommand::Compact);
    assert_eq!(commands::parse(&text("  /compact \n")).unwrap().command, BuiltinCommand::Compact);
    assert_eq!(commands::parse(&text("/compact now")).unwrap().rest, "now");
    let prompt = json!([{"type": "text", "text": "/compact"}, {"type": "image", "data": "AA=="}]);
    assert_eq!(commands::parse(&prompt).unwrap().command, BuiltinCommand::Compact);
    assert!(commands::parse(&text("x/compact")).is_none());
}

#[test]
fn commands_are_titled_by_what_they_do() {
    let cmd = |actions: Value| {
        json!({"id": "c", "type": "commandExecution", "command": "/bin/zsh -lc 'x'", "cwd": "/p",
            "status": "inProgress", "commandActions": actions})
    };
    let call = tool_call(
        &cmd(json!([{"type": "read", "command": "cat a.rs", "name": "a.rs", "path": "/p/a.rs"}])),
        false,
        Some("/p"),
        None,
    )
    .unwrap();
    assert_eq!((call["title"].as_str(), call["kind"].as_str()), (Some("Read a.rs"), Some("read")));
    assert_eq!(call["locations"], json!([{"path": "/p/a.rs"}]));
    let call = tool_call(
        &cmd(json!([{"type": "search", "command": "rg x src", "query": "x", "path": "/p/src"}])),
        false,
        Some("/p"),
        None,
    )
    .unwrap();
    assert_eq!(call["title"], "Search x in src");
    let call = tool_call(&cmd(json!([{"type": "unknown", "command": "cargo test"}])), false, None, Some("ok")).unwrap();
    assert_eq!(
        (call["title"].as_str(), call["kind"].as_str(), call["status"].as_str()),
        (Some("cargo test"), Some("execute"), Some("in_progress"))
    );
    assert_eq!(call["content"][0]["content"]["text"], "ok");

    let mut done = cmd(json!([]));
    done["status"] = json!("declined");
    done["exitCode"] = json!(1);
    let call = tool_call(&done, true, None, None).unwrap();
    assert_eq!((call["sessionUpdate"].as_str(), call["status"].as_str()), (Some("tool_call_update"), Some("failed")));
    assert_eq!(call["title"], "/bin/zsh -lc 'x'");
    assert_eq!(call["rawOutput"], json!({"exitCode": 1}));
}

#[test]
fn a_windows_powershell_command_keeps_its_raw_line_and_an_unwrapped_title() {
    let raw = r#""C:\Program Files\PowerShell\7\pwsh.exe" -Command 'git status --short'"#;
    let item = json!({"id": "c", "type": "commandExecution", "command": raw, "cwd": "C:\\repo",
        "status": "inProgress", "commandActions": [{"type": "unknown", "command": "git status --short"}]});
    let call = tool_call(&item, false, Some("C:\\repo"), None).unwrap();
    assert_eq!(call["title"], "git status --short");
    assert_eq!(call["kind"], "execute");
    // The structured input keeps the whole PowerShell line; the timeline unwraps it for display.
    assert_eq!(call["rawInput"]["command"], raw);
}

#[test]
fn an_unclassified_powershell_read_is_titled_by_what_it_does() {
    let call = |actions: Value, script: &str| {
        let raw = format!(r#""C:\Program Files\PowerShell\7\pwsh.exe" -NoProfile -Command '{script}'"#);
        let item = json!({"id": "c", "type": "commandExecution", "command": raw, "cwd": "C:\\repo",
            "status": "inProgress", "commandActions": actions});
        (tool_call(&item, false, Some("C:\\repo"), None).unwrap(), raw)
    };
    for actions in [json!([]), json!([{"type": "unknown", "command": "Get-Content README.md"}])] {
        let (call, raw) = call(actions, "Get-Content README.md");
        assert_eq!((call["title"].as_str(), call["kind"].as_str()), (Some("Read README.md"), Some("read")));
        assert_eq!(call["locations"], json!([{"path": "C:\\repo\\README.md"}]));
        assert_eq!(call["rawInput"]["command"], raw);
    }
    let script = "Get-Content a.txt; Remove-Item a.txt";
    let (call, _) = call(json!([{"type": "unknown", "command": script}]), script);
    assert_eq!((call["title"].as_str(), call["kind"].as_str()), (Some(script), Some("execute")));
    // Only in PowerShell do these words mean its cmdlets.
    let item = json!({"id": "c", "type": "commandExecution", "command": "/bin/zsh -lc 'type ls'", "cwd": "/p",
        "status": "inProgress", "commandActions": [{"type": "unknown", "command": "type ls"}]});
    assert_eq!(tool_call(&item, false, Some("/p"), None).unwrap()["title"], "type ls");
}

#[test]
fn file_changes_carry_diffs() {
    let item = json!({"id": "f", "type": "fileChange", "status": "completed", "changes": [
        {"path": "/p/new.txt", "kind": {"type": "add"}, "diff": "hello\n"},
        {"path": "/p/a.rs", "kind": {"type": "update", "move_path": null},
         "diff": "@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n@@ -9 +9,2 @@\n-z\n+y\n+w\n\\ No newline at end of file\n"},
        {"path": "/p/old.rs", "kind": {"type": "delete"}, "diff": "gone\n"}
    ]});
    let call = tool_call(&item, true, Some("/p"), None).unwrap();
    assert_eq!(
        (call["title"].as_str(), call["kind"].as_str(), call["status"].as_str()),
        (Some("Edit 3 files"), Some("edit"), Some("completed"))
    );
    assert_eq!(
        call["content"],
        json!([
            {"type": "diff", "path": "/p/new.txt", "oldText": "", "newText": "hello\n", "wholeFile": true},
            {"type": "diff", "path": "/p/a.rs", "oldText": "a\nb\nc\nz\n", "newText": "a\nB\nc\ny\nw\n", "unifiedDiff": item["changes"][1]["diff"]},
            {"type": "diff", "path": "/p/old.rs", "oldText": "gone\n", "newText": "", "wholeFile": true}
        ])
    );
    let one = json!({"id": "f", "type": "fileChange", "status": "inProgress", "changes": [
        {"path": "/p/a.rs", "kind": {"type": "update", "move_path": "/p/b.rs"}, "diff": "@@ -1 +1 @@\n-x\n+y\n"}]});
    let call = tool_call(&one, false, Some("/p"), None).unwrap();
    assert_eq!((call["title"].as_str(), call["kind"].as_str()), (Some("Move a.rs to b.rs"), Some("move")));
    assert_eq!(call["content"][0]["path"], "/p/b.rs");
    assert_eq!(file_approval_title(Some(&one), Some("/p")), "Move a.rs to b.rs");
}

#[test]
fn other_items() {
    let search = json!({"id": "w", "type": "webSearch", "query": "", "action": null});
    assert_eq!(tool_call(&search, false, None, None).unwrap()["title"], "Search the web");
    let search =
        json!({"id": "w", "type": "webSearch", "query": "rust", "action": {"type": "search", "query": "rust"}});
    let call = tool_call(&search, true, None, None).unwrap();
    assert_eq!(
        (call["title"].as_str(), call["status"].as_str(), call["kind"].as_str()),
        (Some("Search the web: rust"), Some("completed"), Some("fetch"))
    );
    let mcp = json!({"id": "m", "type": "mcpToolCall", "server": "gh", "tool": "issue", "status": "failed",
        "arguments": {"n": 1}, "result": {"content": [{"type": "text", "text": "partial"}]}, "error": {"message": "boom"}});
    let call = tool_call(&mcp, true, None, None).unwrap();
    assert_eq!(call["title"], "gh: issue");
    assert_eq!(call["content"][1]["content"]["text"], "boom");
    assert_eq!(call["rawInput"], json!({"n": 1}));
    for skipped in ["agentMessage", "reasoning", "userMessage", "subAgentActivity"] {
        assert!(tool_call(&json!({"id": "x", "type": skipped}), false, None, None).is_none());
    }
    let spawn = json!({"id": "x", "type": "collabAgentToolCall", "tool": "spawnAgent", "status": "completed"});
    assert!(tool_call(&spawn, true, None, None).is_none());

    let update = plan(&json!({"plan": [{"step": "a", "status": "completed"}, {"step": "b", "status": "inProgress"}]}));
    assert_eq!(update["entries"][1], json!({"content": "b", "priority": "medium", "status": "in_progress"}));
    assert!(update.get("explanation").is_none());
    let explained =
        plan(&json!({"explanation": " Ship the goal view ", "plan": [{"step": "a", "status": "completed"}]}));
    assert_eq!(explained["explanation"], "Ship the goal view");
    let blank = plan(&json!({"explanation": "  ", "plan": [{"step": "a", "status": "completed"}]}));
    assert!(blank.get("explanation").is_none());
    let u = usage(
        &json!({"tokenUsage": {"last": {"totalTokens": 20}, "total": {"totalTokens": 99}, "modelContextWindow": 1000}}),
    );
    assert_eq!(u, Some(json!({"sessionUpdate": "usage_update", "used": 20, "size": 1000})));
    assert!(usage(&json!({"tokenUsage": {"last": {"totalTokens": 20}, "modelContextWindow": null}})).is_none());
    assert_eq!(reasoning_text(&json!({"summary": ["a", "b"], "content": ["raw"]})), "a\n\nb");
    assert!(tail(&"é".repeat(MAX_OUTPUT)).starts_with('…'));
}

#[test]
fn failures_are_classified() {
    let limits = json!({"primary": {"usedPercent": 100, "resetsAt": 1_800_000_000}, "secondary": {"usedPercent": 40, "resetsAt": 1_900_000_000}});
    let e = json!({"message": "You've hit your usage limit.", "codexErrorInfo": "usageLimitExceeded"});
    assert_eq!(classify(&e, Some(&limits)), Failure::UsageLimit(Some(1.8e12)));
    assert_eq!(classify(&e, None), Failure::UsageLimit(None));
    let e = json!({"message": "x", "codexErrorInfo": {"responseTooManyFailedAttempts": {"httpStatusCode": 429}}});
    assert_eq!(classify(&e, None), Failure::UsageLimit(None));
    assert_eq!(classify(&json!({"message": "x", "codexErrorInfo": "unauthorized"}), None), Failure::Auth);
    let e = json!({"message": "unexpected status 401 Unauthorized: Missing bearer", "codexErrorInfo": "other"});
    assert_eq!(classify(&e, None), Failure::Auth);
    assert_eq!(classify(&json!({"message": "no", "codexErrorInfo": "cyberPolicy"}), None), Failure::Refusal);
    assert_eq!(
        classify(&json!({"message": "too long", "codexErrorInfo": "contextWindowExceeded"}), None),
        Failure::Other
    );
    assert_eq!(error_message(&json!({"message": "Failed", "additionalDetails": "because"})), "Failed\nbecause");

    let usage_limit = stop_reason(
        &json!({"status": "failed", "error": null}),
        Some(json!({"message": "limit", "codexErrorInfo": "usageLimitExceeded"})),
        Some(&limits),
    )
    .unwrap_err();
    assert_eq!(usage_limit.data, Some(json!({"openidea": {"usageLimit": {"resetsAtMs": 1.8e12}}})));
    assert_eq!(stop_reason(&json!({"status": "interrupted"}), None, None).unwrap(), json!({"stopReason": "cancelled"}));
}

#[test]
fn failed_turns_preserve_codex_error_diagnostics() {
    let policy = json!({
        "message": "This content was flagged for possible cybersecurity risk.",
        "additionalDetails": "Contact support if this is unexpected.",
        "codexErrorInfo": "cyberPolicy"
    });
    let expected = "This content was flagged for possible cybersecurity risk.\nContact support if this is unexpected.\nCodex error: cyberPolicy";
    for (turn_error, last_error) in [(policy.clone(), None), (Value::Null, Some(policy.clone()))] {
        let failure = stop_reason(&json!({ "status": "failed", "error": turn_error }), last_error, None).unwrap_err();
        assert_eq!(failure.code, codes::INTERNAL_ERROR);
        assert_eq!(failure.message, expected);
    }
    // A completed turn's own error wins over an older error notification.
    let failure = stop_reason(
        &json!({ "status": "failed", "error": policy }),
        Some(json!({ "message": "An earlier retry failed.", "codexErrorInfo": "other" })),
        None,
    )
    .unwrap_err();
    assert_eq!(failure.message, expected);
}

#[test]
fn failed_turn_diagnostics_include_string_and_structured_error_codes() {
    for (value, expected) in [
        (
            json!({ "message": "Context is full.", "codexErrorInfo": "contextWindowExceeded" }),
            "Context is full.\nCodex error: contextWindowExceeded",
        ),
        (
            json!({ "message": "The stream disconnected.", "codexErrorInfo": { "responseStreamDisconnected": { "httpStatusCode": 502 } } }),
            "The stream disconnected.\nCodex error: responseStreamDisconnected (HTTP 502)",
        ),
        (
            json!({ "message": "Failed\nbecause", "additionalDetails": "because", "codexErrorInfo": null }),
            "Failed\nbecause",
        ),
        (
            json!({ "message": "  ", "additionalDetails": "  Details  ", "codexErrorInfo": "cyberPolicy" }),
            "Codex failed\nDetails\nCodex error: cyberPolicy",
        ),
        (json!({ "message": "Failed", "codexErrorInfo": "" }), "Failed"),
        (json!({}), "Codex failed"),
    ] {
        assert_eq!(error_message(&value), expected);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn policy_failure_is_forwarded_over_acp_with_its_original_diagnostics() {
    for notification_only in [false, true] {
        let mut transcript = load(Scenario::UsageLimit.file());
        let policy = json!({
            "message": "This content was flagged for possible cybersecurity risk.",
            "additionalDetails": "Contact support if this is unexpected.",
            "codexErrorInfo": "cyberPolicy"
        });
        for (out, frame) in &mut transcript.frames {
            if *out {
                continue;
            }
            match frame["method"].as_str() {
                Some("error") => frame["params"]["error"] = policy.clone(),
                Some("turn/completed") => {
                    frame["params"]["turn"]["error"] = if notification_only { Value::Null } else { policy.clone() }
                }
                _ => {}
            }
        }
        let (results, _client, _frames, _meta, _codex) = replay_transcript(Scenario::Simple, transcript).await;
        match result(&results, "prompt") {
            Err(RpcError::Server { code, message, .. }) => {
                assert_eq!(*code, codes::INTERNAL_ERROR);
                assert_eq!(
                    message,
                    "This content was flagged for possible cybersecurity risk.\nContact support if this is unexpected.\nCodex error: cyberPolicy"
                );
            }
            response => panic!("the failed turn must reach the task as an error, got {response:?}"),
        }
    }
}

#[test]
fn approvals_offer_what_codex_offers_and_always_a_decline() {
    let params = json!({"availableDecisions": ["accept",
        {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": ["/bin/bash", "-lc", "make"]}},
        {"applyNetworkPolicyAmendment": {"network_policy_amendment": {"host": "crates.io", "action": "allow"}}},
        "cancel"]});
    let choices = decisions(&params, true);
    let options: Vec<(&str, &str, &str)> = choices
        .iter()
        .map(|c| {
            (
                c.option["optionId"].as_str().unwrap(),
                c.option["name"].as_str().unwrap(),
                c.option["kind"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        options,
        [
            ("accept", "Allow once", "allow_once"),
            ("acceptWithExecpolicyAmendment", "Always allow `make`", "allow_always"),
            ("applyNetworkPolicyAmendment:allow:crates.io", "Always allow crates.io", "allow_always"),
            ("decline", "Decline", "reject_once"),
            ("cancel", "Decline and stop", "reject_once"),
        ]
    );
    let selected = |id: &str| json!({"outcome": {"outcome": "selected", "optionId": id}});
    let decline = json!({"decision": "decline"});
    assert_eq!(
        answer_of(&choices, &selected("acceptWithExecpolicyAmendment"), decline.clone()),
        json!({"decision": params["availableDecisions"][1]})
    );
    assert_eq!(answer_of(&choices, &json!({"outcome": {"outcome": "cancelled"}}), decline.clone()), decline);
    assert_eq!(answer_of(&choices, &selected("zzz"), decline.clone()), decline);
    let ids: Vec<Value> = decisions(&json!({}), false).iter().map(|c| c.option["optionId"].clone()).collect();
    assert_eq!(ids, [json!("accept"), json!("acceptForSession"), json!("decline"), json!("cancel")]);
    assert_eq!(
        command_approval_title(
            &json!({"command": "/bin/zsh -lc 'ls'", "commandActions": [{"type": "unknown", "command": "touch b"}]}),
            None
        ),
        "Run ls"
    );
}

#[test]
fn approval_title_shows_the_script_inside_a_shell_wrapper() {
    let title = |command: &str| command_approval_title(&json!({ "command": command }), None);
    assert_eq!(
        title(r#"/bin/zsh -lc "python3 -c 'import pathlib\np = pathlib.Path(\"a.txt\")'""#),
        "Run python3 -c 'import pathlib\\np = pathlib.Path(\"a.txt\")'"
    );
    assert_eq!(title(r#"bash -lc 'echo '\''hi'\'''"#), "Run echo 'hi'");
    assert_eq!(title("/bin/zsh -lc ls"), "Run /bin/zsh -lc ls");
    assert_eq!(title("/bin/zsh -lc 'ls' && rm x"), "Run /bin/zsh -lc 'ls' && rm x");
    assert_eq!(title("python3 -c 'print(1)'"), "Run python3 -c 'print(1)'");
}

#[test]
fn approval_command_uses_its_request_and_matching_item_only() {
    let command = "python3 -c 'import pathlib\np = pathlib.Path(\"note.txt\")\np.write_text(\"hi\\n\")'";
    let pending_read = json!({"id": "read", "type": "commandExecution", "command": "ls",
        "commandActions": [{"type": "listFiles", "path": "."}]});
    let request = json!({"itemId": "write", "command": command});
    assert_eq!(command_approval_title(&request, Some(&pending_read)), format!("Run {command}"));
    let item = json!({"id": "write", "command": command});
    let request = json!({"itemId": "write"});
    assert_eq!(command_approval_title(&request, Some(&item)), format!("Run {command}"));
    assert_eq!(command_approval_title(&request, Some(&pending_read)), "Run a command");
    assert_eq!(command_approval_title(&request, None), "Run a command");
}

#[test]
fn history_replays_turns() {
    let thread = json!({"turns": [{"id": "t", "status": "completed", "items": [
        {"type": "userMessage", "id": "u", "content": [{"type": "text", "text": "hi"}]},
        {"type": "reasoning", "id": "r", "summary": ["think"]},
        {"type": "agentMessage", "id": "a", "text": "hello"},
        {"type": "commandExecution", "id": "c", "command": "ls", "cwd": "/p", "status": "completed",
         "commandActions": [], "aggregatedOutput": "a.txt\n", "exitCode": 0}
    ]}]});
    let updates = history(&thread, Some("/p"));
    let kinds: Vec<&str> = updates.iter().map(|u| u["sessionUpdate"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["user_message_chunk", "agent_thought_chunk", "agent_message_chunk", "tool_call", "tool_call_update"]
    );
    assert_eq!(updates[4]["status"], "completed");
}

#[test]
fn a_compaction_in_history_is_one_finished_call_without_a_duration() {
    let thread =
        json!({"turns": [{"id": "t", "status": "completed", "items": [{"type": "contextCompaction", "id": "k"}]}]});
    let updates = history(&thread, None);
    assert_eq!(updates.len(), 1);
    let mut timeline = crate::conversation::timeline::Timeline::default();
    timeline.apply(&updates[0]);
    assert!(matches!(&timeline.entries[..], [AgentEntry::Tool {
        status: AgentToolStatus::Completed, started_ms: None, compaction: Some(c), .. }] if !c.stopped));
}

#[test]
fn viewed_generated_and_attached_images_carry_their_pixels() {
    let dir = tempfile::tempdir().unwrap();
    let png = dir.path().join("shot.png");
    std::fs::write(&png, b"\x89PNG\r\n").unwrap();
    let png_path = png.to_str().unwrap();
    let encoded = "iVBORw0K";
    let view = json!({"id": "v", "type": "imageView", "path": png_path});
    assert!(tool_call(&view, false, None, None).unwrap().get("content").is_none());
    let image = &tool_call(&view, true, None, None).unwrap()["content"][0]["content"];
    assert_eq!((image["type"].as_str(), image["data"].as_str()), (Some("image"), Some(encoded)));
    let missing = json!({"id": "v", "type": "imageView", "path": dir.path().join("gone.png")});
    assert!(tool_call(&missing, true, None, None).unwrap().get("content").is_none());
    let inline = json!({"id": "g", "type": "imageGeneration", "status": "completed", "result": encoded});
    let image = &tool_call(&inline, true, None, None).unwrap()["content"][0]["content"];
    assert_eq!((image["mimeType"].as_str(), image["data"].as_str()), (Some("image/png"), Some(encoded)));
    let saved =
        json!({"id": "g", "type": "imageGeneration", "status": "completed", "fileId": "f", "savedPath": png_path});
    assert_eq!(tool_call(&saved, true, None, None).unwrap()["content"][0]["content"]["data"], encoded);

    let thread = json!({"turns": [{"items": [{"type": "userMessage", "id": "u", "content": [
        {"type": "image", "url": "data:image/jpeg;base64,/9j/"},
        {"type": "image", "url": "https://example.com/a.png"},
        {"type": "localImage", "path": png_path},
        {"type": "localImage", "path": "/gone.png"}
    ]}]}]});
    let contents: Vec<Value> = history(&thread, None).into_iter().map(|u| u["content"].clone()).collect();
    assert_eq!(contents[0], json!({"type": "image", "mimeType": "image/jpeg", "data": "/9j/"}));
    assert_eq!(contents[1]["type"], "resource_link");
    assert_eq!(contents[2], json!({"type": "image", "mimeType": "image/png", "data": encoded}));
    assert_eq!(contents[3], json!({"type": "text", "text": "/gone.png"}));
}

#[test]
fn history_preserves_async_questions_with_stable_answer_ids() {
    let updates = history(
        &json!({"turns": [{"items": [{
            "type": "agentMessage", "id": "call-1", "text": "Which?",
            "questions": [{"title": "Which?", "options": ["One", "Two"]}, {"title": "Why?"}]
        }]}]}),
        None,
    );
    let asked = updates.iter().find(|u| u["sessionUpdate"] == "user_question").expect("question update");
    assert_eq!(asked["id"], "call-1");
    assert_eq!(asked["questions"][0]["answerKey"], r#"["request_user_input_async","call-1",0]"#);
    assert_eq!(asked["questions"][0]["options"][1]["label"], "Two");
    assert_eq!(asked["questions"][1]["options"], json!([]));
}

#[tokio::test]
async fn completing_a_streamed_message_still_delivers_its_async_questions() {
    let shim = Arc::new(CodexShim {
        runtime: tokio::runtime::Handle::current(),
        codex: OnceLock::new(),
        client: OnceLock::new(),
        state: Mutex::default(),
        models: tokio::sync::Mutex::new(None),
        skills: tokio::sync::Mutex::new(()),
    });
    shim.state.lock().threads.insert("thread".into(), Thread::default());
    let client = Arc::new(Client::default());
    let peer = crate::native::serve(shim.clone(), client.clone());
    shim.text("thread", &json!({"itemId":"call-1","delta":"Which?"}), "agent_message_chunk", false);
    shim.item(
        "thread",
        &json!({"type":"agentMessage","id":"call-1","text":"Which?",
        "questions":[{"title":"Which?","options":["One","Two"]}]}),
        true,
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        while client.of("thread").len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(client.text("thread", "agent_message_chunk"), "Which?");
    assert!(client.of("thread").iter().any(|u| u["sessionUpdate"] == "user_question"));
    assert!(client.asked.lock().is_empty(), "an asynchronous question must not block on a permission response");
    peer.kill();
    shim.client.get().unwrap().kill();
}
