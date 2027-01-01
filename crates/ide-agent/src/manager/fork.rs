//! Tasks that start from the conversation of another session.

use super::AgentManager;
use crate::manager::config::model_of;
use crate::manager::shared::stage_key;
use crate::model::{AgentStatus, AgentTask, Isolation};
use crate::providers::provider;
use crate::task::session::open::session_params;
use crate::task::session::recorded::RECORDED_SESSION_AGENTS;
use crate::task::store::TaskFile;
use crate::task::turn::checkout::{running_turn, turn_never_ran, turn_starts};
use crate::task::{Task, config, now_ms};
use ide_core::{IdeError, IdeResult, IpcPath};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

use std::path::{Path, PathBuf};

/// A session to start as a fork of the recorded one: its source, and the id the host
/// chooses for the fork (claude); codex assigns its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ForkStart {
    pub(crate) source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) target: Option<String>,
    /// The source's turns the fork keeps; the agent drops the rest as it forks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) turns: Option<u32>,
}

/// A canonical lowercase UUID, the only session id shape either native agent writes.
pub(crate) fn canonical_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
            }
        })
}

impl AgentManager {
    /// Forks a recorded external session into a new task: its first turn continues the
    /// recording as the agent's own fork, under an id the host chooses. The session must
    /// belong to this project and have been recorded in `cwd`.
    pub fn fork_session(&self, provider: &str, session_id: &str, cwd: &Path) -> IdeResult<AgentTask> {
        if !RECORDED_SESSION_AGENTS.contains(&provider) {
            return Err(IdeError::invalid(format!("cannot fork {provider} sessions")));
        }
        if !canonical_uuid(session_id) {
            return Err(IdeError::invalid("the recorded session has no canonical id"));
        }
        let spec = self.shared.spec(provider).ok_or_else(|| IdeError::invalid(format!("unknown agent {provider}")))?;
        if self.imported_session_ids().contains(&(provider.to_owned(), session_id.to_owned())) {
            return Err(IdeError::invalid("that session is already a task"));
        }
        let found = self
            .external_sessions()
            .into_iter()
            .find(|s| s.provider == provider && s.session_id == session_id)
            .ok_or_else(|| IdeError::not_found(format!("unknown {provider} session {session_id}")))?;
        let recorded = found
            .cwd
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| IdeError::invalid("the recorded session has no working directory"))?;
        let canonical = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        if canonical(cwd) != canonical(&recorded) {
            return Err(IdeError::invalid("the session was recorded in another directory"));
        }
        let root = self.shared.paths.project_root.clone();
        let config = self.shared.known_config(&spec.id);
        let now = now_ms();
        let id = uuid::Uuid::new_v4().simple().to_string();
        // The host names the fork's session id for claude; codex and Copilot assign their own.
        let target = (provider == "claude").then(|| uuid::Uuid::new_v4().to_string());
        let task = AgentTask {
            turn_ended: false,
            imported: false,
            prompt_suggestions: Box::default(),
            comparison: None,
            expired_checkpoints: None,
            project_root: Some(IpcPath(root)),
            id,
            title: found.title,
            provider: spec.id.clone(),
            model: model_of(&config),
            status: AgentStatus::Ready,
            isolation: Isolation::Local,
            cwd: IpcPath(recorded),
            branch: None,
            base: None,
            base_commit: None,
            error: None,
            created_ms: now,
            updated_ms: now,
            config,
            commands: self.shared.known_commands(&spec.id),
            usage: None,
            queue: Vec::new(),
            steering: Vec::new(),
            capabilities: self.shared.probes.lock().get(&spec.id).map(|p| p.capabilities).unwrap_or_default(),
            resets_ms: None,
            retry: None,
            background: Box::default(),
            mcp_overrides: BTreeMap::new(),
            skill_overrides: BTreeMap::new(),
            memory_overrides: None,
            stats: Box::default(),
            interrupted: None,
            unread: false,
            recovery_window_mins: None,
            automation: None,
        };
        let file = TaskFile {
            task: task.clone(),
            session_id: target.clone(),
            entries: Vec::new(),
            wanted: Vec::new(),
            pending_model: None,
            pending_switch: None,
            before: BTreeMap::new(),
            saved: None,
            touched: Some(BTreeSet::new()),
            ide_saves: BTreeMap::new(),
            turn: None,
            turns: Vec::new(),
            unsent_turns: BTreeSet::new(),
            subagents: Vec::new(),
            pending_rollback: 0,
            title_renamed: true,
            auto_title: None,
            ephemeral: false,
            pending_native_fork: Some(ForkStart { source: session_id.to_owned(), target, turns: None }),
            context_usage: None,
        };
        let handle = Task::restore(file, self.shared.clone());
        let epoch = {
            let mut tasks = self.tasks.write();
            let epoch = self.shared.shutdown_epoch();
            tasks.insert(task.id.clone(), handle.clone());
            epoch
        };
        handle.emit_task();
        handle.persist();
        handle.load_recorded_session(epoch);
        Ok(task)
    }

    /// Copies the task's conversation into a new task in the same directory, up to its
    /// first `turns` turns (all the finished ones when `None`). The copy loads its own session on
    /// its first message.
    pub async fn fork(&self, id: &str, turns: Option<u32>) -> IdeResult<AgentTask> {
        let source = self.task(id)?;
        // While a turn runs, the copy stops before it.
        let running = {
            let s = source.state.lock();
            let turn_runs =
                matches!(s.task.status, AgentStatus::Starting | AgentStatus::Running | AgentStatus::NeedsInput)
                    && running_turn(&s.history.conversation.main.entries).is_some();
            if s.removing_worktree || (s.busy && !turn_runs) {
                return Err(IdeError::invalid("wait until the agent is done"));
            }
            s.busy
        };
        let epoch = self.shared.shutdown_epoch();
        // A Codex fork must be opened by its own task: the creating app-server owns its writer.
        // It can also fork a recorded thread whose writer is held by another process.
        let (source_provider, source_session) = {
            let s = source.state.lock();
            (s.task.provider.clone(), s.session_id.clone())
        };
        let codex_source = source
            .shared
            .spec(&source_provider)
            .is_some_and(|spec| spec.driver == provider::Driver::Codex)
            .then_some(source_session)
            .flatten();
        let live = if codex_source.is_none() {
            Some(source.ensure_session(epoch).await.map_err(IdeError::internal)?)
        } else {
            None
        };
        // The agent's session knows only the turns that were sent to it.
        let (keep, sent_keep, sent_total) = {
            let s = source.state.lock();
            let starts = turn_starts(&s.history.conversation.main.entries);
            let total = starts.len() as u32;
            let done = total - u32::from(running);
            let keep = turns.unwrap_or(done).min(done);
            let sent = |turns: u32| (0..turns as usize).filter(|&t| !turn_never_ran(&s, &starts, t)).count() as u32;
            (keep, sent(keep), sent(total))
        };
        let capabilities = live.as_ref().map(|l| l.capabilities).unwrap_or(source.state.lock().task.capabilities);
        if !capabilities.fork || (sent_keep < sent_total && !capabilities.rollback) {
            return Err(IdeError::invalid("this agent can't copy a conversation from there"));
        }
        if sent_keep == 0 && running {
            return Err(IdeError::invalid("wait until the agent finishes its first turn"));
        }
        let session = if let Some(live) = &live {
            let (cwd, provider_id, mcp_overrides, project_root) = {
                let s = source.state.lock();
                let t = &s.task;
                (t.cwd.0.clone(), t.provider.clone(), t.mcp_overrides.clone(), t.project_root.clone().map(|p| p.0))
            };
            let base_id = source.shared.base_id(&provider_id);
            let mcp_servers = source.shared.mcp_servers_for_session(&base_id, &live.init, &mcp_overrides, None);
            let roots = source.shared.additional_directories(&live.init, &cwd, project_root.as_deref());
            let skills_delivery = source.stage_skills(stage_key(live.driver), &cwd).await;
            let memory_delivery = source.stage_memory(&base_id, &cwd).await;
            let cwd_s = dunce::canonicalize(&cwd).unwrap_or(cwd).to_string_lossy().into_owned();
            let reply: Value = live
                .peer
                .request(
                    "session/fork",
                    {
                        let mut params = session_params(
                            &cwd_s,
                            &mcp_servers,
                            skills_delivery.as_ref(),
                            memory_delivery.as_ref(),
                            &roots,
                        );
                        params["sessionId"] = json!(live.session);
                        set_openidea_meta(&mut params, "forkTurns", json!(sent_keep));
                        params
                    },
                    None,
                )
                .await
                .map_err(|e| IdeError::internal(source.describe(e)))?;
            let id = reply
                .get("sessionId")
                .and_then(Value::as_str)
                .ok_or_else(|| IdeError::internal("the agent returned no session"))?
                .to_owned();
            Some((id, forked_turns(&reply) == Some(sent_keep)))
        } else {
            None
        };
        let file = {
            let s = source.state.lock();
            let mut entries = s.history.conversation.main.entries.clone();
            if let Some(&cut) = turn_starts(&entries).get(keep as usize) {
                entries.truncate(cut);
            }
            let now = now_ms();
            let mut task = AgentTask {
                turn_ended: false,
                imported: false,
                prompt_suggestions: Box::default(),
                comparison: None,
                expired_checkpoints: s.task.expired_checkpoints.as_deref().cloned().map(|mut expired| {
                    expired.turns = expired.turns.min(keep);
                    Box::new(expired)
                }),
                id: uuid::Uuid::new_v4().simple().to_string(),
                status: AgentStatus::Ready,
                error: None,
                created_ms: now,
                updated_ms: now,
                usage: None,
                queue: Vec::new(),
                steering: Vec::new(),
                resets_ms: None,
                retry: None,
                background: Box::default(),
                stats: Box::default(),
                interrupted: None,
                unread: false,
                automation: None,
                ..s.task.clone()
            };
            let (session, cut) = match session {
                Some((id, cut)) => (Some(id), cut),
                None => (None, false),
            };
            // Client approval bypass is granted to one task ID.
            if let Some(approval) = task.config.iter_mut().find(|option| option.id == config::CLIENT_APPROVAL) {
                approval.current = Some("ask".into());
            }
            let mut wanted = s.wanted.clone();
            wanted.retain(|choice| choice.id != config::CLIENT_APPROVAL);
            TaskFile {
                task,
                session_id: session,
                entries,
                wanted,
                pending_model: None,
                pending_switch: None,
                before: (*s.before).clone(),
                saved: s.saved.clone(),
                touched: s.touched.as_deref().cloned(),
                ide_saves: s.ide_saves.clone(),
                // The copies are the source's: the fork's turns are recorded as it runs them.
                turn: None,
                turns: Vec::new(),
                unsent_turns: s.history.unsent_turns.iter().copied().filter(|&t| t < keep).collect(),
                subagents: s.history.conversation.saved_subagents(),
                pending_rollback: if cut { 0 } else { sent_total - sent_keep },
                title_renamed: s.title_renamed,
                auto_title: s.auto_title.clone(),
                ephemeral: s.ephemeral,
                pending_native_fork: codex_source.map(|source| ForkStart {
                    source,
                    target: None,
                    turns: Some(sent_keep),
                }),
                context_usage: None,
            }
        };
        // Copying may have started the source's agent: it stops again once idle.
        if live.is_some() {
            source.release_when_idle();
        }
        let task = Task::restore(file, self.shared.clone());
        // The source's agent goes on with what it still works on.
        task.state.lock().history.conversation.settle(now_ms());
        if live.is_none() {
            // Establish the fork before returning so its snapshot cannot drift while the source continues.
            task.ensure_session(epoch).await.map_err(IdeError::internal)?;
            task.release_when_idle();
        }
        self.tasks.write().insert(task.id.clone(), task.clone());
        task.persist();
        task.emit_task();
        let copy = task.state.lock().task.clone();
        Ok(copy)
    }
}

/// The source turns a `session/fork` kept, when the agent cut the copy itself.
pub(crate) fn forked_turns(reply: &Value) -> Option<u32> {
    reply.pointer("/_meta/openidea/forkTurns").and_then(Value::as_u64).and_then(|n| u32::try_from(n).ok())
}

/// Sets `_meta.openidea.<key>` on request params.
pub(crate) fn set_openidea_meta(params: &mut Value, key: &str, value: Value) {
    if !params["_meta"].is_object() {
        params["_meta"] = json!({});
    }
    if !params["_meta"]["openidea"].is_object() {
        params["_meta"]["openidea"] = json!({});
    }
    params["_meta"]["openidea"][key] = value;
}
