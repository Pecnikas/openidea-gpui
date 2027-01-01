use crate::automation;
use crate::model::{AgentConfigChoice, AgentEntry, AgentStatus, Isolation, NewAgentTask, ScheduledTurnMeta};
use crate::task::config;
use crate::tests::agents::commands::instance_of;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, manager, wait_for};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

/// An instance of Cursor offers Cursor's client-side approval option, and a scheduled turn
/// clamps it as it clamps Cursor's own.
#[tokio::test(flavor = "multi_thread")]
async fn instances_take_the_approval_options_and_automation_clamp_of_their_base() {
    for provider in ["cursor", "cursor-work"] {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
        let _down = ShutDown(&mgr);
        mgr.save_custom_agent(instance_of("cursor-work", "cursor")).unwrap();
        mgr.reload_providers();
        let task = mgr
            .create(NewAgentTask {
                prompt: text("again"),
                provider: provider.into(),
                config: vec![AgentConfigChoice { id: config::CURSOR_APPROVAL.into(), value: "bypass".into() }],
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        let approval = || {
            let snapshot = mgr.task_snapshot(&task.id).unwrap();
            snapshot.config.iter().find(|o| o.id == config::CURSOR_APPROVAL).and_then(|o| o.current.clone())
        };
        assert_eq!(approval().as_deref(), Some("bypass"), "{provider}");
        let meta = ScheduledTurnMeta {
            permissions: Some(automation::AutomationPermissionMode::Default),
            ..Default::default()
        };
        mgr.prompt_scheduled(&task.id, text("again"), meta).await.unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        assert_eq!(approval().as_deref(), Some("ask"), "{provider}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn bypass_approvals_keeps_both_question_dialects_pending_but_allows_permissions() {
    for prompt in ["ask", "qwen ask"] {
        for bypass_at_start in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
            // Cursor's client-side approval policy applies independently of the question dialect.
            let task = mgr
                .create(NewAgentTask {
                    project_root: None,
                    prompt: text(prompt),
                    provider: "cursor".into(),
                    config: if bypass_at_start {
                        vec![AgentConfigChoice { id: config::CURSOR_APPROVAL.into(), value: "bypass".into() }]
                    } else {
                        vec![]
                    },
                    isolation: Isolation::Local,
                    base: None,
                    ..Default::default()
                })
                .await
                .unwrap();
            wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
            let id = mgr
                .entries(&task.id, None)
                .unwrap()
                .iter()
                .find_map(|entry| match entry {
                    AgentEntry::Permission { id, questions, chosen: None, .. } if questions.len() == 2 => Some(*id),
                    _ => None,
                })
                .unwrap();
            mgr.set_config(&task.id, config::CURSOR_APPROVAL, "bypass".into()).await.unwrap();
            assert!(mgr.task(&task.id).unwrap().permissions.lock().contains_key(&id), "{prompt}, {bypass_at_start}");
            assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.status, AgentStatus::NeedsInput);
            let reply = if prompt == "ask" {
                json!({"Which layout?": ["Grid"], "Which checks?": ["Disk"]})
            } else {
                json!({"Which database?": ["Postgres"], "Which caches?": ["Memory"]})
            };
            mgr.respond(&task.id, id, Some(reply.to_string())).unwrap();
            wait_for(&mgr, &task.id, AgentStatus::Ready).await;

            mgr.prompt(&task.id, text("Fix"), false).await.unwrap();
            wait_for(&mgr, &task.id, AgentStatus::Ready).await;
            let entries = mgr.entries(&task.id, None).unwrap();
            assert!(
                !entries
                    .iter()
                    .any(|entry| matches!(entry, AgentEntry::Permission { questions, .. } if questions.is_empty())),
                "{entries:?}"
            );
            assert!(entries.iter().any(|entry| matches!(entry, AgentEntry::Agent { text, .. } if text == "chose yes")));
            mgr.shutdown();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cursor_approval_choice_applies_before_first_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    let task = mgr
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
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.shutdown();
}

/// The user's own hook or `ask` rule wants the answer: neither a bypass, set before or while
/// it waits, nor an allowed command gives it.
#[tokio::test(flavor = "multi_thread")]
async fn an_explicit_ask_waits_for_the_user_in_every_mode() {
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
    mgr.set_security_hook(Arc::new(|| ide_core::settings::AgentSecuritySettings {
        allowed_commands: vec!["cargo test".into()],
        blocked_commands: vec![],
    }));
    for choice in ["bypass", "ask"] {
        let task = mgr
            .create(NewAgentTask {
                project_root: None,
                prompt: text("explicit ask"),
                provider: "cursor".into(),
                config: vec![AgentConfigChoice { id: config::CURSOR_APPROVAL.into(), value: choice.into() }],
                isolation: Isolation::Local,
                base: None,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
        mgr.set_config(&task.id, config::CURSOR_APPROVAL, "bypass".into()).await.unwrap();
        let entries = mgr.entries(&task.id, None).unwrap();
        let id = entries
            .iter()
            .find_map(|e| match e {
                AgentEntry::Permission { id, reason: Some(reason), chosen: None, .. }
                    if reason == "confirm this command" =>
                {
                    Some(*id)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("{choice}: {entries:?}"));
        assert!(mgr.task(&task.id).unwrap().permissions.lock().contains_key(&id), "{choice}");
        mgr.respond(&task.id, id, Some("no".into())).unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        let entries = mgr.entries(&task.id, None).unwrap();
        assert!(
            entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "explicit chose no")),
            "{choice}: {entries:?}"
        );
    }
    mgr.shutdown();
}

/// An ACP agent that reports no setting approving its tool requests (DeepSeek Harness reports
/// only model and effort) takes the client-side approval option, as Cursor does.
#[tokio::test(flavor = "multi_thread")]
async fn agents_without_an_approving_setting_follow_the_client_approval_choice() {
    for provider in ["deepseek-harness", "opencode"] {
        for (choice, status) in [("bypass", AgentStatus::Ready), ("ask", AgentStatus::NeedsInput)] {
            let tmp = tempfile::tempdir().unwrap();
            let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
            let task = mgr
                .create(NewAgentTask {
                    project_root: None,
                    prompt: text("Fix"),
                    provider: provider.into(),
                    config: vec![AgentConfigChoice { id: config::CLIENT_APPROVAL.into(), value: choice.into() }],
                    isolation: Isolation::Local,
                    base: None,
                    ..Default::default()
                })
                .await
                .unwrap();
            wait_for(&mgr, &task.id, status).await;
            if choice == "bypass" {
                // A second request in a later turn is answered too.
                mgr.prompt(&task.id, text("Fix again"), false).await.unwrap();
                wait_for(&mgr, &task.id, AgentStatus::Ready).await;
                // What a bypass answers is not shown.
                let entries = mgr.entries(&task.id, None).unwrap();
                assert!(!entries.iter().any(|e| matches!(e, AgentEntry::Permission { .. })), "{provider}");
            } else {
                mgr.cancel(&task.id, None).unwrap();
                wait_for(&mgr, &task.id, AgentStatus::Ready).await;
            }
            mgr.shutdown();
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn new_acp_client_approvals_ask_until_the_user_chooses_bypass() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.extra_options.lock() = vec![json!({
        "id": "provider-approval", "category": "approval", "type": "select", "currentValue": "ask",
        "options": [{"value": "ask", "name": "Ask"}, {"value": "deny", "name": "Deny"}]
    })];
    let mgr = manager(tmp.path(), agent);
    mgr.set_new_task_approvals_hook(Arc::new(|| ide_core::settings::NewTaskApprovals::Bypass));
    let config = mgr.shared.known_config("opencode");
    let client_approval =
        config.iter().find(|o| o.id.starts_with("openidea.") && o.category.as_deref() == Some("approval")).unwrap();
    assert_eq!(client_approval.current.as_deref(), Some("ask"));
    let task = mgr
        .create(NewAgentTask { prompt: text("Fix"), provider: "opencode".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    mgr.set_config(&task.id, &client_approval.id, "bypass".into()).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.prompt(&task.id, text("Fix again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let entries = mgr.entries(&task.id, None).unwrap();
    assert_eq!(
        entries
            .iter()
            .filter(|e| matches!(e, AgentEntry::Permission { chosen: Some(name), .. } if name == "Allow"))
            .count(),
        1,
        "only the request that was open when the bypass was chosen is shown"
    );
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn forked_acp_approvals_reset_to_ask_except_for_cursor() {
    for (provider, option, fork_choice, fork_status) in [
        ("opencode", config::CLIENT_APPROVAL, "ask", AgentStatus::NeedsInput),
        ("cursor", config::CURSOR_APPROVAL, "bypass", AgentStatus::Ready),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = manager(tmp.path(), Arc::new(FakeAgent::default()));
        mgr.set_new_task_approvals_hook(Arc::new(|| ide_core::settings::NewTaskApprovals::Bypass));
        let source = mgr
            .create(NewAgentTask {
                prompt: text("Fix"),
                provider: provider.into(),
                config: vec![AgentConfigChoice { id: option.into(), value: "bypass".into() }],
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &source.id, AgentStatus::Ready).await;
        let fork = mgr.fork(&source.id, None).await.unwrap();
        assert_ne!(fork.id, source.id);
        let approval = fork.config.iter().find(|o| o.id == option).unwrap();
        assert_eq!(approval.current.as_deref(), Some(fork_choice), "{provider}");
        assert!(config::bypass_approvals(&mgr.task(&source.id).unwrap().state.lock().task.config), "{provider}");
        let fork_task = mgr.task(&fork.id).unwrap();
        let has_override = fork_task.state.lock().wanted.iter().any(|choice| choice.id == option);
        assert_eq!(has_override, provider == "cursor", "{provider}");
        mgr.prompt(&fork.id, text("Fix again"), false).await.unwrap();
        wait_for(&mgr, &fork.id, fork_status).await;
        if provider == "opencode" {
            mgr.set_config(&fork.id, option, "bypass".into()).await.unwrap();
            wait_for(&mgr, &fork.id, AgentStatus::Ready).await;
        }
        mgr.shutdown();
    }
}

/// An agent whose own mode approves everything keeps that mode, without a client-side option.
#[tokio::test(flavor = "multi_thread")]
async fn an_agent_bypass_mode_replaces_the_client_approval_option() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.extra_options.lock() = vec![json!({
        "id": "mode", "category": "mode", "type": "select", "currentValue": "default",
        "options": [{"value": "default", "name": "Default"}, {"value": "yolo", "name": "YOLO"}]
    })];
    let mgr = manager(tmp.path(), agent);
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Fix"),
            provider: "opencode".into(),
            config: vec![AgentConfigChoice { id: config::CLIENT_APPROVAL.into(), value: "bypass".into() }],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let config = mgr.task(&task.id).unwrap().state.lock().task.config.clone();
    assert!(config.iter().all(|o| o.id != config::CLIENT_APPROVAL), "{config:?}");
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_access_mode_approves_tool_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.extra_options.lock() = vec![json!({
        "id": "mode", "category": "mode", "type": "select", "currentValue": "ask",
        "options": [{"value": "ask", "name": "Ask"}, {"value": "full-access", "name": "Full Access"}]
    })];
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Fix"),
            provider: "claude".into(),
            config: vec![AgentConfigChoice { id: "mode".into(), value: "full-access".into() }],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(agent.calls.lock().iter().any(|c| c.ends_with("\"full-access\"")));
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(entries.iter().any(|entry| matches!(entry, AgentEntry::Agent { text, .. } if text == "chose yes")));
    assert!(!entries.iter().any(|entry| matches!(entry, AgentEntry::Permission { .. })), "{entries:?}");

    // Choosing Full Access while the request is already waiting also approves it.
    let waiting = mgr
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
    wait_for(&mgr, &waiting.id, AgentStatus::NeedsInput).await;
    mgr.set_config(&waiting.id, "mode", "full-access".into()).await.unwrap();
    wait_for(&mgr, &waiting.id, AgentStatus::Ready).await;
    assert!(
        mgr.entries(&waiting.id, None)
            .unwrap()
            .iter()
            .any(|entry| matches!(entry, AgentEntry::Permission { chosen: Some(name), .. } if name == "Allow"))
    );
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_full_access_option_approves_a_pending_request() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { hold_late_mode: true, ..Default::default() });
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("late full access"),
            provider: "claude".into(),
            config: vec![AgentConfigChoice { id: "mode".into(), value: "full-access".into() }],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let task = mgr.task(&task.id).unwrap();
        let (status, busy) = {
            let s = task.state.lock();
            (s.task.status, s.busy)
        };
        if status == AgentStatus::Ready && !busy {
            break;
        }
        if std::time::Instant::now() > deadline {
            let _ = mgr.cancel(&task.id, None);
            mgr.shutdown();
            panic!("late Full Access did not approve the pending request");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(agent.calls.lock().iter().any(|c| c.ends_with("\"full-access\"")));
    assert!(
        mgr.entries(&task.id, None)
            .unwrap()
            .iter()
            .any(|entry| matches!(entry, AgentEntry::Permission { chosen: Some(name), .. } if name == "Allow"))
    );
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_all_permissions_option_approves_tool_requests() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.extra_options.lock() = vec![json!({
        "id": "allow_all", "name": "Allow All", "category": "permissions", "type": "select", "currentValue": "off",
        "options": [{"value": "off", "name": "Ask"}, {"value": "on", "name": "Full Access"}]
    })];
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Fix"),
            provider: "claude".into(),
            config: vec![AgentConfigChoice { id: "allow_all".into(), value: "on".into() }],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(agent.calls.lock().iter().any(|c| c.ends_with("\"on\"")));
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(entries.iter().any(|entry| matches!(entry, AgentEntry::Agent { text, .. } if text == "chose yes")));
    assert!(!entries.iter().any(|entry| matches!(entry, AgentEntry::Permission { .. })), "{entries:?}");
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn security_policy_auto_approves_whitelist_and_rejects_blacklist() {
    use ide_core::settings::AgentSecuritySettings;

    // 1. Whitelist auto-approves "cargo test" without waiting for manual respond().
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent);
    mgr.set_security_hook(Arc::new(|| AgentSecuritySettings {
        allowed_commands: vec!["cargo test".into()],
        blocked_commands: vec!["rm -rf *".into()],
    }));
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("run tests"),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(
        entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text.contains("chose yes"))),
        "{entries:?}"
    );
    assert!(
        !entries.iter().any(|e| matches!(e, AgentEntry::Permission { .. })),
        "whitelisted commands should not add permission entries: {entries:?}"
    );

    // 2. Blacklist auto-rejects "cargo test" when matched by blocked_commands.
    mgr.set_security_hook(Arc::new(|| AgentSecuritySettings {
        allowed_commands: vec!["cargo test".into()],
        blocked_commands: vec!["cargo test*".into()],
    }));
    let blocked_task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("run blocked"),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &blocked_task.id, AgentStatus::Ready).await;
    let blocked_entries = mgr.entries(&blocked_task.id, None).unwrap();
    assert!(
        blocked_entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text.contains("chose no"))),
        "{blocked_entries:?}"
    );
    assert!(
        blocked_entries.iter().any(|e| matches!(
            e,
            AgentEntry::Permission { chosen: Some(c), .. } if c.contains("Blocked by policy")
        )),
        "{blocked_entries:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn security_policy_never_auto_approves_a_request_that_only_reads_like_a_command() {
    use ide_core::settings::AgentSecuritySettings;

    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent);
    mgr.set_security_hook(Arc::new(|| AgentSecuritySettings {
        allowed_commands: vec!["cargo test".into()],
        blocked_commands: vec![],
    }));
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("escalate"),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let entries = mgr.entries(&task.id, None).unwrap();
    let pending = entries
        .iter()
        .find_map(|e| match e {
            AgentEntry::Permission { id, chosen: None, .. } => Some(*id),
            _ => None,
        })
        .unwrap_or_else(|| panic!("the request was answered without the user: {entries:?}"));
    mgr.respond(&task.id, pending, Some("no".into())).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let entries = mgr.entries(&task.id, None).unwrap();
    assert!(
        entries.iter().any(|e| matches!(e, AgentEntry::Agent { text, .. } if text == "escalation chose no")),
        "{entries:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn acp_client_approval_returns_when_model_stops_offering_native_bypass() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    agent.model_options.lock().insert(
        "big".into(),
        vec![json!({
            "id": "mode", "category": "mode", "type": "select", "currentValue": "ask",
            "options": [{"value": "ask", "name": "Ask"}, {"value": "yolo", "name": "YOLO"}]
        })],
    );
    agent.model_options.lock().insert("small".into(), vec![]);
    let mgr = manager(tmp.path(), agent);
    mgr.set_new_task_approvals_hook(Arc::new(|| ide_core::settings::NewTaskApprovals::Ask));
    let task = mgr
        .create(NewAgentTask { prompt: text("again"), provider: "opencode".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let before = mgr.task_snapshot(&task.id).unwrap();
    assert!(!before.config.iter().any(|option| option.id == config::CLIENT_APPROVAL));
    mgr.set_config(&task.id, "model", "small".into()).await.unwrap();
    let after = mgr.task_snapshot(&task.id).unwrap();
    assert_eq!(after.model.as_deref(), Some("small"));
    assert_eq!(
        after
            .config
            .iter()
            .find(|option| option.id == config::CLIENT_APPROVAL)
            .and_then(|option| option.current.as_deref()),
        Some("ask"),
        "{:?}",
        after.config,
    );
    mgr.shutdown();
}
