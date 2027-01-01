use crate::acp::openidea::{BACKGROUND_TASKS_UPDATE, SESSION_STATE_UPDATE};
use crate::model::{AgentStatus, Isolation, NewAgentTask};
use crate::task::state::AutonomousTurn;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, idle_task, manager, until, wait_for};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn an_autonomous_turn_can_start_before_the_prompt_has_settled() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask { prompt: text("wake immediately"), provider: "codex".into(), ..Default::default() })
        .await
        .unwrap();
    let live = mgr.task(&task.id).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while live.state.lock().autonomous != AutonomousTurn::Running {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(live.state.lock().task.status, AgentStatus::Running);
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    assert_eq!(live.state.lock().task.queue.len(), 1);
    agent.update("s1", json!({"sessionUpdate": SESSION_STATE_UPDATE, "state": "idle"}));
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(agent.prompts.lock().len(), 2);
    mgr.shutdown();
}

/// The agent can wake itself after its turn to report a background task: that is a turn
/// too, so the composer shows it running and messages sent meanwhile queue. Its own idle
/// report ends it.
#[tokio::test(flavor = "multi_thread")]
async fn a_background_wake_is_running_until_the_agent_reports_idle() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("background"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let task_state = || {
        let task = mgr.task(&task.id).unwrap();
        let s = task.state.lock();
        (s.task.status, s.busy)
    };

    agent.update("s1", json!({"sessionUpdate": SESSION_STATE_UPDATE, "state": "running"}));
    tokio::time::timeout(Duration::from_secs(5), async {
        while task_state() != (AgentStatus::Running, true) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    // The agent is busy, so a message sent now is queued rather than racing the stream.
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.queue.len(), 1);

    agent.update("s1", json!({"sessionUpdate": SESSION_STATE_UPDATE, "state": "idle"}));
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(agent.prompts.lock().iter().any(|prompt| prompt.to_string().contains("again")));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_a_background_wake_returns_to_ready_without_new_output() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("background"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    agent.update("s1", json!({"sessionUpdate": SESSION_STATE_UPDATE, "state": "running"}));
    tokio::time::timeout(Duration::from_secs(5), async {
        while !mgr.task(&task.id).unwrap().state.lock().busy {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    mgr.cancel(&task.id, None).unwrap();
    agent.update("s1", json!({"sessionUpdate": SESSION_STATE_UPDATE, "state": "idle"}));
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let s = mgr.task(&task.id).unwrap();
    let s = s.state.lock();
    assert!(!s.busy);
    assert!(!s.task.unread, "a stopped autonomous turn is not new output");
    drop(s);
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_task_shows_what_runs_in_the_background() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("background"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let shown = || mgr.task(&task.id).unwrap().state.lock().task.background.clone();
    let first = shown();
    assert_eq!(first.len(), 1);
    assert_eq!(
        (first[0].id.as_str(), first[0].kind.as_str(), first[0].description.as_str()),
        ("bsh1", "local_bash", "sleep 900")
    );

    agent.update(
        "s1",
        json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": [
            {"task_id": "bsh1", "task_type": "local_bash", "description": "sleep 900"},
            {"task_id": "mon1", "task_type": "monitor", "description": "Watch the deploy"},
        ]}),
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while shown().len() < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(shown()[0].started_ms, first[0].started_ms, "a task keeps when it was first seen");

    agent.update("s1", json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": []}));
    tokio::time::timeout(Duration::from_secs(5), async {
        while !shown().is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_background_task_is_stopped_on_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.stop_background(&task.id, "b1").await.unwrap();
    assert!(agent.calls.lock().contains(&"_openidea/stop_task \"b1\"".to_owned()));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_background_tasks_output_is_read_by_its_id_even_after_it_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let output = tmp.path().join("b1.output");
    std::fs::write(&output, "ready\n").unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(mgr.background_output(&task.id, "b1", None).await.is_err(), "not reported");

    let shown = || mgr.task(&task.id).unwrap().state.lock().task.background.clone();
    agent.update(
        "s1",
        json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": [
            {"task_id": "b1", "task_type": "local_bash", "description": "watch", "outputPath": output},
            {"task_id": "b2", "task_type": "local_bash", "description": "old CLI", "outputPath": null},
            {"task_id": "mon1", "task_type": "monitor", "description": "Watch the deploy"},
        ]}),
    );
    let listed = async |n: usize| {
        tokio::time::timeout(Duration::from_secs(5), async {
            while shown().len() != n {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    };
    listed(3).await;
    assert_eq!(shown().iter().map(|b| b.has_output).collect::<Vec<_>>(), [true, true, false]);
    assert!(mgr.background_output(&task.id, "b2", None).await.is_err());

    agent.update("s1", json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": []}));
    listed(0).await;
    let read = mgr.background_output(&task.id, "b1", None).await.unwrap();
    assert_eq!((read.text.as_str(), read.end), ("ready\n", 6.0));
    mgr.shutdown();
}

/// The turn frees the task before it saves it, so the last background task can end while the
/// save runs. Holding the task's file lock keeps the end of the turn there. Saves that wait for it
/// block a worker each, and the timers of `until` need one that is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 16)]
#[allow(clippy::await_holding_lock)]
async fn a_background_task_ending_during_the_turns_save_keeps_the_session_for_its_report() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = idle_task(&mgr, "background").await;
    let handle = mgr.task(&task.id).unwrap();
    mgr.prompt(&task.id, text("wait"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    let job = json!([{"task_id": "job", "task_type": "local_bash"}]);
    agent.update("s1", json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": job}));
    let working = || !handle.state.lock().background_tasks.is_empty();
    until(working).await;
    assert!(working());
    mgr.set_mcp_overrides(&task.id, BTreeMap::from([("slack".into(), false)])).unwrap();

    let file = handle.file.lock();
    mgr.cancel(&task.id, None).unwrap();
    until(|| !handle.state.lock().busy).await;
    assert!(!handle.state.lock().busy);
    agent.update("s1", json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": []}));
    until(|| !working()).await;
    assert!(!working());
    // The report and the end of the turn each schedule the idle release once past the save.
    let scheduled = handle.idle_epoch.load(Ordering::Acquire) + 2;
    drop(file);
    let past_the_turn = || handle.idle_epoch.load(Ordering::Acquire) >= scheduled;
    until(|| agent.latest().is_closed() || past_the_turn()).await;
    assert!(!agent.latest().is_closed(), "it may still report on the task");
    assert!(past_the_turn());

    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert_eq!(agent.mcp_calls.lock().last().unwrap().0, "session/load");
    mgr.shutdown();
}
