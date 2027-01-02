use crate::model::{
    AgentCommand, AgentCommandSource, AgentConfigChoice, AgentEvent, AgentStatus, Isolation, NewAgentTask,
    ScheduledTurnMeta,
};
#[cfg(unix)]
use crate::providers::provider;
#[cfg(unix)]
use crate::task::config;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, ShutDown, manager, manager_at, wait_for};
use parking_lot::Mutex;
#[cfg(unix)]
use serde_json::Value;
use serde_json::json;
#[cfg(unix)]
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn claude_commands_share_catalog_discovery_and_persist_results() {
    for outcome in ["success", "session_report", "empty", "settings_timeout", "error", "exit", "timeout", "missing"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let script = root.join("fake-claude");
        std::fs::write(
            &script,
            r#"#!/usr/bin/env python3
import json, os, pathlib, sys, time
root = pathlib.Path.cwd()
(root / 'pid').write_text(str(os.getpid()))
with (root / 'launches').open('a') as f:
    f.write(json.dumps(sys.argv[1:]) + '\n')
request = json.loads(sys.stdin.readline())
with (root / 'requests').open('a') as f:
    f.write(json.dumps(request) + '\n')
outcome = os.environ['OUTCOME']
if outcome == 'exit':
    sys.exit(1)
if outcome == 'timeout':
    time.sleep(60)
response = {'subtype': outcome, 'request_id': request['request_id']}
if outcome in ('success', 'session_report', 'empty', 'settings_timeout'):
    response['subtype'] = 'success'
    response['response'] = {'commands': [
        {'name': 'compact', 'description': 'Free up context', 'argumentHint': '[instructions]'},
        {'name': 'clear'}, {'name': 'model'}, {'name': 'context'}],
        'models': [
            {'value': 'default', 'displayName': 'Default (recommended)', 'description': 'Use the default model',
             'supportsEffort': True, 'supportedEffortLevels': ['low', 'high']},
            {'value': 'custom-opus', 'displayName': 'custom-opus', 'description': 'Custom Opus model'}]}
    if outcome == 'empty':
        response['response'] = {}
else:
    response['error'] = 'Authentication required'
if outcome == 'session_report':
    (root / 'initialized').touch()
    while not (root / 'continue').exists():
        time.sleep(0.01)
print(json.dumps({'type': 'control_response', 'response': response}), flush=True)
for line in sys.stdin:
    with (root / 'requests').open('a') as f:
        f.write(line)
    request = json.loads(line)
    if request['request']['subtype'] == 'get_settings':
        if outcome == 'settings_timeout':
            time.sleep(60)
        reply = {'subtype': 'success', 'request_id': request['request_id'],
                 'response': {'applied': {'effort': 'high'}, 'effective': {}}}
        print(json.dumps({'type': 'control_response', 'response': reply}), flush=True)
"#,
        )
        .unwrap();
        ide_core::script::make_executable(&script);
        std::fs::create_dir_all(root.join(".claude/skills/triage")).unwrap();
        std::fs::write(root.join(".claude/skills/triage/SKILL.md"), "---\nname: triage\ndescription: Triage\n---\n")
            .unwrap();
        let mgr = manager(root, Arc::new(FakeAgent::default()));
        if outcome != "missing" {
            provider::set_builtin_command(&root.join("agents"), None, "claude", Some(&script.to_string_lossy()))
                .unwrap();
        }
        provider::set_builtin_env(
            &root.join("agents"),
            None,
            "claude",
            BTreeMap::from([("OUTCOME".into(), outcome.into())]),
        )
        .unwrap();
        mgr.reload_providers();
        let concurrent = async {
            if outcome == "session_report" {
                tokio::time::timeout(Duration::from_secs(10), async {
                    while !root.join("initialized").exists() {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .unwrap();
                let reported = config::options_of(&json!({ "configOptions": [
                    { "id": "model", "category": "model", "type": "select", "currentValue": "default",
                      "options": [{ "value": "default" }, { "value": "custom-opus" }] },
                    { "id": "effort", "category": "thought_level", "type": "select", "currentValue": "low",
                      "options": [{ "value": "default" }, { "value": "low" }, { "value": "high" }] }
                ] }));
                mgr.shared.remember("claude", Some(&reported), None, Some("default"));
                std::fs::write(root.join("continue"), "").unwrap();
            }
            mgr.commands("claude", None).await
        };
        let (first, concurrent) = tokio::join!(mgr.commands("claude", None), concurrent);
        let first = first.unwrap();
        assert_eq!(first, concurrent.unwrap());
        assert_eq!(first, mgr.commands("claude", None).await.unwrap());
        let names: Vec<_> = first.iter().map(|c| c.name.as_str()).collect();
        if matches!(outcome, "success" | "session_report" | "settings_timeout") {
            assert_eq!(names, ["compact", "clear", "model", "context", "triage"]);
            assert_eq!(first[0].hint.as_deref(), Some("[instructions]"));
            let restored = manager(root, Arc::new(FakeAgent::default()));
            restored.set_builtin_command("claude", Some(script.to_string_lossy().into_owned())).unwrap();
            assert_eq!(first, restored.commands("claude", None).await.unwrap());
            // The same handshake lists the models, so the composer has them before any task.
            for mgr in [&mgr, &restored] {
                let claude = mgr.providers().into_iter().find(|p| p.id == "claude").unwrap();
                let model = claude.config.iter().find(|o| o.category.as_deref() == Some("model")).unwrap();
                assert_eq!(model.current.as_deref(), Some("default"));
                let values: Vec<_> = model.values.iter().map(|v| v.value.as_str()).collect();
                assert_eq!(values, ["default", "custom-opus"]);
                let effort =
                    claude.thought_levels["default"].iter().find(|o| o.category.as_deref() == Some("thought_level"));
                assert_eq!(
                    effort.unwrap().current.as_deref(),
                    Some(match outcome {
                        "settings_timeout" => "default",
                        _ => "high",
                    })
                );
            }
        } else {
            assert_eq!(names, ["triage"], "{outcome}");
            assert_eq!(root.join("models.json").exists(), outcome == "empty");
            let claude = mgr.providers().into_iter().find(|p| p.id == "claude").unwrap();
            assert!(!claude.config.iter().any(|o| o.category.as_deref() == Some("model")), "{outcome}");
        }
        assert!(mgr.tasks.read().is_empty());
        assert!(!root.join("store").exists());
        if outcome != "missing" {
            let launches = std::fs::read_to_string(root.join("launches")).unwrap();
            assert_eq!(launches.lines().count(), 1, "{outcome}");
            let args: Vec<String> = serde_json::from_str(launches.trim()).unwrap();
            assert!(args.windows(2).any(|a| a == ["--input-format", "stream-json"]));
            assert!(args.iter().any(|a| a == "--strict-mcp-config"));
            assert!(args.windows(2).any(|a| a == ["--mcp-config", "{\"mcpServers\":{}}"]));
            let requests = std::fs::read_to_string(root.join("requests")).unwrap();
            let subtypes: Vec<String> = requests
                .lines()
                .map(|l| serde_json::from_str::<Value>(l).unwrap()["request"]["subtype"].as_str().unwrap().to_owned())
                .collect();
            // The handshake and the settings read: no prompt or other control request.
            let expected: &[&str] = if matches!(outcome, "success" | "session_report" | "empty" | "settings_timeout") {
                &["initialize", "get_settings"]
            } else {
                &["initialize"]
            };
            assert_eq!(subtypes, expected, "{outcome}");
            let pid = std::fs::read_to_string(root.join("pid")).unwrap();
            tokio::time::timeout(Duration::from_secs(10), async {
                while std::process::Command::new("kill").args(["-0", pid.trim()]).output().unwrap().status.success() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("discovery process must exit");
        }
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn hermes_profiles_complete_their_own_skills() {
    let tmp = tempfile::tempdir().unwrap();
    let skill = |dir: &str, name: &str| {
        let dir = tmp.path().join(dir).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("---\nname: {name}\ndescription: d\n---\n")).unwrap();
    };
    skill(".hermes/skills", "plan");
    skill(".hermes/profiles/dom/skills/home", "lights");
    std::fs::write(tmp.path().join(".hermes/profiles/dom/config.yaml"), "").unwrap();
    let mgr = manager_at(tmp.path(), &tmp.path().join("models.json"), Arc::new(FakeAgent::default()));
    let names = |c: Vec<AgentCommand>| c.into_iter().map(|c| c.name).collect::<Vec<_>>();
    assert!(names(mgr.commands("hermes", None).await.unwrap()).contains(&"plan".to_owned()));
    let dom = names(mgr.commands("hermes-dom", None).await.unwrap());
    assert!(dom.contains(&"lights".to_owned()) && !dom.contains(&"plan".to_owned()));
    assert!(!names(mgr.commands("claude", None).await.unwrap()).contains(&"plan".to_owned()));
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn commands_are_remembered_per_project_and_merged_with_skills_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let (a, b, models) = (tmp.path().join("a"), tmp.path().join("b"), tmp.path().join("models.json"));
    std::fs::create_dir_all(a.join(".claude/skills/triage")).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::write(a.join(".claude/skills/triage/SKILL.md"), "---\nname: triage\ndescription: Triage\n---\n").unwrap();
    let names = |c: Vec<AgentCommand>| c.into_iter().map(|c| c.name).collect::<Vec<_>>();

    let mgr_a = manager_at(&a, &models, Arc::new(FakeAgent::default()));
    // Before any session: only the skills on disk.
    assert_eq!(names(mgr_a.commands("claude", None).await.unwrap()), ["triage"]);
    let task = mgr_a
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Fix the lexer"),
            provider: "claude".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr_a, &task.id, AgentStatus::NeedsInput).await;
    assert_eq!(names(mgr_a.commands("claude", None).await.unwrap()), ["review", "triage"]);
    assert_eq!(names(mgr_a.commands("claude", Some(&task.id)).await.unwrap()), ["review", "triage"]);
    // Other agents also receive the project's active skills from the skills hub, plus verified native builtins.
    assert_eq!(
        names(mgr_a.commands("codex", None).await.unwrap()),
        [
            "plan",
            "mcp",
            "skills",
            "memories",
            "status",
            "review",
            "review-branch",
            "review-commit",
            "compact",
            "goal",
            "rename",
            "logout",
            "triage",
        ]
    );
    mgr_a.cancel(&task.id, None).unwrap();
    wait_for(&mgr_a, &task.id, AgentStatus::Ready).await;
    mgr_a.shutdown();

    // Another project shares the settings but not the commands.
    let mgr_b = manager_at(&b, &models, Arc::new(FakeAgent::default()));
    let claude = mgr_b.providers().into_iter().find(|p| p.id == "claude").unwrap();
    assert!(claude.commands.is_empty());
    assert!(mgr_b.commands("claude", None).await.unwrap().is_empty());
    let mgr_a = manager_at(&a, &models, Arc::new(FakeAgent::default()));
    assert_eq!(names(mgr_a.providers().into_iter().find(|p| p.id == "claude").unwrap().commands), ["review"]);
}

pub(in crate::tests) fn instance_of(id: &str, base: &str) -> crate::CustomAgentInput {
    crate::CustomAgentInput {
        id: id.into(),
        name: id.into(),
        base: Some(base.into()),
        command: String::new(),
        args: Vec::new(),
        env: std::collections::BTreeMap::new(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn instances_offer_the_commands_of_their_base() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager_at(tmp.path(), &tmp.path().join("models.json"), agent);
    mgr.save_custom_agent(instance_of("codex-work", "codex")).unwrap();
    mgr.reload_providers();
    assert_eq!((mgr.base_provider_id("codex-work"), mgr.base_provider_id("custom")), ("codex".into(), "custom".into()));
    let names = |commands: Vec<AgentCommand>| commands.into_iter().map(|c| c.name).collect::<Vec<_>>();
    let instance = names(mgr.commands("codex-work", None).await.unwrap());
    assert!(instance.iter().any(|name| name == "review"), "{instance:?}");
    assert_eq!(instance, names(mgr.commands("codex", None).await.unwrap()));
}

#[tokio::test(flavor = "multi_thread")]
async fn builtin_commands_only_fill_verified_gaps_and_preserve_advertised_metadata() {
    let tmp = tempfile::tempdir().unwrap();
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager_at(tmp.path(), &tmp.path().join("models.json"), agent);
    for provider in ["claude", "claude-acp", "opencode2", "custom"] {
        assert!(mgr.commands(provider, None).await.unwrap().is_empty(), "{provider}");
    }
    let commands = mgr.commands("codex", None).await.unwrap();
    assert_eq!(
        commands.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        [
            "plan",
            "mcp",
            "skills",
            "memories",
            "status",
            "review",
            "review-branch",
            "review-commit",
            "compact",
            "goal",
            "rename",
            "logout",
        ]
    );
    assert_eq!(commands[1].hint.as_deref(), Some("[reconnect]"));
    let commands = mgr.commands("opencode", None).await.unwrap();
    assert_eq!(commands.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["compact"]);
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("Hello"),
            provider: "opencode".into(),
            config: Vec::new(),
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::NeedsInput).await;
    let advertised = AgentCommand {
        name: "compact".into(),
        description: "Agent supplied description".into(),
        hint: Some("instructions".into()),
        source: AgentCommandSource::Command,
        choices: Vec::new(),
    };
    mgr.task(&task.id).unwrap().state.lock().task.commands = vec![advertised.clone()];
    // The task's provider wins over the caller's provider; metadata is not replaced.
    let commands = mgr.commands("claude", Some(&task.id)).await.unwrap();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, advertised.name);
    assert_eq!(commands[0].description, advertised.description);
    assert_eq!(commands[0].hint, advertised.hint);
    // Finish the in-process agent before Tokio stops driving its permission response.
    mgr.cancel(&task.id, None).unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.shutdown();
}

#[test]
fn mcp_servers_follow_server_state_and_agent_capabilities() {
    let root = std::path::Path::new("/project");
    let exe = std::path::Path::new("/app/openidea");
    assert!(crate::task::session::open::stdio_mcp_servers(None, true, root, None).is_empty());
    assert!(crate::task::session::open::stdio_mcp_servers(Some(exe), false, root, None).is_empty());
    let servers = crate::task::session::open::stdio_mcp_servers(Some(exe), true, root, None);
    assert_eq!(
        servers,
        vec![json!({"name":"OpenIDEA","command":"/app/openidea",
        "args":["--mcp-stdio","--project","/project"],"env":[]})]
    );
    let nonce_servers = crate::task::session::open::stdio_mcp_servers(Some(exe), true, root, Some("nonce_secret_abc"));
    assert_eq!(
        nonce_servers,
        vec![json!({"name":"OpenIDEA","command":"/app/openidea",
        "args":["--mcp-stdio","--project","/project"],
        "env":[{"name": ide_mcp::SESSION_NONCE_ENV, "value":"nonce_secret_abc"}]})]
    );
    let moved = crate::task::session::open::bridge_env(|name| (name == "OPENIDEA_GPUI_DATA_DIR").then(|| "/d".into()));
    assert_eq!(moved, vec![json!({"name":"OPENIDEA_GPUI_DATA_DIR","value":"/d"})], "the app's own data folder");
}

#[tokio::test(flavor = "multi_thread")]
async fn provider_reload_does_not_start_acp_discovery() {
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(tempfile::tempdir().unwrap().path(), agent.clone());
    mgr.reload_providers();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(agent.calls.lock().is_empty(), "reload must not spawn cursor-agent");
}

#[tokio::test(flavor = "multi_thread")]
async fn composer_commands_discover_cursor_effort_and_fast() {
    let agent = Arc::new(FakeAgent {
        extra_options: Mutex::new(vec![
            json!({"id": "effort", "type": "select", "currentValue": "medium",
                "options": [{"value": "low"}, {"value": "medium"}, {"value": "high"}]}),
            json!({"id": "fast", "type": "select", "currentValue": "false",
                "options": [{"value": "false", "name": "Off"}, {"value": "true", "name": "On"}]}),
        ]),
        ..Default::default()
    });
    let mgr = manager(tempfile::tempdir().unwrap().path(), agent.clone());
    mgr.commands("cursor", None).await.unwrap();
    let calls = agent.calls.lock();
    assert!(calls.iter().any(|m| m.as_str() == "session/new"));
    assert_eq!(calls.iter().filter(|m| m.as_str() == "initialize").count(), 1);
    let cursor = mgr.providers().into_iter().find(|p| p.id == "cursor").unwrap();
    assert!(!cursor.config.iter().any(|o| o.id == "fast"));
    let levels = cursor.thought_levels.values().next().expect("discovered model options");
    assert_eq!(levels.iter().find(|o| o.id == "fast").unwrap().current.as_deref(), Some("false"));
    assert!(levels.iter().any(|o| o.category.as_deref() == Some("thought_level")));
}

#[tokio::test(flavor = "multi_thread")]
async fn config_choice_shows_before_the_agent_answers() {
    let agent = Arc::new(FakeAgent {
        extra_options: Mutex::new(vec![json!({
            "id": "fast", "category": "model_config", "type": "select", "currentValue": "true",
            "options": [{"value": "true", "name": "On"}, {"value": "false", "name": "Off"}]
        })]),
        delay_config: Duration::from_millis(300),
        ..Default::default()
    });
    let mgr = manager(tempfile::tempdir().unwrap().path(), agent.clone());
    let shown: Arc<Mutex<Option<std::time::Instant>>> = Arc::default();
    let mark = shown.clone();
    mgr.subscribe_as(
        "",
        Arc::new(move |e| {
            if let AgentEvent::Task { task } = e
                && task.config.iter().any(|o| o.id == "fast" && o.current.as_deref() == Some("false"))
                && mark.lock().is_none()
            {
                *mark.lock() = Some(std::time::Instant::now());
            }
        }),
    );
    let task = mgr
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "claude".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            ..Default::default()
        })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    mgr.set_config(&task.id, "fast", "false".into()).await.unwrap();
    let shown = (*shown.lock()).expect("the switch moved");
    let entered = (*agent.config_entered.lock()).expect("the agent received the change");
    assert!(shown < entered, "the composer updates before the agent answers");
}

/// An agent that doesn't answer a setting change must not hold a scheduled message (#11572):
/// `/loop` keeps it claimed until the change returns, and Send Now refuses while it is claimed.
#[tokio::test(flavor = "multi_thread")]
async fn a_scheduled_turn_stops_waiting_for_a_setting_the_agent_does_not_answer() {
    let agent = Arc::new(FakeAgent {
        extra_options: Mutex::new(vec![json!({
            "id": "fast", "category": "model_config", "type": "select", "currentValue": "true",
            "options": [{"value": "true", "name": "On"}, {"value": "false", "name": "Off"}]
        })]),
        delay_config: Duration::from_secs(5),
        ..Default::default()
    });
    let tmp = tempfile::tempdir().unwrap();
    let mgr = manager(tmp.path(), agent.clone());
    let _down = ShutDown(&mgr);
    let task = mgr
        .create(NewAgentTask { prompt: text("again"), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    wait_for(&mgr, &task.id, AgentStatus::Ready).await;
    let meta = ScheduledTurnMeta {
        extra_choices: vec![AgentConfigChoice { id: "fast".into(), value: "false".into() }],
        ..Default::default()
    };
    let started = std::time::Instant::now();
    mgr.prompt_scheduled(&task.id, text("again"), meta).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(3), "waited {:?} for the agent", started.elapsed());
    assert!(agent.config_entered.lock().is_some(), "the change was sent");
}

#[tokio::test(flavor = "multi_thread")]
async fn discovery_times_out_when_session_new_hangs() {
    let agent = Arc::new(FakeAgent { hold_session_new: AtomicBool::new(true), ..Default::default() });
    let mgr = manager(tempfile::tempdir().unwrap().path(), agent.clone());
    let started = std::time::Instant::now();
    mgr.commands("cursor", None).await.unwrap();
    assert!(started.elapsed() < Duration::from_secs(10), "discovery should time out quickly in tests");
    let cursor = mgr.providers().into_iter().find(|p| p.id == "cursor").unwrap();
    assert!(!cursor.config.iter().any(|o| o.category.as_deref() == Some("model")));
}
