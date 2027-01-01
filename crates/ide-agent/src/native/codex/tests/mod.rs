//! The Codex shim against codex transcripts: frames recorded from the real
//! `codex app-server` (`record_codex_fixtures`, ignored) or written by hand where a
//! recording isn't possible, played back by a fake codex.
//!
//! A transcript is JSONL: a `{"type":"meta",…}` line, then `{"dir":"out","frame":…}` for
//! each frame the shim sent and `{"dir":"in","frame":…}` for each frame codex sent.

mod commands;
mod discovery;
mod reconnect;
mod rollback;
mod sessions;
mod settings;
mod terminals;
mod translate;

use super::attach;
use crate::native::codex::translate::{EFFORT, MODE, MODEL, ModelInfo, SERVICE_TIER, models_of};
use ide_jsonrpc::{Framing, Handler, Peer, RpcError, codes};
use parking_lot::Mutex;
use rollback::rollback_child;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

fn models() -> Vec<ModelInfo> {
    models_of(&json!({"data": [
        {"id": "big", "model": "big", "displayName": "Big", "description": "d", "hidden": false, "isDefault": true,
         "defaultReasoningEffort": "low",
         "supportedReasoningEfforts": [{"reasoningEffort": "low", "description": "fast"}, {"reasoningEffort": "xhigh", "description": ""}]},
        {"id": "plain", "model": "plain-slug", "displayName": "", "description": "", "hidden": false, "isDefault": false,
         "supportedReasoningEfforts": []},
        {"id": "secret", "model": "secret", "displayName": "S", "description": "", "hidden": true, "isDefault": false,
         "supportedReasoningEfforts": []}
    ]}))
}

// ---- Transcripts ---------------------------------------------------------------------

/// The ACP client: records updates and answers permission requests in order.
#[derive(Default)]
struct Client {
    updates: Mutex<Vec<Value>>,
    warnings: Mutex<Vec<Value>>,
    asked: Mutex<Vec<Value>>,
    /// Option ids to choose; `None` (or none left) cancels.
    answers: Mutex<VecDeque<Option<&'static str>>>,
}

impl Handler for Client {
    fn on_notification(&self, method: &str, params: Value) {
        if method == "session/update" {
            self.updates.lock().push(params);
        } else if method == "_openidea/warning" {
            self.warnings.lock().push(params);
        }
    }

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        assert_eq!(method, "session/request_permission");
        self.asked.lock().push(params);
        Ok(match self.answers.lock().pop_front().flatten() {
            Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        })
    }
}

impl Client {
    /// The updates of `session`, as `(sessionUpdate, update)`.
    fn of(&self, session: &str) -> Vec<Value> {
        self.updates.lock().iter().filter(|u| u["sessionId"] == session).map(|u| u["update"].clone()).collect()
    }

    /// The text of the `kind` chunks of `session`.
    fn text(&self, session: &str, kind: &str) -> String {
        self.of(session)
            .iter()
            .filter(|u| u["sessionUpdate"] == kind)
            .filter_map(|u| u.pointer("/content/text").and_then(Value::as_str).map(str::to_owned))
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn questions_share_one_card_and_keep_their_ids() {
    let client = Arc::new(Client::default());
    client.answers.lock().extend([Some(r#"{"first":["One"],"second":["Two","Custom"]}"#), None, Some("invalid")]);
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(theirs);
    let codex = Peer::connect_framed(read, write, Arc::new(ide_jsonrpc::NoopHandler), Framing::Lines);
    let acp = attach(client.clone(), |events| {
        let (read, write) = tokio::io::split(ours);
        Ok(Peer::connect_framed(read, write, events, Framing::Lines))
    })
    .unwrap();
    let params = json!({"threadId": "s", "itemId": "q", "questions": [
        {"id": "first", "question": "Which?", "options": [{"label": "One", "description": "First"}]},
        {"id": "second", "question": "Which?", "multiSelect": true, "options": [{"label": "Two"}]}
    ]});
    for expected in
        [json!({"first": {"answers": ["One"]}, "second": {"answers": ["Two", "Custom"]}}), json!({}), json!({})]
    {
        let reply: Value = codex.request("item/tool/requestUserInput", params.clone(), None).await.unwrap();
        assert_eq!(reply, json!({"answers": expected}));
    }
    let asked = client.asked.lock();
    assert_eq!(asked.len(), 3);
    let questions = &asked[0]["toolCall"]["_meta"]["questions"];
    assert_eq!(questions.as_array().unwrap().len(), 2);
    assert_eq!(questions[0]["answerKey"], "first");
    assert_eq!(questions[1]["answerKey"], "second");
    assert_eq!(questions[0]["options"][0]["description"], "First");
    acp.kill();
    codex.kill();
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Scenario {
    AuthFailure,
    Command(&'static str),
    Compact,
    PlanThenPrompt,
    PlanToggleThenPrompt,
    Interrupt,
    Resume,
    Steer,
    Simple,
    MultiTurn,
    ServiceTier {
        first: Option<bool>,
        second: Option<bool>,
    },
    Approvals,
    UsageLimit,
    Subagent,
    SubagentRollback,
    /// Chooses the mode, then sends one prompt.
    Mode(&'static str),
}

impl Scenario {
    fn file(self) -> &'static str {
        match self {
            Scenario::AuthFailure => "auth_failure",
            Scenario::Command(_) => "simple",
            Scenario::Compact => "simple",
            Scenario::PlanThenPrompt => "simple",
            Scenario::PlanToggleThenPrompt => "simple",
            Scenario::Interrupt => "interrupt",
            Scenario::Resume => "resume",
            Scenario::Steer => "steer",
            Scenario::Simple => "simple",
            Scenario::MultiTurn => "multi_turn",
            Scenario::ServiceTier { .. } => "multi_turn",
            Scenario::Approvals => "approvals",
            Scenario::UsageLimit => "usage_limit",
            Scenario::Subagent => "subagent",
            Scenario::SubagentRollback => "subagent_rollback",
            Scenario::Mode(_) => "simple",
        }
    }
}

/// What a scenario's ACP requests returned, by label.
type Results = Vec<(&'static str, Result<Value, RpcError>)>;

fn result<'a>(results: &'a Results, label: &str) -> &'a Result<Value, RpcError> {
    &results.iter().find(|(l, _)| *l == label).unwrap_or_else(|| panic!("no {label}")).1
}

async fn request(acp: &Peer, method: &str, params: Value) -> Result<Value, RpcError> {
    acp.request(method, params, None).await
}

fn text(t: &str) -> Value {
    json!([{ "type": "text", "text": t }])
}

/// Drives the shim over ACP. `thread` is the thread a resume loads.
async fn drive(scenario: Scenario, acp: &Peer, client: &Client, cwd: &str, thread: Option<&str>) -> Results {
    let mut out: Results = Vec::new();
    out.push((
        "initialize",
        request(acp, "initialize", json!({ "protocolVersion": 1, "clientCapabilities": {} })).await,
    ));
    if scenario == Scenario::Resume {
        let thread = thread.expect("a thread to resume");
        out.push((
            "load",
            request(acp, "session/load", json!({ "sessionId": thread, "cwd": cwd, "mcpServers": [] })).await,
        ));
        out.push((
            "fork",
            request(acp, "session/fork", json!({ "sessionId": thread, "cwd": cwd, "mcpServers": [] })).await,
        ));
        out.push(("rollback", request(acp, "_openidea/rollback", json!({ "sessionId": thread, "turns": 1 })).await));
        out.push(("close", request(acp, "session/close", json!({ "sessionId": thread })).await));
        return out;
    }
    let new = request(acp, "session/new", json!({ "cwd": cwd, "mcpServers": [] })).await;
    let session = new.as_ref().ok().and_then(|v| v["sessionId"].as_str()).unwrap_or_default().to_owned();
    out.push(("new", new));
    let prompt = |t: &str| json!({ "sessionId": session, "prompt": text(t) });
    let set = |id: &str, value: &str| json!({ "sessionId": session, "configId": id, "value": value });
    match scenario {
        Scenario::AuthFailure | Scenario::Simple | Scenario::UsageLimit | Scenario::Subagent => {
            out.push(("prompt", request(acp, "session/prompt", prompt("Reply with the single word: hi")).await));
        }
        Scenario::SubagentRollback => {
            out.push(("prompt", request(acp, "session/prompt", prompt("Spawn a worker")).await));
            out.push((
                "rollback",
                request(acp, "_openidea/rollback", rollback_child(&session, &load(scenario.file()).meta["child"]))
                    .await,
            ));
        }
        Scenario::Compact => {
            out.push(("prompt", request(acp, "session/prompt", prompt("/compact")).await));
        }
        Scenario::Command(command) => {
            out.push(("prompt", request(acp, "session/prompt", prompt(command)).await));
        }
        Scenario::PlanThenPrompt => {
            out.push(("plan", request(acp, "session/prompt", prompt("/plan")).await));
            out.push(("prompt", request(acp, "session/prompt", prompt("Reply with the single word: hi")).await));
        }
        Scenario::PlanToggleThenPrompt => {
            out.push(("plan", request(acp, "session/prompt", prompt("/plan")).await));
            out.push(("default", request(acp, "session/prompt", prompt("/plan")).await));
            out.push(("prompt", request(acp, "session/prompt", prompt("Reply with the single word: hi")).await));
        }
        Scenario::Interrupt => {
            out.push(("mode", request(acp, "session/set_config_option", set(MODE, "read-only")).await));
            let running = {
                let (acp, p) = (acp.clone(), prompt("Count to five."));
                tokio::spawn(async move { request(&acp, "session/prompt", p).await })
            };
            acp.notify("session/cancel", json!({ "sessionId": session })).unwrap();
            out.push(("prompt", running.await.unwrap()));
        }
        Scenario::Steer => {
            let running = {
                let (acp, p) = (acp.clone(), prompt("Count to five."));
                tokio::spawn(async move { request(&acp, "session/prompt", p).await })
            };
            let mut steered = Err(RpcError::Timeout);
            for _ in 0..200 {
                steered = request(
                    acp,
                    "_openidea/steer",
                    json!({ "sessionId": session, "prompt": text("Count to three instead.") }),
                )
                .await;
                match &steered {
                    Err(RpcError::Server { message, .. }) if message.contains("no turn") => {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    _ => break,
                }
            }
            out.push(("steer", steered));
            acp.notify("session/cancel", json!({ "sessionId": session })).unwrap();
            out.push(("prompt", running.await.unwrap()));
        }
        Scenario::MultiTurn => {
            out.push(("first", request(acp, "session/prompt", prompt("Reply with: one")).await));
            out.push(("model", request(acp, "session/set_config_option", set(MODEL, "gpt-5.5")).await));
            out.push(("effort", request(acp, "session/set_config_option", set(EFFORT, "high")).await));
            out.push(("second", request(acp, "session/prompt", prompt("Reply with: two")).await));
        }
        Scenario::ServiceTier { first, second } => {
            for (label, choice) in [("first", first), ("second", second)] {
                if let Some(fast) = choice {
                    request(acp, "session/set_config_option", set(SERVICE_TIER, if fast { "true" } else { "false" }))
                        .await
                        .expect("the model advertises Fast");
                }
                out.push((label, request(acp, "session/prompt", prompt("Reply with: hi")).await));
            }
        }
        Scenario::Approvals => {
            client.answers.lock().extend([Some("accept"), None]);
            out.push(("prompt", request(acp, "session/prompt", prompt("Run `touch b.txt`, then write a.txt.")).await));
        }
        Scenario::Mode(mode) => {
            out.push(("mode", request(acp, "session/set_config_option", set(MODE, mode)).await));
            out.push(("prompt", request(acp, "session/prompt", prompt("Reply with the single word: hi")).await));
        }
        Scenario::Resume => unreachable!(),
    }
    out
}

struct Transcript {
    meta: Value,
    /// `(sent by the shim, frame)`.
    frames: Vec<(bool, Value)>,
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex")
}

fn load(name: &str) -> Transcript {
    let text = std::fs::read_to_string(fixture_dir().join(format!("{name}.jsonl"))).unwrap();
    let mut lines = text.lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str::<Value>(l).unwrap());
    let meta = lines.next().unwrap();
    assert_eq!(meta["type"], "meta");
    let frames = lines.map(|l| (l["dir"] == "out", l["frame"].clone())).collect();
    Transcript { meta, frames }
}

/// The simple fixture through session setup. Local commands add only the app-server calls
/// they need after it; turn commands keep the fixture's turn notifications.
fn command_transcript(calls: &[(&'static str, Value)]) -> Transcript {
    let mut transcript = load(Scenario::Simple.file());
    let prompt = transcript
        .frames
        .iter()
        .position(|(out, frame)| *out && frame["method"] == "turn/start")
        .expect("the scenario starts a turn");
    transcript.frames.truncate(prompt);
    transcript.frames.push((true, json!({ "id": 4, "method": "skills/list" })));
    transcript.frames.push((false, json!({ "id": 4, "result": { "data": [] } })));
    for (index, (method, result)) in calls.iter().enumerate() {
        let id = 10 + index;
        transcript.frames.push((true, json!({ "id": id, "method": method })));
        transcript.frames.push((false, json!({ "id": id, "result": result })));
    }
    transcript
}

fn turn_command_transcript(method: &str) -> Transcript {
    let mut transcript = load(Scenario::Simple.file());
    let start = transcript
        .frames
        .iter_mut()
        .find(|(out, frame)| *out && frame["method"] == "turn/start")
        .expect("the scenario starts a turn");
    start.1["method"] = json!(method);
    transcript
}

/// Plays codex: waits for each frame the shim should send, sends what codex sent.
/// Returns the frames the shim sent.
async fn play<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(
    t: &Transcript,
    read: R,
    mut write: W,
) -> (Vec<Value>, R, W) {
    let mut lines = BufReader::new(read).lines();
    let mut ids: HashMap<String, Value> = HashMap::new();
    let mut sent = Vec::new();
    for (out, frame) in &t.frames {
        if *out {
            let actual: Value = loop {
                let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
                    .await
                    .unwrap_or_else(|_| panic!("the shim didn't send {frame}"))
                    .unwrap()
                    .unwrap_or_else(|| panic!("the shim closed before {frame}"));
                let actual: Value = serde_json::from_str(&line).unwrap();
                // Older recordings predate config inspection, skill discovery, thread naming and
                // background terminals; play an unsupported server.
                let method = actual["method"].as_str().unwrap_or_default();
                let unrecorded = matches!(method, "config/read" | "skills/list" | "thread/sample")
                    || method.starts_with("thread/backgroundTerminals/");
                if unrecorded && frame["method"] != method {
                    let reply = json!({ "id": actual["id"], "error": { "code": -32601, "message": "unsupported" } });
                    write.write_all(format!("{reply}\n").as_bytes()).await.unwrap();
                    continue;
                }
                break actual;
            };
            match frame.get("method") {
                Some(method) => {
                    assert_eq!(actual.get("method"), Some(method), "expected {frame}, got {actual}");
                    if let Some(id) = frame.get("id") {
                        ids.insert(id.to_string(), actual["id"].clone());
                    }
                }
                None => {
                    assert_eq!(actual.get("id"), frame.get("id"), "expected {frame}, got {actual}");
                    assert_eq!(actual.get("result"), frame.get("result"), "expected {frame}, got {actual}");
                }
            }
            sent.push(actual);
        } else {
            let mut frame = frame.clone();
            if frame.get("method").is_none()
                && let Some(id) = frame.get("id").and_then(|id| ids.get(&id.to_string()))
            {
                frame["id"] = id.clone();
            }
            let mut line = serde_json::to_vec(&frame).unwrap();
            line.push(b'\n');
            write.write_all(&line).await.unwrap();
        }
    }
    (sent, lines.into_inner().into_inner(), write)
}

/// Runs `scenario` against its transcript; returns the ACP results, the client and
/// the frames the shim sent.
async fn replay(scenario: Scenario) -> (Results, Arc<Client>, Vec<Value>, Value) {
    let (results, client, sent, meta, _codex) = replay_transcript(scenario, load(scenario.file())).await;
    (results, client, sent, meta)
}

/// Both connections of a replay, which stay open while it is held.
type CodexEnd = Box<dyn std::any::Any>;

async fn replay_transcript(scenario: Scenario, t: Transcript) -> (Results, Arc<Client>, Vec<Value>, Value, CodexEnd) {
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (tr, tw) = tokio::io::split(theirs);
    let client = Arc::new(Client::default());
    let acp = attach(client.clone(), |events| {
        let (or, ow) = tokio::io::split(ours);
        Ok(Peer::connect_framed(or, ow, events, Framing::Lines))
    })
    .unwrap();
    let meta = t.meta.clone();
    let player = tokio::spawn(async move { play(&t, tr, tw).await });
    let thread = meta["thread"].as_str();
    let results = tokio::time::timeout(Duration::from_secs(20), drive(scenario, &acp, &client, "/work", thread))
        .await
        .expect("the scenario finished");
    // Codex stays up until the scenario is over.
    let (sent, read, write) = player.await.unwrap();
    (results, client, sent, meta, Box::new((acp, read, write)))
}

fn sent<'a>(frames: &'a [Value], method: &str) -> Vec<&'a Value> {
    frames.iter().filter(|f| f["method"] == method).collect()
}

fn session_of(results: &Results, label: &str) -> String {
    result(results, label).as_ref().unwrap()["sessionId"].as_str().unwrap().to_owned()
}

// ---- Recording -------------------------------------------------------------------------

/// Records the scenarios codex can run here against the real `codex app-server`:
/// `cargo test -p ide-agent record_codex_fixtures -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "runs the real codex"]
async fn record_codex_fixtures() {
    let only = std::env::var("CODEX_SCENARIO").ok();
    let version = std::process::Command::new("codex").arg("--version").output().unwrap();
    let version = String::from_utf8_lossy(&version.stdout).trim().to_owned();
    for scenario in [Scenario::AuthFailure, Scenario::Interrupt, Scenario::Steer, Scenario::Resume] {
        if only.as_deref().is_some_and(|o| o != scenario.file()) {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().canonicalize().unwrap();
        let cwd_s = cwd.to_string_lossy().into_owned();
        let mut meta =
            json!({ "type": "meta", "scenario": scenario.file(), "source": format!("recorded from {version}") });
        let thread = if scenario == Scenario::Resume {
            // A thread with one (stopped) turn, made by another codex process.
            let prompt = "Count to five.";
            let (client, acp, _log) = live(&cwd);
            request(&acp, "initialize", json!({ "protocolVersion": 1 })).await.unwrap();
            let new = request(&acp, "session/new", json!({ "cwd": cwd_s, "mcpServers": [] })).await.unwrap();
            let id = new["sessionId"].as_str().unwrap().to_owned();
            let running = {
                let (acp, p) = (acp.clone(), json!({ "sessionId": id, "prompt": text(prompt) }));
                tokio::spawn(async move { request(&acp, "session/prompt", p).await })
            };
            tokio::time::sleep(Duration::from_secs(2)).await;
            acp.notify("session/cancel", json!({ "sessionId": id })).unwrap();
            let _ = running.await;
            drop(client);
            acp.kill();
            meta["thread"] = json!(id);
            meta["prompt"] = json!(prompt);
            Some(id)
        } else {
            None
        };
        let (client, acp, log) = live(&cwd);
        let results = drive(scenario, &acp, &client, &cwd_s, thread.as_deref()).await;
        println!(
            "{}: {:?}",
            scenario.file(),
            results.iter().map(|(l, r)| (l, r.as_ref().map(|_| ()))).collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        acp.kill();
        let home = std::env::var("HOME").unwrap_or_default();
        let mut out = serde_json::to_string(&meta).unwrap() + "\n";
        for line in log.lock().iter() {
            out.push_str(&scrub(line, &[(&cwd_s, "<workspace>"), (&home, "<home>")]));
            out.push('\n');
        }
        std::fs::write(fixture_dir().join(format!("{}.jsonl", scenario.file())), out).unwrap();
        let fork = results.iter().find(|(l, _)| *l == "fork").and_then(|(_, r)| r.as_ref().ok());
        if let Some(fork) = fork.and_then(|f| f["sessionId"].as_str()) {
            // A fork is loaded by a fresh process.
            let (client, acp, _log) = live(&cwd);
            request(&acp, "initialize", json!({ "protocolVersion": 1 })).await.unwrap();
            let loaded =
                request(&acp, "session/load", json!({ "sessionId": fork, "cwd": cwd_s, "mcpServers": [] })).await;
            println!("fork {fork} loaded from a fresh process: {:?}", loaded.map(|_| client.of(fork).len()));
            acp.kill();
        }
    }
}

/// The shim over a real codex, with a tap writing each frame to the returned log.
fn live(cwd: &Path) -> (Arc<Client>, Peer, Arc<Mutex<Vec<String>>>) {
    let log = Arc::new(Mutex::new(Vec::new()));
    let client = Arc::new(Client::default());
    let cwd = cwd.to_path_buf();
    let tap = log.clone();
    let acp = attach(client.clone(), move |events| {
        let mut child = tokio::process::Command::new("codex")
            .arg("app-server")
            .current_dir(&cwd)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let (mut stdin, stdout) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let (tr, mut tw) = tokio::io::split(theirs);
        let out_log = tap.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(tr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                out_log.lock().push(format!("{{\"dir\":\"out\",\"frame\":{line}}}"));
                if stdin.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
            let _ = child.kill().await;
        });
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                tap.lock().push(format!("{{\"dir\":\"in\",\"frame\":{line}}}"));
                if tw.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        let (or, ow) = tokio::io::split(ours);
        Ok(Peer::connect_framed(or, ow, events, Framing::Lines))
    })
    .unwrap();
    (client, acp, log)
}

/// A transcript line without local paths or machine identifiers.
fn scrub(line: &str, paths: &[(&str, &str)]) -> String {
    let mut v: Value = serde_json::from_str(line).unwrap();
    if let Some(p) = v.pointer_mut("/frame/params").and_then(Value::as_object_mut)
        && v_method(line) == Some("remoteControl/status/changed")
    {
        p.insert("serverName".into(), json!("<host>"));
        p.insert("installationId".into(), json!("<installation>"));
    }
    let mut s = v.to_string();
    for (from, to) in paths {
        if !from.is_empty() {
            s = s.replace(from, to);
        }
    }
    s
}

fn v_method(line: &str) -> Option<&str> {
    let at = line.find("\"method\":\"")? + 10;
    line[at..].split('"').next()
}

/// A codex that starts thread `s` and nothing else.
struct PlainServer;

impl Handler for PlainServer {
    fn on_notification(&self, _: &str, _: Value) {}

    fn on_request(&self, method: &str, _: Value) -> Result<Value, (i64, String)> {
        match method {
            "initialize" => Ok(json!({})),
            "model/list" | "skills/list" => Ok(json!({"data": []})),
            "config/read" => Ok(json!({"layers": []})),
            "thread/start" => Ok(json!({"thread": {"id": "s", "turns": []}, "cwd": "/w"})),
            _ => Err((codes::METHOD_NOT_FOUND, method.to_owned())),
        }
    }
}

/// A session over a codex playing [`PlainServer`]; the codex peer and the ACP peer.
async fn plain_session(client: Arc<Client>) -> (Peer, Peer) {
    let (ours, theirs) = tokio::io::duplex(1 << 16);
    let (read, write) = tokio::io::split(theirs);
    let native = Peer::connect_framed(read, write, Arc::new(PlainServer), Framing::Lines);
    let acp = attach(client, |events| {
        let (read, write) = tokio::io::split(ours);
        Ok(Peer::connect_framed(read, write, events, Framing::Lines))
    })
    .unwrap();
    request(&acp, "initialize", json!({})).await.unwrap();
    request(&acp, "session/new", json!({"cwd": "/w", "mcpServers": []})).await.unwrap();
    (native, acp)
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..200 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}
