use crate::model::{AgentEntry, AgentStatus, Isolation, NewAgentTask};
use crate::task::session::resume::{WARMUP_DELAY, WARMUP_WINDOW};
use crate::tests::agents::commands::instance_of;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, manager, wait_for};
use ide_jsonrpc::codes;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_fails_to_load_is_reported_and_replaced_only_when_sent_again() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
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
    let saved = mgr.task(&task.id).unwrap().state.lock().session_id.clone().expect("a session");
    mgr.shutdown();

    // OMP: "Could not restore model …" for a session saved with a model it can't restore.
    let agent = Arc::new(FakeAgent {
        load_error: Some((codes::INTERNAL_ERROR, "Could not restore model x".into())),
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Failed).await;
    let calls = |agent: &FakeAgent| -> Vec<String> {
        agent.calls.lock().iter().filter(|c| c.starts_with("session/")).cloned().collect()
    };
    assert_eq!(calls(&agent), ["session/load"], "no new session behind the user's back");
    let handle = mgr.task(&task.id).unwrap();
    assert_eq!(handle.state.lock().session_id.as_deref(), Some(saved.as_str()));
    assert!(mgr.entries(&task.id, None).unwrap().iter().any(|e| matches!(e,
        AgentEntry::Error { message, .. } if message.contains("Could not restore model x") && message.contains("Send the message again"))));

    // Sending again is the user's choice to continue without the earlier conversation.
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(calls(&agent), ["session/load", "session/new", "session/prompt"]);
}

/// A locked Codex recording can be forked without resuming it or moving its writer between tasks,
/// also when the task runs an instance of Codex.
#[tokio::test(flavor = "multi_thread")]
async fn codex_writer_conflict_can_retry_or_fork_on_a_new_connection() {
    for provider in ["codex", "codex-work"] {
        codex_writer_conflict_forks_on_a_new_connection(provider).await;
    }
}

async fn codex_writer_conflict_forks_on_a_new_connection(provider: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let task = {
        let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
        if provider != "codex" {
            mgr.save_custom_agent(instance_of(provider, "codex")).unwrap();
            mgr.reload_providers();
        }
        let task = mgr
            .create(NewAgentTask { prompt: text("again"), provider: provider.into(), ..Default::default() })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        mgr.shutdown();
        task
    };
    let agent = Arc::new(FakeAgent {
        load_error: Some((codes::INVALID_PARAMS, "thread s1 already has an active writer".into())),
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    for _ in 0..2 {
        mgr.prompt(&task.id, text("again"), false).await.unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Failed).await;
    }
    assert!(!agent.calls.lock().iter().any(|c| c == "session/new"));
    let copy = mgr.fork(&task.id, None).await.unwrap();
    assert_eq!(agent.forks.lock().last().unwrap()["sessionId"], "s1");
    let copy_handle = mgr.task(&copy.id).unwrap();
    assert_eq!(copy_handle.live.lock().as_ref().unwrap().session, "s2");
    let loads = agent.calls.lock().iter().filter(|c| *c == "session/load").count();
    mgr.prompt(&copy.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &copy.id, AgentStatus::Ready).await;
    assert_eq!(agent.calls.lock().iter().filter(|c| *c == "session/load").count(), loads);
    mgr.shutdown();
}

fn warming_up_error() -> (i64, String, Option<Value>) {
    (
        codes::INTERNAL_ERROR,
        "Internal error: Internal service failure".to_owned(),
        Some(json!({"errorName": "ServiceUnavailableError"})),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn session_open_retries_while_the_agent_finishes_starting_up() {
    // OpenCode rejects session opens until its plugins and MCP servers finish activating.
    let tmp = tempfile::tempdir().unwrap();
    let agent =
        Arc::new(FakeAgent { open_errors: Mutex::new(VecDeque::from([warming_up_error()])), ..Default::default() });
    let mgr = manager(tmp.path(), agent.clone());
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
    assert_eq!(agent.calls.lock().iter().filter(|c| *c == "session/new").count(), 2, "retried the startup race");
    let saved = mgr.task(&task.id).unwrap().state.lock().session_id.clone().expect("a session");
    mgr.shutdown();

    // The same race when reopening a saved session.
    let agent =
        Arc::new(FakeAgent { open_errors: Mutex::new(VecDeque::from([warming_up_error()])), ..Default::default() });
    let mgr = manager(tmp.path(), agent.clone());
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(agent.calls.lock().iter().filter(|c| *c == "session/load").count(), 2, "retried the startup race");
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().session_id.as_deref(), Some(saved.as_str()));
    mgr.shutdown();
}

pub(super) async fn wait_for_session_open_attempts(agent: &FakeAgent, method: &str, attempts: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while agent.calls.lock().iter().filter(|call| call.as_str() == method).count() < attempts {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("agent received the session-open requests");
}

#[tokio::test]
async fn retry_after_warmup_expires_loads_the_saved_session_again() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask { prompt: text("again"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let saved = mgr.task(&task.id).unwrap().state.lock().session_id.clone().unwrap();
    mgr.shutdown();

    let agent = Arc::new(FakeAgent {
        open_errors: Mutex::new(std::iter::repeat_with(warming_up_error).take(16).collect()),
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for_session_open_attempts(&agent, "session/load", 2).await;
    tokio::time::pause();
    tokio::time::advance(WARMUP_WINDOW - WARMUP_DELAY * 2).await;
    tokio::time::resume();
    wait_for(&mgr, &task.id, AgentStatus::Failed).await;
    assert!(mgr.entries(&task.id, None).unwrap().iter().any(|entry| matches!(
        entry, AgentEntry::Error { message, .. } if message.contains("Try again") && !message.contains("new session")
    )));

    agent.open_errors.lock().clear();
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(!agent.calls.lock().iter().any(|call| call == "session/new"));
    let handle = mgr.task(&task.id).unwrap();
    assert_eq!(handle.live.lock().as_ref().unwrap().session, saved);
    mgr.shutdown();
}

#[tokio::test]
async fn a_stalled_warmup_retry_times_out_and_closes_the_connection() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent {
        open_errors: Mutex::new(VecDeque::from([warming_up_error()])),
        hold_session_new: AtomicBool::new(true),
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask { prompt: text("again"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for_session_open_attempts(&agent, "session/new", 2).await;
    tokio::time::pause();
    tokio::time::advance(WARMUP_WINDOW).await;
    tokio::time::resume();
    wait_for(&mgr, &task.id, AgentStatus::Failed).await;
    assert!(mgr.entries(&task.id, None).unwrap().iter().any(|entry| matches!(
        entry, AgentEntry::Error { message, .. } if message.contains("timed out")
    )));
    tokio::time::timeout(Duration::from_secs(5), agent.latest().closed())
        .await
        .expect("the timed-out connection closes");
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn session_open_authenticates_after_a_warmup_reply() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent {
        open_errors: Mutex::new(VecDeque::from([warming_up_error()])),
        auth_on_new: true,
        authenticate_method: Some("agent_login".into()),
        auth_methods: vec![json!({"id": "agent_login", "name": "Sign in"})],
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask { prompt: text("again"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let calls = agent.calls.lock();
    let setup: Vec<_> = calls
        .iter()
        .map(String::as_str)
        .filter(|call| call.starts_with("session/") || call.starts_with("authenticate"))
        .collect();
    assert_eq!(
        setup,
        ["session/new", "session/new", "authenticate", "authenticate agent_login", "session/new", "session/prompt"]
    );
    drop(calls);
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn session_open_does_not_retry_unrelated_internal_errors() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent {
        open_errors: Mutex::new(VecDeque::from([(
            codes::INTERNAL_ERROR,
            "Internal error: Internal service failure".into(),
            Some(json!({"errorName": "SQLiteError"})),
        )])),
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Failed).await;
    assert_eq!(agent.calls.lock().iter().filter(|c| *c == "session/new").count(), 1, "no retry on a real failure");
    mgr.shutdown();
}
