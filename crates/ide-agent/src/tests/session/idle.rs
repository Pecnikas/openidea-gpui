use crate::acp::openidea::BACKGROUND_TASKS_UPDATE;
use crate::manager::AgentManager;
use crate::model::{AgentEntry, AgentStatus, Isolation, NewAgentTask};
use crate::task::Task;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, manager, wait_for};
use parking_lot::Mutex;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn idle_agents_stop_and_resume_their_session_on_the_next_message() {
    let new = || NewAgentTask {
        project_root: None,
        prompt: text("again"),
        provider: "claude".into(),
        config: Vec::new(),
        isolation: Isolation::Local,
        base: None,
        ..Default::default()
    };
    let live =
        |mgr: &AgentManager, id: &str| mgr.task(id).unwrap().live.lock().as_ref().is_some_and(|l| !l.peer.is_closed());

    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_idle_release(Duration::from_millis(200));
    let task = mgr.create(new()).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(live(&mgr, &task.id));
    // The process is stopped once the task stays idle…
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!live(&mgr, &task.id));
    assert!(agent.servers.lock()[0].is_closed(), "its connection is closed");
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.status, AgentStatus::Ready, "not an error");
    // …and the next message starts it again on the same session.
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(agent.calls.lock().contains(&"session/load".to_owned()));
    assert_eq!(
        mgr.entries(&task.id, None).unwrap().iter().filter(|e| matches!(e, AgentEntry::Agent { .. })).count(),
        2
    );

    // A new turn before the delay ran out keeps the agent.
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(live(&mgr, &task.id));
    mgr.shutdown();

    // Undoing turns or copying the conversation starts a stopped agent: it stops again too.
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_idle_release(Duration::from_millis(200));
    let task = mgr.create(new()).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!live(&mgr, &task.id));
    mgr.rollback(&task.id, 1, false).await.unwrap();
    assert!(live(&mgr, &task.id));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!live(&mgr, &task.id), "an agent started to undo turns stops too");
    mgr.fork(&task.id, None).await.unwrap();
    assert!(live(&mgr, &task.id));
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(!live(&mgr, &task.id), "an agent started to copy the conversation stops too");
    mgr.shutdown();

    // An agent that can't reload its session keeps running: stopping it would lose the conversation.
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { no_load: true, ..FakeAgent::default() });
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_idle_release(Duration::from_millis(200));
    let task = mgr.create(new()).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(live(&mgr, &task.id));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn zero_idle_release_keeps_resumable_agent_alive_until_archive_or_shutdown() {
    let live =
        |mgr: &AgentManager, id: &str| mgr.task(id).unwrap().live.lock().as_ref().is_some_and(|l| !l.peer.is_closed());
    let new = || NewAgentTask {
        project_root: None,
        prompt: text("again"),
        provider: "claude".into(),
        config: Vec::new(),
        isolation: Isolation::Local,
        base: None,
        ..Default::default()
    };

    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_idle_release(Duration::ZERO);
    let task1 = mgr.create(new()).await.unwrap();
    let task2 = mgr.create(new()).await.unwrap();
    wait_for(&mgr, &task1.id, AgentStatus::Ready).await;
    wait_for(&mgr, &task2.id, AgentStatus::Ready).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(live(&mgr, &task1.id), "0 disables idle release");
    assert!(live(&mgr, &task2.id), "0 disables idle release");

    // Archive and shutdown cleanup still stop the agent process immediately.
    mgr.archive(&task1.id).unwrap();
    assert!(!live(&mgr, &task1.id), "archiving still stops the agent");
    assert!(live(&mgr, &task2.id), "other idle task stays alive");
    mgr.shutdown();
    assert!(!live(&mgr, &task2.id), "shutdown still stops the agent");
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_idle_release_live_reschedules_or_cancels_idle_agents() {
    use std::time::Instant;

    fn live(task: &Task) -> bool {
        task.live.lock().as_ref().is_some_and(|l| !l.peer.is_closed())
    }
    /// Waits until `done`, for longer than any runner stalls.
    async fn wait(what: &str, done: impl Fn() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(30), "{what}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    /// A task whose turn is over. It is `Ready` before it is saved, and idle only after.
    async fn finished(mgr: &AgentManager, prompt: &str) -> Arc<Task> {
        let new = NewAgentTask { prompt: text(prompt), provider: "claude".into(), ..Default::default() };
        let task = mgr.create(new).await.unwrap();
        wait_for(mgr, &task.id, AgentStatus::Ready).await;
        let task = mgr.task(&task.id).unwrap();
        wait("the end of the turn schedules the release", || task.idle_epoch.load(Ordering::Acquire) > 0).await;
        task
    }
    /// Starts the idle time again as the end of a turn does, now that the test is ready to change the delay.
    fn idle(mgr: &AgentManager, task: &Arc<Task>, delay: Duration) -> Instant {
        let started = Instant::now();
        mgr.set_idle_release_hook(Arc::new(move || Some(delay)));
        task.release_when_idle();
        started
    }
    let ms = Duration::from_millis;

    // 1. Disabling while a short timer is pending cancels release; re-enabling releases it.
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let task = finished(&mgr, "again").await;
    idle(&mgr, &task, ms(700));
    mgr.set_idle_release_hook(Arc::new(|| None));
    mgr.notify_idle_release_changed();
    tokio::time::sleep(ms(850)).await;
    assert!(live(&task), "disabling while idle cancels the pending release");
    // Already idle for longer than the new delay, which itself is longer than `wait` waits.
    task.state.lock().idle_since = Some(Instant::now().checked_sub(Duration::from_secs(60)).unwrap());
    mgr.set_idle_release(Duration::from_secs(50));
    wait("re-enabling releases an agent already idle past the new delay", || !live(&task)).await;
    mgr.shutdown();

    // 2. Extending a pending timeout keeps the agent alive past the old delay, then releases it.
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let task = finished(&mgr, "again").await;
    let started = idle(&mgr, &task, ms(700));
    mgr.set_idle_release(ms(1400));
    wait("agent is released once the extended delay elapses", || !live(&task)).await;
    let alive = started.elapsed();
    assert!(alive >= ms(1400), "extending the timeout keeps the agent alive past the old 700ms delay, was {alive:?}");
    mgr.shutdown();

    // 3. Shortening a long timeout releases promptly once the shorter delay has elapsed.
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let task = finished(&mgr, "again").await;
    idle(&mgr, &task, Duration::from_secs(600));
    task.state.lock().idle_since = Some(Instant::now().checked_sub(Duration::from_secs(60)).unwrap());
    mgr.set_idle_release(Duration::from_secs(50));
    wait("shortening releases an agent that already exceeded the shorter delay", || !live(&task)).await;
    mgr.shutdown();

    // 4. Turning idle release on while background tasks are running still waits for them to finish.
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_idle_release_hook(Arc::new(|| None));
    let task = finished(&mgr, "background").await;
    mgr.set_idle_release(ms(400));
    tokio::time::sleep(ms(500)).await;
    assert!(live(&task), "must not release while background tasks are still running");
    let started = Instant::now();
    agent.update("s1", json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE, "tasks": []}));
    wait("agent is released after the full post-background delay", || !live(&task)).await;
    let alive = started.elapsed();
    assert!(alive >= ms(400), "full delay starts once the last background task finishes, was {alive:?}");
    mgr.shutdown();

    // 5. External hook change (e.g. disk settings updated without notify_idle_release_changed) is still honoured on wakeup.
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let task = finished(&mgr, "again").await;
    let reads = Arc::new(AtomicU64::new(0));
    {
        // Extended before the first wakeup reads it, and disabled before the second.
        let reads = reads.clone();
        mgr.set_idle_release_hook(Arc::new(move || match reads.fetch_add(1, Ordering::AcqRel) {
            0 => Some(ms(100)),
            1 => Some(ms(2000)),
            _ => None,
        }));
    }
    let started = Instant::now();
    task.release_when_idle();
    wait("external timeout increase keeps agent alive past old 100ms deadline", || reads.load(Ordering::Acquire) == 3)
        .await;
    assert!(started.elapsed() >= ms(2000), "the second wakeup follows the extended delay");
    tokio::time::sleep(ms(200)).await;
    assert!(live(&task), "external disable to 0 prevents release on wakeup");
    mgr.shutdown();

    // 6. notify_idle_release_changed evaluates the hook once across multiple live tasks and zero times when none are live.
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let reads = Arc::new(AtomicU64::new(0));
    {
        let reads = reads.clone();
        mgr.set_idle_release_hook(Arc::new(move || {
            reads.fetch_add(1, Ordering::Relaxed);
            None
        }));
    }
    let t1 = finished(&mgr, "again").await;
    let t2 = finished(&mgr, "again").await;
    reads.store(0, Ordering::Relaxed);
    mgr.notify_idle_release_changed();
    assert_eq!(reads.load(Ordering::Relaxed), 1, "single hook evaluation across multiple live tasks");
    mgr.archive(&t1.id).unwrap();
    mgr.archive(&t2.id).unwrap();
    reads.store(0, Ordering::Relaxed);
    mgr.notify_idle_release_changed();
    assert_eq!(reads.load(Ordering::Relaxed), 0, "no hook evaluation when no live resumable tasks exist");
    mgr.shutdown();

    // 7. notify_idle_release_changed during transient busy (e.g. checkout_branch BusyGuard) preserves the pending timer.
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let task = finished(&mgr, "again").await;
    idle(&mgr, &task, ms(700));
    task.state.lock().busy = true;
    mgr.set_idle_release(ms(250));
    task.state.lock().busy = false;
    wait("existing timer survives transient busy and releases after delay", || !live(&task)).await;
    mgr.shutdown();

    // 8. Disabling idle release while a timer wakeup is inside idle_release_delay() does not kill the live session.
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::default());
    let task = finished(&mgr, "again").await;
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));
    let calls = Arc::new(AtomicU64::new(0));
    {
        let calls = calls.clone();
        let entered_tx = entered_tx.clone();
        let release_rx = release_rx.clone();
        mgr.set_idle_release_hook(Arc::new(move || {
            let n = calls.fetch_add(1, Ordering::AcqRel);
            if n == 1 {
                if let Some(tx) = entered_tx.lock().take() {
                    let _ = tx.send(());
                }
                let _ = release_rx.lock().recv();
            }
            Some(Duration::from_millis(150))
        }));
    }
    task.release_when_idle();
    entered_rx.recv_timeout(Duration::from_secs(30)).expect("wakeup hook entered");
    // While the wakeup timer is blocked inside the hook with stale 150ms, disable idle release.
    mgr.set_idle_release_hook(Arc::new(|| None));
    mgr.notify_idle_release_changed();
    let _ = release_tx.send(());
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(live(&task), "stale timer returning from hook after disable must not kill the session");
    mgr.shutdown();
}
