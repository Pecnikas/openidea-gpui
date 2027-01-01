//! The state every task of a manager can reach.

use super::AgentPaths;
use crate::extensions::mcp;
use crate::manager::changes::ReadFlights;
use crate::manager::hooks::{
    AgentSink, Connector, DispatchTrustHook, GitEnabledHook, GitExecutableHook, IdleReleaseHook, LimitsChangedHook,
    McpExecutableFn, McpServersFn, MemoryPolicyFn, NewTaskApprovalsHook, PluginsPolicyFn, RecoverySettingsHook,
    RepoTrustHook, ScheduledBlockedHook, SecurityHook, SkillsPolicyFn, WorkspaceRootsHook,
};
use crate::model::{
    AgentChange, AgentChanges, AgentCommand, AgentConfigOption, AgentEvent, AgentLimit, AgentProbe, McpServer,
};
use crate::providers::{catalogs, provider};
use crate::task::attribution;
use crate::task::session::idle::IDLE_RELEASE;
use crate::task::session::open::{BUILTIN_SERVER, McpForSession, stdio_mcp_servers};
use crate::task::store::checkpoint_retention;
use crate::task::store::save::write_file;
use crate::task::turn::recovery::{NetworkProbeFn, default_network_probe};
use crate::task::{McpNonceOwner, Task, config};
use crate::{acp, review};
use ide_ai::SecretStore as EnvSecrets;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct CopilotBinaryKey {
    command: String,
    github_account: Option<String>,
    modified: Option<std::time::SystemTime>,
    len: Option<u64>,
}

pub(super) type TaskRegistry = RwLock<HashMap<String, Arc<Task>>>;

#[derive(Default)]
pub(super) struct ProviderLimits {
    generation: u64,
    windows: Vec<AgentLimit>,
}

pub(crate) struct Shared {
    pub(crate) review: review::Queue,
    /// The manager's tasks, for one of them to look at the others.
    pub(crate) all_tasks: std::sync::OnceLock<Weak<TaskRegistry>>,
    pub(super) _checkpoint_store: Option<checkpoint_retention::StoreLease>,
    pub(crate) paths: AgentPaths,
    pub(crate) runtime: tokio::runtime::Handle,
    pub(crate) connector: Connector,
    pub(super) sinks: RwLock<HashMap<String, AgentSink>>,
    pub(crate) security: RwLock<Option<SecurityHook>>,
    pub(crate) new_task_approvals: RwLock<Option<NewTaskApprovalsHook>>,
    pub(crate) repo_trust: RwLock<Option<RepoTrustHook>>,
    pub(crate) dispatch_trust: RwLock<Option<DispatchTrustHook>>,
    pub(crate) scheduled_blocked: RwLock<Option<ScheduledBlockedHook>>,
    pub(super) externally_live_tasks: Mutex<HashSet<String>>,
    /// Per-session capability nonces (`nonce -> task_id`) minted for built-in MCP stdio entries;
    /// each entry is automatically dropped when its owning [`Live`] session closes.
    pub(crate) mcp_session_nonces: Arc<Mutex<HashMap<String, McpNonceOwner>>>,
    pub(super) recovery_settings: RwLock<Option<RecoverySettingsHook>>,
    pub(super) network_probe_hook: RwLock<Option<Arc<NetworkProbeFn>>>,
    pub(crate) network_probe_initial_ms: AtomicU64,
    pub(crate) network_probe_max_ms: AtomicU64,
    pub(super) instance_id: String,
    pub(super) reconciled: AtomicBool,
    pub(crate) workspace_roots: RwLock<Option<WorkspaceRootsHook>>,
    pub(crate) git_executable: RwLock<Option<GitExecutableHook>>,
    pub(super) git_enabled: RwLock<Option<GitEnabledHook>>,
    pub(super) change_reads: Arc<tokio::sync::Semaphore>,
    /// Change reads of the same task and view in progress: one runs at a time, and the
    /// requests that wait for it share the next one (`ReadFlights`).
    pub(super) change_flights: ReadFlights<Vec<AgentChange>>,
    pub(super) grouped_flights: ReadFlights<AgentChanges>,
    pub(super) turn_flights: ReadFlights<Vec<AgentChange>>,
    pub(crate) known: Arc<Mutex<HashMap<String, Known>>>,
    pub(crate) providers: RwLock<Vec<provider::ProviderSpec>>,
    /// Counts the reads of the agent files started, and the latest one `providers` came from.
    pub(super) provider_reads: (AtomicU64, Mutex<u64>),
    /// Whether `providers` was read without the environment secrets.
    pub(super) provider_env_pending: Mutex<bool>,
    /// Last probe of each provider.
    pub(crate) probes: Mutex<HashMap<String, AgentProbe>>,
    /// Latest usage-limit windows reported by each provider for the configured account.
    pub(super) limits: RwLock<HashMap<String, ProviderLimits>>,
    pub(super) limits_changed_hook: RwLock<Option<LimitsChangedHook>>,
    pub(crate) history_loads: Arc<HistoryLoads>,
    /// Bumped as local turns begin and end, to tell whether two overlapped.
    pub(crate) turn_seq: AtomicU64,
    /// The files local turns changed, by path.
    pub(crate) claims: Mutex<HashMap<PathBuf, attribution::Claim>>,
    /// Files the IDE wrote for the user while each local turn runs, by the turn's start.
    pub(crate) ide_writes: Mutex<HashMap<u64, HashSet<PathBuf>>>,
    /// `type: "terminal"` login arguments reported during `initialize`, by provider id.
    pub(crate) terminal_auth_args: RwLock<HashMap<String, Vec<String>>>,
    /// Copilot CLI installs where `--headless` failed and fell back to `--acp`.
    pub(super) copilot_acp_fallback: Mutex<HashSet<CopilotBinaryKey>>,
    /// Configured idle-release delay (`None` hook defaults to [`IDLE_RELEASE`]; hook returning
    /// `None` disables idle release).
    pub(super) idle_release_hook: RwLock<Option<IdleReleaseHook>>,
    pub(super) mcp_servers_hook: RwLock<Option<Arc<McpServersFn>>>,
    pub(super) mcp_executable_hook: RwLock<Option<Arc<McpExecutableFn>>>,
    pub(crate) skills_policy_hook: RwLock<Option<Arc<SkillsPolicyFn>>>,
    pub(crate) memory_policy_hook: RwLock<Option<Arc<MemoryPolicyFn>>>,
    pub(super) plugins_policy_hook: RwLock<Option<Arc<PluginsPolicyFn>>>,
    /// Monotonic id for [`AgentEvent::Attention`] episodes.
    pub(crate) attention_seq: AtomicU64,
    /// Bumped on every [`AgentManager::shutdown`]: in-flight turns, session opens,
    /// permissions, notifications and delayed saves started before a shutdown check
    /// their captured epoch and exit quietly instead of failing the task or overwriting
    /// what shutdown persisted.
    pub(super) shutdown_epoch: AtomicU64,
}

/// What an agent offered, for the New Task page.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct Known {
    /// By project root: skills and custom commands differ per project.
    #[serde(default, rename = "projectCommands")]
    pub(crate) commands: HashMap<String, Vec<AgentCommand>>,
    /// Model catalogs by project root, valid for the launch context they were read with.
    #[serde(default, rename = "projectCatalogs")]
    pub(crate) catalogs: HashMap<String, catalogs::SavedCatalog>,
}

impl Shared {
    /// The workspace roots offered to a session besides its own directory and project, for an
    /// agent that takes them (`sessionCapabilities.additionalDirectories`).
    pub(crate) fn additional_directories(
        &self,
        init: &acp::Negotiated,
        cwd: &Path,
        project_root: Option<&Path>,
    ) -> Vec<String> {
        let Some(hook) = self.workspace_roots.read().clone().filter(|_| init.session("additionalDirectories")) else {
            return Vec::new();
        };
        let canonical = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let own: Vec<PathBuf> = std::iter::once(cwd).chain(project_root).map(canonical).collect();
        let mut roots = Vec::new();
        for root in hook().iter().map(|r| canonical(r)) {
            let root = root.to_string_lossy().into_owned();
            if !own.iter().any(|o| o.to_string_lossy() == root) && !roots.contains(&root) {
                roots.push(root);
            }
        }
        roots
    }

    // Restoring task headers needs the driver and base, never the launch environment.
    pub(crate) fn provider_metadata(&self, id: &str) -> Option<provider::ProviderSpec> {
        self.providers.read().iter().find(|p| p.id == id).cloned()
    }

    /// The built-in id agent `id` is an instance of, or else `id` itself.
    pub(crate) fn base_id(&self, id: &str) -> String {
        self.providers.read().iter().find(|p| p.id == id).map_or(id, |p| p.base_id()).to_owned()
    }

    /// Reads the agent files. The number orders this read for [`Self::keep_specs`].
    pub(crate) fn read_specs(&self) -> (u64, Vec<provider::ProviderSpec>) {
        let read = self.provider_reads.0.fetch_add(1, Ordering::AcqRel) + 1;
        (read, self.paths.provider_specs())
    }

    /// Makes `specs` the known agents, unless a read started later is known already: a slow read must not
    /// bring back the agents from before one was added.
    pub(crate) fn keep_specs(&self, specs: (u64, Vec<provider::ProviderSpec>)) -> bool {
        let mut pending = self.provider_env_pending.lock();
        *pending = false;
        self.store_specs(specs)
    }

    fn store_specs(&self, (read, specs): (u64, Vec<provider::ProviderSpec>)) -> bool {
        let mut kept = self.provider_reads.1.lock();
        if read < *kept {
            return false;
        }
        *kept = read;
        *self.providers.write() = specs;
        true
    }

    pub(super) fn usage_limits(&self, provider: &str) -> Vec<AgentLimit> {
        self.limits.read().get(provider).map(|p| p.windows.clone()).unwrap_or_default()
    }

    pub(crate) fn limits_generation(&self, provider: &str) -> u64 {
        self.limits.read().get(provider).map_or(0, |p| p.generation)
    }

    pub(crate) fn record_limits(&self, provider: String, limits: Vec<AgentLimit>, generation: u64) {
        let changed = {
            let mut cache = self.limits.write();
            let entry = cache.entry(provider.clone()).or_default();
            if entry.generation != generation {
                return;
            }
            let changed = entry.windows != limits;
            if changed {
                entry.windows.clone_from(&limits);
            }
            changed
        };
        self.emit(AgentEvent::Limits { provider: provider.clone(), limits });
        if changed && let Some(hook) = self.limits_changed_hook.read().clone() {
            hook(&provider);
        }
    }

    pub(crate) fn clear_limits(&self, provider: &str) {
        self.clear_limits_if_current(provider, None);
    }

    pub(crate) fn clear_limits_if_current(&self, provider: &str, generation: Option<u64>) -> bool {
        let removed = {
            let mut cache = self.limits.write();
            let entry = cache.entry(provider.to_owned()).or_default();
            if generation.is_some_and(|g| g != entry.generation) {
                return false;
            }
            entry.generation += 1;
            !std::mem::take(&mut entry.windows).is_empty()
        };
        if removed {
            self.emit(AgentEvent::Limits { provider: provider.to_owned(), limits: Vec::new() });
            if let Some(hook) = self.limits_changed_hook.read().clone() {
                hook(provider);
            }
        }
        true
    }

    fn resolve_provider_env(&self) {
        let mut pending = self.provider_env_pending.lock();
        if *pending {
            // A Keychain prompt must not hold the lock used by metadata readers.
            self.store_specs(self.read_specs());
            *pending = false;
        }
    }

    pub(crate) fn spec(&self, id: &str) -> Option<provider::ProviderSpec> {
        self.resolve_provider_env();
        self.provider_metadata(id)
    }

    pub(crate) fn env_secrets(&self) -> Option<&dyn EnvSecrets> {
        self.paths.env_secrets.as_deref()
    }

    pub(crate) fn shutdown_epoch(&self) -> u64 {
        self.shutdown_epoch.load(Ordering::Acquire)
    }

    pub(crate) fn shut_down_since(&self, epoch: u64) -> bool {
        self.shutdown_epoch.load(Ordering::Acquire) != epoch
    }

    pub(crate) fn recovery_settings(
        &self,
    ) -> (ide_core::settings::NetworkRetryWindow, ide_core::settings::ResumeInterruptedPolicy) {
        self.recovery_settings.read().as_ref().map(|hook| hook()).unwrap_or((
            ide_core::settings::NetworkRetryWindow::Hour1,
            ide_core::settings::ResumeInterruptedPolicy::Ask,
        ))
    }

    pub(crate) fn idle_release_delay(&self) -> Option<Duration> {
        let hook = self.idle_release_hook.read().clone();
        match hook {
            Some(hook) => hook().filter(|d| !d.is_zero()),
            None => Some(IDLE_RELEASE),
        }
    }

    pub(crate) async fn probe_network(&self, provider: &str) -> bool {
        let hook = self.network_probe_hook.read().clone();
        let provider = self.base_id(provider);
        tokio::task::spawn_blocking(move || match hook {
            Some(hook) => hook(&provider),
            None => default_network_probe(&provider),
        })
        .await
        .unwrap_or(false)
    }

    fn copilot_binary_key(&self, spec: &provider::ProviderSpec) -> CopilotBinaryKey {
        let resolved = spec.clone().resolve_for_launch(&self.paths.project_root);
        let executable = dunce::canonicalize(&resolved.command).unwrap_or_else(|_| PathBuf::from(&resolved.command));
        let metadata = std::fs::metadata(&executable).ok();
        CopilotBinaryKey {
            command: executable.to_string_lossy().into_owned(),
            github_account: provider::copilot_github_account(&spec.env),
            modified: metadata.as_ref().and_then(|m| m.modified().ok()),
            len: metadata.as_ref().map(std::fs::Metadata::len),
        }
    }

    pub(crate) fn uses_copilot_acp_fallback(&self, spec: &provider::ProviderSpec) -> bool {
        let key = self.copilot_binary_key(spec);
        self.copilot_acp_fallback.lock().contains(&key)
    }

    pub(crate) fn mark_copilot_acp_fallback(&self, spec: &provider::ProviderSpec) {
        let key = self.copilot_binary_key(spec);
        if self.copilot_acp_fallback.lock().insert(key) {
            self.paths.catalogs.evict_if_idle(self, &spec.id);
        }
    }

    pub(crate) fn emit(&self, event: AgentEvent) {
        let mut sinks: Vec<_> = self.sinks.read().values().cloned().collect();
        let Some(last) = sinks.pop() else { return };
        for sink in sinks {
            sink(event.clone());
        }
        last(event);
    }

    /// The MCP servers passed to a session, and the names of the ones off for it.
    pub(crate) fn mcp_servers_for_session(
        &self,
        provider: &str,
        init: &acp::Negotiated,
        overrides: &BTreeMap<String, bool>,
        session_nonce: Option<&str>,
    ) -> McpForSession {
        let builtin_off = overrides.get(mcp::BUILTIN_MCP_NAME) == Some(&false);
        let mut servers = if builtin_off {
            Vec::new()
        } else {
            let exe = self.mcp_executable_hook.read().as_ref().and_then(|hook| hook());
            stdio_mcp_servers(exe.as_deref(), init.mcp_stdio(), &self.paths.project_root, session_nonce)
        };
        let configured = self.effective_mcp_servers();
        servers.extend(mcp::acp_mcp_servers(&configured, provider, init, overrides));
        let off = Self::mcp_off(&configured, provider, overrides);
        McpForSession { servers, off }
    }

    pub(crate) fn mcp_servers_off_for_session(
        &self,
        provider: &str,
        overrides: &BTreeMap<String, bool>,
    ) -> Vec<String> {
        let configured = self.effective_mcp_servers();
        Self::mcp_off(&configured, provider, overrides)
    }

    fn effective_mcp_servers(&self) -> Vec<McpServer> {
        self.mcp_servers_hook.read().as_ref().map(|hook| hook()).unwrap_or_default()
    }

    fn mcp_off(configured: &[McpServer], provider: &str, overrides: &BTreeMap<String, bool>) -> Vec<String> {
        let mut off = mcp::servers_off(configured, provider, overrides);
        if overrides.get(mcp::BUILTIN_MCP_NAME) == Some(&false) {
            off.push(BUILTIN_SERVER.to_owned());
            off.push(mcp::BUILTIN_MCP_NAME.to_owned());
            off.sort();
            off.dedup();
        }
        off
    }

    pub(crate) fn known_config(&self, provider: &str) -> Vec<AgentConfigOption> {
        let config = self.paths.catalogs.cached(self, provider).config;
        self.config_for_new_task(config, provider)
    }

    pub(crate) fn accepts_any_model(&self, provider: &str) -> bool {
        self.spec(provider).is_some_and(|spec| spec.driver.accepts_any_model())
    }

    pub(crate) fn config_for_new_task(
        &self,
        mut config: Vec<AgentConfigOption>,
        provider: &str,
    ) -> Vec<AgentConfigOption> {
        // Model-specific options are offered separately, never as provider-wide defaults.
        config.retain(|o| !config::is_per_model_option(o));
        if let Some(spec) = self.provider_metadata(provider) {
            config::add_client_options(&spec, &mut config);
        }
        let hook = self.new_task_approvals.read().clone();
        if hook.is_some_and(|ask| ask() == ide_core::settings::NewTaskApprovals::Ask) {
            config::ask_for_approvals(&mut config);
        } else {
            config::apply_bypass_approvals(&mut config);
        }
        config
    }

    pub(crate) fn thought_levels_for_new_task(
        &self,
        mut levels: BTreeMap<String, Vec<AgentConfigOption>>,
        provider: &str,
    ) -> BTreeMap<String, Vec<AgentConfigOption>> {
        let base = self.base_id(provider);
        for options in levels.values_mut() {
            config::apply_model_defaults(&base, options);
        }
        levels
    }

    /// The commands the agent offered last time in this project.
    pub(super) fn known_commands(&self, provider: &str) -> Vec<AgentCommand> {
        let cache = self.known.lock();
        cache.get(provider).and_then(|k| k.commands.get(&self.root_key())).cloned().unwrap_or_default()
    }

    pub(crate) fn root_key(&self) -> String {
        self.paths.project_root.to_string_lossy().into_owned()
    }

    /// Keeps the commands a session offered and the effort levels it reported for `model`, the
    /// only model whose levels it describes.
    pub(crate) fn remember(
        &self,
        provider: &str,
        config: Option<&[AgentConfigOption]>,
        commands: Option<&[AgentCommand]>,
        model: Option<&str>,
    ) {
        let acp = self.spec(provider).is_some_and(|spec| spec.driver == provider::Driver::Acp);
        let mut changed = false;
        if let Some(commands) = commands.filter(|c| !c.is_empty()) {
            let mut cache = self.known.lock();
            let known = cache.entry(provider.to_owned()).or_default();
            if known.commands.get(&self.root_key()).map(Vec::as_slice) != Some(commands) {
                known.commands.insert(self.root_key(), commands.to_vec());
                self.persist_known(&cache);
                changed = true;
            }
        }
        // Discovery reads one model's options; a session on another model reports that model's.
        // Restore each option's agent default so a session's manual overrides never pollute the catalog.
        if acp && let Some((model, config)) = model.zip(config) {
            let levels: Vec<_> = config
                .iter()
                .filter(|o| config::is_per_model_option(o))
                .cloned()
                .map(|mut o| {
                    if let Some(def) = o.default_value.clone().filter(|d| o.values.iter().any(|v| v.value == *d)) {
                        o.current = Some(def);
                    }
                    o
                })
                .collect();
            if !levels.is_empty() {
                self.paths.catalogs.learn_levels(self, provider, model, levels);
            }
        }
        if changed {
            self.emit(AgentEvent::Providers);
        }
    }

    pub(crate) fn persist_known(&self, cache: &HashMap<String, Known>) {
        if let Ok(bytes) = serde_json::to_vec_pretty(cache)
            && let Err(e) = write_file(&self.paths.models_file, &bytes)
        {
            tracing::warn!("saving agent settings: {e}");
        }
    }
}

/// The driver a session's staged skills are staged for (`skills::stage` matches on it):
/// the native CLIs take the farm, everything else (an ACP agent) gets the `/` menu filter.
pub(crate) fn stage_key(driver: provider::Driver) -> &'static str {
    match driver {
        provider::Driver::Claude => "claude",
        provider::Driver::Codex => "codex",
        provider::Driver::Copilot => "copilot",
        provider::Driver::Acp => "acp",
    }
}

/// Background loads of recorded sessions at the same time, and agents left running after one.
pub(crate) const MAX_HISTORY_LOADS: usize = 2;

/// Limits the agents started only to read a recorded history.
pub(crate) struct HistoryLoads {
    pub(crate) running: tokio::sync::Semaphore,
    /// Tasks whose agent still runs after a load, oldest first, with their turn count then.
    pub(crate) kept: Mutex<VecDeque<(std::sync::Weak<Task>, u64)>>,
}

impl Default for HistoryLoads {
    fn default() -> Self {
        Self { running: tokio::sync::Semaphore::new(MAX_HISTORY_LOADS), kept: Mutex::default() }
    }
}
