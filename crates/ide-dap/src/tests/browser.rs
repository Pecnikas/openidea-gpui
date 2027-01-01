use super::{CustomReply, FakeLauncher, Harness, Script, config, harness, recording_owner};
use crate::adapter::{AdapterLauncher, AdapterSpec, LaunchFuture};
use crate::manager::DebugManager;
use crate::manager::start::child_name;
use crate::model::LaunchConfig;
use crate::tests::breakpoints::requests;
use ide_core::DebugSessionId;
use ide_core::event::DebugEvent;
use ide_language::LanguageRegistry;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

fn js_config(launch_type: &str) -> LaunchConfig {
    LaunchConfig {
        adapter: "js-debug".into(),
        program: None,
        args: Vec::new(),
        extra_json: Some(format!(r#"{{"type": "{launch_type}"}}"#)),
        ..config()
    }
}

/// The session the adapter started under `parent`.
async fn child_of(h: &Harness, parent: DebugSessionId) -> DebugSessionId {
    for _ in 0..200 {
        if let Some(child) = h.manager.sessions(Some("main")).into_iter().find(|s| s.parent == Some(parent)) {
            return child.id;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("no child session of {parent:?}");
}

/// debugpy's subprocess (`subProcess: true`): an `attach` whose `connect` is the running adapter's
/// client listener, so the child session connects there instead of starting another adapter.
#[tokio::test]
async fn a_debugpy_subprocess_connects_to_the_running_adapter() {
    /// Each launch's reused port and remote host.
    type Launches = Arc<Mutex<Vec<(Option<u16>, Option<String>)>>>;
    struct CaptureLauncher {
        inner: FakeLauncher,
        launches: Launches,
    }
    impl AdapterLauncher for CaptureLauncher {
        fn launch(&self, spec: AdapterSpec, reuse: Option<u16>) -> LaunchFuture {
            self.launches.lock().push((reuse, spec.server_host.clone()));
            self.inner.launch(spec, reuse)
        }
    }
    let child = |host: &str| {
        json!({"request": "attach", "configuration": {"name": "Subprocess 42", "isChild": true, "subProcessId": 42,
            "connect": {"host": host, "port": 51234}}})
    };
    for (host, server_host) in [("127.0.0.1", None), ("10.0.0.5", Some("10.0.0.5".to_owned()))] {
        let launches: Launches = Arc::default();
        let script = Script { start_debugging: true, child_request: Some(child(host)), ..Script::default() };
        let launcher =
            CaptureLauncher { inner: FakeLauncher { log: Arc::default(), script }, launches: launches.clone() };
        let manager =
            DebugManager::with_launcher(Arc::new(LanguageRegistry::from_configs(Vec::new())), Arc::new(launcher));
        let (owner, _) = recording_owner("main");
        let parent = manager.start(config(), owner).await.unwrap();
        for _ in 0..200 {
            if launches.lock().len() == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(*launches.lock(), [(None, None), (Some(51234), server_host)], "{host}");
        manager.stop(parent).await.unwrap();
    }
}

#[tokio::test]
async fn a_browser_page_session_has_the_page_capability() {
    let h = harness(Script { start_debugging: true, ..Script::default() });
    let browser = h.start(js_config("pwa-chrome")).await.unwrap();
    let page = h.manager.capabilities(child_of(&h, browser).await).unwrap();
    assert!(page.js_page && page.live_evaluate);
    assert!(!h.manager.capabilities(browser).unwrap().js_page, "the launch itself is not a page");

    let node = h.start(js_config("pwa-node")).await.unwrap();
    let process = h.manager.capabilities(child_of(&h, node).await).unwrap();
    assert!(!process.js_page && process.live_evaluate);

    let python = h.start(config()).await.unwrap();
    let script = h.manager.capabilities(child_of(&h, python).await).unwrap();
    assert!(!script.js_page && !script.live_evaluate);
}

#[tokio::test]
async fn custom_breakpoints_are_sent_to_a_page_and_refused_elsewhere() {
    let h = harness(Script { start_debugging: true, accept: &["setCustomBreakpoints"], ..Script::default() });
    let browser = h.start(js_config("pwa-chrome")).await.unwrap();
    let page = child_of(&h, browser).await;
    h.manager.js_set_custom_breakpoints(page, vec!["listener:click".into()], vec!["api/".into()]).await.unwrap();
    assert_eq!(requests(&h, "setCustomBreakpoints"), [json!({"ids": ["listener:click"], "xhr": ["api/"]})]);

    let not_a_page = h.manager.js_set_custom_breakpoints(browser, Vec::new(), Vec::new()).await.unwrap_err();
    assert_eq!(not_a_page.kind, ide_core::error::ErrorKind::Unavailable);

    // A js-debug build without the request.
    let old = harness(Script { start_debugging: true, ..Script::default() });
    let browser = old.start(js_config("pwa-chrome")).await.unwrap();
    let page = child_of(&old, browser).await;
    let refused = old.manager.js_set_custom_breakpoints(page, Vec::new(), Vec::new()).await.unwrap_err();
    assert_eq!(refused.kind, ide_core::error::ErrorKind::Unavailable);
}

/// js-debug answers a request of its own that reaches a page after `configurationDone` and
/// before the page's `launch` is answered, and then does nothing with it.
#[tokio::test]
async fn a_page_gets_its_requests_once_its_session_has_started() {
    let h = harness(Script {
        start_debugging: true,
        accept: &["setCustomBreakpoints"],
        child_launch_delay: Duration::from_millis(150),
        ..Script::default()
    });
    let browser = h.start(js_config("pwa-chrome")).await.unwrap();
    let page = child_of(&h, browser).await;
    // Past the page's `configurationDone`, with its `launch` still unanswered.
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.manager.js_set_custom_breakpoints(page, vec!["listener:click".into()], Vec::new()).await.unwrap();
    assert_eq!(requests(&h, "setCustomBreakpoints"), [json!({"ids": ["listener:click"], "xhr": []})]);
    let dropped = h.log.lock().iter().filter(|m| m["type"] == "dropped").count();
    assert_eq!(dropped, 0, "the request reached the page before it took requests");
}

/// js-debug's network requests: `enableNetworking` is followed by one mirrored browser event.
fn network_adapter(msg: &Value) -> Option<CustomReply> {
    match msg["command"].as_str()? {
        "enableNetworking" => Some((
            json!({}),
            vec![(
                "networkEvent",
                json!({ "event": "requestWillBeSent", "data": {
                    "requestId": "7", "timestamp": 1.5, "type": "Fetch",
                    "request": { "method": "GET", "url": "http://localhost:5173/api/items", "headers": {} }
                } }),
            )],
        )),
        "networkCall" => Some((json!({ "body": "é".repeat(600_000), "base64Encoded": false }), Vec::new())),
        _ => None,
    }
}

#[tokio::test]
async fn a_page_reports_its_requests_and_their_bodies() {
    let h = harness(Script {
        start_debugging: true,
        custom: Some(network_adapter),
        child_launch_delay: Duration::from_millis(100),
        ..Script::default()
    });
    let browser = h.start(js_config("pwa-chrome")).await.unwrap();
    let page = child_of(&h, browser).await;

    // Recording is asked for by the session itself, as soon as js-debug takes the request:
    // once it has answered the page's `launch` (before that, the request is never answered).
    let DebugEvent::JsNetwork { event } = h.wait_event(|e| matches!(e, DebugEvent::JsNetwork { .. })).await else {
        unreachable!()
    };
    assert_eq!(
        requests(&h, "enableNetworking"),
        [json!({ "mirrorEvents": ["requestWillBeSent", "responseReceived", "loadingFinished", "loadingFailed"] })]
    );
    let dropped = h.log.lock().iter().filter(|m| m["type"] == "dropped").count();
    assert_eq!(dropped, 0, "recording was asked for before the page took requests");
    assert_eq!((event.request_id.as_str(), event.timestamp_ms), ("7", 1500));
    assert_eq!(event.url.as_deref(), Some("http://localhost:5173/api/items"));

    let body = h.manager.js_response_body(page, "7".into()).await.unwrap();
    assert_eq!(requests(&h, "networkCall"), [json!({ "method": "getResponseBody", "params": { "requestId": "7" } })]);
    // 1.2 MB of two-byte characters: cut at the limit, on a character.
    assert!(body.truncated && !body.base64_encoded);
    assert_eq!(body.body.len(), 1_048_576);
    assert!(body.body.chars().all(|c| c == 'é'));

    assert_eq!(
        h.manager.js_response_body(browser, "7".into()).await.unwrap_err().kind,
        ide_core::error::ErrorKind::Unavailable
    );

    // A Node.js program is not a page: nothing is asked of it.
    let node = h.start(js_config("pwa-node")).await.unwrap();
    child_of(&h, node).await;
    h.wait_event(|e| matches!(e, DebugEvent::Stopped { .. })).await;
    assert_eq!(requests(&h, "enableNetworking").len(), 1);
}

#[tokio::test]
async fn a_page_whose_requests_the_adapter_does_not_report_says_so() {
    // A js-debug build without `enableNetworking`.
    let h = harness(Script { start_debugging: true, ..Script::default() });
    let browser = h.start(js_config("pwa-chrome")).await.unwrap();
    child_of(&h, browser).await;
    h.wait_event(|e| matches!(e, DebugEvent::JsNetworkUnavailable)).await;
}

/// Where the fake adapter says its CDP proxy listens (`requestCDPProxy`).
static CDP_PROXY_PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

fn proxy_adapter(msg: &Value) -> Option<CustomReply> {
    let port = CDP_PROXY_PORT.load(std::sync::atomic::Ordering::Relaxed);
    (msg["command"] == "requestCDPProxy")
        .then(|| (json!({ "host": "127.0.0.1", "port": port, "path": "/session" }), Vec::new()))
}

#[tokio::test]
async fn response_overrides_reach_the_page_through_the_adapters_proxy() {
    use crate::adapter::js_cdp::tests::{next, proxy, rule};
    let (url, mut received, _events) = proxy().await;
    let port: u16 = url.trim_start_matches("ws://127.0.0.1:").trim_end_matches("/session").parse().unwrap();
    CDP_PROXY_PORT.store(port, std::sync::atomic::Ordering::Relaxed);

    let h = harness(Script {
        start_debugging: true,
        custom: Some(proxy_adapter),
        child_launch_delay: Duration::from_millis(150),
        ..Script::default()
    });
    let browser = h.start(js_config("pwa-chrome")).await.unwrap();
    let page = child_of(&h, browser).await;

    // Rules that are there as the page starts wait until its session takes requests.
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.manager.js_set_response_overrides(page, vec![rule("api/items", 200, "[]")]).await.unwrap();
    let dropped = h.log.lock().iter().filter(|m| m["type"] == "dropped").count();
    assert_eq!(dropped, 0, "the proxy was asked for before the page took requests");
    assert_eq!(next(&mut received).await.0, "JsDebug.subscribe");
    assert_eq!(
        next(&mut received).await,
        ("Fetch.enable".into(), json!({ "patterns": [{ "urlPattern": "*api/items*", "requestStage": "Request" }] }))
    );
    // Changed rules go over the connection that is open: the proxy is asked for once.
    h.manager.js_set_response_overrides(page, vec![rule("api/users", 200, "[]")]).await.unwrap();
    assert_eq!(next(&mut received).await.1["patterns"][0]["urlPattern"], "*api/users*");
    assert_eq!(requests(&h, "requestCDPProxy").len(), 1);

    h.manager.js_set_response_overrides(page, Vec::new()).await.unwrap();
    assert_eq!(next(&mut received).await.0, "Fetch.disable");
    // A rule switched back on.
    h.manager.js_set_response_overrides(page, vec![rule("api/items", 200, "[]")]).await.unwrap();
    assert_eq!(next(&mut received).await.0, "Fetch.enable");
    assert_eq!(requests(&h, "requestCDPProxy").len(), 1);

    let not_a_page = h.manager.js_set_response_overrides(browser, vec![rule("api", 200, "")]).await.unwrap_err();
    assert_eq!(not_a_page.kind, ide_core::error::ErrorKind::Unavailable);
}

#[tokio::test]
async fn response_overrides_are_unavailable_without_the_adapters_proxy() {
    use crate::adapter::js_cdp::tests::rule;
    let h = harness(Script { start_debugging: true, ..Script::default() });
    let browser = h.start(js_config("pwa-chrome")).await.unwrap();
    let page = child_of(&h, browser).await;
    let refused = h.manager.js_set_response_overrides(page, vec![rule("api", 200, "")]).await.unwrap_err();
    assert_eq!(refused.kind, ide_core::error::ErrorKind::Unavailable);
    // Nothing to switch off is not an error.
    h.manager.js_set_response_overrides(page, Vec::new()).await.unwrap();
}

/// A port nothing listens on, which the fake adapter gives as its CDP proxy.
static DEAD_PROXY_PORT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(0);

fn dead_proxy_adapter(msg: &Value) -> Option<CustomReply> {
    let port = DEAD_PROXY_PORT.load(std::sync::atomic::Ordering::Relaxed);
    (msg["command"] == "requestCDPProxy")
        .then(|| (json!({ "host": "127.0.0.1", "port": port, "path": "/session" }), Vec::new()))
}

#[tokio::test]
async fn response_overrides_that_cannot_reach_the_browser_are_an_error() {
    use crate::adapter::js_cdp::tests::rule;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    DEAD_PROXY_PORT.store(listener.local_addr().unwrap().port(), std::sync::atomic::Ordering::Relaxed);
    drop(listener);

    let h = harness(Script { start_debugging: true, custom: Some(dead_proxy_adapter), ..Script::default() });
    let browser = h.start(js_config("pwa-chrome")).await.unwrap();
    let page = child_of(&h, browser).await;
    let unreachable = h.manager.js_set_response_overrides(page, vec![rule("api", 200, "")]).await.unwrap_err();
    assert_eq!(unreachable.kind, ide_core::error::ErrorKind::Unavailable);
    // The next rules try again instead of going to a connection that never was.
    let again = h.manager.js_set_response_overrides(page, vec![rule("api", 200, "")]).await.unwrap_err();
    assert_eq!(again.kind, ide_core::error::ErrorKind::Unavailable);
    assert_eq!(requests(&h, "requestCDPProxy").len(), 2);
}

/// The file the fake adapter says it records a CPU profile into (`profileStarted`).
static PROFILE_FILE: parking_lot::Mutex<String> = parking_lot::Mutex::new(String::new());

fn profiling_adapter(msg: &Value) -> Option<CustomReply> {
    match msg["command"].as_str()? {
        "startProfile" => {
            Some((json!({}), vec![("profileStarted", json!({ "file": *PROFILE_FILE.lock(), "type": "cpu" }))]))
        }
        "stopProfile" => Some((json!({}), vec![("profilerStateUpdate", json!({ "label": "", "running": false }))])),
        _ => None,
    }
}

#[tokio::test]
async fn a_pages_cpu_profile_is_handed_over_as_a_cpuprofile_file() {
    let recorded = std::env::temp_dir().join(format!("openidea-dap-profile-{}", std::process::id()));
    std::fs::write(&recorded, r#"{"nodes":[],"samples":[]}"#).unwrap();
    *PROFILE_FILE.lock() = recorded.to_string_lossy().into_owned();

    let h = harness(Script { start_debugging: true, custom: Some(profiling_adapter), ..Script::default() });
    let browser = h.start(js_config("pwa-chrome")).await.unwrap();
    let page = child_of(&h, browser).await;

    // Nothing is being recorded yet.
    let idle = h.manager.js_stop_profile(page).await.unwrap_err();
    assert_eq!(idle.kind, ide_core::error::ErrorKind::InvalidInput);

    h.manager.js_start_profile(page).await.unwrap();
    assert_eq!(requests(&h, "startProfile"), [json!({ "type": "cpu" })]);
    let dir = h.manager.js_stop_profile(page).await.unwrap();
    assert_eq!(requests(&h, "stopProfile").len(), 1);
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(files, ["page.cpuprofile"]);
    assert_eq!(std::fs::read_to_string(dir.join("page.cpuprofile")).unwrap(), r#"{"nodes":[],"samples":[]}"#);
    // One recording is handed over once.
    assert_eq!(h.manager.js_stop_profile(page).await.unwrap_err().kind, ide_core::error::ErrorKind::InvalidInput);

    // The adapter's file isn't there when it is asked for (the hand-over above took the first one).
    assert!(!recorded.exists());
    h.manager.js_start_profile(page).await.unwrap();
    assert_eq!(h.manager.js_stop_profile(page).await.unwrap_err().kind, ide_core::error::ErrorKind::Unavailable);

    assert_eq!(h.manager.js_start_profile(browser).await.unwrap_err().kind, ide_core::error::ErrorKind::Unavailable);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_child_session_is_named_by_the_adapter_unless_it_is_a_blank_page() {
    assert_eq!(child_name(&json!({ "name": "server.js [4120]" }), "Server"), "server.js [4120]");
    assert_eq!(child_name(&json!({ "name": "about:blank" }), "Shop in Chrome"), "Shop in Chrome");
    assert_eq!(child_name(&json!({ "name": "" }), "Shop in Chrome"), "Shop in Chrome");
    assert_eq!(child_name(&json!({}), "Shop in Chrome"), "Shop in Chrome");
}
