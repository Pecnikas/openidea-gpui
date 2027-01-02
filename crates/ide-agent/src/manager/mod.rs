//! The [`AgentManager`]: the tasks of a project, and everything the app asks of them.

mod attempts;
pub(crate) mod changes;
mod commands;
pub(crate) mod config;
mod create;
pub(crate) mod fork;
pub(crate) mod hooks;
mod lifecycle;
mod overrides;
mod probe;
mod prompt;
pub(crate) mod providers;
pub(crate) mod recorded;
mod recovery;
mod requests;
mod rewind;
pub(crate) mod shared;

use crate::model::{AgentEntry, AgentShutdownReason, AgentSource, AgentStatus, AgentTask};
use crate::providers::catalogs::AgentCatalogs;
use crate::providers::{cli_update, model_services, provider};
use crate::task::store::checkpoint_retention;
use crate::task::store::read_head;
use crate::task::turn::recovery::{NETWORK_PROBE_INITIAL_MS, NETWORK_PROBE_MAX_MS};
use crate::task::{Task, now_ms};
use crate::{native, review};
use changes::{MAX_CHANGE_READS, ReadFlights};
use hooks::{AgentSink, Connector};
use ide_ai::SecretStore as EnvSecrets;
use ide_core::{IdeError, IdeResult};
use ide_jsonrpc::{Framing, Peer};
use parking_lot::{Mutex, RwLock};
use shared::{Shared, TaskRegistry};
use std::collections::{HashMap, HashSet};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(test)]
use std::time::Duration;

/// The agent tasks of one project.
pub struct AgentManager {
    pub(crate) shared: Arc<Shared>,
    pub(crate) tasks: Arc<TaskRegistry>,
}

pub struct AgentPaths {
    pub project_root: PathBuf,
    /// One `<task id>.json` per task.
    pub store_dir: PathBuf,
    /// Parent of the tasks' worktrees.
    pub worktrees_dir: PathBuf,
    /// Settings each agent offered last time (shared by all projects), and its commands per project.
    pub models_file: PathBuf,
    /// Host-local npm prefixes for the IDE's built-in agent CLI installs.
    pub cli_dir: PathBuf,
    /// Shared by every project/window on this backend.
    pub catalogs: Arc<AgentCatalogs>,
    /// User-defined agents, one `<id>.toml` each (`name`, `command`, `args`, `env`).
    pub custom_agents_dir: Option<PathBuf>,
    /// The user's home: its `.claude` holds their own skills and commands.
    pub home_dir: Option<PathBuf>,
    /// Where the values of the agent files' environment variables are kept; without it they stay in the files.
    pub env_secrets: Option<Arc<dyn EnvSecrets>>,
}

impl AgentPaths {
    pub(crate) fn provider_specs(&self) -> Vec<provider::ProviderSpec> {
        self.specs_with_env(self.env_secrets.as_deref())
    }

    fn specs_with_env(&self, secrets: Option<&dyn EnvSecrets>) -> Vec<provider::ProviderSpec> {
        let mut specs = provider::load(self.custom_agents_dir.as_deref(), secrets);
        if let Some(store) = secrets {
            model_services::attach(store, &mut specs);
        }
        for spec in &mut specs {
            // An instance launching its base's command shares the base's managed install.
            let base = spec.base_id().to_owned();
            if (spec.source == AgentSource::Builtin || spec.base.is_some())
                && let Some(pkg) = cli_update::package(&base)
                && let Some(builtin) = provider::builtin_spec(&base)
                && spec.command == builtin.command
                && let Some(link) = cli_update::managed_cli(&self.cli_dir.join(&base), pkg, &spec.command)
            {
                spec.managed_cli = link.to_str().map(str::to_owned);
            }
        }
        specs
    }
}

/// Verified caller identity resolved from a live per-session MCP capability nonce.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpCallerSession {
    pub is_automation_session: bool,
    /// Automation id owning this task when it was created for an [`AgentAutomation`], regardless
    /// of whether a scheduled turn is currently active (used for session-start `tools/list` gating).
    pub task_automation_id: Option<String>,
    /// `true` while the task is actively executing an unattended scheduled turn
    /// (`AgentAutomation`, `Send Later`, or `/loop`).
    pub in_scheduled_turn: bool,
    /// Set ONLY while the task is actively executing a scheduled turn of an [`AgentAutomation`].
    /// `None` during interactive user turns, idle sessions, forks, or `Send Later` / `/loop` turns.
    pub active_automation_id: Option<String>,
}

impl AgentManager {
    #[cfg(test)]
    pub(crate) fn set_idle_release(&self, delay: Duration) {
        self.set_idle_release_hook(Arc::new(move || Some(delay)));
        self.notify_idle_release_changed();
    }

    #[cfg(test)]
    pub(crate) fn set_network_probe(&self, probe: impl Fn(&str) -> bool + Send + Sync + 'static) {
        *self.shared.network_probe_hook.write() = Some(Arc::new(probe));
    }

    #[cfg(test)]
    pub(crate) fn set_network_probe_delays(&self, initial_ms: u64, max_ms: u64) {
        self.shared.network_probe_initial_ms.store(initial_ms, Ordering::Relaxed);
        self.shared.network_probe_max_ms.store(max_ms, Ordering::Relaxed);
    }

    /// Loads the project's saved tasks. Spawned work runs on `runtime`.
    pub fn new(paths: AgentPaths, runtime: tokio::runtime::Handle) -> Self {
        Self::new_with_live_tasks(paths, runtime, &HashSet::new())
    }

    /// Loads the project's saved tasks, leaving `externally_live` tasks (currently running in
    /// another OpenIDEA worker process) untouched instead of marking them interrupted.
    pub fn new_with_live_tasks(
        paths: AgentPaths,
        runtime: tokio::runtime::Handle,
        externally_live: &HashSet<String>,
    ) -> Self {
        let copilot_catalogs = paths.catalogs.copilot_catalogs().clone();
        let connector: Connector = Arc::new(move |spec, cwd, client, on_stderr| match spec.driver {
            provider::Driver::Acp => {
                Peer::spawn_framed(spec.executable(), &spec.args, cwd, &spec.env, client, on_stderr, Framing::Lines)
            }
            provider::Driver::Codex => native::codex::connect(spec, cwd, client, on_stderr),
            provider::Driver::Claude => native::claude::connect(spec, cwd, client, on_stderr),
            provider::Driver::Copilot => {
                native::copilot::connect(spec, cwd, client, on_stderr, copilot_catalogs.clone())
            }
        });
        Self::with_connector_and_live(paths, runtime, connector, externally_live)
    }

    #[cfg(test)]
    pub(crate) fn with_connector(paths: AgentPaths, runtime: tokio::runtime::Handle, connector: Connector) -> Self {
        Self::with_connector_and_live(paths, runtime, connector, &HashSet::new())
    }

    pub(crate) fn with_connector_and_live(
        paths: AgentPaths,
        runtime: tokio::runtime::Handle,
        connector: Connector,
        externally_live: &HashSet<String>,
    ) -> Self {
        // Project open runs on a blocking worker. Sweep before sharing the task registry.
        let mut checkpoint_store = checkpoint_retention::StoreLease::open(&paths.store_dir)
            .map_err(|error| tracing::warn!("opening agent checkpoint store: {error}"))
            .ok();
        let mut saved = Vec::new();
        let mut all_readable = true;
        for entry in std::fs::read_dir(&paths.store_dir).into_iter().flatten() {
            let Ok(entry) = entry else {
                all_readable = false;
                continue;
            };
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            // Only the task header: its conversation is read on first use.
            match std::fs::read(&path).map_err(|e| e.to_string()).and_then(|bytes| read_head(&bytes)) {
                Ok((mut file, entries)) => {
                    file.task.normalize_after_restart(externally_live.contains(&file.task.id));
                    saved.push(checkpoint_retention::SavedTask { path, file, entries });
                }
                Err(error) => {
                    all_readable = false;
                    tracing::warn!("skipping agent task {}: {error}", path.display());
                }
            }
        }
        if let Some(lease) = &mut checkpoint_store
            && lease.can_sweep()
        {
            checkpoint_retention::sweep(&paths.store_dir, &mut saved, all_readable, externally_live, now_ms());
            if let Err(error) = lease.finish_sweep() {
                tracing::warn!("finishing agent checkpoint sweep: {error}");
                checkpoint_store = None;
            }
        }
        let known = paths.catalogs.store(&paths.models_file);
        let providers = paths.specs_with_env(None);
        let pending = paths.env_secrets.is_some() && providers.iter().any(|p| !p.env.is_empty());
        let shared = Arc::new(Shared {
            review: review::Queue::default(),
            all_tasks: std::sync::OnceLock::new(),
            _checkpoint_store: checkpoint_store,
            paths,
            runtime,
            connector,
            sinks: RwLock::new(HashMap::new()),
            security: RwLock::new(None),
            new_task_approvals: RwLock::new(None),
            repo_trust: RwLock::new(None),
            dispatch_trust: RwLock::new(None),
            scheduled_blocked: RwLock::new(None),
            externally_live_tasks: Mutex::new(externally_live.clone()),
            mcp_session_nonces: Arc::new(Mutex::new(HashMap::new())),
            recovery_settings: RwLock::new(None),
            network_probe_hook: RwLock::new(None),
            network_probe_initial_ms: AtomicU64::new(NETWORK_PROBE_INITIAL_MS),
            network_probe_max_ms: AtomicU64::new(NETWORK_PROBE_MAX_MS),
            instance_id: uuid::Uuid::new_v4().simple().to_string(),
            reconciled: AtomicBool::new(false),
            workspace_roots: RwLock::new(None),
            git_executable: RwLock::new(None),
            git_enabled: RwLock::new(None),
            change_reads: Arc::new(tokio::sync::Semaphore::new(MAX_CHANGE_READS)),
            change_flights: ReadFlights::default(),
            grouped_flights: ReadFlights::default(),
            turn_flights: ReadFlights::default(),
            known,
            providers: RwLock::new(providers),
            provider_reads: Default::default(),
            provider_env_pending: Mutex::new(pending),
            probes: Mutex::new(HashMap::new()),
            limits: RwLock::new(HashMap::new()),
            limits_changed_hook: RwLock::new(None),
            terminal_auth_args: RwLock::new(HashMap::new()),
            history_loads: Arc::default(),
            turn_seq: AtomicU64::new(0),
            claims: Mutex::default(),
            ide_writes: Mutex::default(),
            copilot_acp_fallback: Mutex::new(HashSet::new()),
            idle_release_hook: RwLock::new(None),
            mcp_servers_hook: RwLock::new(None),
            mcp_executable_hook: RwLock::new(None),
            skills_policy_hook: RwLock::new(None),
            memory_policy_hook: RwLock::new(None),
            plugins_policy_hook: RwLock::new(None),
            attention_seq: AtomicU64::new(0),
            shutdown_epoch: AtomicU64::new(0),
        });
        shared.paths.catalogs.subscribe(&shared);
        let mut tasks = HashMap::new();
        for checkpoint_retention::SavedTask { path, file, entries } in saved {
            let task = Task::restore_saved(file, entries, path, shared.clone());
            tasks.insert(task.id.clone(), task);
        }
        let tasks = Arc::new(RwLock::new(tasks));
        let _ = shared.all_tasks.set(Arc::downgrade(&tasks));
        shared.load_review();
        Self { shared, tasks }
    }

    /// The project's watcher saw `paths` change, or lost track of what did (`full_rescan`).
    pub fn notify_fs_changes(&self, paths: &[PathBuf], full_rescan: bool) {
        if full_rescan || !paths.is_empty() {
            self.shared.review_changed(paths, full_rescan);
        }
    }

    /// Git metadata of the project (`HEAD`, the index, refs) changed.
    pub fn notify_vcs_changes(&self) {
        self.shared.review_changed(&[], true);
    }

    /// Routes events to `sink`, replacing only the sink `subscriber` (a view of the project) had;
    /// returns every task.
    pub fn subscribe_as(&self, subscriber: &str, sink: AgentSink) -> Vec<AgentTask> {
        self.shared.sinks.write().insert(subscriber.to_owned(), sink);
        let mut tasks: Vec<AgentTask> = self.tasks.read().values().map(|t| t.state.lock().snapshot()).collect();
        tasks.sort_by(|a, b| b.updated_ms.total_cmp(&a.updated_ms));
        tasks
    }

    /// A closed view releases its sink, never the task or its agent process.
    pub fn unsubscribe(&self, subscriber: &str) {
        self.shared.sinks.write().remove(subscriber);
    }

    pub fn has_live_work(&self) -> bool {
        self.tasks.read().values().any(|task| {
            let state = task.state.lock();
            state.busy
                || !state.background_tasks.is_empty()
                || matches!(state.task.status, AgentStatus::Starting | AgentStatus::Running | AgentStatus::NeedsInput)
        })
    }

    /// Unique identifier for this `AgentManager` process incarnation.
    pub fn instance_id(&self) -> &str {
        &self.shared.instance_id
    }

    /// Directory holding linked Git worktrees created for agent tasks of this project.
    pub fn worktrees_dir(&self) -> &Path {
        &self.shared.paths.worktrees_dir
    }

    pub(crate) fn task(&self, id: &str) -> IdeResult<Arc<Task>> {
        self.tasks.read().get(id).cloned().ok_or_else(|| IdeError::not_found(format!("no agent task {id}")))
    }

    /// The entries of the task's conversation, or of its subagent `subagent`'s. A task that
    /// holds a recorded session without its history starts loading it.
    pub fn entries(&self, id: &str, subagent: Option<String>) -> IdeResult<Vec<AgentEntry>> {
        let task = self.task(id)?;
        if subagent.is_none() && task.awaits_recorded_history() {
            task.load_recorded_session(self.shared.shutdown_epoch());
        }
        let s = task.state.lock();
        let timeline =
            s.history.conversation.timeline(&subagent).ok_or_else(|| IdeError::not_found("no such subagent"))?;
        Ok(timeline.entries.clone())
    }

    /// Returns `true` if task `id` is tracked by this `AgentManager`.
    pub fn has_task(&self, id: &str) -> bool {
        self.tasks.read().contains_key(id)
    }

    /// Listed agent provider IDs configured on this host (no subprocess probing).
    pub fn known_provider_ids(&self) -> Vec<String> {
        self.shared.providers.read().iter().filter(|p| !provider::is_unlisted(p)).map(|p| p.id.clone()).collect()
    }

    /// Returns `true` if `id` matches a built-in or custom agent provider (reloading custom agent
    /// definitions on miss so newly added custom agents are recognized).
    pub fn has_provider(&self, id: &str) -> bool {
        if self.shared.providers.read().iter().any(|p| p.id == id) {
            return true;
        }
        self.reload_providers();
        self.shared.providers.read().iter().any(|p| p.id == id)
    }

    /// Resolves a live per-session MCP capability nonce in memory without touching disk.
    /// Returns `None` if the nonce is unknown, spoofed, or its owning [`Live`] session has closed.
    pub fn resolve_mcp_session_nonce(&self, nonce: &str) -> Option<McpCallerSession> {
        let task_id = {
            let nonces = self.shared.mcp_session_nonces.lock();
            let owner = nonces.get(nonce)?;
            if owner.peer.is_closed() {
                return None;
            }
            owner.task_id.clone()
        };
        let task = self.tasks.read().get(&task_id).cloned()?;
        let live = task.live.lock();
        let ready = live
            .as_ref()
            .is_some_and(|l| !l.peer.is_closed() && l.mcp_nonce.as_ref().is_some_and(|guard| guard.nonce == nonce));
        let s = task.state.lock();
        let is_automation_session = s.task.automation.is_some();
        let task_automation_id = s.task.automation.as_ref().map(|a| a.automation_id.clone());
        let in_scheduled_turn = s.active_scheduled_turn.is_some();
        let active_automation_id =
            if ready { s.active_scheduled_turn.as_ref().and_then(|m| m.automation_id.clone()) } else { None };
        Some(McpCallerSession { is_automation_session, task_automation_id, in_scheduled_turn, active_automation_id })
    }

    /// Returns `true` if task `id` has an active in-memory turn, live session peer, or pending
    /// permission channel in THIS `AgentManager` process (as opposed to a mirrored external task).
    pub fn has_live_session_or_permission(&self, id: &str) -> bool {
        let Some(task) = self.tasks.read().get(id).cloned() else {
            return false;
        };
        if !task.permissions.lock().is_empty() {
            return true;
        }
        if task.live.lock().as_ref().is_some_and(|l| !l.peer.is_closed()) {
            return true;
        }
        task.state.lock().busy
    }

    /// Returns a snapshot of task `id` if it exists.
    pub fn task_snapshot(&self, id: &str) -> Option<AgentTask> {
        self.tasks.read().get(id).map(|t| t.state.lock().snapshot())
    }

    /// Stops sending events to UI sinks (project closing).
    pub fn detach_sinks(&self) {
        self.shared.sinks.write().clear();
    }

    /// Stops sending events to UI sinks while keeping internal host subscribers (`__`-prefixed,
    /// such as automation run watchers and peer bridges) attached when retaining an `AgentManager`
    /// headlessly across window close.
    pub fn detach_ui_sinks(&self) {
        self.shared.sinks.write().retain(|key, _| key.starts_with("__"));
    }

    /// Stops every agent (project closed or trust revoked).
    pub fn shutdown(&self) {
        self.shutdown_with(AgentShutdownReason::default());
    }

    /// Stops every agent and records `reason` on any turn that was still in flight.
    pub fn shutdown_with(&self, reason: AgentShutdownReason) {
        let tasks: Vec<_> = {
            let tasks = self.tasks.read();
            self.shared.shutdown_epoch.fetch_add(1, Ordering::AcqRel);
            tasks.values().cloned().collect()
        };
        self.shared.mcp_session_nonces.lock().clear();
        self.detach_sinks();
        self.shared.review_distrust();
        // Read before the agents stop: stopping one forgets its background commands.
        let under_way = self.shared.review_under_way();
        for task in tasks {
            task.network_poke.notify_waiters();
            let was_live = task.kill().is_some();
            task.finish_shutdown(was_live, reason);
        }
        self.shared.review_finish(under_way);
    }
}

/// The user's home, for tools that keep state there (Codex sessions).
pub(crate) fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(PathBuf::from)
}

pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> IdeResult<T> + Send + 'static) -> IdeResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| IdeError::internal(e.to_string()))?
}
