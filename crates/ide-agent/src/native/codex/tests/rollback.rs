use super::{Client, Scenario, Transcript, load, play, replay, request, result, sent, session_of, until};
use crate::native::codex::attach;
use crate::native::codex::tests::terminals::{TerminalServer, terminal_session};
use ide_jsonrpc::{Framing, Handler, Peer, RpcError};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread")]
async fn resume_replays_history_then_forks_and_rolls_back() {
    let (results, client, frames, meta) = replay(Scenario::Resume).await;
    let thread = meta["thread"].as_str().unwrap();
    assert!(result(&results, "load").as_ref().unwrap()["configOptions"].is_array());
    assert_eq!(client.text(thread, "user_message_chunk"), meta["prompt"].as_str().unwrap());
    let fork = session_of(&results, "fork");
    assert_ne!(fork, thread);
    assert_eq!(result(&results, "rollback").as_ref().unwrap(), &json!({}));
    assert_eq!(sent(&frames, "thread/rollback")[0]["params"], json!({"threadId": thread, "numTurns": 1}));
    assert_eq!(sent(&frames, "thread/unsubscribe")[0]["params"], json!({"threadId": thread}));
}

async fn rollback_replies(turns: u32, replies: Vec<(&str, Value)>) -> (Result<Value, RpcError>, Vec<Value>) {
    let frames = replies
        .into_iter()
        .enumerate()
        .flat_map(|(i, (method, mut reply))| {
            let id = i + 1;
            reply["id"] = json!(id);
            [(true, json!({ "id": id, "method": method })), (false, reply)]
        })
        .collect();
    let transcript = Transcript { meta: Value::Null, frames };
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let acp = attach(Arc::new(Client::default()), |events| {
        let (read, write) = tokio::io::split(ours);
        Ok(Peer::connect_framed(read, write, events, Framing::Lines))
    })
    .unwrap();
    let (read, write) = tokio::io::split(theirs);
    let player = tokio::spawn(async move { play(&transcript, read, write).await });
    let result = request(&acp, "_openidea/rollback", json!({ "sessionId": "s", "turns": turns })).await;
    let (sent, _read, _write) = player.await.unwrap();
    acp.kill();
    (result, sent)
}

fn removed_rollback() -> Value {
    json!({ "error": { "code": -32600, "message": "Invalid request: unknown variant `thread/rollback`, expected one of `thread/revert`, `account/gatewayOAuth/read`, `getAuthStatus`" } })
}

#[tokio::test(flavor = "multi_thread")]
async fn removed_rollback_reverts_before_the_target_turn_across_pages() {
    let (result, frames) = rollback_replies(
        3,
        vec![
            ("thread/rollback", removed_rollback()),
            (
                "thread/turns/list",
                json!({ "result": { "data": [{ "id": "last" }, { "id": "middle" }], "nextCursor": "older" } }),
            ),
            (
                "thread/turns/list",
                json!({ "result": { "data": [{ "id": "edited" }, { "id": "retained" }], "nextCursor": null } }),
            ),
            ("thread/revert", json!({ "result": { "thread": { "id": "s", "turns": [] } } })),
        ],
    )
    .await;
    assert_eq!(result.unwrap(), json!({}));
    let pages = sent(&frames, "thread/turns/list");
    assert_eq!(pages[0]["params"], json!({ "threadId": "s", "sortDirection": "desc", "limit": 3, "cursor": null }));
    assert_eq!(pages[1]["params"]["cursor"], "older");
    assert_eq!(pages[1]["params"]["limit"], 1);
    assert_eq!(sent(&frames, "thread/revert")[0]["params"], json!({ "threadId": "s", "beforeTurnId": "edited" }));
}

#[tokio::test(flavor = "multi_thread")]
async fn method_not_found_reverts_the_latest_turn() {
    let (result, frames) = rollback_replies(
        1,
        vec![
            ("thread/rollback", json!({ "error": { "code": -32601, "message": "Method not found" } })),
            ("thread/turns/list", json!({ "result": { "data": [{ "id": "last" }], "nextCursor": null } })),
            ("thread/revert", json!({ "result": {} })),
        ],
    )
    .await;
    assert_eq!(result.unwrap(), json!({}));
    assert_eq!(sent(&frames, "thread/revert")[0]["params"]["beforeTurnId"], "last");
}

#[tokio::test(flavor = "multi_thread")]
async fn rollback_refusals_are_not_retried_as_revert() {
    let (result, frames) = rollback_replies(
        1,
        vec![("thread/rollback", json!({ "error": { "code": -32600, "message": "a turn is still running" } }))],
    )
    .await;
    assert!(result.unwrap_err().to_string().contains("a turn is still running"));
    assert_eq!(frames.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn incomplete_or_repeated_history_pages_do_not_revert_the_wrong_turn() {
    for next in [Value::Null, json!("older")] {
        let (result, frames) = rollback_replies(
            3,
            vec![
                ("thread/rollback", removed_rollback()),
                ("thread/turns/list", json!({ "result": { "data": [{ "id": "last" }], "nextCursor": "older" } })),
                ("thread/turns/list", json!({ "result": { "data": [], "nextCursor": next } })),
            ],
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("reload the task"));
        assert!(sent(&frames, "thread/revert").is_empty());
    }
}

pub(super) fn rollback_child(session: &str, child: &Value) -> Value {
    json!({"sessionId": session, "turns": 1, "_meta": {"openidea": {"droppedSubagents": [child]}}})
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recorded_rollback_stops_the_subagent_first() {
    let scenario = Scenario::SubagentRollback;
    let (results, _, frames, _) = replay(scenario).await;
    result(&results, "prompt").as_ref().unwrap();
    result(&results, "rollback").as_ref().unwrap();
    let expected = load(scenario.file())
        .frames
        .into_iter()
        .filter(|(out, frame)| *out && frame.get("params").is_some())
        .map(|(_, frame)| (frame["method"].clone(), frame["params"].clone()))
        .collect::<Vec<_>>();
    let actual = &frames[frames.len() - expected.len()..];
    assert_eq!(actual.iter().map(|f| (f["method"].clone(), f["params"].clone())).collect::<Vec<_>>(), expected);
}

struct RollbackServer {
    terminals: Arc<TerminalServer>,
    notify_completion: Mutex<Option<Peer>>,
}

impl Handler for RollbackServer {
    fn on_notification(&self, _: &str, _: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        if method == "thread/rollback" {
            self.terminals.calls.lock().push((method.into(), params));
            return Ok(json!({}));
        }
        let reply = self.terminals.on_request(method, params.clone());
        if method == "turn/interrupt"
            && let Some(peer) = self.notify_completion.lock().as_ref()
        {
            peer.notify(
                "turn/completed",
                json!({"threadId": params["threadId"],
                "turn": {"id": params["turnId"], "status": "interrupted"}}),
            )
            .unwrap();
        }
        reply
    }
}

async fn rollback_with_running_children(complete: bool) -> (Result<Value, RpcError>, Vec<(String, Value)>) {
    let terminals = TerminalServer::new(vec![], true);
    let server = Arc::new(RollbackServer { terminals: terminals.clone(), notify_completion: Mutex::default() });
    let client = Arc::new(Client::default());
    let (native, acp) = terminal_session(server.clone(), client.clone()).await;
    if complete {
        *server.notify_completion.lock() = Some(native.clone());
    }
    for (id, parent) in [("s", None), ("kept", Some("s")), ("child", Some("s")), ("nested", Some("child"))] {
        native.notify("thread/started", json!({"thread": {"id": id, "parentThreadId": parent}})).unwrap();
        native.notify("turn/started", json!({"threadId": id, "turn": {"id": format!("turn-{id}")}})).unwrap();
    }
    until("the nested turn to start", || {
        client
            .of("child")
            .iter()
            .any(|u| u["sessionId"] == "nested" && u["state"]["state"] == "running" && u.get("capabilities").is_none())
    })
    .await;
    let reply = tokio::time::timeout(
        Duration::from_secs(10),
        request(&acp, "_openidea/rollback", rollback_child("s", &json!("child"))),
    )
    .await
    .unwrap();
    server.notify_completion.lock().take();
    let calls = terminals
        .calls
        .lock()
        .iter()
        .filter(|(m, _)| {
            matches!(m.as_str(), "turn/interrupt" | "thread/backgroundTerminals/clean" | "thread/rollback")
        })
        .cloned()
        .collect();
    native.kill();
    acp.kill();
    (reply, calls)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_interrupts_the_subagents_it_drops() {
    let (reply, mut calls) = rollback_with_running_children(true).await;
    reply.unwrap();
    assert_eq!(calls.pop(), Some(("thread/rollback".into(), json!({"threadId": "s", "numTurns": 1}))));
    assert_eq!(calls.len(), 4);
    assert!(calls[..2].iter().all(|(method, _)| method == "turn/interrupt"));
    for id in ["child", "nested"] {
        let own: Vec<_> = calls.iter().filter(|(_, p)| p["threadId"] == id).cloned().collect();
        assert_eq!(
            own,
            [
                ("turn/interrupt".into(), json!({"threadId": id, "turnId": format!("turn-{id}")})),
                ("thread/backgroundTerminals/clean".into(), json!({"threadId": id})),
            ]
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rollback_fails_while_a_dropped_subagent_works_on() {
    let (reply, calls) = rollback_with_running_children(false).await;
    reply.unwrap_err();
    assert!(calls.iter().any(|(m, _)| m == "turn/interrupt"));
    assert!(!calls.iter().any(|(m, _)| m == "thread/rollback"));
}

pub(super) fn shown_tasks(client: &Client) -> Vec<Value> {
    client
        .of("s")
        .into_iter()
        .filter(|u| u["sessionUpdate"] == crate::acp::openidea::BACKGROUND_TASKS_UPDATE)
        .map(|u| u["tasks"].clone())
        .collect()
}
