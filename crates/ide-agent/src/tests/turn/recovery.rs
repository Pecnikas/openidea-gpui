use crate::model::{
    AgentConfigOption, AgentConfigVia, AgentEntry, AgentShutdownReason, AgentStatus, InterruptionReason, Isolation,
    NewAgentTask, ScheduledTurnMeta,
};
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, manager, wait_for};
use ide_jsonrpc::codes;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_reasons_mark_only_in_flight_tasks_interrupted_and_keep_idle_tasks_clean() {
    for (shutdown_reason, expected) in [
        (AgentShutdownReason::WindowClose, InterruptionReason::WindowClose),
        (AgentShutdownReason::Quit, InterruptionReason::Quit),
        (AgentShutdownReason::Restart, InterruptionReason::Restart),
        (AgentShutdownReason::BackendUpgrade, InterruptionReason::BackendUpgrade),
        (AgentShutdownReason::BackendStop, InterruptionReason::BackendStop),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent::default());
        let mgr = manager(tmp.path(), agent.clone());
        let idle = mgr
            .create(NewAgentTask { prompt: text("again"), provider: "claude".into(), ..Default::default() })
            .await
            .unwrap();
        wait_for(&mgr, &idle.id, AgentStatus::Ready).await;
        mgr.mark_read(&idle.id).unwrap();

        let active = mgr
            .create(NewAgentTask { prompt: text("wait"), provider: "claude".into(), ..Default::default() })
            .await
            .unwrap();
        wait_for(&mgr, &active.id, AgentStatus::Running).await;

        mgr.shutdown_with(shutdown_reason);

        let reopened = manager(tmp.path(), Arc::new(FakeAgent::default()));
        let tasks = reopened.subscribe_as("", Arc::new(|_| {}));
        let restored_idle = tasks.iter().find(|t| t.id == idle.id).unwrap();
        assert_eq!(restored_idle.status, AgentStatus::Ready);
        assert!(restored_idle.interrupted.is_none(), "idle keepalive task must not become interrupted");
        assert!(!restored_idle.unread);

        let restored_active = tasks.iter().find(|t| t.id == active.id).unwrap();
        assert_eq!(restored_active.status, AgentStatus::Ready);
        assert!(restored_active.unread);
        let intr = restored_active.interrupted.as_deref().expect("active task marked interrupted");
        assert_eq!(intr.reason, expected);
        assert!(!intr.was_waiting_for_input);
        reopened.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn unexpected_exit_on_disk_tags_interrupted_lazily_without_rewriting_untouched_files() {
    let tmp = tempfile::tempdir().unwrap();
    let store = tmp.path().join("store");
    std::fs::create_dir_all(&store).unwrap();
    let crashed_running = json!({
        "task": {
            "id": "crash-run",
            "title": "Refactor auth",
            "provider": "claude",
            "model": "big",
            "status": "running",
            "isolation": "local",
            "cwd": tmp.path(),
            "branch": null,
            "base": null,
            "baseCommit": null,
            "error": null,
            "createdMs": 100.0,
            "updatedMs": 250.0,
            "config": [{"id": "mode", "name": "Mode", "category": "mode", "current": "ask", "via": "mode", "values": []}],
            "commands": [],
            "usage": null,
            "queue": [],
            "capabilities": {},
            "resetsMs": null,
            "retry": null
        },
        "sessionId": "s1",
        "entries": [
            {"type": "user", "text": "refactor", "attachments": [], "sentMs": 100.0, "doneMs": null, "steered": false},
            {"type": "tool", "id": "t1", "title": "cargo check", "kind": "execute", "status": "running", "locations": [], "output": null, "diffs": []}
        ],
        "wanted": []
    });
    let crashed_input = json!({
        "task": {
            "id": "crash-input",
            "title": "Needs approval",
            "provider": "claude",
            "model": "big",
            "status": "needsInput",
            "isolation": "local",
            "cwd": tmp.path(),
            "branch": null,
            "base": null,
            "baseCommit": null,
            "error": null,
            "createdMs": 100.0,
            "updatedMs": 300.0,
            "config": [],
            "commands": [],
            "usage": null,
            "queue": [],
            "capabilities": {},
            "resetsMs": null,
            "retry": null
        },
        "sessionId": "s2",
        "entries": [],
        "wanted": []
    });
    let run_path = store.join("crash-run.json");
    let input_path = store.join("crash-input.json");
    let raw_run = serde_json::to_vec(&crashed_running).unwrap();
    std::fs::write(&run_path, &raw_run).unwrap();
    std::fs::write(&input_path, serde_json::to_vec(&crashed_input).unwrap()).unwrap();

    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    // Conversations stay lazy on disk during startup.
    assert!(!mgr.task("crash-run").unwrap().state.lock().history.is_loaded());
    let tasks = mgr.subscribe_as("", Arc::new(|_| {}));
    let r = tasks.iter().find(|t| t.id == "crash-run").unwrap();
    assert_eq!(r.status, AgentStatus::Ready);
    assert!(r.unread);
    assert_eq!(r.interrupted.as_ref().unwrap().reason, InterruptionReason::UnexpectedExit);
    assert!(!r.interrupted.as_ref().unwrap().was_waiting_for_input);
    assert_eq!(r.interrupted.as_ref().unwrap().approval_mode.as_deref(), Some("mode=ask"));

    let inp = tasks.iter().find(|t| t.id == "crash-input").unwrap();
    assert_eq!(inp.interrupted.as_ref().unwrap().reason, InterruptionReason::UnexpectedExit);
    assert!(inp.interrupted.as_ref().unwrap().was_waiting_for_input);

    // Shutting down without touching the task does not eagerly load or rewrite its conversation file.
    mgr.shutdown();
    assert_eq!(std::fs::read(&run_path).unwrap(), raw_run);
}

#[tokio::test(flavor = "multi_thread")]
async fn manual_resume_appends_recovery_turn_drains_queue_and_dismiss_clears_state() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask { prompt: text("wait"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    // Queue a follow-up message before window close.
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    mgr.shutdown_with(AgentShutdownReason::WindowClose);

    let agent2 = Arc::new(FakeAgent::default());
    let mgr2 = manager(tmp.path(), agent2.clone());
    let resumed = mgr2.resume_all_interrupted().unwrap();
    assert_eq!(resumed, vec![task.id.clone()]);
    wait_for(&mgr2, &task.id, AgentStatus::Ready).await;

    let snap = mgr2.task(&task.id).unwrap().state.lock().snapshot();
    assert!(snap.interrupted.is_none());
    assert!(snap.queue.is_empty(), "queued message drained after continuation turn");
    let entries = mgr2.entries(&task.id, None).unwrap();
    assert!(entries.iter().any(|e| matches!(
        e,
        AgentEntry::User { steered: false, recovery: Some(InterruptionReason::WindowClose), .. }
    )));
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "resumed cleanly")));
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "second turn")));

    // Dismissing an interrupted task clears its interrupted & unread state without sending a prompt.
    let task2 = mgr2
        .create(NewAgentTask { prompt: text("wait"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr2, &task2.id, AgentStatus::Running).await;
    mgr2.shutdown_with(AgentShutdownReason::Quit);

    let mgr3 = manager(tmp.path(), Arc::new(FakeAgent::default()));
    mgr3.dismiss_interrupted(&task2.id).unwrap();
    let snap2 = mgr3.task(&task2.id).unwrap().state.lock().snapshot();
    assert!(snap2.interrupted.is_none());
    assert!(!snap2.unread);
    mgr3.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_during_starting_before_session_new_resumes_original_prompt_without_duplicate() {
    let tmp = tempfile::tempdir().unwrap();
    let slow_agent = Arc::new(FakeAgent::default());
    slow_agent.hold_session_new.store(true, Ordering::Release);
    let mgr = manager(tmp.path(), slow_agent);
    let task = mgr
        .create(NewAgentTask { prompt: text("again"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Starting).await;
    mgr.shutdown_with(AgentShutdownReason::Restart);

    let fast_agent = Arc::new(FakeAgent::default());
    let mgr2 = manager(tmp.path(), fast_agent.clone());
    mgr2.resume(&task.id).unwrap();
    wait_for(&mgr2, &task.id, AgentStatus::Ready).await;

    let entries = mgr2.entries(&task.id, None).unwrap();
    let user_entries: Vec<_> = entries.iter().filter(|e| matches!(e, AgentEntry::User { .. })).collect();
    assert_eq!(user_entries.len(), 1, "original unsent prompt replayed without duplicating user entries");
    assert!(matches!(user_entries[0], AgentEntry::User { text, recovery: None, .. } if text == "again"));
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "second turn")));
    mgr2.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn explicit_user_cancel_settles_to_plain_ready_without_interrupted_marker() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = mgr
        .create(NewAgentTask { prompt: text("wait"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Running).await;
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let snap = mgr.task(&task.id).unwrap().state.lock().snapshot();
    assert!(snap.interrupted.is_none());
    assert!(!snap.unread);
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn reconcile_interrupted_enforces_policies_one_shot_flag_and_all_safety_guardrails() {
    use ide_core::settings::{NetworkRetryWindow, ResumeInterruptedPolicy};

    // 1. Ask policy leaves regular interrupted tasks waiting, except one-shot auto_resume_once.
    let tmp = tempfile::tempdir().unwrap();
    // Initialize git repo so worktree isolation works cleanly.
    std::process::Command::new("git").args(["init", "-b", "main"]).current_dir(tmp.path()).output().unwrap();
    std::fs::write(tmp.path().join("README.md"), "hi\n").unwrap();
    std::process::Command::new("git").args(["add", "."]).current_dir(tmp.path()).output().unwrap();
    std::process::Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com", "commit", "-m", "init"])
        .current_dir(tmp.path())
        .output()
        .unwrap();

    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let wt_one_shot = mgr
        .create(NewAgentTask {
            prompt: text("wait"),
            provider: "claude".into(),
            isolation: Isolation::Worktree,
            ..Default::default()
        })
        .await
        .unwrap();
    let wt_manual = mgr
        .create(NewAgentTask {
            prompt: text("wait"),
            provider: "claude".into(),
            isolation: Isolation::Worktree,
            ..Default::default()
        })
        .await
        .unwrap();
    let needs_perm = mgr
        .create(NewAgentTask {
            prompt: text("decide"),
            provider: "claude".into(),
            isolation: Isolation::Worktree,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &wt_one_shot.id, AgentStatus::Running).await;
    wait_for(&mgr, &wt_manual.id, AgentStatus::Running).await;
    wait_for(&mgr, &needs_perm.id, AgentStatus::NeedsInput).await;

    // Arm one-shot auto-resume on BOTH wt_one_shot and needs_perm; needs_perm must STILL refuse auto-resume!
    mgr.set_auto_resume_once(&[wt_one_shot.id.clone(), needs_perm.id.clone()], true);
    mgr.shutdown_with(AgentShutdownReason::WindowClose);

    let mgr2 = manager(tmp.path(), Arc::new(FakeAgent::default()));
    mgr2.set_recovery_settings_hook(Arc::new(|| (NetworkRetryWindow::Hour1, ResumeInterruptedPolicy::Ask)));
    let report = mgr2.reconcile_interrupted();
    assert!(report.first_reconcile);
    assert_eq!(report.auto_resumed, vec![wt_one_shot.id.clone()]);
    assert!(report.interrupted.contains(&wt_manual.id));
    assert!(report.interrupted.contains(&needs_perm.id), "NeedsInput task must never auto-resume");
    // Second call on the same AgentManager instance is idempotent.
    let second = mgr2.reconcile_interrupted();
    assert!(!second.first_reconcile);
    assert!(second.auto_resumed.is_empty());
    wait_for(&mgr2, &wt_one_shot.id, AgentStatus::Ready).await;
    mgr2.shutdown();

    // 2. Shared Local checkout contention: two interrupted Local tasks sharing cwd refuse auto-resume
    //    even under Window policy, while isolated Worktree tasks auto-resume.
    let mgr3 = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let local_a = mgr3
        .create(NewAgentTask {
            prompt: text("wait"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    let local_b = mgr3
        .create(NewAgentTask {
            prompt: text("wait"),
            provider: "claude".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr3, &local_a.id, AgentStatus::Running).await;
    wait_for(&mgr3, &local_b.id, AgentStatus::Running).await;
    mgr3.shutdown_with(AgentShutdownReason::Restart);

    let mgr4 = manager(tmp.path(), Arc::new(FakeAgent::default()));
    mgr4.set_recovery_settings_hook(Arc::new(|| (NetworkRetryWindow::Hour1, ResumeInterruptedPolicy::Restart)));
    let contention_report = mgr4.reconcile_interrupted();
    assert!(
        !contention_report.auto_resumed.contains(&local_a.id) && !contention_report.auto_resumed.contains(&local_b.id),
        "two local tasks sharing a checkout must not race via auto-resume"
    );
    assert!(contention_report.interrupted.contains(&local_a.id));
    assert!(contention_report.interrupted.contains(&local_b.id));

    // 3. Permission-mode drift exclusion: changing approval config blocks silent auto-resume.
    mgr4.dismiss_interrupted(&local_b.id).unwrap();
    {
        let handle = mgr4.task(&local_a.id).unwrap();
        {
            let mut s = handle.state.lock();
            if let Some(mode) = s.task.config.iter_mut().find(|o| o.category.as_deref() == Some("mode")) {
                mode.current = Some("bypass".into());
            } else {
                s.task.config.push(AgentConfigOption {
                    id: "mode".into(),
                    name: "Mode".into(),
                    description: None,
                    category: Some("mode".into()),
                    current: Some("bypass".into()),
                    default_value: None,
                    via: AgentConfigVia::Mode,
                    values: Vec::new(),
                    boolean: None,
                });
            }
        }
        handle.persist();
    }
    mgr4.shutdown();

    let mgr5 = manager(tmp.path(), Arc::new(FakeAgent::default()));
    mgr5.set_recovery_settings_hook(Arc::new(|| (NetworkRetryWindow::Hour1, ResumeInterruptedPolicy::Window)));
    let drift_report = mgr5.reconcile_interrupted();
    assert!(!drift_report.auto_resumed.contains(&local_a.id), "drifted approval mode must not auto-resume silently");
    mgr5.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn transient_network_outage_probes_with_zero_prompts_and_auto_resumes_when_online() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    agent.prompt_errors.lock().push_back((codes::INTERNAL_ERROR, "network error: connection reset by peer".into()));

    let online = Arc::new(AtomicBool::new(false));
    let probe_calls = Arc::new(AtomicU32::new(0));
    let mgr = manager(tmp.path(), agent.clone());
    mgr.set_network_probe_delays(40, 80);
    mgr.set_network_probe({
        let online = online.clone();
        let probe_calls = probe_calls.clone();
        move |_| {
            probe_calls.fetch_add(1, Ordering::SeqCst);
            online.load(Ordering::SeqCst)
        }
    });

    let task = mgr
        .create(NewAgentTask { prompt: text("again"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();

    // Wait until the task enters `Waiting for network` (`retry.deadline_ms.is_some()`).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let snap = mgr.task(&task.id).unwrap().state.lock().snapshot();
        if snap.retry.as_ref().is_some_and(|r| r.deadline_ms.is_some()) {
            assert_eq!(snap.status, AgentStatus::Running);
            assert!(mgr.has_live_work(), "remote daemon must treat network-retry wait as live work");
            break;
        }
        assert!(tokio::time::Instant::now() < deadline, "did not enter network wait: {snap:?}");
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // Let several offline probes run: zero extra `session/prompt` calls may happen while offline.
    while probe_calls.load(Ordering::SeqCst) < 2 {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(agent.prompts.lock().len(), 1, "must not spend tokens or send prompts while offline");

    // Restore connectivity and poke network (simulating browser `online` event).
    online.store(true, Ordering::SeqCst);
    mgr.poke_network();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let snap = mgr.task(&task.id).unwrap().state.lock().snapshot();
    assert!(snap.interrupted.is_none());
    assert!(snap.retry.is_none());
    assert_eq!(agent.prompts.lock().len(), 2);
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(entries.iter().any(|e| matches!(
        e,
        AgentEntry::User { steered: false, recovery: Some(InterruptionReason::NetworkTimeout), .. }
    )));
    // The failed turn produced nothing, so the agent may never have seen it: the prompt is sent again.
    assert_eq!(agent.prompts.lock()[1][0]["text"], "again");
    assert!(entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "second turn")));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn network_outage_window_off_or_expired_degrades_to_interrupted_and_auth_errors_fail_fast() {
    use ide_core::settings::{NetworkRetryWindow, ResumeInterruptedPolicy};

    // 1. Turning per-session recovery window to Off (`Some(0)`) during a network wait degrades immediately to Interrupted.
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    agent.prompt_errors.lock().push_back((codes::INTERNAL_ERROR, "ENOTFOUND api.anthropic.com".into()));
    let mgr = manager(tmp.path(), agent);
    mgr.set_network_probe_delays(500, 1000);
    mgr.set_network_probe(|_| false);

    let task = mgr
        .create(NewAgentTask { prompt: text("hello"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !mgr.task(&task.id).unwrap().state.lock().snapshot().retry.as_ref().is_some_and(|r| r.deadline_ms.is_some()) {
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    mgr.set_recovery_window(&task.id, Some(0)).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let snap = mgr.task(&task.id).unwrap().state.lock().snapshot();
    assert_eq!(snap.interrupted.as_ref().unwrap().reason, InterruptionReason::NetworkTimeout);

    // 2. Global `NetworkRetryWindow::Off` skips waiting and immediately marks NetworkTimeout Interrupted.
    let agent2 = Arc::new(FakeAgent::default());
    agent2.prompt_errors.lock().push_back((codes::INTERNAL_ERROR, "503 Service Unavailable".into()));
    let mgr2 = manager(tmp.path(), agent2);
    mgr2.set_recovery_settings_hook(Arc::new(|| (NetworkRetryWindow::Off, ResumeInterruptedPolicy::Ask)));
    let task2 = mgr2
        .create(NewAgentTask { prompt: text("hello"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr2, &task2.id, AgentStatus::Ready).await;
    let snap2 = mgr2.task(&task2.id).unwrap().state.lock().snapshot();
    assert_eq!(snap2.interrupted.as_ref().unwrap().reason, InterruptionReason::NetworkTimeout);

    // 3. Non-network 401/400 errors fail fast to Failed without entering network retry.
    let agent3 = Arc::new(FakeAgent::default());
    agent3.prompt_errors.lock().push_back((codes::INTERNAL_ERROR, "400 Bad Request: invalid model parameter".into()));
    let mgr3 = manager(tmp.path(), agent3);
    let task3 = mgr3
        .create(NewAgentTask { prompt: text("hello"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr3, &task3.id, AgentStatus::Failed).await;
    let snap3 = mgr3.task(&task3.id).unwrap().state.lock().snapshot();
    assert!(snap3.interrupted.is_none());

    mgr.shutdown();
    mgr2.shutdown();
    mgr3.shutdown();
}

/// An automation reads the status as soon as its prompt is accepted: the previous turn's
/// `Ready` would complete the run before its turn started.
#[tokio::test]
async fn an_accepted_scheduled_prompt_no_longer_reads_as_ready() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let _down = ShutDown(&mgr);
    let task = mgr
        .create(NewAgentTask { provider: "claude".into(), prompt: text("again"), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    mgr.prompt_scheduled(&task.id, text("again"), ScheduledTurnMeta::default()).await.unwrap();
    // The single-threaded runtime has not started the spawned turn yet.
    assert_eq!(mgr.task_snapshot(&task.id).unwrap().status, AgentStatus::Starting);
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
}
