use super::models;
use crate::native::codex::CodexShim;
#[cfg(unix)]
use crate::native::codex::discover::discover;
use crate::native::codex::discover::list_models;
#[cfg(unix)]
use crate::native::codex::translate::{EFFORT, MODE, SERVICE_TIER};
use crate::native::codex::translate::{Mode, Settings, config_as_thread_result};
#[cfg(unix)]
use crate::providers::provider::ProviderSpec;
use ide_jsonrpc::{Framing, Handler, Peer};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
#[cfg(unix)]
use std::time::Duration;

struct ModelPages {
    pages: Mutex<VecDeque<Result<Value, (i64, String)>>>,
    cursors: Mutex<Vec<Value>>,
}

impl Handler for ModelPages {
    fn on_notification(&self, _: &str, _: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        assert_eq!(method, "model/list", "listing models must never start a thread or turn");
        self.cursors.lock().push(params["cursor"].clone());
        self.pages.lock().pop_front().expect("another expected page")
    }
}

fn model_peer(pages: Arc<ModelPages>) -> (Peer, Peer) {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(theirs);
    let server = Peer::connect_framed(read, write, pages, Framing::Lines);
    let (read, write) = tokio::io::split(ours);
    (Peer::connect_framed(read, write, Arc::new(ide_jsonrpc::NoopHandler), Framing::Lines), server)
}

#[tokio::test]
async fn model_pagination_failure_does_not_cache_an_incomplete_catalog() {
    let first = json!({ "data": [{ "id": "first" }], "nextCursor": "next" });
    let pages = Arc::new(ModelPages {
        pages: Mutex::new(VecDeque::from([
            Ok(first.clone()),
            Err((-32000, "authentication expired".into())),
            Ok(first),
            Ok(json!({ "data": [{ "id": "second" }], "nextCursor": null })),
        ])),
        cursors: Mutex::default(),
    });
    let (peer, server) = model_peer(pages.clone());
    let shim = CodexShim {
        runtime: tokio::runtime::Handle::current(),
        codex: OnceLock::from(peer.clone()),
        client: OnceLock::new(),
        state: Mutex::default(),
        models: tokio::sync::Mutex::new(None),
        skills: tokio::sync::Mutex::new(()),
    };
    assert_eq!(shim.models().await.unwrap_err().message, "authentication expired");
    let models = shim.models().await.unwrap();
    assert_eq!(models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    assert_eq!(shim.models().await.unwrap().len(), 2);
    assert_eq!(*pages.cursors.lock(), [Value::Null, json!("next"), Value::Null, json!("next")]);
    peer.kill();
    server.kill();
}

#[tokio::test]
async fn repeated_or_invalid_model_cursors_and_malformed_pages_are_failures() {
    for pages in [
        vec![json!({ "data": [], "nextCursor": "a" }), json!({ "data": [], "nextCursor": "a" })],
        vec![
            json!({ "data": [], "nextCursor": "a" }),
            json!({ "data": [], "nextCursor": "b" }),
            json!({ "data": [], "nextCursor": "a" }),
        ],
        vec![json!({ "data": [], "nextCursor": 7 })],
        vec![json!({ "nextCursor": null })],
        vec![json!({ "data": [{}], "nextCursor": null })],
    ] {
        let pages =
            Arc::new(ModelPages { pages: Mutex::new(pages.into_iter().map(Ok).collect()), cursors: Mutex::default() });
        let (peer, server) = model_peer(pages);
        assert!(list_models(&peer).await.is_err());
        peer.kill();
        server.kill();
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn native_discovery_only_initializes_and_pages_models_then_stops_the_process() {
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("fake-codex");
    std::fs::write(
        &script,
        r#"#!/usr/bin/env python3
import json, os, pathlib, sys
pathlib.Path('pid').write_text(str(os.getpid()))
for line in sys.stdin:
    request = json.loads(line)
    with pathlib.Path('requests').open('a') as f:
        f.write(json.dumps(request) + '\n')
    method = request['method']
    if method == 'initialized':
        continue
    if method == 'initialize':
        result = {}
    elif method == 'config/read':
        result = {'config': {'model': 'one', 'model_reasoning_effort': 'high',
            'approval_policy': 'never', 'sandbox_mode': 'danger-full-access'}}
    elif method == 'model/list':
        cursor = request['params']['cursor']
        model = 'one' if cursor is None else 'two'
        result = {'data': [{'id': model, 'isDefault': cursor is None,
            'defaultReasoningEffort': 'low',
            'supportedReasoningEfforts': [{'reasoningEffort': 'low'}, {'reasoningEffort': 'high'}],
            'serviceTiers': [{'id': 'fast', 'name': 'Fast', 'description': ''}] if cursor is None else []}],
            'nextCursor': 'second-page' if cursor is None else None}
    else:
        raise RuntimeError('must not create a thread or prompt: ' + method)
    print(json.dumps({'jsonrpc': '2.0', 'id': request['id'], 'result': result}), flush=True)
"#,
    )
    .unwrap();
    ide_core::script::make_executable(&script);
    let spec = ProviderSpec {
        id: "codex".into(),
        name: "Codex".into(),
        driver: crate::providers::provider::Driver::Codex,
        command: script.to_string_lossy().into_owned(),
        managed_cli: None,
        args: Vec::new(),
        additional_args_len: 0,
        service: None,
        env: Vec::new(),
        login_hint: String::new(),
        source: crate::AgentSource::Builtin,
        base: None,
    };
    let found = discover(spec, tmp.path().to_path_buf()).await.unwrap();
    let models: Vec<_> = found
        .config
        .iter()
        .filter(|o| o.category.as_deref() == Some("model"))
        .flat_map(|o| o.values.iter().map(|v| v.value.as_str()))
        .collect();
    assert_eq!(models, ["one", "two"]);
    assert_eq!(found.levels.keys().map(String::as_str).collect::<Vec<_>>(), ["one", "two"]);
    // The configured values, not the catalog defaults: the user's model and effort, and
    // the mode its approval/sandbox config spells.
    let current = |id: &str| {
        found
            .config
            .iter()
            .find(|o| o.id == id)
            .unwrap_or_else(|| panic!("no {id} option"))
            .current
            .clone()
            .unwrap_or_default()
    };
    assert_eq!(current("model"), "one");
    assert_eq!(current(EFFORT), "high");
    assert_eq!(current(MODE), "full-access");
    assert!(found.config.iter().any(|o| o.id == SERVICE_TIER));
    assert!(found.levels["one"].iter().any(|o| o.id == SERVICE_TIER));
    assert!(found.levels["two"].iter().all(|o| o.id != SERVICE_TIER));
    let requests = std::fs::read_to_string(tmp.path().join("requests")).unwrap();
    let requests: Vec<Value> = requests.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    assert_eq!(
        requests.iter().map(|r| r["method"].as_str().unwrap()).collect::<Vec<_>>(),
        ["initialize", "initialized", "model/list", "model/list", "config/read"]
    );
    assert_eq!(requests[2]["params"]["cursor"], Value::Null);
    assert_eq!(requests[3]["params"]["cursor"], "second-page");
    assert_eq!(requests[4]["params"]["cwd"], tmp.path().to_string_lossy().into_owned());
    let pid = std::fs::read_to_string(tmp.path().join("pid")).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let alive = std::process::Command::new("kill").args(["-0", pid.trim()]).output().unwrap().status.success();
            if !alive {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("discovery must kill and reap its child");
}

#[test]
fn configured_values_fill_the_discovery_defaults() {
    let models = models();
    let read = |config: Value| Settings::of(&config_as_thread_result(&config), &models);

    let s = read(json!({
        "model": "big", "model_reasoning_effort": "xhigh",
        "approval_policy": "never", "sandbox_mode": "danger-full-access",
    }));
    assert_eq!(s.model, "big");
    assert_eq!(s.effort.as_deref(), Some("xhigh"));
    assert_eq!(s.mode, Mode::FullAccess);
    assert_eq!(s.service_tier, None);
    let s = read(json!({"service_tier": "priority"}));
    assert_eq!(s.service_tier.as_deref(), Some("priority"));

    // A model the catalog doesn't list stays verbatim, keeping its configured effort.
    let s = read(json!({"model": "custom-sol", "model_reasoning_effort": "xhigh"}));
    assert_eq!(s.model, "custom-sol");
    assert_eq!(s.effort.as_deref(), Some("xhigh"));

    // The IDE's model service overrides; an unsupported effort goes back to the default.
    let mut result = config_as_thread_result(&json!({"model": "custom-sol", "model_reasoning_effort": "max"}));
    result["model"] = json!("big");
    let s = Settings::of(&result, &models);
    assert_eq!(s.model, "big");
    assert_eq!(s.effort.as_deref(), Some("low"));

    // Nulls and empty strings mean unset: the catalog defaults stand, unreported reviewer.
    let s = read(json!({
        "model": null, "model_reasoning_effort": null, "service_tier": null,
        "approval_policy": null, "sandbox_mode": null, "approvals_reviewer": null,
    }));
    assert_eq!(s.model, "big");
    assert_eq!(s.effort.as_deref(), Some("low"));
    assert_eq!(s.mode, Mode::Auto);
    assert_eq!(s.service_tier, None);
}
