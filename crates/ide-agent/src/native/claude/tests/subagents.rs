use super::{FIXTURES, Frame, Harness, load_fixture, replay_cli};
use crate::conversation::Conversation;
use crate::model::entry::{AgentEntry, AgentSubagentContext, AgentSubagentStatus};
use crate::native::claude::history;
use crate::native::claude::translate::{Translator, Update};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn subagent_messages(name: &str) -> Vec<Value> {
    let path = Path::new(FIXTURES).join(format!("{name}.jsonl"));
    std::fs::read_to_string(path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

fn apply_updates(c: &mut Conversation, updates: impl IntoIterator<Item = Update>) {
    for u in updates {
        c.apply(Some(&u.session), &u.update, 1.0);
    }
}

fn cards(c: &Conversation) -> Vec<(AgentSubagentStatus, Option<&str>)> {
    c.main
        .entries
        .iter()
        .filter_map(|e| match e {
            AgentEntry::Subagent { status, reply, .. } => Some((*status, reply.as_deref())),
            _ => None,
        })
        .collect()
}

fn play_subagents(name: &str, mut check: impl FnMut(&Value, &Conversation)) -> Conversation {
    let mut t = Translator::new("s", PathBuf::from("/w"), true);
    let mut c = Conversation::default();
    for msg in subagent_messages(name) {
        apply_updates(&mut c, t.on_message(&msg));
        check(&msg, &c);
    }
    c
}

#[test]
fn a_resumed_subagent_works_again_and_shows_its_new_answer() {
    let mut starts = 0;
    let c = play_subagents("resumed_twice", |msg, c| {
        if msg["subtype"] == "task_started" && msg["task_type"] == "local_agent" {
            starts += 1;
            assert_eq!(cards(c)[0].0, AgentSubagentStatus::Running, "run {starts}");
        }
    });
    assert_eq!(starts, 3);
    assert_eq!(cards(&c), [(AgentSubagentStatus::Done, Some("three"))]);
}

#[test]
fn subagents_resumed_together_finish_on_their_own() {
    use AgentSubagentStatus::{Done, Running};

    let mut b_finished = false;
    let c = play_subagents("resumed_parallel", |msg, c| {
        if msg["subtype"] == "task_notification" && msg["summary"] == "beta2" {
            assert_eq!(cards(c), [(Running, Some("alpha1")), (Done, Some("beta2"))]);
            b_finished = true;
        }
    });
    assert!(b_finished);
    assert_eq!(cards(&c), [(Done, Some("alpha2")), (Done, Some("beta2"))]);
}

#[test]
fn a_subagent_that_resumes_itself_works_again() {
    use AgentSubagentStatus::{Done, Running};

    let mut states = Vec::new();
    let c = play_subagents("resumed_itself", |msg, c| {
        if msg["summary"] == "waiting" {
            assert_eq!(cards(c), [(Done, Some("waiting"))]);
            states.push(Done);
        }
        if msg["subtype"] == "task_started" && msg["task_type"] == "local_agent" {
            states.push(cards(c)[0].0);
        }
    });
    assert_eq!(states, [Running, Done, Running]);
    assert_eq!(cards(&c), [(Done, Some("finished"))]);
}

#[test]
fn a_report_of_another_run_leaves_the_current_one() {
    let messages = subagent_messages("resumed_twice");
    let mut starts = messages.iter().filter(|m| m["subtype"] == "task_started" && m["task_type"] == "local_agent");
    let first = starts.next().unwrap();
    let second = starts.next().unwrap();
    for with_tool in [true, false] {
        let mut t = Translator::new("s", PathBuf::from("/w"), true);
        let mut c = Conversation::default();
        for msg in &messages {
            apply_updates(&mut c, t.on_message(msg));
            if msg == second {
                break;
            }
        }
        let report = |mut fields: Value| {
            fields["type"] = json!("system");
            fields["subtype"] = json!("task_notification");
            fields["task_id"] = second["task_id"].clone();
            fields
        };
        for stale in [
            json!({"status": "completed", "run_id": first["run_id"], "tool_use_id": second["tool_use_id"]}),
            json!({"status": "completed", "tool_use_id": first["tool_use_id"]}),
            json!({"status": "stopped"}),
        ] {
            apply_updates(&mut c, t.on_message(&report(stale.clone())));
            assert_eq!(cards(&c)[0].0, AgentSubagentStatus::Running, "{stale}");
        }
        let mut report = report(json!({"status": "completed"}));
        if with_tool {
            report["tool_use_id"] = second["tool_use_id"].clone();
        }
        apply_updates(&mut c, t.on_message(&report));
        assert_eq!(cards(&c)[0].0, AgentSubagentStatus::Done);
    }
}

#[test]
fn a_resumed_subagent_waits_for_permission() {
    use AgentSubagentStatus::{Done, NeedsInput, Running};

    let messages = subagent_messages("resumed_permission");
    let start = messages.iter().position(|m| m["subtype"] == "task_started" && m["is_backgrounded"] == true).unwrap();
    let ask = messages.iter().find(|m| m["type"] == "control_request").unwrap();
    for early in [false, true] {
        let mut t = Translator::new("s", PathBuf::from("/w"), true);
        let mut c = Conversation::default();
        for msg in &messages[..start] {
            apply_updates(&mut c, t.on_message(msg));
        }
        let session = t.session_of_agent(ask["request"]["agent_id"].as_str());
        if early {
            apply_updates(&mut c, t.child_state(&session, true));
            assert_eq!(cards(&c)[0].0, Done);
        }
        apply_updates(&mut c, t.on_message(&messages[start]));
        if !early {
            apply_updates(&mut c, t.child_state(&session, true));
        }
        assert_eq!(cards(&c)[0].0, NeedsInput);
        apply_updates(&mut c, t.child_state(&session, true));
        apply_updates(&mut c, t.child_state(&session, false));
        assert_eq!(cards(&c)[0].0, NeedsInput);
        apply_updates(&mut c, t.child_state(&session, false));
        assert_eq!(cards(&c)[0].0, Running);
    }
}

/// Claude Code lists a background command before the tool result that names its output file.
#[test]
fn a_background_command_gets_its_output_file_from_the_tool_result() {
    let mut t = Translator::new("root", PathBuf::from("/w"), true);
    let file = if cfg!(windows) { r"C:\tmp\b1.output" } else { "/tmp/b1.output" };
    let listed = |updates: Vec<Update>| {
        let update =
            updates.into_iter().find(|u| u.update["sessionUpdate"] == crate::acp::openidea::BACKGROUND_TASKS_UPDATE);
        update.map(|u| {
            u.update["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| t[crate::acp::openidea::OUTPUT_PATH].clone())
                .collect::<Vec<_>>()
        })
    };
    let list = json!({"type": "system", "subtype": "background_tasks_changed", "tasks": [
        {"task_id": "b1", "task_type": "local_bash", "description": "sleep 900"},
        {"task_id": "a1", "task_type": "local_agent", "description": "Look around"},
    ]});
    let result = |structured: Value| {
        json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "Running in the background"}
        ]}, "tool_use_result": structured})
    };
    assert_eq!(listed(t.on_message(&list)), Some(vec![Value::Null, Value::Null]));
    assert_eq!(listed(t.on_message(&result(json!({"backgroundTaskId": "b1"})))), None, "an older Claude Code");
    let relative = json!({"backgroundTaskId": "b1", "backgroundOutputPath": "b1.output"});
    assert_eq!(listed(t.on_message(&result(relative))), None);
    let named = json!({"backgroundTaskId": "b1", "backgroundOutputPath": file});
    assert_eq!(listed(t.on_message(&result(named))), Some(vec![json!(file), Value::Null]));
    assert_eq!(listed(t.on_message(&list)), Some(vec![json!(file), Value::Null]));
}

#[test]
fn an_agent_result_reports_only_new_links() {
    for status in ["completed", "async_launched"] {
        for seeded in [false, true] {
            let mut t = Translator::new("root", PathBuf::from("/w"), true);
            if seeded {
                t.seed_subagents(&json!({"_meta": {"openidea": {"subagents": [
                    {"sessionId": "saved", "agentId": "a1", "parent": null}
                ]}}}));
            }
            t.on_message(&agent_launch());
            let updates = t.on_message(&json!({"type": "user", "message": {"content": [
                {"type": "tool_result", "tool_use_id": "child", "content": "OK"}
            ]}, "tool_use_result": {"agentId": "a1", "status": status}}));
            assert_eq!(t.session_of_agent(Some("a1")), if seeded { "saved" } else { "child" });
            assert_eq!(
                updates.iter().any(|u| u.session == "root"
                    && u.update["sessionUpdate"] == "subagent_update"
                    && u.update["sessionId"] == "child"
                    && u.update["_meta"]["openidea"]["agentId"] == "a1"),
                !seeded
            );
        }
    }
}

#[test]
fn replay_without_task_starts_leaves_finished_subagents_closed() {
    let mut t = Translator::new("s", PathBuf::from("/w"), true);
    let mut c = Conversation::default();
    let mut closed = false;
    for msg in subagent_messages("resumed_twice") {
        if !msg["parent_tool_use_id"].is_null() || msg["type"] == "system" {
            continue;
        }
        apply_updates(&mut c, t.on_message(&msg));
        closed |= msg["tool_use_result"]["status"] == "completed";
        if closed {
            assert_eq!(cards(&c), [(AgentSubagentStatus::Done, Some("one"))]);
        }
    }
    assert!(closed);
    assert!(t.stop_children().is_empty());
}

fn subagent_context(c: &Conversation) -> Option<AgentSubagentContext> {
    c.main.entries.iter().find_map(|e| match e {
        AgentEntry::Subagent { context, .. } => *context,
        _ => None,
    })
}

#[test]
fn a_claude_subagent_reports_its_model_and_context_use_without_the_main_window() {
    let mut t = Translator::new("root", PathBuf::from("/w"), true);
    let mut c = Conversation::default();
    apply_updates(&mut c, t.on_message(&agent_launch()));
    let child = json!({"type": "assistant", "parent_tool_use_id": "child",
        "message": {"id": "m1", "model": "claude-haiku-5-5", "content": [{"type": "text", "text": "hi"}],
            "usage": {"input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 5}}});
    apply_updates(&mut c, t.on_message(&child));
    let AgentEntry::Subagent { model, .. } = &c.main.entries[0] else { panic!("{:?}", c.main.entries[0]) };
    assert_eq!(model.as_deref(), Some("claude-haiku-5-5"));
    assert_eq!(subagent_context(&c), Some(AgentSubagentContext { used: 105, size: None }));

    // A result that reports only the main session's model learns no window for the subagent's model.
    apply_updates(&mut c, t.on_result(&json!({"modelUsage": {"claude-sonnet-5-5": {"contextWindow": 1_000_000}}})));
    assert_eq!(subagent_context(&c), Some(AgentSubagentContext { used: 105, size: None }));

    // Its own model's window is reported once a result names it.
    apply_updates(&mut c, t.on_result(&json!({"modelUsage": {"claude-haiku-5-5": {"contextWindow": 200_000}}})));
    assert_eq!(subagent_context(&c), Some(AgentSubagentContext { used: 105, size: Some(200_000) }));
}

fn agent_launch() -> Value {
    json!({"type": "assistant", "uuid": "launch", "message": {"role": "assistant", "content": [
        {"type": "tool_use", "id": "child", "name": "Agent", "input": {"prompt": "Explore"}}]}})
}

fn task_start(agent: &str, tool: &str, run: &str) -> Frame {
    Frame::Cli(json!({"type": "system", "subtype": "task_started", "task_type": "local_agent",
        "task_id": agent, "run_id": run, "tool_use_id": tool, "is_backgrounded": true}))
}

fn resumed_process(frames: Vec<Frame>) -> Vec<Frame> {
    let mut process = load_fixture("resume").pop().unwrap();
    let at = process.iter().position(|f| matches!(f, Frame::Cli(m) if m["type"] == "result")).unwrap();
    process.splice(at..at, frames);
    process
}

async fn load_with_links(
    config: &Path,
    cwd: &Path,
    transcript: &[Value],
    links: Value,
    processes: Vec<Vec<Frame>>,
) -> Harness {
    let cwd = std::fs::canonicalize(cwd).unwrap();
    let dir = config.join("projects").join(history::escape(&cwd));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("root.jsonl"), transcript.iter().map(Value::to_string).collect::<Vec<_>>().join("\n"))
        .unwrap();
    let h = Harness::connect(replay_cli(processes), config.into(), config.join("p"), cwd, Vec::new()).await;
    h.request(
        "session/load",
        json!({"sessionId": "root", "cwd": h.cwd, "mcpServers": [],
        "_meta": {"openidea": {"subagents": links}}}),
    )
    .await
    .unwrap();
    h
}

#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_launched_before_a_compaction_is_known_to_a_new_process() {
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let transcript = [
        agent_launch(),
        json!({"type": "user", "uuid": "done", "parentUuid": "launch", "message": {"role": "user",
            "content": [{"type": "tool_result", "tool_use_id": "child", "content": "OK"}]},
            "toolUseResult": {"agentId": "a1", "status": "completed"}}),
        json!({"type": "system", "subtype": "compact_boundary", "uuid": "boundary", "parentUuid": null}),
    ];
    let process = resumed_process(vec![
        task_start("a1", "send", "again"),
        Frame::Cli(json!({"type": "control_request", "request_id": "ask", "request": {"subtype": "can_use_tool",
            "agent_id": "a1", "tool_use_id": "bash", "tool_name": "Bash", "input": {"command": "sleep 1"}}})),
        Frame::Shim(json!({"type": "control_response"})),
    ]);
    let links = json!([{"sessionId": "child", "agentId": "a1", "parent": null}]);
    let h = load_with_links(config.path(), cwd.path(), &transcript, links, vec![process]).await;
    h.settle().await;
    assert!(h.updates("root", "subagent_update").is_empty());
    h.prompt("root", "Continue").await.unwrap();
    h.settle().await;
    let seen = h.seen.lock();
    assert_eq!(seen.asked.len(), 1);
    assert_eq!(seen.asked[0]["sessionId"], "child");
    drop(seen);
    assert!(
        h.updates("root", "subagent_update")
            .iter()
            .any(|u| u["sessionId"] == "child" && u["state"]["state"] == "running")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_keeps_the_subagents_it_is_given() {
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let transcript = [
        json!({"type": "user", "uuid": "first", "message": {"role": "user", "content": "First"}}),
        json!({"type": "user", "uuid": "second", "parentUuid": "first", "message": {"role": "user", "content": "Second"}}),
    ];
    let kept = json!({"sessionId": "kept", "agentId": "a1", "parent": null});
    let links = json!([kept, {"sessionId": "dropped", "agentId": "a2", "parent": null}]);
    let process = resumed_process(vec![task_start("a1", "send-one", "one"), task_start("a2", "send-two", "two")]);
    let h =
        load_with_links(config.path(), cwd.path(), &transcript, links, vec![resumed_process(vec![]), process]).await;
    h.request(
        "_openidea/rollback",
        json!({"sessionId": "root", "turns": 1, "_meta": {"openidea": {"subagents": [kept]}}}),
    )
    .await
    .unwrap();
    h.prompt("root", "Continue").await.unwrap();
    h.settle().await;
    let updates = h.updates("root", "subagent_update");
    assert!(updates.iter().any(|u| u["sessionId"] == "kept" && u["state"]["state"] == "running"));
    assert!(updates.iter().all(|u| u["sessionId"] == "kept"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_nested_subagent_is_known_to_a_new_process() {
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let transcript = [json!({"type": "user", "uuid": "first", "message": {"role": "user", "content": "Explore"}})];
    let links = json!([{"sessionId": "child", "agentId": "a1", "parent": null},
        {"sessionId": "nested", "agentId": "a2", "parent": "child"}]);
    let h = load_with_links(
        config.path(),
        cwd.path(),
        &transcript,
        links,
        vec![resumed_process(vec![task_start("a2", "send", "again")])],
    )
    .await;
    h.prompt("root", "Continue").await.unwrap();
    h.settle().await;
    assert!(
        h.updates("child", "subagent_update")
            .iter()
            .any(|u| u["sessionId"] == "nested" && u["state"]["state"] == "running")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn task_started_reports_the_agent_id() {
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let process = resumed_process(vec![
        Frame::Cli(agent_launch()),
        task_start("a1", "child", "first"),
        Frame::Cli(json!({"type": "system", "subtype": "task_notification", "task_id": "a1",
            "tool_use_id": "child", "run_id": "first", "status": "completed", "summary": "Done"})),
        task_start("a1", "send", "second"),
    ]);
    let h = load_with_links(config.path(), cwd.path(), &[], json!([]), vec![process]).await;
    h.prompt("root", "Explore").await.unwrap();
    h.settle().await;
    let updates = h.updates("root", "subagent_update");
    let done = updates.iter().position(|u| u["sessionId"] == "child" && u["state"]["state"] == "idle").unwrap();
    for run in [&updates[..done], &updates[done + 1..]] {
        assert!(run.iter().any(|u| u["sessionId"] == "child" && u["_meta"]["openidea"]["agentId"] == "a1"));
    }
}
