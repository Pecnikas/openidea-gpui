//! Starting the agent and opening its session.

use crate::acp::openidea::client_info;
use crate::extensions::{mcp, memory, skills};
use crate::manager::config::model_of;
use crate::manager::fork::{forked_turns, set_openidea_meta};
use crate::manager::shared::stage_key;
use crate::model::{AgentCapabilities, AgentConfigOption, AgentConfigVia, AgentEvent};
use crate::providers::provider;
use crate::task::client::Client;
use crate::task::session::recorded::RecordedLoad;
use crate::task::session::resume::is_codex_writer_conflict;
use crate::task::state::{PendingModel, TaskState};
use crate::task::turn::steer::steer_method;
use crate::task::update::REPLAY_GRACE;
use crate::task::{Live, McpNonceOwner, McpSessionNonceGuard, Task, config, now_ms};
use crate::{acp, native};
use ide_jsonrpc::{Peer, RpcError, codes};
use serde_json::{Value, json};
use std::collections::HashSet;

use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(crate) const STDERR_LINES: usize = 20;

/// Updates of a session's state rather than its conversation.
pub(in crate::task) const SESSION_STATE: [&str; 6] = [
    "session_info_update",
    "config_option_update",
    "current_mode_update",
    "available_commands_update",
    "usage_update",
    "prompt_suggestions_update",
];

impl Task {
    pub(crate) async fn ensure_session(self: &Arc<Self>, epoch: u64) -> Result<Live, String> {
        self.ensure_session_for(epoch, OpenFor::Message).await
    }

    pub(crate) async fn ensure_session_for(self: &Arc<Self>, epoch: u64, open_for: OpenFor) -> Result<Live, String> {
        self.ensure_session_with_copilot_acp(epoch, open_for, false).await
    }

    pub(in crate::task) async fn ensure_session_with_copilot_acp(
        self: &Arc<Self>,
        epoch: u64,
        open_for: OpenFor,
        force_copilot_acp: bool,
    ) -> Result<Live, String> {
        let _guard = self.connecting.lock().await;
        if self.shared.shut_down_since(epoch) {
            return Err("The agent manager shut down.".into());
        }
        if open_for == OpenFor::Refresh {
            // A closed task's history may still be on disk. Check it before releasing the idle peer.
            let task = self.clone();
            let old = tokio::task::spawn_blocking(move || {
                if task.file.lock().deleted {
                    return Err(String::from("The task was deleted."));
                }
                let mut live = task.live.lock();
                let s = task.state.lock();
                s.check_refresh()?;
                if *task.recorded_load.borrow() == RecordedLoad::Running
                    || task.start_fresh.load(Ordering::Acquire)
                    || live.as_ref().is_some_and(|l| !l.resumable)
                    || !task.permissions.lock().is_empty()
                {
                    return Err(String::from("The session is still active or cannot be resumed."));
                }
                Ok(live.take())
            })
            .await
            .map_err(|e| e.to_string())??;
            if let Some(old) = old {
                old.peer.kill();
            }
        }
        let live = self.live.lock().clone();
        if let Some(live) = live {
            if !live.peer.is_closed() {
                return Ok(live);
            }
            live.peer.end_children();
        }
        let (provider_id, saved, pending) = {
            let s = self.state.lock();
            (s.task.provider.clone(), s.session_id.clone(), s.pending_model.clone())
        };
        let pending_model = pending.as_ref();
        let raw_spec = self.shared.spec(&provider_id).ok_or_else(|| format!("unknown agent {provider_id}"))?;
        let can_fallback = !force_copilot_acp
            && raw_spec.driver == provider::Driver::Copilot
            && !self.shared.uses_copilot_acp_fallback(&raw_spec);
        let primary_spec = if raw_spec.driver == provider::Driver::Copilot && !can_fallback {
            native::copilot::acp_fallback_spec(&raw_spec)
        } else {
            raw_spec.clone()
        };
        let opened =
            match self.open_session(&provider_id, primary_spec, open_for, saved.clone(), pending_model, epoch).await {
                Ok(live) => Ok(live),
                Err(err)
                    if can_fallback
                        && err.acp_fallback != native::copilot::AcpFallback::None
                        && !self.shared.shut_down_since(epoch) =>
                {
                    ide_core::warn_with_output!(
                        err.message,
                        "agent task {}: Copilot headless session setup failed; falling back to `copilot --acp`",
                        self.id
                    );
                    let acp_spec = native::copilot::acp_fallback_spec(&raw_spec);
                    let fallback =
                        self.open_session(&provider_id, acp_spec, open_for, saved, pending_model, epoch).await;
                    if fallback.is_ok() && err.acp_fallback == native::copilot::AcpFallback::Sticky {
                        self.shared.mark_copilot_acp_fallback(&raw_spec);
                    }
                    fallback
                }
                Err(err) => Err(err),
            };
        let live = match opened {
            Ok(live) => live,
            Err(err) => {
                if !self.shared.shut_down_since(epoch) {
                    let mut s = self.state.lock();
                    if pending.is_some() && s.pending_model == pending {
                        s.pending_model = None;
                        drop(s);
                        self.persist_for_epoch(epoch);
                        self.emit_task();
                    }
                }
                return Err(err.message);
            }
        };
        let publication = (open_for == OpenFor::Refresh).then(|| self.file.lock());
        let mut slot = self.live.lock();
        if publication.as_ref().is_some_and(|file| file.deleted)
            || self.shared.shut_down_since(epoch)
            || live.peer.is_closed()
        {
            drop(slot);
            *self.connecting_peer.lock() = None;
            live.peer.kill();
            return Err("The agent manager shut down.".into());
        }
        *slot = Some(live.clone());
        drop(slot);
        *self.connecting_peer.lock() = None;
        Ok(live)
    }

    async fn open_session(
        self: &Arc<Self>,
        provider_id: &str,
        spec: provider::ProviderSpec,
        open_for: OpenFor,
        saved: Option<String>,
        pending_model: Option<&PendingModel>,
        epoch: u64,
    ) -> Result<Live, SessionOpenError> {
        let verified_cwd =
            self.verify_worktree_cwd_confined().map_err(|e| SessionOpenError::no_fallback(e.to_string()))?;
        let cwd = verified_cwd.as_path();
        let launch_cwd = cwd.to_path_buf();
        let base_id = spec.base_id().to_owned();
        let catalog_spec = (spec.driver == provider::Driver::Copilot).then(|| spec.clone());
        let (mut spec, login_spec) = tokio::task::spawn_blocking(move || {
            let spec = spec.resolve_for_launch_with_copilot_env(&launch_cwd, provider::prefer_stored_copilot_auth())?;
            let launch = spec.clone().prepare_node(&launch_cwd).map_err(|error| error.message)?;
            Ok::<_, String>((launch, spec))
        })
        .await
        .map_err(|e| SessionOpenError::no_fallback(e.to_string()))?
        .map_err(SessionOpenError::no_fallback)?;
        if self.shared.shut_down_since(epoch) {
            return Err(SessionOpenError::no_fallback("The agent manager shut down."));
        }
        if let Some(catalog_spec) = catalog_spec.as_ref()
            && let Some(saved_catalog) = self.shared.paths.catalogs.cached_matching(&self.shared, catalog_spec)
        {
            self.shared.paths.catalogs.copilot_catalogs().seed_from_saved(&spec, &saved_catalog);
        }
        let memory_delivery = self.stage_memory(&base_id, cwd).await;
        if spec.driver == provider::Driver::Acp && provider::is_copilot_provider(&base_id) {
            let mcp_overrides = self.state.lock().task.mcp_overrides.clone();
            for name in self.shared.mcp_servers_off_for_session(&base_id, &mcp_overrides) {
                spec.args.push("--disable-mcp-server".into());
                spec.args.push(name);
            }
            if let Some(mem) = memory_delivery.as_ref() {
                if mem.copilot_enable_memory == Some(true) {
                    spec.args.push("--enable-memory".into());
                }
                if mem.copilot_exclude_store_memory {
                    spec.args.push("--excluded-tools".into());
                    spec.args.push("store_memory".into());
                }
                if mem.copilot_disable_custom_instructions {
                    spec.args.push("--no-custom-instructions".into());
                }
            }
        }
        self.stderr.lock().clear();
        self.config_sent.lock().clear();
        let weak = Arc::downgrade(self);
        let on_stderr: Box<dyn Fn(String) + Send + Sync> = Box::new(move |line| {
            if let Some(t) = weak.upgrade()
                && !t.shared.shut_down_since(epoch)
            {
                let mut buf = t.stderr.lock();
                if buf.len() == STDERR_LINES {
                    buf.pop_front();
                }
                buf.push_back(line);
            }
        });
        // Speaks ACP v1 or v2, whichever the agent chooses; the task sees v1 either way.
        let client = Client::new(
            self,
            epoch,
            saved.as_deref().filter(|_| pending_model.is_some() || spec.driver == provider::Driver::Copilot),
        );
        let handler = acp::Dialect::wrap(client.clone());
        let raw_peer =
            (self.shared.connector)(&spec, cwd, handler.clone(), on_stderr).map_err(|e| SessionOpenError {
                message: format!("Couldn't start {} (`{}`): {e}", spec.name, spec.command),
                acp_fallback: if native::copilot::is_missing_binary_error(&e) {
                    native::copilot::AcpFallback::None
                } else {
                    native::copilot::AcpFallback::Sticky
                },
            })?;
        let mut stop_on_err = OpeningPeer::register(self, raw_peer.clone(), epoch)
            .ok_or_else(|| SessionOpenError::no_fallback("The agent manager shut down."))?;
        let peer = acp::Conn::new(raw_peer.clone(), handler);

        let init = peer.initialize(&client_info()).await.map_err(|e| {
            let acp_fallback = native::copilot::fallback_for_rpc_error(&e, false);
            SessionOpenError { message: self.describe(e), acp_fallback }
        })?;
        if let Some(args) = init.auth_methods.iter().find_map(|method| {
            if method.get("type").and_then(Value::as_str) != Some("terminal") {
                return None;
            }
            method.get("args")?.as_array()?.iter().map(|v| v.as_str().map(str::to_owned)).collect::<Option<Vec<_>>>()
        }) {
            self.shared.terminal_auth_args.write().insert(provider_id.to_owned(), args);
        }
        let sign_in_message = login_spec.sign_in_message(&init.auth_methods);
        let can_load = init.load_session();
        if !can_load && saved.is_some() && self.adopts_replay() {
            return Err(SessionOpenError::no_fallback("The agent no longer supports resuming the selected session."));
        }
        let (capabilities, embedded) = capabilities_of(&init);
        let (mcp_overrides, project_root) = {
            let s = self.state.lock();
            (s.task.mcp_overrides.clone(), s.task.project_root.clone().map(|p| p.0))
        };
        let mcp_nonce = if mcp_overrides.get(mcp::BUILTIN_MCP_NAME) == Some(&false) {
            None
        } else {
            ide_mcp::mint_session_nonce().ok().map(|nonce| {
                self.shared
                    .mcp_session_nonces
                    .lock()
                    .insert(nonce.clone(), McpNonceOwner { task_id: self.id.clone(), peer: raw_peer });
                Arc::new(McpSessionNonceGuard { nonces: self.shared.mcp_session_nonces.clone(), nonce })
            })
        };
        let mcp_servers = self.shared.mcp_servers_for_session(
            &base_id,
            &init,
            &mcp_overrides,
            mcp_nonce.as_ref().map(|g| g.nonce.as_str()),
        );
        let roots = self.shared.additional_directories(&init, cwd, project_root.as_deref());
        let skills_delivery = self.stage_skills(stage_key(spec.driver), cwd).await;
        // Agents that compare canonical paths fail in a symlinked directory (macOS `/tmp`).
        let cwd_s = dunce::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf()).to_string_lossy().into_owned();
        let pending_native_fork = self.state.lock().pending_native_fork.clone();

        let mut opening_params =
            session_params(&cwd_s, &mcp_servers, skills_delivery.as_ref(), memory_delivery.as_ref(), &roots);
        if spec.driver == provider::Driver::Codex {
            let s = self.state.lock();
            let mut wanted = s.wanted.clone();
            if let Some(pending) = pending_model {
                pending.apply(&mut wanted, &s.task.config);
            }
            // Restore intent even when the resumed model cannot expose the Fast control.
            if let Some(fast) =
                wanted.iter().find(|c| c.id == "service_tier").and_then(|c| c.value.parse::<bool>().ok())
            {
                opening_params["_meta"]["openidea"]["codexFast"] = json!(fast);
            }
        }

        let mut tried_auth = false;
        let mut session = None;
        if open_for == OpenFor::Refresh && pending_native_fork.is_some() {
            return Err(SessionOpenError::no_fallback("The session changed while refreshing."));
        }
        if let Some(fork) = pending_native_fork {
            if !capabilities.fork {
                return Err(SessionOpenError::no_fallback("the agent can't continue a recorded session"));
            }
            let mut params = opening_params.clone();
            params["sessionId"] = json!(&fork.source);
            if let Some(target) = &fork.target {
                set_openidea_meta(&mut params, "forkSessionId", json!(target));
            }
            if let Some(turns) = fork.turns {
                set_openidea_meta(&mut params, "forkTurns", json!(turns));
            }
            let reply = self
                .request_with_auth(&peer, &init, &mut tried_auth, "session/fork", params)
                .await
                .map_err(|e| SessionOpenError::no_fallback(self.describe(e)))?;
            let id = reply
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| SessionOpenError::no_fallback("the agent returned no session"))?
                .to_owned();
            if fork.turns.is_some() && forked_turns(&reply) == fork.turns {
                self.state.lock().pending_rollback = 0;
            }
            session = Some((id, reply));
        } else {
            let start_fresh = self.start_fresh.load(Ordering::Acquire);
            if (pending_model.is_some() || open_for == OpenFor::Refresh)
                && (saved.is_none() || !can_load || start_fresh)
            {
                return Err(SessionOpenError::no_fallback("The agent does not support resuming this session."));
            }
            if let (Some(id), true, false) = (saved, can_load, start_fresh) {
                // The replay goes before what this turn already showed (the user's message).
                let refresh = open_for == OpenFor::Refresh;
                if refresh {
                    let candidate = self.state.lock().history.conversation.refresh_candidate();
                    *client.refresh.lock() = Some((id.clone(), base_id == "cursor", candidate));
                }
                let shown = (!refresh && self.adopts_replay()).then(|| self.take_entries());
                *self.loading_session.lock() = Some(id.clone());
                self.replaying.store(true, Ordering::Release);
                let mut params = opening_params.clone();
                params["sessionId"] = json!(&id);
                if !refresh && shown.is_none() {
                    self.add_subagent_links(&mut params, usize::MAX);
                }
                let loaded = self
                    .load_session_with_recovery(
                        &peer,
                        &init,
                        &mut tried_auth,
                        spec.driver,
                        &id,
                        params,
                        shown.is_some(),
                        epoch,
                    )
                    .await;
                tokio::time::sleep(REPLAY_GRACE).await;
                self.replaying.store(false, Ordering::Release);
                *self.loading_session.lock() = None;
                if let Some(shown) = shown {
                    if loaded.is_ok() {
                        self.adopting_replay.store(false, Ordering::Release);
                        let mut state = self.state.lock();
                        let cut =
                            if state.task.imported { state.history.conversation.defer_tool_tail(None) } else { None };
                        let changed = self.end_turn(&mut state, None);
                        drop(state);
                        if let Some(length) = cut {
                            self.streamed.lock().clear();
                            self.shared.emit(AgentEvent::Truncated { task: self.id.clone(), length: length as u32 });
                        }
                        self.mark_dirty(changed);
                    } else {
                        // A failed load may still have replayed part of it.
                        self.take_entries();
                    }
                    for entry in shown {
                        self.push_entry(entry);
                    }
                }
                match loaded {
                    Ok(v) => session = Some((id, v)),
                    // Not silently: a new session would lose the conversation and replace the saved id.
                    Err(e) => {
                        if self.shared.shut_down_since(epoch) {
                            return Err(SessionOpenError::no_fallback("The agent manager shut down."));
                        }
                        ide_core::warn_with_output!(e, "agent task {}: session/load failed", self.id);
                        if let Some(message) = self.sign_in_error(&e, Some(&sign_in_message)) {
                            return Err(SessionOpenError::no_fallback(message));
                        }
                        // Warm-up, timeouts and writer conflicts can clear before the next attempt,
                        // and only a message whose failure the user sees may give up the session.
                        let writer_conflict = is_codex_writer_conflict(spec.driver, &e);
                        if writer_conflict && open_for == OpenFor::Message {
                            return Err(SessionOpenError::no_fallback(format!(
                                "Couldn't reopen this conversation's {} session: {}\n\nAnother Codex process or \
                                 session still holds this thread's writer lock. Close it and Retry, or Fork to \
                                 continue in a new writable session.",
                                spec.name,
                                self.describe(e)
                            )));
                        }
                        if acp::service_warming_up(&e)
                            || matches!(e, RpcError::Timeout)
                            || writer_conflict
                            || pending_model.is_some()
                            || open_for != OpenFor::Message
                        {
                            return Err(SessionOpenError::no_fallback(format!(
                                "Couldn't reopen this conversation's {} session: {}",
                                spec.name,
                                self.describe(e)
                            )));
                        }
                        self.start_fresh.store(true, Ordering::Release);
                        return Err(SessionOpenError::no_fallback(format!(
                            "Couldn't reopen this conversation's {} session: {}\n\nSend the message again to \
                             continue in a new session. The agent won't see the earlier conversation.",
                            spec.name,
                            self.describe(e)
                        )));
                    }
                }
            }
        }
        let resumed = session.is_some();
        let (session_id, result) = match session {
            Some(s) => s,
            None => {
                let mut params = opening_params;
                if self.state.lock().ephemeral {
                    mark_ephemeral(&mut params);
                }
                let v = self.request_with_auth(&peer, &init, &mut tried_auth, "session/new", params).await.map_err(
                    |e| match self.sign_in_error(&e, Some(&sign_in_message)) {
                        Some(msg) => SessionOpenError::no_fallback(msg),
                        None => {
                            let acp_fallback = native::copilot::fallback_for_rpc_error(&e, true);
                            SessionOpenError { message: self.describe(e), acp_fallback }
                        }
                    },
                )?;
                let id = v
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| SessionOpenError {
                        message: "the agent returned no session".into(),
                        acp_fallback: native::copilot::AcpFallback::Sticky,
                    })?
                    .to_owned();
                (id, v)
            }
        };

        // A fork of an earlier point: the copied session still has the later turns.
        let pending = std::mem::take(&mut self.state.lock().pending_rollback);
        if pending > 0 {
            if resumed && capabilities.rollback {
                let mut params = json!({ "sessionId": session_id, "turns": pending });
                self.add_subagent_links(&mut params, usize::MAX);
                if let Err(e) = peer.request::<_, Value>("_openidea/rollback", params, None).await {
                    tracing::warn!("agent task {}: dropping {pending} forked turns failed: {e}", self.id);
                }
            } else {
                tracing::warn!("agent task {}: can't drop {pending} forked turns", self.id);
            }
        }

        // The session's settings, then the user's choices on top.
        // A session that reports none keeps the last known ones, but what is set is unknown.
        let mut reported = config::options_of(&result);
        if let Some(update) = client.take_opening_config()
            && let Some(config) = update.get("configOptions")
            && (spec.driver == provider::Driver::Copilot
                || reported.iter().all(|o| o.category.as_deref() != Some("model")))
        {
            config::merge_update(&mut reported, config);
        }
        let known = !reported.is_empty();
        if known {
            self.shared.remember(provider_id, Some(&reported), None, model_of(&reported).as_deref());
        }
        let (mut options, mut wanted, ceiling_active, effective_perm_mode) = {
            let s = self.state.lock();
            let options = if known { reported } else { s.task.config.clone() };
            let mut wanted = s.wanted.clone();
            if let Some(pending) = pending_model {
                pending.apply(&mut wanted, &s.task.config);
            }
            let auto_perm = s.task.automation.as_ref().map(|a| a.permissions.unwrap_or_default());
            let sched_perm = s.active_scheduled_turn.as_ref().map(|m| m.permissions);
            let ceiling_active = auto_perm.is_some() || sched_perm.is_some();
            let effective_perm_mode = sched_perm.unwrap_or(auto_perm);
            (options, wanted, ceiling_active, effective_perm_mode)
        };
        config::add_client_options(&spec, &mut options);
        let interactive = self
            .shared
            .new_task_approvals
            .read()
            .as_ref()
            .map(|h| h())
            .unwrap_or(ide_core::settings::NewTaskApprovals::Bypass);
        if ceiling_active {
            // Compute clamped choices on a scratch copy of `options` so `options[i].current` still
            // reflects what the CLI reported and the `wanted` loop below sends any needed downgrade!
            let mut scratch = options.clone();
            config::clamp_automation_permissions(&base_id, effective_perm_mode, interactive, &mut scratch, &mut wanted);
        }
        // Changing model can replace the effort / context-tier choices; validate those only afterwards.
        wanted.sort_by_key(|c| {
            if let Some(pending) = pending_model {
                if c == &pending.model {
                    return 0;
                }
                if pending.choices.contains(c) {
                    return 2;
                }
            }
            match options.iter().find(|o| o.id == c.id) {
                Some(o) if o.category.as_deref() == Some("model") => 0,
                Some(o) if config::is_per_model_option(o) => 2,
                None if c.id == "model" => 0,
                None if config::is_per_model_option_id(&c.id) => 2,
                _ => 1,
            }
        });
        let mut model_options = known;
        for choice in &wanted {
            let pending = pending_model.is_some_and(|p| &p.model == choice);
            let explicit = pending_model.is_some_and(|p| p.choices.contains(choice));
            // The agent decides about a model it doesn't list, and its refusal reaches the user.
            let unlisted_model = self.shared.paths.catalogs.is_unlisted(&self.shared, provider_id, &choice.value)
                && options.iter().any(|o| {
                    o.id == choice.id
                        && o.category.as_deref() == Some("model")
                        && !o.values.iter().any(|v| v.value == choice.value)
                });
            let pending_missing = pending
                && !unlisted_model
                && !options.iter().any(|o| {
                    o.id == choice.id
                        && (o.values.iter().any(|v| v.value == choice.value)
                            || (known && o.current.as_deref() == Some(choice.value.as_str())))
                });
            let explicit_missing = explicit
                && (!model_options
                    || !options.iter().any(|o| {
                        o.id == choice.id
                            && config::is_per_model_option(o)
                            && o.values.iter().any(|v| v.value == choice.value)
                    }));
            // On a resumed Copilot session backed by a stale catalog, allow a pending model or
            // per-model choice missing from the stale list to reach `set_config`, which refreshes
            // the catalog once before rejecting an unknown value.
            let copilot_stale_probe = spec.driver == provider::Driver::Copilot && (pending_missing || explicit_missing);
            if pending_missing && !copilot_stale_probe {
                return Err(SessionOpenError::no_fallback(format!(
                    "The reloaded session does not offer model {}.",
                    choice.value
                )));
            }
            if explicit_missing && !copilot_stale_probe {
                return Err(SessionOpenError::no_fallback(format!(
                    "The selected model no longer offers {} value {}.",
                    choice.id, choice.value
                )));
            }
            // An option the session doesn't offer yet is set once it does (`apply_late_choices`).
            let o = match options.iter().find(|o| o.id == choice.id).cloned() {
                Some(o) => o,
                None if copilot_stale_probe => AgentConfigOption {
                    id: choice.id.clone(),
                    name: choice.id.clone(),
                    description: None,
                    category: None,
                    current: None,
                    default_value: None,
                    values: Vec::new(),
                    via: AgentConfigVia::Option,
                    boolean: None,
                },
                None => continue,
            };
            if config::is_client_approval(&o.id) {
                if o.values.iter().any(|v| v.value == choice.value)
                    && let Some(option) = options.iter_mut().find(|o| o.id == choice.id)
                {
                    option.current = Some(choice.value.clone());
                }
                continue;
            }
            if config::is_per_model_option(&o) && !model_options && !copilot_stale_probe {
                continue;
            }
            // A displayed tier can be inherited. Preserve an explicit Fast/Standard choice
            // even when it currently looks the same, so subsequent turns receive the override.
            let already =
                o.id != "service_tier" && (known || explicit) && o.current.as_deref() == Some(choice.value.as_str());
            if already || (!unlisted_model && !copilot_stale_probe && !o.values.iter().any(|v| v.value == choice.value))
            {
                continue;
            }
            let required_ceiling_opt = ceiling_active && config::is_approval_option(&o);
            self.config_sent.lock().insert((choice.id.clone(), choice.value.clone()));
            let (method, mut params) = config::set_request(&o, &choice.value);
            params["sessionId"] = json!(session_id);
            if unlisted_model {
                set_openidea_meta(&mut params, "unlistedModel", json!(true));
            }
            match peer.request::<_, Value>(method, params, None).await {
                Ok(reply) => {
                    let observed = client.take_opening_config();
                    let report =
                        if reply.get("configOptions").is_some() { &reply } else { observed.as_ref().unwrap_or(&reply) };
                    if pending && !config::accepts_model(report, &o.id, &choice.value) {
                        return Err(SessionOpenError::no_fallback(format!(
                            "The reloaded session did not switch to model {}.",
                            choice.value
                        )));
                    }
                    if let Some(fresh) = report.get("configOptions") {
                        config::merge_session_update(&spec, &mut options, fresh, &[]);
                        if explicit
                            && !options.iter().any(|option| {
                                option.id == choice.id && option.current.as_deref() == Some(choice.value.as_str())
                            })
                        {
                            return Err(SessionOpenError::no_fallback(format!(
                                "The selected model did not accept {} value {}.",
                                choice.id, choice.value
                            )));
                        }
                        model_options = true;
                    } else {
                        if o.category.as_deref() == Some("model") {
                            if o.current.as_deref() != Some(choice.value.as_str()) {
                                options.retain(|o| !config::is_per_model_option(o));
                            }
                            model_options = false;
                        }
                        if let Some(o) = options.iter_mut().find(|o| o.id == choice.id) {
                            o.current = Some(choice.value.clone());
                        }
                    }
                }
                Err(RpcError::Server { code: codes::INVALID_PARAMS, .. }) if copilot_stale_probe && pending => {
                    return Err(SessionOpenError::no_fallback(format!(
                        "The reloaded session does not offer model {}.",
                        choice.value
                    )));
                }
                Err(RpcError::Server { code: codes::INVALID_PARAMS, .. }) if copilot_stale_probe && explicit => {
                    return Err(SessionOpenError::no_fallback(format!(
                        "The selected model no longer offers {} value {}.",
                        choice.id, choice.value
                    )));
                }
                Err(e) if pending || explicit || required_ceiling_opt || unlisted_model => {
                    return Err(SessionOpenError::no_fallback(self.describe(e)));
                }
                Err(e) => tracing::warn!("agent task {}: setting {} to {} failed: {e}", self.id, o.id, choice.value),
            }
        }
        if ceiling_active {
            config::verify_automation_ceiling(&base_id, effective_perm_mode, interactive, &options)
                .map_err(SessionOpenError::no_fallback)?;
        }
        if self.shared.shut_down_since(epoch) {
            return Err(SessionOpenError::no_fallback("The agent manager shut down."));
        }
        let publication = (open_for == OpenFor::Refresh).then(|| self.file.lock());
        if publication.as_ref().is_some_and(|file| file.deleted) {
            return Err(SessionOpenError::no_fallback("The task was deleted."));
        }
        let remembered = {
            let mut s = self.state.lock();
            if self.shared.shut_down_since(epoch) {
                return Err(SessionOpenError::no_fallback("The agent manager shut down."));
            }
            {
                // Atomically drain any buffered background catalog refresh and disable opening
                // capture while holding `self.state`, so later `config_option_update` notifications
                // queue behind this write and never get clobbered.
                let mut opening = client.opening_config.lock();
                if spec.driver == provider::Driver::Copilot
                    && let Some(update) = opening.as_mut().and_then(|o| o.options.take())
                    && let Some(fresh) = update.get("configOptions")
                {
                    config::merge_session_update(&spec, &mut options, fresh, &[]);
                }
                *opening = None;
            }
            if let Some(pending) = pending_model {
                if s.pending_model.as_ref() != Some(pending) {
                    return Err(SessionOpenError::no_fallback(
                        "The pending model settings changed while reopening the session.",
                    ));
                }
                let TaskState { task, wanted, .. } = &mut *s;
                pending.apply(wanted, &task.config);
            }
            if open_for == OpenFor::Refresh {
                s.check_refresh().map_err(SessionOpenError::no_fallback)?;
                let (parent, _, mut replay) = client
                    .refresh
                    .lock()
                    .take()
                    .ok_or_else(|| SessionOpenError::no_fallback("No session history received."))?;
                let current = &s.history.conversation;
                replay.defer_tool_tail(Some(current.main.entries.len()));
                replay.end_turn(None, &HashSet::new());
                let conflict = || {
                    SessionOpenError::no_fallback(
                        "The recording is empty or conflicts with the saved conversation. The conversation was kept.",
                    )
                };
                if parent != session_id || s.session_id.as_ref() != Some(&session_id) {
                    return Err(conflict());
                }
                let changed = replay.recording_changes(current).ok_or_else(conflict)?;
                if !changed.is_empty() {
                    s.history.conversation = replay;
                    self.streamed.lock().clear();
                    self.mark_dirty(changed);
                    s.task.updated_ms = now_ms();
                }
                self.adopting_replay.store(false, Ordering::Release);
            }
            let remembered = options.clone();
            s.task.model = model_of(&options).or(s.task.model.take());
            s.task.config = options;
            s.pending_model = None;
            s.task.capabilities = capabilities;
            if !s.task.capabilities.context_usage || s.session_id.as_deref() != Some(session_id.as_str()) {
                s.invalidate_context_usage();
            }
            s.session_id = Some(session_id.clone());
            // The recorded session is forked (or the fork resumed): the one-shot intent is spent.
            s.pending_native_fork = None;
            self.start_fresh.store(false, Ordering::Release);
            // The (re)started process runs nothing yet: whatever it reports next is all of it.
            s.background_tasks = Vec::new();
            s.task.background.clear();
            remembered
        };
        let model = model_of(&remembered).filter(|_| model_options);
        self.shared.remember(provider_id, Some(&remembered), None, model.as_deref());
        self.persist_soon_for_epoch(epoch);
        self.emit_task();
        drop(publication);
        stop_on_err.hand_off();
        Ok(Live {
            provider: provider_id.to_owned(),
            driver: spec.driver,
            sign_in_message,
            peer,
            session: session_id,
            capabilities,
            embedded,
            resumable: can_load,
            init,
            mcp_nonce,
        })
    }
}

pub(crate) fn capabilities_of(init: &acp::Negotiated) -> (AgentCapabilities, bool) {
    let meta = |p: &str| init.meta(p).and_then(Value::as_bool) == Some(true);
    let capabilities = AgentCapabilities {
        images: init.prompt("image"),
        fork: init.session("fork"),
        rollback: meta("/openidea/rollback"),
        steer: steer_method(init).is_some(),
        background_tasks: meta("/openidea/backgroundTasks"),
        context_usage: meta("/openidea/contextUsage"),
        audio: init.prompt("audio"),
        documents: init.prompt("documents") || meta("/openidea/documents"),
    };
    (capabilities, init.prompt("embeddedContext"))
}

/// The MCP servers of a session, and the names of the ones off for it.
pub(crate) struct McpForSession {
    pub(crate) servers: Vec<Value>,
    pub(crate) off: Vec<String>,
}

/// The session parameters `session/new`, `session/load` and `session/fork` share: the MCP
/// servers, and the ones off for this session, so an agent that also loads its own
/// configuration (Claude Code) can keep a same-named server of it off too — plus the
/// session's staged skills for the drivers that take them, and the workspace's other roots.
pub(crate) fn session_params(
    cwd: &str,
    mcp: &McpForSession,
    skills: Option<&skills::Delivery>,
    memory: Option<&memory::Delivery>,
    roots: &[String],
) -> Value {
    let mut params = json!({ "cwd": cwd, "mcpServers": mcp.servers });
    if !roots.is_empty() {
        params["additionalDirectories"] = json!(roots);
    }
    let mut meta = json!({});
    if !mcp.off.is_empty() {
        meta["mcpServersOff"] = json!(mcp.off);
    }
    if let Some(skills) = skills
        && let Ok(v) = serde_json::to_value(skills)
    {
        meta["skills"] = v;
    }
    if let Some(memory) = memory
        && let Ok(v) = serde_json::to_value(memory)
        && v.as_object().is_some_and(|m| !m.is_empty())
    {
        meta["memory"] = v;
    }
    if !meta.is_null() && meta.as_object().is_some_and(|m| !m.is_empty()) {
        params["_meta"] = json!({ "openidea": meta });
    }
    params
}

/// `_meta.openidea.ephemeral` of `session/new`: the native drivers start the session without
/// saving it (Claude Code `--no-session-persistence`, Codex `ephemeral` threads).
pub(crate) fn mark_ephemeral(params: &mut Value) {
    if !params["_meta"]["openidea"].is_object() {
        params["_meta"]["openidea"] = json!({});
    }
    params["_meta"]["openidea"]["ephemeral"] = json!(true);
}

/// The name agents know the built-in server by (its tools are `mcp__OpenIDEA__…` in Claude Code).
pub(crate) const BUILTIN_SERVER: &str = "OpenIDEA";

pub(crate) fn stdio_mcp_servers(
    executable: Option<&std::path::Path>,
    supported: bool,
    root: &std::path::Path,
    session_nonce: Option<&str>,
) -> Vec<Value> {
    let Some(executable) = executable.filter(|_| supported) else { return Vec::new() };
    let command = ide_mcp::stdio_command(executable, root);
    let mut env = bridge_env(|name| std::env::var(name).ok());
    if let Some(nonce) = session_nonce.filter(|s| !s.is_empty()) {
        env.push(json!({ "name": ide_mcp::SESSION_NONCE_ENV, "value": nonce }));
    }
    vec![json!({ "name": BUILTIN_SERVER, "command": command[0], "args": command[1..], "env": env })]
}

/// What the bridge finds the app or `openidea-server` that runs the agent by: an agent may start it with a clean
/// environment.
pub(crate) fn bridge_env(var: impl Fn(&str) -> Option<String>) -> Vec<Value> {
    ["OPENIDEA_SERVER_HOME", ide_core::platform::APP_DATA_DIR_ENV]
        .into_iter()
        .filter_map(|name| var(name).map(|value| json!({ "name": name, "value": value })))
        .collect()
}

struct SessionOpenError {
    message: String,
    acp_fallback: native::copilot::AcpFallback,
}

impl SessionOpenError {
    fn no_fallback(message: impl Into<String>) -> Self {
        Self { message: message.into(), acp_fallback: native::copilot::AcpFallback::None }
    }
}

/// Why a session opens: for a message, whose failure the user sees, or to show the recorded history.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpenFor {
    Message,
    History,
    Refresh,
}

/// Registers an opening peer on `task.connecting_peer` so `kill()` can terminate it
/// mid-handshake, and kills it on early error return.
struct OpeningPeer<'a> {
    task: &'a Task,
    peer: Option<Peer>,
}

impl<'a> OpeningPeer<'a> {
    fn register(task: &'a Task, peer: Peer, epoch: u64) -> Option<Self> {
        let file = task.file.lock();
        let mut slot = task.connecting_peer.lock();
        if file.deleted || task.shared.shut_down_since(epoch) {
            drop(slot);
            peer.kill();
            return None;
        }
        *slot = Some(peer.clone());
        Some(Self { task, peer: Some(peer) })
    }

    /// Hands ownership to `ensure_session`, which clears `connecting_peer` right after
    /// publishing `live` so there is no gap where `kill()` could miss the peer.
    fn hand_off(&mut self) {
        self.peer = None;
    }
}

impl Drop for OpeningPeer<'_> {
    fn drop(&mut self) {
        if let Some(peer) = self.peer.take() {
            *self.task.connecting_peer.lock() = None;
            peer.kill();
        }
    }
}

pub(in crate::task) fn is_headless_protocol_error(code: i64) -> bool {
    matches!(
        code,
        ide_jsonrpc::codes::PARSE_ERROR
            | ide_jsonrpc::codes::INVALID_REQUEST
            | ide_jsonrpc::codes::METHOD_NOT_FOUND
            | ide_jsonrpc::codes::INVALID_PARAMS
    )
}
