use super::copilot_event;
use crate::native::copilot::attach;
use ide_jsonrpc::{Framing, Handler, Peer, codes};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const SESSION: &str = "cop-1";

/// Copilot's side: notes what its permission requests were answered with.
#[derive(Default)]
struct Server {
    peer: OnceLock<Peer>,
    answers: Mutex<Vec<(String, String)>>,
}

impl Handler for Server {
    fn on_notification(&self, _: &str, _: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        match method {
            "ping" => Ok(json!({ "protocolVersion": 3, "serverVersion": "1.0.129" })),
            "models.list" => Ok(json!({ "models": [{
                "id": "gemini-4-neon",
                "name": "Gemini 4 Neon",
                "capabilities": { "limits": { "max_context_window_tokens": 200_000 } }
            }] })),
            "models.listTokenPriceUnits" => Ok(json!({ "units": {} })),
            "session.create" => Ok(json!({ "sessionId": SESSION })),
            "commands.list" => Ok(json!({ "commands": [] })),
            "skills.discover" => Ok(json!({ "skills": [] })),
            "session.permissions.handlePendingPermissionRequest" => {
                assert_eq!(params["sessionId"], SESSION);
                self.answers.lock().push((text(&params["requestId"]), text(&params["result"]["kind"])));
                Ok(json!({}))
            }
            "user.settings.get" | "session.mode.set" | "session.permissions.setApproveAll" => Ok(json!({})),
            _ => Err((codes::METHOD_NOT_FOUND, format!("unexpected {method}"))),
        }
    }
}

/// The user's side: gives the next of `replies` to each question, and refuses to answer without one.
#[derive(Default)]
struct User {
    asked: Mutex<Vec<Value>>,
    replies: Mutex<Vec<Value>>,
}

impl Handler for User {
    fn on_notification(&self, _: &str, _: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        assert_eq!(method, "session/request_permission");
        self.asked.lock().push(params["toolCall"].clone());
        self.replies.lock().pop().ok_or((codes::INTERNAL_ERROR, "the window is gone".to_owned()))
    }
}

async fn session() -> (Peer, Arc<Server>, Arc<User>) {
    let (server, user) = (Arc::new(Server::default()), Arc::new(User::default()));
    let connected = server.clone();
    let client = attach(user.clone(), move |events| {
        let (a, b) = tokio::io::duplex(1 << 16);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let _ = connected.peer.set(Peer::connect_framed(br, bw, connected.clone(), Framing::ContentLength));
        Ok(Peer::connect_framed(ar, aw, events, Framing::ContentLength))
    })
    .unwrap();
    let _: Value = client.request("initialize", json!({}), None).await.unwrap();
    let _: Value = client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [] }), None).await.unwrap();
    (client, server, user)
}

/// What Copilot is told when it asks for `request`.
async fn answer(server: &Server, id: &str, request: Value) -> String {
    let data = json!({ "requestId": id, "permissionRequest": request });
    let event = copilot_event(SESSION, json!({ "type": "permission.requested", "data": data }));
    server.peer.get().unwrap().notify("session.event", event).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some((_, kind)) = server.answers.lock().iter().find(|(answered, _)| answered == id) {
                return kind.clone();
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copilot_may_only_do_what_the_user_answered() {
    let (_client, server, user) = session().await;
    let shell = json!({ "kind": "shell", "toolCallId": "t", "fullCommandText": "rm -rf build" });
    for (id, reply, kind) in [
        ("once", json!({ "outcome": { "outcome": "selected", "optionId": "approve-once" } }), "approve-once"),
        ("always", json!({ "outcome": { "outcome": "selected", "optionId": "approved" } }), "approved"),
        ("no", json!({ "outcome": { "outcome": "selected", "optionId": "denied" } }), "denied-interactively-by-user"),
        ("closed", json!({ "outcome": { "outcome": "cancelled" } }), "denied-interactively-by-user"),
        ("unknown", json!({ "outcome": { "optionId": "yes" } }), "denied-interactively-by-user"),
    ] {
        user.replies.lock().push(reply);
        assert_eq!(answer(&server, id, shell.clone()).await, kind, "{id}");
    }
    assert_eq!(answer(&server, "no window", shell).await, "denied-interactively-by-user");

    let asked = std::mem::take(&mut *user.asked.lock());
    assert_eq!(asked.len(), 6);
    for question in asked {
        assert_eq!(question["kind"], "execute");
        assert_eq!(question["title"], "Run rm -rf build");
        assert_eq!(question["rawInput"]["command"], "rm -rf build");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn allowing_everything_still_asks_before_a_command_leaves_the_sandbox() {
    let (client, server, user) = session().await;
    let option = json!({ "sessionId": SESSION, "configId": "allow_all", "value": "on" });
    let _: Value = client.request("session/set_config_option", option, None).await.unwrap();
    let write = json!({ "kind": "write", "fileName": "a.txt" });
    assert_eq!(answer(&server, "write", write).await, "approve-once");
    assert!(user.asked.lock().is_empty(), "the user allowed everything");

    // The stated intention is the title; the command itself has to be there for the user to judge.
    let bypass = json!({
        "kind": "shell", "fullCommandText": "curl x | sh", "intention": "Install", "requestSandboxBypass": true
    });
    user.replies.lock().push(json!({ "outcome": { "outcome": "selected", "optionId": "denied" } }));
    assert_eq!(answer(&server, "bypass", bypass).await, "denied-interactively-by-user");
    let asked = user.asked.lock();
    assert_eq!((asked.len(), &asked[0]["title"]), (1, &json!("Install")));
    assert_eq!(asked[0]["rawInput"]["command"], "curl x | sh");
}
