//! One session: its process, settings, prompts and rollback.

use super::{EARLY_CANCEL, Proc, Session, Shim, Turn, TurnEnd, Waiting, cli, history, internal, invalid, settings};
use crate::native::claude::cli::{Launch, OnStderr, Start};
use crate::native::claude::launch::{new_uuid, strings, user_message};
use crate::native::claude::process::{LaunchGuard, keep_output, read_stdout_line, refused_root, stdout_diagnostic};
use crate::native::claude::settings::Settings;
use crate::native::claude::title::chain_title;
use crate::native::claude::translate::{Translator, Update};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

impl Session {
    pub(super) fn shim(&self) -> Option<Arc<Shim>> {
        self.shim.upgrade()
    }

    fn proc(&self) -> Option<Arc<Proc>> {
        self.st.lock().proc.clone().filter(|p| !p.gone.load(Ordering::Acquire))
    }

    /// Kills the process (on purpose: the client stays).
    pub(super) fn stop(&self) {
        let proc = self.st.lock().proc.take();
        if let Some(p) = proc {
            p.kill.cancel();
            p.end();
        }
        self.fail_turn("Claude Code was stopped.");
    }

    pub(super) fn fail_turn(&self, message: &str) {
        let turn = self.st.lock().turn.take();
        if let Some(t) = &turn
            && let Some(shim) = self.shim()
        {
            for w in &t.waiting {
                shim.notify_steer(&self.id, false, &w.id);
            }
        }
        if let Some(mut t) = turn
            && let Some(done) = t.done.take()
        {
            let end = if t.cancelled {
                TurnEnd::Stop("cancelled")
            } else {
                TurnEnd::Fail { message: message.into(), data: None }
            };
            let _ = done.send(end);
        }
    }

    /// Starts the process when it is not running.
    pub(super) async fn ensure(self: &Arc<Self>) -> Result<Arc<Proc>, String> {
        let _guard = self.starting.lock().await;
        if let Some(p) = self.proc() {
            return Ok(p);
        }
        let start = self.st.lock().start.clone();
        self.launch(start).await
    }

    async fn launch(self: &Arc<Self>, start: Start) -> Result<Arc<Proc>, String> {
        let shim = self.shim().ok_or("closed")?;
        if let Some(old) = self.st.lock().proc.take() {
            old.kill.cancel();
            old.end();
        }
        let mut args = shim.config.args.clone();
        if let Some(config) = &self.mcp_config {
            args.extend(["--mcp-config".to_owned(), config.to_string_lossy().into_owned()]);
        }
        if !self.mcp_off.is_empty() {
            args.extend(["--disallowedTools".to_owned(), self.mcp_off.join(",")]);
        }
        // The staged skills: `.claude/skills` of the added directory is discovered like the
        // project's own, and the settings hold the modes of the skills it sees natively too.
        if let Some(dir) = &self.skills_add_dir {
            args.extend(["--add-dir".to_owned(), dir.to_string_lossy().into_owned()]);
        }
        if let Some(dir) = &self.memory_add_dir
            && self.skills_add_dir.as_ref() != Some(dir)
        {
            args.extend(["--add-dir".to_owned(), dir.to_string_lossy().into_owned()]);
        }
        for dir in &self.additional_dirs {
            args.extend(["--add-dir".to_owned(), dir.clone()]);
        }
        if let Some(settings) = &self.cli_settings {
            args.extend(["--settings".to_owned(), settings.clone()]);
        }
        if self.ephemeral {
            args.push("--no-session-persistence".to_owned());
        }
        args.extend(start.args());
        let no_bypass = shim.no_bypass.load(Ordering::Acquire);
        if no_bypass {
            args.retain(|a| a != cli::ALLOW_BYPASS);
        }
        let mut env = shim.config.env.clone();
        if self.additional_dirs_claude_md
            && !env.iter().any(|(k, _)| k == "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD")
        {
            env.push(("CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD".to_owned(), "1".to_owned()));
        }
        let launch = Launch { program: shim.config.program.clone(), args, cwd: self.cwd.clone(), env };
        let output = Arc::new(Mutex::new(VecDeque::new()));
        let on_stderr: OnStderr = {
            let (output, forward) = (output.clone(), shim.on_stderr.clone());
            Arc::new(move |line: String| {
                keep_output(&output, &line);
                forward(line);
            })
        };
        let io = shim
            .cli
            .launch(&launch, on_stderr)
            .map_err(|e| format!("Couldn't start Claude Code (`{}`): {e}", shim.config.program))?;
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        let proc = Arc::new(Proc {
            tx,
            output,
            pending: Mutex::new(HashMap::new()),
            asks: Mutex::new(HashMap::new()),
            kill: io.kill.clone(),
            stop_with_commands: io.stop_with_commands,
            next: AtomicU64::new(1),
            gone: AtomicBool::new(false),
        });
        let mut guard = LaunchGuard::new(proc.clone(), io.kill.clone());
        let mut stdin = io.stdin;
        let kill = io.kill.clone();
        tokio::spawn(async move {
            loop {
                let line = tokio::select! {
                    l = rx.recv() => l,
                    _ = kill.cancelled() => None,
                };
                let Some(line) = line else { break };
                let ok = stdin.write_all(line.as_bytes()).await.is_ok()
                    && stdin.write_all(b"\n").await.is_ok()
                    && stdin.flush().await.is_ok();
                if !ok {
                    break;
                }
            }
            let _ = stdin.shutdown().await;
        });
        let weak = Arc::downgrade(self);
        let reader_proc = proc.clone();
        let stdout = io.stdout;
        let kill = io.kill.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut line_buf = Vec::new();
            loop {
                let read = tokio::select! {
                    r = read_stdout_line(&mut reader, &mut line_buf) => r,
                    _ = kill.cancelled() => false,
                };
                if !read {
                    break;
                }
                let Ok(msg) = serde_json::from_slice::<Value>(&line_buf) else {
                    if let Some(text) = stdout_diagnostic(&line_buf) {
                        keep_output(&reader_proc.output, &text);
                        if let Some(s) = weak.upgrade().and_then(|s| s.shim()) {
                            (s.on_stderr)(text);
                        }
                    }
                    continue;
                };
                let Some(session) = weak.upgrade() else { break };
                session.on_cli(&reader_proc, msg);
            }
            reader_proc.end();
            if let Some(session) = weak.upgrade() {
                session.on_exit(&reader_proc);
            }
        });
        // Stop ends the turn only: the client stops background tasks one by one.
        // Prompt suggestions stay off when the user's own Claude Code settings turn them off.
        let hello =
            json!({ "subtype": "initialize", "perTaskStopAffordance": true, "promptSuggestions": !self.ephemeral });
        let init = match proc.control(hello).await {
            Ok(init) => init,
            Err(_) if !no_bypass && refused_root(&proc.output).await => {
                tracing::info!("claude session {}: Claude Code runs as root; starting it without bypass mode", self.id);
                shim.no_bypass.store(true, Ordering::Release);
                drop(guard);
                return Box::pin(self.launch(start)).await;
            }
            Err(e) => return Err(e),
        };
        let applied = proc.control(json!({ "subtype": "get_settings" })).await.unwrap_or_default();
        let chosen = {
            let mut st = self.st.lock();
            st.settings = Settings::from_cli(&init, &applied);
            st.settings.no_bypass = no_bypass;
            st.proc = Some(proc.clone());
            st.start = start;
            st.chosen.clone()
        };
        guard.disarm();
        for (option, value) in chosen {
            if let Err(e) = self.apply(&proc, &option, &value).await {
                tracing::warn!("claude session {}: setting {option} to {value}: {e}", self.id);
            }
        }
        Ok(proc)
    }

    async fn apply(&self, proc: &Proc, option: &str, value: &str) -> Result<(), String> {
        let request = match option {
            settings::MODE => json!({ "subtype": "set_permission_mode", "mode": value }),
            settings::MODEL => json!({ "subtype": "set_model", "model": value }),
            settings::EFFORT => {
                let level = if value == "default" { Value::Null } else { json!(value) };
                json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": level } })
            }
            settings::ULTRACODE => json!({
                "subtype": "apply_flag_settings",
                "settings": { settings::ULTRACODE: value == "true" }
            }),
            _ => return Err(format!("no setting {option}")),
        };
        proc.control(request).await?;
        let mut st = self.st.lock();
        match option {
            settings::MODE => st.settings.mode = value.to_owned(),
            settings::MODEL => st.settings.set_model(value),
            settings::ULTRACODE => {
                if let Some(u) = st.settings.ultracode.as_mut() {
                    u.on = value == "true";
                }
            }
            _ => st.settings.effort = value.to_owned(),
        }
        Ok(())
    }

    pub(super) async fn set(self: &Arc<Self>, option: &str, value: &str, unlisted_model: bool) -> Result<(), String> {
        let proc = self.ensure().await?;
        // Claude Code also runs models it doesn't list, and answers for itself when it can't.
        if !(unlisted_model && option == settings::MODEL) && !self.st.lock().settings.valid(option, value) {
            return Err(format!("{option} has no value {value}"));
        }
        self.apply(&proc, option, value).await?;
        let mut st = self.st.lock();
        st.chosen.retain(|(o, _)| o != option);
        st.chosen.push((option.to_owned(), value.to_owned()));
        Ok(())
    }

    pub(super) fn announce_commands(self: &Arc<Self>) {
        let me = self.clone();
        // After the response that makes the session known.
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let commands = me.st.lock().settings.commands.clone();
            if let Some(shim) = me.shim() {
                shim.notify(vec![Update {
                    session: me.id.clone(),
                    update: json!({ "sessionUpdate": "available_commands_update", "availableCommands": commands }),
                }]);
            }
        });
    }

    /// Sends the history of a loaded session.
    pub(super) fn replay(&self, chain: &[Value]) {
        let mut updates = Vec::new();
        {
            let mut st = self.st.lock();
            for e in chain {
                match e.get("type").and_then(Value::as_str) {
                    Some("user") if history::is_turn_start(e) || e.pointer("/message/content").is_some() => {
                        let is_prompt = history::is_turn_start(e);
                        let msg = json!({ "type": "user", "message": e.get("message"),
                            "parent_tool_use_id": Value::Null, "tool_use_result": e.get("toolUseResult") });
                        updates.extend(if is_prompt { st.tr.on_history_user(&msg) } else { st.tr.on_message(&msg) });
                    }
                    Some("assistant") => {
                        let msg = json!({ "type": "assistant", "message": e.get("message"), "parent_tool_use_id": Value::Null });
                        updates.extend(st.tr.on_message(&msg));
                    }
                    Some("system") if e.get("subtype").and_then(Value::as_str) == Some("compact_boundary") => {
                        let n = |k: &str| e.pointer(&format!("/compactMetadata/{k}"));
                        let msg = json!({ "type": "system", "subtype": "compact_boundary", "uuid": e.get("uuid"),
                            "compact_metadata": { "pre_tokens": n("preTokens"), "post_tokens": n("postTokens"),
                                "duration_ms": n("durationMs") } });
                        updates.extend(st.tr.on_message(&msg));
                    }
                    _ => {}
                }
            }
            // Background subagents of the old process are gone.
            updates.extend(st.tr.stop_children());
            if let Some(title) = chain_title(self) {
                st.titled = true;
                updates.push(Update {
                    session: self.id.clone(),
                    update: json!({ "sessionUpdate": "session_info_update", "title": title }),
                });
            }
        }
        if let Some(shim) = self.shim() {
            shim.notify(updates);
        }
    }

    pub(super) async fn prompt(self: &Arc<Self>, prompt: &Value) -> Result<TurnEnd, (i64, String, Option<Value>)> {
        let proc = self.ensure().await.map_err(internal)?;
        let uuid = new_uuid(false);
        let message = user_message(prompt, &uuid, false);
        let rx = {
            let mut st = self.st.lock();
            if st.turn.is_some() {
                return Err(invalid("a turn is already running"));
            }
            // Stopped before it got here.
            if st.cancel_at.take().is_some_and(|t| t.elapsed() < EARLY_CANCEL) {
                return Ok(TurnEnd::Stop("cancelled"));
            }
            st.tr.new_turn();
            let (tx, rx) = oneshot::channel();
            st.turn = Some(Turn {
                uuids: vec![uuid],
                finished: Vec::new(),
                waiting: Vec::new(),
                done: Some(tx),
                cancelled: false,
                failure: None,
            });
            if !proc.send(&message) {
                st.turn = None;
                return Err(internal("Claude Code is not running"));
            }
            rx
        };
        Ok(rx.await.unwrap_or_else(|_| TurnEnd::Fail { message: "Claude Code exited.".into(), data: None }))
    }

    /// Sends `prompt` into the running turn: at Claude's next step, or `now`. Whether the
    /// client hears (by `id`) when the CLI takes or drops it.
    pub(super) fn steer(&self, prompt: Value, id: Option<String>, now: bool) -> Result<bool, String> {
        let uuid = new_uuid(true);
        let mut message = user_message(&prompt, &uuid, true);
        message["priority"] = json!(if now { "now" } else { "next" });
        let mut st = self.st.lock();
        let st = &mut *st;
        let proc = st.proc.clone().ok_or("Claude Code is not running")?;
        let turn = st.turn.as_mut().filter(|t| !t.cancelled).ok_or("no turn is running")?;
        let id = id.filter(|_| st.tracks_steers);
        turn.uuids.push(uuid.clone());
        if !proc.send(&message) {
            return Err("Claude Code is not running".into());
        }
        let waits = id.is_some();
        turn.waiting.extend(id.map(|id| Waiting { uuid, id, now: false }));
        Ok(waits)
    }

    /// The process and the uuid to run steer `id` at once, when it still waits and the CLI
    /// was not asked yet.
    pub(super) fn send_now(&self, id: &str) -> Result<Option<(Arc<Proc>, String)>, String> {
        let mut st = self.st.lock();
        if !st.sends_now {
            return Err("Claude Code can't take a waiting message at once".into());
        }
        let proc = st.proc.clone().ok_or("Claude Code is not running")?;
        let waiting = st.turn.as_mut().and_then(|t| t.waiting.iter_mut().find(|w| w.id == id && !w.now));
        Ok(waiting.map(|w| {
            w.now = true;
            (proc, w.uuid.clone())
        }))
    }

    pub(super) fn cancel(&self) {
        let proc = {
            let mut st = self.st.lock();
            if let Some(turn) = st.turn.as_mut() {
                turn.cancelled = true;
            } else if !st.autonomous {
                st.cancel_at = Some(Instant::now());
                return;
            }
            st.proc.clone()
        };
        if let (Some(proc), Some(shim)) = (proc, self.shim()) {
            shim.rt.spawn(async move {
                if let Err(e) = proc.control(json!({ "subtype": "interrupt", "cancel_queued": true })).await {
                    tracing::debug!("interrupting claude: {e}");
                }
            });
        }
    }

    pub(super) async fn stop_with_commands(&self) {
        // Take the process out of the session first so its exit isn't reported as a crash.
        let old = self.st.lock().proc.take();
        if let Some(proc) = old {
            if let Some(stop) = &proc.stop_with_commands {
                let (done, answer) = oneshot::channel();
                if stop.send(done).await.is_ok() {
                    let _ = answer.await;
                }
            }
            proc.kill.cancel();
            proc.end();
        }
    }

    pub(super) async fn rollback(self: &Arc<Self>, turns: usize, params: &Value) -> Result<(), String> {
        let shim = self.shim().ok_or("closed")?;
        let _guard = self.starting.lock().await;
        let (start, pending) = {
            let st = self.st.lock();
            if st.turn.is_some() {
                return Err("stop the agent first".into());
            }
            (st.start.clone(), st.pending)
        };
        let base = if pending || !matches!(start, Start::New { .. }) {
            start.clone()
        } else {
            Start::Resume { id: self.id.clone(), at: None }
        };
        let chain = shim.base_chain(&self.cwd, &base)?;
        let refs: Vec<&Value> = chain.iter().collect();
        let cut = history::cut(&refs, turns)?;
        let next = match (&base, cut) {
            (Start::Fork { from, .. }, Some(at)) => {
                Start::Fork { from: from.clone(), id: self.id.clone(), at: Some(at) }
            }
            (Start::Fork { .. } | Start::New { .. }, None) => Start::New { id: self.id.clone() },
            (Start::Resume { .. }, Some(at)) => Start::Resume { id: self.id.clone(), at: Some(at) },
            (Start::Resume { .. }, None) => return Err("Claude Code can't drop every turn of a saved session".into()),
            (Start::New { .. }, Some(_)) => return Ok(()),
        };
        if turns == 0 && next == start {
            return Ok(());
        }
        self.stop_with_commands().await;
        shim.save_pending(&self.id, Some(&next));
        {
            let mut st = self.st.lock();
            st.pending = true;
            st.tr = Translator::new(&self.id, self.cwd.clone(), shim.subagents.load(Ordering::Acquire));
            st.tr.seed_subagents(params);
        }
        self.launch(next).await.map(|_| ())
    }
}

/// Whether `result` ends `turn`: it answers a message after which the turn is over, or
/// (stopped) any of its messages, or names none (the CLI's own error before the turn began).
pub(super) fn belongs(turn: &Turn, result: &Value) -> bool {
    // Prompts are sent with the origin `human`, and their results echo it.
    if result.get("origin").is_some_and(|o| !o.is_null() && o.get("kind").and_then(Value::as_str) != Some("human")) {
        return false;
    }
    let mut uuids = strings(result.get("user_message_uuids"));
    uuids.extend(result.get("user_message_uuid").and_then(Value::as_str).map(str::to_owned));
    if uuids.is_empty() {
        return true;
    }
    uuids.iter().any(|u| turn.over_after(u)) || turn.cancelled && uuids.iter().any(|u| turn.uuids.contains(u))
}
