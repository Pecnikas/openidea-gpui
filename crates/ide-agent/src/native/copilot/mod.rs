//! GitHub Copilot CLI driven natively over `copilot --headless --no-auto-update --stdio`
//! (`Content-Length`-framed JSON-RPC 2.0, the protocol `@github/copilot-sdk` speaks),
//! behind an in-process ACP endpoint (`Shim`), with automatic fallback to `copilot --acp`
//! whenever the headless protocol is unavailable or incompatible.
//!
//! Driving the headless SDK server unlocks:
//! - Full model catalog discovery (`models.list` + `models.listTokenPriceUnits`), exposing
//!   each model's supported reasoning efforts, tiered context windows (`200K` vs `1M`),
//!   and per-tier token pricing (`Input`, `Output`, `Cache Read`, `Cache Write`);
//! - Per-session `contextTier` (`"default"` | `"long_context"`) on `session.create`,
//!   `session.resume`, and live mid-session `session.model.switchTo`, using Copilot's own
//!   configured defaults (`user.settings.get` / CLI flags, or `"medium"` + `"default"`);
//! - Mid-turn steering (`session.send` with `mode: "immediate"`).

mod catalog;
mod discover;
mod events;
mod models;
mod prompt;
mod session;
#[cfg(test)]
mod tests;
mod title;
mod translate;
mod turn;

use super::Shim;
use crate::acp::AUTH_REQUIRED;
pub(crate) use catalog::CatalogCache;
#[cfg(all(test, unix))]
pub(crate) use catalog::catalog_cache_key;
use discover::is_transient_timeout_or_network_text;
pub(crate) use discover::{
    AcpFallback, acp_fallback_spec, config_dir, connect, discover, fallback_for_rpc_error, headless_args,
    is_missing_binary_error, probe_auth_status,
};
use ide_jsonrpc::{Handler, Peer, RpcError, codes};
use models::{ModelEntry, Settings, UserDefaults};
use parking_lot::Mutex;
use prompt::cleanup_files;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use translate::{EventTranslator, TurnTerminal};

const DISCOVER_TIMEOUT: Duration = if cfg!(test) { Duration::from_secs(5) } else { Duration::from_secs(30) };

const CATALOG_FRESH_FOR: Duration = Duration::from_secs(15 * 60);

const EARLY_CANCEL: Duration = Duration::from_secs(2);

const EXIT_GRACE: Duration = Duration::from_millis(100);

const TITLE_TIMEOUT: Duration = if cfg!(test) { Duration::from_secs(5) } else { Duration::from_secs(20) };

const TITLE_SYSTEM_PROMPT: &str = "Name this task for a sidebar list. Reply with only a short, specific title \
    (3 to 6 words, sentence case) in the language the user writes in. Preserve product names, technical terms, and \
    identifiers. Drop filler like \"help with\" or \"question about\". No quotes, markdown, or trailing punctuation.";

#[cfg(test)]
pub(super) fn attach(
    client: Arc<dyn Handler>,
    connect_copilot: impl FnOnce(Arc<dyn Handler>) -> std::io::Result<Peer>,
) -> std::io::Result<Peer> {
    attach_with_context(client, Vec::new(), None, Arc::default(), connect_copilot)
}

pub(super) fn attach_with_context(
    client: Arc<dyn Handler>,
    args: Vec<String>,
    cache_key: Option<String>,
    catalog_cache: Arc<CatalogCache>,
    connect_copilot: impl FnOnce(Arc<dyn Handler>) -> std::io::Result<Peer>,
) -> std::io::Result<Peer> {
    let runtime = tokio::runtime::Handle::current();
    let shim = Arc::new_cyclic(|me| CopilotShim {
        me: me.clone(),
        runtime,
        args,
        cache_key,
        catalog_cache,
        copilot: OnceLock::new(),
        client: OnceLock::new(),
        state: Mutex::new(State::default()),
        catalog: Mutex::new(None),
        catalog_fetch: tokio::sync::Mutex::new(()),
        utility_model: Mutex::new(UtilityModelState::Unknown),
        utility_model_fetch: tokio::sync::Mutex::new(()),
        config_mu: tokio::sync::Mutex::new(()),
        refresh_queue: Mutex::new(RefreshQueue::default()),
    });
    let copilot = connect_copilot(Arc::new(CopilotEvents(Arc::downgrade(&shim))))?;
    let _ = shim.copilot.set(copilot.clone());
    let ours = super::serve(shim.clone(), client);
    let to_client = shim.client.get().cloned().expect("serve attaches the client");
    {
        let (shim, copilot, to_client) = (shim.clone(), copilot.clone(), to_client.clone());
        tokio::spawn(async move {
            copilot.closed().await;
            shim.copilot_gone();
            tokio::time::sleep(EXIT_GRACE).await;
            to_client.kill();
        });
    }
    tokio::spawn(async move {
        to_client.closed().await;
        copilot.kill();
    });
    Ok(ours)
}

async fn handshake(peer: &Peer) -> Result<Option<String>, ResponseError> {
    let params = json!({
        "supportedTaskKinds": ["agent", "client", "shell"],
        "clientInfo": {
            "editorName": "OpenIDEA",
            "editorVersion": env!("CARGO_PKG_VERSION"),
        },
    });
    match peer.request::<_, Value>("connect", params, None).await {
        Ok(res) => Ok(res.get("version").and_then(Value::as_str).map(str::to_owned)),
        Err(RpcError::Server { code, .. }) if code == codes::METHOD_NOT_FOUND => {
            let res: Value = peer.request("ping", json!({}), None).await.map_err(from_copilot)?;
            Ok(res.get("version").and_then(Value::as_str).map(str::to_owned))
        }
        Err(e) => Err(from_copilot(e)),
    }
}

async fn fetch_catalog(peer: &Peer) -> Result<Vec<ModelEntry>, ResponseError> {
    let list: Value = peer.request("models.list", json!({}), None).await.map_err(from_copilot)?;
    let units: Option<Value> = peer.request("models.listTokenPriceUnits", json!({}), None).await.ok();
    let entries = models::parse_catalog(&list, units.as_ref());
    if entries.is_empty() {
        // Unauthenticated check via `auth.getStatus` so sign-in prompts trigger cleanly;
        // otherwise treat an empty/unparseable catalog as a protocol mismatch so `--acp`
        // fallback can take over.
        match peer.request::<_, Value>("auth.getStatus", json!({}), None).await {
            Ok(auth) if auth.get("isAuthenticated").and_then(Value::as_bool) == Some(false) => {
                return Err(error(AUTH_REQUIRED, "Authentication required"));
            }
            Err(e) => {
                let err = from_copilot(e);
                if err.code == AUTH_REQUIRED {
                    return Err(err);
                }
            }
            _ => {}
        }
        return Err(error(codes::INTERNAL_ERROR, "Copilot returned an empty model catalog"));
    }
    Ok(entries)
}

async fn fetch_user_defaults(peer: &Peer, args: &[String]) -> UserDefaults {
    let res: Option<Value> = peer.request("user.settings.get", json!({}), None).await.ok();
    UserDefaults::from_rpc_and_args(res.as_ref(), args)
}

fn main_loop_state(event_type: &str) -> Option<&'static str> {
    match event_type {
        "assistant.turn_start" => Some("running"),
        "assistant.idle" | "session.idle" | "session.error" | "session.autopilot_stopped" => Some("idle"),
        _ => None,
    }
}

#[derive(Clone)]
struct CatalogSlot {
    entries: Arc<Vec<ModelEntry>>,
    stale: bool,
}

#[derive(Default)]
struct RefreshQueue {
    active: bool,
    sessions: HashSet<String>,
}

#[derive(Default)]
enum UtilityModelState {
    #[default]
    Unknown,
    Unavailable,
    Model(translate::UtilityModel),
}

struct UtilitySession {
    reply: String,
    streamed: bool,
    done: Option<oneshot::Sender<Option<String>>>,
}

struct CopilotShim {
    me: Weak<CopilotShim>,
    runtime: tokio::runtime::Handle,
    args: Vec<String>,
    cache_key: Option<String>,
    catalog_cache: Arc<CatalogCache>,
    copilot: OnceLock<Peer>,
    client: OnceLock<Peer>,
    state: Mutex<State>,
    catalog: Mutex<Option<CatalogSlot>>,
    catalog_fetch: tokio::sync::Mutex<()>,
    utility_model: Mutex<UtilityModelState>,
    utility_model_fetch: tokio::sync::Mutex<()>,
    config_mu: tokio::sync::Mutex<()>,
    refresh_queue: Mutex<RefreshQueue>,
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, SessionEntry>,
    utility_sessions: HashMap<String, UtilitySession>,
    gone: bool,
}

struct SessionEntry {
    settings: Settings,
    translator: EventTranslator,
    prompt: Option<oneshot::Sender<TurnTerminal>>,
    early_cancel: Option<Instant>,
    temp_files: Vec<PathBuf>,
    /// Copilot's main agent loop is processing. It goes idle (`assistant.idle`) before the
    /// session itself goes idle (`session.idle`) while background shells or agents still run.
    main_busy: bool,
    /// `session.abort` was sent for the current turn, so a subsequent `assistant.idle` without
    /// `aborted: true` still reports `stopReason: "cancelled"`.
    cancel_requested: bool,
    /// `assistant.idle` ended a turn and its `session.idle` is still to come. One that arrives
    /// after the next prompt was sent, but before its loop started, belongs to the old turn.
    session_idle_due: bool,
    /// Counts `session.tasks.list` requests, so only the latest answer is reported.
    tasks_seq: u64,
    /// Counts explicit `session/set_config_option` commits so an async catalog refresh never
    /// overwrites a newer user setting change.
    config_seq: u64,
    /// `_meta.openidea.ephemeral`: short-lived internal sessions skip automatic naming.
    ephemeral: bool,
    /// The session already has a genuine title (generated, renamed, or persisted on disk).
    named: bool,
    /// A background utility-model title generation is currently in flight for this session.
    naming: bool,
    /// Prevents retrying naming twice within the same turn (reset at the start of each turn).
    tried_this_turn: bool,
    /// Whether `workspace.yaml` already answered whether a resumed session had a real name.
    workspace_named_known: bool,
    /// Exact prompt text sent on the first turn, used to detect raw-prompt `session.title_changed` echoes.
    first_sent_prompt: Option<String>,
    /// Exact prompt text sent on the latest turn, so late raw-prompt echoes (e.g. after an image-only turn) are also filtered.
    last_sent_prompt: Option<String>,
    /// Clean user text from the first prompt (without generated image filenames), for title summarization.
    title_prompt: Option<String>,
    /// Attached file names from the first prompt, for title summarization context.
    title_files: Vec<String>,
    /// Most recent title emitted via `session_info_update`, to avoid duplicate notifications.
    last_title: Option<String>,
}

impl SessionEntry {
    fn new(settings: Settings, ephemeral: bool, named: bool, workspace_named_known: bool) -> Self {
        Self {
            settings,
            translator: EventTranslator::default(),
            prompt: None,
            early_cancel: None,
            temp_files: Vec::new(),
            main_busy: false,
            cancel_requested: false,
            session_idle_due: false,
            tasks_seq: 0,
            config_seq: 0,
            ephemeral,
            named,
            naming: false,
            tried_this_turn: false,
            workspace_named_known,
            first_sent_prompt: None,
            last_sent_prompt: None,
            title_prompt: None,
            title_files: Vec::new(),
            last_title: None,
        }
    }
}

struct CopilotEvents(Weak<CopilotShim>);

impl Handler for CopilotEvents {
    fn on_notification(&self, method: &str, params: Value) {
        if let Some(shim) = self.0.upgrade() {
            shim.on_copilot_notification(method, &params);
        }
    }

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        let shim = self.0.upgrade().ok_or((codes::INTERNAL_ERROR, "closed".to_owned()))?;
        shim.on_copilot_request(method, &params)
    }
}

impl Shim for CopilotShim {
    fn attach(&self, client: Peer) {
        let _ = self.client.set(client);
    }
}

impl Handler for CopilotShim {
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
        let Some(me) = self.me.upgrade() else {
            return Err((codes::INTERNAL_ERROR, "closed".to_owned(), None));
        };
        self.runtime.block_on(me.handle(method, params)).map_err(|e| (e.code, e.message, e.data))
    }
}

#[derive(Debug)]
struct ResponseError {
    code: i64,
    message: String,
    data: Option<Value>,
    transient: bool,
}

fn error(code: i64, message: impl Into<String>) -> ResponseError {
    ResponseError { code, message: message.into(), data: None, transient: false }
}

/// Adds the session's staged skills to a `session.create`/`session.resume` request:
/// `skillDirectories` (the farm's `copilot` tree) and `disabledSkills` (the off and
/// slash-only ones; Copilot invokes skills with the model only, so a slash-only skill has
/// no other switch here).
fn apply_skills(params: &Value, req: &mut Value) {
    let skills = params.pointer("/_meta/openidea/skills");
    if let Some(dirs) = skills.and_then(|s| s.get("copilotSkillDirectories")).and_then(Value::as_array)
        && !dirs.is_empty()
    {
        req["skillDirectories"] = json!(dirs.iter().filter_map(Value::as_str).collect::<Vec<_>>());
    }
    if let Some(disabled) = skills.and_then(|s| s.get("copilotDisabledSkills")).and_then(Value::as_array)
        && !disabled.is_empty()
    {
        req["disabledSkills"] = json!(disabled.iter().filter_map(Value::as_str).collect::<Vec<_>>());
    }
}

/// Applies `_meta.openidea.memory` to Copilot's `session.create` / `session.resume` payload:
/// gates `store_memory` when auto-memory is `ReadOnly` or `Off`, disables custom instructions
/// when all workspace/user instructions are muted, and appends shared OpenIDEA memories.
fn apply_memory(params: &Value, req: &mut Value) {
    let Some(mem) = params.pointer("/_meta/openidea/memory") else {
        return;
    };
    if mem.get("copilotExcludeStoreMemory").and_then(Value::as_bool) == Some(true) {
        let mut excluded: Vec<String> = req
            .get("excludedTools")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if !excluded.iter().any(|t| t == "store_memory") {
            excluded.push("store_memory".into());
        }
        req["excludedTools"] = json!(excluded);
    }
    if mem.get("copilotDisableCustomInstructions").and_then(Value::as_bool) == Some(true) {
        req["customInstructions"] = json!(false);
    }
    if let Some(sys) = mem.get("copilotSystemMessage").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        req["systemMessage"] = json!({
            "mode": "append",
            "content": sys,
        });
    }
}

fn invalid(message: impl Into<String>) -> ResponseError {
    error(codes::INVALID_PARAMS, message)
}

fn from_copilot(e: RpcError) -> ResponseError {
    let transient_net = crate::task::turn::failure::is_transient_network_error(&e)
        || crate::task::turn::failure::usage_limit(&e).is_some();
    match e {
        RpcError::Server { code, message, data } => {
            let protocol = matches!(
                code,
                codes::PARSE_ERROR | codes::INVALID_REQUEST | codes::METHOD_NOT_FOUND | codes::INVALID_PARAMS
            );
            let is_auth = !protocol && crate::acp::auth_required(code, &message);
            let code = if is_auth { AUTH_REQUIRED } else { code };
            let details = crate::task::turn::failure::with_details(message.clone(), data.as_ref());
            let transient = !protocol
                && !is_auth
                && (transient_net
                    || is_transient_timeout_or_network_text(&details)
                    || crate::task::turn::failure::is_usage_limit_text(&details));
            ResponseError { code, message, data, transient }
        }
        RpcError::Timeout => ResponseError {
            code: codes::INTERNAL_ERROR,
            message: RpcError::Timeout.to_string(),
            data: None,
            transient: true,
        },
        RpcError::Closed => error(codes::INTERNAL_ERROR, "GitHub Copilot exited"),
        e => {
            let message = e.to_string();
            let transient = is_transient_timeout_or_network_text(&message);
            ResponseError { code: codes::INTERNAL_ERROR, message, data: None, transient }
        }
    }
}

fn str_param<'a>(params: &'a Value, key: &str) -> Result<&'a str, ResponseError> {
    params.get(key).and_then(Value::as_str).ok_or_else(|| invalid(format!("missing {key}")))
}

impl CopilotShim {
    fn copilot(&self) -> &Peer {
        self.copilot.get().expect("attached before any message")
    }

    fn to_client(&self) -> &Peer {
        self.client.get().expect("attached before any message")
    }

    fn send_update(&self, session_id: &str, update: Value) {
        let _ = self.to_client().notify("session/update", json!({ "sessionId": session_id, "update": update }));
    }

    async fn call(&self, method: &str, params: Value) -> Result<Value, ResponseError> {
        self.copilot().request(method, params, None).await.map_err(from_copilot)
    }

    async fn load_session(self: &Arc<Self>, params: &Value) -> Result<Value, ResponseError> {
        let session_id = str_param(params, "sessionId")?.to_owned();
        let loaded = self.resume_session(params, &session_id).await?;
        let actual_id = loaded.get("sessionId").and_then(Value::as_str).unwrap_or(&session_id).to_owned();
        self.replay_history(&actual_id).await;
        Ok(loaded)
    }

    fn copilot_gone(&self) {
        let mut st = self.state.lock();
        st.gone = true;
        for (_, mut entry) in st.sessions.drain() {
            cleanup_files(&entry.temp_files);
            if let Some(tx) = entry.prompt.take() {
                let _ = tx.send(TurnTerminal::Error { message: "GitHub Copilot exited".into(), data: None });
            }
        }
        for (_, mut util) in st.utility_sessions.drain() {
            if let Some(tx) = util.done.take() {
                let _ = tx.send(None);
            }
        }
    }
}
