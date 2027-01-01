use crate::acp;
use crate::manager::AgentManager;
use crate::model::{
    AgentEntry, AgentEvent, AgentStatus, AgentSubagentStatus, AgentToolStatus, InterruptionReason, Isolation,
    NewAgentTask,
};
use crate::task::client::Client;
use crate::task::store::TaskFile;
use crate::task::{Task, config};
use crate::tests::agents::commands::instance_of;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, manager, task_file, wait_for};
use ide_jsonrpc::Handler;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

pub(in crate::tests) fn agent_chunk(text: &str) -> Value {
    json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})
}

fn cursor_spawn(child: &str) -> Value {
    json!({"sessionUpdate": "subagent_update", "sessionId": child, "title": "Explore",
        "state": {"state": "running"}, "_meta": {"openidea": {"announce": true}}})
}

fn session_settings() -> [Value; 2] {
    [
        json!({"sessionUpdate": "config_option_update", "configOptions": [{
            "id": "model", "type": "select", "category": "model", "currentValue": "other",
            "options": [{"value": "other", "name": "Other"}]
        }]}),
        json!({"sessionUpdate": "usage_update", "used": 900, "size": 1000}),
    ]
}

async fn idle_cursor(mgr: &AgentManager) -> Arc<Task> {
    let task = mgr
        .create(NewAgentTask { provider: "cursor".into(), prompt: text("again"), idle: true, ..Default::default() })
        .await
        .unwrap();
    mgr.task(&task.id).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_shows_output_before_session_new_replies() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { hold_session_new: AtomicBool::new(true), ..Default::default() });
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let task = idle_cursor(&mgr).await;
    task.state.lock().session_id = Some("old".into());
    task.start_fresh.store(true, Ordering::Release);
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while !agent.calls.lock().iter().any(|call| call == "session/new") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        agent.say("arbitrary", "startup");
        while !mgr
            .entries(&task.id, None)
            .unwrap()
            .iter()
            .any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "startup"))
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(task.live.lock().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_routes_child_output_before_updating_the_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let _down = ShutDown(&mgr);
    let task = idle_cursor(&mgr).await;
    task.on_update(Some("new"), &cursor_spawn("child"));
    task.turn_started.store(false, Ordering::Release);
    let config = task.state.lock().task.config.clone();
    task.on_update(Some("child"), &agent_chunk("one"));
    for update in session_settings() {
        task.on_update(Some("child"), &update);
    }
    task.on_update(Some("child"), &agent_chunk(" two"));
    assert!(matches!(
        mgr.entries(&task.id, Some("child".into())).unwrap().as_slice(),
        [AgentEntry::Agent { text, sent_ms: Some(_) }] if text == "one two"
    ));
    assert!(!task.turn_started.load(Ordering::Acquire));
    let s = task.state.lock();
    assert_eq!(s.task.config, config);
    assert!(s.task.usage.is_none());
    assert!(matches!(s.history.conversation.main.entries.as_slice(), [AgentEntry::Subagent { .. }]));
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_routes_replay_by_the_requested_session() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent {
        load_updates: vec![("unknown".into(), agent_chunk("stray")), ("saved".into(), agent_chunk("startup"))],
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let task = idle_cursor(&mgr).await;
    task.state.lock().session_id = Some("saved".into());
    task.adopting_replay.store(true, Ordering::Release);
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(agent.calls.lock().iter().any(|call| call == "session/load"));
    assert!(task.loading_session.lock().is_none());
    let entries = mgr.entries(&task.id, None).unwrap();
    assert_eq!(entries[0], AgentEntry::Agent { text: "startup".into(), sent_ms: None });
    assert!(matches!(&entries[1], AgentEntry::User { text, .. } if text == "earlier question"), "{entries:?}");
    assert_eq!(entries[2], AgentEntry::Agent { text: "replayed history".into(), sent_ms: None });
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_replaces_a_flushed_task_without_moving_the_next_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let _down = ShutDown(&mgr);
    let task = idle_cursor(&mgr).await;
    let sent = Arc::new(Mutex::new(Vec::new()));
    let sink = sent.clone();
    mgr.subscribe_as(
        "",
        Arc::new(move |event| {
            if let AgentEvent::Entry { subagent: None, index, entry, .. } = event {
                sink.lock().push((index, entry));
            }
        }),
    );
    for id in ["launch", "next"] {
        task.on_update(None, &json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "Task: Explore"}));
    }
    task.flush();
    assert!(matches!(&sent.lock()[0], (0, AgentEntry::Tool { id, .. }) if id == "launch"));
    sent.lock().clear();
    let mut spawn = cursor_spawn("child");
    spawn["_meta"]["cursor"] = json!({"toolCallId": "launch"});
    task.on_update(None, &spawn);
    task.on_update(None, &json!({"sessionUpdate": "tool_call_update", "toolCallId": "next", "status": "completed"}));
    task.flush();
    let sent = sent.lock();
    assert_eq!(sent.len(), 2);
    let entries = mgr.entries(&task.id, None).unwrap();
    assert_eq!(entries.len(), 2);
    for (index, entry) in sent.iter() {
        assert_eq!(entry, &entries[*index as usize]);
    }
    assert!(sent.iter().any(|e| matches!(e, (0, AgentEntry::Subagent { id, .. }) if id == "child")));
    assert!(
        sent.iter()
            .any(|e| matches!(e, (1, AgentEntry::Tool { id, status: AgentToolStatus::Completed, .. }) if id == "next"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_cursor_drops_unknown_sessions_while_the_parent_is_connected() {
    for provider in ["cursor", "claude"] {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = manager(tmp.path(), Arc::default());
        let _down = ShutDown(&mgr);
        let created = mgr
            .create(NewAgentTask { provider: provider.into(), prompt: text("again"), ..Default::default() })
            .await
            .unwrap();
        wait_for(&mgr, &created.id, AgentStatus::Ready).await;
        let task = mgr.task(&created.id).unwrap();
        let before = mgr.entries(&task.id, None).unwrap();
        let original = task.state.lock().task.clone();
        task.turn_started.store(false, Ordering::Release);
        task.on_update(Some("unknown"), &agent_chunk("stray"));
        for update in session_settings() {
            task.on_update(Some("unknown"), &update);
        }
        let after = mgr.entries(&task.id, None).unwrap();
        let current = task.state.lock().task.clone();
        if provider == "claude" {
            assert!(matches!(after.last(), Some(AgentEntry::Agent { text, .. }) if text.ends_with("stray")));
            assert_eq!(current.model.as_deref(), Some("other"));
            assert_eq!(current.usage.unwrap().used, 900);
            continue;
        }
        assert_eq!(after, before);
        assert!(task.state.lock().history.conversation.saved_subagents().is_empty());
        assert_eq!(current.config, original.config);
        assert_eq!(current.usage, original.usage);
        assert!(!task.turn_started.load(Ordering::Acquire));
        task.on_update(Some("s1"), &cursor_spawn("unknown"));
        task.on_update(Some("unknown"), &agent_chunk("child"));
        assert!(matches!(
            mgr.entries(&task.id, Some("unknown".into())).unwrap().as_slice(),
            [AgentEntry::Agent { text, .. }] if text == "child"
        ));
        task.on_update(None, &agent_chunk("parent"));
        task.live.lock().as_ref().unwrap().peer.kill();
        task.on_update(Some("new"), &agent_chunk(" again"));
        assert!(matches!(
            mgr.entries(&task.id, None).unwrap().last(),
            Some(AgentEntry::Agent { text, .. }) if text == "parent again"
        ));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_only_creates_cards_for_valid_spawns() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let _down = ShutDown(&mgr);
    let task = idle_cursor(&mgr).await;
    let dialect = acp::Dialect::wrap(Client::new(&task, task.shared.shutdown_epoch(), None));
    let send = |update: Value| {
        dialect.on_notification("session/update", json!({"sessionId": "parent", "update": update}));
    };
    let spawn = |id: &str| {
        json!({"sessionUpdate": "subagent_spawned", "subagentSessionId": id,
        "name": "Explore", "task": "Find tests", "capabilities": {}})
    };
    let finish =
        |state: &str| json!({"sessionUpdate": "subagent_state_update", "subagentSessionId": "child", "state": state});
    send(spawn(""));
    send(spawn("parent"));
    send(finish("unknown"));
    send(finish("completed"));
    assert!(mgr.entries(&task.id, None).unwrap().is_empty());
    assert!(task.state.lock().history.conversation.saved_subagents().is_empty());
    send(spawn("child"));
    send(finish("completed"));
    let done = mgr.entries(&task.id, None).unwrap();
    assert!(matches!(done.as_slice(), [AgentEntry::Subagent {
        title: Some(title), description: Some(description), status: AgentSubagentStatus::Done, ended_ms: Some(_), ..
    }] if title == "Explore" && description == "Find tests"));
    send(spawn("child"));
    assert_eq!(mgr.entries(&task.id, None).unwrap(), done);
    send(spawn("child.2"));
    let entries = mgr.entries(&task.id, None).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0], done[0]);
    assert!(
        matches!(&entries[1], AgentEntry::Subagent { id, status: AgentSubagentStatus::Running, .. } if id == "child.2")
    );
}

pub(in crate::tests) fn cursor_subagent_updates() -> Vec<(String, Value)> {
    vec![
        (
            "parent".into(),
            json!({"sessionUpdate": "tool_call", "toolCallId": "launch",
            "title": "Task: Explore", "status": "completed"}),
        ),
        (
            "parent".into(),
            json!({"sessionUpdate": "subagent_spawned", "subagentSessionId": "child",
            "name": "Explore", "task": "Find tests", "capabilities": {}, "_meta": {"cursor": {"toolCallId": "launch"}}}),
        ),
        (
            "child".into(),
            json!({"sessionUpdate": "tool_call", "toolCallId": "read",
            "title": "Read tests.rs", "status": "completed"}),
        ),
        ("child".into(), agent_chunk("Found tests.rs")),
        (
            "parent".into(),
            json!({"sessionUpdate": "subagent_state_update",
            "subagentSessionId": "child", "state": "completed"}),
        ),
    ]
}

pub(in crate::tests) fn check_cursor_child(entries: &[AgentEntry]) {
    assert!(
        matches!(entries, [AgentEntry::Tool { id, .. }, AgentEntry::Agent { text, .. }]
        if id == "read" && text == "Found tests.rs"),
        "{entries:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_cards_and_child_history_survive_restart() {
    for completed in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let id = {
            let mgr = manager(tmp.path(), Arc::default());
            let _down = ShutDown(&mgr);
            let task = idle_cursor(&mgr).await;
            task.state.lock().session_id = Some("parent".into());
            let dialect = acp::Dialect::wrap(Client::new(&task, task.shared.shutdown_epoch(), None));
            let mut updates = cursor_subagent_updates();
            if !completed {
                updates.pop();
            }
            for (session, update) in updates {
                dialect.on_notification("session/update", json!({"sessionId": session, "update": update}));
            }
            task.persist();
            task.id.clone()
        };
        let file: TaskFile = serde_json::from_slice(&std::fs::read(task_file(tmp.path(), &id)).unwrap()).unwrap();
        let saved = if completed { AgentSubagentStatus::Done } else { AgentSubagentStatus::Running };
        assert!(matches!(file.entries.as_slice(), [AgentEntry::Subagent { id, status, .. }]
            if id == "child" && *status == saved));
        assert_eq!(file.subagents.len(), 1);
        assert_eq!(file.subagents[0].id, "child");
        check_cursor_child(&file.subagents[0].entries);

        let mgr = manager(tmp.path(), Arc::default());
        let _down = ShutDown(&mgr);
        let main = mgr.entries(&id, None).unwrap();
        let expected = if completed { AgentSubagentStatus::Done } else { AgentSubagentStatus::Cancelled };
        assert!(matches!(main.as_slice(), [AgentEntry::Subagent {
            id, title: Some(title), description: Some(description), status, ended_ms: Some(_), ..
        }] if id == "child" && title == "Explore" && description == "Find tests" && *status == expected));
        assert_eq!(mgr.entries(&id, Some("child".into())).unwrap(), file.subagents[0].entries);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_adopts_subagent_replay_only_for_empty_history() {
    let tmp = tempfile::tempdir().unwrap();
    let (empty, legacy) = {
        let mgr = manager(tmp.path(), Arc::default());
        let _down = ShutDown(&mgr);
        let empty = idle_cursor(&mgr).await;
        let legacy = idle_cursor(&mgr).await;
        // Older Cursor sessions recorded only the launch tool.
        legacy.on_update(Some("parent"), &cursor_subagent_updates()[0].1);
        for task in [&empty, &legacy] {
            task.state.lock().session_id = Some("parent".into());
            task.persist();
        }
        (empty.id.clone(), legacy.id.clone())
    };
    for (id, adopt) in [(&empty, true), (&empty, false), (&legacy, false)] {
        let agent = Arc::new(FakeAgent { load_updates: cursor_subagent_updates(), ..Default::default() });
        let mgr = manager(tmp.path(), agent.clone());
        let _down = ShutDown(&mgr);
        let task = mgr.task(id).unwrap();
        assert_eq!(task.adopts_replay(), adopt);
        let before = mgr.entries(id, None).unwrap();
        task.ensure_session(task.shared.shutdown_epoch()).await.unwrap();
        assert!(agent.calls.lock().iter().any(|call| call == "session/load"));
        assert!(!task.adopts_replay());
        let main = mgr.entries(id, None).unwrap();
        if !adopt {
            assert_eq!(main, before);
        }
        if id == &legacy {
            assert!(matches!(main.as_slice(), [AgentEntry::Tool { id, .. }] if id == "launch"));
            assert!(mgr.entries(id, Some("child".into())).is_err());
        } else {
            assert!(
                matches!(main.as_slice(), [
                AgentEntry::Subagent { id, status: AgentSubagentStatus::Done, .. },
                AgentEntry::User { .. }, AgentEntry::Agent { .. }
            ] if id == "child"),
                "{main:?}"
            );
            check_cursor_child(&mgr.entries(id, Some("child".into())).unwrap());
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_approval_switch_resolves_pending_and_survives_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let new = || NewAgentTask {
        project_root: None,
        prompt: text("Fix"),
        provider: "cursor".into(),
        config: Vec::new(),
        isolation: Isolation::Local,
        base: None,
        ..Default::default()
    };
    let task = mgr.create(new()).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    mgr.set_config(&task.id, config::CURSOR_APPROVAL, "bypass".into()).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(
        mgr.entries(&task.id, None)
            .unwrap()
            .iter()
            .any(|e| matches!(e, AgentEntry::Permission { chosen: Some(name), .. } if name == "Allow"))
    );
    // Agent config updates must not erase the client's approval setting.
    mgr.prompt(&task.id, text("late option"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let t = mgr.task(&task.id).unwrap();
    assert!(config::bypass_approvals(&t.state.lock().task.config));
    t.kill();
    mgr.prompt(&task.id, text("Fix again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(!agent.calls.lock().iter().any(|c| c.contains("bypass")));
    assert!(config::bypass_approvals(&mgr.shared.known_config("cursor")));
    mgr.set_config(&task.id, config::CURSOR_APPROVAL, "ask".into()).await.unwrap();
    mgr.prompt(&task.id, text("Fix once more"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    // A task created without choosing approvals still asks; the New Task page sends the default.
    let other = mgr.create(new()).await.unwrap();
    wait_for(&mgr, &other.id, AgentStatus::NeedsInput).await;
    mgr.cancel(&other.id, None).unwrap();
    wait_for(&mgr, &other.id, AgentStatus::Ready).await;
    mgr.shutdown();
}

/// Saving or dropping a Cursor instance on disk is reflected on the very first `providers()` call.
#[tokio::test(flavor = "multi_thread")]
async fn new_cursor_instance_has_approval_option_on_first_providers_call() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);
    // Saved through the API: base_provider_id and providers() see it immediately without reload_providers().
    mgr.save_custom_agent(instance_of("cursor-work", "cursor")).unwrap();
    assert_eq!(mgr.base_provider_id("cursor-work"), "cursor");
    // Hand-written on disk: providers() updates its cache before mapping per-provider options.
    std::fs::write(tmp.path().join("agents/cursor-disk.toml"), "base = \"cursor\"\nname = \"Cursor Disk\"\n").unwrap();
    let list = mgr.providers();
    for id in ["cursor-work", "cursor-disk"] {
        let info = list.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("{id}"));
        assert!(info.config.iter().any(|o| o.id == config::CURSOR_APPROVAL), "{id}: {:?}", info.config);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_capacity_retry_pauses_after_three_continuations_and_resumes_on_request() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.capacity_errors.lock() = 4;
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let task = mgr
        .create(NewAgentTask { provider: "cursor".into(), prompt: text("edit once"), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let handle = mgr.task(&task.id).unwrap();
    let snap = handle.state.lock().snapshot();
    assert_eq!(snap.interrupted.unwrap().reason, InterruptionReason::CursorCapacity);
    assert!(snap.retry.is_none());
    let entries = mgr.entries(&task.id, None).unwrap();
    let attempts: Vec<_> = entries
        .iter()
        .filter_map(|e| match e {
            AgentEntry::User { retry_attempt, .. } => *retry_attempt,
            _ => None,
        })
        .collect();
    assert_eq!(attempts, [1, 2, 3]);
    assert_eq!(entries.iter().filter(|e| matches!(e, AgentEntry::Tool { .. })).count(), 1);
    assert_eq!(agent.prompts.lock().len(), 4);
    mgr.resume(&task.id).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(handle.state.lock().task.interrupted.is_none());
    assert_eq!(agent.prompts.lock().len(), 5);
    assert!(
        agent
            .prompts
            .lock()
            .iter()
            .skip(1)
            .all(|p| p[0]["text"].as_str().unwrap().contains("Inspect the current workspace"))
    );
    assert!(matches!(
        mgr.entries(&task.id, None).unwrap().last(),
        Some(AgentEntry::Agent { text, .. }) if text == "resumed cleanly"
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cursor_failure_before_any_output_retries_and_resumes_with_the_original_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.capacity_errors.lock() = 4;
    *agent.capacity_detail.lock() = Some("Connection stalled".into());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let task = mgr
        .create(NewAgentTask { provider: "cursor".into(), prompt: text("again"), ..Default::default() })
        .await
        .unwrap();
    let handle = mgr.task(&task.id).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while handle.state.lock().task.retry.is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let retry = handle.state.lock().task.retry.clone().unwrap();
    assert_eq!(retry.error.as_deref(), Some("Error: RetriableError: Connection stalled"));
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(handle.state.lock().task.interrupted.as_ref().unwrap().reason, InterruptionReason::CursorCapacity);
    mgr.resume(&task.id).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    // Nothing came back before each failure, so Cursor may never have recorded the prompt:
    // the retries and Resume send it again rather than asking to continue.
    let prompts = agent.prompts.lock();
    assert_eq!(prompts.len(), 5);
    assert!(prompts.iter().all(|p| p[0]["text"] == "again"), "{prompts:?}");
    drop(prompts);
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(matches!(entries.last(), Some(AgentEntry::Agent { text, .. }) if text == "second turn"));
    assert_eq!(entries.iter().filter(|e| matches!(e, AgentEntry::User { recovery: None, .. })).count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_capacity_retry_can_be_stopped_or_replaced_during_backoff() {
    for send_now in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent::default());
        *agent.capacity_errors.lock() = 1;
        let mgr = manager(tmp.path(), agent.clone());
        let _down = ShutDown(&mgr);
        let task = mgr
            .create(NewAgentTask { provider: "cursor".into(), prompt: text("edit once"), ..Default::default() })
            .await
            .unwrap();
        let handle = mgr.task(&task.id).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while handle.state.lock().task.retry.is_none() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        let retry = handle.state.lock().task.retry.clone().unwrap();
        assert_eq!((retry.attempt, retry.max_retries, retry.deadline_ms), (1, Some(3), None));
        if !send_now {
            mgr.cancel(&task.id, None).unwrap();
            wait_for(&mgr, &task.id, AgentStatus::Ready).await;
            assert_eq!(agent.prompts.lock().len(), 1);
            assert!(handle.state.lock().task.retry.is_none());
        }
        mgr.prompt(&task.id, text("again"), send_now).await.unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        assert_eq!(agent.prompts.lock().len(), 2);
        assert_eq!(agent.prompts.lock()[1][0]["text"], "again");
    }
}
