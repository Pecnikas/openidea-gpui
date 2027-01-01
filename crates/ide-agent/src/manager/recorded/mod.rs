//! Sessions recorded outside a task: listed, imported and refreshed.

pub(crate) mod external;
pub(crate) mod listed;

use super::{AgentManager, home_dir};
use crate::manager::config::model_of;
use crate::model::{AgentStatus, AgentTask, Isolation};
use crate::native;
use crate::task::session::open::OpenFor;
use crate::task::session::recorded::{HISTORY_LOAD_WAIT, RECORDED_SESSION_AGENTS};
use crate::task::store::TaskFile;
use crate::task::{Task, now_ms};
use external::ExternalSession;
use ide_core::{IdeError, IdeResult, IpcPath};
use std::collections::{BTreeMap, BTreeSet, HashSet};

use std::path::{Path, PathBuf};
use std::sync::Arc;

impl AgentManager {
    /// Loads the history of an imported task being opened, and waits for it a moment; a longer load
    /// shows its entries as they arrive. Fails when the agent couldn't load it; the next call
    /// tries again.
    pub async fn load_history(&self, id: &str) -> IdeResult<()> {
        let task = self.task(id)?;
        let epoch = self.shared.shutdown_epoch();
        task.load_missing_history(epoch, HISTORY_LOAD_WAIT).await.map_err(IdeError::unavailable)
    }

    /// Reopen an imported session and accept only a replay extending its saved history.
    pub async fn refresh_session(&self, id: &str) -> IdeResult<()> {
        let task = self.task(id)?;
        let epoch = self.shared.shutdown_epoch();
        task.ensure_session_for(epoch, OpenFor::Refresh).await.map_err(IdeError::unavailable)?;
        task.release_when_idle();
        Ok(())
    }

    /// Session ids the tasks already hold (native drivers reuse the CLI's own id).
    pub(super) fn imported_session_ids(&self) -> HashSet<(String, String)> {
        self.tasks
            .read()
            .values()
            .filter_map(|t| {
                let state = t.state.lock();
                Some((state.task.provider.clone(), state.session_id.clone()?))
            })
            .collect()
    }

    /// Sessions of this project on this machine that no task holds yet, newest first. Reads
    /// transcripts from disk: call it off the UI and command threads.
    pub fn external_sessions(&self) -> Vec<ExternalSession> {
        let mut out = Vec::new();
        let root = self.shared.paths.project_root.clone();
        if let Some(spec) = self.shared.spec("claude")
            && let Some(dir) = native::claude::cli::config_dir(&spec.env)
        {
            out.extend(external::claude_sessions(&dir, &root));
        }
        let home = self.shared.paths.home_dir.clone().or_else(home_dir);
        if let Some(home) = home.as_deref() {
            out.extend(external::codex_sessions(&home.join(".codex"), &root));
        }
        if let Some(spec) = self.shared.spec("copilot")
            && let Some(dir) = native::copilot::config_dir(&spec.env, home.as_deref())
        {
            out.extend(external::copilot_sessions(&dir, home.as_deref(), &root));
        }
        if let Some(home) = home.as_deref() {
            out.extend(external::jcode_sessions(&home.join(".jcode"), &root));
        }
        self.order_sessions(&mut out);
        out
    }

    fn local_recording(&self, provider: &str, session_id: &str) -> IdeResult<ExternalSession> {
        if !RECORDED_SESSION_AGENTS.contains(&provider) {
            return Err(IdeError::invalid(format!("cannot import {provider} sessions")));
        }
        let found = self
            .external_sessions()
            .into_iter()
            .find(|s| s.provider == provider && s.session_id == session_id)
            .ok_or_else(|| IdeError::not_found(format!("unknown {provider} session {session_id}")))?;
        if found.in_use {
            return Err(IdeError::invalid("This session is open in another application. Fork it instead."));
        }
        Ok(found)
    }

    /// The files the CLI of `provider` (or of the built-in agent it is an instance of) keeps of
    /// `session`; none for agents whose sessions live elsewhere.
    pub(super) fn agent_session_files(&self, provider: &str, session: &str, cwd: &Path) -> Vec<PathBuf> {
        let env = self.shared.spec(provider).map(|s| s.env).unwrap_or_default();
        let home = self.shared.paths.home_dir.clone().or_else(home_dir);
        match self.shared.base_id(provider).as_str() {
            "claude" => native::claude::cli::config_dir(&env)
                .map(|dir| external::claude_session_files(&dir, cwd, session))
                .unwrap_or_default(),
            "codex" => home.map(|h| external::codex_session_files(&h.join(".codex"), session)).unwrap_or_default(),
            "copilot" => native::copilot::config_dir(&env, home.as_deref())
                .map(|dir| external::copilot_session_files(&dir, session))
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Imports an external session as a task. Its history is loaded once the task is opened (see
    /// [`Self::load_history`]): each load starts an agent, and an import can bring in dozens.
    pub fn import_session(&self, provider: &str, session_id: &str) -> IdeResult<AgentTask> {
        let found = self.local_recording(provider, session_id)?;
        let (task, handle, _) = self.register_import(found, false)?;
        handle.emit_task();
        handle.persist();
        Ok(task)
    }

    pub(crate) fn register_import(
        &self,
        found: ExternalSession,
        provisional: bool,
    ) -> IdeResult<(AgentTask, Arc<Task>, u64)> {
        let provider = &found.provider;
        let session_id = &found.session_id;
        let spec = self.shared.spec(provider).ok_or_else(|| IdeError::invalid(format!("unknown agent {provider}")))?;
        let root = self.shared.paths.project_root.clone();
        let cwd = found.cwd.map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| root.clone());
        let config = self.shared.known_config(&spec.id);
        let now = now_ms();
        let id = uuid::Uuid::new_v4().simple().to_string();
        let task = AgentTask {
            turn_ended: false,
            imported: true,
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
            cwd: IpcPath(cwd),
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
            session_id: Some(session_id.to_owned()),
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
            ephemeral: provisional,
            pending_native_fork: None,
            context_usage: None,
        };
        let handle = Task::restore(file, self.shared.clone());
        let epoch = {
            let mut tasks = self.tasks.write();
            if tasks.values().any(|t| {
                let s = t.state.lock();
                s.task.provider == *provider && s.session_id.as_ref() == Some(session_id)
            }) {
                return Err(IdeError::invalid("that session is already a task"));
            }
            let epoch = self.shared.shutdown_epoch();
            tasks.insert(task.id.clone(), handle.clone());
            epoch
        };
        Ok((task, handle, epoch))
    }
}
