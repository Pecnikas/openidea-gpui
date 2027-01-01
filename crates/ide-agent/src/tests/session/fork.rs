use crate::manager::AgentManager;
use crate::manager::fork::canonical_uuid;
use crate::manager::shared::MAX_HISTORY_LOADS;
use crate::model::{AgentEntry, AgentStatus, Isolation, NewAgentTask};
use crate::task::session::recorded::RecordedLoad;
use crate::task::turn::checkout::turn_starts;
use crate::tests::session::import::{
    import_without_history, plant_codex_session, plant_copilot_session, session_calls,
};
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, manager, until, wait_for};
use ide_jsonrpc::codes;
use serde_json::json;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn forks_rollbacks_and_steering() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let new = |prompt: &str| NewAgentTask {
        project_root: None,
        prompt: text(prompt),
        provider: "claude".into(),
        config: Vec::new(),
        isolation: Isolation::Local,
        base: None,
        ..Default::default()
    };
    let task = mgr.create(new("again")).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let caps = mgr.task(&task.id).unwrap().state.lock().task.capabilities;
    assert!(caps.fork && caps.rollback && caps.steer);

    // A copy from after the first turn: the new task drops the second once it loads.
    let copy = mgr.fork(&task.id, Some(1)).await.unwrap();
    assert_eq!(turn_starts(&mgr.entries(&copy.id, None).unwrap()).len(), 1);
    assert_eq!(mgr.task(&copy.id).unwrap().state.lock().pending_rollback, 1);
    mgr.prompt(&copy.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &copy.id, AgentStatus::Ready).await;
    {
        let calls = agent.calls.lock();
        let load = calls.iter().rposition(|c| c == "session/load").unwrap();
        assert!(calls[load..].iter().any(|c| c == "_openidea/rollback 1"));
    }

    // Undoing the last turn hands its message back.
    let undone = mgr.rollback(&task.id, 1, false).await.unwrap().unwrap();
    assert_eq!(undone.text, "again");
    assert_eq!(turn_starts(&mgr.entries(&task.id, None).unwrap()).len(), 1);
    assert!(agent.calls.lock().iter().any(|c| c == "_openidea/rollback 1"));

    // A message sent now while the agent works joins the turn.
    mgr.prompt(&task.id, text("wait"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    until(|| agent.prompts.lock().iter().any(|p| p[0]["text"] == "wait")).await;
    mgr.prompt(&task.id, text("also this"), true).await.unwrap();
    assert!(agent.calls.lock().iter().any(|c| c == "_openidea/steer \"also this\""));
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(matches!(entries.last(), Some(AgentEntry::User { steered: true, .. })));
    assert!(mgr.task(&task.id).unwrap().state.lock().task.queue.is_empty());
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    // Dropping every turn starts a fresh session instead of rewinding the agent's history.
    let handle = mgr.task(&task.id).unwrap();
    for (parent, child) in [(None, "child"), (Some("child"), "grandchild")] {
        handle.on_update(
            parent,
            &json!({"sessionUpdate": "subagent_update", "sessionId": child,
            "state": {"state": "idle", "stopReason": "end_turn"}}),
        );
    }
    handle
        .state
        .lock()
        .history
        .conversation
        .main
        .entries
        .insert(0, AgentEntry::Agent { text: "Welcome".into(), sent_ms: None });
    let rewinds = agent.calls.lock().iter().filter(|c| c.starts_with("_openidea/rollback")).count();
    let first = mgr.rollback(&task.id, 0, false).await.unwrap().unwrap();
    assert_eq!(first.text, "again");
    assert!(mgr.entries(&task.id, None).unwrap().is_empty());
    assert!(mgr.task(&task.id).unwrap().state.lock().session_id.is_none());
    assert!(handle.state.lock().history.conversation.saved_subagents().is_empty());
    assert!(handle.state.lock().task.usage.is_none());
    assert_eq!(agent.calls.lock().iter().filter(|c| c.starts_with("_openidea/rollback")).count(), rewinds);
    mgr.shutdown();
    let restored = manager(tmp.path(), agent.clone());
    assert!(restored.entries(&task.id, None).unwrap().is_empty());
    restored.prompt(&task.id, first, false).await.unwrap();
    wait_for(&restored, &task.id, AgentStatus::Ready).await;
    assert_eq!(turn_starts(&restored.entries(&task.id, None).unwrap()).len(), 1);
    assert_eq!(agent.calls.lock().last().unwrap(), "session/prompt");
    restored.shutdown();
}

pub(super) const NATIVE_SOURCE: &str = "11111111-1111-4111-8111-111111111111";

const NATIVE_TARGET: &str = "22222222-2222-4222-8222-222222222222";

/// Plants a recorded claude transcript for `session_id` under the project's escaped folder.
pub(super) fn plant_claude_session(mgr: &AgentManager, root: &Path, session_id: &str) {
    let config = root.join("claude-config");
    mgr.set_builtin_env(
        "claude",
        [("CLAUDE_CONFIG_DIR".to_string(), config.to_string_lossy().into_owned())].into_iter().collect(),
    )
    .unwrap();
    mgr.reload_providers();
    let escaped: String =
        root.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let transcript = config.join("projects").join(escaped).join(format!("{session_id}.jsonl"));
    std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    std::fs::write(
        &transcript,
        format!(
            "{}\n",
            json!({
                "type": "user",
                "uuid": "u1",
                "parentUuid": null,
                "message": {"role": "user", "content": "fix the login bug"},
                "cwd": root.to_string_lossy(),
            })
        ),
    )
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn forks_a_running_task_up_to_its_finished_turns() {
    for cuts_forks in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent { cuts_forks, ..Default::default() });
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
        mgr.prompt(&task.id, text("wait"), false).await.unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Running).await;

        // The running turn stays behind, whatever was asked for.
        for turns in [None, Some(2)] {
            let copy = mgr.fork(&task.id, turns).await.unwrap();
            assert_eq!(copy.status, AgentStatus::Ready);
            let entries = mgr.entries(&copy.id, None).unwrap();
            assert_eq!(turn_starts(&entries).len(), 1);
            assert!(!entries.iter().any(|e| matches!(e, AgentEntry::User { text, .. } if text == "wait")));
            let pending = mgr.task(&copy.id).unwrap().state.lock().pending_rollback;
            assert_eq!(pending, if cuts_forks { 0 } else { 1 });
            assert_eq!(agent.forks.lock().last().unwrap().pointer("/_meta/openidea/forkTurns"), Some(&json!(1)));
        }
        assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.status, AgentStatus::Running);
        mgr.cancel(&task.id, None).unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_first_turn_cannot_be_forked() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("wait"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    assert!(mgr.fork(&task.id, None).await.is_err());
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn fork_session_starts_a_ready_task_as_the_recorded_session_s_fork() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);

    let task = mgr.fork_session("claude", NATIVE_SOURCE, tmp.path()).unwrap();
    assert_eq!(task.provider, "claude");
    assert_eq!(task.status, AgentStatus::Ready);
    assert_eq!(task.isolation, Isolation::Local);

    mgr.prompt(&task.id, text("again"), true).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let forks = agent.forks.lock().clone();
    assert_eq!(forks.len(), 1, "one fork start");
    assert_eq!(forks[0]["sessionId"], NATIVE_SOURCE);
    let target = forks[0]["_meta"]["openidea"]["forkSessionId"].as_str().unwrap();
    assert!(canonical_uuid(target), "the host chooses a canonical fork id: {target}");
    assert_ne!(target, NATIVE_SOURCE);
    assert!(
        !agent.calls.lock().iter().any(|call| call == "session/new" || call == "session/load"),
        "the task forks the recorded session instead of starting or loading another"
    );
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().session_id.as_deref(), Some(target));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_batch_of_forks_does_not_keep_its_agents_running() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let mut ids = Vec::new();
    for _ in 0..8 {
        let session = uuid::Uuid::new_v4().to_string();
        plant_claude_session(&mgr, tmp.path(), &session);
        ids.push(mgr.fork_session("claude", &session, tmp.path()).unwrap().id);
    }
    let tasks: Vec<_> = ids.iter().map(|id| mgr.task(id).unwrap()).collect();
    for task in &tasks {
        let mut load = task.recorded_load.subscribe();
        tokio::time::timeout(Duration::from_secs(10), load.wait_for(|l| *l == RecordedLoad::Done))
            .await
            .expect("every fork loads")
            .unwrap();
    }
    assert_eq!(agent.forks.lock().len(), 8);
    let running = tasks.iter().filter(|t| t.live.lock().is_some()).count();
    assert!(running <= MAX_HISTORY_LOADS, "{running} agents still run");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_history_load_leaves_the_new_session_to_the_user() {
    let tmp = tempfile::tempdir().unwrap();
    let id = import_without_history(tmp.path()).await;

    let agent = Arc::new(FakeAgent {
        load_error: Some((codes::INTERNAL_ERROR, "no conversation found".into())),
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    mgr.entries(&id, None).unwrap();
    for _ in 0..300 {
        if !session_calls(&agent).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    mgr.entries(&id, None).unwrap();
    assert_eq!(session_calls(&agent), ["session/load"], "tried once in this run");

    mgr.prompt(&id, text("again"), false).await.unwrap();
    wait_for(&mgr, &id, AgentStatus::Failed).await;
    assert_eq!(session_calls(&agent), ["session/load", "session/load"], "no new session behind the user's back");
    assert!(mgr.entries(&id, None).unwrap().iter().any(|e| matches!(e,
        AgentEntry::Error { message, .. } if message.contains("Send the message again"))));
}

#[tokio::test(flavor = "multi_thread")]
async fn fork_session_uses_the_id_codex_assigns() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    plant_codex_session(tmp.path(), NATIVE_SOURCE);

    let task = mgr.fork_session("codex", NATIVE_SOURCE, tmp.path()).unwrap();
    assert_eq!(task.status, AgentStatus::Ready);
    mgr.prompt(&task.id, text("again"), true).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let forks = agent.forks.lock().clone();
    assert_eq!(forks.len(), 1);
    assert_eq!(forks[0]["sessionId"], NATIVE_SOURCE);
    assert!(forks[0].pointer("/_meta/openidea/forkSessionId").is_none(), "codex names its own fork");
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().session_id.as_deref(), Some("s2"));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn fork_session_uses_the_id_copilot_assigns() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    plant_copilot_session(tmp.path(), NATIVE_SOURCE);

    let task = mgr.fork_session("copilot", NATIVE_SOURCE, tmp.path()).unwrap();
    // The fake records the call before it returns the provider-assigned id to the manager.
    for _ in 0..200 {
        if mgr.task(&task.id).unwrap().state.lock().session_id.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let forks = agent.forks.lock().clone();
    assert_eq!(forks.len(), 1);
    assert_eq!(forks[0]["sessionId"], NATIVE_SOURCE);
    assert!(forks[0].pointer("/_meta/openidea/forkSessionId").is_none(), "copilot names its own fork");
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().session_id.as_deref(), Some("s2"));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn fork_session_rejects_invalid_input_before_starting() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);

    // Non-native provider, malformed id, unknown session, wrong directory.
    let cases: [(&str, &str, &Path, ide_core::error::ErrorKind); 4] = [
        ("gemini", NATIVE_SOURCE, tmp.path(), ide_core::error::ErrorKind::InvalidInput),
        ("claude", "not-a-uuid", tmp.path(), ide_core::error::ErrorKind::InvalidInput),
        ("claude", NATIVE_TARGET, tmp.path(), ide_core::error::ErrorKind::NotFound),
        ("claude", NATIVE_SOURCE, Path::new("/elsewhere"), ide_core::error::ErrorKind::InvalidInput),
    ];
    for (index, (provider, id, cwd, kind)) in cases.into_iter().enumerate() {
        let error = mgr.fork_session(provider, id, cwd).unwrap_err();
        assert_eq!(error.kind, kind, "case {index}: {error}");
    }
    // A session already held by a task cannot be forked again.
    mgr.import_session("claude", NATIVE_SOURCE).unwrap();
    let error = mgr.fork_session("claude", NATIVE_SOURCE, tmp.path()).unwrap_err();
    assert_eq!(error.kind, ide_core::error::ErrorKind::InvalidInput, "{error}");
    assert!(agent.calls.lock().is_empty(), "no process may start");
    mgr.shutdown();
}
