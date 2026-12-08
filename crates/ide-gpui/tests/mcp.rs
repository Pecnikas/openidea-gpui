//! The IDE's MCP server from a real HTTP client: a tool that changes something asks in the window first; Deny sends
//! the client an error, Allow runs the tool, and switching the server off closes it.

mod common;

use common::rig_with;
use gpui_kit::{Modifiers, TestAppContext};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

fn click(rig: &mut common::Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

/// Posts one JSON-RPC message with curl; the answer (or curl's failure) arrives on the returned channel.
fn post(url: &str, token: &str, body: String) -> mpsc::Receiver<Result<String, String>> {
    let (tx, rx) = mpsc::channel();
    let (url, auth) = (url.to_owned(), format!("Authorization: Bearer {token}"));
    std::thread::spawn(move || {
        let out = Command::new("curl")
            .args(["-sS", "--max-time", "60", "-X", "POST", "-H", "Content-Type: application/json"])
            .args(["-H", "Accept: application/json", "-H", &auth, "--data", &body, &url])
            .output()
            .expect("curl runs");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        tx.send(if out.status.success() { Ok(text) } else { Err(String::from_utf8_lossy(&out.stderr).into_owned()) })
            .ok();
    });
    rx
}

fn call_tool(url: &str, token: &str, id: u32) -> mpsc::Receiver<Result<String, String>> {
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": "http_run_request", "arguments": { "path": "api.http", "index": 0 } },
    });
    post(url, token, body.to_string())
}

fn wait(rig: &mut common::Rig, rx: &mpsc::Receiver<Result<String, String>>) -> Result<String, String> {
    for _ in 0..12_000 {
        if let Ok(answer) = rx.try_recv() {
            return answer;
        }
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no answer from the MCP server");
}

fn confirm_open(rig: &mut common::Rig) -> bool {
    rig.ws.read_with(&rig.cx, |w, _| w.mcp_confirm().is_some())
}

#[gpui_kit::test]
fn a_tool_call_asks_first_deny_fails_it_allow_runs_it_and_off_disconnects(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("api.http", b"GET http://127.0.0.1:9/nothing\n")]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_mcp_server(cx)));
    let host = backend.host.clone();
    let window = backend.window.clone();
    let mut status = None;
    rig.until("the server", |_| {
        status =
            ide_host::mcp::service::mcp_server_status(&host, &window).ok().filter(|s| s.running && s.url.is_some());
        status.is_some()
    });
    let status = status.unwrap();
    let (url, token) = (status.url.unwrap(), status.token.unwrap());
    assert!(ide_gpui::mcp::is_on());

    // Deny: the dialog shows the request and the client gets an error.
    let answer = call_tool(&url, &token, 1);
    let ws = rig.ws.clone();
    rig.until("the confirmation", |cx| ws.read_with(cx, |w, _| w.mcp_confirm().is_some()));
    let shown = rig.ws.read_with(&rig.cx, |w, cx| w.mcp_confirm().map(|c| c.read(cx).tool.clone()));
    assert_eq!(shown.as_deref(), Some("http_run_request"));
    click(&mut rig, "mcp-deny");
    assert!(!confirm_open(&mut rig));
    let denied = wait(&mut rig, &answer).expect("an answer");
    assert!(denied.contains("denied"), "{denied}");

    // Allow: the tool runs (the request itself fails to connect, which the result reports).
    let answer = call_tool(&url, &token, 2);
    let ws = rig.ws.clone();
    rig.until("the second confirmation", |cx| ws.read_with(cx, |w, _| w.mcp_confirm().is_some()));
    click(&mut rig, "mcp-allow");
    let allowed = wait(&mut rig, &answer).expect("an answer");
    assert!(!allowed.contains("denied"), "{allowed}");
    assert!(allowed.contains("\"result\""), "{allowed}");

    // Off: the server stops and the client cannot connect.
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_mcp_server(cx)));
    rig.until("the server to stop", |_| {
        ide_host::mcp::service::mcp_server_status(&host, &window).is_ok_and(|s| !s.running)
    });
    assert!(!ide_gpui::mcp::is_on());
    let refused = wait(&mut rig, &call_tool(&url, &token, 3));
    assert!(refused.is_err(), "{refused:?}");
}
