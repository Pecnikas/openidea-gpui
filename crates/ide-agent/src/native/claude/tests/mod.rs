//! The shim against recorded Claude Code sessions, and its pure translations.
//!
//! Fixtures under `tests/fixtures/claude/` hold what went over the CLI's stdio in a real
//! session driven through the shim: `{"launch": [args]}` starts a process, then
//! `{"from": "shim"|"cli", "msg": …}` frames in order. Replaying plays the CLI's side
//! back, waiting for each frame the shim sends before it sends what followed it.
//! Re-record with `cargo test -p ide-agent record_claude_fixtures -- --ignored` (needs a
//! signed-in `claude`; uses Haiku).

mod discovery;
mod replay;
mod stop;
mod subagents;
mod translate;

use super::{Config, Shim, cli, history};
use crate::native::claude::cli::{Cli, Launch, OnStderr};
use crate::native::claude::launch::strings;
use ide_core::CancellationToken;
use ide_jsonrpc::{Handler, Peer, RpcError};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/claude");

const WAIT: Duration = Duration::from_secs(20);

// ---------- the client side ----------

#[derive(Default)]
struct Seen {
    /// `(sessionId, update)`.
    updates: Vec<(String, Value)>,
    /// `session/request_permission` params.
    asked: Vec<Value>,
    /// Steer notifications: `(method, id, how many updates came before it)`.
    steers: Vec<(String, String, usize)>,
}

struct TestClient {
    seen: Arc<Mutex<Seen>>,
    /// Option ids to choose, in order (`None`: cancel).
    answers: Arc<Mutex<VecDeque<Option<&'static str>>>>,
}

impl Handler for TestClient {
    fn on_notification(&self, method: &str, params: Value) {
        let mut seen = self.seen.lock();
        if method == "session/update" {
            let session = params["sessionId"].as_str().unwrap_or_default().to_owned();
            seen.updates.push((session, params["update"].clone()));
        } else if method.starts_with("_openidea/steer_") {
            let at = seen.updates.len();
            seen.steers.push((method.to_owned(), params["id"].as_str().unwrap_or_default().to_owned(), at));
        }
    }

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        assert_eq!(method, "session/request_permission");
        self.seen.lock().asked.push(params);
        Ok(match self.answers.lock().pop_front().flatten() {
            Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        })
    }
}

struct Harness {
    cli: Arc<dyn Cli>,
    config_dir: PathBuf,
    pending_dir: PathBuf,
    cwd: PathBuf,
    args: Vec<String>,
    client: Peer,
    seen: Arc<Mutex<Seen>>,
    answers: Arc<Mutex<VecDeque<Option<&'static str>>>>,
    /// Against the real CLI.
    recording: bool,
}

impl Harness {
    async fn connect(
        cli: Arc<dyn Cli>,
        config_dir: PathBuf,
        pending_dir: PathBuf,
        cwd: PathBuf,
        args: Vec<String>,
    ) -> Self {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let answers = Arc::new(Mutex::new(VecDeque::new()));
        let config = Config {
            program: "claude".into(),
            args: args.clone(),
            env: Vec::new(),
            config_dir: Some(config_dir.clone()),
            pending_dir: pending_dir.clone(),
            cwd: cwd.clone(),
            remote: false,
        };
        let shim = Shim::new(config, cli.clone(), Arc::new(|line| eprintln!("[claude] {line}")));
        let client = super::super::serve(shim, Arc::new(TestClient { seen: seen.clone(), answers: answers.clone() }));
        let init: Value = client
            .request("initialize", json!({ "protocolVersion": 1, "clientCapabilities": { "subagents": {} } }), None)
            .await
            .unwrap();
        assert_eq!(init["agentCapabilities"]["loadSession"], true);
        Self { cli, config_dir, pending_dir, cwd, args, client, seen, answers, recording: false }
    }

    /// A new connection to the same CLI and directories (the app restarted).
    async fn reconnect(&self) -> Self {
        self.client.kill();
        let h = Self::connect(
            self.cli.clone(),
            self.config_dir.clone(),
            self.pending_dir.clone(),
            self.cwd.clone(),
            self.args.clone(),
        )
        .await;
        Self { recording: self.recording, ..h }
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        tokio::time::timeout(Duration::from_secs(180), self.client.request(method, params, None))
            .await
            .unwrap_or(Err(RpcError::Timeout))
    }

    async fn new_session(&self) -> String {
        let r = self.request("session/new", json!({ "cwd": self.cwd, "mcpServers": [] })).await.unwrap();
        r["sessionId"].as_str().unwrap().to_owned()
    }

    async fn prompt(&self, session: &str, text: &str) -> Result<Value, RpcError> {
        self.request("session/prompt", json!({ "sessionId": session, "prompt": [{ "type": "text", "text": text }] }))
            .await
    }

    fn answer(&self, answers: &[Option<&'static str>]) {
        self.answers.lock().extend(answers.iter().copied());
    }

    /// Waits for the trailing updates of a turn (they are delivered on their own thread).
    async fn settle(&self) {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }

    fn updates(&self, session: &str, kind: &str) -> Vec<Value> {
        self.seen
            .lock()
            .updates
            .iter()
            .filter(|(s, u)| s == session && u["sessionUpdate"] == kind)
            .map(|(_, u)| u.clone())
            .collect()
    }

    fn text(&self, session: &str, kind: &str) -> String {
        self.updates(session, kind).iter().filter_map(|u| u["content"]["text"].as_str()).collect()
    }
}

// ---------- scenarios: recorded against the real CLI, replayed in tests ----------

type Outcome = Vec<(String, Result<Value, String>)>;

fn outcome(label: &str, r: Result<Value, RpcError>) -> (String, Result<Value, String>) {
    let r = r.map_err(|e| match e {
        RpcError::Server { message, data, .. } => format!("{message} {}", data.unwrap_or_default()),
        e => e.to_string(),
    });
    (label.to_owned(), r)
}

async fn simple(h: &Harness) -> (Outcome, String) {
    let s = h.new_session().await;
    let r = h.prompt(&s, "Reply with exactly: hello there").await;
    (vec![outcome("prompt", r)], s)
}

async fn multi_turn(h: &Harness) -> (Outcome, String) {
    let s = h.new_session().await;
    let a = h.prompt(&s, "Remember the word PEACH. Reply with just OK.").await;
    let b = h.prompt(&s, "Which word did I ask you to remember? Reply with just the word.").await;
    (vec![outcome("first", a), outcome("second", b)], s)
}

async fn tool_approval(h: &Harness) -> (Outcome, String) {
    let s = h.new_session().await;
    h.answer(&[Some("allow"), Some("reject")]);
    let r = h
        .prompt(
            &s,
            "Use the Write tool to create notes.txt containing exactly 'one'. Then use the Edit tool to \
             replace 'one' with 'two' in it. One tool at a time, no other tools. If a tool is refused, stop \
             and say so in one sentence.",
        )
        .await;
    (vec![outcome("prompt", r)], s)
}

async fn interrupt(h: &Harness) -> (Outcome, String) {
    let s = h.new_session().await;
    let prompt = h.prompt(&s, "Count from 1 to 300, one number per line.");
    let cancel = async {
        tokio::time::sleep(Duration::from_millis(30)).await;
        h.client.notify("session/cancel", json!({ "sessionId": s })).unwrap();
    };
    let (r, ()) = tokio::join!(prompt, cancel);
    // The session still works.
    let again = h.prompt(&s, "Reply with exactly: still here").await;
    (vec![outcome("cancelled", r), outcome("again", again)], s)
}

fn banana(session: &str) -> Value {
    json!({ "sessionId": session, "id": "s1", "prompt": [{ "type": "text", "text": "Also end your answer with the word BANANA." }] })
}

async fn steer(h: &Harness) -> (Outcome, String) {
    let s = h.new_session().await;
    let prompt = h.prompt(&s, "Run the Bash command `sleep 3 && echo done`, then tell me its output in one line.");
    let steer = async {
        tokio::time::sleep(Duration::from_millis(2500)).await;
        h.request("_openidea/steer", banana(&s)).await
    };
    let (r, steered) = tokio::join!(prompt, steer);
    (vec![outcome("prompt", r), outcome("steer", steered)], s)
}

/// Stops the turn while a steered message waits for the running tool.
async fn steer_stop(h: &Harness) -> (Outcome, String) {
    let s = h.new_session().await;
    let prompt = h.prompt(&s, "Run the Bash command `sleep 5 && echo done`, then tell me its output in one line.");
    let steer_and_stop = async {
        tokio::time::sleep(Duration::from_millis(3000)).await;
        let steered = h.request("_openidea/steer", banana(&s)).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        h.client.notify("session/cancel", json!({ "sessionId": s })).unwrap();
        steered
    };
    let (r, steered) = tokio::join!(prompt, steer_and_stop);
    if h.recording {
        // Long enough for the CLI to run the steered message, had it kept it.
        tokio::time::sleep(Duration::from_secs(8)).await;
    }
    (vec![outcome("prompt", r), outcome("steer", steered)], s)
}

/// Asks Claude to take a steered message at once while it waits for a long tool.
async fn steer_send_now(h: &Harness) -> (Outcome, String) {
    let s = h.new_session().await;
    let prompt = h.prompt(&s, "Run the Bash command `sleep 10 && echo done`, then tell me its output in one line.");
    let steer_then_now = async {
        tokio::time::sleep(Duration::from_millis(3000)).await;
        let steered = h.request("_openidea/steer", banana(&s)).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let now = h.request("_openidea/steer_now", json!({ "sessionId": s, "id": "s1" })).await;
        (steered, now)
    };
    let (r, (steered, now)) = tokio::join!(prompt, steer_then_now);
    if h.recording {
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    (vec![outcome("prompt", r), outcome("steer", steered), outcome("now", now)], s)
}

async fn subagent(h: &Harness) -> (Outcome, String) {
    let s = h.new_session().await;
    h.answer(&[Some("allow"), Some("allow")]);
    let r = h
        .prompt(
            &s,
            "Use the Agent tool exactly once (subagent_type general-purpose, model haiku, run_in_background false) \
             with the prompt: 'Run the Bash command `echo sub` and reply with its output only.' Then tell me \
             what it said.",
        )
        .await;
    if h.recording {
        // A background subagent reports after the turn.
        tokio::time::sleep(Duration::from_secs(8)).await;
    }
    (vec![outcome("prompt", r)], s)
}

/// Prompts, then loads the session in a new connection and prompts again.
async fn resume(h: &Harness) -> (Outcome, String) {
    let s = h.new_session().await;
    let a = h.prompt(&s, "Remember the word MANGO. Reply with just OK.").await;
    h.settle().await;
    let h2 = h.reconnect().await;
    on_reload(&h2, &s);
    let loaded = h2.request("session/load", json!({ "sessionId": s, "cwd": h2.cwd, "mcpServers": [] })).await;
    let b = h2.prompt(&s, "Which word did I ask you to remember? Reply with just the word.").await;
    h2.settle().await;
    // The second connection's updates, for the assertions.
    *h.seen.lock() = std::mem::take(&mut *h2.seen.lock());
    (vec![outcome("first", a), outcome("load", loaded), outcome("second", b)], s)
}

type ScenarioFn = for<'a> fn(&'a Harness) -> Pin<Box<dyn Future<Output = (Outcome, String)> + Send + 'a>>;

const SCENARIOS: &[(&str, ScenarioFn)] = &[
    ("simple", |h| Box::pin(simple(h))),
    ("multi_turn", |h| Box::pin(multi_turn(h))),
    ("tool_approval", |h| Box::pin(tool_approval(h))),
    ("interrupt", |h| Box::pin(interrupt(h))),
    ("steer", |h| Box::pin(steer(h))),
    ("steer_stop", |h| Box::pin(steer_stop(h))),
    ("steer_send_now", |h| Box::pin(steer_send_now(h))),
    ("subagent", |h| Box::pin(subagent(h))),
    ("resume", |h| Box::pin(resume(h))),
];

fn scenario(name: &str) -> ScenarioFn {
    SCENARIOS.iter().find(|(n, _)| *n == name).unwrap().1
}

/// Before a reload in a replay: the session's transcript, as it was recorded.
fn on_reload(h: &Harness, session: &str) {
    let fixture = Path::new(FIXTURES).join("resume.transcript.jsonl");
    if !h.recording && fixture.exists() {
        let dir = h.config_dir.join("projects").join(history::escape(&h.cwd));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::copy(fixture, dir.join(format!("{session}.jsonl"))).unwrap();
    }
}

// ---------- replaying ----------

#[derive(Clone)]
enum Frame {
    Launch(Vec<String>),
    Shim(Value),
    Cli(Value),
}

fn load_fixture(name: &str) -> Vec<Vec<Frame>> {
    let path = Path::new(FIXTURES).join(format!("{name}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut out: Vec<Vec<Frame>> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let v: Value = serde_json::from_str(line).unwrap();
        if let Some(args) = v.get("launch") {
            out.push(vec![Frame::Launch(strings(Some(args)))]);
        } else if let Some(last) = out.last_mut() {
            last.push(match v["from"].as_str() {
                Some("shim") => Frame::Shim(v["msg"].clone()),
                _ => Frame::Cli(v["msg"].clone()),
            });
        }
    }
    out
}

/// What a frame is, for matching the shim's frames to the recorded ones.
fn frame_kind(m: &Value) -> String {
    let sub = m.pointer("/request/subtype").and_then(Value::as_str).unwrap_or_default();
    format!("{}/{sub}", m["type"].as_str().unwrap_or_default())
}

/// Plays the CLI's side of recorded processes.
struct Replay {
    processes: Mutex<VecDeque<Vec<Frame>>>,
    /// What the shim sent, per process.
    sent: Arc<Mutex<Vec<Vec<Value>>>>,
    launched: Mutex<Vec<Vec<String>>>,
    errors: Arc<Mutex<Vec<String>>>,
    /// Each process's kill token.
    kills: Mutex<Vec<CancellationToken>>,
}

impl Cli for Replay {
    fn launch(&self, launch: &Launch, _: OnStderr) -> std::io::Result<cli::CliIo> {
        let mut frames =
            self.processes.lock().pop_front().ok_or_else(|| std::io::Error::other("no more recorded processes"))?;
        if let Some(Frame::Launch(recorded)) = frames.first() {
            // The same flags (the recording passed `--model haiku`; ids differ).
            let flags = |args: &[String]| {
                args.iter().filter(|a| a.starts_with("--") && *a != "--model").cloned().collect::<Vec<_>>()
            };
            if flags(recorded) != flags(&launch.args) {
                self.errors.lock().push(format!("launched with {:?}, recorded {recorded:?}", launch.args));
            }
            frames.remove(0);
        }
        self.launched.lock().push(launch.args.clone());
        let (shim_in, cli_in) = tokio::io::duplex(1 << 20);
        let (mut cli_out, shim_out) = tokio::io::duplex(1 << 20);
        let kill = CancellationToken::new();
        self.kills.lock().push(kill.clone());
        let (sent, errors, token) = (self.sent.clone(), self.errors.clone(), kill.clone());
        sent.lock().push(Vec::new());
        tokio::spawn(async move {
            let mut lines = BufReader::new(cli_in).lines();
            let mut subs: Vec<(String, String)> = Vec::new();
            for frame in frames {
                match frame {
                    Frame::Launch(_) => {}
                    Frame::Cli(msg) => {
                        let mut line = msg.to_string();
                        for (from, to) in &subs {
                            line = line.replace(from.as_str(), to);
                        }
                        if cli_out.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                            return;
                        }
                    }
                    Frame::Shim(expected) => {
                        let got = tokio::select! {
                            l = tokio::time::timeout(WAIT, lines.next_line()) => l,
                            _ = token.cancelled() => return,
                        };
                        let Ok(Ok(Some(line))) = got else {
                            errors.lock().push(format!("the shim never sent {}", frame_kind(&expected)));
                            return;
                        };
                        let got: Value = serde_json::from_str(&line).unwrap();
                        if frame_kind(&got) != frame_kind(&expected) {
                            errors.lock().push(format!("expected {}, the shim sent {line}", frame_kind(&expected)));
                        }
                        for key in ["/request_id", "/uuid"] {
                            if let (Some(from), Some(to)) = (
                                expected.pointer(key).and_then(Value::as_str),
                                got.pointer(key).and_then(Value::as_str),
                            ) && from != to
                            {
                                subs.push((from.to_owned(), to.to_owned()));
                            }
                        }
                        sent.lock().last_mut().unwrap().push(got);
                    }
                }
            }
            // The recorded process lived on until it was stopped.
            loop {
                tokio::select! {
                    l = lines.next_line() => match l {
                        Ok(Some(line)) => {
                            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                                sent.lock().last_mut().unwrap().push(v);
                            }
                        }
                        _ => break,
                    },
                    _ = token.cancelled() => break,
                }
            }
            token.cancelled().await;
            drop(cli_out);
        });
        Ok(cli::CliIo { stdin: Box::pin(shim_in), stdout: Box::pin(shim_out), kill, stop_with_commands: None })
    }
}

struct Replayed {
    h: Harness,
    outcome: Outcome,
    session: String,
    cli: Arc<Replay>,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

impl Replayed {
    fn result(&self, label: &str) -> &Result<Value, String> {
        &self.outcome.iter().find(|(l, _)| l == label).unwrap().1
    }

    fn stop(&self, label: &str) -> String {
        match self.result(label) {
            Ok(v) => v["stopReason"].as_str().unwrap_or_default().to_owned(),
            Err(e) => panic!("{label} failed: {e}"),
        }
    }

    /// The frames the shim sent to process `n`.
    fn sent(&self, n: usize) -> Vec<Value> {
        self.cli.sent.lock()[n].clone()
    }

    /// The steer notifications, without where they came.
    fn steers(&self) -> Vec<(String, String)> {
        self.h.seen.lock().steers.iter().map(|(method, id, _)| (method.clone(), id.clone())).collect()
    }
}

fn replay_cli(processes: Vec<Vec<Frame>>) -> Arc<Replay> {
    Arc::new(Replay {
        processes: Mutex::new(processes.into()),
        sent: Arc::default(),
        launched: Mutex::default(),
        errors: Arc::default(),
        kills: Mutex::default(),
    })
}

async fn replay(name: &str) -> Replayed {
    replay_frames(name, load_fixture(name)).await
}

async fn replay_frames(name: &str, processes: Vec<Vec<Frame>>) -> Replayed {
    let cli = replay_cli(processes);
    let (config, cwd) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let cwd_path = std::fs::canonicalize(cwd.path()).unwrap();
    let h =
        Harness::connect(cli.clone(), config.path().into(), config.path().join("pending"), cwd_path, Vec::new()).await;
    let (outcome, session) = scenario(name)(&h).await;
    h.settle().await;
    assert!(cli.errors.lock().is_empty(), "{name}: {:?}", cli.errors.lock());
    Replayed { h, outcome, session, cli, _dirs: (config, cwd) }
}

// ---------- recording ----------

/// Passes the real CLI's stdio through, keeping what went over it.
struct Recorder {
    log: Arc<Mutex<Vec<Value>>>,
}

impl Cli for Recorder {
    fn launch(&self, launch: &Launch, on_stderr: OnStderr) -> std::io::Result<cli::CliIo> {
        let real = cli::Process.launch(launch, on_stderr)?;
        self.log.lock().push(json!({ "launch": launch.args }));
        let (shim_in, from_shim) = tokio::io::duplex(1 << 20);
        let (mut to_shim, shim_out) = tokio::io::duplex(1 << 20);
        let (log, mut stdin) = (self.log.clone(), real.stdin);
        tokio::spawn(async move {
            let mut lines = BufReader::new(from_shim).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    log.lock().push(json!({ "from": "shim", "msg": v }));
                }
                if stdin.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    break;
                }
                let _ = stdin.flush().await;
            }
        });
        let log = self.log.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(real.stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Ok(v) = serde_json::from_str::<Value>(&line) {
                    log.lock().push(json!({ "from": "cli", "msg": v }));
                }
                if to_shim.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        Ok(cli::CliIo {
            stdin: Box::pin(shim_in),
            stdout: Box::pin(shim_out),
            kill: real.kill,
            stop_with_commands: None,
        })
    }
}

/// Drops what is private or only noise: the account, settings, hooks, the user's skills.
fn scrub(frame: &mut Value) -> bool {
    let Some(msg) = frame.get_mut("msg") else { return true };
    let sub = msg.get("subtype").and_then(Value::as_str).unwrap_or_default().to_owned();
    if msg["type"] == "system" && sub.starts_with("hook_") {
        return false;
    }
    if msg["type"] == "system" && sub == "init" {
        for k in ["tools", "mcp_servers", "slash_commands", "skills", "plugins", "agents", "messaging_socket_path"] {
            if let Some(o) = msg.as_object_mut() {
                o.remove(k);
            }
        }
    }
    if msg["type"] == "system" && sub == "commands_changed" {
        msg["commands"] = json!([{ "name": "review", "description": "Review a pull request", "argumentHint": "" }]);
    }
    if let Some(r) = msg.pointer_mut("/response/response")
        && let Some(o) = r.as_object_mut()
    {
        if o.contains_key("commands") {
            o.insert(
                "commands".into(),
                json!([{ "name": "review", "description": "Review a pull request", "argumentHint": "" },
                       { "name": "init", "description": "Write a CLAUDE.md", "argumentHint": "" }]),
            );
            for k in [
                "agents",
                "account",
                "stored_login_organization_uuid",
                "available_output_styles",
                "user_output_styles_dir",
                "output_style",
            ] {
                o.remove(k);
            }
        }
        if let Some(applied) = o.get("applied").cloned() {
            let model = o.get("effective").and_then(|e| e.get("model")).cloned();
            o.clear();
            o.insert("applied".into(), applied);
            o.insert("effective".into(), json!({ "model": model }));
        }
    }
    strip(msg);
    true
}

/// Signatures, request ids and the like.
fn strip(v: &mut Value) {
    match v {
        Value::Object(o) => {
            o.remove("signature");
            for (_, x) in o.iter_mut() {
                strip(x);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(strip),
        Value::String(s) => {
            if let Some(home) = std::env::var_os("HOME").map(|h| h.to_string_lossy().into_owned())
                && s.contains(&home)
            {
                *s = s.replace(&home, "/home/user");
            }
        }
        _ => {}
    }
}

fn scrub_transcript(path: &Path) -> String {
    let entries = history::read(path).unwrap();
    let mut out = String::new();
    for mut e in entries {
        if !matches!(e["type"].as_str(), Some("user" | "assistant" | "ai-title")) {
            // The chain still needs every link.
            let Some(o) = e.as_object() else { continue };
            if !o.contains_key("uuid") {
                continue;
            }
            e = json!({ "type": e["type"], "uuid": e["uuid"], "parentUuid": e["parentUuid"], "isSidechain": e["isSidechain"] });
        }
        strip(&mut e);
        out.push_str(&e.to_string());
        out.push('\n');
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "drives the real claude CLI (signed in); rewrites the fixtures"]
async fn record_claude_fixtures() {
    let only = std::env::var("CLAUDE_SCENARIO").ok();
    std::fs::create_dir_all(FIXTURES).unwrap();
    for (name, run) in SCENARIOS {
        if only.as_deref().is_some_and(|o| o != *name) {
            continue;
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        let cwd = tempfile::tempdir().unwrap();
        let pending = tempfile::tempdir().unwrap();
        let cwd_path = std::fs::canonicalize(cwd.path()).unwrap();
        let config_dir = cli::config_dir(&[]).unwrap();
        let h = Harness::connect(
            Arc::new(Recorder { log: log.clone() }),
            config_dir.clone(),
            pending.path().into(),
            cwd_path.clone(),
            vec!["--model".into(), "haiku".into()],
        )
        .await;
        let h = Harness { recording: true, ..h };
        let (outcome, session) = run(&h).await;
        h.settle().await;
        h.client.kill();
        tokio::time::sleep(Duration::from_millis(500)).await;
        eprintln!("{name}: {outcome:?}");
        let mut text = String::new();
        for mut frame in log.lock().clone() {
            if scrub(&mut frame) {
                text.push_str(&frame.to_string());
                text.push('\n');
            }
        }
        std::fs::write(Path::new(FIXTURES).join(format!("{name}.jsonl")), text).unwrap();
        if *name == "resume" {
            let path = history::transcript(&config_dir, &cwd_path, &session);
            std::fs::write(Path::new(FIXTURES).join("resume.transcript.jsonl"), scrub_transcript(&path)).unwrap();
        }
    }
}
