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
    /// The methods it refuses.
    refused: Mutex<Vec<&'static str>>,
    /// What `user.settings.get` answers.
    defaults: Mutex<Value>,
}

impl Handler for Server {
    fn on_notification(&self, _: &str, _: Value) {}

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        if self.refused.lock().contains(&method) {
            return Err((codes::INTERNAL_ERROR, format!("no {method}")));
        }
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
            "user.settings.get" => Ok(self.defaults.lock().clone()),
            "session.mode.set" | "session.permissions.setApproveAll" => Ok(json!({})),
            _ => Err((codes::METHOD_NOT_FOUND, format!("unexpected {method}"))),
        }
    }
}

/// The user's side: gives the next of `replies` to each question, and refuses to answer without one.
#[derive(Default)]
struct User {
    asked: Mutex<Vec<Value>>,
    replies: Mutex<Vec<Value>>,
    warnings: Mutex<Vec<String>>,
}

impl Handler for User {
    fn on_notification(&self, method: &str, params: Value) {
        if method == crate::acp::openidea::WARNING_NOTIFICATION {
            self.warnings.lock().push(params["message"].as_str().unwrap().to_owned());
        }
    }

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

fn shown(answer: &Value, option: &str) -> String {
    let options = answer["configOptions"].as_array().unwrap();
    options.iter().find(|o| o["id"] == option).unwrap()["currentValue"].as_str().unwrap().to_owned()
}

/// What the window shows next to a setting has to be what Copilot does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_setting_copilot_refuses_is_an_error_and_stays_as_it_was() {
    let (client, server, user) = session().await;
    let set = async |option: &str, value: &str| {
        let params = json!({ "sessionId": SESSION, "configId": option, "value": value });
        client.request::<_, Value>("session/set_config_option", params, None).await
    };

    // Turned on, the IDE answers Copilot's questions by itself.
    server.refused.lock().push("session.permissions.setApproveAll");
    assert_eq!(shown(&set("allow_all", "on").await.unwrap(), "allow_all"), "on");
    assert_eq!(answer(&server, "write", json!({ "kind": "write", "fileName": "a.txt" })).await, "approve-once");
    assert!(user.asked.lock().is_empty());
    assert_eq!(shown(&set("mode", "autopilot").await.unwrap(), "mode"), "autopilot");

    // Turned off in the window only, commands would go on without a question.
    set("allow_all", "off").await.unwrap_err();
    assert_eq!(shown(&set("mode", "plan").await.unwrap(), "allow_all"), "on");

    *server.refused.lock() = vec!["session.mode.set"];
    set("mode", "agent").await.unwrap_err();
    assert_eq!(shown(&set("allow_all", "off").await.unwrap(), "mode"), "plan");
}

/// An older Copilot does not know every request; the user's defaults must not cost the session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_starts_without_the_defaults_copilot_refuses() {
    let (client, server, user) = session().await;
    let start = async || -> Value {
        client.request("session/new", json!({ "cwd": "/tmp", "mcpServers": [] }), None).await.unwrap()
    };
    *server.defaults.lock() = json!({ "settings": { "defaultPermissionMode": "allow-all" } });
    *server.refused.lock() = vec!["session.permissions.setApproveAll"];
    assert_eq!(shown(&start().await, "allow_all"), "on");
    assert!(user.warnings.lock().is_empty());

    *server.defaults.lock() = json!({ "settings": { "defaultMode": "autopilot" } });
    *server.refused.lock() = vec!["session.mode.set"];
    let started = start().await;
    assert_eq!(shown(&started, "mode"), "agent", "what Copilot is in");
    assert_eq!(shown(&started, "allow_all"), "off", "it came with the mode");
    let warnings = user.warnings.lock();
    assert!(matches!(&warnings[..], [text] if text.contains("Autopilot")), "{warnings:?}");
}
