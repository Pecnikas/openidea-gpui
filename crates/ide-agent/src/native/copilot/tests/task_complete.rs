use crate::native::copilot::translate;
use crate::native::copilot::translate::EventTranslator;
use serde_json::{Value, json};

#[test]
fn copilot_task_subagents_get_a_card_with_their_task_answer_and_outcome() {
    use crate::conversation::Conversation;
    use crate::model::{AgentEntry, AgentSubagentStatus};
    let mut tr = EventTranslator::default();
    let mut conversation = Conversation::default();
    let mut apply = |tr: &mut EventTranslator, event: Value, now: f64| {
        for (session, update) in tr.translate("s1", &event, None).updates {
            conversation.apply(Some(session.as_str()), &update, now);
        }
    };
    let start = |call: &str, name: &str| {
        json!({ "type": "tool.execution_start", "data": { "toolName": "task", "toolCallId": call,
            "arguments": { "name": name, "description": "Find the parser", "prompt": "Look for it" } } })
    };
    apply(&mut tr, start("c1", "explore"), 1.0);
    apply(
        &mut tr,
        json!({ "type": "subagent.started", "data": { "toolCallId": "c1", "agentDisplayName": "Explore" } }),
        2.0,
    );
    apply(&mut tr, start("c2", "build"), 3.0);
    apply(
        &mut tr,
        json!({ "type": "tool.execution_complete", "data": { "toolCallId": "c1", "success": true,
            "result": { "content": "In parser.rs" } } }),
        4.0,
    );
    apply(
        &mut tr,
        json!({ "type": "subagent.failed", "data": { "toolCallId": "c2", "error": "model unavailable" } }),
        5.0,
    );

    let cards: Vec<_> = conversation
        .main
        .entries
        .iter()
        .filter_map(|e| match e {
            AgentEntry::Subagent { title, status, error, prompt, reply, .. } => {
                Some((title.clone(), *status, error.clone(), prompt.clone(), reply.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        cards,
        vec![
            (
                Some("Explore".into()),
                AgentSubagentStatus::Done,
                None,
                Some("Look for it".into()),
                Some("In parser.rs".into())
            ),
            (
                Some("build".into()),
                AgentSubagentStatus::Failed,
                Some("model unavailable".into()),
                Some("Look for it".into()),
                None
            ),
        ]
    );
}

#[test]
fn autopilot_task_complete_emits_agent_message_instead_of_tool_call() {
    use crate::conversation::Conversation;
    use crate::model::AgentEntry;

    let mut tr = EventTranslator::default();
    let mut conversation = Conversation::default();
    let mut apply = |tr: &mut EventTranslator, event: Value, now: f64| {
        let translated = tr.translate("s1", &event, None);
        for (session, update) in translated.updates {
            conversation.apply(Some(session.as_str()), &update, now);
        }
        translated.terminal
    };

    // Initial progress note followed by a normal read tool call, then autopilot finishes via `task_complete`.
    apply(
        &mut tr,
        json!({ "type": "assistant.message", "data": { "messageId": "m1", "content": "Checking the dialog." } }),
        1.0,
    );
    apply(
        &mut tr,
        json!({ "type": "tool.execution_start", "data": { "toolCallId": "read-1", "toolName": "view", "arguments": { "path": "/tmp/a.rs" } } }),
        2.0,
    );
    apply(
        &mut tr,
        json!({ "type": "tool.execution_complete", "data": { "toolCallId": "read-1", "success": true, "result": { "content": "fn main() {}" } } }),
        3.0,
    );
    apply(&mut tr, json!({ "type": "assistant.reasoning_delta", "data": { "deltaContent": "Ready to answer." } }), 4.0);
    apply(
        &mut tr,
        json!({ "type": "assistant.message", "data": { "messageId": "m2", "content": "", "toolRequests": [{ "name": "task_complete" }] } }),
        5.0,
    );
    apply(
        &mut tr,
        json!({
            "type": "tool.execution_start",
            "data": { "toolCallId": "tc-1", "toolName": "task_complete", "arguments": { "summary": "### Recommendation\nUse a Markdown editor tab." } }
        }),
        6.0,
    );
    apply(
        &mut tr,
        json!({
            "type": "tool.execution_complete",
            "data": { "toolCallId": "tc-1", "success": true, "result": { "content": "### Recommendation\nUse a Markdown editor tab." } }
        }),
        7.0,
    );
    apply(
        &mut tr,
        json!({
            "type": "session.task_complete",
            "data": { "summary": "### Recommendation\nUse a Markdown editor tab.", "success": true }
        }),
        8.0,
    );
    let terminal =
        apply(&mut tr, json!({ "type": "session.autopilot_stopped", "data": { "reason": "task_complete" } }), 9.0);
    assert_eq!(terminal, Some(translate::TurnTerminal::Idle { aborted: false }));

    // No `task_complete` tool entry should be created; only the real `view` tool exists.
    let tool_titles: Vec<&str> = conversation
        .main
        .entries
        .iter()
        .filter_map(|e| match e {
            AgentEntry::Tool { title, .. } => Some(title.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(tool_titles, vec!["Read a.rs"]);

    // The final entry must be the assistant's completion summary.
    assert!(
        matches!(
            conversation.main.entries.last(),
            Some(AgentEntry::Agent { text, sent_ms: Some(_) })
                if text == "### Recommendation\nUse a Markdown editor tab."
        ),
        "{:?}",
        conversation.main.entries.last()
    );
}

#[test]
fn autopilot_task_complete_handles_outcomes_fallbacks_non_autopilot_and_dedup() {
    // 1. Reviewer rejects (`outcome: "continue"`) -> nothing emitted.
    let mut tr = EventTranslator::default();
    assert!(
        tr.translate(
            "s1",
            &json!({ "type": "tool.execution_start", "data": { "toolCallId": "tc-1", "toolName": "task_complete", "arguments": { "summary": "Premature" } } }),
            None,
        )
        .updates
        .is_empty()
    );
    assert!(
        tr.translate(
            "s1",
            &json!({ "type": "tool.execution_complete", "data": { "toolCallId": "tc-1", "success": true, "result": { "content": "Premature" } } }),
            None,
        )
        .updates
        .is_empty()
    );
    assert!(
        tr.translate(
            "s1",
            &json!({ "type": "session.task_complete", "data": { "summary": "Premature", "success": false, "outcome": "continue" } }),
            None,
        )
        .updates
        .is_empty()
    );

    // 2. Legacy rejected event (`success: false`, no `outcome`) -> nothing emitted.
    assert!(
        tr.translate(
            "s1",
            &json!({ "type": "session.task_complete", "data": { "summary": "Rejected", "success": false } }),
            None,
        )
        .updates
        .is_empty()
    );

    // 3. `outcome: "blocked"` emits summary (or falls back to `reason` when summary is empty).
    let blocked = tr.translate(
        "s1",
        &json!({ "type": "session.task_complete", "data": { "summary": "Waiting for approval.", "success": false, "outcome": "blocked" } }),
        None,
    );
    assert_eq!(blocked.updates.len(), 1);
    assert_eq!(blocked.updates[0].1["sessionUpdate"], "agent_message_chunk");
    assert_eq!(blocked.updates[0].1["content"]["text"], "Waiting for approval.");

    tr.reset_turn();
    let blocked_reason = tr.translate(
        "s1",
        &json!({ "type": "session.task_complete", "data": { "reason": "Blocked on shell permission.", "success": false, "outcome": "blocked" } }),
        None,
    );
    assert_eq!(blocked_reason.updates.len(), 1);
    assert_eq!(blocked_reason.updates[0].1["content"]["text"], "Blocked on shell permission.");

    // 4. `session.task_complete` without inline `summary` falls back to the preceding tool call's `arguments.summary`.
    tr.reset_turn();
    tr.translate(
        "s1",
        &json!({ "type": "tool.execution_start", "data": { "toolCallId": "tc-2", "toolName": "task_complete", "arguments": { "summary": "Full fallback summary." } } }),
        None,
    );
    tr.translate(
        "s1",
        &json!({ "type": "tool.execution_complete", "data": { "toolCallId": "tc-2", "success": true, "result": { "content": "Output too large" } } }),
        None,
    );
    let fallback = tr.translate(
        "s1",
        &json!({ "type": "session.task_complete", "data": { "success": true, "outcome": "completed" } }),
        None,
    );
    assert_eq!(fallback.updates.len(), 1);
    assert_eq!(fallback.updates[0].1["content"]["text"], "Full fallback summary.");

    // 5. Non-autopilot spurious `task_complete` (no `session.task_complete`) emits nothing.
    tr.reset_turn();
    assert!(
        tr.translate(
            "s1",
            &json!({ "type": "tool.execution_start", "data": { "toolCallId": "tc-3", "toolName": "task_complete", "arguments": { "summary": "Wrong mode" } } }),
            None,
        )
        .updates
        .is_empty()
    );
    assert!(
        tr.translate(
            "s1",
            &json!({ "type": "tool.execution_complete", "data": { "toolCallId": "tc-3", "success": true, "result": { "content": "This tool is not applicable in the current mode. Continue working." } } }),
            None,
        )
        .updates
        .is_empty()
    );

    // 6. Deduplicates verbatim tail text and separates distinct tail text with a blank line.
    tr.reset_turn();
    tr.translate(
        "s1",
        &json!({ "type": "assistant.message_delta", "data": { "messageId": "m-dup", "deltaContent": "All done." } }),
        None,
    );
    assert!(
        tr.translate(
            "s1",
            &json!({ "type": "session.task_complete", "data": { "summary": "All done.", "success": true } }),
            None,
        )
        .updates
        .is_empty()
    );

    tr.reset_turn();
    tr.translate(
        "s1",
        &json!({ "type": "assistant.message_delta", "data": { "messageId": "m-sep", "deltaContent": "Wrapping up." } }),
        None,
    );
    let separated = tr.translate(
        "s1",
        &json!({ "type": "session.task_complete", "data": { "summary": "Final summary.", "success": true } }),
        None,
    );
    assert_eq!(separated.updates.len(), 1);
    assert_eq!(separated.updates[0].1["content"]["text"], "\n\nFinal summary.");
}

#[test]
fn autopilot_task_complete_replays_cleanly_in_session_history() {
    use crate::conversation::Conversation;
    use crate::model::AgentEntry;

    let mut tr = EventTranslator::default();
    let mut conversation = Conversation::default();
    let history = [
        json!({ "type": "user.message", "data": { "content": "Recommend a UX" } }),
        json!({
            "type": "assistant.message",
            "data": {
                "messageId": "m1",
                "reasoningText": "Weighing options.",
                "content": "",
                "toolRequests": [{ "toolCallId": "tc-h1", "name": "task_complete" }]
            }
        }),
        json!({
            "type": "tool.execution_start",
            "data": { "toolCallId": "tc-h1", "toolName": "task_complete", "arguments": { "summary": "Use a hybrid editor." } }
        }),
        json!({
            "type": "tool.execution_complete",
            "data": { "toolCallId": "tc-h1", "success": true, "result": { "content": "Use a hybrid editor." } }
        }),
        json!({
            "type": "session.task_complete",
            "data": { "summary": "Use a hybrid editor.", "success": true }
        }),
    ];
    for (idx, event) in history.iter().enumerate() {
        for (session, update) in tr.translate_history("s1", event, None).updates {
            conversation.apply(Some(session.as_str()), &update, idx as f64);
        }
    }

    assert!(!conversation.main.entries.iter().any(|e| matches!(e, AgentEntry::Tool { .. })));
    assert!(
        conversation
            .main
            .entries
            .iter()
            .any(|e| matches!(e, AgentEntry::Thought { text, .. } if text == "Weighing options."))
    );
    assert!(
        matches!(
            conversation.main.entries.last(),
            Some(AgentEntry::Agent { text, sent_ms: Some(_) }) if text == "Use a hybrid editor."
        ),
        "{:?}",
        conversation.main.entries.last()
    );
}

#[test]
fn autopilot_task_complete_deduplicates_the_last_message_after_progress() {
    for streamed in [false, true] {
        let mut tr = EventTranslator::default();
        tr.translate(
            "s",
            &json!({"type":"assistant.message","data":{"messageId":"p","content":"Checking.\n\n"}}),
            None,
        );
        tr.translate("s", &json!({"type":"assistant.turn_start","data":{}}), None);
        if streamed {
            for delta in ["All ", "done."] {
                tr.translate(
                    "s",
                    &json!({"type":"assistant.message_delta","data":{"messageId":"final","deltaContent":delta}}),
                    None,
                );
            }
        }
        tr.translate(
            "s",
            &json!({"type":"assistant.message","data":{"messageId":"final","content":"All done."}}),
            None,
        );
        let done = tr.translate(
            "s",
            &json!({"type":"session.task_complete","data":{"outcome":"completed","summary":"All done."}}),
            None,
        );
        assert!(done.updates.is_empty(), "{:?}", done.updates);
    }
}

#[test]
fn task_complete_named_mcp_tool_keeps_its_timeline_entry() {
    let mut tr = EventTranslator::default();
    let start = tr.translate(
        "s",
        &json!({"type":"tool.execution_start","data":{
            "toolCallId":"ext","toolName":"task_complete","mcpServerName":"tracker","mcpToolName":"task_complete"
        }}),
        None,
    );
    assert_eq!(start.updates.len(), 1);
    assert_eq!(start.updates[0].1["sessionUpdate"], "tool_call");
    let end =
        tr.translate("s", &json!({"type":"tool.execution_complete","data":{"toolCallId":"ext","success":true}}), None);
    assert_eq!(end.updates[0].1["sessionUpdate"], "tool_call_update");
}
