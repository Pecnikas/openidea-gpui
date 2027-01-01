//! ACP requests answered for Claude Code.

use super::{
    Config, RpcResult, Session, Shim, State, TurnEnd, history, internal, invalid, node_version_prefix, settings,
    version_probe_env,
};
use crate::native::claude::cli::{Cli, OnStderr, Start};
use crate::native::claude::launch::{
    additional_dirs, build_cli_settings, create_private_dir, mcp_config, mcp_off, new_uuid, start_from_json,
    start_json, write_mcp_config,
};
use crate::native::claude::settings::Settings;
use crate::native::claude::translate::{Translator, Update};
use ide_jsonrpc::codes;
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

impl Shim {
    pub(super) fn new(config: Config, cli: Arc<dyn Cli>, on_stderr: OnStderr) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            rt: tokio::runtime::Handle::current(),
            config,
            cli,
            on_stderr,
            client: OnceLock::new(),
            sessions: Mutex::new(HashMap::new()),
            subagents: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            no_bypass: AtomicBool::new(false),
        })
    }

    pub(super) fn notify(&self, updates: Vec<Update>) {
        let Some(client) = self.client.get() else { return };
        for u in updates {
            let _ = client.notify("session/update", json!({ "sessionId": u.session, "update": u.update }));
        }
    }

    /// Tells the client that the CLI took (or dropped) the steer it sent as `id`.
    pub(super) fn notify_steer(&self, session: &str, taken: bool, id: &str) {
        let Some(client) = self.client.get() else { return };
        let method = if taken {
            crate::acp::openidea::STEER_TAKEN_NOTIFICATION
        } else {
            crate::acp::openidea::STEER_DROPPED_NOTIFICATION
        };
        let _ = client.notify(method, json!({ "sessionId": session, "id": id }));
    }

    fn session(&self, params: &Value) -> Result<Arc<Session>, (i64, String, Option<Value>)> {
        let id = params.get("sessionId").and_then(Value::as_str).unwrap_or_default();
        self.sessions.lock().get(id).cloned().ok_or_else(|| invalid(format!("unknown session {id}")))
    }

    fn cwd_of(&self, params: &Value) -> PathBuf {
        let cwd = params.get("cwd").and_then(Value::as_str).map_or_else(|| self.config.cwd.clone(), PathBuf::from);
        // The CLI works in the real directory (macOS /tmp is /private/tmp): its transcripts too.
        std::fs::canonicalize(&cwd).unwrap_or(cwd)
    }

    fn pending_path(&self, id: &str) -> PathBuf {
        let name: String =
            id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        self.config.pending_dir.join(format!("{name}.json"))
    }

    pub(super) fn save_pending(&self, id: &str, start: Option<&Start>) {
        let path = self.pending_path(id);
        let result = match start {
            Some(s) => create_private_dir(&self.config.pending_dir)
                .and_then(|()| std::fs::write(&path, serde_json::to_vec(&start_json(s)).unwrap_or_default())),
            None => std::fs::remove_file(&path).or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            }),
        };
        if let Err(e) = result {
            tracing::warn!("claude session {id}: saving its pending start: {e}");
        }
    }

    fn load_pending(&self, id: &str) -> Option<Start> {
        let bytes = std::fs::read(self.pending_path(id)).ok()?;
        start_from_json(&serde_json::from_slice(&bytes).ok()?)
    }

    pub(super) fn transcript(&self, cwd: &Path, id: &str) -> Option<PathBuf> {
        Some(history::transcript(self.config.config_dir.as_deref()?, cwd, id))
    }

    /// Whether session `id` is in the configuration directory, copied there from another one
    /// if need be (see [`history::adopt`]).
    fn adopt(&self, cwd: &Path, id: &str) -> bool {
        self.config.config_dir.as_deref().is_some_and(|dir| history::adopt(dir, cwd, id))
    }

    /// The conversation a session started with `start` begins with.
    /// `start` (a fork's) cut after the source's first `turns` turns; `None` when the
    /// transcript can't be read or has fewer turns.
    fn pin_fork(&self, cwd: &Path, start: &Start, id: &str, turns: usize) -> Option<Start> {
        let chain = match self.base_chain(cwd, start) {
            Ok(chain) => chain,
            Err(e) => {
                tracing::debug!("Claude Code fork {id}: can't read the source transcript: {e}");
                return None;
            }
        };
        let refs: Vec<&Value> = chain.iter().collect();
        Some(match (start, history::keep(&refs, turns)?) {
            (_, None) => Start::New { id: id.to_owned() },
            (Start::Fork { from, .. }, Some(at)) => Start::Fork { from: from.clone(), id: id.to_owned(), at: Some(at) },
            _ => return None,
        })
    }

    pub(super) fn base_chain(&self, cwd: &Path, start: &Start) -> Result<Vec<Value>, String> {
        let (id, at) = match start {
            Start::New { .. } => return Ok(Vec::new()),
            Start::Resume { id, at } => (id, at),
            Start::Fork { from, at, .. } => (from, at),
        };
        let path = self.transcript(cwd, id).ok_or("no Claude Code configuration directory")?;
        let entries = history::read(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
        Ok(history::chain(&entries, at.as_deref()).into_iter().cloned().collect())
    }

    fn add_session(
        self: &Arc<Self>,
        id: &str,
        cwd: PathBuf,
        start: Start,
        pending: bool,
        params: &Value,
    ) -> Arc<Session> {
        let mcp_off = mcp_off(params);
        let mcp_config = mcp_config(params).and_then(|json| match write_mcp_config(&json) {
            Ok(path) => Some(path),
            Err(e) => {
                tracing::warn!("Claude Code session {id}: cannot write its MCP configuration: {e}");
                None
            }
        });
        let skills = params.pointer("/_meta/openidea/skills");
        let memory = params.pointer("/_meta/openidea/memory");
        let cli_settings = build_cli_settings(skills, memory);
        let mut tr = Translator::new(id, cwd.clone(), self.subagents.load(Ordering::Acquire));
        tr.seed_subagents(params);
        let session = Arc::new(Session {
            id: id.to_owned(),
            mcp_config,
            mcp_off,
            skills_add_dir: skills.and_then(|s| s.get("claudeAddDir")).and_then(Value::as_str).map(PathBuf::from),
            memory_add_dir: memory.and_then(|m| m.get("claudeAddDir")).and_then(Value::as_str).map(PathBuf::from),
            additional_dirs_claude_md: memory
                .and_then(|m| m.get("claudeAdditionalDirsClaudeMd"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            additional_dirs: additional_dirs(params),
            cli_settings,
            ephemeral: params.pointer("/_meta/openidea/ephemeral").and_then(Value::as_bool).unwrap_or(false),
            shim: Arc::downgrade(self),
            st: Mutex::new(State {
                proc: None,
                start,
                pending,
                settings: Settings::default(),
                chosen: Vec::new(),
                tr,
                turn: None,
                autonomous: false,
                cancel_at: None,
                limit_resets_ms: None,
                terminal_only: Vec::new(),
                titled: false,
                titling: false,
                tracks_steers: false,
                sends_now: false,
            }),
            cwd,
            starting: tokio::sync::Mutex::new(()),
        });
        if let Some(old) = self.sessions.lock().insert(id.to_owned(), session.clone()) {
            old.stop();
        }
        session
    }

    /// `claude --version`: "2.1.312 (Claude Code)" → "2.1.312". Sessions start their own
    /// processes later, so `initialize` asks the CLI directly.
    fn version(&self) -> Option<String> {
        let key = crate::native::TextVersionCacheKey::new(
            self.config.remote,
            self.config.program.clone(),
            node_version_prefix(&self.config.program, &self.config.args),
            self.config.cwd.clone(),
            version_probe_env(&self.config.cwd, &self.config.env),
        );
        crate::native::cached_text_version(key, || self.probe_version())
    }

    fn probe_version(&self) -> Option<String> {
        let mut cmd = std::process::Command::new(&self.config.program);
        cmd.args(node_version_prefix(&self.config.program, &self.config.args))
            .current_dir(&self.config.cwd)
            .envs(ide_core::process::shell_env_in(&self.config.cwd))
            .envs(self.config.env.iter().map(|(key, value)| (key, value)));
        ide_core::process::prepare(&mut cmd);
        let out = crate::native::bounded_command_output(
            ide_core::process::own_group(&mut cmd)
                .arg("--version")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped()),
        )?;
        let text = ide_core::output_encoding::decode_tool_output(&out.stdout);
        text.split_whitespace().next().filter(|v| out.status.success() && !v.is_empty()).map(str::to_owned)
    }

    pub(super) fn handle(self: &Arc<Self>, method: &str, params: Value) -> RpcResult {
        let rt = &self.rt;
        match method {
            "initialize" => {
                let subagents = params.pointer("/clientCapabilities/subagents").is_some_and(Value::is_object);
                self.subagents.store(subagents, Ordering::Release);
                Ok(json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": true,
                        "promptCapabilities": { "image": true, "embeddedContext": true },
                        "sessionCapabilities": { "fork": {}, "additionalDirectories": {} },
                        "mcpCapabilities": { "stdio": true, "http": true, "sse": true },
                        "_meta": { "openidea": { "rollback": true, "steer": true, "steerWaits": true, "backgroundTasks": true, "contextUsage": true, "documents": true } },
                    },
                    "agentInfo": { "name": "claude", "title": "Claude Code", "version": self.version() },
                    "authMethods": [],
                }))
            }
            "session/new" => {
                let id = new_uuid(false);
                let session =
                    self.add_session(&id, self.cwd_of(&params), Start::New { id: id.clone() }, false, &params);
                rt.block_on(session.ensure()).map_err(|e| self.start_error(&session, e))?;
                session.announce_commands();
                Ok(json!({ "sessionId": id, "configOptions": session.st.lock().settings.options() }))
            }
            "session/load" | "session/resume" => {
                let id = params.get("sessionId").and_then(Value::as_str).ok_or_else(|| invalid("no sessionId"))?;
                let cwd = self.cwd_of(&params);
                let (start, pending) = match self.load_pending(id) {
                    Some(s) => {
                        if let Start::Resume { id: from, .. } | Start::Fork { from, .. } = &s {
                            self.adopt(&cwd, from);
                        }
                        (s, true)
                    }
                    None if self.adopt(&cwd, id) => (Start::Resume { id: id.to_owned(), at: None }, false),
                    None => return Err(invalid(format!("no Claude Code session {id} in {}", cwd.display()))),
                };
                let chain = self.base_chain(&cwd, &start).map_err(internal)?;
                let session = self.add_session(id, cwd, start, pending, &params);
                rt.block_on(session.ensure()).map_err(|e| self.start_error(&session, e))?;
                if method == "session/load" {
                    session.replay(&chain);
                }
                session.announce_commands();
                Ok(json!({ "configOptions": session.st.lock().settings.options() }))
            }
            "session/fork" => {
                let source_id =
                    params.get("sessionId").and_then(Value::as_str).ok_or_else(|| invalid("no sessionId"))?;
                let source = self.sessions.lock().get(source_id).cloned();
                // The host names the fork's session id so the task knows it before the CLI
                // starts; only a canonical UUID is accepted.
                let requested = params.pointer("/_meta/openidea/forkSessionId").and_then(Value::as_str);
                if let Some(target) = requested
                    && !crate::manager::fork::canonical_uuid(target)
                {
                    return Err(invalid("A fork session id must be a canonical UUID"));
                }
                let id = requested.map_or_else(|| new_uuid(false), str::to_owned);
                if self.sessions.lock().contains_key(&id) {
                    return Err(invalid(format!("session {id} is already open")));
                }
                let cwd = source.as_ref().map_or_else(|| self.cwd_of(&params), |session| session.cwd.clone());
                let (start, settings) = match &source {
                    Some(source) => {
                        let st = source.st.lock();
                        let start = match &st.start {
                            Start::New { .. } if !st.pending && st.titled_or_prompted() => {
                                Start::Fork { from: source.id.clone(), id: id.clone(), at: None }
                            }
                            Start::New { .. } => Start::New { id: id.clone() },
                            Start::Resume { id: from, at } | Start::Fork { from, at, .. } if st.pending => {
                                Start::Fork { from: from.clone(), id: id.clone(), at: at.clone() }
                            }
                            _ => Start::Fork { from: source.id.clone(), id: id.clone(), at: None },
                        };
                        (start, st.settings.clone())
                    }
                    // A recorded session is not open in this connection: the CLI forks it
                    // from its transcript on disk when the task's first prompt starts it.
                    None => (Start::Fork { from: source_id.to_owned(), id: id.clone(), at: None }, Settings::default()),
                };
                // Pinned now: the source may go on (or be running a turn) before the fork starts.
                let wanted = params.pointer("/_meta/openidea/forkTurns").and_then(Value::as_u64);
                let mut kept = None;
                let start = match wanted {
                    Some(turns) => match self.pin_fork(&cwd, &start, &id, turns as usize) {
                        Some(pinned) => {
                            kept = Some(turns);
                            pinned
                        }
                        None => start,
                    },
                    None => start,
                };
                self.save_pending(&id, Some(&start));
                let session = self.add_session(&id, cwd, start, true, &params);
                session.st.lock().settings = settings;
                let options = session.st.lock().settings.options();
                let mut reply = json!({ "sessionId": id, "configOptions": options });
                if let Some(turns) = kept {
                    reply["_meta"] = json!({ "openidea": { "forkTurns": turns } });
                }
                Ok(reply)
            }
            "session/set_config_option" | "session/set_mode" => {
                let session = self.session(&params)?;
                let (option, value) = match method {
                    "session/set_mode" => (settings::MODE.to_owned(), params.get("modeId")),
                    _ => (
                        params.get("configId").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        params.get("value"),
                    ),
                };
                // A boolean option arrives as a JSON bool (ACP v2), or as its two value strings.
                let value = match value {
                    Some(Value::Bool(b)) if option == settings::ULTRACODE => b.to_string(),
                    Some(Value::String(s)) => s.clone(),
                    _ => return Err(invalid("no value")),
                };
                let unlisted_model = crate::task::config::asks_for_unlisted_model(&params);
                rt.block_on(session.set(&option, &value, unlisted_model)).map_err(internal)?;
                Ok(match method {
                    "session/set_mode" => json!({}),
                    _ => json!({ "configOptions": session.st.lock().settings.options() }),
                })
            }
            "session/prompt" => {
                let session = self.session(&params)?;
                let prompt = params.get("prompt").cloned().unwrap_or_default();
                match rt.block_on(session.prompt(&prompt))? {
                    TurnEnd::Stop(reason) => Ok(json!({ "stopReason": reason })),
                    TurnEnd::Fail { message, data } => Err((codes::INTERNAL_ERROR, message, data)),
                }
            }
            "_openidea/steer" => {
                let session = self.session(&params)?;
                let id = params.get("id").and_then(Value::as_str).map(str::to_owned);
                let now = params.get("now").and_then(Value::as_bool) == Some(true);
                let waits =
                    session.steer(params.get("prompt").cloned().unwrap_or_default(), id, now).map_err(invalid)?;
                Ok(json!({ "waits": waits }))
            }
            "_openidea/steer_now" => {
                let session = self.session(&params)?;
                let id = params.get("id").and_then(Value::as_str).ok_or_else(|| invalid("no id"))?;
                // Taken, dropped or asked for already: the client hears how it settles.
                let Some((proc, uuid)) = session.send_now(id).map_err(invalid)? else { return Ok(json!({})) };
                rt.block_on(proc.control(json!({ "subtype": "interrupt", "send_now": true, "message_uuid": uuid })))
                    .map_err(internal)
            }
            "_openidea/context_usage" => {
                let session = self.session(&params)?;
                let proc = session.st.lock().proc.clone().ok_or_else(|| internal("Claude Code is not running"))?;
                let usage = rt.block_on(proc.control(json!({ "subtype": "get_context_usage" }))).map_err(internal)?;
                // The meter shows the same numbers as these details from now on.
                let n = |k: &str| usage.get(k).and_then(Value::as_u64);
                if let (Some(used), Some(size)) = (n("totalTokens"), n("maxTokens").filter(|m| *m > 0)) {
                    let update = session.st.lock().tr.on_context_usage(used, size);
                    if let Some(shim) = session.shim() {
                        shim.notify(vec![update]);
                    }
                }
                Ok(usage)
            }
            "_openidea/stop_task" => {
                let session = self.session(&params)?;
                let task = params.get("taskId").and_then(Value::as_str).ok_or_else(|| invalid("no taskId"))?;
                let proc = session.st.lock().proc.clone().ok_or_else(|| internal("Claude Code is not running"))?;
                rt.block_on(proc.control(json!({ "subtype": "stop_task", "task_id": task }))).map_err(internal)?;
                Ok(json!({}))
            }
            "_openidea/stop_with_commands" => {
                let session = self.session(&params)?;
                rt.block_on(async {
                    let _guard = session.starting.lock().await;
                    session.stop_with_commands().await;
                });
                Ok(json!({}))
            }
            "_openidea/rollback" => {
                let session = self.session(&params)?;
                let turns = params.get("turns").and_then(Value::as_u64).unwrap_or(0) as usize;
                rt.block_on(session.rollback(turns, &params)).map_err(internal)?;
                Ok(json!({}))
            }
            "session/close" => {
                if let Ok(s) = self.session(&params) {
                    self.sessions.lock().remove(&s.id);
                    s.stop();
                }
                Ok(json!({}))
            }
            _ => Err((codes::METHOD_NOT_FOUND, format!("unsupported method {method}"), None)),
        }
    }

    /// Why a session could not start; it is dropped.
    fn start_error(&self, session: &Session, e: String) -> (i64, String, Option<Value>) {
        self.sessions.lock().remove(&session.id);
        let message = if e.to_lowercase().contains("login") || e.contains("401") {
            format!("Claude Code authentication failed: {e}")
        } else {
            e
        };
        internal(message)
    }

    pub(super) fn cancel(self: &Arc<Self>, params: &Value) {
        let id = params.get("sessionId").and_then(Value::as_str).unwrap_or_default();
        let sessions = self.sessions.lock().clone();
        if let Some(s) = sessions.get(id) {
            s.cancel();
            return;
        }
        // A subagent: stop its task.
        for s in sessions.values() {
            let (agent, proc) = {
                let st = s.st.lock();
                (st.tr.agent_of(id), st.proc.clone())
            };
            if let (Some(task), Some(proc)) = (agent, proc) {
                self.rt.spawn(async move {
                    if let Err(e) = proc.control(json!({ "subtype": "stop_task", "task_id": task })).await {
                        tracing::debug!("stopping subagent {task}: {e}");
                    }
                });
                return;
            }
        }
    }
}
