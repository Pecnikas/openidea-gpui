use crate::acp::openidea::BACKGROUND_TASKS_UPDATE;
use crate::manager::AgentManager;
use crate::model::{AgentEntry, AgentEvent, AgentStatus, AgentSubagentStatus, Isolation, NewAgentTask};
use crate::task::Task;
use crate::task::client::Client;
use crate::task::turn::checkout::turn_starts;
use crate::tests::agents::cursor::agent_chunk;
use crate::tests::changes::turns::{Checkout, Eol, one_turn};
use crate::tests::turn::questions::text;
use crate::tests::turn::steering::queued_texts;
use crate::tests::{
    FakeAgent, ShutDown, cancelled, chosen, idle_task, manager, open_requests, task_file, until, wait_for,
};
use ide_jsonrpc::Handler;
use parking_lot::Mutex;
use serde_json::{Value, json};

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

// Observe the handler's answer even when rollback closes its transport.
fn rollback_permission(task: &Arc<Task>, child: &'static str) -> tokio::task::JoinHandle<Value> {
    let client = Client::new(task, task.shared.shutdown_epoch(), None);
    tokio::task::spawn_blocking(move || {
        let params = json!({"sessionId": child, "toolCall": {"toolCallId": "read", "title": "Read file"},
            "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"}]});
        client.on_request("session/request_permission", params).unwrap()
    })
}

async fn two_turns_with_subagents(
    mgr: &AgentManager,
    provider: &str,
) -> (Arc<Task>, u32, tokio::task::JoinHandle<Value>) {
    let created = mgr
        .create(NewAgentTask {
            prompt: text("silent"),
            provider: provider.into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    let task = mgr.task(&created.id).unwrap();
    let id = &task.id;
    wait_for(mgr, id, AgentStatus::Ready).await;
    let spawn = |parent: Option<&str>, child: &str| {
        let update = json!({"sessionUpdate": "subagent_update", "sessionId": child,
            "title": child, "state": {"state": "running"}});
        task.on_update(parent, &update);
    };
    spawn(None, "worker");
    spawn(Some("worker"), "nested");
    spawn(None, "finished");
    task.on_update(
        None,
        &json!({"sessionUpdate": "subagent_update", "sessionId": "finished",
        "state": {"state": "idle", "stopReason": "end_turn"}}),
    );
    task.on_update(
        None,
        &json!({"sessionUpdate": "session_message", "messageId": "reply",
        "senderSessionId": "finished", "recipientSessionId": "s1", "content": [{"type": "text", "text": "Found it"}]}),
    );

    let answer = rollback_permission(&task, "worker");
    let request = open_requests(mgr, id, 1).await[0];
    mgr.prompt(id, text("silent"), false).await.unwrap();
    wait_for(mgr, id, AgentStatus::Ready).await;
    spawn(None, "dropped");
    task.on_update(
        None,
        &json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": [
        {"task_id": "job", "task_type": "local_bash", "description": "Check files"}]}),
    );
    {
        let state = task.state.lock();
        assert_eq!(state.task.background.len(), 1);
        assert_eq!(state.background_tasks.len(), 1);
    }
    assert!(task.permissions.lock().contains_key(&request));
    (task, request, answer)
}

fn announce_child(task: &Arc<Task>, parent: Option<&str>, child: &str) {
    task.on_update(
        parent,
        &json!({"sessionUpdate": "subagent_update", "sessionId": child,
        "title": child, "state": {"state": "running"}}),
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dropped_subagent_no_longer_reaches_the_task() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let (task, _, _kept_answer) = two_turns_with_subagents(&mgr, "codex").await;
    announce_child(&task, Some("dropped"), "grandchild");
    let answer = rollback_permission(&task, "grandchild");
    open_requests(&mgr, &task.id, 2).await;
    mgr.rollback(&task.id, 1, false).await.unwrap();
    let snapshot = || {
        let s = task.state.lock();
        (
            s.history.conversation.main.entries.clone(),
            json!(s.history.conversation.saved_subagents()),
            s.task.usage.clone(),
            s.task.title.clone(),
        )
    };
    let before = snapshot();
    for child in ["dropped", "grandchild"] {
        task.on_update(Some(child), &agent_chunk("late text"));
        announce_child(&task, Some(child), "late worker");
        task.on_update(Some(child), &json!({"sessionUpdate": "usage_update", "used": 900, "size": 1000}));
        task.on_update(Some(child), &json!({"sessionUpdate": "session_info_update", "title": "late title"}));
    }
    announce_child(&task, None, "dropped");
    for (sender, recipient) in [("grandchild", "worker"), ("worker", "dropped")] {
        task.on_update(
            Some("s1"),
            &json!({"sessionUpdate": "session_message", "messageId": sender,
            "senderSessionId": sender, "recipientSessionId": recipient,
            "content": [{"type": "text", "text": "late reply"}]}),
        );
    }
    assert_eq!(snapshot(), before);
    let timeout = Duration::from_secs(2);
    assert_eq!(tokio::time::timeout(timeout, answer).await.unwrap().unwrap(), cancelled());
    let permission = rollback_permission(&task, "dropped");
    assert_eq!(tokio::time::timeout(timeout, permission).await.unwrap().unwrap(), cancelled());
    let client = Client::new(&task, task.shared.shutdown_epoch(), None);
    let form = tokio::task::spawn_blocking(move || {
        client
            .on_request(
                "elicitation/create",
                json!({
                    "sessionId": "grandchild", "mode": "form", "message": "Which layout?",
                    "requestedSchema": {"type": "object", "properties": {"layout": {"type": "string"}}}
                }),
            )
            .unwrap()
    });
    assert_eq!(tokio::time::timeout(timeout, form).await.unwrap().unwrap(), json!({"action": "cancel"}));
    assert_eq!(snapshot(), before);
    let calls = agent.rollbacks.lock();
    assert_eq!(calls.len(), 1);
    let mut ids: Vec<String> =
        serde_json::from_value(calls[0]["_meta"]["openidea"]["droppedSubagents"].clone()).unwrap();
    ids.sort();
    assert_eq!(ids, ["dropped", "grandchild"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_native_rollback_keeps_the_remaining_subagents_messages() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let (task, _, _answer) = two_turns_with_subagents(&mgr, "codex").await;
    mgr.rollback(&task.id, 1, false).await.unwrap();
    let calls = agent.rollbacks.lock();
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].to_string().contains("worker"));
    let before = mgr.entries(&task.id, None).unwrap();
    task.on_update(Some("worker"), &agent_chunk("still working"));
    assert_eq!(mgr.entries(&task.id, None).unwrap(), before);
    assert!(
        mgr.entries(&task.id, Some("worker".into()))
            .unwrap()
            .iter()
            .any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "still working"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_codex_rollback_keeps_the_subagents_messages() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent { fails_rollback: true, ..Default::default() }));
    let _down = ShutDown(&mgr);
    let (task, _, _answer) = two_turns_with_subagents(&mgr, "codex").await;
    announce_child(&task, Some("dropped"), "grandchild");
    assert!(mgr.rollback(&task.id, 1, false).await.unwrap_err().to_string().contains("rollback failed"));
    for child in ["dropped", "grandchild"] {
        task.on_update(Some(child), &agent_chunk("still here"));
        assert!(
            mgr.entries(&task.id, Some(child.into()))
                .unwrap()
                .iter()
                .any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "still here"))
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_claude_rollback_omits_dropped_subagents() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let (task, _, _answer) = two_turns_with_subagents(&mgr, "claude").await;
    mgr.rollback(&task.id, 1, false).await.unwrap();
    let calls = agent.rollbacks.lock();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].pointer("/_meta/openidea/droppedSubagents").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_stops_the_subagents_at_work() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let (task, request, answer) = two_turns_with_subagents(&mgr, "claude").await;
    let id = &task.id;
    // A fresh request after the second turn puts the idle task back in NeedsInput.
    let nested_answer = rollback_permission(&task, "nested");
    open_requests(&mgr, id, 2).await;
    wait_for(&mgr, id, AgentStatus::NeedsInput).await;
    mgr.rollback(id, 1, false).await.unwrap();
    assert!(agent.calls.lock().iter().any(|c| c == "_openidea/rollback 1"));
    let mut parent = None;
    for child in ["worker", "nested"] {
        parent = Some(
            mgr.entries(id, parent)
                .unwrap()
                .into_iter()
                .find_map(|entry| match entry {
                    AgentEntry::Subagent { id, title, status, ended_ms, .. } if title.as_deref() == Some(child) => {
                        assert_eq!(status, AgentSubagentStatus::Cancelled, "{child}");
                        assert!(ended_ms.is_some(), "{child}");
                        Some(id)
                    }
                    _ => None,
                })
                .expect("retained subagent card"),
        );
    }
    for reply in [answer, nested_answer] {
        assert_eq!(tokio::time::timeout(Duration::from_secs(5), reply).await.unwrap().unwrap(), cancelled());
    }
    assert_eq!(chosen(&mgr, id, request).as_deref(), Some("Cancelled"));
    {
        let state = task.state.lock();
        assert_eq!(state.task.status, AgentStatus::Ready);
        assert!(state.task.background.is_empty());
        assert!(state.background_tasks.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn native_rollback_sends_only_the_subagent_links_from_kept_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let created = idle_task(&mgr, "Explore").await;
    let task = mgr.task(&created.id).unwrap();
    for (id, agent_id) in [("kept", "a1"), ("dropped", "a2")] {
        mgr.prompt(&created.id, text("silent"), false).await.unwrap();
        wait_for(&mgr, &created.id, AgentStatus::Ready).await;
        task.on_update(
            None,
            &json!({"sessionUpdate": "subagent_update", "sessionId": id,
            "state": {"state": "running"}, "_meta": {"openidea": {"agentId": agent_id}}}),
        );
    }
    mgr.rollback(&created.id, 1, false).await.unwrap();
    let rollbacks = agent.rollbacks.lock();
    assert_eq!(rollbacks.len(), 1);
    assert_eq!(
        rollbacks[0]["_meta"]["openidea"]["subagents"],
        json!([{"sessionId": "kept", "agentId": "a1", "parent": null}])
    );
    let saved: Value = serde_json::from_slice(&std::fs::read(task_file(tmp.path(), &created.id)).unwrap()).unwrap();
    let subs = saved["subagents"].as_array().unwrap();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0]["id"], "kept");
    assert_eq!(subs[0]["agentId"], "a1");
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_every_turn_clears_the_background_work() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let _down = ShutDown(&mgr);
    let (task, _, answer) = two_turns_with_subagents(&mgr, "claude").await;
    mgr.rollback(&task.id, 0, false).await.unwrap();
    assert_eq!(tokio::time::timeout(Duration::from_secs(5), answer).await.unwrap().unwrap(), cancelled());
    let state = task.state.lock();
    assert_eq!(state.task.status, AgentStatus::Ready);
    assert!(state.task.background.is_empty());
    assert!(state.background_tasks.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_drops_the_last_turns_card_and_preserves_a_finished_reply() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let _down = ShutDown(&mgr);
    let (task, _, _answer) = two_turns_with_subagents(&mgr, "claude").await;
    let entries = || mgr.entries(&task.id, None).unwrap();
    let dropped = |entry: &AgentEntry| matches!(entry, AgentEntry::Subagent { id, .. } if id == "dropped");
    assert!(entries().iter().any(dropped));
    mgr.rollback(&task.id, 1, false).await.unwrap();
    assert!(!entries().iter().any(dropped));
    assert!(entries().iter().any(|entry| matches!(entry, AgentEntry::Subagent {
        id, status: AgentSubagentStatus::Done, reply: Some(reply), .. } if id == "finished" && reply == "Found it")));
}

async fn check_rollback_keeps_work(provider: &str, fails_rollback: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { fails_rollback, ..Default::default() });
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let (task, request, answer) = two_turns_with_subagents(&mgr, provider).await;
    let before = mgr.entries(&task.id, None).unwrap();
    let result = mgr.rollback(&task.id, 1, false).await;
    assert!(agent.calls.lock().iter().any(|c| c == "_openidea/rollback 1"));
    let after = mgr.entries(&task.id, None).unwrap();
    if fails_rollback {
        assert!(result.unwrap_err().to_string().contains("rollback failed"));
        assert_eq!(after, before);
    } else {
        assert!(result.unwrap().is_some());
    }
    assert!(after.iter().any(|e| matches!(e, AgentEntry::Subagent { id, status: AgentSubagentStatus::Running,
        ended_ms: None, .. } if id == "worker")));
    assert_eq!(open_requests(&mgr, &task.id, 1).await, [request]);
    assert_eq!(task.state.lock().task.background.len(), 1);
    assert_eq!(task.state.lock().background_tasks.len(), 1);
    mgr.respond(&task.id, request, Some("yes".into())).unwrap();
    assert_eq!(answer.await.unwrap()["outcome"]["optionId"], "yes");
}

#[tokio::test(flavor = "multi_thread")]
async fn native_codex_rollback_keeps_the_subagent_and_its_request() {
    check_rollback_keeps_work("codex", false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_native_rollback_closes_nothing() {
    check_rollback_keeps_work("claude", true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_tells_a_waiting_subagent_from_a_waiting_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let _down = ShutDown(&mgr);
    let created =
        mgr.create(NewAgentTask { provider: "codex".into(), prompt: text("ask"), ..Default::default() }).await.unwrap();
    let task = mgr.task(&created.id).unwrap();
    let id = &task.id;
    let snapshot = || serde_json::to_value(task.state.lock().snapshot()).unwrap();
    let request = open_requests(&mgr, id, 1).await[0];
    wait_for(&mgr, id, AgentStatus::NeedsInput).await;
    assert!(snapshot().get("turnEnded").is_none());
    mgr.respond(id, request, Some("yes".into())).unwrap();
    wait_for(&mgr, id, AgentStatus::Ready).await;
    assert!(snapshot().get("turnEnded").is_none());

    task.on_update(
        None,
        &json!({"sessionUpdate": "subagent_update", "sessionId": "worker", "state": {"state": "running"}}),
    );
    let answer = rollback_permission(&task, "worker");
    let request = open_requests(&mgr, id, 1).await[0];
    wait_for(&mgr, id, AgentStatus::NeedsInput).await;
    let waiting = snapshot();
    let file: Value = {
        let _saved = task.file.lock();
        serde_json::from_slice(&std::fs::read(task_file(tmp.path(), id)).unwrap()).unwrap()
    };
    mgr.respond(id, request, Some("yes".into())).unwrap();
    assert_eq!(answer.await.unwrap()["outcome"]["optionId"], "yes");
    assert_eq!(file["task"]["status"], "needsInput");
    assert!(file["task"].get("turnEnded").is_none());
    assert_eq!(waiting["turnEnded"], true);
}

async fn two_completed_turns(mgr: &AgentManager) -> Arc<Task> {
    let (task, request, answer) = two_turns_with_subagents(mgr, "codex").await;
    mgr.respond(&task.id, request, Some("yes".into())).unwrap();
    assert_eq!(answer.await.unwrap()["outcome"]["optionId"], "yes");
    task
}

fn held_rollback(fails_rollback: bool) -> (Arc<FakeAgent>, std::sync::mpsc::Sender<()>) {
    let (release, gate) = std::sync::mpsc::channel();
    (Arc::new(FakeAgent { rollback_gate: Mutex::new(Some(gate)), fails_rollback, ..Default::default() }), release)
}

async fn rollback_started(agent: &FakeAgent) {
    let started = || agent.calls.lock().iter().any(|call| call == "_openidea/rollback 1");
    until(started).await;
    assert!(started());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_answer_during_a_rollback_leaves_the_task_ready() {
    let mut statuses = Vec::new();
    for fails_rollback in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (agent, release) = held_rollback(fails_rollback);
        let mgr = manager(tmp.path(), agent.clone());
        let _down = ShutDown(&mgr);
        let task = two_completed_turns(&mgr).await;
        let id = &task.id;
        let answer = rollback_permission(&task, "worker");
        let request = open_requests(&mgr, id, 1).await[0];
        let (result, ()) = tokio::join!(mgr.rollback(id, 1, false), async {
            rollback_started(&agent).await;
            mgr.respond(id, request, Some("yes".into())).unwrap();
            assert_eq!(answer.await.unwrap()["outcome"]["optionId"], "yes");
            release.send(()).unwrap();
        });
        if fails_rollback {
            assert!(result.unwrap_err().to_string().contains("rollback failed"));
        } else {
            assert!(result.unwrap().is_some());
        }
        statuses.push(task.state.lock().task.status);
    }
    assert_eq!(statuses, [AgentStatus::Ready; 2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_rollback_reports_a_request_that_came_meanwhile() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, release) = held_rollback(true);
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let task = two_completed_turns(&mgr).await;
    let id = &task.id;
    let latest = Arc::new(Mutex::new(Value::Null));
    let sink = latest.clone();
    mgr.subscribe_as(
        "",
        Arc::new(move |event| {
            if let AgentEvent::Task { task } = event {
                *sink.lock() = serde_json::to_value(task).unwrap();
            }
        }),
    );
    let (result, (request, answer)) = tokio::join!(mgr.rollback(id, 1, false), async {
        rollback_started(&agent).await;
        let answer = rollback_permission(&task, "worker");
        let request = open_requests(&mgr, id, 1).await[0];
        until(|| latest.lock()["status"] == "needsInput").await;
        assert_eq!(latest.lock()["status"], "needsInput");
        release.send(()).unwrap();
        (request, answer)
    });
    assert!(result.unwrap_err().to_string().contains("rollback failed"));
    let event = latest.lock().clone();
    mgr.respond(id, request, Some("yes".into())).unwrap();
    assert_eq!(answer.await.unwrap()["outcome"]["optionId"], "yes");
    assert_eq!(event["turnEnded"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kept_subagents_request_stays_answerable_after_a_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let _down = ShutDown(&mgr);
    let task = two_completed_turns(&mgr).await;
    let id = &task.id;
    let answer = rollback_permission(&task, "worker");
    let request = open_requests(&mgr, id, 1).await[0];
    let before = mgr.entries(id, None).unwrap();
    let cut = turn_starts(&before)[1];
    mgr.rollback(id, 1, false).await.unwrap();
    let after = mgr.entries(id, None).unwrap();
    assert_eq!(&after[..cut], &before[..cut]);
    assert!(matches!(&after[cut..], [AgentEntry::Permission { id, chosen: None, .. }] if *id == request));
    mgr.respond(id, request, Some("yes".into())).unwrap();
    assert_eq!(answer.await.unwrap()["outcome"]["optionId"], "yes");
    assert_eq!(chosen(&mgr, id, request).as_deref(), Some("Allow"));
    assert_eq!(task.state.lock().task.status, AgentStatus::Ready);
}

/// Once the flag is set, holds the next read of the checkout: says that it began, and waits to be released.
fn hold_next_checkpoint(
    mgr: &AgentManager,
) -> (Arc<AtomicBool>, std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let hold = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let (next, ends) = (hold.clone(), Mutex::new((entered_tx, release_rx)));
    mgr.set_git_executable_hook(Arc::new(move || {
        if next.swap(false, Ordering::SeqCst) {
            let ends = ends.lock();
            let _ = ends.0.send(());
            let _ = ends.1.recv_timeout(Duration::from_secs(5));
        }
        None
    }));
    (hold, entered, release)
}

#[tokio::test(flavor = "multi_thread")]
async fn rolling_back_a_turn_cancelled_during_checkpoint_succeeds_without_rewinding_agent() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.commit("init");
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(&repo.dir, agent.clone());
    let _shutdown = ShutDown(&mgr);

    let (block_next, entered_rx, release_tx) = hold_next_checkpoint(&mgr);

    let task = mgr
        .create(NewAgentTask {
            prompt: text("Hello"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    one_turn(&mgr, &task.id, None, || repo.write("a.txt", "base\nturn 1\n")).await;

    // Start turn 1 and stop it while `checkout_before_turn` is still running (before `session/prompt`).
    block_next.store(true, Ordering::SeqCst);
    mgr.prompt(&task.id, text("oops typo"), false).await.unwrap();
    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap()
        .expect("turn 1 checkpoint entered");
    mgr.cancel(&task.id, None).unwrap();
    release_tx.send(()).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    assert!(mgr.task(&task.id).unwrap().state.lock().history.unsent_turns.contains(&1));

    // Persist and reload to verify `unsentTurns` survives restart.
    let agent2 = Arc::new(FakeAgent::default());
    mgr.shutdown();
    let mgr2 = manager(&repo.dir, agent2.clone());
    let _shutdown2 = ShutDown(&mgr2);

    let undone = mgr2.rollback(&task.id, 1, true).await.unwrap().unwrap();
    assert_eq!(undone.text, "oops typo");
    assert_eq!(turn_starts(&mgr2.entries(&task.id, None).unwrap()).len(), 1);
    assert_eq!(repo.read("a.txt"), "base\nturn 1\n");
    assert!(
        !agent2.calls.lock().iter().any(|c| c.starts_with("_openidea/rollback")),
        "dropping only unsent turns must not roll back the agent's session: {:?}",
        *agent2.calls.lock()
    );
    assert!(mgr2.task(&task.id).unwrap().state.lock().history.unsent_turns.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn rolling_back_across_an_unsent_turn_rewinds_later_turns_with_exact_agent_count() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.write("b.txt", "base\n");
    repo.commit("init");
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(&repo.dir, agent.clone());
    let _shutdown = ShutDown(&mgr);

    let (block_next, entered_rx, release_tx) = hold_next_checkpoint(&mgr);

    let task = mgr
        .create(NewAgentTask {
            prompt: text("Hello"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    one_turn(&mgr, &task.id, None, || repo.write("a.txt", "base\nturn 1\n")).await;

    // Turn 1 is cancelled before `session/prompt`.
    block_next.store(true, Ordering::SeqCst);
    mgr.prompt(&task.id, text("cancelled before prompt"), false).await.unwrap();
    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap()
        .expect("turn 1 checkpoint entered");
    mgr.cancel(&task.id, None).unwrap();
    release_tx.send(()).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    // User edits `a.txt` between turns, then Turn 2 runs and edits `b.txt`.
    repo.write("a.txt", "base\nturn 1\nuser edit\n");
    one_turn(&mgr, &task.id, Some("more"), || repo.write("b.txt", "base\nturn 2\n")).await;

    agent.calls.lock().clear();

    // Rolling back to Turn 1 rewinds Turn 2's file changes, keeps user edits to
    // `a.txt`, and tells the agent to drop 1 turn (Turn 2), not 2.
    let undone = mgr.rollback(&task.id, 1, true).await.unwrap().unwrap();
    assert_eq!(undone.text, "cancelled before prompt");
    assert_eq!(turn_starts(&mgr.entries(&task.id, None).unwrap()).len(), 1);
    assert_eq!(repo.read("a.txt"), "base\nturn 1\nuser edit\n");
    assert_eq!(repo.read("b.txt"), "base\n");
    let rollbacks: Vec<_> =
        agent.calls.lock().iter().filter(|c| c.starts_with("_openidea/rollback ")).cloned().collect();
    assert_eq!(rollbacks, ["_openidea/rollback 1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn rolling_back_a_legacy_empty_cancelled_turn_without_unsent_turns_metadata() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.write("b.txt", "base\n");
    repo.commit("init");
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(&repo.dir, agent.clone());
    let _shutdown = ShutDown(&mgr);

    let task = mgr
        .create(NewAgentTask {
            prompt: text("Hello"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    one_turn(&mgr, &task.id, None, || repo.write("a.txt", "base\nturn 1\n")).await;

    // Simulate a task saved before `unsent_turns` existed: a cancelled pre-prompt turn left
    // `turns[1] == None` and an empty turn body after its `User` entry.
    {
        let handle = mgr.task(&task.id).unwrap();
        let mut s = handle.state.lock();
        s.history.conversation.main.push(AgentEntry::User {
            text: "legacy cancelled".into(),
            attachments: Vec::new(),
            images: Vec::new(),
            sent_ms: Some(1_000.0),
            done_ms: Some(2_000.0),
            steered: false,
            recovery: None,
            retry_attempt: None,
            turn_summary: None,
        });
        s.history.turns.push(None);
    }
    one_turn(&mgr, &task.id, Some("more"), || repo.write("b.txt", "base\nturn 2\n")).await;
    agent.calls.lock().clear();

    let undone = mgr.rollback(&task.id, 1, true).await.unwrap().unwrap();
    assert_eq!(undone.text, "legacy cancelled");
    assert_eq!(repo.read("a.txt"), "base\nturn 1\n");
    assert_eq!(repo.read("b.txt"), "base\n");
    let rollbacks: Vec<_> =
        agent.calls.lock().iter().filter(|c| c.starts_with("_openidea/rollback ")).cloned().collect();
    assert_eq!(rollbacks, ["_openidea/rollback 1"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn steering_during_pre_prompt_checkpoint_queues_instead_of_cancelling_the_turn() {
    let repo = Checkout::new(Eol::Lf);
    repo.write("a.txt", "base\n");
    repo.commit("init");
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(&repo.dir, agent.clone());
    let _shutdown = ShutDown(&mgr);

    let (block_next, entered_rx, release_tx) = hold_next_checkpoint(&mgr);

    // Turn 0 finishes and leaves `live` open with steering enabled.
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    agent.calls.lock().clear();
    agent.prompts.lock().clear();

    // Start Turn 1 (`"again"`) and pause it inside `checkout_before_turn`.
    block_next.store(true, Ordering::SeqCst);
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap()
        .expect("turn 1 checkpoint entered");

    // Pressing Enter in Steer mode (`now = true`) while Turn 1 is still recording its pre-turn
    // checkpoint must queue the follow-up rather than cancelling Turn 1 and its checkpoint.
    mgr.prompt(&task.id, text("silent"), true).await.unwrap();
    assert_eq!(queued_texts(&mgr, &task.id), ["silent"]);

    release_tx.send(()).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let prompts: Vec<_> =
        agent.prompts.lock().iter().filter_map(|p| p[0]["text"].as_str().map(str::to_owned)).collect();
    assert_eq!(prompts, ["again", "silent"], "both turns must reach the agent in order");
    assert!(!agent.calls.lock().iter().any(|c| c == "session/cancel"), "Turn 1 must not be cancelled");
    let handle = mgr.task(&task.id).unwrap();
    let s = handle.state.lock();
    assert!(s.history.unsent_turns.is_empty());
    assert!(s.history.turns.get(1).and_then(Option::as_ref).is_some(), "Turn 1 checkpoint must be recorded");
    assert!(s.history.turns.get(2).and_then(Option::as_ref).is_some(), "Turn 2 checkpoint must be recorded");
}
