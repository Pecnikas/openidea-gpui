//! The [`DebugManager`]: the debug sessions of the IDE and the breakpoints they share.

mod breakpoints;
mod control;
pub(crate) mod inspect;
mod jvm;
pub(crate) mod start;
pub(crate) mod stop;

use crate::adapter::{AdapterLauncher, ProcessLauncher};
use crate::jvm::exception_classes::ExceptionClassBreakpoint;
use crate::jvm::jvm_memory;
use crate::model::{
    Breakpoint, BreakpointState, DataBreakpoint, DebugCapabilities, FunctionBreakpoint, LaunchConfig, SessionInfo,
};
use crate::protocol::session_capabilities;
use crate::session::console::SessionConsole;
use crate::session::{Session, console};
use ide_core::{DebugSessionId, IdeError, IdeResult, SharedSink};
use ide_language::LanguageRegistry;
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak};
use std::time::Duration;
use stop::ENDED_DEBUGGEE_KEPT;

/// One owner's breakpoints, kept without a session and sent when one of its sessions starts.
#[derive(Default)]
struct OwnerBreakpoints {
    lines: BTreeMap<PathBuf, Vec<Breakpoint>>,
    functions: Vec<FunctionBreakpoint>,
    data: Vec<DataBreakpoint>,
}

/// Who started a session. Every event of the session, and of the child sessions
/// its adapter starts, goes to `sink` only; `key` (e.g. a window label) scopes
/// listings such as [`DebugManager::sessions`].
#[derive(Clone)]
pub struct SessionOwner {
    pub key: String,
    pub sink: SharedSink,
}

impl SessionOwner {
    pub fn new(key: impl Into<String>, sink: SharedSink) -> Self {
        Self { key: key.into(), sink }
    }
}

const INIT_TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(3);

/// Redefining many classes in a large JVM can take a while.
const HOT_SWAP_TIMEOUT: Duration = Duration::from_secs(120);

pub struct DebugManager {
    languages: Arc<LanguageRegistry>,
    launcher: Arc<dyn AdapterLauncher>,
    me: Weak<DebugManager>,
    pub(crate) sessions: Mutex<HashMap<DebugSessionId, Arc<Session>>>,
    /// Session start order, for "the first session" semantics.
    order: Mutex<Vec<DebugSessionId>>,
    /// Breakpoints by owner (window): each window's sessions get only its own.
    breakpoints: Mutex<HashMap<String, OwnerBreakpoints>>,
    states: Mutex<HashMap<PathBuf, Vec<BreakpointState>>>,
    /// Explicit exception filter choices (filter id → enabled); unset filters use the adapter default.
    exception_choices: Mutex<BTreeMap<String, bool>>,
    /// Exception breakpoints on chosen classes by owner (window), like `breakpoints`.
    pub(crate) exception_classes: Mutex<HashMap<String, Vec<ExceptionClassBreakpoint>>>,
    /// In-flight stops, by session: a second Stop sets `stop_force`, the waiting one kills.
    pub(crate) stopping: Mutex<HashMap<DebugSessionId, Arc<Session>>>,
    jvm_finder: Mutex<jvm_memory::JvmFinder>,
    consoles: console::Consoles,
    /// The programs of the sessions that ended last, and when.
    left: Mutex<Vec<(u32, std::time::Instant)>>,
}

fn no_session(s: DebugSessionId) -> IdeError {
    IdeError::not_found(format!("no debug session {}", s.0))
}

/// The program `s` started, once its adapter named it. An attached one outlives its session.
fn launched_pid(s: &Arc<Session>) -> Option<u32> {
    (s.request == "launch" && !s.core_dump)
        .then(|| u32::try_from(s.debuggee_pid.load(Ordering::Acquire)).ok().filter(|p| *p > 0))
        .flatten()
}

impl DebugManager {
    pub fn new(languages: Arc<LanguageRegistry>) -> Arc<Self> {
        Self::with_launcher(languages, Arc::new(ProcessLauncher))
    }

    /// Like [`new`](Self::new) with a custom way to start adapters (tests use in-memory adapters).
    pub fn with_launcher(languages: Arc<LanguageRegistry>, launcher: Arc<dyn AdapterLauncher>) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            languages,
            launcher,
            me: me.clone(),
            sessions: Mutex::default(),
            order: Mutex::default(),
            breakpoints: Mutex::default(),
            states: Mutex::default(),
            exception_choices: Mutex::default(),
            exception_classes: Mutex::default(),
            stopping: Mutex::default(),
            jvm_finder: Mutex::new(Arc::new(jvm_memory::find_local_jvm)),
            consoles: console::Consoles::default(),
            left: Mutex::default(),
        })
    }

    #[cfg(test)]
    pub(crate) fn set_jvm_finder(&self, finder: jvm_memory::JvmFinder) {
        *self.jvm_finder.lock() = finder;
    }

    pub(crate) fn session(&self, s: DebugSessionId) -> IdeResult<Arc<Session>> {
        self.sessions.lock().get(&s).cloned().ok_or_else(|| no_session(s))
    }

    pub(crate) fn live_sessions(&self) -> Vec<Arc<Session>> {
        let sessions = self.sessions.lock();
        self.order.lock().iter().filter_map(|id| sessions.get(id).cloned()).collect()
    }

    pub(crate) fn stored_breakpoints(&self, owner: &str, path: &Path) -> Vec<Breakpoint> {
        self.breakpoints.lock().get(owner).and_then(|b| b.lines.get(path).cloned()).unwrap_or_default()
    }

    fn function_breakpoints(&self, owner: &str) -> Vec<FunctionBreakpoint> {
        self.breakpoints.lock().get(owner).map(|b| b.functions.clone()).unwrap_or_default()
    }

    fn data_breakpoints(&self, owner: &str) -> Vec<DataBreakpoint> {
        self.breakpoints.lock().get(owner).map(|b| b.data.clone()).unwrap_or_default()
    }

    /// `owner`'s sessions that take breakpoint requests.
    fn configured_sessions(&self, owner: &str) -> Vec<Arc<Session>> {
        self.live_sessions()
            .into_iter()
            .filter(|s| s.owner.key == owner && s.configured.load(Ordering::Acquire) && !s.conn.is_closed())
            .filter(|s| !s.core_dump)
            .collect()
    }

    /// The programs that live sessions debug (the adapters' `systemProcessId`).
    pub fn debuggee_pids(&self) -> Vec<u32> {
        self.live_sessions()
            .iter()
            .filter_map(|s| u32::try_from(s.debuggee_pid.load(Ordering::Acquire)).ok().filter(|p| *p > 0))
            .collect()
    }

    /// The programs of `launch` sessions that are over or stopping: what still runs of them is on its
    /// way out, which the system may show a little after the session's end.
    pub fn ending_debuggees(&self) -> Vec<u32> {
        // The live ones first: a session that ends meanwhile is then found among those that left.
        let stopping: Vec<DebugSessionId> = self.stopping.lock().keys().copied().collect();
        let over = |s: &Arc<Session>| s.terminated.load(Ordering::Acquire) || stopping.contains(&s.id);
        let mut pids: Vec<u32> = self.live_sessions().iter().filter(|s| over(s)).filter_map(launched_pid).collect();
        let mut left = self.left.lock();
        left.retain(|(_, at)| at.elapsed() < ENDED_DEBUGGEE_KEPT);
        pids.extend(left.iter().map(|(pid, _)| *pid));
        pids
    }

    /// Live sessions of `owner` (all owners when `None`).
    pub fn sessions(&self, owner: Option<&str>) -> Vec<SessionInfo> {
        self.live_sessions()
            .iter()
            .filter(|s| owner.is_none_or(|o| s.owner.key == o))
            .map(|s| SessionInfo { id: s.id, name: s.name.clone(), adapter: s.adapter.clone(), parent: s.parent })
            .collect()
    }

    /// The last output of `owner`'s session `s`, also for a while after it ended.
    pub fn console(&self, owner: &str, s: DebugSessionId) -> Option<SessionConsole> {
        self.consoles.get(owner, s)
    }

    /// Id and name of `owner`'s sessions whose output is kept, oldest first.
    pub fn consoles(&self, owner: &str) -> Vec<(DebugSessionId, String)> {
        self.consoles.list(owner)
    }

    /// Whether `s` is live and currently suspended (a breakpoint, step or manual pause).
    /// `None` when the session has ended.
    pub fn session_suspended(&self, s: DebugSessionId) -> Option<bool> {
        self.sessions.lock().get(&s).map(|session| session.suspended.get())
    }

    /// The thread of `s`'s most recent stop, when the adapter named one.
    pub fn stopped_thread(&self, s: DebugSessionId) -> Option<i64> {
        self.sessions.lock().get(&s).and_then(|session| session.suspended.stopped_thread())
    }

    /// All stored breakpoints of `owner`, for tools that list or edit them. Line breakpoints
    /// are keyed by file; function and data breakpoints have no file.
    pub fn breakpoints(
        &self,
        owner: &str,
    ) -> (BTreeMap<PathBuf, Vec<Breakpoint>>, Vec<FunctionBreakpoint>, Vec<DataBreakpoint>) {
        let store = self.breakpoints.lock();
        match store.get(owner) {
            Some(owner) => (owner.lines.clone(), owner.functions.clone(), owner.data.clone()),
            None => Default::default(),
        }
    }

    /// Starts a session: spawns the adapter, `initialize`, `launch`/`attach`,
    /// waits for `initialized`, sends breakpoints, then `configurationDone`.
    /// Events of the session (including cargo build output) go to `owner` only.
    pub async fn start(&self, config: LaunchConfig, owner: SessionOwner) -> IdeResult<DebugSessionId> {
        self.start_with(config, owner, |_| None).await
    }

    /// [`start`](Self::start) with the adapter executable chosen by `custom_command`
    /// (the configured command → a user-chosen executable, from settings).
    pub async fn start_with(
        &self,
        config: LaunchConfig,
        owner: SessionOwner,
        custom_command: impl FnOnce(&str) -> Option<String>,
    ) -> IdeResult<DebugSessionId> {
        self.start_with_exception_classes(config, owner, custom_command, None).await
    }

    /// [`start_with`](Self::start_with), the session arming [`Self::set_exception_class_breakpoints`]
    /// through `exception_classes`.
    pub async fn start_with_exception_classes(
        &self,
        config: LaunchConfig,
        owner: SessionOwner,
        custom_command: impl FnOnce(&str) -> Option<String>,
        exception_classes: Option<Arc<dyn ide_jvm_inspect::ExceptionClassBreakpoints>>,
    ) -> IdeResult<DebugSessionId> {
        self.start_with_cancel(config, owner, custom_command, exception_classes, ide_core::CancellationToken::new())
            .await
    }

    /// Refresh fallback copies after an editor save.
    pub async fn refresh_source_mirrors(&self, owner: &str) -> IdeResult<()> {
        let sessions: Vec<_> = self.sessions.lock().values().filter(|s| s.owner.key == owner).cloned().collect();
        tokio::task::spawn_blocking(move || {
            for s in sessions {
                if let Some(mirror) = s.kotlin_mirror.lock().as_mut()
                    && let Err(e) = mirror.refresh()
                {
                    tracing::warn!("Could not refresh Kotlin debug sources: {e}");
                }
            }
            Ok(())
        })
        .await
        .map_err(|e| IdeError::internal(e.to_string()))?
    }

    pub fn capabilities(&self, s: DebugSessionId) -> IdeResult<DebugCapabilities> {
        Ok(session_capabilities(&*self.session(s)?))
    }
}
