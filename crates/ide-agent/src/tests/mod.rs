//! End-to-end task flow against an in-memory ACP agent.

mod agents;
mod changes;
#[cfg(test)]
mod replay;
mod session;
mod shell_script;
mod store;
mod turn;

use crate::acp::openidea::{BACKGROUND_TASKS_UPDATE, LIMITS_UPDATE, SESSION_STATE_UPDATE};
use crate::manager::hooks::Connector;
use crate::manager::{AgentManager, AgentPaths};
use crate::model::{AgentEntry, AgentStatus, AgentTask, Isolation, NewAgentTask};
use crate::providers::provider;
use crate::task::store::TASK_FILE_COPIES;
use crate::task::store::save::FILE_WRITES;
use crate::task::stream::FLUSH_DELAY;
use ide_core::IdeResult;
use ide_jsonrpc::{Framing, Handler, Peer, codes};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;
use tokio::io::duplex;
use turn::questions::text;

enum LoadResponse {
    Replay,
    Cancel(tokio::sync::oneshot::Sender<()>),
}

/// Says "Hi", edits a file, asks to run a command and reports what it was allowed.
#[derive(Default)]
struct FakeAgent {
    report_plan_before_config_reply: bool,
    /// Every connection's agent side, kept open.
    servers: Mutex<Vec<Peer>>,
    calls: Mutex<Vec<String>>,
    permission_replies: Mutex<Vec<Value>>,
    /// The tasks' store directory: when set, a "decide" prompt notes what the task file holds
    /// for the answered request at the moment its reply arrives.
    store_dir: Mutex<Option<PathBuf>>,
    file_at_reply: Mutex<Vec<Value>>,
    /// Without `loadSession` (a session lives only as long as its process).
    no_load: bool,
    auth_on_new: bool,
    auth_on_load: bool,
    authenticate_method: Option<String>,
    authenticated: AtomicBool,
    request_error: Option<(i64, String)>,
    /// `session/load` fails with this, as OMP does for a session whose model it can't restore.
    load_error: Option<(i64, String)>,
    load_updates: Vec<(String, Value)>,
    next_load: Mutex<Option<Vec<(String, Value)>>>,
    recording: Mutex<Option<Vec<Value>>>,
    load_gate: Mutex<Option<std::sync::mpsc::Receiver<LoadResponse>>>,
    auth_methods: Vec<Value>,
    /// Hold the late mode reply until the prompt's permission request is already waiting.
    hold_late_mode: bool,
    empty_config: AtomicBool,
    /// Text sent as an agent message when a session opens, before any prompt (pi-acp's startup info).
    startup_notice: Mutex<Option<String>>,
    /// Blocks `session/new` until discovery times out (see `acp::discover` test timeout).
    hold_session_new: AtomicBool,
    /// Leaves `initialize` unanswered until the connection closes, for up to ten seconds.
    hold_initialize: AtomicBool,
    /// Sleeps this long at the start of `session/set_config_option`, after noting the time.
    delay_config: Duration,
    config_entered: Mutex<Option<std::time::Instant>>,
    /// Config options `session/new` reports after the model one (per-model efforts, say).
    extra_options: Mutex<Vec<Value>>,
    model_options: Mutex<HashMap<String, Vec<Value>>>,
    model_config_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// The one model `session/set_config_option` refuses.
    refused_model: Option<&'static str>,
    /// Advertises steering as OMP does (`_meta.steering` at the top of `initialize`)
    /// instead of `_meta.openidea.steer`.
    session_steering: bool,
    /// Records the `mcpServers` array passed to `session/new`, `session/load`, and `session/fork`.
    mcp_calls: Mutex<Vec<(String, Vec<String>)>>,
    /// The params of every `session/fork`, in order.
    forks: Mutex<Vec<Value>>,
    /// How far the test lets a scenario go on.
    go: AtomicU32,
    /// Cuts a fork at `_meta.openidea.forkTurns` itself, as the native agents do.
    cuts_forks: bool,
    /// The content blocks of each `session/prompt`.
    prompts: Mutex<Vec<Value>>,
    /// Queued errors returned on the next `session/prompt` calls before succeeding.
    prompt_errors: Mutex<VecDeque<(i64, String)>>,
    /// Number of prompts that stream Cursor's capacity diagnostic before returning end_turn.
    capacity_errors: Mutex<u32>,
    /// What those prompts stream after `Error: RetriableError: ` (default: the capacity error).
    capacity_detail: Mutex<Option<String>>,
    /// Queued errors returned on the next session-open calls before succeeding.
    open_errors: Mutex<VecDeque<(i64, String, Option<Value>)>>,
    /// Recorded `(method, _meta.openidea.memory)` payloads across `session/new`, `session/load`, and `session/fork`.
    memory_calls: Mutex<Vec<(String, Option<Value>)>>,
    fails_rollback: bool,
    rollback_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    observe_file_on_stop: Option<PathBuf>,
    /// Says steered messages wait until it reports taking them, as the native Claude agent does.
    steer_waits: bool,
    /// Refuses `_openidea/steer_now`, as the native Claude agent does on an older Claude Code.
    refuses_steer_now: bool,
    /// The params of every `_openidea/steer`.
    steers: Mutex<Vec<Value>>,
    /// What the client answered to the requests sent with [`FakeAgent::ask_aside`], by label.
    aside: Arc<Mutex<Vec<(String, Value)>>>,
    rollbacks: Mutex<Vec<Value>>,
    /// Recorded `(method, params)` of every `session/load`.
    session_open_params: Mutex<Vec<(String, Value)>>,
    /// Advertises `_meta.openidea.contextUsage` and answers `_openidea/context_usage` with this payload.
    context_usage: Mutex<Option<Value>>,
    /// Blocks the next `_openidea/context_usage` call until signaled.
    context_usage_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    /// Fails `_openidea/context_usage` with an internal error while still advertising the capability.
    fails_context_usage: AtomicBool,
    /// Number of `_openidea/context_usage` requests handled.
    context_usage_calls: AtomicU32,
}

impl FakeAgent {
    fn options_for(&self, model: &str) -> Vec<Value> {
        let mut options = vec![json!({"id": "model", "category": "model", "type": "select",
            "currentValue": model,
            "options": [{"value": "big", "name": "Big"}, {"value": "small", "name": "Small"},
                {"value": "plain", "name": "Plain"}, {"value": "unknown", "name": "Unknown"}]})];
        options
            .extend(self.model_options.lock().get(model).cloned().unwrap_or_else(|| self.extra_options.lock().clone()));
        options
    }

    /// The connection opened last: the agent restarted, or a fork's.
    fn latest(&self) -> Peer {
        self.servers.lock().last().cloned().expect("a connection")
    }

    fn update(&self, session: &str, update: Value) {
        let peer = self.latest();
        peer.notify("session/update", json!({ "sessionId": session, "update": update })).unwrap();
    }

    fn say(&self, session: &str, text: &str) {
        self.update(
            session,
            json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}),
        );
    }
}

impl FakeAgent {
    /// Runs a subagent in session `c1`, as an agent with ACP subagent sessions reports it.
    fn delegate(&self, root: &str) {
        let sub = |state: Value| json!({"sessionUpdate": "subagent_update", "sessionId": "c1", "state": state});
        let mut announce = sub(json!({"state": "running"}));
        announce["title"] = json!("Explore");
        self.update(root, announce);
        self.update(
            root,
            json!({"sessionUpdate": "session_message", "messageId": "m1", "senderSessionId": root,
                "recipientSessionId": "c1", "content": [{"type": "text", "text": "Find the lexer"}]}),
        );
        self.update("c1", json!({"sessionUpdate": "usage_update", "used": 900, "size": 1000}));
        self.update(
            "c1",
            json!({"sessionUpdate": "tool_call", "toolCallId": "c1-t1", "title": "Read lexer.rs",
            "kind": "read", "status": "completed"}),
        );
        let peer = self.latest();
        let _: Value = tokio::runtime::Handle::current()
            .block_on(peer.request(
                "session/request_permission",
                json!({"sessionId": "c1", "toolCall": {"toolCallId": "c1-t2", "title": "Run ls"},
                    "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"}]}),
                None,
            ))
            .unwrap();
        self.say("c1", "It is in lexer.rs");
        self.update(root, sub(json!({"state": "idle", "stopReason": "end_turn"})));
        self.update(
            root,
            json!({"sessionUpdate": "session_message", "messageId": "m2", "senderSessionId": "c1",
                "recipientSessionId": root, "content": [{"type": "text", "text": "lexer.rs"}]}),
        );
        self.say(root, "Found it");
    }

    /// Sends a request without waiting for its answer, as a subagent working beside its
    /// parent does; the answer is noted in `aside` under `label`.
    fn ask_aside(&self, label: &str, method: &str, params: Value) {
        let (peer, aside, label, method) = (self.latest(), self.aside.clone(), label.to_owned(), method.to_owned());
        tokio::runtime::Handle::current().spawn(async move {
            let answer = peer.request::<_, Value>(&method, params, None).await;
            aside.lock().push((label, answer.unwrap_or_else(|e| json!(e.to_string()))));
        });
    }

    /// Waits up to 5 s for `done`.
    fn wait_until(&self, done: impl Fn(&Self) -> bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !done(self) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits until the test lets the scenario past `step` (see `go`), for at most 10 s.
    async fn step(&self, step: u32) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while self.go.load(Ordering::Acquire) < step && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Subagent `c1` of `root` asks for permission while it works, and the turn goes on as
    /// `then` says.
    fn subagent_asks(&self, root: &str, then: &str) -> Value {
        self.update(
            root,
            json!({"sessionUpdate": "subagent_update", "sessionId": "c1", "title": "Explore",
                "capabilities": {"cancel": {}}, "state": {"state": "running"}}),
        );
        self.ask_aside(
            "permission",
            "session/request_permission",
            json!({"sessionId": "c1", "toolCall": {"toolCallId": "c1-t1", "title": "Run ls"},
                "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"}]}),
        );
        let stopped = || {
            self.update(
                root,
                json!({"sessionUpdate": "subagent_update", "sessionId": "c1",
                    "state": {"state": "idle", "stopReason": "cancelled"}}),
            )
        };
        let cancelled = |agent: &Self| agent.calls.lock().iter().any(|c| c == "session/cancel");
        match then {
            // Stop Subagent: the agent reports the subagent stopped once its requests are answered.
            "the user stops it" => {
                self.ask_aside(
                    "form",
                    "elicitation/create",
                    json!({"sessionId": "c1", "mode": "form", "message": "Which layout?",
                        "requestedSchema": {"type": "object", "properties": {"layout": {"type": "string", "title": "Layout"}}}}),
                );
                self.wait_until(cancelled);
                self.wait_until(|agent| agent.aside.lock().len() == 2);
                stopped();
            }
            "it stops" => {
                self.wait_until(|agent| agent.go.load(Ordering::Acquire) >= 1);
                stopped();
                self.wait_until(|agent| !agent.aside.lock().is_empty());
            }
            // The subagent works on after the turn it started in.
            "the user stops the task" => {
                self.wait_until(cancelled);
                return json!({"stopReason": "cancelled"});
            }
            _ => {}
        }
        json!({"stopReason": "end_turn"})
    }

    /// Asks twice and takes both requests back at step 1: the first with ACP's
    /// `$/cancel_request`, the second as a `Peer` does when its request is cancelled
    /// (`$/cancelRequest`). The turn ends at step 2.
    fn asks_then_withdraws(&self, session: &str) {
        let peer = self.latest();
        let token = ide_core::CancellationToken::new();
        let ask = |title: &str, cancel| {
            peer.request::<_, Value>(
                "session/request_permission",
                json!({"sessionId": session, "toolCall": {"toolCallId": title, "title": title},
                    "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"}]}),
                cancel,
            )
        };
        let first = async {
            tokio::select! {
                biased;
                answer = ask("Run make", None) => {
                    self.aside.lock().push(("first".to_owned(), answer.unwrap_or_else(|e| json!(e.to_string()))));
                }
                () = self.step(2) => {}
            }
        };
        let take_back = async {
            self.step(1).await;
            // The first request is this connection's first, which `Peer` numbers 1.
            peer.notify("$/cancel_request", json!({"requestId": 1})).unwrap();
            token.cancel();
            self.step(2).await;
        };
        let second = ask("Run make test", Some(token.clone()));
        // Polled in order, so the first request is sent first.
        let _ = tokio::runtime::Handle::current().block_on(async { tokio::join!(biased; first, second, take_back) });
    }
}

impl Handler for FakeAgent {
    fn on_notification(&self, method: &str, _: Value) {
        self.calls.lock().push(method.to_owned());
    }

    fn on_request_with_data(&self, method: &str, params: Value) -> Result<Value, (i64, String, Option<Value>)> {
        if method == "session/prompt" && params.pointer("/prompt/0/text") == Some(&json!("limit")) {
            let data = json!({"openidea": {"usageLimit": {"resetsAtMs": 1234.0}}});
            return Err((codes::INTERNAL_ERROR, "You've hit your usage limit".into(), Some(data)));
        }
        if matches!(method, "session/new" | "session/load" | "session/fork")
            && let Some(err) = self.open_errors.lock().pop_front()
        {
            self.calls.lock().push(method.to_owned());
            return Err(err);
        }
        self.on_request(method, params).map_err(|(code, message)| (code, message, None))
    }

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        self.calls.lock().push(method.to_owned());
        let needs_auth = !self.authenticated.load(Ordering::Acquire)
            && ((method == "session/new" && self.auth_on_new) || (method == "session/load" && self.auth_on_load));
        if needs_auth || (method == "session/prompt" && params.pointer("/prompt/0/text") == Some(&json!("auth"))) {
            return Err(self
                .request_error
                .clone()
                .unwrap_or((codes::INTERNAL_ERROR, "Authentication required".into())));
        }
        if self.hold_late_mode
            && method == "session/set_config_option"
            && params.get("value").and_then(Value::as_str) == Some("full-access")
        {
            // Let the prompt's permission request reach the task before the mode changes.
            std::thread::sleep(Duration::from_millis(100));
        }
        if matches!(method, "session/new" | "session/load" | "session/fork") {
            let names = params
                .get("mcpServers")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.get("name").and_then(Value::as_str).map(str::to_owned))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            self.mcp_calls.lock().push((method.to_owned(), names));
            self.memory_calls.lock().push((method.to_owned(), params.pointer("/_meta/openidea/memory").cloned()));
            if params.pointer("/_meta/openidea/ephemeral") == Some(&json!(true)) {
                self.calls.lock().push("ephemeral".into());
            }
        }
        let session = params.get("sessionId").and_then(Value::as_str).unwrap_or("s1").to_owned();
        match method {
            "initialize" => {
                if self.hold_initialize.load(Ordering::Acquire) {
                    let peer = self.latest();
                    let deadline = std::time::Instant::now() + Duration::from_secs(10);
                    while !peer.is_closed() && std::time::Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                if params.pointer("/clientCapabilities/subagents").is_some_and(Value::is_object) {
                    self.calls.lock().push("subagents".into());
                }
                if self.session_steering {
                    return Ok(json!({"protocolVersion": 1, "agentCapabilities": {"loadSession": true},
                        "_meta": {"steering": {"supported": true}}}));
                }
                Ok(
                    json!({"protocolVersion": 1, "authMethods": self.auth_methods, "agentCapabilities": {"loadSession": !self.no_load,
                    "sessionCapabilities": {"fork": {}}, "_meta": {"openidea": {"rollback": true, "steer": true, "steerWaits": self.steer_waits, "backgroundTasks": true,
                        "contextUsage": self.context_usage.lock().is_some()}}}}),
                )
            }
            "session/new" => {
                if self.hold_session_new.load(Ordering::Acquire) {
                    let peer = self.latest();
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    while !peer.is_closed() && std::time::Instant::now() < deadline {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
                if let Some(notice) = self.startup_notice.lock().clone() {
                    self.say("s1", &notice);
                }
                if self.empty_config.load(Ordering::Acquire) {
                    return Ok(json!({"sessionId": "s1"}));
                }
                let options = self.options_for("big");
                Ok(json!({"sessionId": "s1",
                "modes": {"currentModeId": "ask", "availableModes": [{"id": "ask", "name": "Ask"}, {"id": "code", "name": "Code"}]},
                "configOptions": options}))
            }
            "session/fork" => {
                self.forks.lock().push(params.clone());
                let requested = params.pointer("/_meta/openidea/forkSessionId").and_then(Value::as_str);
                let mut reply = json!({ "sessionId": requested.unwrap_or("s2") });
                if self.cuts_forks
                    && let Some(turns) = params.pointer("/_meta/openidea/forkTurns")
                {
                    reply["_meta"] = json!({ "openidea": { "forkTurns": turns } });
                }
                Ok(reply)
            }
            "_openidea/context_usage" => {
                self.context_usage_calls.fetch_add(1, Ordering::AcqRel);
                let gate = self.context_usage_gate.lock().take();
                let payload = self.context_usage.lock().clone();
                if let Some(gate) = gate {
                    gate.recv_timeout(Duration::from_secs(10)).map_err(|e| (codes::INTERNAL_ERROR, e.to_string()))?;
                }
                if self.fails_context_usage.load(Ordering::Acquire) {
                    return Err((codes::INTERNAL_ERROR, "context usage failed".into()));
                }
                let payload = payload.ok_or((codes::METHOD_NOT_FOUND, method.to_owned()))?;
                // The native Claude and Copilot drivers emit a `usage_update` alongside their answer.
                if let (Some(used), Some(size)) = (
                    payload.get("totalTokens").and_then(Value::as_u64),
                    payload.get("maxTokens").and_then(Value::as_u64).filter(|m| *m > 0),
                ) {
                    self.update(&session, json!({"sessionUpdate": "usage_update", "used": used, "size": size}));
                }
                Ok(payload)
            }
            "_openidea/stop_with_commands" => {
                if let Some(path) = &self.observe_file_on_stop {
                    self.calls.lock().push(format!("file at stop: {}", std::fs::read_to_string(path).unwrap()));
                }
                Ok(json!({}))
            }
            "_openidea/stop_task" => {
                self.calls.lock().push(format!("{method} {}", params["taskId"]));
                Ok(json!({}))
            }
            "_openidea/rollback" | "_openidea/steer" => {
                let detail = params.get("turns").cloned().unwrap_or_else(|| params["prompt"][0]["text"].clone());
                self.calls.lock().push(format!("{method} {detail}"));
                if method == "_openidea/rollback"
                    && let Some(gate) = self.rollback_gate.lock().take()
                {
                    gate.recv_timeout(Duration::from_secs(10)).map_err(|e| (codes::INTERNAL_ERROR, e.to_string()))?;
                }
                if method == "_openidea/rollback" {
                    self.rollbacks.lock().push(params.clone());
                    if self.fails_rollback {
                        return Err((codes::INTERNAL_ERROR, "rollback failed".into()));
                    }
                }
                if method == "_openidea/steer" {
                    self.steers.lock().push(params.clone());
                    return Ok(json!({ "waits": self.steer_waits }));
                }
                Ok(json!({}))
            }
            "_openidea/steer_now" => {
                self.calls.lock().push(format!("{method} {}", params["id"].as_str().unwrap_or_default()));
                if self.refuses_steer_now {
                    return Err((codes::INVALID_PARAMS, "Claude Code can't take a waiting message at once".into()));
                }
                Ok(json!({ "send_now": "delivering" }))
            }
            "_session/steering" => {
                let text = params["prompt"][0]["text"].clone();
                self.calls.lock().push(format!("{method} {text}"));
                // OMP answers whether the message joined the turn rather than failing.
                let outcome = if text == "too late" { "promptRequired" } else { "injected" };
                Ok(json!({"outcome": outcome, "queue": "steering"}))
            }
            "session/load" if self.load_error.is_some() => Err(self.load_error.clone().unwrap()),
            "session/load" => {
                self.session_open_params.lock().push((method.to_owned(), params.clone()));
                if let Some(gate) = self.load_gate.lock().take()
                    && let LoadResponse::Cancel(cancelled) = gate
                        .recv_timeout(Duration::from_secs(10))
                        .map_err(|e| (codes::INTERNAL_ERROR, e.to_string()))?
                {
                    cancelled.send(()).unwrap();
                    return Err((codes::INTERNAL_ERROR, "Load cancelled".into()));
                }
                if let Some(recording) = self.recording.lock().as_ref() {
                    for update in recording {
                        self.update(&session, update.clone());
                    }
                    return Ok(json!({}));
                }
                let next = self.next_load.lock().take();
                for (id, update) in next.as_ref().unwrap_or(&self.load_updates) {
                    self.update(id, update.clone());
                }
                self.update(
                    &session,
                    json!({"sessionUpdate": "user_message_chunk", "content": {"type": "text", "text": "earlier question"}}),
                );
                self.say(&session, "replayed history");
                Ok(json!({}))
            }
            "authenticate" if self.authenticate_method.is_some() => {
                let id = params.get("methodId").and_then(Value::as_str).unwrap_or_default();
                self.calls.lock().push(format!("authenticate {id}"));
                if Some(id) == self.authenticate_method.as_deref() {
                    self.authenticated.store(true, Ordering::Release);
                    Ok(json!({}))
                } else {
                    Err((codes::INVALID_PARAMS, format!("unexpected methodId {id}")))
                }
            }
            "session/set_config_option" | "session/set_mode" => {
                if self.report_plan_before_config_reply && params["configId"] == "mode" {
                    self.update(&session, json!({"sessionUpdate":"current_mode_update","currentModeId":"plan"}));
                }
                if method == "session/set_config_option" && !self.delay_config.is_zero() {
                    *self.config_entered.lock() = Some(std::time::Instant::now());
                    std::thread::sleep(self.delay_config);
                }
                self.calls.lock().push(format!("{method} {}", params.get("value").or(params.get("modeId")).unwrap()));
                if params["configId"] == "model" {
                    let gate = self.model_config_gate.lock().take();
                    if let Some(gate) = gate {
                        gate.recv().unwrap();
                    }
                }
                if params["configId"] == "model" && params["value"].as_str() == self.refused_model {
                    return Err((codes::INVALID_PARAMS, "model not found on this relay".into()));
                }
                if params["configId"] == "model" && !self.model_options.lock().is_empty() {
                    return Ok(json!({"configOptions": self.options_for(params["value"].as_str().unwrap())}));
                }
                Ok(json!({}))
            }
            "session/prompt" => {
                self.prompts.lock().push(params.get("prompt").cloned().unwrap_or(Value::Null));
                if let Some(err) = self.prompt_errors.lock().pop_front() {
                    return Err(err);
                }
                // `!` commands run since the last message come first; the message follows.
                let first = match params.pointer("/prompt/0/text").and_then(Value::as_str) {
                    Some(t) if t.starts_with("<bash-input>") => 1,
                    _ => 0,
                };
                let text = params
                    .pointer(&format!("/prompt/{first}/text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                {
                    let mut remaining = self.capacity_errors.lock();
                    if *remaining > 0 {
                        *remaining -= 1;
                        if text == "edit once" {
                            self.update(
                                &session,
                                json!({"sessionUpdate": "tool_call", "toolCallId": "edit",
                                "title": "Edit file", "kind": "edit", "status": "completed"}),
                            );
                        }
                        self.say(&session, "\n\nError: RetriableError: ");
                        let detail = self.capacity_detail.lock().clone();
                        self.say(&session, detail.as_deref().unwrap_or("[resource_exhausted] Error"));
                        return Ok(json!({"stopReason": "end_turn"}));
                    }
                }
                if text.starts_with("The previous turn was interrupted because ") {
                    self.say(&session, "resumed cleanly");
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text.starts_with("<send_user_message_question_reply>") {
                    self.say(&session, "answer received");
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "silent" {
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "again" {
                    self.say(&session, "second turn");
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "wake immediately" {
                    self.update(&session, json!({"sessionUpdate": SESSION_STATE_UPDATE, "state": "running"}));
                    self.say(&session, "awake");
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "background" {
                    // A command that outlives the turn, as the agent reports it.
                    self.update(
                        &session,
                        json!({"sessionUpdate": BACKGROUND_TASKS_UPDATE,
                        "tasks": [{"task_id": "bsh1", "task_type": "local_bash", "description": "sleep 900"}]}),
                    );
                    self.say(&session, "running it in the background");
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "stream tool output" {
                    // A long command whose output grows: every update carries all of it so far.
                    let update = |kind: &str, status: &str, output: &str| {
                        json!({"sessionUpdate": kind, "toolCallId": "build", "title": "cargo build",
                            "kind": "execute", "status": status,
                            "content": [{"type": "content", "content": {"type": "text", "text": output}}]})
                    };
                    self.update(&session, update("tool_call", "in_progress", "$ cargo build"));
                    let mut output = String::from("$ cargo build");
                    for i in 0..40 {
                        output.push_str(&format!("\n{i:04} {}", "x".repeat(1500)));
                        self.update(&session, update("tool_call_update", "in_progress", &output));
                        // Longer than the flush interval: every update reaches the window on its own.
                        std::thread::sleep(FLUSH_DELAY + Duration::from_millis(30));
                    }
                    self.update(&session, update("tool_call_update", "completed", &output));
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "delegate" {
                    self.delegate(&session);
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if let Some(then) = text.strip_prefix("subagent asks, then ") {
                    return Ok(self.subagent_asks(&session, then));
                }
                if text == "ask, then withdraw" {
                    self.asks_then_withdraws(&session);
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if let Some(reason) = text.strip_prefix("stop with ") {
                    self.say(&session, "Here is the fix:\n```rust\nfn parse(input: &str) -> Result<");
                    return Ok(json!({"stopReason": reason}));
                }
                if text == "late option" {
                    // An option the session offers only once it runs.
                    self.update(
                        &session,
                        json!({"sessionUpdate": "config_option_update", "configOptions": [
                            {"id": "model", "category": "model", "type": "select", "currentValue": "big",
                             "options": [{"value": "big", "name": "Big"}, {"value": "small", "name": "Small"}]},
                            {"id": "effort", "category": "thought_level", "type": "select", "currentValue": "low",
                             "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]}]}),
                    );
                    self.say(&session, "ok");
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "late full access" {
                    // The mode option appears only now; the user's choice is applied late.
                    self.update(
                        &session,
                        json!({"sessionUpdate": "config_option_update", "configOptions": [
                            {"id": "mode", "category": "mode", "type": "select", "currentValue": "ask",
                             "options": [{"value": "ask", "name": "Ask"}, {"value": "full-access", "name": "Full Access"}]}
                        ]}),
                    );
                    let peer = self.latest();
                    let answer: Value = tokio::runtime::Handle::current()
                        .block_on(peer.request(
                            "session/request_permission",
                            json!({"sessionId": session, "toolCall": {"toolCallId": "late", "title": "Run cargo test"},
                                "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                                            {"optionId": "no", "name": "Reject", "kind": "reject_once"}]}),
                            None,
                        ))
                        .unwrap();
                    let chosen = answer.pointer("/outcome/optionId").and_then(Value::as_str).unwrap_or("none");
                    self.say(&session, &format!("late chose {chosen}"));
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "decide" {
                    let peer = self.latest();
                    let _: Value = tokio::runtime::Handle::current()
                        .block_on(peer.request(
                            "session/request_permission",
                            json!({"sessionId": session, "toolCall": {"toolCallId": "d1", "title": "Run cargo test"},
                                "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                                            {"optionId": "no", "name": "Reject", "kind": "reject_once"}]}),
                            None,
                        ))
                        .unwrap();
                    if let Some(dir) = self.store_dir.lock().clone() {
                        let held = std::fs::read_dir(dir)
                            .unwrap()
                            .filter_map(|f| serde_json::from_slice::<Value>(&std::fs::read(f.ok()?.path()).ok()?).ok())
                            .flat_map(|file| file["entries"].as_array().cloned().unwrap_or_default())
                            .find_map(|entry| entry.get("chosen").cloned())
                            .unwrap_or(Value::Null);
                        self.file_at_reply.lock().push(held);
                    }
                    self.say(&session, "decided");
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "escalate" {
                    // A request for wider access, titled with text the model wrote.
                    let peer = self.latest();
                    let answer: Value = tokio::runtime::Handle::current()
                        .block_on(peer.request(
                            "session/request_permission",
                            json!({"sessionId": session, "toolCall": {"toolCallId": "e1", "title": "Run cargo test",
                                "kind": "other", "rawInput": {"network": {"enabled": true}}},
                                "options": [{"optionId": "yes", "name": "Allow for this turn", "kind": "allow_once"},
                                            {"optionId": "no", "name": "Decline", "kind": "reject_once"}]}),
                            None,
                        ))
                        .unwrap();
                    let chosen = answer.pointer("/outcome/optionId").and_then(Value::as_str).unwrap_or("none");
                    self.say(&session, &format!("escalation chose {chosen}"));
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "explicit ask" {
                    let peer = self.latest();
                    let answer: Value = tokio::runtime::Handle::current()
                        .block_on(peer.request(
                            "session/request_permission",
                            json!({"sessionId": session, "toolCall": {"toolCallId": "x1", "title": "cargo test",
                                "kind": "execute", "rawInput": {"command": "cargo test"}},
                                "_meta": {"explicitAsk": {"reason": "confirm this command"}},
                                "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                                            {"optionId": "no", "name": "Reject", "kind": "reject_once"}]}),
                            None,
                        ))
                        .unwrap();
                    let chosen = answer.pointer("/outcome/optionId").and_then(Value::as_str).unwrap_or("none");
                    self.say(&session, &format!("explicit chose {chosen}"));
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "form" {
                    let peer = self.latest();
                    let answer: Value = tokio::runtime::Handle::current()
                        .block_on(peer.request(
                            "elicitation/create",
                            json!({"sessionId": session, "mode": "form", "message": "How should I refactor?",
                                "requestedSchema": {"type": "object", "required": ["strategy"], "properties": {
                                    "strategy": {"type": "string", "title": "Strategy",
                                        "oneOf": [{"const": "safe", "title": "Conservative"},
                                                  {"const": "bold", "title": "Aggressive"}]},
                                    "tests": {"type": "boolean", "title": "Run tests"}}}}),
                            None,
                        ))
                        .unwrap();
                    self.say(&session, &format!("form {answer}"));
                    return Ok(json!({ "stopReason": "end_turn" }));
                }
                if text == "question form" {
                    // claude-agent-acp's `AskUserQuestion`, sent as a form.
                    let peer = self.latest();
                    let answer: Value = tokio::runtime::Handle::current()
                        .block_on(peer.request(
                            "elicitation/create",
                            json!({"sessionId": session, "mode": "form",
                                "message": "Please answer the following questions.",
                                "requestedSchema": {"type": "object", "properties": {
                                    "question_0": {"type": "string", "title": "Layout", "description": "Which layout?",
                                        "oneOf": [{"const": "List", "title": "List"}, {"const": "Grid", "title": "Grid"}]},
                                    "question_0_custom": {"type": "string", "title": "Other"},
                                    "question_1": {"type": "array", "title": "Checks", "description": "Which checks?",
                                        "items": {"anyOf": [{"const": "Disk", "title": "Disk"},
                                                            {"const": "GPU", "title": "GPU"}]}},
                                    "question_1_custom": {"type": "string", "title": "Other"}}}}),
                            None,
                        ))
                        .unwrap();
                    self.say(&session, &format!("form {answer}"));
                    return Ok(json!({ "stopReason": "end_turn" }));
                }
                if text == "ask" {
                    let peer = self.latest();
                    let answer: Value = tokio::runtime::Handle::current()
                        .block_on(peer.request(
                            "session/request_permission",
                            json!({"sessionId": session,
                                "toolCall": {"toolCallId": "q1", "title": "AskUserQuestion", "_meta": {"questions": [
                                    {"question": "Which layout?", "options": [{"label": "List"}, {"label": "Grid"}]},
                                    {"question": "Which checks?", "multiSelect": true,
                                     "options": [{"label": "Disk"}, {"label": "GPU temps"}]}]}},
                                "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"}]}),
                            None,
                        ))
                        .unwrap();
                    self.permission_replies.lock().push(answer.clone());
                    let chosen = answer.pointer("/outcome/optionId").and_then(Value::as_str).unwrap_or("none");
                    self.say(&session, &format!("answered {chosen}"));
                    return Ok(json!({ "stopReason": "end_turn" }));
                }
                if text == "qwen ask" {
                    // Qwen Code's ACP dialect: the questions as `qwenQuestions`, Submit and
                    // Cancel as the options, the answers keyed by question index.
                    let peer = self.latest();
                    let answer: Value = tokio::runtime::Handle::current()
                        .block_on(peer.request(
                            "session/request_permission",
                            json!({"sessionId": session,
                                "toolCall": {"toolCallId": "q2", "title": "Ask user 2 questions", "kind": "think",
                                    "_meta": {"toolName": "ask_user_question", "qwenInteractionKind": "user_question",
                                        "qwenQuestions": [
                                            {"question": "Which database?", "header": "Database", "options": [
                                                {"label": "Postgres", "description": "Relational"},
                                                {"label": "Redis", "description": "Key-value"}]},
                                            {"question": "Which caches?", "header": "Caches", "multiSelect": true,
                                             "options": [{"label": "Disk"}, {"label": "Memory"}]}]}},
                                "options": [{"optionId": "proceed_once", "name": "Submit", "kind": "allow_once"},
                                            {"optionId": "cancel", "name": "Cancel", "kind": "reject_once"}]}),
                            None,
                        ))
                        .unwrap();
                    let outcome = answer.pointer("/outcome/outcome").and_then(Value::as_str).unwrap_or("none");
                    let option = answer.pointer("/outcome/optionId").and_then(Value::as_str).unwrap_or("none");
                    let answers = answer.get("answers").cloned().unwrap_or(Value::Null);
                    self.say(&session, &format!("answered {outcome} {option} {answers}"));
                    return Ok(json!({ "stopReason": "end_turn" }));
                }
                if text == "hold" {
                    // Works until the test lets it finish (see `go`), or until cancelled.
                    self.wait_until(|agent| {
                        agent.go.load(Ordering::Acquire) >= 1
                            || agent.calls.lock().iter().any(|c| c == "session/cancel")
                    });
                    return Ok(json!({"stopReason": "end_turn"}));
                }
                if text == "wait" {
                    // Works until cancelled or the client closes the connection; a test that fails before
                    // that is reported at the deadline and does not hang.
                    let peer = self.latest();
                    let deadline = std::time::Instant::now() + Duration::from_secs(60);
                    while !peer.is_closed()
                        && !self.calls.lock().iter().any(|c| c == "session/cancel")
                        && std::time::Instant::now() < deadline
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    return Ok(json!({"stopReason": "cancelled"}));
                }
                self.update(
                    &session,
                    json!({"sessionUpdate": "available_commands_update",
                    "availableCommands": [{"name": "review", "description": "Review", "input": {"hint": "focus"}}]}),
                );
                self.update(
                    &session,
                    json!({"sessionUpdate": "usage_update", "used": 50, "size": 1000,
                    "cost": {"amount": 0.25, "currency": "USD"}}),
                );
                self.update(
                    &session,
                    json!({"sessionUpdate": LIMITS_UPDATE,
                    "limits": [{"window": "five_hour", "usedPercent": 19.0, "resetsMs": 5000.0}]}),
                );
                self.update(&session, json!({"sessionUpdate": "session_info_update", "title": "Lexer fix"}));
                self.say(&session, "Hi");
                self.update(
                    &session,
                    json!({"sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Edit a.rs",
                    "kind": "edit", "status": "completed",
                    "content": [{"type": "diff", "path": "/p/a.rs", "oldText": "a\n", "newText": "b\n"}]}),
                );
                let peer = self.latest();
                let answer = tokio::runtime::Handle::current().block_on(peer.request::<_, Value>(
                    "session/request_permission",
                    json!({"sessionId": session, "toolCall": {"toolCallId": "t1", "title": "Run cargo test",
                            "kind": "execute", "rawInput": {"command": "cargo test"}},
                            "options": [{"optionId": "yes", "name": "Allow", "kind": "allow_once"},
                                        {"optionId": "no", "name": "Reject", "kind": "reject_once"}]}),
                    None,
                ));
                // A test that deletes the task closes the connection while the question waits.
                let Ok(answer) = answer else { return Err((codes::INTERNAL_ERROR, "no answer".into())) };
                let chosen = answer.pointer("/outcome/optionId").and_then(Value::as_str).unwrap_or("none");
                self.say(&session, &format!("chose {chosen}"));
                Ok(json!({"stopReason": "end_turn"}))
            }
            _ => Err((codes::METHOD_NOT_FOUND, method.to_owned())),
        }
    }
}

/// Deletes `id` with its worktree after listing its files, as confirming the deletion does.
async fn delete_with_worktree(mgr: &AgentManager, id: &str) -> IdeResult<()> {
    let listed = mgr.worktree_removal_preview(id).await.unwrap_or_default();
    mgr.delete(id, Some(listed), false).await
}

fn manager(dir: &Path, agent: Arc<FakeAgent>) -> AgentManager {
    manager_at(dir, &dir.join("models.json"), agent)
}

fn manager_at(dir: &Path, models_file: &Path, agent: Arc<FakeAgent>) -> AgentManager {
    manager_at_with_live_tasks(dir, models_file, agent, &HashSet::new())
}

fn manager_at_with_live_tasks(
    dir: &Path,
    models_file: &Path,
    agent: Arc<FakeAgent>,
    externally_live: &HashSet<String>,
) -> AgentManager {
    // These tests speak to FakeAgent, never an installed CLI, including after a provider reload.
    let agents = dir.join("agents");
    provider::set_builtin_command(&agents, None, "claude", Some(&dir.join("missing-claude").to_string_lossy()))
        .unwrap();
    let connector: Connector = Arc::new(move |_spec, _cwd, client, _stderr| {
        let (a, b) = duplex(1 << 20);
        let (ar, aw) = tokio::io::split(a);
        let (br, bw) = tokio::io::split(b);
        let server = Peer::connect_framed(br, bw, agent.clone(), Framing::Lines);
        agent.servers.lock().push(server);
        Ok(Peer::connect_framed(ar, aw, client, Framing::Lines))
    });
    AgentManager::with_connector_and_live(
        AgentPaths {
            project_root: dir.to_path_buf(),
            store_dir: dir.join("store"),
            worktrees_dir: dir.join("worktrees"),
            models_file: models_file.to_path_buf(),
            cli_dir: dir.join("agent-cli"),
            custom_agents_dir: Some(agents),
            // The project is the boundary of the skill walk: nothing above it (such as the
            // user's profile, when temp lives under it) leaks into the test.
            home_dir: Some(dir.to_path_buf()),
            env_secrets: None,
            catalogs: Arc::default(),
        },
        tokio::runtime::Handle::current(),
        connector,
        externally_live,
    )
}

/// Waits up to 5 s for `done`.
async fn until(done: impl Fn() -> bool) {
    for _ in 0..500 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn wait_for(mgr: &AgentManager, id: &str, status: AgentStatus) {
    for _ in 0..500 {
        let task = mgr.task(id).unwrap();
        let (current, busy) = {
            let s = task.state.lock();
            (s.task.status, s.busy)
        };
        // Settled statuses only count once the run is over (a prompt just sent hasn't started).
        let settled = !matches!(status, AgentStatus::Ready | AgentStatus::Failed | AgentStatus::Limited) || !busy;
        if current == status && settled {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let s = mgr.task(id).unwrap().state.lock().task.status;
    panic!("task never reached {status:?} (is {s:?})");
}

/// Shuts `mgr` down and waits until `agent` has seen each of its connections end. A fake still
/// waiting for an answer holds a blocking thread until its side reads that end; a test that
/// returned first would drop the runtime, and the drop waits for that thread forever.
async fn shut_down(mgr: &AgentManager, agent: &FakeAgent) {
    mgr.shutdown();
    let servers = agent.servers.lock().clone();
    for server in servers {
        tokio::time::timeout(Duration::from_secs(5), server.closed())
            .await
            .expect("the agent's side of the connection closes");
    }
}

fn task_file(dir: &Path, id: &str) -> PathBuf {
    dir.join("store").join(format!("{id}.json"))
}

fn saves(path: &Path) -> u32 {
    FILE_WRITES.lock().get(path).copied().unwrap_or(0)
}

fn task_file_copies(id: &str) -> u32 {
    TASK_FILE_COPIES.lock().get(id).copied().unwrap_or(0)
}

/// What a task's file holds: its status and how many entries it has.
fn saved_task(path: &Path) -> Option<(Value, usize)> {
    let file: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some((file["task"]["status"].clone(), file["entries"].as_array()?.len()))
}

/// Shuts the manager down when the test ends, a failed assertion included: a failing test
/// would otherwise never return while its turn is still running.
struct ShutDown<'a>(&'a AgentManager);

impl Drop for ShutDown<'_> {
    fn drop(&mut self) {
        self.0.shutdown();
    }
}

async fn idle_task(mgr: &AgentManager, title: &str) -> AgentTask {
    let request = NewAgentTask {
        prompt: text(title),
        provider: "claude".into(),
        isolation: Isolation::Local,
        idle: true,
        ..Default::default()
    };
    mgr.create(request).await.unwrap()
}

fn saved_title(path: &Path) -> Option<String> {
    let file: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    file["task"]["title"].as_str().map(str::to_owned)
}

/// A task started with `prompt` against a fake agent of its own.
async fn started(dir: &Path, prompt: &str) -> (Arc<FakeAgent>, AgentManager, String) {
    let agent = Arc::new(FakeAgent::default());
    let mgr = manager(dir, agent.clone());
    let task = mgr
        .create(NewAgentTask { prompt: text(prompt), provider: "claude".into(), ..Default::default() })
        .await
        .unwrap();
    (agent, mgr, task.id)
}

/// The ids of the requests task `id` shows unanswered, once there are `n`.
async fn open_requests(mgr: &AgentManager, id: &str, n: usize) -> Vec<u32> {
    for _ in 0..500 {
        let open: Vec<u32> = mgr
            .entries(id, None)
            .unwrap()
            .into_iter()
            .filter_map(|e| match e {
                AgentEntry::Permission { id, chosen: None, .. } => Some(id),
                _ => None,
            })
            .collect();
        if open.len() == n {
            return open;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("task never showed {n} open requests");
}

/// What the card of request `request` records as chosen.
fn chosen(mgr: &AgentManager, id: &str, request: u32) -> Option<String> {
    mgr.entries(id, None)
        .unwrap()
        .into_iter()
        .find_map(|e| match e {
            AgentEntry::Permission { id, chosen, .. } if id == request => Some(chosen),
            _ => None,
        })
        .flatten()
}

/// The agent's answers to the requests it sent aside, by label.
fn aside_answers(agent: &FakeAgent) -> Vec<(String, Value)> {
    let mut answers = agent.aside.lock().clone();
    answers.sort_by(|a, b| a.0.cmp(&b.0));
    answers
}

fn cancelled() -> Value {
    json!({"outcome": {"outcome": "cancelled"}})
}
