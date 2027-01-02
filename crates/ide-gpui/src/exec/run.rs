//! Run configurations: the picker and Run / Stop buttons for the title bar ([`RunBar`]) and the
//! Run tool window with one output tab per run ([`Run`]).
//!
//! Output goes into a [`TermView`]: pty runs are raw terminal data, plain runs are lines written
//! into the same view, stderr in red. Starting needs a trusted project.

mod automation;
mod bar;
mod chooser;
mod cmakeprojects;
pub(crate) mod devices;
mod flutter;
mod form;
mod imports;
mod importtests;
mod linktargets;
pub mod mainclass;
mod panel;
mod process;
mod steps;
mod target;
pub mod unity;
pub(crate) mod xcode;
mod xcode_debug;
pub(crate) mod xcresult;
mod xcuitest;

use bar::reports_label;
pub use bar::{Menu, RunBar, config_icon};
pub(crate) use form::has_template;
use form::rustc_found;
pub use form::{Adapter, Browse, ConfigForm, Flag};
pub(crate) use linktargets::{open_jvm_test, open_link, show};
use linktargets::{open_link_with, show_values};
use process::{CargoRerun, render_chunk};
pub(crate) use steps::is_local_dotnet;

use crate::app::serial::Serial;
use crate::backend::{Backend, BackendEvent};
use crate::debugger::debug::Debugger;
use crate::exec::envdialog::EnvEditor;
use crate::exec::links::{self, Link};
use crate::exec::runtypes::{self, Control, Params};
use crate::lang::native::cmake;
use crate::lang::native::sanitizers::{self, SanitizerEvent, SanitizerPanel};
use crate::lang::web::jsrecords::RecordFilter as JsRecordFilter;
use crate::shell::workspace::{ToolId, Workspace};
use crate::terminal::findbar::{Closed, FindBar};
use crate::terminal::term::{Feed, Sink, TermView, pipe};
use crate::testing::testtree::{self, TestEvt, TestPanel};
use crate::ui::icons;
use crate::ui::prompt::{Choice, Prompt};
use crate::ui::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::select::{Select, SelectItem, SelectState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, Pos, RunId};
use ide_host::ops::{self, Channel};
pub use ide_run::import::split_args;
use ide_run::{OutputChunk, RunConfig};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

actions!(run, [ClearConsole, ImportTests]);

/// The files the detected configurations come from.
static CONFIG_FILES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?:^|/)(?:\.openidea/run(?:\.local)?\.toml|Package\.swift|project\.pbxproj|[^/]+\.xcscheme|pubspec\.yaml|lib/main\.dart|package\.json|deno\.jsonc?|Cargo\.toml|gleam\.toml|build\.gradle(?:\.kts)?|pom\.xml|go\.(?:mod|work)|launchSettings\.json|[^/]+\.(?:cs|fs|vb)proj|pyproject\.toml|setup\.cfg|pytest\.ini|manage\.py|(?:GNU)?[Mm]akefile|\.?[Jj]ustfile|CMakeLists\.txt|CMakeCache\.txt|index-[^/]+\.json|meson\.build|intro-targets\.json)$",
    )
    .expect("a valid pattern")
});
/// The `SettingsChanged` key of an edited `run.local.toml`, which Git ignores: `FsChanged` leaves it out.
const LOCAL_CONFIGS: &str = "run.local";
const RELOAD_AFTER: std::time::Duration = std::time::Duration::from_millis(300);
/// How long after a configure a changed project file (`.cmake` scripts, `CMakeLists.txt`) may be its own work.
const CONFIGURE_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);
const CMAKE_RELOAD_AFTER: std::time::Duration = std::time::Duration::from_millis(800);
/// How many configures in a row may follow changes made while one ran: a project that writes another text into its own
/// files each time would configure for ever.
const CMAKE_FOLLOW_UPS: u8 = 3;
/// How long a Flutter app gets to stop on its device before Stop signals `flutter run`.
const FLUTTER_STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether a change of `path` can change the detected configurations.
pub fn is_config_file(path: &Path) -> bool {
    CONFIG_FILES.is_match(&path.to_string_lossy().replace('\\', "/"))
}

/// Whether a file that appears or goes at `path` is a program, an example or a benchmark cargo finds by itself.
fn is_cargo_target(path: &Path) -> bool {
    let path = path.to_string_lossy().replace('\\', "/");
    let name = path.strip_suffix("/main.rs").or_else(|| path.strip_suffix(".rs"));
    let folder = name.and_then(|n| n.rsplit_once('/')).map(|(folder, _)| folder);
    path.ends_with("/src/main.rs")
        || folder.is_some_and(|f| ["/src/bin", "/examples", "/benches"].iter().any(|own| f.ends_with(own)))
}

/// The workspace file or a lock file of a package manager: a package may appear or change its manager.
fn is_node_workspace_file(path: &Path) -> bool {
    ide_buildfiles::npminstall::watched(path) || path.file_name().is_some_and(|n| n == "pnpm-workspace.yaml")
}

/// Whether one of the folders has a `package.json` of its own or in a folder directly below it.
fn holds_package(dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|dir| {
        dir.join("package.json").is_file()
            || std::fs::read_dir(dir).is_ok_and(|mut e| {
                e.by_ref()
                    .take(200)
                    .flatten()
                    .any(|e| e.file_name() != "node_modules" && e.path().join("package.json").is_file())
            })
    })
}

/// Whether a removed path is, or holds, the folder of a package that has configurations.
fn removes_package(root: &Path, configs: &[RunConfig], removed: &[ide_core::IpcPath]) -> bool {
    configs.iter().filter_map(|c| c.extras.module.as_deref().filter(|m| !m.is_empty())).any(|module| {
        let folder = root.join(module);
        removed.iter().any(|gone| folder.starts_with(&gone.0))
    })
}

const RESTRICTED: &str = "Running is off in restricted mode. Trust the project to run configurations.";

const CONSOLE_ENDED: &str = "The console ended before the selection was run.";
/// A console that still has bracketed paste on this long after a send is taken to be ready for the next snippet.
const PASTE_SETTLE: std::time::Duration = std::time::Duration::from_millis(300);
const CONSOLE_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Snippets waiting for a console's prompt, in order, and the task that sends them.
#[derive(Default)]
struct Console {
    queue: std::collections::VecDeque<String>,
    /// The console is ready only while its terminal has bracketed paste on (a line editor).
    paste: bool,
    waiter: Option<Task<()>>,
    sent: Option<std::time::Instant>,
    /// Bracketed paste was seen off since the last send.
    off_seen: bool,
}

/// The snippets of a launch that has no tab yet (files are saved first). Dropped with the launch, which can be
/// abandoned without a word (a save that failed, one that was typed over, a Cancel): then the user is told.
struct Pending {
    queue: std::collections::VecDeque<String>,
    paste: bool,
    /// The launch was refused with a message of its own.
    silent: bool,
    gone: Option<futures::channel::oneshot::Sender<()>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.silent
            && !self.queue.is_empty()
            && let Some(gone) = self.gone.take()
        {
            gone.send(()).ok();
        }
    }
}

type OutputSlot = std::sync::Arc<parking_lot::Mutex<Option<std::sync::Arc<dyn Fn(OutputChunk) + Send + Sync>>>>;

struct RunTab {
    automatic: Option<Rc<automation::Schedule>>,
    xcode_session: Option<ide_core::DebugSessionId>,
    xcresult: Option<xcresult::Bundle>,
    flutter: Option<std::sync::Arc<parking_lot::Mutex<crate::lang::mobile::flutter::Machine>>>,
    /// The device a Flutter run went to.
    device: Option<String>,
    view: Entity<TermView>,
    id: Rc<Cell<Option<RunId>>>,
    config: RunConfig,
    serial: usize,
    exit: Option<Option<i32>>,
    stopping: bool,
    /// Stop clicks before the host gave the id: the first interrupts, a second kills.
    stops: u8,
    started: std::time::SystemTime,
    tests: Option<(testtree::Feed, Entity<TestPanel>, Subscription)>,
    cargo_rerun: Option<Rc<CargoRerun>>,
    /// Removed with the process's end.
    rundir: Option<runtypes::RunDir>,
    doctest_output: Option<Sink>,
    /// Takes the process's output; bound again to the process after a reconnect.
    output: OutputSlot,
    first_failure: Option<i32>,
    sanitizers: (sanitizers::Feed, Entity<SanitizerPanel>, Subscription),
    /// The Sanitizers view is shown instead of the console.
    show_sanitizers: bool,
    console: Console,
    /// The Unity Editor does the work of this tab: there is no process.
    unity: Option<unity::Tab>,
}

impl RunTab {
    /// Whether a start of `config` on `device` would be this run again.
    fn is_instance(&self, config: &RunConfig, device: Option<&str>) -> bool {
        self.config.id == config.id && (config.kind != "flutter" || self.device.as_deref() == device)
    }
}

/// Called when a before launch step or a launch is over: whether it succeeded.
pub type Done = Box<dyn FnOnce(&mut Run, bool, &mut Context<Run>)>;

/// How a run started with [`Run::start_then`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
    /// Stop was pressed.
    pub stopped: bool,
}
/// Called once the process started, or with why it did not (an MCP client waits for that answer).
pub type Started = Box<dyn FnOnce(&mut Run, Result<(), String>, &mut Context<Run>)>;

pub type StopAndroidRun = Box<dyn FnOnce(&mut App)>;

/// One launch, whichever tab shows it: the process of a debug session that the build tool started.
#[derive(Clone)]
pub struct Launch {
    run: WeakEntity<Run>,
    serial: Rc<Cell<Option<usize>>>,
}

impl Launch {
    fn tab(&self, cx: &App) -> Option<(usize, bool)> {
        let serial = self.serial.get()?;
        let run = self.run.upgrade()?;
        let tabs = &run.read(cx).tabs;
        tabs.iter().position(|t| t.serial == serial && t.exit.is_none()).map(|i| (i, tabs[i].stopping))
    }

    pub fn run(&self) -> Option<Entity<Run>> {
        self.run.upgrade()
    }

    pub fn is_running(&self, cx: &App) -> bool {
        self.tab(cx).is_some()
    }

    /// Stop was asked and the process has not exited.
    pub fn is_stopping(&self, cx: &App) -> bool {
        self.tab(cx).is_some_and(|(_, stopping)| stopping)
    }

    /// Asks the process to end, once: a second Stop would kill it.
    pub fn stop(&self, cx: &mut App) {
        if let Some((tab, false)) = self.tab(cx) {
            self.run.update(cx, |run, cx| run.stop(tab, cx)).ok();
        }
    }

    /// Stop pressed again: kills a process that is shutting down.
    pub fn stop_again(&self, cx: &mut App) {
        if let Some((tab, _)) = self.tab(cx) {
            self.run.update(cx, |run, cx| run.stop(tab, cx)).ok();
        }
    }
}

enum OutputWatch {
    Jvm(futures::channel::mpsc::UnboundedSender<u16>, crate::lang::jvm::jvmagent::PortWatch),
    Xcode(xcode_debug::Watch),
    Delve(Box<crate::lang::go::godebugtarget::Watch>),
    /// A debug run of .NET tests: its listener gets the process id of each test host.
    Dotnet(futures::channel::mpsc::UnboundedSender<u32>, crate::lang::dotnet::dotnettests::HostWatch),
}

type AfterSteps = Box<dyn FnOnce(&mut Run, RunConfig, &mut Context<Run>)>;

type CoverageReport = Rc<std::cell::RefCell<Option<ide_coverage::CoverageReportSpec>>>;

/// What a start carries along: the configurations already launching (a cycle is refused) and who waits for the exit.
#[derive(Default)]
struct Job {
    automatic: Option<Rc<automation::Schedule>>,
    chain: Vec<String>,
    /// Add the snapshot write flag only to this process, never to the tab's normal rerun.
    update_snapshots: bool,
    cargo_rerun: Option<Rc<CargoRerun>>,
    done: Option<Done>,
    /// A before launch step: it runs whatever else runs.
    step: bool,
    /// The JVM debug ports or simulator pid announced on the console.
    watch: Option<OutputWatch>,
    /// Android Debug or a Go debug on a run target owns exactly this launch, even if another run later reuses its tab.
    android_serial: Option<Rc<Cell<Option<usize>>>>,
    /// The steps end in a debug session of the configuration, not a run.
    debug: bool,
    /// What the steps end in, instead of a run.
    then: Option<AfterSteps>,
    started: Option<Started>,
    /// Started by the IDE itself (a CMake project's first configure): its tab does not take over the tool window.
    quiet: bool,
    /// The snippets of [`Run::send_to_console`] that belong to this launch.
    console: Option<Rc<RefCell<Pending>>>,
    /// The folder a Rust Single File launch compiles into: it goes with the launch to its tab or debug session.
    rundir: Option<runtypes::RunDir>,
    /// The configuration has the options that the project's machine gives a Cargo run.
    has_cargo_options: bool,
    /// The plugin's device this launch runs on, once it is ready.
    device: Option<devices::Chosen>,
    /// Run with Coverage of a JVM application: gets the report its agent writes, planned on the resolved launch.
    coverage: Option<CoverageReport>,
}

impl Job {
    fn finish(mut self, run: &mut Run, ok: bool, cx: &mut Context<Run>) {
        if let Some(started) = self.started.take() {
            started(run, if ok { Ok(()) } else { Err("The run did not start".to_owned()) }, cx);
        }
        if let Some(done) = self.done {
            done(run, ok, cx);
        }
    }

    /// The launch was refused before a process started, for `why`.
    fn fail(mut self, run: &mut Run, why: String, cx: &mut Context<Run>) {
        if let Some(started) = self.started.take() {
            started(run, Err(why), cx);
        }
        self.finish(run, false, cx);
    }
}

/// The serial of the only online device, else why there is no way to choose one.
/// Adds detected configurations to the host's list: not one a saved configuration of the same id stands in for, nor
/// one the user deleted (`hidden`).
pub fn add_detected(configs: &mut Vec<RunConfig>, detected: Vec<RunConfig>, hidden: &[String]) {
    for config in detected {
        if !hidden.contains(&config.id) && !configs.iter().any(|c| c.id == config.id) {
            configs.push(config);
        }
    }
}

fn single_device(found: Result<Vec<ide_android::AndroidDevice>, String>) -> Result<String, String> {
    let online: Vec<String> = found?.into_iter().filter(|d| d.is_online()).map(|d| d.serial).collect();
    match online.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err("No Android device is connected. Connect one, or choose it in Logcat or the Device field.".into()),
        _ => Err("More than one Android device is connected: choose one in Logcat or the Device field.".into()),
    }
}

pub struct Run {
    flutter: flutter::Devices,
    devices: devices::PluginDevices,
    /// The configurations whose device is being prepared.
    devices_preparing: std::collections::HashSet<String>,
    ios: xcode::Destinations,
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    configs: Vec<RunConfig>,
    /// The Gradle projects with a Kotlin Multiplatform model (see `kotlinnative`).
    kotlin: Vec<ide_build::GradleModel>,
    /// The Gradle builds with Android modules, and those modules with their selected variants.
    android_builds: Vec<ide_build::GradleModel>,
    android_modules: Vec<ide_build::android::AndroidModule>,
    /// Bumped by each load or set of `kotlin`: an older load that finishes last is dropped.
    kotlin_serial: u64,
    selected: Option<String>,
    message: Option<String>,
    /// A detection has finished for the current project.
    loaded: bool,
    tabs: Vec<RunTab>,
    active: usize,
    serial: usize,
    /// Exits that arrived before `run_start` returned the id.
    early: Vec<(RunId, Option<i32>)>,
    restarting: Vec<(RunConfig, Job)>,
    /// The launch a console's snippets wait for while it has no tab, by configuration id: it lives as long as the launch.
    pending: Vec<(String, std::rc::Weak<RefCell<Pending>>)>,
    /// Waiting for the exit of the tab with this serial.
    after: Vec<(usize, Done)>,
    /// Who waits for the start of a launch, by its serial.
    reporting: Vec<(usize, Started)>,
    /// Documents a launch saves first, with the automatic reruns of the launched configuration: that save reruns
    /// the other automatic tabs, not the one the launch runs anyway.
    launch_saves: std::collections::HashMap<ide_core::DocId, Vec<Rc<automation::Schedule>>>,
    key: Option<(PathBuf, bool)>,
    templates: Vec<RunConfig>,
    soft_wrap: bool,
    trace_at: Option<usize>,
    window: Rc<Cell<Option<AnyWindowHandle>>>,
    find: Option<(Entity<FindBar>, Subscription)>,
    find_open: bool,
    more_at: Option<Point<Pixels>>,
    /// Where the console's context menu is open.
    console_at: Option<Point<Pixels>>,
    /// Bumped by each `schedule_reload`; only the last one of a burst reloads.
    reload_serial: u64,
    /// The last reload asked of the host; an older answer is dropped.
    reload_request: u64,
    cmake_serial: u64,
    /// When a CMake configure last ended: the files it wrote do not configure again.
    configure_ended: Option<std::time::Instant>,
    /// The content of the CMake project files at their last change (`None`: removed), which tells an edit made while a
    /// configure runs from a file that each configure writes again.
    cmake_files: std::collections::HashMap<PathBuf, Option<u64>>,
    /// The configures since the last change that no configure can have made.
    cmake_follow_ups: u8,
    /// A project file was edited while a configure ran: the next one is a follow-up, or still due after the last.
    cmake_edited: bool,
    /// The configures that ran by themselves (`cmake::NEEDS_CONFIGURE`), so a failed one is not repeated.
    configured: std::collections::HashSet<String>,
    /// The compilation database clangd reads (the active CMake profile's build directory).
    clangd_db: cmake::Database,
    /// How many times this window's clangd was started again for another database.
    clangd_restarts: usize,
    /// The CMake profiles and toolchains the configurations were detected with ([`Self::cmake_settings`]).
    cmake_settings: Option<String>,
    /// The next reload configures every CMake project of the active profile again.
    reconfigure: bool,
    _events: Subscription,
    /// How the process whose waiter is being called ended.
    last_exit: Option<Exit>,
}

impl EventEmitter<()> for Run {}

/// A run of .NET tests ended and its results are in `feed` (none, when it wrote no report).
pub struct TestsEnded {
    pub config: RunConfig,
    pub feed: testtree::Feed,
}

impl EventEmitter<TestsEnded> for Run {}

/// A setting the listed configurations are resolved with; `settings.toml` is the file edited by hand.
fn toolchain_setting(key: &str) -> bool {
    let under = |root: &str| key == root || key.strip_prefix(root).is_some_and(|rest| rest.starts_with('.'));
    key.is_empty()
        || key == "settings.toml"
        || ["languages", "cmake", "toolchains", "projectStructure.linkedProjects"].into_iter().any(under)
}

impl Run {
    pub fn new(workspace: WeakEntity<Workspace>, backend: Backend, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::FlutterDevices { list }) if matches!(this.key, Some((_, true))) => {
                this.flutter.update(list.clone());
                cx.notify();
            }
            BackendEvent::Saved { doc, result } => {
                let launched = this.launch_saves.remove(doc).unwrap_or_default();
                if result.is_ok() {
                    this.schedule_tests(&launched, cx);
                }
            }
            BackendEvent::Ide(IdeEvent::RunExited { run, code }) => this.exited(*run, *code, cx),
            // A Gradle sync reads the Android modules and their variants.
            BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. }) => this.schedule_reload(cx),
            // Changed CMake profiles or toolchains configure again; the listed configurations carry the selected
            // toolchains (interpreter, JDK, Maven home).
            BackendEvent::Ide(IdeEvent::SettingsChanged { key }) => {
                if key.starts_with("languages.swift") && this.has_xcode() {
                    this.load_ios(cx);
                }
                if key == LOCAL_CONFIGS {
                    this.schedule_reload(cx);
                }
                if !this.cmake_settings_changed(cx) && toolchain_setting(key) {
                    this.reload(cx);
                }
            }
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
                let changed = || created.iter().chain(modified).chain(removed);
                if this.has_xcode() {
                    this.xcode_files(created, removed, cx);
                    if changed().any(|p| p.file_name().is_some_and(|n| n == "Podfile" || n == "Podfile.lock")) {
                        this.check_pods(cx);
                    }
                }
                let root = this.key.as_ref().map(|k| k.0.as_path());
                if changed().any(|p| is_config_file(p) || is_node_workspace_file(p))
                    || created.iter().chain(removed).any(|p| is_cargo_target(p))
                    || root.is_some_and(|root| removes_package(root, &this.configs, removed))
                {
                    this.schedule_reload(cx);
                } else {
                    // A folder moved in (macOS reports only the directory) may hold packages; looked up off the UI thread.
                    let made: Vec<PathBuf> = created
                        .iter()
                        .map(|p| p.0.clone())
                        .filter(|p| p.extension().is_none() && !p.components().any(|c| c.as_os_str() == "node_modules"))
                        .collect();
                    if !made.is_empty() {
                        cx.spawn(async move |this, cx| {
                            let found = cx.background_executor().spawn(async move { holds_package(&made) }).await;
                            if found {
                                this.update(cx, |this, cx| this.schedule_reload(cx)).ok();
                            }
                        })
                        .detach();
                    }
                }
                let dirs = this.cmake_build_dirs();
                let changed: Vec<PathBuf> = match dirs.is_empty() {
                    true => Vec::new(),
                    false => changed().filter(|p| cmake::is_project_file(p, &dirs)).map(|p| p.0.clone()).collect(),
                };
                if !changed.is_empty() {
                    this.cmake_files_changed(changed, cx);
                }
            }
            _ => {}
        });
        let wrap = backend.call(cx, |host, _| async move { Ok(host.global_settings.effective().console.soft_wrap) });
        cx.spawn(async move |this, cx| {
            if let Ok(on) = wrap.await {
                this.update(cx, |this, cx| {
                    this.soft_wrap = on;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        Self {
            workspace,
            backend,
            configs: Vec::new(),
            kotlin: Vec::new(),
            android_builds: Vec::new(),
            android_modules: Vec::new(),
            kotlin_serial: 0,
            flutter: Default::default(),
            devices: Default::default(),
            devices_preparing: Default::default(),
            ios: Default::default(),
            selected: None,
            message: None,
            loaded: false,
            tabs: Vec::new(),
            active: 0,
            serial: 0,
            early: Vec::new(),
            restarting: Vec::new(),
            pending: Vec::new(),
            after: Vec::new(),
            reporting: Vec::new(),
            launch_saves: Default::default(),
            key: None,
            templates: Vec::new(),
            soft_wrap: false,
            trace_at: None,
            last_exit: None,
            window: Rc::new(Cell::new(None)),
            find: None,
            find_open: false,
            more_at: None,
            console_at: None,
            reload_serial: 0,
            reload_request: 0,
            cmake_serial: 0,
            configure_ended: None,
            cmake_files: Default::default(),
            cmake_follow_ups: 0,
            cmake_edited: false,
            configured: Default::default(),
            clangd_db: cmake::Database::default(),
            clangd_restarts: 0,
            cmake_settings: None,
            reconfigure: false,
            _events: events,
        }
    }

    pub fn soft_wrap(&self) -> bool {
        self.soft_wrap
    }

    pub fn find_query(&self, cx: &App) -> Option<String> {
        self.find.as_ref().map(|(bar, _)| bar.read(cx).query(cx))
    }

    pub fn find_open(&self) -> bool {
        self.find_open
    }

    pub fn tab_name(&self, tab: usize) -> Option<&str> {
        self.tabs.get(tab).map(|t| t.config.name.as_str())
    }

    pub fn active_tab(&self) -> usize {
        self.active
    }

    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let active_serial = self.tabs.get(self.active).map(|t| t.serial);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self.tabs.iter().position(|t| Some(t.serial) == active_serial).unwrap_or(0);
        cx.notify();
    }

    /// Erases the output of a tab (the process goes on).
    pub fn clear(&mut self, tab: usize, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get(tab) {
            t.view.update(cx, |v, cx| v.clear(cx));
        }
    }

    /// Console lines of the active tab that hold a file place (a stack frame, a compiler message), with their links.
    fn trace_lines(&self, cx: &App) -> Vec<Link> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let text = tab.view.read(cx).text();
        text.lines().filter_map(|l| links::find_links(l).into_iter().find(|k| matches!(k, Link::File { .. }))).collect()
    }

    /// Up (`-1`) or down (`1`) the stack trace: opens the previous or next place printed in the console.
    pub fn step_trace(&mut self, dir: i32, cx: &mut Context<Self>) {
        let found = self.trace_lines(cx);
        if found.is_empty() {
            return;
        }
        let last = found.len() - 1;
        let at = match (self.trace_at, dir) {
            (None, d) if d < 0 => last,
            (None, _) => 0,
            (Some(i), d) if d < 0 => i.saturating_sub(1),
            (Some(i), _) => (i + 1).min(last),
        };
        self.trace_at = Some(at);
        let cwd = self.tabs.get(self.active).and_then(|t| t.config.cwd.clone()).map(|p| p.0);
        open_link(found[at].clone(), &self.workspace, self.window.get(), &self.backend, cwd, cx);
    }

    pub fn trace_position(&self) -> Option<usize> {
        self.trace_at
    }

    /// Launches the configurations of the tests picked in a run's tree, the way the picked menu row says.
    fn launch_tests(&mut self, how: testtree::Launch, runs: Vec<RunConfig>, cx: &mut Context<Self>) {
        use testtree::Launch;
        if how == Launch::Run {
            let nextest = crate::exec::targets::nextest(&self.backend.host, &self.backend.window);
            let runs = runs.into_iter().map(|c| crate::exec::targets::with_rust_test_runner(c, nextest));
            return self.start_in_turn(runs.collect(), 1, false, cx);
        }
        let Some(config) = runs.into_iter().next() else { return };
        let workspace = self.workspace.clone();
        cx.defer(move |cx| {
            workspace
                .update(cx, |w, cx| match how {
                    Launch::Run => {}
                    Launch::Debug => w.debug_config(config, cx),
                    Launch::Coverage => crate::exec::coverage::run(w, config, cx),
                    Launch::Profile => crate::exec::profiler::run(w, config, ide_profiler::ProfileMode::Cpu, cx),
                })
                .ok();
        });
    }

    /// Starts the active tab's configuration again under the debugger.
    pub fn debug_active(&mut self, cx: &mut Context<Self>) {
        let ran = self.tabs.get(self.active).filter(|_| self.active_ran());
        let Some(config) = ran.map(|t| t.config.clone()) else { return };
        if let Ok(debugger) = self.workspace.read_with(cx, |w, _| w.debugger().clone()) {
            // A Rust Single File launch compiles into a folder of its own: the debug session compiles afresh.
            if config.kind == "rustc" {
                return cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
            }
            cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_after_steps(config, None, cx)));
        }
    }

    pub fn toggle_find(&mut self, cx: &mut Context<Self>) {
        self.find_open = !self.find_open;
        if !self.find_open
            && let Some((bar, _)) = self.find.take()
        {
            bar.update(cx, |b, cx| b.release(cx));
        }
        cx.notify();
    }

    pub fn scroll_to_end(&mut self, tab: usize, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get(tab) {
            t.view.update(cx, |v, cx| v.scroll_to_end(cx));
        }
    }

    /// The soft wrap toggle is one setting for every tab.
    pub fn set_soft_wrap(&mut self, on: bool, cx: &mut Context<Self>) {
        self.soft_wrap = on;
        self.backend.save_setting(ide_workspace::SettingsScope::Global, "console.softWrap", on, cx);
        cx.notify();
    }

    /// The configuration the picker shows; the debugger starts from it too.
    pub fn selected_config(&self) -> Option<&RunConfig> {
        let id = self.selected.as_ref()?;
        self.configs.iter().find(|c| &c.id == id)
    }

    pub fn configs(&self) -> &[RunConfig] {
        &self.configs
    }

    pub fn kotlin(&self) -> &[ide_build::GradleModel] {
        &self.kotlin
    }

    pub fn root(&self) -> Option<&Path> {
        self.key.as_ref().map(|k| k.0.as_path())
    }

    /// Takes the Kotlin Multiplatform projects of a Gradle model (a finished sync brings new executables).
    pub fn set_kotlin(&mut self, models: &[ide_build::GradleModel], cx: &mut Context<Self>) {
        self.kotlin_serial += 1;
        self.kotlin = crate::lang::jvm::kotlin::kotlinnative::only_kotlin(models);
        self.android_builds = models.iter().filter(|m| m.projects.iter().any(|p| p.android)).cloned().collect();
        cx.notify();
    }

    fn load_kotlin(&mut self, cx: &mut Context<Self>) {
        self.kotlin_serial += 1;
        let serial = self.kotlin_serial;
        let task = self.backend.call_trusted(cx, |host, w| async move { ops::build::build_model(&host, &w).await });
        let asked = self.key.clone();
        cx.spawn(async move |this, cx| {
            let Ok(model) = task.await else { return };
            this.update(cx, |this, cx| {
                if this.key == asked && this.kotlin_serial == serial {
                    this.set_kotlin(&model.gradle, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The configuration of the list that runs the same thing as `config` (a gutter or context run of a detected
    /// `package.json` script), so its runs share the detected one's name, test settings and tab.
    pub fn same_as_listed(&self, config: &RunConfig) -> Option<RunConfig> {
        let cwd = |c: &RunConfig| c.cwd.as_ref().map(|d| d.0.clone()).unwrap_or_default();
        self.configs
            .iter()
            .find(|c| c.kind == config.kind && c.args == config.args && cwd(c) == cwd(config) && c.id == config.id)
            .cloned()
    }

    /// How the last run of configuration `id` ended: passed with exit code 0, else failed; `None` while it runs.
    pub fn config_state(&self, id: &str) -> Option<testtree::Status> {
        let tab = self.tabs.iter().filter(|t| t.config.id == id).max_by_key(|t| t.serial)?;
        match tab.exit? {
            Some(0) => Some(testtree::Status::Passed),
            _ => Some(testtree::Status::Failed),
        }
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Whether the list is, or is about to be, that of a trusted project.
    pub fn lists_trusted(&self) -> bool {
        self.key.as_ref().is_some_and(|k| k.1)
    }

    pub fn loaded(&self) -> bool {
        self.loaded
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn tests(&self, tab: usize) -> Option<&Entity<TestPanel>> {
        self.tabs.get(tab).and_then(|t| t.tests.as_ref()).map(|t| &t.1)
    }

    /// The sanitizer reports of the tab's run.
    pub fn sanitizers(&self, tab: usize) -> Option<&Entity<SanitizerPanel>> {
        self.tabs.get(tab).map(|t| &t.sanitizers.1)
    }

    pub fn shows_sanitizers(&self, tab: usize) -> bool {
        self.tabs.get(tab).is_some_and(|t| t.show_sanitizers)
    }

    /// Shows the tab's Sanitizers view, or its console.
    pub fn show_sanitizers(&mut self, tab: usize, show: bool, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get_mut(tab) {
            t.show_sanitizers = show;
            cx.notify();
        }
    }

    /// The last test result of the gutter target at `path` (module path of a Rust test), over every test run.
    pub fn test_state(&self, path: &[String], cx: &App) -> Option<testtree::Status> {
        self.test_state_in(path, None, cx)
    }

    /// The last result of the gutter target `path`; `python` is its Python file (project-relative), whose name
    /// the results must have too.
    pub fn test_state_in(&self, path: &[String], python: Option<&str>, cx: &App) -> Option<testtree::Status> {
        self.result_state(cx, |_, panel| match python {
            Some(file) => panel.state_where(|p| crate::lang::py::python::result_of_target(p, file, path)),
            None => panel.state_of(path),
        })
    }

    /// The last result of the Minitest tests of `file` that `names` matches.
    pub fn minitest_state(&self, names: &regex::Regex, file: &Path, cx: &App) -> Option<testtree::Status> {
        self.result_state(cx, |_, panel| panel.minitest_state(names, file))
    }

    /// The last result of the tests `covers` accepts, over every test run.
    pub fn test_state_of(&self, covers: impl Fn(&[String]) -> bool, cx: &App) -> Option<testtree::Status> {
        self.result_state(cx, |_, panel| panel.state_where(&covers))
    }

    pub fn swift_test_state(
        &self,
        module: &str,
        target: &crate::exec::targets::Target,
        cx: &App,
    ) -> Option<testtree::Status> {
        self.result_state(cx, |config, panel| {
            if !crate::lang::native::swifttest::is_test_run(config) && config.kind != "xcode-test" {
                return None;
            }
            panel.state_where(|p| crate::lang::native::swift::result_of_target(p, module, target))
        })
    }

    fn result_state(
        &self,
        cx: &App,
        lookup: impl Fn(&RunConfig, &TestPanel) -> Option<testtree::Status>,
    ) -> Option<testtree::Status> {
        let mut state = None;
        for tab in &self.tabs {
            // Results of another run, maybe of another version of the code, are no state of the tests here.
            let Some((_, panel, _)) = tab.tests.as_ref().filter(|_| !testtree::imported(&tab.config)) else {
                continue;
            };
            match lookup(&tab.config, panel.read(cx)) {
                Some(testtree::Status::Failed) => return Some(testtree::Status::Failed),
                Some(s) => state = Some(s),
                None => {}
            }
        }
        state
    }

    /// The configuration that tab `tab` runs.
    pub fn tab_config(&self, tab: usize) -> Option<&RunConfig> {
        self.tabs.get(tab).map(|t| &t.config)
    }

    pub fn view(&self, tab: usize) -> Option<&Entity<TermView>> {
        self.tabs.get(tab).map(|t| &t.view)
    }

    pub fn exit_code(&self, tab: usize) -> Option<Option<i32>> {
        self.tabs.get(tab).and_then(|t| t.exit)
    }

    /// How many processes this window launched (each tab's run and every restart count).
    pub fn launches(&self) -> usize {
        self.serial
    }

    /// The active tab's run while it is a running .NET program, and its name.
    pub fn dotnet_running(&self) -> Option<(RunId, String)> {
        let t = self
            .tabs
            .get(self.active)
            .filter(|t| t.exit.is_none() && crate::lang::dotnet::dotnetdiag::supports(&t.config))?;
        Some((t.id.get()?, t.config.name.clone()))
    }

    pub fn run_id(&self, tab: usize) -> Option<RunId> {
        self.tabs.get(tab).and_then(|t| t.id.get())
    }

    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.configs.iter().any(|c| c.id == id) {
            self.selected = Some(id.to_owned());
            cx.emit(());
            cx.notify();
        }
    }

    pub fn is_running(&self, config_id: &str) -> bool {
        self.tabs.iter().any(|t| t.config.id == config_id && t.exit.is_none())
    }

    /// Whether `config` runs where a start of it would go now: Flutter runs of one configuration are told apart by
    /// their device, so it can run on several at once.
    pub fn runs_here(&self, config: &RunConfig) -> bool {
        let device = self.device_of(config);
        self.tabs.iter().any(|t| t.exit.is_none() && t.is_instance(config, device.as_deref()))
    }

    /// The process is asked to start and has no id yet.
    pub fn is_starting(&self, config_id: &str) -> bool {
        self.tabs.iter().any(|t| t.config.id == config_id && t.exit.is_none() && t.id.get().is_none())
    }

    /// The name of `config`, with its module when another configuration has that name.
    pub fn label_of(&self, config: &RunConfig) -> String {
        chooser::label(config, &self.configs)
    }

    /// Stop was asked and the process has not exited: the next stop kills it.
    pub fn is_stopping(&self, config_id: &str) -> bool {
        self.tabs.iter().any(|t| t.config.id == config_id && t.exit.is_none() && t.stopping)
    }

    /// Selects the tab `step` places after the shown one, wrapping; `false` with fewer than two tabs.
    pub fn cycle_tab(&mut self, step: isize, cx: &mut Context<Self>) -> bool {
        if self.tabs.len() < 2 {
            return false;
        }
        self.active = (self.active as isize + step).rem_euclid(self.tabs.len() as isize) as usize;
        cx.notify();
        true
    }

    /// The running tab of `config_id`, made the active one.
    pub fn show_running(&mut self, config_id: &str, cx: &mut Context<Self>) -> bool {
        let Some(i) = self.tabs.iter().rposition(|t| t.config.id == config_id && t.exit.is_none()) else {
            return false;
        };
        self.active = i;
        cx.notify();
        true
    }

    /// The running tab of `config_id` once its process has started and printed something (a console's prompt). A
    /// console answers a first Stop's interrupt with a new prompt, so it stays ready.
    pub fn ready_tab(&self, config_id: &str, cx: &App) -> Option<usize> {
        let i = self.live_tab(config_id)?;
        let tab = &self.tabs[i];
        (tab.id.get().is_some() && !tab.view.read(cx).text().trim().is_empty()).then_some(i)
    }

    /// [`Self::ready_tab`] once the process has turned bracketed paste on, which a line editor does when its
    /// prompt is up.
    pub fn paste_ready_tab(&self, config_id: &str, cx: &App) -> Option<usize> {
        let i = self.live_tab(config_id).filter(|&i| self.tabs[i].view.read(cx).bracketed_paste())?;
        self.ready_tab(config_id, cx).filter(|&ready| ready == i)
    }

    fn live_tab(&self, config_id: &str) -> Option<usize> {
        self.tabs.iter().rposition(|t| {
            t.config.id == config_id && t.exit.is_none() && (!t.stopping || t.config.extras.emulate_terminal)
        })
    }

    /// Types `text` into the process of `tab`.
    pub fn send_input(&mut self, tab: usize, text: String, cx: &mut Context<Self>) {
        let Some(view) = self.tabs.get(tab).filter(|t| t.exit.is_none()).map(|t| t.view.clone()) else { return };
        view.update(cx, |v, cx| v.input(text, cx));
    }

    /// Kills the running instances of `config` and starts it again, without asking: a console answers the
    /// interrupt of a first Stop with a new prompt, the second Stop kills.
    pub fn kill_and_restart(&mut self, config: RunConfig, cx: &mut Context<Self>) {
        for i in 0..self.tabs.len() {
            if self.tabs[i].config.id == config.id && self.tabs[i].exit.is_none() {
                self.stop(i, cx);
                self.stop(i, cx);
            }
        }
        self.rerun(config, cx);
    }

    /// A Rust Single File rerun compiles into a new folder first, beside the program that is stopping.
    fn rerun(&mut self, config: RunConfig, cx: &mut Context<Self>) {
        if config.kind != "rustc" {
            return self.restart(config, Job::default(), cx);
        }
        for i in 0..self.tabs.len() {
            if self.tabs[i].config.id == config.id && !self.tabs[i].stopping {
                self.stop(i, cx);
            }
        }
        self.start_job(config, Job { step: true, ..Job::default() }, cx);
    }

    /// Stops the running instances of the selected configuration and starts it again, without asking.
    pub fn rerun_selected(&mut self, cx: &mut Context<Self>) {
        match self.selected_config().cloned() {
            Some(config) => self.rerun(config, cx),
            None => self.run_selected(cx),
        }
    }

    fn trusted(&self, cx: &App) -> bool {
        self.workspace.read_with(cx, |w, _| w.project().is_some_and(|p| p.trusted)).unwrap_or(false)
    }

    fn tell(&self, text: String, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            workspace.update(cx, |w, cx| w.notify(crate::ui::prompt::Level::Error, text, cx)).ok();
        })
        .detach();
    }

    /// Warns once that the snippets of a console that ended, was stopped or closed were not run.
    fn tell_dropped(workspace: &WeakEntity<Workspace>, dropped: Console, cx: &mut Context<Self>) {
        if !dropped.queue.is_empty() {
            let workspace = workspace.clone();
            cx.spawn(async move |_, cx| {
                workspace.update(cx, |w, cx| w.notify(crate::ui::prompt::Level::Warning, CONSOLE_ENDED, cx)).ok();
            })
            .detach();
        }
    }

    /// Queues `code` for the console of `config` and starts the console when it is not running: the code belongs to
    /// the run of this tab, or to the launch this call starts, and goes with it.
    pub fn send_to_console(&mut self, config: RunConfig, code: String, paste: bool, cx: &mut Context<Self>) {
        if let Some(i) = self.tabs.iter().rposition(|t| t.config.id == config.id && t.exit.is_none()) {
            self.active = i;
            let console = &mut self.tabs[i].console;
            console.paste = paste;
            console.queue.push_back(code);
            self.wait_for_console(i, cx);
            cx.notify();
            return;
        }
        self.pending.retain(|p| p.1.strong_count() > 0);
        if let Some(waiting) = self.pending.iter().find(|p| p.0 == config.id).and_then(|p| p.1.upgrade()) {
            waiting.borrow_mut().queue.push_back(code);
            return;
        }
        let (gone, told) = futures::channel::oneshot::channel();
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            if told.await.is_ok() {
                workspace.update(cx, |w, cx| w.notify(crate::ui::prompt::Level::Warning, CONSOLE_ENDED, cx)).ok();
            }
        })
        .detach();
        let pending = Rc::new(RefCell::new(Pending { queue: [code].into(), paste, silent: false, gone: Some(gone) }));
        self.pending.push((config.id.clone(), Rc::downgrade(&pending)));
        let refused = Rc::downgrade(&pending);
        let done: Done = Box::new(move |_, ok, _| {
            if let Some(pending) = refused.upgrade().filter(|_| !ok) {
                pending.borrow_mut().silent = true;
            }
        });
        self.start_job(config, Job { done: Some(done), console: Some(pending), ..Job::default() }, cx);
    }

    fn wait_for_console(&mut self, tab: usize, cx: &mut Context<Self>) {
        let t = &mut self.tabs[tab];
        if t.console.waiter.is_some() || t.console.queue.is_empty() {
            return;
        }
        let serial = t.serial;
        t.console.waiter = Some(cx.spawn(async move |this, cx| {
            while this.update(cx, |this, cx| this.console_step(serial, cx)).unwrap_or(false) {
                cx.background_executor().timer(CONSOLE_POLL).await;
            }
        }));
    }

    /// Sends the next waiting snippet when the console is ready for it; whether there are more to wait for.
    fn console_step(&mut self, serial: usize, cx: &mut Context<Self>) -> bool {
        let Some(i) = self.tabs.iter().position(|t| t.serial == serial && t.exit.is_none()) else { return false };
        let (id, paste) = (self.tabs[i].config.id.clone(), self.tabs[i].console.paste);
        let on = self.tabs[i].view.read(cx).bracketed_paste();
        let ready = if paste { on.then(|| self.paste_ready_tab(&id, cx)).flatten() } else { self.ready_tab(&id, cx) }
            == Some(i);
        let console = &mut self.tabs[i].console;
        console.off_seen |= console.sent.is_some() && !on;
        let settled = console.sent.is_none_or(|at| console.off_seen || at.elapsed() >= PASTE_SETTLE);
        if ready && (settled || !paste) {
            let batch: Vec<String> =
                if paste { console.queue.pop_front().into_iter().collect() } else { console.queue.drain(..).collect() };
            console.sent = Some(std::time::Instant::now());
            console.off_seen = false;
            for code in batch {
                self.send_input(i, code, cx);
            }
        }
        let console = &mut self.tabs[i].console;
        if console.queue.is_empty() {
            if let Some(waiter) = console.waiter.take() {
                waiter.detach();
            }
            return false;
        }
        true
    }

    /// Reloads the list when the project or its trust changed.
    pub fn sync(&mut self, cx: &mut Context<Self>) {
        let key = self.workspace.read_with(cx, |w, _| w.project().map(|p| (p.root.clone(), p.trusted))).ok().flatten();
        if key == self.key {
            return;
        }
        let project_changed = self.key.as_ref().map(|k| &k.0) != key.as_ref().map(|k| &k.0);
        self.key = key;
        // The empty list of a restricted project is not that of the project just trusted.
        self.loaded = false;
        self.reset_devices();
        self.load_device_providers(cx);
        self.reset_ios(cx);
        if project_changed {
            self.clangd_db = cmake::Database::default();
            self.configs.clear();
            self.kotlin.clear();
            self.android_builds.clear();
            self.android_modules.clear();
            self.templates.clear();
            self.selected = None;
            for pending in self.pending.drain(..).filter_map(|p| p.1.upgrade()) {
                pending.borrow_mut().queue.clear();
            }
            while !self.tabs.is_empty() {
                self.close_tab(0, cx);
            }
        }
        self.reload(cx);
        self.offer_idea_import(cx);
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.reload_request += 1;
        let request = self.reload_request;
        if !self.trusted(cx) {
            self.configs.clear();
            self.kotlin.clear();
            self.android_builds.clear();
            self.android_modules.clear();
            self.kotlin_serial += 1;
            self.selected = None;
            self.message = self.key.is_some().then(|| RESTRICTED.to_owned());
            self.loaded = true;
            cx.emit(());
            cx.notify();
            return;
        }
        self.message = None;
        self.load_kotlin(cx);
        self.cmake_settings = self.cmake_settings();
        let task = self.backend.call_trusted(cx, |host, w| async move { ops::run::run_configs(&host, &w).await });
        let root = self.key.as_ref().map(|k| k.0.clone());
        // The host leaves out the detected configurations the user deleted; Android and Unity ones are detected here.
        let synced = self.backend.call(cx, |host, w| async move { ops::build::android_modules(&host, &w).await });
        let more = cx.background_spawn(async move {
            let synced = synced.await.unwrap_or_default();
            let (more, hidden) = root
                .map(|r| {
                    let hidden = ide_run::load_suppressed_config_ids(&r).unwrap_or_default();
                    ([crate::lang::mobile::android::run_configs(&r, &synced), unity::run_configs(&r)].concat(), hidden)
                })
                .unwrap_or_default();
            (more, hidden, synced)
        });
        let asked = self.key.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let more = more.await;
            this.update(cx, |this, cx| {
                if this.key != asked || this.reload_request != request {
                    return;
                }
                match result {
                    Ok(mut configs) => {
                        let (more, hidden, synced) = more;
                        this.set_android(more.iter().any(|c| c.kind == "android"), &synced, cx);
                        configs.retain(xcode::visible);
                        add_detected(&mut configs, more, &hidden);
                        let keep = this.selected.clone().filter(|id| configs.iter().any(|c| &c.id == id));
                        this.selected = keep.or_else(|| configs.first().map(|c| c.id.clone()));
                        let database = cmake::Database::of(&configs);
                        if this.clangd_db.restarts_clangd(&database) {
                            this.restart_clangd(cx);
                        }
                        this.clangd_db = database;
                        this.configs = configs;
                        if this.flutter.list.status == ide_core::event::FlutterDaemonStatus::Stopped {
                            this.load_devices(false, cx);
                        }
                        if std::mem::take(&mut this.reconfigure) {
                            this.configure_all_cmake_projects(cx);
                        } else {
                            this.configure_cmake_projects(cx);
                        }
                    }
                    Err(e) => this.message = Some(e.message),
                }
                this.load_templates(cx);
                this.loaded = true;
                cx.emit(());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reloads the list shortly, once for a burst of calls (a build or a save writes several files).
    pub fn schedule_reload(&mut self, cx: &mut Context<Self>) {
        self.reload_serial += 1;
        let serial = self.reload_serial;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RELOAD_AFTER).await;
            this.update(cx, |this, cx| {
                if this.reload_serial == serial {
                    this.reload(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn load_templates(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, |host, w| async move { ops::run::run_templates(&host, &w).await });
        let asked = self.key.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(templates) = task.await {
                this.update(cx, |this, _| {
                    if this.key == asked {
                        this.templates = templates
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Stores `config` as a user configuration (a detected one it replaces stays hidden behind it).
    pub fn save(&mut self, config: RunConfig, cx: &mut Context<Self>) {
        let task = self.save_checked(config, cx);
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                this.update(cx, |this, cx| this.tell(format!("Cannot save the configuration: {}", e.message), cx)).ok();
            }
        })
        .detach();
    }

    /// Saves and selects `config`; the caller hears whether it was written.
    pub fn save_checked(&mut self, mut config: RunConfig, cx: &mut Context<Self>) -> Task<ide_core::IdeResult<()>> {
        config.detected = false;
        let mut user: Vec<RunConfig> = self.configs.iter().filter(|c| !c.detected).cloned().collect();
        match user.iter_mut().find(|c| c.id == config.id) {
            Some(slot) => *slot = config.clone(),
            None => user.push(config.clone()),
        }
        let id = config.id;
        let previous = self.selected.replace(id.clone());
        let asked = self.key.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::run::run_save_configs(&host, &w, user, None).await });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                // Not saved: the picker goes back to the selection before.
                this.update(cx, |this, cx| {
                    if this.key == asked && this.selected.as_ref() == Some(&id) {
                        this.selected = previous;
                        cx.notify();
                    }
                })
                .ok();
                return Err(e);
            }
            this.update(cx, |this, cx| {
                // A reload asked before the save answers without this configuration and selects another one.
                if this.key == asked {
                    this.selected = Some(id);
                }
                this.reload(cx)
            })
            .ok();
            Ok(())
        })
    }

    /// IDEA's Sort Configurations: orders by name the saved list the configuration `like` is in, or every type's.
    pub fn sort_configs(&mut self, like: Option<&str>, cx: &mut Context<Self>) {
        let like = like.and_then(|id| self.configs.iter().find(|c| c.id == id));
        let Some(sorted) = chooser::sorted(&self.configs, like) else { return };
        let user: Vec<RunConfig> = sorted.iter().filter(|c| !c.detected).cloned().collect();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::run::run_save_configs(&host, &w, user, None).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => this.reload(cx),
                Err(e) => this.tell(format!("Cannot save the configuration: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    fn folded_key(&self) -> Option<String> {
        self.key.as_ref().map(|(root, _)| format!("run-chooser-folded:{}", root.display()))
    }

    /// The configuration types whose groups are folded in the chooser, kept per project.
    pub fn folded_groups(&self) -> Vec<String> {
        self.folded_key()
            .and_then(|key| crate::app::session::ui_load(&self.backend.dirs.data, &key))
            .unwrap_or_default()
    }

    pub fn toggle_group(&mut self, kind: &str, cx: &mut Context<Self>) {
        let Some(key) = self.folded_key() else { return };
        let mut folded = self.folded_groups();
        match folded.iter().position(|k| k == kind) {
            Some(at) => drop(folded.remove(at)),
            None => folded.push(kind.to_owned()),
        }
        crate::app::session::ui_store(&self.backend.dirs.data, &key, &folded);
        cx.notify();
    }

    /// Stores the template of `config.kind`; a new configuration of the type starts from it.
    pub fn save_template(&mut self, mut config: RunConfig, cx: &mut Context<Self>) {
        config.id = format!("template:{}", config.kind);
        config.detected = false;
        if let Some(ty) = runtypes::type_for(&config.kind) {
            config.name = ty.label.to_owned();
        }
        self.templates.retain(|t| t.kind != config.kind);
        self.templates.push(config);
        let templates = self.templates.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::run::run_save_templates(&host, &w, templates).await });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                this.update(cx, |this, cx| this.tell(format!("Cannot save the templates: {}", e.message), cx)).ok();
            }
        })
        .detach();
    }

    pub fn templates(&self) -> &[RunConfig] {
        &self.templates
    }

    /// Removes a saved configuration, or hides a detected one.
    pub fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(config) = self.configs.iter().find(|c| c.id == id) else { return };
        let hidden = config.detected.then(|| vec![id.to_owned()]);
        let user: Vec<RunConfig> = self.configs.iter().filter(|c| !c.detected && c.id != id).cloned().collect();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::run::run_save_configs(&host, &w, user, hidden).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => this.reload(cx),
                Err(e) => this.tell(format!("Cannot delete the configuration: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Run with Valgrind Memcheck: the selected native configuration runs under Valgrind (its before launch steps
    /// first), and Memcheck's errors fill the run's Sanitizers tab when it ends.
    pub fn run_with_valgrind(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.selected_config().cloned() else {
            return self.tell("No run configuration selected.".into(), cx);
        };
        if !crate::lang::native::valgrind::supports(&config) {
            return self.tell(format!("Valgrind Memcheck runs native programs; \"{}\" is not one.", config.name), cx);
        }
        let root = self.key.as_ref().map(|k| k.0.clone()).unwrap_or_default();
        let Some(valgrind) = ide_dap::adapter::resolve_binary("valgrind", &root) else {
            return self.tell("Valgrind is not installed: install it with your package manager (valgrind).".into(), cx);
        };
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let xml = std::env::temp_dir().join(format!("openidea-memcheck-{}-{stamp}.xml", std::process::id()));
        std::fs::remove_file(&xml).ok();
        let mut config = crate::lang::native::valgrind::wrap(config, &valgrind.to_string_lossy(), &xml);
        config.id = format!("{}:valgrind", config.id);
        config.name = format!("{} (Valgrind Memcheck)", config.name);
        self.start(config, cx);
    }

    pub fn run_selected(&mut self, cx: &mut Context<Self>) {
        match self.selected_config().cloned() {
            Some(config) => self.start(config, cx),
            None if !self.trusted(cx) => self.tell(RESTRICTED.into(), cx),
            None => self.tell("No run configuration selected.".into(), cx),
        }
    }

    /// Before a process starts: saves the editors, runs the before launch steps, starts the members of a compound and
    /// asks before stopping a running instance. What this window cannot do is refused with a message.
    pub fn start(&mut self, config: RunConfig, cx: &mut Context<Self>) {
        self.start_job(config, Job::default(), cx);
    }

    /// Starts `config` and calls `then` once its process ends, with how it ended (none: it never started).
    pub fn start_then(
        &mut self,
        config: RunConfig,
        then: impl FnOnce(&mut Run, Option<Exit>, &mut Context<Run>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let done: Done = Box::new(move |run, _, cx| {
            let exit = run.last_exit.take();
            then(run, exit, cx)
        });
        self.start_job(config, Job { done: Some(done), ..Job::default() }, cx);
    }

    /// Starts the JVM application `config` with the coverage agent and calls `then` once it ends, also by Stop, with
    /// where its report will be (none: it never started).
    pub fn start_covered(
        &mut self,
        config: RunConfig,
        then: impl FnOnce(Option<ide_coverage::CoverageReportSpec>, &mut Context<Run>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let report = CoverageReport::default();
        let planned = report.clone();
        let done: Done = Box::new(move |run, _, cx| {
            let ran = run.last_exit.take().is_some();
            then(planned.borrow_mut().take().filter(|_| ran), cx)
        });
        self.start_job(config, Job { done: Some(done), coverage: Some(report), ..Job::default() }, cx);
    }

    /// Starts `configs` one after the other, until one is stopped.
    pub fn start_each(&mut self, mut configs: std::collections::VecDeque<RunConfig>, cx: &mut Context<Self>) {
        let Some(config) = configs.pop_front() else { return };
        let next = move |run: &mut Self, exit: Option<Exit>, cx: &mut Context<Self>| {
            if exit.is_none_or(|e| !e.stopped) {
                run.start_each(configs, cx);
            }
        };
        self.start_then(config, next, cx);
    }

    /// Starts `runs` one after the other, each in a tab of its own (`n` numbers the first), until one is stopped.
    fn start_in_turn(
        &mut self,
        mut runs: std::collections::VecDeque<RunConfig>,
        n: usize,
        update_snapshots: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(mut config) = runs.pop_front() else { return };
        if n > 1 {
            config.id = format!("{}#{n}", config.id);
            config.name = format!("{} ({n})", config.name);
        }
        let mut job = Job { update_snapshots, ..Job::default() };
        if !runs.is_empty() {
            job.done = Some(Box::new(move |run, _, cx| {
                if run.last_exit.take().is_some_and(|e| !e.stopped) {
                    run.start_in_turn(runs, n + 1, update_snapshots, cx);
                }
            }));
        }
        self.start_job(config, job, cx);
    }

    /// Starts `config` and sends each debug port its output announces (a JVM that waits for a debugger) to `ports`.
    /// On Android the returned action stops that launch and removes its JDWP forward when debugging ends.
    /// The launch itself ends when the user stops the debugging.
    pub fn start_watched(
        &mut self,
        config: RunConfig,
        ports: futures::channel::mpsc::UnboundedSender<u16>,
        pinned: Option<u16>,
        cx: &mut Context<Self>,
    ) -> (Option<StopAndroidRun>, Launch) {
        let watch = Some(OutputWatch::Jvm(ports, crate::lang::jvm::jvmagent::PortWatch::new(pinned)));
        let android = config.kind == "android";
        let serial = Rc::new(Cell::new(None));
        self.start_job(config, Job { watch, android_serial: Some(serial.clone()), ..Job::default() }, cx);
        let stop = android.then(|| self.stop_launch(serial.clone(), cx));
        (stop, Launch { run: cx.weak_entity(), serial })
    }

    /// Starts `config`, a Go configuration Debug runs under Delve on its run target as `watch` says, and tells
    /// the watch's listener what its output and end announce. The tab keeps `config`. The returned action stops
    /// exactly this launch.
    pub fn start_delve(
        &mut self,
        config: RunConfig,
        watch: crate::lang::go::godebugtarget::Watch,
        cx: &mut Context<Self>,
    ) -> StopAndroidRun {
        let ended = watch.events();
        let done: Done = Box::new(move |run, _, _| {
            ended.unbounded_send(crate::lang::go::godebugtarget::Event::Ended(run.last_exit.take())).ok();
        });
        let owner = Rc::new(Cell::new(None));
        let watch = Some(OutputWatch::Delve(Box::new(watch)));
        self.start_job(
            config,
            Job { watch, done: Some(done), android_serial: Some(owner.clone()), ..Job::default() },
            cx,
        );
        self.stop_launch(owner, cx)
    }

    /// Starts the .NET test run `config` with test hosts that wait for a debugger, and sends their process ids to
    /// `hosts`. The returned action stops exactly this launch.
    pub fn start_dotnet_tests(
        &mut self,
        config: RunConfig,
        hosts: futures::channel::mpsc::UnboundedSender<u32>,
        cx: &mut Context<Self>,
    ) -> StopAndroidRun {
        let owner = Rc::new(Cell::new(None));
        let watch = Some(OutputWatch::Dotnet(hosts, Default::default()));
        self.start_job(config, Job { watch, android_serial: Some(owner.clone()), ..Job::default() }, cx);
        self.stop_launch(owner, cx)
    }

    /// Stops the launch `owner` is the tab serial of, unless it ended.
    fn stop_launch(&self, owner: Rc<Cell<Option<usize>>>, cx: &mut Context<Self>) -> StopAndroidRun {
        let run = cx.weak_entity();
        Box::new(move |cx| {
            let Some(serial) = owner.get() else { return };
            run.update(cx, |run, cx| {
                if let Some(tab) = run.tabs.iter().position(|t| t.serial == serial && t.exit.is_none() && !t.stopping) {
                    run.stop(tab, cx);
                }
            })
            .ok();
        })
    }

    /// An Android run goes to the device its configuration names (the Device field, else `ANDROID_SERIAL` in its
    /// environment), else to the one the Logcat window watches; the console shows what it does rather than its script.
    fn for_device(&self, mut config: RunConfig, cx: &App) -> RunConfig {
        if config.kind != "android" {
            return config;
        }
        // From its fields: a saved configuration runs the script and adb of this version.
        if let Some(kind) = crate::exec::runtypes::type_for("android") {
            let params = config.extras.params.clone();
            config = kind.apply(config, params);
        }
        config.extras.display = Some(crate::exec::runtypes::android_display(&config.extras.params));
        let named = config.extras.params.get("device").map(|d| d.trim().to_owned()).filter(|d| !d.is_empty());
        let serial = named
            .or_else(|| config.env.get("ANDROID_SERIAL").cloned())
            .or_else(|| self.workspace.upgrade().and_then(|w| w.read(cx).android_serial(cx)));
        if let Some(serial) = serial {
            config.env.insert("ANDROID_SERIAL".into(), serial);
        }
        config
    }

    /// Starts `config` as Run would and tells `started` once its process started, or why it did not.
    pub fn start_reporting(&mut self, config: RunConfig, started: Started, cx: &mut Context<Self>) {
        self.start_job(config, Job { started: Some(started), ..Job::default() }, cx);
    }

    fn start_job(&mut self, config: RunConfig, mut job: Job, cx: &mut Context<Self>) {
        // An attach configuration has no process to start: Run attaches the debugger as Debug does.
        if config.kind == "node-attach" {
            job.debug = true;
        }
        if self.backend.is_remote() && !job.has_cargo_options && crate::exec::targets::takes_cargo_options(&config) {
            return self.start_with_cargo_options(config, job, cx);
        }
        // A gutter run follows the project's Rust test runner.
        let config = if config.id.starts_with("gutter:") {
            let nextest = crate::exec::targets::nextest(&self.backend.host, &self.backend.window);
            crate::exec::targets::with_rust_test_runner(config, nextest)
        } else {
            config
        };
        let config = crate::exec::targets::with_project_cargo_options(config, &self.backend.host, &self.backend.window);
        let config = if config.id == crate::lang::rust::evcxr::CONFIG_ID {
            crate::lang::rust::evcxr::with_toolchain(config, &self.backend.host, &self.backend.window)
        } else {
            config
        };
        if !self.trusted(cx) {
            self.message = Some(RESTRICTED.into());
            self.tell(RESTRICTED.into(), cx);
            cx.notify();
            return job.fail(self, RESTRICTED.into(), cx);
        }
        let checked = crate::exec::targets::with_project_jdk(config.clone(), &self.backend.host, &self.backend.window);
        if let Err(why) = self.supported(&checked, job.debug, 0) {
            self.tell(why.clone(), cx);
            return job.fail(self, why, cx);
        }
        if let Some(notice) = runtypes::gpui_notice(&config, self.root().unwrap_or(Path::new(""))) {
            self.tell(notice.into(), cx);
        }
        // A test of an Android module runs with the variant chosen now.
        let android = crate::lang::mobile::android::unittests::with_variant(
            config,
            self.root().unwrap_or(Path::new("")),
            &self.android_builds,
            &self.android_modules,
        );
        let config = match android {
            Ok(config) => config,
            Err(why) => {
                self.tell(why.clone(), cx);
                return job.fail(self, why, cx);
            }
        };
        job.chain.push(config.id.clone());
        let editors = self.workspace.read_with(cx, |w, _| w.editors().clone()).ok();
        // A background configure does not save the user's files.
        let Some(editors) = editors.filter(|e| !job.quiet && !e.read(cx).to_save(cx).is_empty()) else {
            return self.steps(config, 0, job, cx);
        };
        let launched = self.tabs.iter().filter(|t| t.config.id == config.id).filter_map(|t| t.automatic.clone());
        let launched: Vec<_> = launched.chain(job.automatic.clone()).collect();
        for view in editors.read(cx).to_save(cx) {
            self.launch_saves.entry(view.read(cx).doc).or_default().extend(launched.iter().cloned());
        }
        let run = cx.entity();
        editors
            .update(cx, |e, cx| e.save_all_then(move |_, cx| run.update(cx, |r, cx| r.steps(config, 0, job, cx)), cx));
    }

    /// [`Self::start_job`] of a Cargo run in a project on another machine, with the options that machine has for it.
    fn start_with_cargo_options(&mut self, config: RunConfig, mut job: Job, cx: &mut Context<Self>) {
        let options =
            self.backend.call_trusted(cx, |host, w| async move { ops::cargo::cargo_run_options(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let options = options.await;
            this.update(cx, |this, cx| {
                let options = match options {
                    Ok(options) => options,
                    Err(e) => {
                        this.tell(e.message.clone(), cx);
                        return job.fail(this, e.message, cx);
                    }
                };
                let with_options = |config: RunConfig| {
                    let nextest = options.nextest && config.id.starts_with("gutter:");
                    let config = crate::exec::targets::with_rust_test_runner(config, nextest);
                    crate::exec::targets::with_run_options(config, &options)
                };
                job.has_cargo_options = true;
                job.cargo_rerun = job.cargo_rerun.take().map(|rerun| {
                    let doctests = rerun.doctests.clone().map(with_options);
                    Rc::new(CargoRerun { original: rerun.original.clone(), doctests })
                });
                this.start_job(with_options(config), job, cx)
            })
            .ok();
        })
        .detach();
    }

    /// The `rustc` of the project's Rust toolchain, else the one on the search path.
    fn rustc(&self) -> Option<PathBuf> {
        let project = self.backend.local_project()?;
        ide_sdk::cargo::rustc(&project.root, &project.settings.effective())
    }

    fn ready(&mut self, config: RunConfig, job: Job, cx: &mut Context<Self>) {
        if config.kind == "compound" {
            let members: Vec<RunConfig> = config
                .extras
                .compound
                .iter()
                .filter_map(|id| self.configs.iter().find(|c| &c.id == id))
                .cloned()
                .collect();
            members.into_iter().for_each(|m| self.start(m, cx));
            return job.finish(self, true, cx);
        }
        // The debugger replaced its own session of a Go target run: no question about the run it ended.
        let parallel = config.allow_parallel || matches!(job.watch, Some(OutputWatch::Delve(_)));
        if job.started.is_some() && !parallel && self.runs_here(&config) {
            return job.fail(self, format!("{} is still running", config.name), cx);
        }
        if !job.step && !parallel && self.runs_here(&config) {
            let confirm =
                self.backend.call(cx, |host, _| async move { Ok(host.global_settings.effective().run.confirm_rerun) });
            cx.spawn(async move |this, cx| {
                let confirm = confirm.await.unwrap_or(true);
                this.update(
                    cx,
                    |this, cx| {
                        if confirm { this.ask_rerun(config, job, cx) } else { this.restart(config, job, cx) }
                    },
                )
                .ok();
            })
            .detach();
            return;
        }
        self.launch(config, job, cx);
    }

    fn ask_rerun(&mut self, config: RunConfig, job: Job, cx: &mut Context<Self>) {
        let (Some(handle), Ok(overlay)) = (self.window.get(), self.workspace.read_with(cx, |w, _| w.overlay().clone()))
        else {
            return self.restart(config, job, cx);
        };
        let run = cx.entity();
        let prompt = Prompt {
            title: crate::app::locale::message("\"{name}\" is running", "name", &config.name),
            body: "Stop it and run it again?".into(),
            input: None,
            choices: vec![
                Choice::new("Stop and Rerun", move |_, _, cx| run.update(cx, |r, cx| r.restart(config, job, cx)))
                    .primary(),
                Choice::cancel(),
            ],
        };
        cx.spawn(async move |_, cx| {
            handle.update(cx, |_, window, cx| overlay.update(cx, |o, cx| o.ask(prompt, window, cx))).ok();
        })
        .detach();
    }

    /// Stops the running instances and starts again once they are gone (they may hold a port or a lock).
    /// `job` rides along so a debug run keeps its port watch across the stop.
    fn restart(&mut self, config: RunConfig, job: Job, cx: &mut Context<Self>) {
        let device = self.device_of(&config);
        for i in 0..self.tabs.len() {
            // A second Stop would kill one that is shutting down, and its port or lock with it.
            if self.tabs[i].is_instance(&config, device.as_deref()) && !self.tabs[i].stopping {
                self.stop(i, cx);
            }
        }
        if self.runs_here(&config) {
            self.restarting.push((config, job));
        } else {
            self.launch(config, job, cx);
        }
    }

    /// Every start, rerun and restart ends here: an Android run gets its device now, or the one connected device.
    fn launch(&mut self, config: RunConfig, job: Job, cx: &mut Context<Self>) {
        let config =
            crate::lang::py::python::with_test_runner(config, &crate::lang::py::python::test_runner(&self.backend));
        let own = !job.step && !job.quiet && !matches!(job.watch, Some(OutputWatch::Delve(_)));
        if let Some(chosen) = self.chosen_device(&config).filter(|_| own && job.device.is_none()) {
            return self.launch_on_device(config, job, chosen, cx);
        }
        let mut config = self.for_device(config, cx);
        if let Some(device) = job.device.as_ref().filter(|_| config.kind == "android") {
            devices::on_device(&mut config, device, false);
        }
        if config.kind != "android" || config.env.contains_key("ANDROID_SERIAL") {
            return self.launch_on(config, job, cx);
        }
        let found = cx.background_spawn(async { ide_android::devices().map_err(|e| e.message) });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| match single_device(found) {
                Ok(serial) => {
                    let mut config = config;
                    config.env.insert("ANDROID_SERIAL".into(), serial);
                    this.launch_on(config, job, cx);
                }
                Err(why) => {
                    this.tell(why, cx);
                    job.finish(this, false, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

fn one_line(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], "")
}

/// One word of a command line, quoted when splitting it again would not give it back.
fn quote(word: &str) -> String {
    let plain = !word.is_empty() && !word.chars().any(|c| c.is_whitespace() || "'\"\\$`".contains(c));
    if plain {
        return word.to_owned();
    }
    let escaped: String =
        word.chars().flat_map(|c| if "\"\\$`".contains(c) { vec!['\\', c] } else { vec![c] }).collect();
    format!("\"{escaped}\"")
}

pub fn join_args(args: &[String]) -> String {
    args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

pub fn format_env(env: &BTreeMap<String, String>) -> String {
    env.iter().map(|(k, v)| quote(&format!("{k}={v}"))).collect::<Vec<_>>().join(" ")
}

pub fn parse_env(text: &str) -> BTreeMap<String, String> {
    split_args(text).iter().filter_map(|pair| pair.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned()))).collect()
}

#[cfg(test)]
mod tests {
    use super::form::{KINDS, adapter_items};
    use super::steps::{before_launch_program, build_tool_args};
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_rust_single_file_without_a_compiler_is_refused_naming_the_toolchain_setting() {
        let mut config = RunConfig {
            id: "r".into(),
            name: "hello".into(),
            kind: "rustc".into(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let why = rustc_found(&config, || false).unwrap_err();
        assert!(why.contains("Rust toolchain in Settings") && why.contains("'hello' was not started"), "{why}");
        assert!(rustc_found(&config, || true).is_ok());
        config.extras.params.insert("compiler".into(), "/mine/rustc".into());
        assert!(rustc_found(&config, || false).is_ok());
    }

    #[test]
    fn a_before_launch_step_starts_the_wrapper_as_a_relative_posix_path() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(before_launch_program(dir.path(), "maven", true, Path::exists), "mvn");
        assert_eq!(before_launch_program(dir.path(), "gradle", false, Path::exists), "gradle");
        std::fs::write(dir.path().join("mvnw.cmd"), "").unwrap();
        std::fs::write(dir.path().join("gradlew"), "").unwrap();
        assert_eq!(before_launch_program(dir.path(), "maven", true, Path::exists), "./mvnw");
        assert_eq!(before_launch_program(dir.path(), "maven", false, Path::exists), "mvn");
        assert_eq!(before_launch_program(dir.path(), "gradle", false, Path::exists), "./gradlew");
        assert_eq!(before_launch_program(dir.path(), "gradle", true, Path::exists), "gradle");
    }

    #[test]
    fn a_before_launch_line_may_start_with_the_build_tools_command() {
        for command in ["mvn", "./mvnw", ".\\mvnw.cmd", "mvnd", "mvnd.cmd", "mvnd.exe", "MVND.CMD"] {
            assert_eq!(build_tool_args("maven", &format!("{command} -q verify")), ["-q", "verify"], "{command}");
        }
        assert_eq!(build_tool_args("maven", "mvnd"), Vec::<String>::new());
        // Only as the command, and only by that name.
        assert_eq!(build_tool_args("maven", "verify mvnd"), ["verify", "mvnd"]);
        assert_eq!(build_tool_args("maven", "mvnd:goal verify"), ["mvnd:goal", "verify"]);
        assert_eq!(build_tool_args("maven", "./mvnd verify"), ["./mvnd", "verify"]);
        assert_eq!(build_tool_args("gradle", "./gradlew :app:build"), [":app:build"]);
        assert_eq!(build_tool_args("gradle", "mvn build"), ["mvn", "build"]);
    }

    #[test]
    fn a_deleted_detected_android_configuration_stays_hidden() {
        let config = |id: &str| RunConfig {
            id: id.into(),
            name: id.into(),
            kind: "android".into(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: true,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let mut configs = vec![config("saved")];
        let detected = vec![config("android::app"), config("android::wear"), config("saved")];
        add_detected(&mut configs, detected, &["android::app".to_owned()]);
        let ids: Vec<&str> = configs.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["saved", "android::wear"]);
    }

    #[test]
    fn the_form_offers_the_adapters_of_the_language_definitions_once() {
        let languages = ide_language::LanguageRegistry::load(None).unwrap().all();
        let ids: Vec<String> = adapter_items("", &languages).into_iter().map(|a| a.0).collect();
        assert_eq!(ids.iter().filter(|id| *id == "bash-debug").count(), 1);
        assert_eq!(ids.iter().filter(|id| *id == "codelldb").count(), 1);
        assert!(adapter_items("bash-debug", &languages).iter().all(|a| !a.1.contains("no launch template")));
        assert!(adapter_items("acme", &languages).last().unwrap().1.contains("no launch template"));
    }

    #[test]
    fn a_device_is_picked_only_when_exactly_one_is_online() {
        let device = |serial: &str, state: &str| ide_android::AndroidDevice {
            serial: serial.into(),
            state: state.into(),
            model: None,
            product: None,
            device: None,
            transport_id: None,
        };
        let one = single_device(Ok(vec![device("a", "device"), device("b", "offline")]));
        assert_eq!(one, Ok("a".to_owned()));
        assert!(single_device(Ok(vec![])).is_err());
        assert!(single_device(Ok(vec![device("a", "device"), device("b", "device")])).is_err());
        assert_eq!(single_device(Err("no adb".into())), Err("no adb".to_owned()));
    }

    #[test]
    fn attach_to_node_is_available_in_new_configurations() {
        let attach = crate::exec::runtypes::type_for("node-attach").unwrap();
        assert!(KINDS.contains(&attach.id));
        assert_eq!(attach.new_params()["port"], "9229");
        assert!(attach.fields.iter().any(|field| field.key == "reconnect"));
    }

    #[test]
    fn every_kind_has_its_icon_in_the_table() {
        for (kind, test) in [
            ("cargo", false),
            ("npm", false),
            ("application", false),
            ("pytest", false),
            ("shell", false),
            ("x", false),
            ("go", true),
        ] {
            assert!(crate::ui::icons::known(config_icon(kind, test)), "{kind}");
        }
        assert_eq!(config_icon("cargo", false), "file-cargo");
        assert_eq!(config_icon("cargo", true), "file-cargo", "a test configuration shows its tool");
        assert_eq!(config_icon("gizmo", true), "check", "one without an icon of its own");
        for kind in ["python", "pytest", "django", "django-test", "flask", "fastapi", "celery", "sphinx"] {
            assert_eq!(config_icon(kind, kind == "django-test"), "file-python", "{kind}");
        }
    }

    #[test]
    fn arguments_and_environment_survive_the_form() {
        let args: Vec<String> =
            ["-c", "echo hi", "a\"b", "back\\slash", "it's", "", "$HOME", "plain"].map(Into::into).into();
        assert_eq!(split_args(&join_args(&args)), args);
        assert_eq!(join_args(&["-c".into(), "echo hi".into()]), "-c \"echo hi\"");
        let env: BTreeMap<String, String> =
            [("A", "1"), ("B", "two words"), ("C", "q\"uote\\"), ("D", "")].map(|(k, v)| (k.into(), v.into())).into();
        assert_eq!(parse_env(&format_env(&env)), env);
        assert_eq!(split_args("-c \"echo hi\" 'x y'"), ["-c", "echo hi", "x y"]);
    }

    #[test]
    fn build_files_and_cmake_replies_reload_the_list() {
        for path in [
            "/p/CMakeLists.txt",
            "/p/sub/CMakeLists.txt",
            "/p/build/CMakeCache.txt",
            "/p/build/.cmake/api/v1/reply/index-2026-12-08T10-00-00-0000.json",
            "/p/Cargo.toml",
            "/p/.openidea/run.toml",
            "C:\\p\\Makefile",
        ] {
            assert!(is_config_file(Path::new(path)), "{path}");
        }
        for path in ["/p/src/main.rs", "/p/src/bin/a.rs", "/p/examples/a.rs", "C:\\p\\benches\\b\\main.rs"] {
            assert!(is_cargo_target(Path::new(path)), "{path}");
        }
        for path in ["/p/src/lib.rs", "/p/examples/a/part.rs", "/p/examples/data.json", "/p/tests/a.rs"] {
            assert!(!is_cargo_target(Path::new(path)), "{path}");
        }
        for path in ["/p/src/main.cpp", "/p/CMakeLists.txt.bak", "/p/notCargo.toml", "/p/build/index.json"] {
            assert!(!is_config_file(Path::new(path)), "{path}");
        }
    }
}

#[cfg(test)]
mod tab_icon_tests {
    use super::panel::tab_icon;

    #[test]
    fn a_launch_that_failed_is_not_a_green_tick() {
        assert_eq!(tab_icon(Some(None), false, true), "error");
        assert_eq!(tab_icon(Some(Some(127)), false, true), "error");
        assert_eq!(tab_icon(Some(None), true, true), "check");
        assert_eq!(tab_icon(Some(Some(0)), false, true), "check");
    }

    #[test]
    fn every_tab_state_has_an_icon_that_can_be_drawn() {
        for exit in [None, Some(None), Some(Some(0)), Some(Some(1))] {
            for is_test in [false, true] {
                assert!(crate::ui::icons::known(tab_icon(exit, false, is_test)), "{exit:?} {is_test}");
            }
        }
    }
}
