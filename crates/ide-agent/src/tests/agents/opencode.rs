use crate::acp::openidea::BACKGROUND_TASKS_UPDATE;
use crate::manager::AgentManager;
use crate::model::{
    AgentAttentionReason, AgentEntry, AgentEvent, AgentMemoryOverrides, AgentStatus, AgentSubagentStatus, Isolation,
    NewAgentTask,
};
use crate::task::turn::checkout::turn_starts;
use crate::tests::turn::attention::{attention_reasons, wait_for_attention};
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, aside_answers, manager, open_requests, until, wait_for};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// A turn's background tasks outlive it: an idle agent stops only once its last one is
/// done, and the usual delay runs from that report.
#[tokio::test(flavor = "multi_thread")]
async fn an_idle_agent_waits_for_its_background_tasks_before_it_stops() {
    let live =
        |mgr: &AgentManager, id: &str| mgr.task(id).unwrap().live.lock().as_ref().is_some_and(|l| !l.peer.is_closed());
    let new = || NewAgentTask {
        project_root: None,
        prompt: text("background"),
        provider: "claude".into(),
        config: Vec::new(),
        isolation: Isolation::Local,
        base: None,
        ..Default::default()
    };

    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_idle_release(Duration::from_millis(200));
    let task = mgr.create(new()).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    // The task runs long past the idle delay: the agent stays up for it.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(live(&mgr, &task.id));
    // It is done: the delay starts over from this report, then the agent stops.
    agent.update("s1", json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": []}));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(live(&mgr, &task.id), "the delay runs from when the last task is done");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!live(&mgr, &task.id));
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.status, AgentStatus::Ready, "not an error");
    mgr.shutdown();
}

/// An OpenCode task whose turn is over.
async fn opencode_task(dir: &Path, agent: FakeAgent) -> (Arc<FakeAgent>, AgentManager, String) {
    let agent = Arc::new(agent);
    let mgr = manager(dir, agent.clone());
    mgr.set_new_task_approvals_hook(Arc::new(|| ide_core::settings::NewTaskApprovals::Ask));
    let new = NewAgentTask { prompt: text("silent"), provider: "opencode".into(), ..Default::default() };
    let id = mgr.create(new).await.unwrap().id;
    wait_for(&mgr, &id, AgentStatus::Ready).await;
    (agent, mgr, id)
}

fn opencode_child(agent: &FakeAgent, child: &str, status: &str) {
    let params = json!({"rootSessionId": "s1", "parentSessionId": "s1", "childSessionId": child,
        "title": "Explore", "type": "status", "status": status});
    agent.latest().notify("opencode/session/child_update", params).unwrap();
}

fn opencode_child_asks(agent: &FakeAgent, child: &str) {
    let call = json!({"toolCallId": format!("{child}:t"), "name": "fetch", "title": "Explore",
        "_meta": {"opencode/child-session": {"id": child, "title": "Explore"}}});
    let options = json!([{"optionId": "yes", "name": "Allow", "kind": "allow_once"}]);
    let request = json!({"sessionId": "s1", "toolCall": call, "options": options});
    agent.ask_aside("permission", "session/request_permission", request);
}

fn subagent_statuses(mgr: &AgentManager, id: &str) -> Vec<AgentSubagentStatus> {
    let status = |e: &AgentEntry| match e {
        AgentEntry::Subagent { status, .. } => Some(*status),
        _ => None,
    };
    mgr.entries(id, None).unwrap().iter().filter_map(status).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_child_keeps_its_request_and_its_agent_past_the_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, mgr, id) = opencode_task(tmp.path(), FakeAgent::default()).await;
    let _down = ShutDown(&mgr);
    let live = || mgr.task(&id).unwrap().live.lock().as_ref().is_some_and(|l| !l.peer.is_closed());
    opencode_child(&agent, "c1", "created");
    opencode_child_asks(&agent, "c1");
    let request = open_requests(&mgr, &id, 1).await[0];
    mgr.prompt(&id, text("silent"), false).await.unwrap();
    until(|| agent.prompts.lock().len() == 2).await;
    turn_over(&mgr, &id).await;
    assert_eq!(status_of(&mgr, &id).0, AgentStatus::NeedsInput);
    mgr.respond(&id, request, Some("yes".into())).unwrap();
    until(|| !agent.aside.lock().is_empty()).await;
    assert_eq!(aside_answers(&agent)[0].1["outcome"]["optionId"], "yes");
    wait_for(&mgr, &id, AgentStatus::Running).await;

    mgr.set_idle_release(Duration::from_millis(200));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(live(), "the child still works");
    let copy = mgr.fork(&id, None).await.unwrap().id;
    assert_eq!(subagent_statuses(&mgr, &copy), [AgentSubagentStatus::Cancelled]);
    assert_eq!(subagent_statuses(&mgr, &id), [AgentSubagentStatus::Running]);
    opencode_child(&agent, "c1", "completed");
    until(|| !live()).await;
    assert!(!live());
    assert_eq!(subagent_statuses(&mgr, &id), [AgentSubagentStatus::Done]);
    assert!(
        mgr.entries(&id, None)
            .unwrap()
            .iter()
            .any(|e| matches!(e, AgentEntry::Permission { title, .. } if title == "Explore: fetch"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn opencode_children_end_with_their_agent() {
    for end in ["dies", "archived"] {
        let tmp = tempfile::tempdir().unwrap();
        let (agent, mgr, id) = opencode_task(tmp.path(), FakeAgent::default()).await;
        let _down = ShutDown(&mgr);
        opencode_child(&agent, "c1", "created");
        opencode_child(&agent, "c2", "created");
        until(|| subagent_statuses(&mgr, &id) == [AgentSubagentStatus::Running; 2]).await;
        wait_for(&mgr, &id, AgentStatus::Running).await;
        let events = watch(&mgr);
        match end {
            "dies" => agent.latest().kill(),
            _ => mgr.archive(&id).unwrap(),
        }
        until(|| subagent_statuses(&mgr, &id) == [AgentSubagentStatus::Cancelled; 2] && !mgr.has_live_work()).await;
        let ended = if end == "archived" { AgentStatus::Archived } else { AgentStatus::Ready };
        assert_eq!(status_of(&mgr, &id).0, ended, "{end}");
        assert_eq!(subagent_statuses(&mgr, &id), [AgentSubagentStatus::Cancelled; 2], "{end}");
        assert!(!mgr.has_live_work(), "{end}");
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(attention_reasons(&events.lock()).len(), usize::from(end != "archived"), "{end}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_turn_of_working_opencode_children_does_not_finish_the_task() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, mgr, id) = opencode_task(tmp.path(), FakeAgent::default()).await;
    let _down = ShutDown(&mgr);
    opencode_child(&agent, "c1", "created");
    opencode_child(&agent, "c2", "created");
    wait_for(&mgr, &id, AgentStatus::Running).await;
    let events = watch(&mgr);
    mgr.rollback(&id, 0, false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(status_of(&mgr, &id).0, AgentStatus::Ready);
    assert!(attention_reasons(&events.lock()).is_empty());
}

/// An archived task can be back at work before its former agent is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_agent_does_not_end_the_opencode_children_of_the_next() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, mgr, id) = opencode_task(tmp.path(), FakeAgent::default()).await;
    let _down = ShutDown(&mgr);
    let first = agent.latest();
    opencode_child(&agent, "c1", "created");
    until(|| subagent_statuses(&mgr, &id) == [AgentSubagentStatus::Running]).await;
    mgr.archive(&id).unwrap();
    mgr.unarchive(&id).unwrap();
    mgr.prompt(&id, text("silent"), false).await.unwrap();
    wait_for(&mgr, &id, AgentStatus::Ready).await;
    opencode_child(&agent, "c2", "created");
    until(|| subagent_statuses(&mgr, &id).len() == 2).await;
    wait_for(&mgr, &id, AgentStatus::Running).await;
    until(|| first.is_closed()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(subagent_statuses(&mgr, &id), [AgentSubagentStatus::Cancelled, AgentSubagentStatus::Running]);
    assert!(mgr.has_live_work());
}

/// The reported status, and whether the task is unread.
fn status_of(mgr: &AgentManager, id: &str) -> (AgentStatus, bool) {
    let task = mgr.task_snapshot(id).unwrap();
    (task.status, task.unread)
}

/// Waits until task `id` has no turn, then for what the turn's end still reports.
async fn turn_over(mgr: &AgentManager, id: &str) {
    until(|| !mgr.task(id).unwrap().state.lock().busy).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!mgr.task(id).unwrap().state.lock().busy);
}

fn watch(mgr: &AgentManager) -> Arc<Mutex<Vec<AgentEvent>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    mgr.subscribe_as("", Arc::new(move |e| sink.lock().push(e)));
    events
}

pub(super) fn reported(events: &Mutex<Vec<AgentEvent>>) -> Vec<AgentStatus> {
    let status = |e: &AgentEvent| match e {
        AgentEvent::Task { task } => Some(task.status),
        _ => None,
    };
    events.lock().iter().filter_map(status).collect()
}

/// An OpenCode task in its second turn, which runs subagent `c1` and lasts until `go` is 1 ("hold")
/// or it is cancelled ("wait").
async fn opencode_turn(dir: &Path, agent: FakeAgent, turn: &str) -> (Arc<FakeAgent>, AgentManager, String) {
    let (agent, mgr, id) = opencode_task(dir, agent).await;
    mgr.prompt(&id, text(turn), false).await.unwrap();
    until(|| agent.prompts.lock().len() == 2).await;
    opencode_child(&agent, "c1", "created");
    until(|| subagent_statuses(&mgr, &id) == [AgentSubagentStatus::Running]).await;
    (agent, mgr, id)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_runs_until_its_last_opencode_child_ends() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, mgr, id) = opencode_turn(tmp.path(), FakeAgent::default(), "hold").await;
    let _down = ShutDown(&mgr);
    let events = watch(&mgr);
    agent.go.store(1, Ordering::Release);
    turn_over(&mgr, &id).await;
    assert_eq!(status_of(&mgr, &id), (AgentStatus::Running, false));
    assert!(mgr.task_snapshot(&id).unwrap().turn_ended);
    for task in [
        mgr.set_mcp_overrides(&id, BTreeMap::new()),
        mgr.set_skill_overrides(&id, BTreeMap::new()),
        mgr.set_memory_overrides(&id, AgentMemoryOverrides::default()),
    ] {
        let task = task.unwrap();
        assert_eq!((task.status, task.turn_ended), (AgentStatus::Running, true));
    }

    mgr.prompt(&id, text("silent"), false).await.unwrap();
    until(|| agent.prompts.lock().len() == 3).await;
    turn_over(&mgr, &id).await;
    let nested = json!({"rootSessionId": "s1", "parentSessionId": "c1", "childSessionId": "c2", "type": "status",
        "status": "created"});
    agent.latest().notify("opencode/session/child_update", nested).unwrap();
    opencode_child(&agent, "c1", "completed");
    until(|| subagent_statuses(&mgr, &id) == [AgentSubagentStatus::Done]).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(status_of(&mgr, &id), (AgentStatus::Running, false), "a nested child still works");
    assert!(!reported(&events).contains(&AgentStatus::Ready));
    assert_eq!(attention_reasons(&events.lock()), []);

    opencode_child(&agent, "c2", "completed");
    wait_for_attention(&events, AgentAttentionReason::Finished).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(attention_reasons(&events.lock()), [AgentAttentionReason::Finished]);
    assert_eq!(status_of(&mgr, &id), (AgentStatus::Ready, true));
    assert!(!mgr.has_live_work());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opencode_child_that_asks_or_ends_as_the_turn_does_finishes_the_task_once() {
    for asks in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (agent, mgr, id) = opencode_turn(tmp.path(), FakeAgent::default(), "hold").await;
        let _down = ShutDown(&mgr);
        let task = mgr.task(&id).unwrap();
        // It already outlived a turn.
        agent.go.store(1, Ordering::Release);
        turn_over(&mgr, &id).await;
        agent.go.store(0, Ordering::Release);
        mgr.prompt(&id, text("hold"), false).await.unwrap();
        until(|| agent.prompts.lock().len() == 3).await;
        let events = watch(&mgr);
        if asks {
            opencode_child_asks(&agent, "c1");
            // The request is listed before the user is told of it.
            wait_for_attention(&events, AgentAttentionReason::Input).await;
            events.lock().clear();
        }
        {
            // Between the end of the turn and the status it leaves.
            let _file = task.file.lock();
            agent.go.store(1, Ordering::Release);
            agent.wait_until(|_| !task.state.lock().busy);
            opencode_child(&agent, "c1", "completed");
            agent.wait_until(|_| task.state.lock().background_tasks.is_empty());
        }
        wait_for_attention(&events, AgentAttentionReason::Finished).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(attention_reasons(&events.lock()), [AgentAttentionReason::Finished], "asks: {asks}");
        assert_eq!(status_of(&mgr, &id), (AgentStatus::Ready, true), "asks: {asks}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_ends_the_opencode_children_with_their_session() {
    for stop in ["in the turn", "as the turn ends", "after the turn", "while it asks"] {
        let tmp = tempfile::tempdir().unwrap();
        let turn = if stop == "in the turn" { "wait" } else { "hold" };
        let agent = FakeAgent::default();
        let (agent, mgr, id) = opencode_turn(tmp.path(), agent, turn).await;
        let _down = ShutDown(&mgr);
        opencode_child(&agent, "c2", "created");
        until(|| subagent_statuses(&mgr, &id).len() == 2).await;
        let task = mgr.task(&id).unwrap();
        let mut events = watch(&mgr);
        match stop {
            "in the turn" => {
                mgr.prompt(&id, text("silent"), false).await.unwrap();
                mgr.cancel(&id, None).unwrap();
            }
            "as the turn ends" => {
                let file = task.file.lock();
                agent.go.store(1, Ordering::Release);
                agent.wait_until(|_| !task.state.lock().busy);
                std::thread::scope(|scope| {
                    scope.spawn(|| mgr.cancel(&id, None).unwrap());
                    agent.wait_until(|_| task.state.lock().task.status == AgentStatus::Ready);
                    drop(file);
                });
            }
            _ => {
                agent.go.store(1, Ordering::Release);
                turn_over(&mgr, &id).await;
                if stop == "while it asks" {
                    opencode_child_asks(&agent, "c1");
                    // The task is marked unread before the user is told of the request, after its status changed.
                    wait_for_attention(&events, AgentAttentionReason::Input).await;
                    events = watch(&mgr);
                }
                mgr.cancel(&id, None).unwrap();
            }
        }
        wait_for(&mgr, &id, AgentStatus::Ready).await;
        until(|| agent.latest().is_closed()).await;
        turn_over(&mgr, &id).await;
        assert_eq!(subagent_statuses(&mgr, &id), [AgentSubagentStatus::Cancelled; 2], "{stop}");
        assert_eq!(status_of(&mgr, &id), (AgentStatus::Ready, stop == "while it asks"), "{stop}");
        let mut statuses = reported(&events);
        statuses.dedup();
        assert_eq!(statuses.iter().filter(|s| **s == AgentStatus::Ready).count(), 1, "{stop}: {statuses:?}");
        assert_eq!(attention_reasons(&events.lock()), [], "{stop}");
        let ends: Vec<_> = agent.calls.lock().iter().filter(|c| c.starts_with("session/c")).cloned().collect();
        let queued = mgr.task_snapshot(&id).unwrap().queue.len();
        if stop == "in the turn" {
            assert_eq!((ends, queued), (vec!["session/cancel".to_owned()], 1), "{stop}");
        } else {
            assert_eq!((ends, queued), (vec![], 0), "{stop}");
        }

        // The next message goes on with the same session.
        mgr.prompt(&id, text("again"), false).await.unwrap();
        wait_for_attention(&events, AgentAttentionReason::Finished).await;
        assert!(agent.calls.lock().contains(&"session/load".to_owned()), "{stop}");
        assert_eq!(turn_starts(&mgr.entries(&id, None).unwrap()).len(), if queued == 1 { 4 } else { 3 }, "{stop}");
    }
}

/// On one thread, the turn starts only once the test waits.
#[tokio::test]
async fn a_stop_before_the_turn_starts_ends_the_opencode_children() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, mgr, id) = opencode_turn(tmp.path(), FakeAgent::default(), "hold").await;
    let _down = ShutDown(&mgr);
    agent.go.store(1, Ordering::Release);
    turn_over(&mgr, &id).await;
    mgr.prompt(&id, text("silent"), false).await.unwrap();
    assert!(mgr.task(&id).unwrap().state.lock().busy);
    mgr.cancel(&id, None).unwrap();
    wait_for(&mgr, &id, AgentStatus::Ready).await;
    assert_eq!(subagent_statuses(&mgr, &id), [AgentSubagentStatus::Cancelled]);
    assert_eq!(agent.prompts.lock().len(), 2, "the message was not sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_keeps_the_session_without_working_children_or_a_way_to_load_it() {
    for no_load in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = FakeAgent { no_load, ..FakeAgent::default() };
        let (agent, mgr, id) = opencode_turn(tmp.path(), agent, "wait").await;
        let _down = ShutDown(&mgr);
        let events = watch(&mgr);
        if !no_load {
            opencode_child(&agent, "c1", "completed");
            until(|| subagent_statuses(&mgr, &id) == [AgentSubagentStatus::Done]).await;
        }
        mgr.cancel(&id, None).unwrap();
        turn_over(&mgr, &id).await;
        assert!(!agent.calls.lock().contains(&"session/close".to_owned()), "no_load: {no_load}");
        assert!(!agent.latest().is_closed());
        if no_load {
            assert_eq!(status_of(&mgr, &id).0, AgentStatus::Running, "its subagent works on");
            opencode_child(&agent, "c1", "completed");
        }
        wait_for(&mgr, &id, AgentStatus::Ready).await;
        assert_eq!(attention_reasons(&events.lock()), []);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn send_now_keeps_the_opencode_children() {
    let tmp = tempfile::tempdir().unwrap();
    let (agent, mgr, id) = opencode_turn(tmp.path(), FakeAgent::default(), "wait").await;
    let _down = ShutDown(&mgr);
    let task = mgr.task(&id).unwrap();
    mgr.prompt(&id, text("silent"), false).await.unwrap();
    // As Send now does when the agent can't take the message in its turn.
    task.send_now.store(true, Ordering::Release);
    task.cancel();
    until(|| agent.prompts.lock().len() == 3).await;
    turn_over(&mgr, &id).await;
    assert_eq!(subagent_statuses(&mgr, &id), [AgentSubagentStatus::Running]);
    assert_eq!(status_of(&mgr, &id).0, AgentStatus::Running);
}

/// A run of an automation completes when its task is reported `Ready`.
#[tokio::test(flavor = "multi_thread")]
async fn a_task_that_ends_with_opencode_children_at_work_is_never_reported_ready() {
    for (end, last) in [
        ("archive", Some(AgentStatus::Archived)),
        ("delete", Some(AgentStatus::Archived)),
        ("limit", Some(AgentStatus::Limited)),
    ] {
        for asks in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let (agent, mgr, id) = opencode_turn(tmp.path(), FakeAgent::default(), "hold").await;
            let _down = ShutDown(&mgr);
            opencode_child(&agent, "c2", "created");
            agent.go.store(1, Ordering::Release);
            turn_over(&mgr, &id).await;
            if asks {
                opencode_child_asks(&agent, "c1");
                wait_for(&mgr, &id, AgentStatus::NeedsInput).await;
            }
            let events = watch(&mgr);
            match end {
                "archive" => mgr.archive(&id).unwrap(),
                "delete" => mgr.delete(&id, None, false).await.unwrap(),
                _ => mgr.prompt(&id, text("limit"), false).await.unwrap(),
            }
            until(|| reported(&events).last().copied() == last).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert_eq!(reported(&events).last().copied(), last, "{end}, asks: {asks}");
            assert!(!reported(&events).contains(&AgentStatus::Ready), "{end}, asks: {asks}");
            assert!(!attention_reasons(&events.lock()).contains(&AgentAttentionReason::Finished), "{end}");
        }
    }
}
