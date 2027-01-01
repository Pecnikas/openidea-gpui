use crate::manager::AgentManager;
use crate::model::{AgentStatus, Isolation, NewAgentTask};
use crate::task::store::TASK_FILE_COPIES;
use crate::task::store::save::SAVE_DELAY;
use crate::tests::session::fork::{NATIVE_SOURCE, plant_claude_session};
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, manager, task_file, until, wait_for};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn idle_and_restarted_sessions_preserve_last_context_usage() {
    let live =
        |mgr: &AgentManager, id: &str| mgr.task(id).unwrap().live.lock().as_ref().is_some_and(|l| !l.peer.is_closed());
    let sample = |used: u32, model: &str| {
        json!({
            "categories": [
                { "name": "System prompt", "tokens": 3_100, "kind": "used", "group": "System" },
                { "name": "Messages", "tokens": used.saturating_sub(3_100), "kind": "used", "group": "User Context" }
            ],
            "totalTokens": used,
            "maxTokens": 200_000,
            "model": model,
            "isAutoCompactEnabled": true,
            "autoCompactThreshold": 167_000,
            "reservedTokens": 33_000
        })
    };

    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.context_usage.lock() = Some(sample(84_000, "claude-opus-4-6"));
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_idle_release(Duration::from_millis(200));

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

    // Wait for idle release to stop the agent process without the user ever having opened Session Info while live.
    until(|| !live(&mgr, &task.id)).await;
    // Post-turn capture and idle release coalesce into a single `_openidea/context_usage` RPC
    // even when the agent emits a self-synced `usage_update` during the request.
    assert_eq!(agent.context_usage_calls.load(Ordering::Acquire), 1);

    // Context details remain readable while idle/offline and reflect the last turn's snapshot.
    let cached = mgr.context_usage(&task.id).await.unwrap();
    assert_eq!(cached.total_tokens, 84_000);
    assert_eq!(cached.max_tokens, 200_000);
    assert_eq!(cached.model, "claude-opus-4-6");
    assert_eq!(cached.categories.len(), 2);
    // The meter's summary usage is populated as well so Session Info opens even if the provider
    // did not emit a separate `usage_update`.
    let snap = mgr.task_snapshot(&task.id).unwrap();
    assert_eq!(snap.usage.as_ref().map(|u| (u.used, u.size)), Some((84_000, 200_000)));
    mgr.shutdown();

    // Persisted snapshot survives restart without starting the agent process or loading history.
    let agent2 = Arc::new(FakeAgent::default());
    *agent2.context_usage.lock() = Some(sample(112_000, "claude-opus-4-6"));
    let mgr2 = manager(tmp.path(), agent2.clone());
    let _down2 = ShutDown(&mgr2);
    mgr2.set_idle_release(Duration::from_millis(200));
    assert!(!live(&mgr2, &task.id));
    let restored = mgr2.context_usage(&task.id).await.unwrap();
    assert_eq!(restored, cached);
    assert_eq!(agent2.context_usage_calls.load(Ordering::Acquire), 0);
    assert!(!mgr2.task(&task.id).unwrap().state.lock().history.is_loaded());

    // Running another turn refreshes the cached snapshot to the new turn's usage and serves it
    // offline after idle release without any live RPC.
    mgr2.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr2, &task.id, AgentStatus::Ready).await;
    until(|| !live(&mgr2, &task.id)).await;
    let calls_before_offline = agent2.context_usage_calls.load(Ordering::Acquire);
    let fresh_offline = mgr2.context_usage(&task.id).await.unwrap();
    assert_eq!(fresh_offline.total_tokens, 112_000);
    assert_eq!(agent2.context_usage_calls.load(Ordering::Acquire), calls_before_offline);

    // Disable idle release for live-session checks (model switch, live error surfacing, rollback).
    mgr2.set_idle_release(Duration::ZERO);
    mgr2.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr2, &task.id, AgentStatus::Ready).await;

    // Live model change refreshes the cached breakdown.
    *agent2.context_usage.lock() = Some(sample(64_000, "small"));
    mgr2.set_config(&task.id, "model", "small".into()).await.unwrap();
    until(|| {
        mgr2.task(&task.id).unwrap().state.lock().context_usage.as_ref().is_some_and(|c| c.total_tokens == 64_000)
    })
    .await;

    // While connected, an explicit live RPC failure is still surfaced rather than masked by stale cache.
    agent2.fails_context_usage.store(true, Ordering::Release);
    assert!(mgr2.context_usage(&task.id).await.is_err());
    agent2.fails_context_usage.store(false, Ordering::Release);

    // Native rollback drops the pre-rollback cache and refreshes from the rewound session.
    *agent2.context_usage.lock() = Some(sample(52_000, "claude-opus-4-6"));
    mgr2.rollback(&task.id, 1, false).await.unwrap();
    until(|| {
        mgr2.task(&task.id).unwrap().state.lock().context_usage.as_ref().is_some_and(|c| c.total_tokens == 52_000)
    })
    .await;
    assert_eq!(mgr2.context_usage(&task.id).await.unwrap().total_tokens, 52_000);

    // Full rollback to turn 0 resets the session and clears the cached context usage.
    mgr2.rollback(&task.id, 0, false).await.unwrap();
    assert!(!live(&mgr2, &task.id));
    let err = mgr2.context_usage(&task.id).await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::Unavailable);
    assert_eq!(err.message, "the agent session is offline");
}

#[tokio::test(flavor = "multi_thread")]
async fn context_usage_guards_against_out_of_order_rpcs_and_live_capture_races() {
    let live =
        |mgr: &AgentManager, id: &str| mgr.task(id).unwrap().live.lock().as_ref().is_some_and(|l| !l.peer.is_closed());
    let sample = |used: u32, model: &str| {
        json!({
            "categories": [{ "name": "Messages", "tokens": used, "kind": "used", "group": "User Context" }],
            "totalTokens": used,
            "maxTokens": 200_000,
            "model": model,
            "isAutoCompactEnabled": true,
            "autoCompactThreshold": 160_000
        })
    };

    // 1. Out-of-order RPC across native rollback cannot resurrect the cleared pre-rollback cache.
    {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent::default());
        *agent.context_usage.lock() = Some(sample(80_000, "big"));
        let mgr = manager(tmp.path(), agent.clone());
        let _down = ShutDown(&mgr);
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
        until(|| mgr.task(&task.id).unwrap().state.lock().context_usage.is_some()).await;
        mgr.prompt(&task.id, text("again"), false).await.unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        until(|| agent.context_usage_calls.load(Ordering::Acquire) >= 2).await;

        // Start a slow `context_usage()` returning stale 80_000, then run a native rollback that
        // refreshes to 30_000 before the slow RPC completes.
        let (tx, rx) = std::sync::mpsc::channel();
        *agent.context_usage.lock() = Some(sample(80_000, "big"));
        *agent.context_usage_gate.lock() = Some(rx);
        let calls_before = agent.context_usage_calls.load(Ordering::Acquire);
        let slow = mgr.context_usage(&task.id);
        tokio::pin!(slow);
        let mut slow_done = false;
        let run_rollback = async {
            until(|| agent.context_usage_calls.load(Ordering::Acquire) > calls_before).await;
            *agent.context_usage.lock() = Some(sample(30_000, "big"));
            mgr.rollback(&task.id, 1, false).await.unwrap();
            until(|| {
                mgr.task(&task.id)
                    .unwrap()
                    .state
                    .lock()
                    .context_usage
                    .as_ref()
                    .is_some_and(|c| c.total_tokens == 30_000)
            })
            .await;
            tx.send(()).unwrap();
        };
        let (slow_res, ()) = tokio::join!(
            async {
                let res = slow.await;
                slow_done = true;
                res
            },
            run_rollback
        );
        assert!(slow_done && slow_res.is_ok());
        assert_eq!(
            mgr.task(&task.id).unwrap().state.lock().context_usage.as_ref().map(|c| c.total_tokens),
            Some(30_000),
            "late pre-rollback RPC must not overwrite the post-rollback snapshot"
        );
    }

    // 2. Pre-idle-release capture keeps `self.live` published until its answer is in.
    {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent::default());
        *agent.context_usage.lock() = Some(sample(44_000, "big"));
        let (tx, rx) = std::sync::mpsc::channel();
        *agent.context_usage_gate.lock() = Some(rx);
        let mgr = manager(tmp.path(), agent.clone());
        mgr.set_idle_release(Duration::from_millis(80));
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
        until(|| agent.context_usage_calls.load(Ordering::Acquire) >= 1).await;
        // Let idle_release fire while the capture is gated.
        tokio::time::sleep(Duration::from_millis(160)).await;
        assert!(live(&mgr, &task.id), "live session stays published while capture runs");
        tx.send(()).unwrap();
        until(|| !live(&mgr, &task.id)).await;
        assert_eq!(mgr.context_usage(&task.id).await.unwrap().total_tokens, 44_000);
        mgr.shutdown();

        // Persisted to disk even under the tight idle-release race.
        let mgr2 = manager(tmp.path(), Arc::new(FakeAgent::default()));
        let _down2 = ShutDown(&mgr2);
        assert_eq!(mgr2.context_usage(&task.id).await.unwrap().total_tokens, 44_000);
    }

    // 3. Concurrent native rollback while Turn 1's pre-recycle capture is paused (with
    // `mcp_reload_pending` still armed) aborts Turn 1's recycle so rollback's replacement capture
    // finishes and populates the post-rollback snapshot.
    {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent::default());
        *agent.context_usage.lock() = Some(sample(66_000, "big"));
        let mgr = manager(tmp.path(), agent.clone());
        let _down = ShutDown(&mgr);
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
        until(|| agent.context_usage_calls.load(Ordering::Acquire) == 1).await;

        let (tx, rx) = std::sync::mpsc::channel();
        *agent.context_usage_gate.lock() = Some(rx);
        mgr.prompt(&task.id, text("hold"), false).await.unwrap();
        until(|| agent.prompts.lock().len() == 2).await;
        // Arm pending recycle before Turn 2 finishes so Turn 2 enters the gated pre-recycle capture.
        mgr.task(&task.id).unwrap().mcp_reload_pending.store(true, Ordering::Release);
        agent.go.store(1, Ordering::Release);
        until(|| agent.context_usage_calls.load(Ordering::Acquire) == 2).await;

        // While Turn 2's pre-recycle capture holds `context_usage_flight`, run a native rollback
        // (`mcp_reload_pending` remains true and `live.session` is unchanged).
        *agent.context_usage.lock() = Some(sample(30_000, "big"));
        mgr.rollback(&task.id, 1, false).await.unwrap();
        assert!(mgr.task(&task.id).unwrap().mcp_reload_pending.load(Ordering::Acquire));

        // Release Turn 2's pre-recycle capture: `recycle_if_still_idle` must see the new
        // `context_usage_epoch`, keep `live` alive, and let rollback's refresh cache `30_000`.
        tx.send(()).unwrap();
        until(|| {
            mgr.task(&task.id).unwrap().state.lock().context_usage.as_ref().is_some_and(|c| c.total_tokens == 30_000)
        })
        .await;
        assert!(live(&mgr, &task.id), "stale pre-recycle capture must not kill the rolled-back live session");

        // 4. Repeated live `context_usage()` calls returning identical usage do not rewrite the
        // full TaskFile on disk (even with self-emitted `usage_update` notifications).
        tokio::time::sleep(SAVE_DELAY + Duration::from_millis(80)).await;
        let copies_before = TASK_FILE_COPIES.lock().get(&task.id).copied().unwrap_or(0);
        assert_eq!(mgr.context_usage(&task.id).await.unwrap().total_tokens, 30_000);
        tokio::time::sleep(SAVE_DELAY + Duration::from_millis(80)).await;
        let copies_after = TASK_FILE_COPIES.lock().get(&task.id).copied().unwrap_or(0);
        assert_eq!(copies_after, copies_before, "no-op live context_usage read must not rewrite TaskFile");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn imported_session_caches_context_usage_and_legacy_tasks_stay_offline_until_refreshed() {
    let live =
        |mgr: &AgentManager, id: &str| mgr.task(id).unwrap().live.lock().as_ref().is_some_and(|l| !l.peer.is_closed());
    let sample = json!({
        "categories": [
            { "name": "System prompt", "tokens": 2_000, "kind": "used", "group": "System" },
            { "name": "Messages", "tokens": 48_000, "kind": "used", "group": "User Context" }
        ],
        "totalTokens": 50_000,
        "maxTokens": 200_000,
        "model": "claude-sonnet-4-6",
        "isAutoCompactEnabled": true,
        "autoCompactThreshold": 160_000
    });

    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.context_usage.lock() = Some(sample);
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_idle_release(Duration::from_millis(150));
    plant_claude_session(&mgr, tmp.path(), NATIVE_SOURCE);

    let imported = mgr.import_session("claude", NATIVE_SOURCE).unwrap();
    // Opening history loads the recorded session, captures context usage, then releases when idle.
    let _ = mgr.entries(&imported.id, None).unwrap();
    until(|| {
        mgr.task_snapshot(&imported.id).and_then(|t| t.usage).is_some_and(|u| u.used == 50_000 && u.size == 200_000)
    })
    .await;
    until(|| !live(&mgr, &imported.id)).await;

    let cached = mgr.context_usage(&imported.id).await.unwrap();
    assert_eq!(cached.total_tokens, 50_000);
    assert_eq!(cached.model, "claude-sonnet-4-6");
    mgr.shutdown();

    // Simulate a legacy persisted task file saved before `contextUsage` existed (field absent on disk):
    // deserialization succeeds and offline `context_usage()` returns the existing offline error.
    let path = task_file(tmp.path(), &imported.id);
    let mut legacy: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(legacy.as_object_mut().unwrap().remove("contextUsage").is_some());
    std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();

    let mgr2 = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let _down2 = ShutDown(&mgr2);
    let err = mgr2.context_usage(&imported.id).await.unwrap_err();
    assert_eq!(err.kind, ide_core::error::ErrorKind::Unavailable);
    assert_eq!(err.message, "the agent session is offline");
}
