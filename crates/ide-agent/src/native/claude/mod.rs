//! Claude Code driven natively: `claude -p` in stream-json mode, the protocol the Claude
//! Agent SDK speaks to it, behind an in-process ACP endpoint.
//!
//! Each ACP session runs its own `claude` process, whose session id is the ACP one.
//! The CLI writes a session's transcript only once it has a message, so a fork or an
//! undo that has not been prompted yet is kept as a pending start (`claude/<id>.json` in this
//! user's temporary folder, `ide_core::private_temp`): loading that session, from this
//! connection or a fresh one, starts it that way.

pub(crate) mod cli;
mod events;
pub(crate) mod history;
mod launch;
mod permission;
mod process;
mod session;
mod settings;
mod shim;
#[cfg(test)]
mod tests;
mod title;
mod tools;
mod translate;

use crate::providers::provider::ProviderSpec;
use cli::{Cli, Launch, OnStderr, Start};
use ide_core::CancellationToken;
use ide_jsonrpc::{Handler, Peer, codes};
use parking_lot::Mutex;
use process::{emit_stdout_diagnostic, keep_output, read_stdout_line, refused_root};
use serde_json::{Value, json};
use settings::Settings;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};
use translate::Translator;

/// How long the CLI gets to answer a control request.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(60);

/// How long command and model discovery may take. Claude Code loads its plugins, hooks and
/// settings before it answers `initialize`, which takes well over five seconds on some setups.
const DISCOVER_TIMEOUT: Duration = Duration::from_secs(60);

/// A stop that arrives this long before its prompt (the two race) still stops it.
const EARLY_CANCEL: Duration = Duration::from_secs(2);

/// Texts with which Claude Code reports a spent usage limit (the Agent SDK's
/// `USAGE_LIMIT_ERROR_PREFIXES`).
const USAGE_LIMIT_PREFIXES: &[&str] = &[
    "You've hit your",
    "You've reached your",
    "You're out of usage credits",
    "Your org is out of usage",
    "Your seat type doesn't include",
    "Your usage allocation has been disabled",
    "Your group's usage limit is set to $0",
    "You're out of extra usage",
];

pub(crate) fn connect(
    spec: &ProviderSpec,
    cwd: &Path,
    client: Arc<dyn Handler>,
    on_stderr: Box<dyn Fn(String) + Send + Sync>,
) -> std::io::Result<Peer> {
    let config = Config {
        program: spec.executable().to_owned(),
        args: spec.args.clone(),
        env: spec.env.clone(),
        config_dir: cli::config_dir(&spec.env),
        pending_dir: ide_core::private_temp::dir("claude")?,
        cwd: cwd.to_path_buf(),
        remote: false,
    };
    let shim = Shim::new(config, Arc::new(cli::Process), Arc::from(on_stderr));
    Ok(super::serve(shim, client))
}

/// What discovery found: ACP `availableCommands`, `configOptions` for the configured model,
/// and each model's settings (effort, ultracode) by model value.
pub(crate) struct Discovered {
    pub commands: Vec<Value>,
    pub options: Value,
    pub settings: Vec<(String, Vec<Value>)>,
}

/// Discover the slash commands and the model, mode, effort and ultracode options without a
/// prompt, ACP session, or pending session file.
pub(crate) async fn discover(spec: ProviderSpec, cwd: PathBuf) -> Result<Discovered, String> {
    tokio::time::timeout(DISCOVER_TIMEOUT, async move {
        let spec = tokio::task::spawn_blocking(move || {
            let spec = spec.resolve_for_launch(&cwd).prepare_node(&cwd)?;
            Ok::<_, ide_core::IdeError>((spec, cwd))
        });
        let (spec, cwd) = spec.await.map_err(|e| e.to_string())?.map_err(|e| e.message)?;
        let mut args = spec.args;
        args.extend(Start::New { id: uuid::Uuid::new_v4().to_string() }.args());
        // Metadata discovery must not launch project-configured MCP servers.
        args.extend(["--strict-mcp-config".into(), "--mcp-config".into(), "{\"mcpServers\":{}}".into()]);
        let mut launch = Launch { program: spec.command, args, cwd, env: spec.env };
        let mut no_bypass = false;
        let (init, mut stdin, _stop, mut reader, mut line_buf) = loop {
            let output = Arc::new(Mutex::new(VecDeque::new()));
            let on_stderr: OnStderr = {
                let output = output.clone();
                Arc::new(move |line: String| keep_output(&output, &line))
            };
            let mut io = cli::Process.launch(&launch, on_stderr.clone()).map_err(|e| e.to_string())?;
            let stop = io.kill.clone().drop_guard();
            let mut reader = BufReader::new(io.stdout);
            let mut line_buf = Vec::new();
            let init = control(
                &mut io.stdin,
                &mut reader,
                &mut line_buf,
                "commands",
                json!({ "subtype": "initialize", "perTaskStopAffordance": true }),
                Some(&on_stderr),
            )
            .await;
            match init {
                Err(_) if !no_bypass && refused_root(&output).await => {
                    no_bypass = true;
                    launch.args.retain(|a| a != cli::ALLOW_BYPASS);
                }
                init => {
                    let init = init?.ok_or("Claude Code did not initialize")?;
                    break (init, io.stdin, stop, reader, line_buf);
                }
            }
        };
        // The effort and model the user configured; without them the options show the defaults.
        let applied = tokio::time::timeout(
            Duration::from_secs(2),
            control(&mut stdin, &mut reader, &mut line_buf, "settings", json!({ "subtype": "get_settings" }), None),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
        .unwrap_or_default();
        let mut settings = Settings::from_cli(&init, &applied);
        settings.no_bypass = no_bypass;
        Ok(Discovered {
            commands: settings.commands.clone(),
            options: settings.options(),
            settings: settings.settings_by_model(),
        })
    })
    .await
    .map_err(|_| "Claude Code command discovery timed out".to_owned())?
}

/// Sends one control request and waits for its response; `None` when the CLI answered with an error.
async fn control<R: AsyncRead + Unpin>(
    stdin: &mut (impl AsyncWriteExt + Unpin),
    reader: &mut BufReader<R>,
    line_buf: &mut Vec<u8>,
    id: &str,
    request: Value,
    log: Option<&OnStderr>,
) -> Result<Option<Value>, String> {
    let line = json!({ "type": "control_request", "request_id": id, "request": request });
    stdin.write_all(format!("{line}\n").as_bytes()).await.map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())?;
    while read_stdout_line(reader, line_buf).await {
        let Ok(msg) = serde_json::from_slice::<Value>(line_buf) else {
            if let Some(on_stderr) = log {
                emit_stdout_diagnostic(line_buf, on_stderr);
            }
            continue;
        };
        if msg["type"] == "control_response" && msg["response"]["request_id"] == id {
            let response = &msg["response"];
            return Ok((response["subtype"] == "success").then(|| response["response"].clone()));
        }
    }
    Err("Claude Code exited".into())
}

/// Arguments before the claude entry script when the program is `node`.
fn node_version_prefix(program: &str, args: &[String]) -> Vec<String> {
    if Path::new(program).file_stem().is_some_and(|stem| stem.eq_ignore_ascii_case("node")) {
        let prefix_len = args.iter().take_while(|arg| arg.starts_with('-')).count();
        args.get(..=prefix_len).map(<[String]>::to_vec).unwrap_or_default()
    } else {
        Vec::new()
    }
}

fn version_probe_env(cwd: &Path, extra: &[(String, String)]) -> Vec<(String, String)> {
    let mut env: HashMap<String, String> = ide_core::process::shell_env_in(cwd)
        .map(|(k, v)| (k.to_string_lossy().into_owned(), v.to_string_lossy().into_owned()))
        .collect();
    for (k, v) in extra {
        env.insert(k.clone(), v.clone());
    }
    let mut pairs: Vec<_> = env.into_iter().collect();
    pairs.sort();
    pairs
}

struct Config {
    pub program: String,
    /// Extra arguments (a custom agent's), before the session's own.
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Claude Code's configuration directory, where transcripts live.
    pub config_dir: Option<PathBuf>,
    /// Pending starts of sessions not written yet.
    pub pending_dir: PathBuf,
    pub cwd: PathBuf,
    /// `true` when the CLI runs on another machine ([`connect_remote`]).
    pub remote: bool,
}

pub(super) struct Shim {
    me: Weak<Shim>,
    /// Notifications arrive on a thread of their own, outside the runtime.
    rt: tokio::runtime::Handle,
    config: Config,
    cli: Arc<dyn Cli>,
    on_stderr: OnStderr,
    client: OnceLock<Peer>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// The client shows subagents as sessions (`clientCapabilities.subagents`).
    subagents: AtomicBool,
    closed: AtomicBool,
    /// Claude Code refused `--allow-dangerously-skip-permissions` (it runs as root): later
    /// processes start without it.
    no_bypass: AtomicBool,
}

struct Session {
    id: String,
    cwd: PathBuf,
    mcp_config: Option<tempfile::TempPath>,
    /// MCP servers switched off for this session (`--disallowedTools`), its own config's too.
    mcp_off: Vec<String>,
    /// The staged skills folder passed as `--add-dir` (its `.claude/skills` holds the copies).
    skills_add_dir: Option<PathBuf>,
    /// The staged memory rules folder passed as `--add-dir` (its `.claude/rules` holds shared rules).
    memory_add_dir: Option<PathBuf>,
    /// Load `.claude/rules` from `--add-dir` folders (`CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD=1`).
    additional_dirs_claude_md: bool,
    /// The workspace's other roots, each passed as `--add-dir`.
    additional_dirs: Vec<String>,
    /// Combined `--settings` JSON (`skillOverrides`, `autoMemoryEnabled`, `claudeMdExcludes`, `instructionFiles`).
    cli_settings: Option<String>,
    /// `_meta.openidea.ephemeral`: `--no-session-persistence`, nothing saved under `~/.claude`.
    ephemeral: bool,
    shim: Weak<Shim>,
    st: Mutex<State>,
    /// Serializes (re)starting the process.
    starting: tokio::sync::Mutex<()>,
}

struct State {
    proc: Option<Arc<Proc>>,
    /// How the process starts next time.
    start: Start,
    /// `start` is saved as a pending start.
    pending: bool,
    settings: Settings,
    /// The user's choices, re-applied when the process restarts.
    chosen: Vec<(String, String)>,
    tr: Translator,
    turn: Option<Turn>,
    /// Claude is working without a client prompt to own the turn.
    autonomous: bool,
    /// A stop that came while no turn ran.
    cancel_at: Option<Instant>,
    /// When the usage limit the CLI last reported as reached resets.
    limit_resets_ms: Option<f64>,
    terminal_only: Vec<String>,
    titled: bool,
    /// A title is being read or generated.
    titling: bool,
    /// The CLI reports when a queued message starts (`msg_lifecycle_v1`).
    tracks_steers: bool,
    /// The CLI runs a queued message at once when asked (`interrupt_send_now_v1`).
    sends_now: bool,
}

struct Turn {
    /// The uuids of its messages: the prompt, then steers.
    uuids: Vec<String>,
    /// The uuids of the messages the CLI finished.
    finished: Vec<String>,
    /// Steers the CLI has not started yet.
    waiting: Vec<Waiting>,
    done: Option<oneshot::Sender<TurnEnd>>,
    cancelled: bool,
    failure: Option<TurnEnd>,
}

struct Waiting {
    uuid: String,
    /// The client's id for it.
    id: String,
    /// The CLI was asked to run it at once.
    now: bool,
}

impl Turn {
    /// Whether the turn is over once message `uuid` is done: every steer started (unless the
    /// turn was stopped), and the messages sent after it are done too.
    fn over_after(&self, uuid: &str) -> bool {
        let Some(i) = self.uuids.iter().position(|u| u == uuid) else { return false };
        (self.cancelled || self.waiting.is_empty()) && self.uuids[i + 1..].iter().all(|u| self.finished.contains(u))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum TurnEnd {
    Stop(&'static str),
    Fail { message: String, data: Option<Value> },
}

struct Proc {
    tx: mpsc::UnboundedSender<String>,
    /// The process's last lines of output that aren't protocol messages (stderr, a crash).
    output: Arc<Mutex<VecDeque<String>>>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, String>>>>,
    /// Client permission requests in flight, by the CLI's request id.
    asks: Mutex<HashMap<String, CancellationToken>>,
    kill: CancellationToken,
    stop_with_commands: Option<mpsc::Sender<oneshot::Sender<()>>>,
    next: AtomicU64,
    gone: AtomicBool,
}

type RpcResult = Result<Value, (i64, String, Option<Value>)>;

fn invalid(message: impl Into<String>) -> (i64, String, Option<Value>) {
    (codes::INVALID_PARAMS, message.into(), None)
}

fn internal(message: impl Into<String>) -> (i64, String, Option<Value>) {
    (codes::INTERNAL_ERROR, message.into(), None)
}

impl State {
    /// Whether the process ever ran a turn (its transcript exists).
    fn titled_or_prompted(&self) -> bool {
        self.titled || self.tr.used.is_some()
    }
}

impl Handler for Shim {
    fn on_notification(&self, method: &str, params: Value) {
        if method == "session/cancel"
            && let Some(me) = self.self_arc()
        {
            me.cancel(&params);
        }
    }

    fn on_request(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        self.on_request_with_data(method, params).map_err(|(c, m, _)| (c, m))
    }

    fn on_request_with_data(&self, method: &str, params: Value) -> RpcResult {
        let me = self.self_arc().ok_or_else(|| internal("closed"))?;
        me.handle(method, params)
    }
}

impl Shim {
    fn self_arc(&self) -> Option<Arc<Self>> {
        self.me.upgrade()
    }
}

impl super::Shim for Shim {
    fn attach(&self, client: Peer) {
        let _ = self.client.set(client.clone());
        // The client went away: so do the processes. Held until then: the connection drops
        // its handler (this shim) as it closes, and the sessions would go without stopping.
        let me = self.me.upgrade();
        tokio::spawn(async move {
            client.closed().await;
            if let Some(me) = me {
                me.closed.store(true, Ordering::Release);
                let sessions: Vec<Arc<Session>> = me.sessions.lock().drain().map(|(_, s)| s).collect();
                for s in sessions {
                    s.stop();
                }
            }
        });
    }
}

impl Drop for Session {
    /// A session dropped without being stopped (the shim went away) takes its process along.
    fn drop(&mut self) {
        if let Some(p) = self.st.get_mut().proc.take() {
            p.kill.cancel();
        }
    }
}
