use crate::acp::openidea::{LIMITS_UPDATE, RETRY_UPDATE};
use crate::model::{
    AgentConfigChoice, AgentConfigOption, AgentLimit, AgentRetry, AgentStatus, Isolation, NewAgentTask,
};
use crate::task::config;
use crate::task::update::retry_of;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, manager, wait_for};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

fn effort_options(levels: &[&str], current: &str) -> Vec<Value> {
    vec![json!({"id": "effort", "category": "thought_level", "type": "select", "currentValue": current,
        "options": levels.iter().map(|v| json!({"value": v, "name": v})).collect::<Vec<_>>()})]
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_an_idle_tasks_settings_keeps_its_models_effort_levels() {
    // Idle selections use cached model controls or discover them before the next prompt.
    for (option, value) in [("mode", "code"), ("model", "big")] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent::default());
        *agent.model_options.lock() = HashMap::from([
            ("big".into(), effort_options(&["low", "high"], "high")),
            ("small".into(), effort_options(&["minimal", "medium"], "minimal")),
        ]);
        let mgr = manager(tmp.path(), agent.clone());
        let task = mgr
            .create(NewAgentTask {
                project_root: None,
                prompt: text("again"),
                provider: "claude-acp".into(),
                config: vec![],
                isolation: Isolation::Local,
                base: None,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        mgr.shutdown();
        let restored = manager(tmp.path(), agent);
        restored.set_config(&task.id, "model", "small".into()).await.unwrap();
        {
            let small = restored.task(&task.id).unwrap();
            let small = small.state.lock();
            let effort = small.task.config.iter().find(|option| option.id == "effort").unwrap();
            assert_eq!(
                effort.values.iter().map(|value| value.value.as_str()).collect::<Vec<_>>(),
                ["minimal", "medium"]
            );
        }
        restored.set_config(&task.id, "model", "big".into()).await.unwrap();
        restored.set_config(&task.id, option, value.into()).await.unwrap();
        let levels = restored.shared.paths.catalogs.cached(&restored.shared, "claude-acp").thought_levels;
        let big = levels.get("big").and_then(|levels| levels.first());
        assert_eq!(big.map(|o| o.values.len()), Some(2), "{option}: {levels:?}");
        restored.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_model_switches_discover_controls_and_no_control_models_without_another_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.model_options.lock() = HashMap::from([
        ("big".into(), effort_options(&["low", "high"], "high")),
        ("small".into(), effort_options(&["minimal", "medium"], "minimal")),
        ("plain".into(), vec![]),
    ]);
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude-acp".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.shutdown();
    let restored = manager(tmp.path(), agent.clone());
    assert!(
        !restored.shared.paths.catalogs.cached(&restored.shared, "claude-acp").thought_levels.contains_key("small")
    );
    agent.calls.lock().clear();
    restored.set_config(&task.id, "model", "small".into()).await.unwrap();
    let current = restored.task(&task.id).unwrap();
    let config = current.state.lock().task.config.clone();
    let effort = config.iter().find(|option| option.id == "effort").unwrap();
    assert_eq!(effort.values.iter().map(|value| value.value.as_str()).collect::<Vec<_>>(), ["minimal", "medium"]);
    restored.set_config(&task.id, "effort", "medium".into()).await.unwrap();
    restored.set_config(&task.id, "model", "plain".into()).await.unwrap();
    assert!(!current.state.lock().task.config.iter().any(config::is_per_model_option));
    let known = restored.shared.paths.catalogs.cached(&restored.shared, "claude-acp");
    assert!(known.thought_levels["plain"].is_empty());
    assert_eq!(known.config.iter().find(|option| option.id == "model").unwrap().current.as_deref(), Some("big"));
    {
        let mut calls = agent.calls.lock();
        assert!(!calls.iter().any(|call| call == "session/prompt" || call == "session/load"));
        assert_eq!(calls.iter().filter(|call| *call == "session/new").count(), 2);
        calls.clear();
    }
    restored.set_config(&task.id, "model", "small".into()).await.unwrap();
    assert!(agent.calls.lock().is_empty(), "a known model remains a cache-only selection");
    assert!(current.live.lock().is_none(), "discovery never mutates a task's live session");
    restored.shutdown();
}

fn on_model(provider: &str, model: &str) -> NewAgentTask {
    NewAgentTask {
        prompt: text("again"),
        provider: provider.into(),
        isolation: Isolation::Local,
        config: vec![AgentConfigChoice { id: "model".into(), value: model.into() }],
        ..Default::default()
    }
}

fn sent_model(agent: &FakeAgent, model: &str) -> bool {
    agent.calls.lock().iter().any(|call| *call == format!("session/set_config_option \"{model}\""))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_task_starts_on_a_model_the_agent_does_not_list() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr.create(on_model("claude", "relay/glm-6")).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(sent_model(&agent, "relay/glm-6"), "{:?}", agent.calls.lock());
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.model.as_deref(), Some("relay/glm-6"));

    // An ACP agent only takes a value from the list it reports, so it keeps its own model.
    let task = mgr.create(on_model("claude-acp", "relay/other")).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(!sent_model(&agent, "relay/other"));
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.model.as_deref(), Some("big"));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_unlisted_model_fails_the_start_with_the_agents_error() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { refused_model: Some("typo"), ..Default::default() });
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr.create(on_model("claude", "typo")).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Failed).await;
    let error = mgr.task(&task.id).unwrap().state.lock().task.error.clone().unwrap();
    assert!(error.contains("model not found on this relay"), "{error}");
    assert!(!agent.calls.lock().iter().any(|call| call == "session/prompt"), "must not run on another model");

    // No session and no known list: another ID can still be typed, and the next message uses it.
    mgr.task(&task.id).unwrap().state.lock().task.config.clear();
    mgr.set_config(&task.id, "model", "relay/glm-6".into()).await.unwrap();
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(sent_model(&agent, "relay/glm-6"));
    assert_eq!(mgr.task(&task.id).unwrap().state.lock().task.model.as_deref(), Some("relay/glm-6"));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_switches_to_an_unlisted_model_and_keeps_its_own_when_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent { refused_model: Some("typo"), ..Default::default() });
    *agent.model_options.lock() = HashMap::from([("big".into(), effort_options(&["low", "high"], "high"))]);
    let mgr = manager(tmp.path(), agent.clone());
    // The list the agent reported, as discovery saves it.
    let catalog = json!({"fingerprint": "", "schema": 2, "refreshedAtMs": 1.0, "thoughtLevels": {}, "config": [{
        "id": "model", "name": "Model", "description": null, "category": "model", "current": "big", "via": "option",
        "values": [{"value": "big", "name": "Big", "description": null}]
    }]});
    let root = mgr.shared.root_key();
    mgr.shared
        .known
        .lock()
        .entry("claude".into())
        .or_default()
        .catalogs
        .insert(root, serde_json::from_value(catalog).unwrap());
    let task = mgr.create(on_model("claude", "big")).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let current = mgr.task(&task.id).unwrap();
    let model = || {
        let state = current.state.lock();
        let option = state.task.config.iter().find(|o| o.id == "model").unwrap().clone();
        (state.task.model.clone().unwrap(), option.current.unwrap(), option.values)
    };

    let error = mgr.set_config(&task.id, "model", "typo".into()).await.unwrap_err().to_string();
    assert!(error.contains("model not found on this relay"), "{error}");
    assert_eq!((model().0.as_str(), model().1.as_str()), ("big", "big"));
    assert!(mgr.set_config(&task.id, "model", " ".into()).await.is_err());

    mgr.set_config(&task.id, "model", "relay/glm-6".into()).await.unwrap();
    assert_eq!((model().0.as_str(), model().1.as_str()), ("relay/glm-6", "relay/glm-6"));
    assert!(model().2.iter().any(|v| v.value == "relay/glm-6"));

    // With its process gone, the chat asks for the model when it starts again.
    mgr.set_config(&task.id, "model", "big".into()).await.unwrap();
    current.recycle_resumable_session();
    agent.calls.lock().clear();
    mgr.set_config(&task.id, "model", "relay/next".into()).await.unwrap();
    assert!(!sent_model(&agent, "relay/next"));
    mgr.prompt(&task.id, text("again"), false).await.unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    assert!(sent_model(&agent, "relay/next"), "{:?}", agent.calls.lock());
    assert_eq!(model().0, "relay/next");
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn session_without_a_model_option_can_select_from_a_recovered_catalog() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.model_options.lock() = HashMap::from([
        ("big".into(), effort_options(&["low", "high"], "high")),
        ("small".into(), effort_options(&["minimal", "medium"], "minimal")),
    ]);
    let mgr = manager(tmp.path(), agent);
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude-acp".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;

    let spec = mgr.shared.spec("claude-acp").unwrap();
    let (_, flight) = mgr.shared.paths.catalogs.request(&mgr.shared, spec, true, None);
    if let Some(mut ready) = flight {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !*ready.borrow_and_update() {
                ready.changed().await.unwrap();
            }
        })
        .await
        .unwrap();
    }
    {
        let task = mgr.task(&task.id).unwrap();
        let mut state = task.state.lock();
        state.task.config.retain(|option| option.category.as_deref() != Some("model"));
        state.task.model = Some("stale-model".into());
    }

    mgr.set_config(&task.id, "model", "small".into()).await.unwrap();
    let task = mgr.task(&task.id).unwrap();
    {
        let state = task.state.lock();
        assert_eq!(state.task.model.as_deref(), Some("small"));
        let model = state.task.config.iter().find(|option| option.category.as_deref() == Some("model")).unwrap();
        assert_eq!(model.current.as_deref(), Some("small"));
        assert!(model.values.iter().any(|value| value.value == "small"));
    }
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_model_discovery_failure_restores_the_previous_choice_without_claiming_no_controls() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.extra_options.lock() = effort_options(&["low", "high"], "low");
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude-acp".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.shutdown();
    let restored = manager(tmp.path(), agent.clone());
    agent.calls.lock().clear();
    assert!(restored.set_config(&task.id, "model", "small".into()).await.is_err());
    let current = restored.task(&task.id).unwrap();
    assert_eq!(current.state.lock().task.model.as_deref(), Some("big"));
    assert!(current.state.lock().task.config.iter().any(|option| option.id == "effort"));
    assert!(
        !restored.shared.paths.catalogs.cached(&restored.shared, "claude-acp").thought_levels.contains_key("small")
    );
    assert!(!agent.calls.lock().iter().any(|call| call == "session/prompt"));
    restored.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn rapid_idle_model_switches_share_discovery_and_never_apply_a_stale_completion() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.model_options.lock() = HashMap::from([
        ("big".into(), effort_options(&["low", "high"], "high")),
        ("small".into(), effort_options(&["minimal", "medium"], "minimal")),
        ("plain".into(), vec![]),
    ]);
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude-acp".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.shutdown();
    let restored = Arc::new(manager(tmp.path(), agent.clone()));
    agent.calls.lock().clear();
    let (release, gate) = std::sync::mpsc::channel();
    *agent.model_config_gate.lock() = Some(gate);
    let first = tokio::spawn({
        let restored = restored.clone();
        let id = task.id.clone();
        async move { restored.set_config(&id, "model", "small".into()).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while agent.model_config_gate.lock().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let duplicate = restored.set_config(&task.id, "model", "small".into());
    tokio::pin!(duplicate);
    tokio::select! {
        biased;
        result = &mut duplicate => panic!("duplicate selection must join the pending discovery: {result:?}"),
        _ = tokio::task::yield_now() => {}
    }
    restored.set_config(&task.id, "model", "plain".into()).await.unwrap();
    release.send(()).unwrap();
    first.await.unwrap().unwrap();
    duplicate.await.unwrap();
    let current = restored.task(&task.id).unwrap();
    assert_eq!(current.state.lock().task.model.as_deref(), Some("plain"));
    assert!(!current.state.lock().task.config.iter().any(config::is_per_model_option));
    let catalog = restored.shared.paths.catalogs.cached(&restored.shared, "claude-acp");
    assert!(catalog.thought_levels["plain"].is_empty());
    assert!(!catalog.thought_levels.contains_key("small"), "obsolete discovery cannot populate model settings");
    assert_eq!(agent.calls.lock().iter().filter(|call| *call == "session/new").count(), 2);
    assert!(!agent.calls.lock().iter().any(|call| call == "session/prompt"));
    restored.shutdown();
}

/// A model request reaches the catalogs from a blocking task, so it may arrive after a newer
/// selection's; arriving late, it must not supersede (and abort) the newer discovery.
#[tokio::test(flavor = "multi_thread")]
async fn a_late_model_request_never_supersedes_a_newer_discovery() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    *agent.model_options.lock() = HashMap::from([
        ("big".into(), effort_options(&["low", "high"], "high")),
        ("small".into(), effort_options(&["minimal", "medium"], "minimal")),
        ("plain".into(), vec![]),
    ]);
    let mgr = manager(tmp.path(), agent.clone());
    let task = mgr
        .create(NewAgentTask {
            prompt: text("again"),
            provider: "claude-acp".into(),
            isolation: Isolation::Local,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.shutdown();
    let restored = Arc::new(manager(tmp.path(), agent.clone()));
    let (catalogs, shared) = (restored.shared.paths.catalogs.clone(), restored.shared.clone());
    let spec = || shared.spec("claude-acp").unwrap();

    let late = catalogs.ticket();
    let (release, gate) = std::sync::mpsc::channel();
    *agent.model_config_gate.lock() = Some(gate);
    let newer = {
        let (catalogs, shared) = (catalogs.clone(), shared.clone());
        tokio::spawn(async move { catalogs.load_levels(&shared, "claude-acp", "plain").await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        while agent.model_config_gate.lock().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(catalogs.flight_model(&shared, "claude-acp"), Some(Some("plain".into())));

    catalogs.request_as_of(&shared, spec(), "small", late);
    assert_eq!(catalogs.flight_model(&shared, "claude-acp"), Some(Some("plain".into())), "not superseded");
    release.send(()).unwrap();
    assert_eq!(newer.await.unwrap().unwrap(), Vec::<AgentConfigOption>::new());
    restored.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn explicit_service_tier_reaches_the_session_even_when_it_matches_the_reported_default() {
    for value in [None, Some("false"), Some("true")] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent::default());
        *agent.extra_options.lock() = vec![json!({
            "id": "service_tier", "name": "Fast", "category": "model_config", "type": "select",
            "currentValue": value.unwrap_or("true"),
            "options": [{"value": "false"}, {"value": "true"}]
        })];
        let mgr = manager(tmp.path(), agent.clone());
        let task = mgr
            .create(NewAgentTask {
                prompt: text("again"),
                provider: "codex".into(),
                config: value
                    .map(|value| vec![AgentConfigChoice { id: "service_tier".into(), value: value.into() }])
                    .unwrap_or_default(),
                isolation: Isolation::Local,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        let calls = agent.calls.lock();
        let prompt = calls.iter().position(|call| call == "session/prompt").unwrap();
        if let Some(value) = value {
            let setting = calls
                .iter()
                .position(|call| call == &format!("session/set_config_option \"{value}\""))
                .expect("an explicit tier must not be mistaken for an inherited default");
            assert!(setting < prompt);
        } else {
            assert!(!calls.iter().any(|call| call == "session/set_config_option"));
        }
        drop(calls);
        mgr.shutdown();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn upfront_effort_is_validated_after_changing_model_before_the_prompt() {
    for (effort, applied) in [("medium", true), ("high", false)] {
        let tmp = tempfile::tempdir().unwrap();
        let agent = Arc::new(FakeAgent::default());
        *agent.model_options.lock() = HashMap::from([
            ("big".into(), effort_options(&["low", "high"], "low")),
            ("small".into(), effort_options(&["minimal", "medium"], "minimal")),
        ]);
        let mgr = manager(tmp.path(), agent.clone());
        let task = mgr
            .create(NewAgentTask {
                project_root: None,
                prompt: text("again"),
                provider: "claude".into(),
                // Reversed on purpose: model must be set before validating effort.
                config: vec![
                    AgentConfigChoice { id: "effort".into(), value: effort.into() },
                    AgentConfigChoice { id: "model".into(), value: "small".into() },
                ],
                isolation: Isolation::Local,
                base: None,
                ..Default::default()
            })
            .await
            .unwrap();
        wait_for(&mgr, &task.id, AgentStatus::Ready).await;
        let calls = agent.calls.lock();
        let model = calls.iter().position(|c| c == "session/set_config_option \"small\"").unwrap();
        let effort_call = calls.iter().position(|c| c == &format!("session/set_config_option \"{effort}\""));
        assert_eq!(effort_call.is_some(), applied);
        if let Some(effort_call) = effort_call {
            let prompt = calls.iter().position(|c| c == "session/prompt").unwrap();
            assert!(model < effort_call && effort_call < prompt);
        }
        drop(calls);
        mgr.shutdown();
    }
}

#[test]
fn retry_updates_become_a_countdown() {
    let update =
        json!({"sessionUpdate": RETRY_UPDATE, "attempt": 2, "maxRetries": 10, "retryDelayMs": 1500, "error": ""});
    assert_eq!(
        retry_of(&update, 1000.0),
        Some(AgentRetry { attempt: 2, max_retries: Some(10), retry_at_ms: 2500.0, error: None, deadline_ms: None })
    );
    assert_eq!(retry_of(&json!({"sessionUpdate": RETRY_UPDATE}), 0.0), None, "no attempt");
}

#[test]
fn usage_limits_and_cost_skip_what_is_malformed() {
    let limits = config::limits_of(&json!({"sessionUpdate": LIMITS_UPDATE, "limits": [
        {"window": "seven_day", "usedPercent": 140.0},
        {"window": "", "usedPercent": 10.0},
        {"window": "five_hour"},
    ]}));
    assert_eq!(limits, [AgentLimit { window: "seven_day".into(), used_percent: 100.0, resets_ms: None }]);
    let usage = config::usage_of(&json!({"used": 1, "size": 2, "cost": {"amount": -1.0, "currency": "USD"}}));
    assert_eq!(usage.map(|u| u.cost), Some(None), "a negative cost is dropped, the context use kept");
}
