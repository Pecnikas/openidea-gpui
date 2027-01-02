//! The in-process host and the bridge to the UI thread.
//!
//! The host runs on its own tokio runtime. Its events and the replies that must stay in order with
//! them (document edits) travel through one channel to a single foreground task, which emits them
//! from [`Events`]; the UI thread never waits for the host.

use crate::app::recovery::Store;
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::{App, AppContext as _, Entity, EventEmitter, Global, Task, WeakEntity};
use ide_core::{DocId, IdeError, IdeEvent, IdeResult};
use ide_host::remote_link::{LinkEvent, RemoteLink};
use ide_host::{Host, HostConfig};
use ide_workspace::DocumentInfo;
use ide_workspace::recent::RecentProjects;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a quit or a termination signal waits for the host to stop its children.
pub const SHUTDOWN_LIMIT: Duration = Duration::from_secs(10);

pub const IDENTITY: &str = ide_host::data_dirs::APP_ID;
const IDENTITY_0_1_0: &str = "ai.l0ng.openidea.gpui";

/// The notice when a setting could not be written; `{error}` is the host's message.
pub(crate) const SETTING_NOT_SAVED: &str = "Cannot save the setting: {error}";

/// Never the directories of the app this one was forked from.
#[derive(Clone, Debug)]
pub struct Dirs {
    pub config: PathBuf,
    pub data: PathBuf,
    /// The user's home folder when it is not the system's.
    pub home: Option<PathBuf>,
}

impl Dirs {
    pub fn from_env() -> Self {
        // Only the default folders have the app's name, and a 0.1.0 folder beside them.
        let adopted = |dir: PathBuf| match dir.ends_with(IDENTITY) {
            true => adopt_old_dir(&dir.with_file_name(IDENTITY_0_1_0), dir),
            false => dir,
        };
        Self {
            config: adopted(ide_host::data_dirs::config_dir()),
            data: adopted(ide_host::data_dirs::data_dir()),
            home: None,
        }
    }

    pub fn under(base: &Path) -> Self {
        Self { config: base.join("config"), data: base.join("data"), home: Some(base.join("home")) }
    }
}

/// Moves the 0.1.0 folder to its new name once. Returns the folder to use: `new`, or `old` when the rename fails so no settings are lost.
fn adopt_old_dir(old: &Path, new: PathBuf) -> PathBuf {
    if new.exists() || !old.exists() {
        return new;
    }
    match std::fs::rename(old, &new) {
        Ok(()) => new,
        Err(e) => {
            if new.exists() {
                return new;
            }
            tracing::warn!("cannot move {} to {}: {e}", old.display(), new.display());
            old.to_path_buf()
        }
    }
}

/// What the host reports, in the order it happened.
#[derive(Clone, Debug)]
pub enum BackendEvent {
    Ide(IdeEvent),
    /// Every listener had the events before this one: what [`Backend::call_behind_events`] waits for is the drop.
    Passed(Arc<futures::channel::oneshot::Sender<()>>),
    /// A data source was connected or refreshed, or a console may have changed its tables.
    DatabaseRead,
    /// Gradle reported its projects again: their source folders may be others.
    BuildLoaded,
    /// Whether a file reached through a link, which a repository outside the project tracks, has changes; `None` when
    /// it is no such file any more.
    LinkedFile {
        path: std::path::PathBuf,
        changed: Option<bool>,
    },
    Edited {
        doc: DocId,
        client: u64,
        result: IdeResult<u32>,
    },
    Snapshot {
        doc: DocId,
        client: u64,
        result: Box<IdeResult<DocumentInfo>>,
    },
    Saved {
        doc: DocId,
        result: IdeResult<()>,
    },
    /// An automatic save wrote nothing: the file changed on disk after the buffer was edited.
    SaveRefused {
        doc: DocId,
    },
    Reloaded {
        doc: DocId,
        result: IdeResult<()>,
    },
    /// The edits an action on save (Optimize Imports, Reformat Code) makes before the file is written.
    SaveEdits {
        doc: DocId,
        result: IdeResult<ide_core::Rearrangement>,
    },
    /// What Settings › Files cleans in the text about to be written.
    SaveClean {
        doc: DocId,
        found: ide_edit::saveclean::Cleaning,
    },
    /// The host undid (or redid) the refactoring `id` over all its files.
    Refactored {
        id: u32,
        redo: bool,
        /// `id` is a file move's (`refactor_undo_file_move`), not a workspace edit's.
        file_move: bool,
        result: IdeResult<()>,
    },
    /// A plugin event for this window (or for every window).
    Plugin(Box<ide_host::plugins::PluginEvent>),
}

/// The label of an event every window receives.
pub(crate) const EVERY_WINDOW: &str = "*";

pub struct Events;

impl EventEmitter<BackendEvent> for Events {}

pub(crate) type Tagged = (Arc<str>, BackendEvent);

/// What every window shares and that may be used from any thread.
pub struct Core {
    host: Arc<Host>,
    /// The plugins of every window; `None` when the product has none (`ide_host::plugins::enabled`) or the host could
    /// not start.
    plugins: Option<Arc<ide_host::plugins::PluginHost>>,
    runtime: Arc<tokio::runtime::Runtime>,
    labels: Mutex<BTreeSet<Arc<str>>>,
    /// A quit that waits for the host is under way: the app-quit hook must not repeat it.
    quitting: AtomicBool,
    /// Serves the credential prompts of `ssh` and `git` (`IdeEvent::Askpass`); `None` when it could not start.
    askpass: Option<ide_ssh::askpass::AskpassServer>,
}

impl Core {
    /// Runs `work` on the host runtime. It takes a boxed future so that the runtime's task code is compiled once:
    /// [`Backend::call`] has over a thousand callers, each with a future of its own type, and a copy of that code for
    /// each was a tenth of this crate's machine code.
    fn spawn(&self, work: std::pin::Pin<Box<dyn Future<Output = ()> + Send>>) {
        self.runtime.spawn(work);
    }

    pub fn host(&self) -> Arc<Host> {
        self.host.clone()
    }

    pub fn plugins(&self) -> Option<Arc<ide_host::plugins::PluginHost>> {
        self.plugins.clone()
    }

    pub fn quitting(&self) -> bool {
        self.quitting.load(Ordering::SeqCst)
    }

    pub fn begin_quit(&self) -> bool {
        !self.quitting.swap(true, Ordering::SeqCst)
    }

    /// Closes the project of every window, then stops the host; gives up after `limit`.
    pub async fn shutdown(self: &Arc<Self>, limit: Duration) {
        let core = self.clone();
        let (done, finished) = futures::channel::oneshot::channel();
        self.runtime.spawn(async move {
            core.host.automations.stop();
            let labels = core.labels.lock().map(|l| l.clone()).unwrap_or_default();
            labels
                .iter()
                .for_each(|label| core.host.close_project_detached_with(label, ide_agent::AgentShutdownReason::Quit));
            let stop = async {
                core.host.wait_closes().await;
                core.host.shutdown().await;
            };
            if tokio::time::timeout(limit, stop).await.is_err() {
                tracing::warn!("the host did not stop within {limit:?}");
            }
            crate::lang::mobile::android::attach::close_all();
            crate::lang::jvm::build::daemons::stop_owned();
            core.host.web.remove_html();
            done.send(()).ok();
        });
        finished.await.ok();
        // The process may exit without returning to `main`.
        crate::app::log::flush();
    }
}

/// Serves the credential prompts of `ssh` and `git` to every window (the active one shows them) and points `git`'s
/// askpass at the app.
fn start_askpass(tx: UnboundedSender<Tagged>) -> Option<ide_ssh::askpass::AskpassServer> {
    let exe = std::env::current_exe().ok()?;
    let on_prompt = Arc::new(move |p: ide_ssh::askpass::AskpassPrompt| {
        let event = IdeEvent::Askpass { id: p.id, prompt: p.prompt, kind: p.kind, remember: p.remember };
        tx.unbounded_send((EVERY_WINDOW.into(), BackendEvent::Ide(event))).ok();
    });
    match ide_ssh::askpass::AskpassServer::start(exe, on_prompt) {
        Ok(server) => {
            ide_vcs::set_git_command_observer(
                ide_ssh::askpass::COMMAND_ENV,
                Arc::new(|id, success, stderr| {
                    if let Some(store) = ide_ssh::git_creds::get() {
                        store.command_finished(id, success, stderr);
                    }
                }),
            );
            ide_vcs::set_askpass_env(server.env());
            Some(server)
        }
        Err(e) => {
            tracing::warn!("askpass unavailable: {}", e.message);
            None
        }
    }
}

/// The app-wide part, reached only to make window handles.
struct Shared {
    recent: Arc<RecentProjects>,
    dirs: Dirs,
    core: Arc<Core>,
    store: Arc<Store>,
    tx: UnboundedSender<Tagged>,
    routes: Rc<RefCell<HashMap<Arc<str>, WeakEntity<Events>>>>,
    next: Cell<u64>,
}

impl Global for Shared {}

/// One window's view of the host: its label, its event stream and the shared host.
#[derive(Clone)]
pub struct Backend {
    pub host: Arc<Host>,
    pub recent: Arc<RecentProjects>,
    pub dirs: Dirs,
    /// Unique per window and never reused.
    pub window: Arc<str>,
    pub events: Entity<Events>,
    core: Arc<Core>,
    pub store: Arc<Store>,
    tx: UnboundedSender<Tagged>,
    /// The folders and archives (`<archive>!`) External Libraries lists, which hold Java packages.
    pub library_roots: Arc<parking_lot::Mutex<Vec<PathBuf>>>,
    /// The files of the documents the editors opened; see [`Backend::doc_path`].
    opened: Arc<parking_lot::Mutex<std::collections::HashMap<ide_core::DocId, PathBuf>>>,
    /// What a project on another machine has, `None` until it answers; see [`Backend::project_value`].
    project_values: Arc<ProjectValues>,
}

#[derive(Default)]
struct ProjectValues {
    shown: parking_lot::Mutex<std::collections::HashMap<&'static str, Option<serde_json::Value>>>,
    /// Held while a setting of the project is read, and stored again when it is changed.
    turn: tokio::sync::Mutex<()>,
}

impl ProjectValues {
    /// Keeps the `value` of `key` and raises `SettingsChanged` when it is another one than before.
    fn take(&self, key: &'static str, value: serde_json::Value, window: Arc<str>, tx: &UnboundedSender<Tagged>) {
        let before = self.shown.lock().insert(key, Some(value.clone())).flatten();
        if before != Some(value) {
            let event = IdeEvent::SettingsChanged { key: key.into() };
            tx.unbounded_send((window, BackendEvent::Ide(event))).ok();
        }
    }
}

/// Why a window on another machine refuses files dropped from other applications.
pub const FILES_HERE: &str = "This window shows a project on another machine and cannot take files of this computer.";

type FileStamp = Option<(std::time::SystemTime, u64)>;

fn stamp(path: Option<&std::path::Path>) -> FileStamp {
    let meta = std::fs::metadata(path?).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

/// The key of `SettingsChanged` after a hand edit of a `settings.toml`: any setting may have changed.
pub const SETTINGS_FILE: &str = "settings.toml";

const SETTINGS_POLL: Duration = Duration::from_secs(1);

/// A hand edit of a `settings.toml` (the app's or the project's) reaches the window as `SettingsChanged`;
/// polled, as no file watch covers the config folder or a gitignored `.openidea/`.
async fn watch_settings(core: Arc<Core>, host: Arc<Host>, label: Arc<str>, tx: UnboundedSender<Tagged>) {
    let stamps = |project: Option<&Arc<ide_host::Project>>| {
        (
            stamp(host.global_settings.file(ide_workspace::SettingsScope::Global)),
            stamp(project.and_then(|p| p.settings.file(ide_workspace::SettingsScope::Project))),
        )
    };
    let effective = |project: Option<&Arc<ide_host::Project>>| {
        project.map_or_else(|| effective_settings(&host, &label), |p| p.settings.effective())
    };
    let mut seen = stamps(local_project(&host, &label).as_ref());
    let mut last = effective(local_project(&host, &label).as_ref());
    loop {
        tokio::time::sleep(SETTINGS_POLL).await;
        if !core.labels.lock().is_ok_and(|l| l.contains(&label)) {
            return;
        }
        let project = local_project(&host, &label);
        let now = stamps(project.as_ref());
        if now == seen {
            continue;
        }
        seen = now;
        let files = [
            host.global_settings.file(ide_workspace::SettingsScope::Global),
            project.as_ref().and_then(|p| p.settings.file(ide_workspace::SettingsScope::Project)),
        ];
        // A half-saved or mistyped file keeps the settings in force until the next save.
        if let Some(bad) = files.iter().flatten().find(|f| !parses(f)) {
            tracing::warn!("{} is empty or invalid, keeping the previous settings", bad.display());
            continue;
        }
        host.global_settings.reload();
        let after = match &project {
            Some(p) => {
                let effective = p.settings.reload();
                p.documents.set_file_defaults(ide_workspace::FileDefaults::from_settings(&effective, Some(&p.root)));
                effective
            }
            None => {
                let user = host.global_settings.effective();
                host.remote_settings().map_or(user, |s| s.reload())
            }
        };
        if after == last {
            continue;
        }
        let before = std::mem::replace(&mut last, after);
        ide_host::ops::project::apply_file_edit(&core.host, &label, &before, &last);
        if let Some(p) = project {
            let documents = p.clone();
            tokio::task::spawn_blocking(move || documents.documents.reload_properties());
        }
        for key in ["mcpServer", "agents", "terminal", "languages.typescript.watchProblems"] {
            ide_host::ops::project::apply_setting(&host, &label, key);
        }
        tx.unbounded_send((
            label.clone(),
            BackendEvent::Ide(IdeEvent::SettingsChanged { key: "settings.toml".into() }),
        ))
        .ok();
    }
}

/// A settings file that is missing is fine (defaults); an empty or unparsable one is not.
fn parses(file: &std::path::Path) -> bool {
    match std::fs::read_to_string(file) {
        Ok(text) => !text.trim().is_empty() && text.parse::<toml::Table>().is_ok(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

impl Backend {
    /// Builds the host and installs the shared part. No plugin host is attached.
    /// The folder of the sessions and the other data of the app.
    pub fn data_dir(cx: &App) -> std::path::PathBuf {
        cx.global::<Shared>().dirs.data.clone()
    }

    /// [`Backend::data_dir`], or `None` before [`Backend::init`].
    pub fn data_dir_if_started(cx: &App) -> Option<std::path::PathBuf> {
        Some(cx.try_global::<Shared>()?.dirs.data.clone())
    }

    pub fn init(cx: &mut App, dirs: Dirs) -> IdeResult<()> {
        crate::ui::typedlayout::init(cx);
        let runtime = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(4)
                .enable_all()
                .thread_name("ide-host")
                .build()
                .map_err(|e| IdeError::new(ide_core::error::ErrorKind::Internal, e.to_string()))?,
        );
        for dir in [&dirs.config, &dirs.data] {
            std::fs::create_dir_all(dir)?;
        }
        ide_host::set_language_server_log_dir(dirs.data.join("logs").join("lsp"));
        ide_sdk::java::add_jdk_root(&ide_tools::jdk::jdks_dir(&dirs.data));
        let languages = Arc::new(ide_language::LanguageRegistry::load(Some(&dirs.config.join("languages")))?);
        let (tx, mut rx) = unbounded::<Tagged>();
        let sink_tx = tx.clone();
        let host = Arc::new(
            Host::new(HostConfig {
                config_dir: dirs.config.clone(),
                data_dir: dirs.data.clone(),
                local_data_dir: dirs.data.clone(),
                languages,
                syntax: Arc::default(),
                sink_for: Box::new(move |label| {
                    let (tx, label): (_, Arc<str>) = (sink_tx.clone(), label.into());
                    Arc::new(move |event| {
                        tx.unbounded_send((label.clone(), BackendEvent::Ide(event))).ok();
                    })
                }),
                owner: |w| w,
                runtime: runtime.handle().clone(),
                project_environment: false,
            })
            .with_home_dir(dirs.home.clone())
            .with_subversion(true),
        );
        // Agent automations and session schedules fire while the app runs. The app has no headless
        // `--scheduler` worker, so the login-service file stays in its data folder instead of the OS's.
        host.automations.boot.set_override_dir(Some(dirs.data.join("scheduler-service")));
        host.automations.start(&host);
        let plugins = ide_host::plugins::enabled_at_start()
            .then(|| crate::plugins::start_host(&dirs.data, &host, tx.clone()))
            .and_then(|started| started.inspect_err(|e| tracing::warn!("plugins are unavailable: {}", e.message)).ok());
        // Saved git HTTPS credentials: askpass answers them without asking.
        ide_ssh::git_creds::init(dirs.data.join("git-credentials.json"));
        let askpass = start_askpass(tx.clone());
        if let Some(server) = &askpass {
            // An encrypted SSH key's passphrase is asked for in the same dialog as `ssh`'s.
            host.ssh.set_auth_prompt(server.prompter());
        }
        let core = Arc::new(Core {
            host,
            plugins,
            runtime,
            labels: Mutex::default(),
            quitting: AtomicBool::new(false),
            askpass,
        });
        let routes: Rc<RefCell<HashMap<Arc<str>, WeakEntity<Events>>>> = Rc::default();
        let router = routes.clone();
        let mut routing = Some(cx.spawn(async move |cx| {
            while let Some(first) = rx.next().await {
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                }
                let mut runs: Vec<(Arc<str>, Vec<BackendEvent>)> = Vec::new();
                for (label, event) in batch {
                    match runs.last_mut() {
                        Some((last, events)) if *last == label => events.push(event),
                        _ => runs.push((label, vec![event])),
                    }
                }
                for (label, events) in runs {
                    let targets: Vec<WeakEntity<Events>> = if &*label == EVERY_WINDOW {
                        router.borrow().values().cloned().collect()
                    } else {
                        router.borrow().get(&label).cloned().into_iter().collect()
                    };
                    for target in targets {
                        let events = events.clone();
                        target.update(cx, |_, cx| events.into_iter().for_each(|event| cx.emit(event))).ok();
                    }
                }
            }
        }));
        let on_quit = core.clone();
        cx.on_app_quit(move |_| {
            // The host's threads still send while they stop; the app those events were for may be gone by then.
            routing.take();
            let core = on_quit.clone();
            async move {
                if !core.quitting() {
                    core.shutdown(SHUTDOWN_LIMIT).await
                }
            }
        })
        .detach();
        crate::edit::recorder::init(dirs.data.join("macros.json"), cx);
        cx.set_global(Shared {
            recent: Arc::new(RecentProjects::load(&dirs.config)),
            store: Store::new(dirs.data.join("recovery")),
            dirs,
            core,
            tx,
            routes,
            next: Cell::new(0),
        });
        Ok(())
    }

    /// A handle for a new window. The window is registered here, so no event raised for it is lost.
    pub fn for_window(cx: &mut App) -> Backend {
        let shared = cx.global::<Shared>();
        let label: Arc<str> = format!("w{}", shared.next.replace(shared.next.get() + 1)).into();
        let (host, dirs) = (shared.core.host.clone(), shared.dirs.clone());
        Self::register(label, host, dirs, cx)
    }

    /// A handle for a new window whose project is the remote one at `location` (a key of
    /// `TrustStore::remote_decision`). Its host sends the commands to the project's server once the
    /// link is attached; what the connection itself does arrives through the receiver.
    pub fn for_remote_window(location: &str, cx: &mut App) -> IdeResult<(Backend, UnboundedReceiver<LinkEvent>)> {
        let shared = cx.global::<Shared>();
        let label: Arc<str> = format!("w{}", shared.next.replace(shared.next.get() + 1)).into();
        let (local, runtime) = (shared.core.host.clone(), shared.core.runtime.handle().clone());
        let sink_for = {
            let tx = shared.tx.clone();
            move |label: &str| -> ide_core::SharedSink {
                let (tx, label): (_, Arc<str>) = (tx.clone(), label.into());
                Arc::new(move |event| {
                    tx.unbounded_send((label.clone(), BackendEvent::Ide(event))).ok();
                })
            }
        };
        let (notices, events) = unbounded();
        let authorize = {
            let (trust, location) = (local.trust.clone(), location.to_owned());
            Box::new(move || crate::infra::remote::check_trust(&trust, &location))
        };
        let link = RemoteLink::new(runtime.clone(), authorize, sink_for(&label), move |event| {
            notices.unbounded_send(event).ok();
        });
        let mut dirs = shared.dirs.clone();
        let _guard = runtime.enter();
        let mut host = Host::new(HostConfig {
            config_dir: dirs.config.clone(),
            data_dir: dirs.data.clone(),
            local_data_dir: dirs.data.clone(),
            languages: local.languages.clone(),
            syntax: local.syntax.clone(),
            sink_for: Box::new(sink_for),
            owner: |w| w,
            runtime: runtime.clone(),
            project_environment: false,
        })
        .with_home_dir(dirs.home.clone())
        .with_remote_link(link);
        // One decision and one set of SSH connections per machine.
        host.trust = local.trust.clone();
        host.ssh = local.ssh.clone();
        // A folder here may have the same path: what a window remembers of its project stays apart.
        dirs.data = dirs.data.join("remote-projects").join(&blake3::hash(location.as_bytes()).to_hex()[..16]);
        std::fs::create_dir_all(&dirs.data)?;
        Ok((Self::register(label, Arc::new(host), dirs, cx), events))
    }

    /// Whether the window's project is on another machine: its paths mean nothing to this one.
    pub fn is_remote(&self) -> bool {
        self.host.remote_link().is_some()
    }

    /// What `path` is on the project's machine, `None` when nothing is there. Answers at once for a
    /// local project; a remote one takes a round trip, so ask for a user's action, not in a render.
    pub fn entry_kind(&self, path: &Path) -> Option<ide_vfs::EntryKind> {
        if let Some(link) = self.host.remote_link() {
            let mut call = link.call("fs_entry_kind");
            call.path("path", path);
            return call.wait().ok();
        }
        let meta = std::fs::metadata(path).ok()?;
        Some(if meta.is_dir() { ide_vfs::EntryKind::Dir } else { ide_vfs::EntryKind::File })
    }

    pub fn exists(&self, path: &Path) -> bool {
        self.entry_kind(path).is_some()
    }

    pub fn is_file(&self, path: &Path) -> bool {
        self.entry_kind(path) == Some(ide_vfs::EntryKind::File)
    }

    pub fn is_dir(&self, path: &Path) -> bool {
        self.entry_kind(path) == Some(ide_vfs::EntryKind::Dir)
    }

    /// The window's project when this machine has it; see [`local_project`].
    pub fn local_project(&self) -> Option<Arc<ide_host::Project>> {
        local_project(&self.host, &self.window)
    }

    /// An editor opened `doc` on the file `path`.
    pub fn doc_opened(&self, doc: ide_core::DocId, path: PathBuf) {
        if self.is_remote() {
            self.opened.lock().insert(doc, path);
        }
    }

    /// The file of the open document `doc`, at once: what an event names by its id. For a remote project only those of
    /// this window's editors are known.
    pub fn doc_path(&self, doc: ide_core::DocId) -> Option<PathBuf> {
        match self.local_project() {
            Some(project) => project.documents.identity(doc).ok().map(|(path, _)| path),
            None => self.opened.lock().get(&doc).cloned(),
        }
    }

    /// The setting `key` of the project, which `read` takes from the settings, for a view that shows it. The one of a
    /// project on another machine is the default until that machine has answered, which raises `SettingsChanged`.
    pub fn project_value<T: serde::de::DeserializeOwned + Default>(
        &self,
        key: &'static str,
        read: impl FnOnce(&ide_core::settings::Settings) -> T,
    ) -> T {
        if !self.is_remote() {
            return self.read_effective(read);
        }
        if let Some(value) = self.project_values.shown.lock().get(key) {
            return value.as_ref().and_then(|v| T::deserialize(v).ok()).unwrap_or_default();
        }
        self.project_values.shown.lock().insert(key, None);
        self.ask_project_value(key);
        T::default()
    }

    /// Asks the project's machine again for the values shown here that a change of the setting `changed` touches.
    pub fn refresh_project_values(&self, changed: &str) {
        self.fetch_remote_settings();
        let shown: Vec<&'static str> = self.project_values.shown.lock().keys().copied().collect();
        let within =
            |key: &str, of: &str| key.strip_prefix(of).is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
        for key in shown {
            if changed == SETTINGS_FILE || within(key, changed) || within(changed, key) {
                self.ask_project_value(key);
            }
        }
    }

    /// Asks a project on another machine for its own settings; `SettingsChanged` follows when they are others.
    fn fetch_remote_settings(&self) {
        if !self.is_remote() {
            return;
        }
        let (host, window, values, tx) =
            (self.host.clone(), self.window.clone(), self.project_values.clone(), self.tx.clone());
        self.core.runtime.spawn(async move {
            // One answer after the other, as for the values.
            let _turn = values.turn.lock().await;
            match ide_host::ops::project::fetch_remote_settings(&host, &window).await {
                Ok(true) => {
                    let event = IdeEvent::SettingsChanged { key: SETTINGS_FILE.into() };
                    tx.unbounded_send((window, BackendEvent::Ide(event))).ok();
                }
                Ok(false) => {}
                Err(e) => tracing::debug!("the settings of the remote project: {}", e.message),
            }
        });
    }

    fn ask_project_value(&self, key: &'static str) {
        let (host, window, values, tx) =
            (self.host.clone(), self.window.clone(), self.project_values.clone(), self.tx.clone());
        self.core.runtime.spawn(async move {
            // One answer after the other: an older one must not replace a newer one.
            let _turn = values.turn.lock().await;
            let answer = project_setting::<serde_json::Value>(&host, &window, key).await;
            match answer {
                Ok(value) => values.take(key, value, window, &tx),
                Err(_) => {
                    // Not connected yet: the next look asks again.
                    let mut shown = values.shown.lock();
                    if shown.get(key).is_some_and(Option::is_none) {
                        shown.remove(key);
                    }
                }
            }
        });
    }

    /// The setting `key` as the project has it now, for an action that must not go by a value shown before: its machine
    /// is asked, and what the views show follows the answer.
    pub fn current_project_value<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        key: &'static str,
        cx: &App,
    ) -> Task<IdeResult<T>> {
        let (values, tx) = (self.project_values.clone(), self.tx.clone());
        self.call(cx, move |host, w| async move {
            let _turn = values.turn.lock().await;
            let value: serde_json::Value = project_setting(&host, &w, key).await?;
            values.take(key, value.clone(), w, &tx);
            serde_json::from_value(value).map_err(|e| IdeError::internal(format!("{key}: {e}")))
        })
    }

    /// Changes settings of the project: `change` gets the value of `key` on the project's machine and returns what to
    /// store, by key. One change at a time, so that none starts from a value that another is about to replace.
    pub fn change_project<T: serde::de::DeserializeOwned>(
        &self,
        key: &'static str,
        change: impl FnOnce(T) -> Vec<(&'static str, serde_json::Value)> + Send + 'static,
        cx: &App,
    ) -> Task<IdeResult<()>> {
        let (values, tx) = (self.project_values.clone(), self.tx.clone());
        self.call(cx, move |host, w| async move {
            let _turn = values.turn.lock().await;
            let changes = change(project_setting(&host, &w, key).await?);
            for (key, value) in changes {
                let scope = ide_workspace::SettingsScope::Project;
                ide_host::ops::project::settings_set(&host, &w, scope, key.into(), value.to_string())?;
            }
            if host.remote_link().is_some() {
                let value = project_setting(&host, &w, key).await?;
                ide_host::ops::project::fetch_remote_settings(&host, &w).await?;
                values.take(key, value, w, &tx);
            }
            Ok(())
        })
    }

    /// A switch of a view that is a setting of the project, as [`project_value`](Self::project_value); off without one.
    pub fn project_switch(&self, key: &'static str, read: impl FnOnce(&ide_core::settings::Settings) -> bool) -> bool {
        (self.is_remote() || self.local_project().is_some()) && self.project_value(key, read)
    }

    /// Stores [`project_switch`](Self::project_switch) `key` in the project's settings.
    pub fn set_project_switch(&self, key: &'static str, on: bool, cx: &App) -> Task<IdeResult<()>> {
        self.change_project(key, move |_: bool| vec![(key, on.into())], cx)
    }

    /// The folder of what is kept by project path (breakpoints): apart for a remote project.
    pub fn project_store(&self) -> &Path {
        if self.is_remote() { &self.dirs.data } else { &self.dirs.config }
    }

    fn register(label: Arc<str>, host: Arc<Host>, dirs: Dirs, cx: &mut App) -> Backend {
        let shared = cx.global::<Shared>();
        let (recent, core, tx, routes, store) = (
            shared.recent.clone(),
            shared.core.clone(),
            shared.tx.clone(),
            shared.routes.clone(),
            shared.store.clone(),
        );
        let events = cx.new(|_| Events);
        routes.borrow_mut().insert(label.clone(), events.downgrade());
        if let Ok(mut labels) = core.labels.lock() {
            labels.insert(label.clone());
        }
        core.runtime.spawn(watch_settings(core.clone(), host.clone(), label.clone(), tx.clone()));
        let backend = Backend {
            host,
            recent,
            dirs,
            window: label,
            events,
            core,
            store,
            tx,
            library_roots: Arc::default(),
            opened: Arc::default(),
            project_values: Arc::default(),
        };
        if !backend.is_remote() {
            backend.apply_recent_limit();
        }
        backend
    }

    /// The plugin host every window shares; `None` when it could not start.
    pub fn plugins(&self) -> Option<Arc<ide_host::plugins::PluginHost>> {
        self.core.plugins()
    }

    /// The folder whose plugin enablement this window follows; a project on another machine follows the app's.
    pub fn plugin_project(&self) -> Option<PathBuf> {
        self.local_project().map(|p| p.root.clone())
    }

    pub fn store(cx: &App) -> Arc<Store> {
        cx.global::<Shared>().store.clone()
    }

    pub fn core(cx: &App) -> Arc<Core> {
        cx.global::<Shared>().core.clone()
    }

    pub fn recent_projects(cx: &App) -> Arc<RecentProjects> {
        cx.global::<Shared>().recent.clone()
    }

    /// Applies Settings › System Settings › Keep recent projects to the list every window shares.
    pub fn apply_recent_limit(&self) {
        let limit = ide_host::ops::project::settings_get_global(&self.host).general.recent_projects_limit as usize;
        let max = if limit == 0 { ide_workspace::recent::MAX_RECENT_PROJECTS } else { limit };
        if self.recent.max() != max
            && let Err(e) = self.recent.set_max(max)
        {
            tracing::warn!("recent projects: {e}");
        }
    }

    /// The global appearance settings, or `None` before [`Backend::init`].
    pub fn appearance(cx: &App) -> Option<ide_core::settings::AppearanceSettings> {
        let shared = cx.try_global::<Shared>()?;
        Some(shared.core.host.global_settings.read_effective(|s| s.appearance.clone()))
    }

    /// The user settings in effect (defaults, then the app's `settings.toml`).
    pub fn settings(cx: &App) -> Option<ide_core::settings::Settings> {
        let shared = cx.try_global::<Shared>()?;
        Some(shared.core.host.global_settings.effective())
    }

    /// The effective settings of the window's project, the user settings without one. Unlike
    /// `settings_get` it leaves the proxy password out: that read goes to the OS credential store.
    pub fn effective(&self) -> ide_core::settings::Settings {
        effective_settings(&self.host, &self.window)
    }

    /// Reads part of [`Backend::effective`] without copying all of it: for what every frame asks.
    pub fn read_effective<T>(&self, read: impl FnOnce(&ide_core::settings::Settings) -> T) -> T {
        match self.local_project() {
            Some(project) => project.settings.read_effective(read),
            None => self.host.remote_settings().map_or(&self.host.global_settings, |s| s).read_effective(read),
        }
    }

    /// The hard wrap column of `language` in `settings`: its Code Style override, else the general one.
    pub fn hard_wrap_of(settings: &ide_core::settings::Settings, language: &str) -> u32 {
        let style = &settings.editor.code_style;
        style.languages.get(language).and_then(|l| l.hard_wrap_at).filter(|n| *n > 0).unwrap_or(style.hard_wrap_at)
    }

    /// Raises an event for this window the way the host's sink does.
    pub fn emit(&self, event: IdeEvent) {
        self.tx.unbounded_send((self.window.clone(), BackendEvent::Ide(event))).ok();
    }

    /// Answers the credential prompt `id` (`None`: cancelled); every window drops it. svn's own prompts share the
    /// dialog with those of `ssh` and `git`.
    pub fn answer_askpass(&self, id: u64, answer: Option<String>, remember: bool) {
        if !ide_host::svn::answer_prompt(id, answer.clone())
            && let Some(server) = &self.core.askpass
        {
            server.answer(id, answer, remember);
        }
        self.tx.unbounded_send((EVERY_WINDOW.into(), BackendEvent::Ide(IdeEvent::AskpassDone { id }))).ok();
    }

    /// The environment that routes the prompts of `ssh` and `git` to the app (empty without the askpass server).
    pub fn askpass_env(&self) -> Vec<(String, String)> {
        self.core.askpass.as_ref().map(|s| s.env()).unwrap_or_default()
    }

    /// The window is gone: stops its project (terminals, runs, debug sessions, language servers).
    pub fn close_window(&self, cx: &App) {
        cx.global::<Shared>().routes.borrow_mut().remove(&self.window);
        if let Ok(mut labels) = self.core.labels.lock() {
            labels.remove(&self.window);
        }
        if let Some(link) = self.host.remote_link() {
            return link.disconnect();
        }
        self.host.close_project_detached(&self.window);
        // The window's servers are gone, so the daemons they started idle: stop ours unless another window still builds.
        let (host, core) = (self.host.clone(), self.core.clone());
        self.core.runtime.spawn(async move {
            host.wait_closes().await;
            let others = core.labels.lock().map(|l| l.clone()).unwrap_or_default();
            if !others.iter().any(|l| local_project(&host, l).is_some_and(|p| is_gradle(&p.root))) {
                crate::lang::jvm::build::daemons::stop_owned();
            }
        });
    }

    /// Runs `f` on the host runtime and hands the result to the UI thread.
    pub fn call<T, Fut>(
        &self,
        cx: &App,
        f: impl FnOnce(Arc<Host>, Arc<str>) -> Fut + Send + 'static,
    ) -> Task<IdeResult<T>>
    where
        T: Send + 'static,
        Fut: Future<Output = IdeResult<T>> + Send + 'static,
    {
        let (done, result) = futures::channel::oneshot::channel();
        let (host, window) = (self.host.clone(), self.window.clone());
        self.core.spawn(Box::pin(async move {
            done.send(f(host, window).await).ok();
        }));
        cx.spawn(async move |_| {
            result.await.unwrap_or_else(|_| Err(IdeError::new(ide_core::error::ErrorKind::Cancelled, "host stopped")))
        })
    }

    /// Direct calls skip the gate the RPC dispatcher applies, so a command that needs a trusted
    /// project checks it here first.
    pub fn call_trusted<T, Fut>(
        &self,
        cx: &App,
        f: impl FnOnce(Arc<Host>, Arc<str>) -> Fut + Send + 'static,
    ) -> Task<IdeResult<T>>
    where
        T: Send + 'static,
        Fut: Future<Output = IdeResult<T>> + Send + 'static,
    {
        self.call(cx, move |host, window| async move {
            host.require_trust(&window)?;
            f(host, window).await
        })
    }

    /// Like [`call`](Self::call), but the reply is emitted from [`Events`] right behind the events
    /// the host raised while it ran, so a listener sees them in the order they happened.
    pub fn call_ordered<Fut>(&self, f: impl FnOnce(Arc<Host>, Arc<str>) -> Fut + Send + 'static)
    where
        Fut: Future<Output = BackendEvent> + Send + 'static,
    {
        let (host, window, tx) = (self.host.clone(), self.window.clone(), self.tx.clone());
        self.core.spawn(Box::pin(async move {
            let event = f(host, window.clone()).await;
            tx.unbounded_send((window, event)).ok();
        }));
    }

    /// Like [`call`](Self::call), but the task is done only when the listeners had the events the host raised while it
    /// ran: for an answer that is about the text these events change.
    pub fn call_behind_events<T, Fut>(
        &self,
        cx: &App,
        f: impl FnOnce(Arc<Host>, Arc<str>) -> Fut + Send + 'static,
    ) -> Task<IdeResult<T>>
    where
        T: Send + 'static,
        Fut: Future<Output = IdeResult<T>> + Send + 'static,
    {
        let tx = self.tx.clone();
        self.call(cx, move |host, window| async move {
            let result = f(host, window.clone()).await;
            let (passes, passed) = futures::channel::oneshot::channel();
            tx.unbounded_send((window, BackendEvent::Passed(Arc::new(passes)))).ok();
            passed.await.ok();
            result
        })
    }

    /// Closes the projects of all windows and stops the host.
    pub async fn shutdown(&self) {
        self.core.shutdown(SHUTDOWN_LIMIT).await
    }
}

pub fn is_gradle(root: &Path) -> bool {
    ["settings.gradle", "settings.gradle.kts", "build.gradle", "build.gradle.kts"]
        .iter()
        .any(|f| root.join(f).is_file())
}

/// The project of `window` when this machine has it; `None` also in a window on another machine, whose project lives in
/// `openidea-server`: ask that with a command of `ide_host::ops`. Nothing else of this crate takes a project from the
/// host (`clippy.toml`), so that every use of one has an answer for such a window.
#[allow(clippy::disallowed_methods, reason = "the one place that hands out a project")]
pub fn local_project(host: &Host, window: &str) -> Option<Arc<ide_host::Project>> {
    host.project(window).ok()
}

/// The project of `window`, for what reads its folder from this machine's disk or starts programs on it: in a window on
/// another machine an error that says so, as the folder there may have the path of another one here.
#[allow(clippy::disallowed_methods, reason = "a remote window gets its own error, any other the host's")]
pub fn project_here(host: &Host, window: &str) -> IdeResult<Arc<ide_host::Project>> {
    here(host)?;
    host.project(window)
}

/// What a window on another machine says of something that needs this machine's disk or programs.
pub const NOT_HERE: &str = "Not available for a project on another machine.";

/// An error that says so in a window on another machine, for what this machine's disk and programs are needed for.
pub fn here(host: &Host) -> IdeResult<()> {
    match host.remote_link() {
        Some(_) => Err(IdeError::unavailable(NOT_HERE)),
        None => Ok(()),
    }
}

/// The project a window had when something was asked, to tell whether the answer is still for it: a folder that was
/// closed and opened again counts as another one.
#[derive(Clone, Debug)]
pub enum OpenProject {
    Here(std::sync::Weak<ide_host::Project>),
    /// On another machine: its window keeps the project until it closes.
    There(PathBuf),
}

impl OpenProject {
    pub fn of(host: &Host, window: &str) -> IdeResult<Self> {
        match host.remote_link() {
            Some(_) => host.project_root(window).map(Self::There),
            None => project_here(host, window).map(|p| Self::Here(Arc::downgrade(&p))),
        }
    }

    pub fn is_open(&self, host: &Host, window: &str) -> bool {
        match (self, Self::of(host, window)) {
            (Self::Here(asked), Ok(Self::Here(open))) => asked.ptr_eq(&open),
            (Self::There(asked), Ok(Self::There(open))) => *asked == open,
            _ => false,
        }
    }

    /// Its folder; `None` once it is closed.
    pub fn root(&self) -> Option<PathBuf> {
        match self {
            Self::Here(project) => project.upgrade().map(|p| p.root.clone()),
            Self::There(root) => Some(root.clone()),
        }
    }
}

/// The text of the file `path` on the project's machine. Blocks: for a background thread.
pub fn read_text(host: &Host, path: &Path) -> IdeResult<String> {
    let Some(link) = host.remote_link() else { return Ok(std::fs::read_to_string(path)?) };
    let mut call = link.call("fs_read_text");
    call.arg("window", ide_host::remote_link::SERVER_WINDOW);
    call.path("path", path);
    call.wait()
}

/// The text of the file `path` of `window`'s project as its editors have it: with the unsaved changes of an open one.
/// Blocks: for a background thread.
pub fn text_of(host: &Host, window: &str, path: &Path) -> IdeResult<String> {
    match local_project(host, window) {
        Some(project) => project.text_of(path),
        None => read_text(host, path),
    }
}

/// The setting `key` as the project itself has it, on its machine: what a change of one of its lists starts from.
/// [`effective_settings`] of a remote window have this machine's user settings below the project's own.
pub async fn project_setting<T: serde::de::DeserializeOwned>(host: &Host, window: &str, key: &str) -> IdeResult<T> {
    let value = ide_host::ops::project::settings_value(host, window, key.to_owned()).await?;
    serde_json::from_str(&value).map_err(|e| IdeError::internal(format!("{key}: {e}")))
}

/// [`Backend::effective`] for a host call: the settings of `window`'s project, without the proxy password. For a project
/// on another machine they are this machine's user settings with the project's own over them.
pub fn effective_settings(host: &Host, window: &str) -> ide_core::settings::Settings {
    match local_project(host, window) {
        Some(project) => project.settings.effective(),
        None => host.remote_settings().map_or_else(|| host.global_settings.effective(), |s| s.effective()),
    }
}

#[cfg(test)]
mod adopt_old_dir_tests {
    use super::{IDENTITY, IDENTITY_0_1_0, adopt_old_dir};

    #[test]
    fn moves_old_when_new_is_missing() {
        let t = tempfile::tempdir().unwrap();
        let (old, new) = (t.path().join("old"), t.path().join("new"));
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("a.toml"), "x").unwrap();
        assert_eq!(adopt_old_dir(&old, new.clone()), new);
        assert!(!old.exists());
        assert_eq!(std::fs::read_to_string(new.join("a.toml")).unwrap(), "x");
    }

    #[test]
    fn keeps_both_when_new_exists() {
        let t = tempfile::tempdir().unwrap();
        let (old, new) = (t.path().join("old"), t.path().join("new"));
        std::fs::create_dir(&old).unwrap();
        std::fs::create_dir(&new).unwrap();
        std::fs::write(old.join("a"), "o").unwrap();
        assert_eq!(adopt_old_dir(&old, new.clone()), new);
        assert!(old.join("a").exists());
        assert!(!new.join("a").exists());
    }

    #[test]
    fn does_nothing_when_neither_exists() {
        let t = tempfile::tempdir().unwrap();
        let new = t.path().join("new");
        assert_eq!(adopt_old_dir(&t.path().join("old"), new.clone()), new);
        assert!(!new.exists() && !t.path().join("old").exists());
    }

    #[test]
    fn config_and_data_in_one_folder_move_once() {
        let t = tempfile::tempdir().unwrap();
        let (old, new) = (t.path().join("old"), t.path().join("new"));
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("a"), "x").unwrap();
        assert_eq!(adopt_old_dir(&old, new.clone()), new);
        assert_eq!(adopt_old_dir(&old, new.clone()), new);
        assert_eq!(std::fs::read_to_string(new.join("a")).unwrap(), "x");
    }

    #[test]
    fn leaves_the_upstream_folder_alone() {
        let t = tempfile::tempdir().unwrap();
        let upstream = t.path().join("ai.l0ng.openidea");
        let (old, new) = (t.path().join(IDENTITY_0_1_0), t.path().join(IDENTITY));
        std::fs::create_dir(&upstream).unwrap();
        std::fs::write(upstream.join("s"), "u").unwrap();
        std::fs::create_dir(&old).unwrap();
        adopt_old_dir(&old, new.clone());
        assert_eq!(std::fs::read_to_string(upstream.join("s")).unwrap(), "u");
        assert!(new.exists());
    }

    #[test]
    fn keeps_old_when_the_rename_fails() {
        let t = tempfile::tempdir().unwrap();
        let old = t.path().join("old");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("a"), "x").unwrap();
        // No folder to move it into: this fails for root too, whom no file permission stops.
        let new = t.path().join("missing/new");
        assert_eq!(adopt_old_dir(&old, new.clone()), old);
        assert_eq!(std::fs::read_to_string(old.join("a")).unwrap(), "x");
        assert!(!new.exists());
    }
}
