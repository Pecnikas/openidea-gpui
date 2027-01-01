use super::{Client, request, until};
use crate::native::codex::attach;
use crate::native::codex::tests::rollback::shown_tasks;
use ide_jsonrpc::{Framing, Handler, Peer, codes};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

/// A codex whose background terminals listings come from `pages` (an empty list after
/// them); `None` answers like a codex without the method.
pub(super) struct TerminalServer {
    pages: Mutex<VecDeque<Value>>,
    supported: bool,
    pub(super) calls: Mutex<Vec<(String, Value)>>,
}

impl TerminalServer {
    pub(super) fn new(pages: Vec<Value>, supported: bool) -> Arc<Self> {
        Arc::new(Self { pages: Mutex::new(pages.into()), supported, calls: Mutex::default() })
    }

    fn calls_of(&self, method: &str) -> Vec<Value> {
        self.calls.lock().iter().filter(|(m, _)| m == method).map(|(_, p)| p.clone()).collect()
    }
}

impl Handler for TerminalServer {
    fn on_notification(&self, _: &str, _: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        self.calls.lock().push((method.to_owned(), params));
        match method {
            "initialize" => Ok(json!({})),
            "model/list" => Ok(json!({"data": []})),
            "config/read" => Ok(json!({"layers": []})),
            "thread/start" => Ok(json!({"thread": {"id": "s", "turns": []}, "cwd": "/w"})),
            "skills/list" => Ok(json!({"data": []})),
            "turn/interrupt" => Ok(json!({})),
            "thread/unsubscribe" => Ok(json!({})),
            m if m.starts_with("thread/backgroundTerminals/") && !self.supported => {
                Err((codes::INVALID_REQUEST, format!("Invalid request: unknown variant `{m}`")))
            }
            "thread/backgroundTerminals/list" => {
                Ok(self.pages.lock().pop_front().unwrap_or_else(|| json!({"data": [], "nextCursor": null})))
            }
            "thread/backgroundTerminals/terminate" => Ok(json!({"terminated": true})),
            "thread/backgroundTerminals/clean" => Ok(json!({})),
            _ => Err((codes::METHOD_NOT_FOUND, method.to_owned())),
        }
    }
}

fn terminal(process: &str, command: &str) -> Value {
    json!({"itemId": format!("item-{process}"), "processId": process, "command": command, "cwd": "/w", "osPid": 4242})
}

/// A session over a codex playing `server`; the codex peer and the ACP peer.
pub(super) async fn terminal_session(server: Arc<dyn Handler>, client: Arc<Client>) -> (Peer, Peer) {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(theirs);
    let native = Peer::connect_framed(read, write, server, Framing::Lines);
    let acp = attach(client, |events| {
        let (read, write) = tokio::io::split(ours);
        Ok(Peer::connect_framed(read, write, events, Framing::Lines))
    })
    .unwrap();
    let init = request(&acp, "initialize", json!({})).await.unwrap();
    assert_eq!(init["agentCapabilities"]["_meta"]["openidea"]["backgroundTasks"], true);
    request(&acp, "session/new", json!({"cwd": "/w", "mcpServers": []})).await.unwrap();
    (native, acp)
}

#[tokio::test(flavor = "multi_thread")]
async fn an_autonomous_codex_turn_is_running_and_stoppable() {
    let server = TerminalServer::new(Vec::new(), true);
    let client = Arc::new(Client::default());
    let (native, acp) = terminal_session(server.clone(), client.clone()).await;
    native.notify("turn/started", json!({"threadId": "s", "turn": {"id": "t1"}})).unwrap();
    until("the autonomous turn to start", || {
        client
            .of("s")
            .iter()
            .any(|u| u["sessionUpdate"] == crate::acp::openidea::SESSION_STATE_UPDATE && u["state"] == "running")
    })
    .await;
    acp.notify("session/cancel", json!({"sessionId": "s"})).unwrap();
    until("an interrupt for the autonomous turn", || {
        server.calls_of("turn/interrupt") == [json!({"threadId": "s", "turnId": "t1"})]
    })
    .await;
    native.notify("turn/completed", json!({"threadId": "s", "turn": {"id": "t1", "status": "interrupted"}})).unwrap();
    until("the autonomous turn to end", || {
        client
            .of("s")
            .iter()
            .any(|u| u["sessionUpdate"] == crate::acp::openidea::SESSION_STATE_UPDATE && u["state"] == "idle")
    })
    .await;
    acp.kill();
    native.kill();
}

#[tokio::test(flavor = "multi_thread")]
async fn background_terminals_outlive_their_turn_as_background_tasks_until_they_end() {
    let running = json!({"data": [terminal("p1", "/bin/zsh -lc 'sleep 600; echo done'")], "nextCursor": null});
    let server = TerminalServer::new(vec![running.clone(), running.clone(), running], true);
    let client = Arc::new(Client::default());
    let (native, acp) = terminal_session(server.clone(), client.clone()).await;
    native.notify("turn/completed", json!({"threadId": "s", "turn": {"id": "t1", "status": "interrupted"}})).unwrap();
    until("the terminal to end", || shown_tasks(&client).len() == 2).await;
    assert_eq!(
        shown_tasks(&client),
        [json!([{"task_id": "p1", "task_type": "local_bash", "description": "sleep 600; echo done"}]), json!([])]
    );
    let listed = server.calls_of("thread/backgroundTerminals/list").len();
    assert!(listed >= 4, "listed until none ran, got {listed}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.calls_of("thread/backgroundTerminals/list").len(), listed, "stops listing once none runs");
    acp.kill();
    native.kill();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_background_terminal_stops_on_request_and_all_stop_with_the_connection() {
    let running = json!({"data": [terminal("p1", "cargo nextest run")], "nextCursor": null});
    let server = TerminalServer::new(vec![running; 1000], true);
    let client = Arc::new(Client::default());
    let (native, acp) = terminal_session(server.clone(), client.clone()).await;
    native.notify("turn/completed", json!({"threadId": "s", "turn": {"id": "t1", "status": "interrupted"}})).unwrap();
    until("the terminal to show", || !shown_tasks(&client).is_empty()).await;
    request(&acp, "_openidea/stop_task", json!({"sessionId": "s", "taskId": "p1"})).await.unwrap();
    assert_eq!(server.calls_of("thread/backgroundTerminals/terminate"), [json!({"threadId": "s", "processId": "p1"})]);
    assert!(server.calls_of("thread/backgroundTerminals/clean").is_empty());
    acp.kill();
    until("the terminals to be cleaned", || !server.calls_of("thread/backgroundTerminals/clean").is_empty()).await;
    assert_eq!(server.calls_of("thread/backgroundTerminals/clean"), [json!({"threadId": "s"})]);
    native.kill();
}

#[tokio::test(flavor = "multi_thread")]
async fn closing_a_session_stops_its_background_terminals() {
    let server = TerminalServer::new(Vec::new(), true);
    let client = Arc::new(Client::default());
    let (native, acp) = terminal_session(server.clone(), client).await;
    request(&acp, "session/close", json!({"sessionId": "s"})).await.unwrap();
    let calls: Vec<String> = server.calls.lock().iter().map(|(m, _)| m.clone()).collect();
    let clean = calls.iter().position(|m| m == "thread/backgroundTerminals/clean").expect("cleaned");
    let unsubscribe = calls.iter().position(|m| m == "thread/unsubscribe").expect("unsubscribed");
    assert!(clean < unsubscribe);
    acp.kill();
    native.kill();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_codex_without_background_terminals_reports_none() {
    let server = TerminalServer::new(Vec::new(), false);
    let client = Arc::new(Client::default());
    let (native, acp) = terminal_session(server.clone(), client.clone()).await;
    native.notify("turn/completed", json!({"threadId": "s", "turn": {"id": "t1", "status": "interrupted"}})).unwrap();
    until("the listing", || !server.calls_of("thread/backgroundTerminals/list").is_empty()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.calls_of("thread/backgroundTerminals/list").len(), 1);
    assert!(shown_tasks(&client).is_empty());
    assert!(request(&acp, "_openidea/stop_task", json!({"sessionId": "s", "taskId": "p1"})).await.is_err());
    acp.kill();
    native.kill();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_command_left_running_by_a_completed_turn_is_not_a_failure() {
    for (status, settled) in [("completed", true), ("interrupted", false)] {
        let server = TerminalServer::new(Vec::new(), true);
        let client = Arc::new(Client::default());
        let (native, acp) = terminal_session(server, client.clone()).await;
        let item = json!({"type": "commandExecution", "id": "call_1", "command": "/bin/zsh -lc 'sleep 240'",
            "cwd": "/w", "status": "inProgress", "commandActions": []});
        native.notify("item/started", json!({"threadId": "s", "turnId": "t1", "item": item})).unwrap();
        native.notify("turn/completed", json!({"threadId": "s", "turn": {"id": "t1", "status": status}})).unwrap();
        until("the command card", || client.of("s").iter().any(|u| u["sessionUpdate"] == "tool_call")).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        let updates: Vec<Value> = client
            .of("s")
            .into_iter()
            .filter(|u| u["sessionUpdate"] == "tool_call_update" && u["toolCallId"] == "call_1")
            .collect();
        let expected = if settled {
            vec![json!({"sessionUpdate": "tool_call_update", "toolCallId": "call_1", "status": "completed"})]
        } else {
            Vec::new()
        };
        assert_eq!(updates, expected, "turn {status}");
        acp.kill();
        native.kill();
    }
}
