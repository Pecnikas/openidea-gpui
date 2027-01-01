use crate::manager::AgentManager;
#[cfg(not(windows))]
use crate::model::AgentToolStatus;
use crate::model::{AgentEntry, AgentEvent, AgentQueued, AgentStatus, Isolation, NewAgentTask};
use crate::tests::changes::concurrent::start_local_task;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, manager, shut_down, task_file, until, wait_for};
use ide_jsonrpc::codes;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[tokio::test(flavor = "multi_thread")]
async fn steers_through_session_steering() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { session_steering: true, ..FakeAgent::default() });
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("wait"),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    assert!(mgr.task(&task.id).unwrap().state.lock().task.capabilities.steer);

    mgr.prompt(&task.id, text("also this"), true).await.unwrap();
    assert!(agent.calls.lock().iter().any(|c| c == "_session/steering \"also this\""));
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(matches!(entries.last(), Some(AgentEntry::User { steered: true, .. })));
    assert!(mgr.task(&task.id).unwrap().state.lock().task.queue.is_empty());

    // The agent didn't take it into the turn: the turn stops and it goes next, as without
    // steering (the fake agent's next turn asks for permission).
    mgr.prompt(&task.id, text("too late"), true).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::User { text, steered: false, .. } if text == "too late")));
    assert!(!entries.iter().any(|e| matches!(e, AgentEntry::User { text, steered: true, .. } if text == "too late")));
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_queue_actions_refresh_the_queue_without_starting_another_turn() {
    use ide_core::error::ErrorKind;

    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask { provider: "claude".into(), prompt: text("ask"), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    let handle = mgr.task(&task.id).unwrap();
    let queued = handle.state.lock().task.queue[0].id.clone();
    let permission = *handle.permissions.lock().keys().next().unwrap();
    let (tx, mut updates) = tokio::sync::mpsc::unbounded_channel();
    let weak = Arc::downgrade(&handle);
    mgr.subscribe_as(
        "",
        Arc::new(move |event| {
            if let AgentEvent::Task { task } = event
                && task.queue.is_empty()
                && let Some(handle) = weak.upgrade()
            {
                let _ = tx.send(handle.turns.load(Ordering::Acquire));
            }
        }),
    );
    mgr.respond(&task.id, permission, Some("yes".into())).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(updates.try_recv().unwrap(), 1, "publish the dequeue before starting the second turn");
    while updates.try_recv().is_ok() {}

    for error in
        [mgr.unqueue(&task.id, &queued).unwrap_err(), mgr.send_queued_now(&task.id, &queued).await.unwrap_err()]
    {
        assert_eq!(error.kind, ErrorKind::OutOfSync);
        assert_eq!(updates.try_recv().unwrap(), 2, "a stale action gets the current queue");
    }
    assert!(!handle.state.lock().busy);
    assert_eq!(mgr.unqueue("missing-task", &queued).unwrap_err().kind, ErrorKind::NotFound);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_keeps_queued_messages_when_the_agent_reports_a_normal_end() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let id = start_local_task(&mgr, None, "review").await;
    mgr.prompt(&id, text("again"), false).await.unwrap();

    // The agent returns end_turn when Stop cancels its permission request.
    mgr.cancel(&id, None).unwrap();
    wait_for(&mgr, &id, AgentStatus::Ready).await;
    assert_eq!(queued_texts(&mgr, &id), ["again"]);
    assert_eq!(agent.prompts.lock().len(), 1);
    assert!(!mgr.task_snapshot(&id).unwrap().unread);
}

#[tokio::test]
async fn stop_after_send_now_keeps_the_message_queued() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let id = start_local_task(&mgr, None, "review").await;
    mgr.prompt(&id, text("again"), false).await.unwrap();
    let queued = mgr.task_snapshot(&id).unwrap().queue[0].id.clone();

    mgr.send_queued_now(&id, &queued).await.unwrap();
    mgr.cancel(&id, None).unwrap();
    wait_for(&mgr, &id, AgentStatus::Ready).await;
    assert_eq!(queued_texts(&mgr, &id), ["again"]);
    assert_eq!(agent.prompts.lock().len(), 1);
}

#[tokio::test]
async fn stop_during_network_retry_leaves_the_next_prompt_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    agent.prompt_errors.lock().push_back((codes::INTERNAL_ERROR, "network error: connection reset by peer".into()));
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_network_probe(|_| false);
    // Stop must wake the wait well before the next probe.
    mgr.set_network_probe_delays(60_000, 60_000);
    let task = mgr
        .create(NewAgentTask { prompt: text("first"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    until(|| mgr.task_snapshot(&task.id).unwrap().retry.is_some()).await;
    assert!(mgr.task_snapshot(&task.id).unwrap().retry.is_some());

    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(mgr.task_snapshot(&task.id).unwrap().retry.is_none());
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(agent.prompts.lock().len(), 2);
    assert_eq!(agent.prompts.lock()[1][0]["text"], "again");
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_sent_while_busy_are_queued_and_send_now_interrupts() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("wait"),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    let queue = mgr.task(&task.id).unwrap().state.lock().task.queue.clone();
    assert_eq!(queue.iter().map(|q| q.prompt.text.as_str()).collect::<Vec<_>>(), ["again"]);
    assert!(mgr.prompt(&task.id, text("  "), false).await.is_err());

    // Sending it now joins the running turn when the agent takes messages mid-turn.
    mgr.send_queued_now(&task.id, &queue[0].id).await.unwrap();
    assert!(agent.calls.lock().iter().any(|c| c == "_openidea/steer \"again\""));
    assert!(!agent.calls.lock().iter().any(|c| c == "session/cancel"));
    assert!(mgr.task(&task.id).unwrap().state.lock().task.queue.is_empty());
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::User { text, steered: true, .. } if text == "again")));
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    // Stopping a turn keeps the queue for later.
    mgr.prompt(&task.id, text("wait"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    agent.calls.lock().retain(|c| c != "session/cancel");
    mgr.prompt(&task.id, text("later"), false).await.unwrap();
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let queued = mgr.task(&task.id).unwrap().state.lock().task.queue.clone();
    assert_eq!(queued.len(), 1);
    assert_eq!(mgr.unqueue(&task.id, &queued[0].id).unwrap().prompt.text, "later");
    assert!(mgr.task(&task.id).unwrap().state.lock().task.queue.is_empty());
}

#[cfg(not(windows))]
#[tokio::test(flavor = "multi_thread")]
async fn shell_commands_show_in_the_conversation_and_go_with_the_next_message() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let turns = agent.prompts.lock().len();

    mgr.run_shell(&task.id, " echo shell-out ", ide_core::CancellationToken::new()).await.unwrap();
    assert_eq!(agent.prompts.lock().len(), turns, "a `!` command starts no turn");
    let entries = mgr.entries(&task.id, None).unwrap();
    let Some(AgentEntry::Tool { title, kind, status, output, .. }) = entries.last() else {
        panic!("no entry for the command: {entries:?}")
    };
    assert_eq!((title.as_str(), kind.as_str(), *status), ("! echo shell-out", "execute", AgentToolStatus::Completed));
    assert_eq!(output.as_deref(), Some("shell-out"));

    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let sent = agent.prompts.lock().last().cloned().unwrap();
    assert_eq!(
        sent.pointer("/0/text").and_then(Value::as_str),
        Some(
            "<bash-input>echo shell-out</bash-input>\n<bash-stdout>shell-out</bash-stdout><bash-stderr></bash-stderr>"
        )
    );
    assert_eq!(sent.pointer("/1/text").and_then(Value::as_str), Some("again"));
    // Only once.
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let sent = agent.prompts.lock().last().cloned().unwrap();
    assert_eq!(sent.pointer("/0/text").and_then(Value::as_str), Some("again"));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idle_task_starts_no_turn_until_its_first_message() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("! echo first"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            idle: true,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!((task.status, task.title.as_str()), (AgentStatus::Ready, "! echo first"));

    mgr.run_shell(&task.id, "echo first", ide_core::CancellationToken::new()).await.unwrap();
    assert!(agent.prompts.lock().is_empty(), "an idle task starts no turn");
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let sent = agent.prompts.lock().last().cloned().unwrap();
    assert!(sent.pointer("/0/text").and_then(Value::as_str).is_some_and(|t| t.contains("echo first")));
    assert_eq!(sent.pointer("/1/text").and_then(Value::as_str), Some("again"));
}

/// A task of a native Claude-like agent, working on `prompt`.
async fn steering_task(tmp: &Path, agent: &Arc<FakeAgent>, prompt: &str) -> (AgentManager, String) {
    let mgr = manager(tmp, agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text(prompt),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    (mgr, task.id)
}

pub(in crate::tests) fn waiting(mgr: &AgentManager, id: &str) -> Vec<AgentQueued> {
    mgr.task(id).unwrap().state.lock().task.steering.clone()
}

pub(super) fn queued_texts(mgr: &AgentManager, id: &str) -> Vec<String> {
    mgr.task(id).unwrap().state.lock().task.queue.iter().map(|q| q.prompt.text.clone()).collect()
}

fn steered_entries(mgr: &AgentManager, id: &str) -> Vec<String> {
    let entries = mgr.entries(id, None).unwrap();
    entries
        .iter()
        .filter_map(|e| match e {
            AgentEntry::User { text, steered: true, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steered_message_waits_until_the_agent_takes_it() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { steer_waits: true, ..FakeAgent::default() });
    let (mgr, id) = steering_task(tmp.path(), &agent, "wait").await;

    mgr.prompt(&id, text("also this"), true).await.unwrap();
    let held = waiting(&mgr, &id);
    assert_eq!(held.iter().map(|q| q.prompt.text.as_str()).collect::<Vec<_>>(), ["also this"]);
    assert!(queued_texts(&mgr, &id).is_empty());
    assert!(steered_entries(&mgr, &id).is_empty(), "not in the conversation before the agent takes it");
    let sent = agent.steers.lock()[0].clone();
    assert_eq!(sent["id"], held[0].id.as_str());
    assert!(sent.get("now").is_none(), "the agent takes it at its next step");
    let saved: Value = serde_json::from_slice(&std::fs::read(task_file(tmp.path(), &id)).unwrap()).unwrap();
    assert_eq!(saved.pointer("/task/steering/0/id").and_then(Value::as_str), Some(held[0].id.as_str()));

    agent.latest().notify("_openidea/steer_taken", json!({ "sessionId": "s1", "id": held[0].id })).unwrap();
    // The message leaves the waiting ones just before it joins the conversation.
    until(|| waiting(&mgr, &id).is_empty() && !steered_entries(&mgr, &id).is_empty()).await;
    assert_eq!(steered_entries(&mgr, &id), ["also this"]);
    assert!(queued_texts(&mgr, &id).is_empty());
    mgr.cancel(&id, None).unwrap();
    wait_for(&mgr, &id, AgentStatus::Ready).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn steered_messages_the_agent_drops_wait_in_the_queue_for_the_user() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { steer_waits: true, ..FakeAgent::default() });
    let (mgr, id) = steering_task(tmp.path(), &agent, "hold").await;
    mgr.prompt(&id, text("queued"), false).await.unwrap();
    for steer in ["first", "second", "third"] {
        mgr.prompt(&id, text(steer), true).await.unwrap();
    }
    let held = waiting(&mgr, &id);

    // Dropped ones go first in the queue, in the order they were sent.
    for item in &held[..2] {
        agent.latest().notify("_openidea/steer_dropped", json!({ "sessionId": "s1", "id": item.id })).unwrap();
    }
    until(|| waiting(&mgr, &id).len() == 1).await;
    assert_eq!(queued_texts(&mgr, &id), ["first", "second", "queued"]);

    // One still waiting when the turn ends joins them, and none of them is sent on its own.
    let turns = agent.prompts.lock().len();
    agent.go.store(1, Ordering::Release);
    wait_for(&mgr, &id, AgentStatus::Ready).await;
    assert!(waiting(&mgr, &id).is_empty());
    assert_eq!(queued_texts(&mgr, &id), ["first", "second", "third", "queued"]);
    assert_eq!(agent.prompts.lock().len(), turns);
    assert!(steered_entries(&mgr, &id).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn send_now_on_a_waiting_message_asks_the_agent_to_take_it_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { steer_waits: true, ..FakeAgent::default() });
    let (mgr, id) = steering_task(tmp.path(), &agent, "wait").await;
    mgr.prompt(&id, text("also this"), true).await.unwrap();
    let held = waiting(&mgr, &id);

    mgr.send_queued_now(&id, &held[0].id).await.unwrap();
    let calls = agent.calls.lock().clone();
    assert!(calls.contains(&format!("_openidea/steer_now {}", held[0].id)), "{calls:?}");
    assert!(!calls.contains(&"session/cancel".to_owned()));
    // It waits until the agent reports taking it.
    assert_eq!(waiting(&mgr, &id), held);
    assert!(mgr.unqueue(&id, &held[0].id).is_err(), "a waiting message can't be taken back");
    agent.latest().notify("_openidea/steer_taken", json!({ "sessionId": "s1", "id": held[0].id })).unwrap();
    // The message leaves the waiting ones just before it joins the conversation.
    until(|| waiting(&mgr, &id).is_empty() && !steered_entries(&mgr, &id).is_empty()).await;
    assert_eq!(steered_entries(&mgr, &id), ["also this"]);
    mgr.cancel(&id, None).unwrap();
    wait_for(&mgr, &id, AgentStatus::Ready).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn send_now_on_a_waiting_message_stops_an_agent_that_cant_take_it_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { steer_waits: true, refuses_steer_now: true, ..FakeAgent::default() });
    let (mgr, id) = steering_task(tmp.path(), &agent, "wait").await;
    mgr.prompt(&id, text("also this"), true).await.unwrap();
    let held = waiting(&mgr, &id);

    mgr.send_queued_now(&id, &held[0].id).await.unwrap();
    // The fake agent's next turn asks for permission.
    wait_for(&mgr, &id, AgentStatus::NeedsInput).await;
    assert!(agent.calls.lock().contains(&"session/cancel".to_owned()));
    assert!(waiting(&mgr, &id).is_empty() && queued_texts(&mgr, &id).is_empty());
    let entries = mgr.entries(&id, None).unwrap();
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::User { text, steered: false, .. } if text == "also this")));
    mgr.cancel(&id, None).unwrap();
    wait_for(&mgr, &id, AgentStatus::Ready).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn send_now_on_a_queued_message_asks_the_agent_to_take_it_at_once() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { steer_waits: true, ..FakeAgent::default() });
    let (mgr, id) = steering_task(tmp.path(), &agent, "wait").await;
    mgr.prompt(&id, text("again"), false).await.unwrap();
    let queued = mgr.task(&id).unwrap().state.lock().task.queue[0].id.clone();

    mgr.send_queued_now(&id, &queued).await.unwrap();
    assert_eq!(agent.steers.lock()[0]["now"], true);
    assert!(queued_texts(&mgr, &id).is_empty());
    assert_eq!(waiting(&mgr, &id).iter().map(|q| q.prompt.text.as_str()).collect::<Vec<_>>(), ["again"]);
    mgr.cancel(&id, None).unwrap();
    wait_for(&mgr, &id, AgentStatus::Ready).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn waiting_messages_are_queued_after_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { steer_waits: true, ..FakeAgent::default() });
    let (mgr, id) = steering_task(tmp.path(), &agent, "wait").await;
    mgr.prompt(&id, text("also this"), true).await.unwrap();
    // As saved before the app quit without stopping the agent.
    let saved = std::fs::read(task_file(tmp.path(), &id)).unwrap();
    shut_down(&mgr, &agent).await;
    let restored = manager(tmp.path(), Arc::new(FakeAgent::default()));
    assert_eq!(queued_texts(&restored, &id), ["also this"], "stopped with the app");
    assert!(waiting(&restored, &id).is_empty());
    restored.shutdown();

    std::fs::write(task_file(tmp.path(), &id), saved).unwrap();
    let restored = manager(tmp.path(), Arc::new(FakeAgent::default()));
    assert_eq!(queued_texts(&restored, &id), ["also this"], "after a crash");
    assert!(waiting(&restored, &id).is_empty());
    restored.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn send_now_interrupts_the_turn_when_steering_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { session_steering: true, ..FakeAgent::default() });
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("wait"),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    mgr.prompt(&task.id, text("too late"), false).await.unwrap();
    let queued = mgr.task(&task.id).unwrap().state.lock().task.queue[0].id.clone();

    mgr.send_queued_now(&task.id, &queued).await.unwrap();
    // The fake agent's next turn asks for permission.
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let calls = agent.calls.lock().clone();
    assert!(calls.contains(&"_session/steering \"too late\"".to_owned()), "{calls:?}");
    assert!(calls.contains(&"session/cancel".to_owned()), "{calls:?}");
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::User { text, steered: false, .. } if text == "too late")));
    assert!(mgr.task(&task.id).unwrap().state.lock().task.queue.is_empty());
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
}
