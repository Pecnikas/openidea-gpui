//! Codex over `codex app-server`: JSON-RPC (v2 threads and turns) on the child's stdio,
//! translated to and from ACP. A codex thread is an ACP session; a subagent's thread is
//! a subagent session of the thread that spawned it.

pub(crate) mod commands;
mod discover;
mod events;
mod powershell;
mod prompt;
mod requests;
mod session;
mod terminals;
#[cfg(test)]
mod tests;
mod translate;
mod trust;
mod turn;

use super::Shim;
use crate::acp::AUTH_REQUIRED;
use crate::providers::provider::ProviderSpec;
pub(crate) use discover::{builtin_commands, discover};
use ide_jsonrpc::{Framing, Handler, Peer, RpcError, codes};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use translate::{ModelInfo, Settings};

/// Notifications codex need not send: the client builds diffs from the items.
const OPT_OUT: [&str; 1] = ["turn/diff/updated"];

/// A running command's output is sent at most this often.
const OUTPUT_EVERY: Duration = Duration::from_millis(200);

/// How long a `session/cancel` with no turn running still stops the prompt that follows.
const EARLY_CANCEL: Duration = Duration::from_secs(1);

/// How long the client's connection outlives codex.
const EXIT_GRACE: Duration = Duration::from_millis(100);

/// How often running background terminals are listed again: codex announces neither a
/// terminal that outlives its turn nor its end.
#[cfg(not(test))]
const TERMINAL_POLL: Duration = Duration::from_secs(3);

#[cfg(test)]
const TERMINAL_POLL: Duration = Duration::from_millis(20);

#[cfg(not(test))]
const ROLLBACK_WAIT: Duration = Duration::from_secs(5);

#[cfg(test)]
const ROLLBACK_WAIT: Duration = Duration::from_millis(250);

/// How long closing the connection waits for codex to stop the background terminals.
const TERMINAL_CLEAN: Duration = Duration::from_secs(3);

/// What a thread's name is asked for with, after its first turn.
const NAME_PROMPT: &str = "Name this conversation for a list of tasks: a short title of at most six words, in the \
    language the user writes in. Reply with the title only, without quotes or a closing period.";

pub(crate) fn connect(
    spec: &ProviderSpec,
    cwd: &Path,
    client: Arc<dyn Handler>,
    on_stderr: Box<dyn Fn(String) + Send + Sync>,
) -> std::io::Result<Peer> {
    attach(client, |events| {
        Peer::spawn_framed(spec.executable(), &spec.args, cwd, &spec.env, events, on_stderr, Framing::Lines)
    })
}

/// Connects `client` to a shim driving the codex connection `connect_codex` opens (it
/// gets the handler for what codex sends). Each side's end closes the other.
fn attach(
    client: Arc<dyn Handler>,
    connect_codex: impl FnOnce(Arc<dyn Handler>) -> std::io::Result<Peer>,
) -> std::io::Result<Peer> {
    let shim = Arc::new(CodexShim {
        runtime: tokio::runtime::Handle::current(),
        codex: OnceLock::new(),
        client: OnceLock::new(),
        state: Mutex::new(State::default()),
        models: tokio::sync::Mutex::new(None),
        skills: tokio::sync::Mutex::new(()),
    });
    let codex = connect_codex(Arc::new(CodexEvents(Arc::downgrade(&shim))))?;
    let _ = shim.codex.set(codex.clone());
    let ours = super::serve(shim.clone(), client);
    let to_client = shim.client.get().cloned().expect("serve attaches the client");
    {
        let (shim, codex, to_client) = (shim.clone(), codex.clone(), to_client.clone());
        tokio::spawn(async move {
            codex.closed().await;
            shim.codex_gone();
            // Answers already on their way (the turn that just ended) go out first.
            tokio::time::sleep(EXIT_GRACE).await;
            to_client.kill();
        });
    }
    tokio::spawn(async move {
        to_client.closed().await;
        // Background terminals run in process groups of their own: stopping codex alone
        // would leave them running with nothing left to report or stop them.
        let threads: Vec<String> = shim.state.lock().threads.keys().cloned().collect();
        shim.clean_terminals(&threads).await;
        codex.kill();
    });
    Ok(ours)
}

struct CodexShim {
    runtime: tokio::runtime::Handle,
    codex: OnceLock<Peer>,
    client: OnceLock<Peer>,
    state: Mutex<State>,
    /// `model/list`, fetched once.
    models: tokio::sync::Mutex<Option<Arc<Vec<ModelInfo>>>>,
    /// Keep skill snapshots in request order, including invalidations during session setup.
    skills: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct State {
    initialized: bool,
    /// By codex thread id, which is also the ACP session id.
    threads: HashMap<String, Thread>,
    /// The last `account/rateLimits/updated` snapshot.
    rate_limits: Option<Value>,
    /// Project trust has been checked (and, when needed, asked about) on this connection.
    trust_checked: HashSet<String>,
    /// Codex exited.
    gone: bool,
}

impl State {
    /// A stopping subagent can spawn more workers while its turn winds down.
    fn subagent_tree(&self, roots: &[&str]) -> Vec<String> {
        let mut pending = roots.to_vec();
        let mut seen = HashSet::new();
        while let Some(id) = pending.pop() {
            if self.threads.get(id).is_some_and(|t| t.parent.is_some()) && seen.insert(id) {
                pending.extend(
                    self.threads
                        .iter()
                        .filter(|(_, t)| t.parent.as_deref() == Some(id))
                        .map(|(child, _)| child.as_str()),
                );
            }
        }
        seen.into_iter().map(str::to_owned).collect()
    }
}

#[derive(Default)]
struct Thread {
    /// The session whose agent spawned this one (a subagent's thread).
    parent: Option<String>,
    /// What turns run with (sessions of their own only).
    settings: Option<Settings>,
    cwd: Option<String>,
    /// Rollback must interrupt any new turn this thread starts.
    stopping: bool,
    /// The turn running now.
    turn: Option<String>,
    /// The last turn that completed.
    completed: Option<String>,
    /// The `session/prompt` waiting for its turn to end.
    prompt: Option<PendingPrompt>,
    /// The current turn's tool items, for approval titles.
    items: HashMap<String, Value>,
    /// Output of running commands, by item id.
    outputs: HashMap<String, Output>,
    /// Items whose text was streamed (their completion doesn't repeat it).
    streamed: HashSet<String>,
    /// Kind and item of the text chunk sent last, while nothing else followed it.
    last_chunk: Option<(&'static str, String)>,
    /// The last error reported for the running turn.
    error: Option<Value>,
    /// A `session/cancel` that came with no turn running: it can overtake the
    /// `session/prompt` sent just before it.
    early_cancel: Option<Instant>,
    /// The latest agent message (a subagent's answer).
    answer: String,
    /// The latest `thread/tokenUsage/updated` payload, for the `/status` command.
    token_usage: Option<Value>,
    /// The thread has a name.
    named: bool,
    /// Running background terminals of this session and its subagents, by task id:
    /// `(thread, processId)`.
    terminals: HashMap<String, (String, String)>,
    /// The background tasks reported last.
    shown_tasks: Vec<Value>,
    /// The background terminals are being followed; `relist` asks for another listing.
    watching: bool,
    relist: bool,
    /// A name is being asked for.
    naming: bool,
}

struct PendingPrompt {
    done: oneshot::Sender<(Value, Option<Value>)>,
    /// Known once `turn/start` answers or `turn/started` arrives.
    turn: Option<String>,
    /// Cancelled before the turn was known: interrupt it as soon as it is.
    cancel: bool,
}

struct Output {
    text: String,
    sent: Instant,
}

/// Receives what codex sends.
struct CodexEvents(Weak<CodexShim>);

impl Handler for CodexEvents {
    fn on_notification(&self, method: &str, params: Value) {
        if let Some(shim) = self.0.upgrade() {
            shim.on_codex_notification(method, &params);
        }
    }

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        let shim = self.0.upgrade().ok_or((codes::INTERNAL_ERROR, "closed".to_owned()))?;
        shim.on_codex_request(method, &params)
    }
}

impl Shim for CodexShim {
    fn attach(&self, client: Peer) {
        let _ = self.client.set(client);
    }
}

impl Handler for CodexShim {
    fn on_notification(&self, method: &str, params: Value) {
        if method == "session/cancel"
            && let Some(session) = params.get("sessionId").and_then(Value::as_str)
        {
            self.cancel(session);
        }
    }

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        self.on_request_with_data(method, params).map_err(|(code, message, _)| (code, message))
    }

    fn on_request_with_data(&self, method: &str, params: Value) -> Result<Value, (i64, String, Option<Value>)> {
        self.runtime.block_on(self.handle(method, params)).map_err(|e| (e.code, e.message, e.data))
    }
}

/// The `error` of an ACP response.
#[derive(Debug)]
struct ResponseError {
    code: i64,
    message: String,
    data: Option<Value>,
}

fn error(code: i64, message: impl Into<String>) -> ResponseError {
    ResponseError { code, message: message.into(), data: None }
}

fn invalid(message: impl Into<String>) -> ResponseError {
    error(codes::INVALID_PARAMS, message)
}

/// A failed codex request, for the ACP client.
fn from_codex(e: RpcError) -> ResponseError {
    match e {
        RpcError::Server { code, message, data } => {
            // Protocol errors can list method names containing "auth"; they are not sign-in failures.
            let protocol = matches!(
                code,
                codes::PARSE_ERROR | codes::INVALID_REQUEST | codes::METHOD_NOT_FOUND | codes::INVALID_PARAMS
            );
            let code = if !protocol && crate::acp::auth_required(code, &message) { AUTH_REQUIRED } else { code };
            ResponseError { code, message, data }
        }
        RpcError::Closed => error(codes::INTERNAL_ERROR, "Codex exited"),
        e => error(codes::INTERNAL_ERROR, e.to_string()),
    }
}

fn str_param<'a>(params: &'a Value, key: &str) -> Result<&'a str, ResponseError> {
    params.get(key).and_then(Value::as_str).ok_or_else(|| invalid(format!("missing {key}")))
}

/// Fills a `thread/start`/`thread/resume`/`thread/fork` request's `config` with the session's
/// MCP servers and its staged skills: the off ones, by path (`skills.config` entries with
/// `enabled = false`, which the CLI honors for the copies it discovers natively too).
fn apply_thread_config(params: &Value, request: &mut Value) {
    let mut config = translate::mcp_config(params).unwrap_or_else(|| json!({}));
    let off: Vec<Value> = params
        .pointer("/_meta/openidea/skills/codexOff")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let path = entry.get(1)?.as_str()?;
            Some(json!({ "path": path, "enabled": false }))
        })
        .collect();
    if !off.is_empty()
        && let Some(map) = config.as_object_mut()
    {
        map.insert("skills".into(), json!({ "config": off }));
    }
    if let Some(mem) = params.pointer("/_meta/openidea/memory")
        && let Some(map) = config.as_object_mut()
    {
        let mut mem_cfg = serde_json::Map::new();
        if let Some(use_m) = mem.get("codexUseMemories").and_then(Value::as_bool) {
            mem_cfg.insert("use_memories".into(), json!(use_m));
        }
        if let Some(gen_m) = mem.get("codexGenerateMemories").and_then(Value::as_bool) {
            mem_cfg.insert("generate_memories".into(), json!(gen_m));
        }
        if !mem_cfg.is_empty() {
            map.insert("memories".into(), Value::Object(mem_cfg));
        }
        if let Some(dev) = mem.get("codexDeveloperInstructions").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            map.insert("developer_instructions".into(), json!(dev));
        }
    }
    if !config.as_object().is_some_and(|m| m.is_empty()) {
        request["config"] = config;
    }
    // The workspace's other roots join the thread's own: they are where `workspace-write`
    // may write and what the model is told the workspace holds.
    if let Some(extra) = params.get("additionalDirectories").and_then(Value::as_array).filter(|a| !a.is_empty())
        && let Some(cwd) = params.get("cwd").filter(|c| c.is_string())
    {
        request["runtimeWorkspaceRoots"] = std::iter::once(cwd).chain(extra).cloned().collect();
    }
}

impl CodexShim {
    fn codex(&self) -> &Peer {
        self.codex.get().expect("attached before any message")
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, ResponseError> {
        self.codex().request(method, params, None).await.map_err(from_codex)
    }

    fn warning(&self, message: impl Into<String>) {
        if let Some(client) = self.client.get() {
            let _ = client.notify(crate::acp::openidea::WARNING_NOTIFICATION, json!({ "message": message.into() }));
        }
    }

    async fn handle(&self, method: &str, params: Value) -> Result<Value, ResponseError> {
        match method {
            "initialize" => self.initialize().await,
            "session/new" => self.new_session(&params).await,
            "session/load" => self.load_session(&params).await,
            "session/fork" => self.fork_session(&params).await,
            "session/set_config_option" => self.set_config(&params).await,
            "session/prompt" => self.prompt(&params).await,
            "_openidea/steer" => self.steer(&params).await,
            "_openidea/rollback" => self.rollback(&params).await,
            "_openidea/stop_task" => self.stop_task(&params).await,
            "session/close" => self.close(&params).await,
            _ => Err(error(codes::METHOD_NOT_FOUND, format!("unsupported method {method}"))),
        }
    }

    fn say(&self, session: &str, text: impl AsRef<str>) {
        self.emit(session, translate::chunk("agent_message_chunk", text.as_ref()));
    }

    fn interrupt(&self, session: &str, turn: &str) {
        let codex = self.codex().clone();
        let params = json!({ "threadId": session, "turnId": turn });
        self.runtime.spawn(async move {
            if let Err(e) = codex.request::<_, Value>("turn/interrupt", params, None).await {
                tracing::warn!("codex: interrupting the turn failed: {e}");
            }
        });
    }

    /// Whether `thread` is a main thread running a turn nobody asked us for: codex started it
    /// itself after a turn ended, for example when a background terminal reported back.
    fn autonomous_turn(&self, thread: &str) -> bool {
        self.state.lock().threads.get(thread).is_some_and(|t| t.parent.is_none() && t.prompt.is_none())
    }

    /// Turn `turn` of `session` is known: from `turn/start`'s answer, or `started` with
    /// `turn/started`. Codex rejects an interrupt until it has started the turn, so a
    /// stop that came earlier waits for that.
    fn turn_known(&self, session: &str, turn: &str, started: bool) {
        let mut state = self.state.lock();
        let Some(t) = state.threads.get_mut(session) else { return };
        if t.completed.as_deref() == Some(turn) {
            return;
        }
        if started {
            if t.stopping && t.turn.as_deref() != Some(turn) {
                self.interrupt(session, turn);
            }
            t.turn = Some(turn.to_owned());
        }
        let Some(p) = t.prompt.as_mut() else { return };
        if p.turn.is_none() {
            p.turn = Some(turn.to_owned());
        }
        if started && p.turn.as_deref() == Some(turn) && std::mem::take(&mut p.cancel) {
            self.interrupt(session, turn);
        }
    }

    fn codex_gone(&self) {
        let mut state = self.state.lock();
        state.gone = true;
        for t in state.threads.values_mut() {
            t.prompt = None;
        }
    }

    fn emit(&self, session: &str, update: Value) {
        if let Some(client) = self.client.get() {
            let _ = client.notify("session/update", json!({ "sessionId": session, "update": update }));
        }
    }
}
