use crate::model::{AgentAttentionReason, AgentConfigChoice, AgentEvent, AgentStatus, Isolation, NewAgentTask};
use crate::task::config;
use crate::tests::turn::questions::{asynchronous_question, text};
use crate::tests::{FakeAgent, manager, wait_for};
use ide_jsonrpc::codes;
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

pub(in crate::tests) fn attention_reasons(events: &[AgentEvent]) -> Vec<AgentAttentionReason> {
    events
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Attention { reason, .. } => Some(*reason),
            _ => None,
        })
        .collect()
}

/// `wait_for(Ready/Failed/…)` can return after status is written but before the
/// following `emit_attention` runs on the agent thread — poll the sink instead.
pub(in crate::tests) async fn wait_for_attention(events: &Mutex<Vec<AgentEvent>>, reason: AgentAttentionReason) {
    for _ in 0..500 {
        if attention_reasons(&events.lock()).contains(&reason) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never saw Attention::{reason:?}: {:?}", *events.lock());
}

#[tokio::test(flavor = "multi_thread")]
async fn attention_finished_not_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let events = Arc::new(Mutex::new(Vec::<AgentEvent>::new()));
    let sink = events.clone();
    mgr.subscribe_as("", Arc::new(move |e| sink.lock().push(e)));

    let done = mgr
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
    wait_for(&mgr, &done.id, AgentStatus::Ready).await;
    wait_for_attention(&events, AgentAttentionReason::Finished).await;
    events.lock().clear();

    let cancelled = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("wait"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &cancelled.id, AgentStatus::Running).await;
    mgr.cancel(&cancelled.id, None).unwrap();
    wait_for(&mgr, &cancelled.id, AgentStatus::Ready).await;
    // Give a late Finished emission a chance; cancellation must not produce one.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !attention_reasons(&events.lock()).contains(&AgentAttentionReason::Finished),
        "cancelled must not notify finished: {:?}",
        *events.lock()
    );
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn attention_input_for_an_async_question() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let events = Arc::new(Mutex::new(Vec::<AgentEvent>::new()));
    let sink = events.clone();
    mgr.subscribe_as("", Arc::new(move |e| sink.lock().push(e)));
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
    let handle = mgr.task(&task.id).unwrap();
    handle.on_update(Some("s1"), &asynchronous_question());
    assert_eq!(attention_reasons(&events.lock()), [AgentAttentionReason::Input]);
    assert!(mgr.task_snapshot(&task.id).unwrap().unread);
    // Delivered again, it is not asked again.
    handle.on_update(Some("s1"), &asynchronous_question());
    assert_eq!(attention_reasons(&events.lock()), [AgentAttentionReason::Input]);

    // The turn that ends meanwhile still waits for the answer.
    events.lock().clear();
    handle.emit_turn_finished();
    assert_eq!(attention_reasons(&events.lock()), [AgentAttentionReason::Input]);
    mgr.answer_question(&task.id, "call-1", None).await.unwrap();
    events.lock().clear();
    handle.emit_turn_finished();
    assert_eq!(attention_reasons(&events.lock()), [AgentAttentionReason::Finished]);

    // History read back asks nothing.
    events.lock().clear();
    handle.replaying.store(true, Ordering::Release);
    let mut replayed = asynchronous_question();
    replayed["id"] = json!("call-2");
    handle.on_update(Some("s1"), &replayed);
    handle.replaying.store(false, Ordering::Release);
    assert!(attention_reasons(&events.lock()).is_empty());
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn attention_failed() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent {
        request_error: Some((codes::INTERNAL_ERROR, "boom".into())),
        auth_on_new: true,
        ..Default::default()
    });
    let mgr = manager(tmp.path(), agent);
    let events = Arc::new(Mutex::new(Vec::<AgentEvent>::new()));
    let sink = events.clone();
    mgr.subscribe_as("", Arc::new(move |e| sink.lock().push(e)));
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Fix"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Failed).await;
    wait_for_attention(&events, AgentAttentionReason::Failed).await;
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn attention_input_not_auto_bypass() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent);
    let events = Arc::new(Mutex::new(Vec::<AgentEvent>::new()));
    let sink = events.clone();
    mgr.subscribe_as("", Arc::new(move |e| sink.lock().push(e)));

    let asked = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Fix"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &asked.id, AgentStatus::NeedsInput).await;
    wait_for_attention(&events, AgentAttentionReason::Input).await;
    events.lock().clear();
    mgr.cancel(&asked.id, None).unwrap();
    wait_for(&mgr, &asked.id, AgentStatus::Ready).await;

    let bypassed = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Fix"),
            provider: "cursor".into(),
            config: vec![AgentConfigChoice { id: config::CURSOR_APPROVAL.into(), value: "bypass".into() }],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &bypassed.id, AgentStatus::Ready).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !attention_reasons(&events.lock()).contains(&AgentAttentionReason::Input),
        "auto-bypass must not notify input: {:?}",
        *events.lock()
    );
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn attention_not_emitted_on_restore() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent);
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
    mgr.shutdown();

    let restored = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let events = Arc::new(Mutex::new(Vec::<AgentEvent>::new()));
    let sink = events.clone();
    let tasks = restored.subscribe_as("", Arc::new(move |e| sink.lock().push(e)));
    assert!(tasks.iter().any(|t| t.id == task.id));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(attention_reasons(&events.lock()).is_empty(), "snapshot restore must not re-notify: {:?}", *events.lock());
    restored.shutdown();
}
