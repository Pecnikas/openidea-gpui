use crate::manager::AgentManager;
use crate::model::{AgentEntry, AgentStatus, AgentSubagentStatus, Isolation, NewAgentTask};
use crate::task::store::save::{SAVE_DELAY, subagent_sidecar_path};
use crate::tests::agents::cursor::agent_chunk;
use crate::tests::session::fork::{NATIVE_SOURCE, plant_claude_session};
use crate::tests::turn::questions::text;
use crate::tests::{
    FakeAgent, ShutDown, aside_answers, cancelled, chosen, idle_task, manager, open_requests, shut_down, started,
    task_file, until, wait_for,
};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn subagents_get_their_own_conversation() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("delegate"),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    // The subagent's permission request is answered in the task's conversation.
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let (id, title) = mgr
        .entries(&task.id, None)
        .unwrap()
        .into_iter()
        .find_map(|e| match e {
            AgentEntry::Permission { id, title, .. } => Some((id, title)),
            _ => None,
        })
        .unwrap();
    assert_eq!(title, "Explore: Run ls");
    mgr.respond(&task.id, id, Some("yes".into())).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(agent.calls.lock().iter().any(|c| c == "subagents"));

    let check = |mgr: &AgentManager| {
        let main = mgr.entries(&task.id, None).unwrap();
        let card = main.iter().find(|e| matches!(e, AgentEntry::Subagent { .. })).unwrap();
        let AgentEntry::Subagent { title, status, prompt, reply, tools, activity, .. } = card else { unreachable!() };
        assert_eq!(title.as_deref(), Some("Explore"));
        assert_eq!(*status, AgentSubagentStatus::Done);
        assert_eq!((prompt.as_deref(), reply.as_deref()), (Some("Find the lexer"), Some("lexer.rs")));
        assert_eq!((*tools, activity.as_deref()), (1, Some("Read lexer.rs")));
        assert!(main.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "Found it")));
        assert!(!main.iter().any(|e| matches!(e, AgentEntry::Tool { .. })));
        let sub = mgr.entries(&task.id, Some("c1".into())).unwrap();
        assert!(matches!(&sub[0], AgentEntry::Tool { title, .. } if title == "Read lexer.rs"));
        assert!(matches!(&sub[1], AgentEntry::Agent { text, .. } if text == "It is in lexer.rs"));
    };
    // Updates can trail the end of the turn.
    for _ in 0..500 {
        if mgr
            .entries(&task.id, None)
            .unwrap()
            .iter()
            .any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "Found it"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    check(&mgr);
    // The subagent's context use is not the task's.
    assert_ne!(mgr.task(&task.id).unwrap().state.lock().task.usage.as_ref().map(|u| u.used), Some(900));
    assert!(mgr.entries(&task.id, Some("nope".into())).is_err());

    // Saved with the task.
    mgr.shutdown();
    check(&manager(tmp.path(), Arc::new(FakeAgent::default())));
}

/// Stopping a subagent answers what it asked as cancelled, before the agent reports it stopped.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_subagent_cancels_its_open_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, mgr, task) = started(tmp.path(), "subagent asks, then the user stops it").await;
    let requests = open_requests(&mgr, &task, 2).await;
    mgr.cancel(&task, Some("c1".into())).unwrap();
    until(|| agent.aside.lock().len() == 2).await;
    let answers = aside_answers(&agent);
    wait_for(&mgr, &task, AgentStatus::Ready).await;
    let cards: Vec<_> = requests.iter().map(|&r| chosen(&mgr, &task, r)).collect();
    shut_down(&mgr, &agent).await;
    assert_eq!(answers, [("form".to_owned(), json!({"action": "cancel"})), ("permission".to_owned(), cancelled())]);
    assert_eq!(cards, [Some("Cancelled".to_owned()), Some("Cancelled".to_owned())]);
}

/// A subagent that works on keeps its request when the task's turn is stopped and ends: the
/// user can still answer it.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_keeps_its_open_request_past_the_stopped_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, mgr, task) = started(tmp.path(), "subagent asks, then the user stops the task").await;
    let request = open_requests(&mgr, &task, 1).await[0];
    mgr.cancel(&task, None).unwrap();
    wait_for(&mgr, &task, AgentStatus::Ready).await;
    let after_the_turn = (chosen(&mgr, &task, request), aside_answers(&agent));
    let answered = mgr.respond(&task, request, Some("yes".into()));
    until(|| !agent.aside.lock().is_empty()).await;
    let answers = aside_answers(&agent);
    let card = chosen(&mgr, &task, request);

    // It asks again with no turn running; answered, the task is Ready again.
    let peer = agent.latest();
    let again = tokio::spawn(async move {
        peer.request::<_, Value>(
            "session/request_permission",
            json!({"sessionId": "c1", "toolCall": {"toolCallId": "c1-t2", "title": "Run pwd"},
                "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"}]}),
            None,
        )
        .await
    });
    wait_for(&mgr, &task, AgentStatus::NeedsInput).await;
    let second = open_requests(&mgr, &task, 1).await[0];
    mgr.respond(&task, second, Some("yes".into())).unwrap();
    let _ = again.await;
    let status = mgr.task(&task).unwrap().state.lock().task.status;
    shut_down(&mgr, &agent).await;
    assert_eq!(after_the_turn, (None, Vec::new()));
    assert!(answered.is_ok(), "{answered:?}");
    assert_eq!(answers, [("permission".to_owned(), json!({"outcome": {"outcome": "selected", "optionId": "yes"}}))]);
    assert_eq!(card.as_deref(), Some("Allow"));
    assert_eq!(status, AgentStatus::Ready);
}

/// A subagent that stops has no use for what it still waits for: its requests are cancelled.
#[tokio::test(flavor = "multi_thread")]
async fn a_subagent_that_stops_has_its_open_request_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, mgr, task) = started(tmp.path(), "subagent asks, then it stops").await;
    let request = open_requests(&mgr, &task, 1).await[0];
    agent.go.store(1, Ordering::Release);
    until(|| !agent.aside.lock().is_empty()).await;
    let answers = aside_answers(&agent);
    wait_for(&mgr, &task, AgentStatus::Ready).await;
    let card = chosen(&mgr, &task, request);
    shut_down(&mgr, &agent).await;
    assert_eq!(answers, [("permission".to_owned(), cancelled())]);
    assert_eq!(card.as_deref(), Some("Cancelled"));
}

/// A request the agent takes back closes while the turn goes on, answered as cancelled.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_can_withdraw_its_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, mgr, task) = started(tmp.path(), "ask, then withdraw").await;
    let requests = open_requests(&mgr, &task, 2).await;
    agent.go.store(1, Ordering::Release);
    let closed = || requests.iter().all(|&r| chosen(&mgr, &task, r).is_some());
    until(|| closed() && !agent.aside.lock().is_empty()).await;
    let cards: Vec<_> = requests.iter().map(|&r| chosen(&mgr, &task, r)).collect();
    let answers = aside_answers(&agent);
    agent.go.store(2, Ordering::Release);
    wait_for(&mgr, &task, AgentStatus::Ready).await;
    shut_down(&mgr, &agent).await;
    assert_eq!(cards, [Some("Cancelled".to_owned()), Some("Cancelled".to_owned())]);
    assert_eq!(answers, [("first".to_owned(), cancelled())]);
}

/// A turn that ends at one of the agent's limits says so, as a refusal does.
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_stopped_by_a_limit_says_so() {
    for (reason, message) in [
        ("max_tokens", "The reply was cut off: the agent reached its output token limit."),
        ("max_turn_requests", "The turn stopped: the agent reached its limit of model requests per turn."),
        ("refusal", "The agent declined to continue."),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
        let task = mgr
            .create(NewAgentTask {
                prompt: text(&format!("stop with {reason}")),
                provider: "claude".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        let entries = mgr.entries(&task.id, None).unwrap();
        assert_eq!(
            entries.last(),
            Some(&AgentEntry::Error { message: message.into(), warning: false }),
            "{reason}: {entries:?}"
        );
        mgr.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn saved_subagents_accept_missing_and_unknown_fields() {
    let tmp = tempfile::tempdir().unwrap();
    let (id, cards) = {
        let mgr = manager(tmp.path(), Arc::default());
        let _down = ShutDown(&mgr);
        let created = idle_task(&mgr, "Explore").await;
        let task = mgr.task(&created.id).unwrap();
        task.on_update(
            None,
            &json!({"sessionUpdate": "subagent_update", "sessionId": "child", "title": "Explore",
            "state": {"state": "idle", "stopReason": "end_turn"}}),
        );
        task.on_update(Some("child"), &agent_chunk("Found it"));
        task.persist();
        (created.id.clone(), mgr.entries(&created.id, None).unwrap())
    };
    let path = task_file(tmp.path(), &id);
    let mut file: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(file["subagents"][0].get("agentId").is_none());
    for unknown in [false, true] {
        if unknown {
            file["subagents"][0]["futureField"] = json!(true);
        }
        std::fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        let mgr = manager(tmp.path(), Arc::default());
        let _down = ShutDown(&mgr);
        assert_eq!(mgr.entries(&id, None).unwrap(), cards);
        assert!(matches!(
            mgr.entries(&id, Some("child".into())).unwrap().as_slice(),
            [AgentEntry::Agent { text, sent_ms: Some(_) }] if text == "Found it"
        ));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_loads_only_the_subagent_links_from_kept_turns() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let created = idle_task(&mgr, "Explore").await;
    let task = mgr.task(&created.id).unwrap();
    for (id, agent) in [("first", "a1"), ("second", "a2")] {
        mgr.prompt(&created.id, text("silent"), false).await.unwrap();
        wait_for(&mgr, &created.id, AgentStatus::Ready).await;
        task.on_update(
            None,
            &json!({"sessionUpdate": "subagent_update", "sessionId": id,
            "state": {"state": "idle", "stopReason": "end_turn"}, "_meta": {"openidea": {"agentId": agent}}}),
        );
    }
    let copy = mgr.fork(&created.id, Some(1)).await.unwrap();
    let copy = mgr.task(&copy.id).unwrap();
    copy.ensure_session(copy.shared.shutdown_epoch()).await.unwrap();
    let opens = agent.session_open_params.lock();
    let (_, params) = opens.iter().find(|(method, p)| method == "session/load" && p["sessionId"] == "s2").unwrap();
    assert_eq!(
        params["_meta"]["openidea"]["subagents"],
        json!([{"sessionId": "first", "agentId": "a1", "parent": null}])
    );
    let rollbacks = agent.rollbacks.lock();
    assert_eq!(rollbacks.len(), 1);
    assert_eq!(rollbacks[0]["_meta"]["openidea"]["subagents"], params["_meta"]["openidea"]["subagents"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_import_saves_the_subagent_links_from_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent {
        load_updates: vec![(
            NATIVE_SOURCE.into(),
            json!({
                "sessionUpdate": "subagent_update", "sessionId": "child", "_meta": {"openidea": {"agentId": "a1"}}
            }),
        )],
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);
    let imported = mgr.import_session("claude", NATIVE_SOURCE).unwrap();
    let task = mgr.task(&imported.id).unwrap();
    task.ensure_session(task.shared.shutdown_epoch()).await.unwrap();
    let opens = agent.session_open_params.lock();
    let (_, params) = opens.iter().find(|(method, _)| method == "session/load").unwrap();
    assert!(params.pointer("/_meta/openidea/subagents").is_none());
    task.persist();
    let saved: Value = serde_json::from_slice(&std::fs::read(task_file(tmp.path(), &imported.id)).unwrap()).unwrap();
    assert_eq!(saved["subagents"][0]["id"], "child");
    assert_eq!(saved["subagents"][0]["agentId"], "a1");
}

async fn check_saved_subagent_link(sidecar: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let shutdown = ShutDown(&mgr);
    let created = mgr
        .create(NewAgentTask {
            prompt: text("silent"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &created.id, AgentStatus::Ready).await;
    let task = mgr.task(&created.id).unwrap();
    let path = task_file(tmp.path(), &created.id);
    tokio::time::sleep(SAVE_DELAY * 2).await;
    task.persist();
    let original = std::fs::read(&path).unwrap();
    task.on_update(
        None,
        &json!({"sessionUpdate": "subagent_update", "sessionId": "child",
        "state": {"state": "running"}}),
    );
    task.on_update(
        None,
        &json!({"sessionUpdate": "subagent_update", "sessionId": "child",
        "_meta": {"openidea": {"agentId": "a1"}}}),
    );
    let sidecar_bytes = if sidecar {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !subagent_sidecar_path(&path).exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), original);
        Some(std::fs::read(subagent_sidecar_path(&path)).unwrap())
    } else {
        task.persist();
        None
    };
    let saved: Value = match &sidecar_bytes {
        Some(bytes) => serde_json::from_slice(bytes),
        None => serde_json::from_slice(&std::fs::read(&path).unwrap()),
    }
    .unwrap();
    drop(shutdown);
    if let Some(bytes) = sidecar_bytes {
        // Recreate the files a restart would see before shutdown flushed the full task.
        std::fs::write(&path, original).unwrap();
        std::fs::write(subagent_sidecar_path(&path), bytes).unwrap();
    }

    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let task = mgr.task(&created.id).unwrap();
    task.ensure_session(task.shared.shutdown_epoch()).await.unwrap();
    let opens = agent.session_open_params.lock();
    let (_, params) = opens.iter().find(|(method, _)| method == "session/load").unwrap();
    assert_eq!(
        params["_meta"]["openidea"]["subagents"],
        json!([{"sessionId": "child", "agentId": "a1", "parent": null}])
    );
    let child = saved["subagents"].as_array().unwrap().iter().find(|s| s["id"] == "child").unwrap();
    assert_eq!(child["agentId"], "a1");
}

#[tokio::test(flavor = "multi_thread")]
async fn subagent_links_survive_a_restart() {
    check_saved_subagent_link(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subagent_links_survive_a_restart_from_the_sidecar() {
    check_saved_subagent_link(true).await;
}
