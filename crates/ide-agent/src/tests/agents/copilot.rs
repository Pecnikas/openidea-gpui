use crate::manager::hooks::Connector;
use crate::manager::{AgentManager, AgentPaths};
use crate::model::{AgentConfigChoice, AgentStatus, Isolation, NewAgentTask};
#[cfg(unix)]
use crate::native;
use crate::providers::provider;
#[cfg(unix)]
use crate::tests::session::import::plant_copilot_session;
use crate::tests::turn::questions::text;
use crate::tests::{FakeAgent, wait_for};
use ide_jsonrpc::{Framing, Peer};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use tokio::io::duplex;

#[tokio::test(flavor = "multi_thread")]
async fn copilot_falls_back_to_acp_when_headless_probe_session_or_prompt_fails() {
    #[derive(Clone, Copy)]
    enum BreakAt {
        Initialize,
        SessionNew,
        Prompt,
    }

    struct BrokenHeadless(BreakAt);

    impl ide_jsonrpc::Handler for BrokenHeadless {
        fn on_notification(&self, _: &str, _: Value) {}

        fn on_request(&self, method: &str, _: Value) -> Result<Value, (i64, String)> {
            match (self.0, method) {
                (BreakAt::Initialize, "initialize") => {
                    Err((ide_jsonrpc::codes::METHOD_NOT_FOUND, "connect unsupported".into()))
                }
                (_, "initialize") => Ok(json!({
                    "protocolVersion": 1,
                    "agentCapabilities": { "loadSession": true },
                    "agentInfo": { "name": "copilot", "version": "2.0.0" },
                })),
                (BreakAt::SessionNew, "session/new") => {
                    Err((ide_jsonrpc::codes::INVALID_PARAMS, "session.create schema changed".into()))
                }
                (BreakAt::Prompt, "session/new") => Ok(json!({ "sessionId": "headless-sess" })),
                (BreakAt::Prompt, "session/prompt") => {
                    Err((ide_jsonrpc::codes::INVALID_PARAMS, "session.send schema changed".into()))
                }
                _ => Err((ide_jsonrpc::codes::METHOD_NOT_FOUND, format!("unexpected {method}"))),
            }
        }
    }

    let build_mgr = |dir: &Path, break_at: BreakAt| {
        let acp_agent = Arc::new(FakeAgent::default());
        let seen_drivers = Arc::new(Mutex::new(Vec::<(provider::Driver, Vec<String>)>::new()));
        let connector: Connector = {
            let acp_agent = acp_agent.clone();
            let seen_drivers = seen_drivers.clone();
            Arc::new(move |spec, _cwd, client, _stderr| {
                seen_drivers.lock().push((spec.driver, spec.args.clone()));
                let (a, b) = duplex(1 << 20);
                let (ar, aw) = tokio::io::split(a);
                let (br, bw) = tokio::io::split(b);
                let server = match spec.driver {
                    provider::Driver::Copilot => {
                        Peer::connect_framed(br, bw, Arc::new(BrokenHeadless(break_at)), Framing::Lines)
                    }
                    _ => Peer::connect_framed(br, bw, acp_agent.clone(), Framing::Lines),
                };
                acp_agent.servers.lock().push(server);
                Ok(Peer::connect_framed(ar, aw, client, Framing::Lines))
            })
        };
        let mgr = AgentManager::with_connector(
            AgentPaths {
                project_root: dir.to_path_buf(),
                store_dir: dir.join("store"),
                worktrees_dir: dir.join("worktrees"),
                models_file: dir.join("models.json"),
                cli_dir: dir.join("agent-cli"),
                custom_agents_dir: None,
                home_dir: None,
                env_secrets: None,
                catalogs: Arc::default(),
            },
            tokio::runtime::Handle::current(),
            connector,
        );
        (mgr, seen_drivers)
    };

    // 1. Probe failure on headless falls back to `copilot --acp`.
    let tmp1 = tempfile::tempdir().unwrap();
    let (mgr1, seen1) = build_mgr(tmp1.path(), BreakAt::Initialize);
    let probe = mgr1.probe("copilot", false).await.unwrap();
    assert!(probe.error.is_none(), "{probe:?}");
    assert!(probe.protocol.starts_with("ACP v"), "{probe:?}");
    {
        let launches = seen1.lock().clone();
        assert_eq!(launches.len(), 2, "{launches:?}");
        assert_eq!(launches[0].0, provider::Driver::Copilot);
        assert_eq!(launches[1], (provider::Driver::Acp, vec!["--acp".to_owned()]));
    }
    mgr1.shutdown();

    // 2. `session/new` (`session.create`) failure on headless falls back to `copilot --acp`.
    let tmp2 = tempfile::tempdir().unwrap();
    let (mgr2, seen2) = build_mgr(tmp2.path(), BreakAt::SessionNew);
    let task2 = mgr2
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "copilot".into(),
            config: vec![AgentConfigChoice { id: "context_tier".into(), value: "long_context".into() }],
            isolation: Isolation::Local,
            base: None,
            mcp_overrides: BTreeMap::new(),
            idle: false,
            skill_overrides: BTreeMap::new(),
            memory_overrides: None,
            ephemeral: false,
        })
        .await
        .unwrap();
    wait_for(&mgr2, &task2.id, AgentStatus::Ready).await;
    {
        let launches = seen2.lock().clone();
        assert_eq!(launches.len(), 2, "{launches:?}");
        assert_eq!(launches[0].0, provider::Driver::Copilot);
        assert_eq!(launches[1], (provider::Driver::Acp, vec!["--acp".to_owned()]));
    }
    mgr2.shutdown();

    // 3. `session/prompt` (`session.send`) protocol error before streaming falls back to `copilot --acp`.
    let tmp3 = tempfile::tempdir().unwrap();
    let (mgr3, seen3) = build_mgr(tmp3.path(), BreakAt::Prompt);
    let task3 = mgr3
        .create(NewAgentTask {
            project_root: None,
            prompt: text("again"),
            provider: "copilot".into(),
            config: vec![],
            isolation: Isolation::Local,
            base: None,
            mcp_overrides: BTreeMap::new(),
            idle: false,
            skill_overrides: BTreeMap::new(),
            memory_overrides: None,
            ephemeral: false,
        })
        .await
        .unwrap();
    wait_for(&mgr3, &task3.id, AgentStatus::Ready).await;
    {
        let launches = seen3.lock().clone();
        assert_eq!(launches.len(), 2, "{launches:?}");
        assert_eq!(launches[0].0, provider::Driver::Copilot);
        assert_eq!(launches[1], (provider::Driver::Acp, vec!["--acp".to_owned()]));
    }
    mgr3.shutdown();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn copilot_catalog_discovery_falls_back_to_acp_when_headless_exits() {
    let tmp = tempfile::tempdir().unwrap();
    let agents_dir = tmp.path().join("agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    let fake_copilot = tmp.path().join("copilot");
    let script = r#"#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = "--headless" ]; then
    echo "unknown option: --headless" >&2
    exit 1
  fi
done
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true},"agentInfo":{"name":"copilot","version":"1.0.112"}}}'
      ;;
    *'"session/new"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"acp-disc-1","configOptions":[{"id":"model","name":"Model","category":"model","type":"select","currentValue":"claude-sonnet-5.5","options":[{"value":"claude-sonnet-5.5","name":"Claude Sonnet 5.5","_meta":{"copilotPriceCategory":"medium"}}]},{"id":"reasoning_effort","name":"Effort","category":"thought_level","type":"select","currentValue":"medium","options":[{"value":"low","name":"Low"},{"value":"medium","name":"Medium"},{"value":"high","name":"High"}]}]}}'
      ;;
  esac
done
"#;
    std::fs::write(&fake_copilot, script).unwrap();
    ide_core::script::make_executable(&fake_copilot);
    std::fs::write(
        agents_dir.join("copilot.toml"),
        format!("name = \"GitHub Copilot\"\ncommand = {:?}\nargs = [\"--acp\"]\n", fake_copilot.to_string_lossy()),
    )
    .unwrap();

    let mgr = AgentManager::new(
        AgentPaths {
            project_root: tmp.path().to_path_buf(),
            store_dir: tmp.path().join("store"),
            worktrees_dir: tmp.path().join("worktrees"),
            models_file: tmp.path().join("models.json"),
            cli_dir: tmp.path().join("agent-cli"),
            custom_agents_dir: Some(agents_dir),
            home_dir: None,
            env_secrets: None,
            catalogs: Arc::default(),
        },
        tokio::runtime::Handle::current(),
    );
    mgr.commands("copilot", None).await.unwrap();
    let copilot = mgr.providers().into_iter().find(|p| p.id == "copilot").unwrap();
    let models = copilot.config.iter().find(|o| o.category.as_deref() == Some("model")).expect("ACP fallback models");
    assert_eq!(models.current.as_deref(), Some("claude-sonnet-5.5"));
    assert_eq!(
        copilot.thought_levels["claude-sonnet-5.5"]
            .iter()
            .find(|o| o.id == "reasoning_effort")
            .and_then(|o| o.current.as_deref()),
        Some("medium")
    );
    mgr.shutdown();
}

#[tokio::test(flavor = "multi_thread")]
async fn copilot_transient_errors_and_failed_acp_fallback_do_not_pin_acp_mode() {
    #[derive(Clone, Copy)]
    enum Mode {
        TransientNet,
        ProtocolAndAcpFail,
        Healthy,
    }

    struct DynamicServer {
        mode: Arc<Mutex<Mode>>,
        driver: provider::Driver,
    }

    impl ide_jsonrpc::Handler for DynamicServer {
        fn on_notification(&self, _: &str, _: Value) {}

        fn on_request(&self, method: &str, _: Value) -> Result<Value, (i64, String)> {
            let mode = *self.mode.lock();
            match (self.driver, mode, method) {
                (provider::Driver::Copilot, Mode::TransientNet, "initialize") => {
                    Err((ide_jsonrpc::codes::INTERNAL_ERROR, "network error: ETIMEDOUT".into()))
                }
                (provider::Driver::Copilot, Mode::ProtocolAndAcpFail, "initialize") => {
                    Err((ide_jsonrpc::codes::METHOD_NOT_FOUND, "connect unsupported".into()))
                }
                (provider::Driver::Acp, Mode::ProtocolAndAcpFail, "initialize") => {
                    Err((ide_jsonrpc::codes::INTERNAL_ERROR, "network error: ETIMEDOUT".into()))
                }
                (provider::Driver::Copilot, Mode::Healthy, "initialize") => Ok(json!({
                    "protocolVersion": 1,
                    "agentCapabilities": { "loadSession": true },
                    "agentInfo": { "name": "copilot", "version": "2.0.0" },
                })),
                _ => Err((ide_jsonrpc::codes::METHOD_NOT_FOUND, format!("unexpected {method}"))),
            }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let mode = Arc::new(Mutex::new(Mode::TransientNet));
    let seen_drivers = Arc::new(Mutex::new(Vec::<provider::Driver>::new()));
    let servers = Arc::new(Mutex::new(Vec::<Peer>::new()));
    let connector: Connector = {
        let mode = mode.clone();
        let seen_drivers = seen_drivers.clone();
        let servers = servers.clone();
        Arc::new(move |spec, _cwd, client, _stderr| {
            seen_drivers.lock().push(spec.driver);
            let (a, b) = duplex(1 << 20);
            let (ar, aw) = tokio::io::split(a);
            let (br, bw) = tokio::io::split(b);
            let server = Peer::connect_framed(
                br,
                bw,
                Arc::new(DynamicServer { mode: mode.clone(), driver: spec.driver }),
                Framing::Lines,
            );
            servers.lock().push(server);
            Ok(Peer::connect_framed(ar, aw, client, Framing::Lines))
        })
    };
    let mgr = AgentManager::with_connector(
        AgentPaths {
            project_root: tmp.path().to_path_buf(),
            store_dir: tmp.path().join("store"),
            worktrees_dir: tmp.path().join("worktrees"),
            models_file: tmp.path().join("models.json"),
            cli_dir: tmp.path().join("agent-cli"),
            custom_agents_dir: None,
            home_dir: None,
            env_secrets: None,
            catalogs: Arc::default(),
        },
        tokio::runtime::Handle::current(),
        connector,
    );

    // 1. Transient network error on headless probe does not fall back to `--acp` or pin ACP mode.
    let p1 = mgr.probe("copilot", true).await.unwrap();
    assert!(p1.error.is_some(), "{p1:?}");
    assert_eq!(*seen_drivers.lock(), vec![provider::Driver::Copilot]);

    // 2. Protocol error tries `--acp`, but when `--acp` also fails, ACP fallback is NOT pinned.
    seen_drivers.lock().clear();
    *mode.lock() = Mode::ProtocolAndAcpFail;
    let p2 = mgr.probe("copilot", true).await.unwrap();
    assert!(p2.error.is_some(), "{p2:?}");
    assert_eq!(*seen_drivers.lock(), vec![provider::Driver::Copilot, provider::Driver::Acp]);

    // 3. Once the outage clears, the next probe still uses native Copilot headless first.
    seen_drivers.lock().clear();
    *mode.lock() = Mode::Healthy;
    let p3 = mgr.probe("copilot", true).await.unwrap();
    assert!(p3.error.is_none(), "{p3:?}");
    assert_eq!(p3.protocol, "native");
    assert_eq!(*seen_drivers.lock(), vec![provider::Driver::Copilot]);
    mgr.shutdown();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn copilot_cold_start_resume_uses_persisted_models_json_when_models_list_fails() {
    let tmp = tempfile::tempdir().unwrap();
    let agents_dir = tmp.path().join("agents");
    std::fs::create_dir_all(&agents_dir).unwrap();
    let flag_file = tmp.path().join("fail_models_list");
    let resumed_file = tmp.path().join("resumed_session");
    let fake_copilot = tmp.path().join("copilot");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, sys

FAIL_FLAG = {flag_file:?}
RESUMED_FILE = {resumed_file:?}

def send(obj):
    data = json.dumps(obj).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(data)}}\r\n\r\n".encode("ascii") + data)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        line = line.strip()
        if not line:
            break
        if line.lower().startswith(b"content-length:"):
            length = int(line.split(b":", 1)[1].strip())
    if length is None:
        continue
    body = sys.stdin.buffer.read(length)
    if len(body) < length:
        sys.exit(0)
    msg = json.loads(body.decode("utf-8"))
    if "id" not in msg:
        continue
    req_id = msg["id"]
    method = msg.get("method", "")
    if method == "connect":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"version": "1.0.124"}}}})
    elif method == "models.listTokenPriceUnits":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"units": {{}}}}}})
    elif method == "models.list":
        if os.path.exists(FAIL_FLAG):
            send({{"jsonrpc": "2.0", "id": req_id, "error": {{"code": -32603, "message": "network error: ETIMEDOUT"}}}})
        else:
            send({{
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {{
                    "models": [{{
                        "id": "gpt-5.6-sol",
                        "name": "GPT-5.6 Sol",
                        "isDefault": True,
                        "supportedReasoningEfforts": ["medium", "high"],
                        "defaultReasoningEffort": "medium",
                    }}]
                }},
            }})
    elif method == "user.settings.get":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"settings": {{}}}}}})
    elif method == "commands.list":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"commands": []}}}})
    elif method == "skills.discover":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"skills": []}}}})
    elif method == "session.resume":
        with open(RESUMED_FILE, "w") as f:
            f.write(msg.get("params", {{}}).get("sessionId", ""))
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"sessionId": "saved-cop-1"}}}})
    elif method == "session.model.getCurrent":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"modelId": "gpt-5.6-sol", "reasoningEffort": "high"}}}})
    elif method == "session.getMessages":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"events": []}}}})
    elif method == "session.usage.getMetrics":
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{}}}})
    elif method == "session.send":
        sid = msg.get("params", {{}}).get("sessionId", "saved-cop-1")
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{"messageId": "m1"}}}})
        send({{
            "jsonrpc": "2.0",
            "method": "session.event",
            "params": {{
                "sessionId": sid,
                "event": {{"id": "e1", "type": "assistant.message", "data": {{"content": "resumed ok"}}}},
            }},
        }})
        send({{
            "jsonrpc": "2.0",
            "method": "session.event",
            "params": {{
                "sessionId": sid,
                "event": {{"id": "e2", "type": "session.idle", "data": {{"aborted": False, "mode": "interactive"}}}},
            }},
        }})
    else:
        send({{"jsonrpc": "2.0", "id": req_id, "result": {{}}}})
"#
    );
    std::fs::write(&fake_copilot, script).unwrap();
    ide_core::script::make_executable(&fake_copilot);
    std::fs::write(
        agents_dir.join("copilot.toml"),
        format!(
            "name = \"GitHub Copilot\"\ndriver = \"copilot\"\ncommand = {:?}\nargs = [\"--headless\", \"--no-auto-update\", \"--stdio\"]\n",
            fake_copilot.to_string_lossy()
        ),
    )
    .unwrap();
    plant_copilot_session(tmp.path(), "saved-cop-1");

    struct ShutdownOnDrop<'a>(&'a AgentManager);
    impl Drop for ShutdownOnDrop<'_> {
        fn drop(&mut self) {
            self.0.shutdown();
        }
    }

    let make_paths = || AgentPaths {
        project_root: tmp.path().to_path_buf(),
        store_dir: tmp.path().join("store"),
        worktrees_dir: tmp.path().join("worktrees"),
        models_file: tmp.path().join("models.json"),
        cli_dir: tmp.path().join("agent-cli"),
        custom_agents_dir: Some(agents_dir.clone()),
        home_dir: Some(tmp.path().to_path_buf()),
        env_secrets: None,
        catalogs: Arc::default(),
    };

    // 1. Initial discovery populates and persists `models.json`.
    let mgr1 = AgentManager::new(make_paths(), tokio::runtime::Handle::current());
    let _g1 = ShutdownOnDrop(&mgr1);
    mgr1.commands("copilot", None).await.unwrap();
    let resolved = mgr1
        .shared
        .spec("copilot")
        .unwrap()
        .resolve_for_launch_with_copilot_env(tmp.path(), provider::prefer_stored_copilot_auth())
        .unwrap()
        .prepare_node(tmp.path())
        .unwrap();
    let cache_key = native::copilot::catalog_cache_key(&resolved);
    assert!(
        mgr1.shared.paths.catalogs.copilot_catalogs().has_entry(&cache_key),
        "discover_once should populate the Copilot catalog cache"
    );
    drop(_g1);

    // 2. Simulate an app restart during a network outage: fresh `AgentCatalogs` (empty in-memory
    //    cache) and `models.list` fails, so resume must cold-start from persisted `models.json`.
    std::fs::write(&flag_file, "1").unwrap();

    let mgr2 = AgentManager::new(make_paths(), tokio::runtime::Handle::current());
    let _g2 = ShutdownOnDrop(&mgr2);
    assert!(!mgr2.shared.paths.catalogs.copilot_catalogs().has_entry(&cache_key));
    let imported = mgr2.import_session("copilot", "saved-cop-1").unwrap();
    // Sending a prompt triggers `open_session` -> `session/load`, exercising cold-start seeding
    // from persisted `models.json` while `models.list` fails with ETIMEDOUT.
    mgr2.prompt(&imported.id, text("continue"), true).await.unwrap();
    wait_for(&mgr2, &imported.id, AgentStatus::Ready).await;
    assert_eq!(std::fs::read_to_string(&resumed_file).unwrap(), "saved-cop-1");
    assert!(
        mgr2.shared.paths.catalogs.copilot_catalogs().has_entry(&cache_key),
        "cold-start resume should seed the Copilot catalog cache from persisted models.json"
    );
    let task = mgr2.task(&imported.id).unwrap();
    let state = task.state.lock();
    assert_eq!(
        state.task.config.iter().find(|o| o.id == "model").and_then(|o| o.current.as_deref()),
        Some("gpt-5.6-sol")
    );
    assert_eq!(state.task.error, None);
    drop(state);
}
