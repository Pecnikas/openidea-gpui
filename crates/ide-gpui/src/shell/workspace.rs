//! The root view: project tree, editor tabs, tool windows, status bar.
//!
//! Panels reach it through its public API (`open_file`, `active_editor`, `show_tool`, `notify`)
//! and the entity handles they are given; none of them needs the others.

mod agents;
mod contexts;
mod deployment;
mod detached;
mod diffs;
mod documents;
mod gitlab;
mod languages;
mod leaving;
mod opening;
mod plugintools;
mod projects;
mod render;
pub(crate) mod reported;
mod services;
mod toolwindows;
mod trust;
mod windowing;

use agents::discard_comments;
use gitlab::GitLabDialogs;
use opening::resolve_start;
use render::CornerDrag;
pub use reported::watch_kept_files;
pub use toolwindows::{ToolId, bottom_max};
use trust::{answer, granted_consent};

pub use windowing::{Side, is_linked_worktree};

use crate::app::recovery::{Found, Recovery};
use crate::backend::{Backend, BackendEvent};
use crate::code::analysis::problems::ProblemsPanel;
use crate::code::lsp::{self, Intel, IntelEvent};
use crate::debugger::breakpoints::Breakpoints;
use crate::debugger::debug::{DebugPanel, Debugger};
use crate::edit::editor::{AreaEvent, DocView, EditorArea};
use crate::exec::run::{Run, RunBar};
use crate::navigate::find_popup::{FindPopup, PopupEvent, ReplaceInFiles};
use crate::navigate::quick::{GoToLine, Mode, NavigationBar, OpenFile, OpenSymbol, QuickOpen, RecentFiles};
use crate::navigate::search::{FindInFiles, SearchPanel};
use crate::project::tree::{FileCommand, Tree, TreeEvent};
use crate::shell::groups::Dir;
use crate::shell::toolbar;
use crate::shell::welcome::{Welcome, WelcomeEvent};
use crate::terminal::term::TermPanel;
use crate::ui::icons;
use crate::ui::prompt::{Choice, Level, Overlay, Prompt};
use crate::ui::theme::{self, metrics};
use crate::vcs::difftab::ChainFile;
use crate::vcs::git::{CommitPanel, ConflictsDialog, Git, GitBar, LogPanel, SyncDialog};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, Pos};
use ide_host::ops;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

actions!(
    ide,
    [
        Save,
        SaveAll,
        CloseTab,
        ReopenClosedTab,
        NextTab,
        PrevTab,
        GoToTab1,
        GoToTab2,
        GoToTab3,
        GoToTab4,
        GoToTab5,
        GoToTab6,
        GoToTab7,
        GoToTab8,
        GoToTab9,
        GoToLastTab,
        OpenFolder,
        Quit,
        NewWindow,
        OpenInNewWindow,
        SplitRight,
        SplitDown,
        SplitAndMoveRight,
        SplitAndMoveDown,
        NextSplitter,
        PrevSplitter,
        Unsplit,
        UnsplitAll,
        ChangeSplitterOrientation,
        MaximizeEditor,
        CloseNotifications
    ]
);

/// What one window owns and hands to the views it creates.
#[derive(Clone)]
pub struct Services {
    pub backend: Backend,
    pub intel: Entity<Intel>,
    pub breakpoints: Entity<Breakpoints>,
    pub bookmarks: Entity<crate::navigate::bookmarks::Bookmarks>,
    pub debugger: Entity<Debugger>,
    pub recovery: Recovery,
    pub requirements: Entity<crate::lang::py::packages::requirements::Requirements>,
    pub load_changes: Entity<crate::lang::jvm::build::loadchanges::LoadChanges>,
    pub reviews: Entity<crate::ai::agent::changes::review::Queue>,
}

type QuitHook = Rc<dyn Fn(&mut App)>;

#[derive(Default)]
struct Windows {
    list: Vec<(AnyWindowHandle, WeakEntity<Workspace>)>,
    opened: usize,
    /// A quit is asking window by window.
    quitting: bool,
    quit: Option<QuitHook>,
    /// The host is being stopped before the process ends.
    closing: bool,
}

impl Global for Windows {}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The Trusted Locations row of the gear menu, past the rows of its submenus.
const GEAR_TRUST: usize = 1000;
/// How long a closing app waits for the recovery text to reach the disk.
const RECOVERY_LIMIT: Duration = Duration::from_millis(100);

pub struct ProjectState {
    pub root: PathBuf,
    pub name: String,
    pub trusted: bool,
    /// "Stay restricted" was chosen: the banner stays away, the project stays untrusted.
    pub banner_dismissed: bool,
    /// The project of the workspace that keeps a trusted root restricted: the banner names it.
    pub restricted_by: Option<PathBuf>,
    /// The root is a linked Git worktree: the window title names its branch.
    pub linked_worktree: bool,
}

pub struct Workspace {
    focus: FocusHandle,
    /// The focus of each tool window as a whole, to tell which one the keyboard is in.
    tool_focus: HashMap<ToolId, FocusHandle>,
    hidden: windowing::Hidden,
    /// The window title as last set.
    title: String,
    /// The quick list on screen.
    pub(crate) quick_list: Option<crate::shell::quicklists::Popup>,
    pub(crate) backend: Backend,
    intel: Entity<Intel>,
    tool_prompts: Entity<crate::code::toolprompt::ToolPrompts>,
    breakpoints: Entity<Breakpoints>,
    /// The background image of the project's own settings.
    pub(crate) own_background: Option<ide_core::settings::BackgroundImageSettings>,
    debugger: Entity<Debugger>,
    recovery: Recovery,
    pub(crate) project: Option<ProjectState>,
    /// The folder being opened or open (canonical), so a second request for it finds this window.
    claim: Option<PathBuf>,
    /// The connection to the machine the project is on, and the password or passphrase it asks for.
    remote: Option<Entity<crate::infra::remote::RemoteSession>>,
    remote_secret: Entity<InputState>,
    loading: bool,
    /// Files asked for while the project was still loading.
    pending: Vec<(PathBuf, Option<Pos>)>,
    welcome: Entity<Welcome>,
    tree: Entity<Tree>,
    pub(crate) editors: Entity<EditorArea>,
    build: Entity<crate::exec::build::BuildPanel>,
    gradle: Entity<crate::lang::jvm::build::gradle::GradlePanel>,
    maven: Entity<crate::lang::jvm::build::maven::MavenPanel>,
    sbt: Entity<crate::lang::jvm::build::sbt::SbtPanel>,
    load_changes: Entity<crate::lang::jvm::build::loadchanges::LoadChanges>,
    reviews: Entity<crate::ai::agent::changes::review::Queue>,
    term: Entity<TermPanel>,
    detached_terminal: Option<AnyWindowHandle>,
    pub(crate) overlay: Entity<Overlay>,
    pub(crate) run_bar: Entity<RunBar>,
    unity: Entity<crate::lang::dotnet::unity::UnityBar>,
    /// Widths and heights the user dragged; kept for the session even while a tool window is hidden.
    side_split: Entity<ResizableState>,
    low_split: Entity<ResizableState>,
    bottom_split: Entity<ResizableState>,
    /// Left width, bottom height and right width as the session has them.
    sizes: [Option<f32>; 3],
    /// Those still to be applied, each once its panel is open and has a size.
    sizes_pending: [Option<f32>; 3],
    /// Whether the left side, the bottom and the right side were open in the last frame.
    laid_out: [bool; 3],
    quick: Entity<QuickOpen>,
    everywhere: Entity<crate::navigate::everywhere::Everywhere>,
    find_popup: Entity<FindPopup>,
    pub(crate) http: crate::http::httpclient::State,
    /// The callers Find Clients found; they are listed in the next frame, which has a window.
    pub(crate) clients_pending: Option<crate::http::endpoints::Clients>,
    /// A notebook the editor area was asked to open; it opens in the next frame, which has a window.
    notebook_pending: Option<PathBuf>,
    assembly_pending: Option<PathBuf>,
    large_table_pending: Option<PathBuf>,
    /// Ids of the script configurations whose start waits for their Node.js version.
    scripts_waiting: HashSet<String>,
    pub(crate) go_jet: crate::lang::go::gojet::Check,
    /// The pick list of New Scratch File, Run Anything and New from Template.
    pub(crate) chooser: Entity<crate::ui::chooser::Chooser>,
    pub(crate) plugin_prompts: crate::plugins::requests::prompts::Prompts,
    /// The replaced executables of plugins' language servers a review was offered for, by plugin and program.
    pub(crate) reviewed_programs: HashMap<(String, String), String>,
    plugin_navigation: Entity<crate::plugins::navigation::Navigation>,
    pub(crate) plugin_events: crate::plugins::events::Events,
    pub(crate) plugin_debugs: Vec<crate::plugins::requests::PluginDebug>,
    search_panel: Entity<SearchPanel>,
    double_shift: crate::navigate::everywhere::DoubleShift,
    double_ctrl: crate::navigate::everywhere::DoubleShift,
    git_bar: Entity<GitBar>,
    sync_dialog: Entity<SyncDialog>,
    gitlab: Entity<crate::vcs::gitlab::GitLab>,
    gitlab_dialogs: GitLabDialogs,
    conflicts: Entity<ConflictsDialog>,
    project_widget: Entity<crate::shell::titlebar::ProjectWidget>,
    pub(crate) status_bar: Entity<crate::shell::statusbar::StatusBar>,
    status_branch: Entity<GitBar>,
    /// The tool windows; [`Workspace::make_panel`] adds those that wait for their first use.
    panels: Vec<(ToolId, AnyView)>,
    left: Option<ToolId>,
    left_low: Option<ToolId>,
    right: Option<ToolId>,
    bottom: Option<ToolId>,
    bookmark_check: Option<Task<()>>,
    bookmarks_popup: Option<Point<Pixels>>,
    bookmarks: Entity<crate::navigate::bookmarks::Bookmarks>,
    marked_files: Entity<crate::navigate::markedfiles::MarkedFiles>,
    /// Tools whose stripe button stays; the others are under More Tool Windows until opened.
    pinned: std::collections::HashSet<ToolId>,
    plugin_tools: Vec<ToolId>,
    /// The ids of the threads of a plugin's review diff, by its session.
    pub(crate) review_ids: HashMap<String, std::rc::Rc<std::cell::RefCell<Vec<String>>>>,
    pub(crate) plugin_panels: HashMap<String, Entity<crate::plugins::view::PluginViewPanel>>,
    pub(crate) view_badges: HashMap<(String, String), String>,
    /// The plugins' tool windows whose stripe button was hidden, and those of the left, its lower half, the bottom and
    /// the right that open once their plugin is there.
    hidden_tools: std::collections::HashSet<String>,
    absent_tools: [Option<String>; 4],
    more: Option<Point<Pixels>>,
    stripe_menu: Option<(ToolId, Point<Pixels>)>,
    pub(crate) gear: Option<Point<Pixels>>,
    pub(crate) toolbar_menu: Option<Point<Pixels>>,
    pub(crate) toolbar_dialog: Option<WeakEntity<crate::shell::tbdialog::ToolbarDialog>>,
    /// View > Recent Changes: where the list stands and its entries (newest first).
    recent: Option<(Point<Pixels>, Vec<ide_workspace::HistoryEntry>)>,
    recent_marked: Option<PathBuf>,
    maximized: Option<ToolId>,
    options_menu: Option<(ToolId, Point<Pixels>)>,
    /// x, y, width, height of the window while it is not zoomed or full screen.
    window_place: Option<[f32; 4]>,
    /// The project whose editor session is kept up to date; none while it loads.
    session_root: Option<PathBuf>,
    /// The project (its claim) this window opened beside the window that has it: that one keeps the saved tabs.
    sharing: Option<PathBuf>,
    contexts: contexts::Tracker,
    python_project: Option<Entity<crate::lang::py::packages::newpyproject::NewPythonProjectDialog>>,
    new_crate: Option<Entity<crate::lang::rust::packages::newcrate::NewCrateDialog>>,
    export_html: Option<WeakEntity<crate::project::exporthtml::ExportHtmlDialog>>,
    session_task: Option<Task<()>>,
    /// Settings › Trusted Locations, while open.
    trust_dialog: Option<Entity<crate::shell::entry::trust::TrustedLocations>>,
    /// Show Publish Order of a Cargo package, while open.
    publish_order: Option<Entity<crate::lang::rust::packages::publishorder::PublishOrder>>,
    publish_restore: Option<FocusHandle>,
    /// Deployment Configuration, Sync with Deployed or a password question.
    pub(super) main_menu: crate::shell::mainmenu::MainMenu,
    deploy_dialog: Option<AnyView>,
    /// Questions for passwords; the first is the dialog's or waits for it.
    passwords: Vec<deployment::PasswordRequest>,
    /// Changes of the deployment servers on their way to the settings; see [`Self::sync_remote_host`].
    storing_servers: usize,
    /// Credential prompts of `ssh`, `git` and `svn`, shown while this window is the active one.
    askpass: Entity<crate::infra::askpass::Askpass>,
    deploy_restore: Option<FocusHandle>,
    /// The first-open question about trusting the project, while unanswered.
    trust_question: Option<Entity<crate::shell::entry::trust::TrustQuestion>>,
    /// What's New shown in place of the Welcome screen, while no project is open.
    whats_new: Option<Entity<crate::shell::whatsnew::WhatsNewPage>>,
    /// What's New waits for the project that is loading.
    whats_new_pending: bool,
    /// The Plugins page shown in place of the Welcome screen, while no project is open.
    welcome_plugins: Option<Entity<crate::plugins::PluginsPage>>,
    /// The Plugins page this window listens to.
    plugins_subscription: Option<(EntityId, Subscription)>,
    /// The MCP tool call waiting for Allow / Deny, and the ones queued behind it.
    mcp_confirm: Option<Entity<crate::ai::mcp::Confirm>>,
    mcp_queue: Vec<(u32, ide_core::event::McpUiRequest)>,
    /// The open editors the MCP server was last told, the report on its way, and the focused editor watched.
    mcp_reported: Option<String>,
    mcp_report: Option<Task<()>>,
    mcp_watch: Option<(EntityId, Subscription)>,
    /// The files whose problems changed since the MCP server was told, `None` for all of them, and the report on its way.
    mcp_problems: Option<HashSet<PathBuf>>,
    mcp_problems_report: Option<Task<()>>,
    /// The text tab used last: the view that showed it and the tab it belongs to.
    mcp_last_text: Option<(WeakEntity<DocView>, WeakEntity<DocView>)>,
    /// File › New Project, while open.
    new_project: Option<Entity<crate::project::newproject::NewProjectDialog>>,
    _subscriptions: Vec<Subscription>,
    /// The subscriptions of the agent tasks open in editor tabs, by tab key.
    agent_tabs: HashMap<String, Vec<Subscription>>,
    /// The last balloon of each agent task, and whether it asks for an answer.
    agent_balloons: HashMap<String, (u64, bool)>,
    pub(crate) gfx: crate::ui::gfx::Quiet,
    pub(crate) view_mode: crate::shell::modes::Mode,
    pub(crate) presentation_zoom: Option<i32>,
    pub(crate) assistant_on: bool,
    pub(crate) assistant_seconds: u32,
    pub(crate) presented: Option<(crate::shell::modes::Presented, Task<()>)>,
    pub(crate) presented_count: u64,
}

impl Workspace {
    pub fn gfx(&mut self) -> &mut crate::ui::gfx::Quiet {
        &mut self.gfx
    }

    pub fn new(start: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = Backend::for_window(cx);
        Self::with_backend(backend, start, window, cx)
    }

    fn with_backend(backend: Backend, start: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::ui::theme::attach(window, cx);
        crate::ui::gfx::set_drawables(window);
        crate::plugins::report_ui(&backend, cx);
        crate::plugins::links::install(cx);
        cx.observe_global::<theme::Palette>(|this, cx| crate::plugins::report_ui(&this.backend, cx)).detach();
        let intel = cx.new(|cx| Intel::new(&backend, cx));
        let breakpoints = cx.new(|_| Breakpoints::new(backend.clone()));
        let debugger = cx.new(|cx| Debugger::new(backend.clone(), breakpoints.clone(), intel.clone(), cx));
        let bookmarks = cx.new(|_| crate::navigate::bookmarks::Bookmarks::new(backend.dirs.data.clone()));
        crate::config::settingsync::startup(&backend, cx);
        crate::shell::viewopts::restore_editor_zoom(&backend);
        let load_changes = cx.new(|_| crate::lang::jvm::build::loadchanges::LoadChanges::default());
        let reviews = cx.new(|cx| crate::ai::agent::changes::review::Queue::new(backend.clone(), cx));
        let services = Services {
            backend: backend.clone(),
            intel: intel.clone(),
            breakpoints: breakpoints.clone(),
            bookmarks: bookmarks.clone(),
            debugger: debugger.clone(),
            recovery: Recovery::new(backend.store.clone()),
            requirements: cx.new(|cx| {
                crate::lang::py::packages::requirements::Requirements::new(backend.clone(), intel.clone(), cx)
            }),
            load_changes: load_changes.clone(),
            reviews: reviews.clone(),
        };
        let recovery = services.recovery.clone();
        let weak = cx.entity().downgrade();
        let overlay = cx.new(Overlay::new);
        let plugin_navigation = cx.new(|cx| crate::plugins::navigation::Navigation::new(backend.clone(), cx));
        let tool_prompts =
            cx.new(|cx| crate::code::toolprompt::ToolPrompts::new(backend.clone(), overlay.clone(), &intel, cx));
        let editors = cx.new(|cx| EditorArea::new(overlay.clone(), services, cx));
        let marked_files = cx.new(|cx| {
            let marks = (bookmarks.clone(), breakpoints.clone());
            crate::navigate::markedfiles::MarkedFiles::new(backend.clone(), editors.clone(), marks.0, marks.1, cx)
        });
        let tree = cx.new(|cx| Tree::new(overlay.clone(), editors.clone(), backend.clone(), window, cx));
        tree.update(cx, |t, _| t.set_bookmarks(bookmarks.clone()));
        let welcome = cx.new(|cx| Welcome::new(backend.clone(), cx));
        let run = cx.new(|cx| Run::new(weak.clone(), backend.clone(), cx));
        tree.update(cx, |t, _| t.set_runs(&run));
        let term = cx.new(|cx| TermPanel::new(weak.clone(), backend.clone(), cx));
        let build = cx.new(|cx| crate::exec::build::BuildPanel::new(weak.clone(), backend.clone(), cx));
        let gradle = cx.new(|cx| {
            crate::lang::jvm::build::gradle::GradlePanel::new(weak.clone(), backend.clone(), load_changes.clone(), cx)
        });
        let maven = cx.new(|cx| {
            crate::lang::jvm::build::maven::MavenPanel::new(weak.clone(), backend.clone(), load_changes.clone(), cx)
        });
        tree.update(cx, |t, _| t.set_maven(maven.clone()));
        let sbt = cx.new(|cx| {
            crate::lang::jvm::build::sbt::SbtPanel::new(weak.clone(), backend.clone(), load_changes.clone(), cx)
        });
        let run_bar = cx.new(|cx| RunBar::new(run.clone(), weak.clone(), debugger.clone(), window, cx));
        let unity = cx.new(|_| crate::lang::dotnet::unity::UnityBar::new(backend.clone(), weak.clone()));
        let quick = cx.new(|cx| QuickOpen::new(backend.clone(), intel.clone(), window, cx));
        quick.update(cx, |q, _| {
            let editors = editors.clone();
            q.set_open_text(move |path, cx| {
                editors.read(cx).tabs().iter().find(|t| t.read(cx).path == path).map(|t| t.read(cx).text(cx))
            });
        });
        let everywhere =
            cx.new(|cx| crate::navigate::everywhere::Everywhere::new(backend.clone(), intel.clone(), window, cx));
        let git = cx.new(|cx| Git::new(weak.clone(), backend.clone(), cx));
        let sync_dialog = cx.new(|cx| SyncDialog::new(git.clone(), window, cx));
        let conflicts = cx.new(|cx| ConflictsDialog::new(git.clone(), cx));
        let gitlab = cx.new(|cx| crate::vcs::gitlab::GitLab::new(backend.clone(), editors.clone(), cx));
        let git_bar = cx.new(|cx| GitBar::new(git.clone(), window, cx));
        let project_widget = cx.new(|_| crate::shell::titlebar::ProjectWidget::new(weak.clone(), backend.clone()));
        let status_branch = cx.new(|cx| GitBar::new_up(git.clone(), window, cx));
        for bar in [&git_bar, &status_branch] {
            let badge =
                cx.new(|cx| crate::vcs::gitlab::commit_status::PipelineBadge::new(gitlab.clone(), git.clone(), cx));
            bar.update(cx, |b, cx| b.set_badge(badge.into(), cx));
            let (linked, ws) = (gitlab.clone(), weak.clone());
            bar.update(cx, |b, _| {
                b.add_action(crate::vcs::git::ExtraAction {
                    id: "git-act-gitlab-mr",
                    icon: "branch",
                    label: "Create Merge Request\u{2026}",
                    shown: std::rc::Rc::new(move |cx| linked.read(cx).link.is_some()),
                    run: std::rc::Rc::new(move |window, cx| {
                        ws.update(cx, |w, cx| w.show_create_merge_request(window, cx)).ok();
                    }),
                })
            });
        }
        let status_bar = cx.new(|cx| {
            crate::shell::statusbar::StatusBar::new(
                weak.clone(),
                editors.clone(),
                overlay.clone(),
                intel.clone(),
                status_branch.clone(),
                backend.clone(),
                window,
                cx,
            )
        });
        let search_panel = cx.new(|cx| SearchPanel::new(overlay.clone(), backend.clone(), intel.clone(), window, cx));
        let find_popup = cx.new(|cx| FindPopup::new(overlay.clone(), backend.clone(), intel.clone(), window, cx));
        for panel in [search_panel.clone(), find_popup.read(cx).panel().clone()] {
            panel.update(cx, |p, cx| p.set_editors(editors.clone(), cx));
        }
        let chooser = cx.new(|cx| crate::ui::chooser::Chooser::new(window, cx));
        let database = cx.new(|cx| crate::database::db::DatabasePanel::new(backend.clone(), overlay.clone(), cx));
        let remote_host = cx.new(|cx| crate::infra::deploy::RemoteHostPanel::new(backend.clone(), cx));
        let services = cx.new(|cx| crate::infra::services::ServicesPanel::new(backend.clone(), cx));
        let cargo = cx.new(|cx| crate::lang::rust::packages::cargo::CargoPanel::new(backend.clone(), window, cx));
        let ios_tools =
            cx.new(|cx| crate::lang::native::iostools::IosToolsPanel::new(weak.clone(), backend.clone(), cx));
        let npm_scripts = cx.new(|cx| crate::lang::web::npm::npmscripts::NpmPanel::new(run.clone(), weak.clone(), cx));
        let endpoints =
            cx.new(|cx| crate::http::endpoints::EndpointsPanel::new(backend.clone(), weak.clone(), window, cx));
        let unit_tests =
            cx.new(|cx| crate::lang::dotnet::unittests::UnitTestsPanel::new(backend.clone(), run.clone(), cx));
        let agent = cx.new(|cx| crate::ai::agent::AgentPanel::new(backend.clone(), overlay.clone(), window, cx));
        agent.update(cx, |a, cx| a.follow_editors(&editors, cx));
        let askpass = cx.new(|cx| crate::infra::askpass::Askpass::new(backend.clone(), window, cx));
        let panels: Vec<(ToolId, AnyView)> = vec![
            (ToolId::Cargo, cargo.clone().into()),
            (ToolId::NpmScripts, npm_scripts.clone().into()),
            (ToolId::IosTools, ios_tools.into()),
            (ToolId::Endpoints, endpoints.clone().into()),
            (ToolId::UnitTests, unit_tests.clone().into()),
            (ToolId::Project, tree.clone().into()),
            (
                ToolId::Structure,
                cx.new(|cx| crate::navigate::structure::StructurePanel::new(editors.clone(), window, cx)).into(),
            ),
            (
                ToolId::Bookmarks,
                cx.new(|cx| {
                    crate::navigate::bookmarks::BookmarksPanel::new(
                        editors.clone(),
                        bookmarks.clone(),
                        overlay.clone(),
                        breakpoints.clone(),
                        cx,
                    )
                })
                .into(),
            ),
            (
                ToolId::Hierarchy,
                cx.new(|cx| {
                    crate::navigate::hierarchy::HierarchyPanel::new(editors.clone(), backend.clone(), &intel, cx)
                })
                .into(),
            ),
            (ToolId::Commit, cx.new(|cx| CommitPanel::new(git.clone(), weak.clone(), window, cx)).into()),
            (
                ToolId::Git,
                cx.new(|cx| {
                    let mut log = LogPanel::new(git.clone(), weak.clone(), window, cx);
                    log.set_gitlab(gitlab.clone(), cx);
                    log
                })
                .into(),
            ),
            (
                ToolId::Problems,
                cx.new(|cx| ProblemsPanel::new(backend.clone(), intel.clone(), editors.clone(), cx)).into(),
            ),
            (
                ToolId::Todo,
                cx.new(|cx| crate::navigate::todo::TodoPanel::new(backend.clone(), editors.clone(), window, cx)).into(),
            ),
            (
                ToolId::Inspection,
                cx.new(|cx| {
                    crate::code::analysis::inspect::InspectPanel::new(
                        weak.clone(),
                        backend.clone(),
                        editors.clone(),
                        intel.clone(),
                        cx,
                    )
                })
                .into(),
            ),
            (
                ToolId::Coverage,
                cx.new(|cx| crate::exec::coverage::CoveragePanel::new(backend.clone(), editors.clone(), cx)).into(),
            ),
            (
                ToolId::PythonPackages,
                cx.new(|cx| {
                    let (b, e, o) = (backend.clone(), editors.clone(), overlay.clone());
                    crate::lang::py::packages::pypackages::PackagesPanel::new(b, e, o, weak.clone(), window, cx)
                })
                .into(),
            ),
            (
                ToolId::PythonConsole,
                cx.new(|cx| {
                    crate::lang::py::pyconsole::ConsolePanel::new(
                        backend.clone(),
                        editors.clone(),
                        weak.clone(),
                        window,
                        cx,
                    )
                })
                .into(),
            ),
            (
                ToolId::Plots,
                cx.new(|cx| crate::lang::py::plots::PlotsPanel::new(backend.clone(), weak.clone(), cx)).into(),
            ),
            (
                ToolId::Actions,
                cx.new(|cx| crate::vcs::github::actions::ActionsPanel::new(git.clone(), backend.clone(), cx)).into(),
            ),
            (
                ToolId::PullRequests,
                cx.new(|cx| {
                    crate::vcs::github::pulls::PullRequestsPanel::new(
                        git.clone(),
                        backend.clone(),
                        weak.clone(),
                        window,
                        cx,
                    )
                })
                .into(),
            ),
            (
                ToolId::FlutterProperties,
                cx.new(|cx| crate::lang::mobile::flutter::properties::Properties::new(editors.clone(), cx)).into(),
            ),
            (
                ToolId::LspConsole,
                cx.new(|cx| crate::code::lspconsole::LspConsolePanel::new(backend.clone(), &intel, cx)).into(),
            ),
            (ToolId::Search, search_panel.clone().into()),
            (ToolId::Database, database.clone().into()),
            (ToolId::RemoteHost, remote_host.clone().into()),
            (ToolId::Ports, cx.new(crate::infra::remote::PortsPanel::new).into()),
            (
                ToolId::JupyterVariables,
                cx.new(|cx| crate::lang::py::notebook::VariablesPanel::new(backend.clone(), cx)).into(),
            ),
            (ToolId::Agent, agent.clone().into()),
            (ToolId::Services, services.clone().into()),
            (ToolId::Terminal, term.clone().into()),
            (ToolId::Build, build.clone().into()),
            (ToolId::Gradle, gradle.clone().into()),
            (ToolId::Maven, maven.clone().into()),
            (ToolId::Sbt, sbt.clone().into()),
            (ToolId::Run, run.clone().into()),
            (
                ToolId::Debug,
                cx.new(|cx| DebugPanel::new(weak.clone(), debugger.clone(), breakpoints.clone(), window, cx)).into(),
            ),
        ];
        let interpreters = status_bar.read(cx).interpreters().downgrade();
        intel.update(cx, |i, _| i.interpreters = Some(interpreters));
        let rubies = status_bar.read(cx).rubies().clone();
        let subscriptions = vec![
            cx.subscribe_in(&agent, window, |this, _, event, window, cx| this.agent_event(event, window, cx)),
            cx.subscribe_in(&services, window, |this, _, event, window, cx| this.services_event(event, window, cx)),
            cx.subscribe_in(
                &remote_host,
                window,
                |this, _, event: &crate::infra::deploy::RemoteHostEvent, window, cx| {
                    use crate::infra::deploy::RemoteHostEvent as E;
                    match event {
                        E::Configure => this.deployment_configuration(window, cx),
                        E::Load(server) => this.remote_host_load(server.clone(), window, cx),
                        E::Open(server, entry) => this.remote_host_open(server.clone(), entry.clone(), window, cx),
                        E::Compare(..) | E::Sync(..) | E::Terminal(..) => this.remote_host_action(event, window, cx),
                    }
                },
            ),
            cx.subscribe_in(&database, window, |this, _, event: &crate::database::db::DatabaseEvent, window, cx| {
                match event {
                    crate::database::db::DatabaseEvent::OpenConsole(source) => {
                        this.open_db_console(source.clone(), window, cx)
                    }
                    crate::database::db::DatabaseEvent::OpenDdl(source, schema, table) => {
                        this.open_db_ddl(source.clone(), schema.clone(), table.clone(), window, cx)
                    }
                    crate::database::db::DatabaseEvent::OpenTable(source, schema, table, column) => {
                        this.open_db_table(source.clone(), schema.clone(), table.clone(), window, cx);
                        let key = crate::database::db::table_key(&source.id, schema, table);
                        if let Some(column) = column.clone()
                            && let Some(view) = this.editors.read(cx).extra(&key)
                            && let Ok(view) = view.downcast::<crate::database::db::TableView>()
                        {
                            view.update(cx, |v, cx| v.show_column(column, cx));
                        }
                    }
                }
            }),
            // A change of the project Ruby starts a new IRB on it.
            cx.subscribe(&rubies, |this, _, event: &crate::lang::ruby::rubies::RubiesEvent, cx| {
                if let crate::lang::ruby::rubies::RubiesEvent::Selected(_) = event {
                    crate::lang::ruby::irb::restart_if_running(this, cx);
                }
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                if let WindowBounds::Windowed(b) = window.window_bounds() {
                    let f = |p: Pixels| f32::from(p);
                    this.window_place = Some([f(b.origin.x), f(b.origin.y), f(b.size.width), f(b.size.height)]);
                    this.schedule_session_save(cx);
                }
            }),
            cx.subscribe_in(&tree, window, |this, _, event: &TreeEvent, window, cx| match event {
                // A V8 CPU profile or JFR recording opens in a Profiler tab, as File › Open Profiler Snapshot does.
                TreeEvent::Open(path) if path.extension().is_some_and(|e| e == "cpuprofile" || e == "jfr") => {
                    crate::exec::profiler::open_snapshot(this, path.clone(), cx)
                }
                TreeEvent::Open(path) => this.open_file(path.clone(), None, window, cx),
                TreeEvent::InFile(path, command) => this.in_file(path.clone(), *command, window, cx),
                TreeEvent::Preview(path) => {
                    this.editors.update(cx, |area, cx| area.open_preview(path.clone(), window, cx));
                    let focus = this.tree.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }
                TreeEvent::Peek(path) => {
                    this.editors.update(cx, |area, cx| area.peek(path.clone(), window, cx));
                    let focus = this.tree.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }
                TreeEvent::Usages(title, places) => {
                    this.intel.update(cx, |i, cx| i.references(title.clone(), places.clone(), cx));
                }
                TreeEvent::Git(crate::project::tree::GitCommand::History, paths) => {
                    if let Some(path) = paths.first() {
                        this.show_file_history(path.clone(), cx);
                    }
                }
                TreeEvent::Git(crate::project::tree::GitCommand::LocalHistory, paths) => {
                    if let Some(path) = paths.first() {
                        this.open_local_history(path.clone(), window, cx);
                    }
                }
                TreeEvent::Git(crate::project::tree::GitCommand::Compare, paths) => {
                    let (ws, paths) = (cx.weak_entity(), paths.clone());
                    window.defer(cx, move |window, cx| {
                        ws.update(cx, |w, cx| w.compare_with_revision(paths, window, cx)).ok();
                    });
                }
                TreeEvent::Git(crate::project::tree::GitCommand::Svn(command), paths) => {
                    let (ws, command, paths) = (cx.weak_entity(), *command, paths.clone());
                    window.defer(cx, move |window, cx| {
                        ws.update(cx, |w, cx| w.svn_command(command, paths, window, cx)).ok();
                    });
                }
                TreeEvent::Git(crate::project::tree::GitCommand::PutLabel, _) => this.put_label(window, cx),
                TreeEvent::Git(command, paths) => {
                    let (git, paths) = (this.git(cx), paths.clone());
                    let command = *command;
                    window.defer(cx, move |window, cx| {
                        git.update(cx, |g, cx| match command {
                            crate::project::tree::GitCommand::Add => g.stage(paths, cx),
                            crate::project::tree::GitCommand::Unstage => g.unstage(paths, cx),
                            crate::project::tree::GitCommand::Rollback => g.confirm_rollback(paths, window, cx),
                            crate::project::tree::GitCommand::History
                            | crate::project::tree::GitCommand::Compare
                            | crate::project::tree::GitCommand::Svn(_)
                            | crate::project::tree::GitCommand::LocalHistory
                            | crate::project::tree::GitCommand::PutLabel => {}
                        })
                    })
                }
                TreeEvent::Created(paths) => this.git_created(paths.clone(), true, window, cx),
                TreeEvent::Deleted(paths) => this.git_created(paths.clone(), false, window, cx),
                TreeEvent::CompareFiles(paths) => this.compare_files(paths.clone(), window, cx),
                TreeEvent::CompareDirectories(left, right) => {
                    let (left, right) = (left.clone(), right.clone());
                    let ws = cx.weak_entity();
                    window.defer(cx, move |window, cx| {
                        ws.update(cx, |w, cx| w.compare_directories(left, right, window, cx)).ok();
                    });
                }
                TreeEvent::OpenProject(dir) => this.open_project(dir.clone(), None, window, cx),
                TreeEvent::SendToAgent(paths) => this.send_to_agent(Some(paths.clone()), window, cx),
                TreeEvent::Terminal(dir) => {
                    this.show_tool(ToolId::Terminal, cx);
                    let dir = dir.clone();
                    this.in_terminal_window(window, cx, move |t, window, cx| t.new_tab_in(None, Some(dir), window, cx));
                }
                TreeEvent::Run(config) => {
                    let config = this.listed(config, cx);
                    this.when_node_known(config, ToolId::Run, cx, |this, config, cx| this.run_config(config, cx))
                }
                TreeEvent::ExternalTool(tool, path) => this.run_external_tool_on(tool, Some(path.clone()), cx),
                TreeEvent::GoModule(op, path) => this.go_module(*op, path.clone(), window, cx),
                TreeEvent::Debug(config) => {
                    let config = this.listed(config, cx);
                    this.when_node_known(config, ToolId::Debug, cx, Self::debug_config)
                }
                TreeEvent::NewResourceBundle(folder) => {
                    crate::lang::jvm::java::resbundle::open(this, folder.clone(), window, cx);
                }
                TreeEvent::ChooseRustParent { module, body, parents, dir } => {
                    let label = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().into_owned());
                    let items = parents.iter().filter_map(label).map(crate::ui::chooser::Item::new).collect();
                    let (tree, module, body) = (this.tree.clone(), module.clone(), body.clone());
                    let (parents, dir) = (parents.clone(), dir.clone());
                    let pick = move |picked, window: &mut Window, cx: &mut App| {
                        let crate::ui::chooser::Picked::Item(i) = picked else { return };
                        let (module, body, parent) = (module.clone(), body.clone(), parents[i].clone());
                        let dir = dir.clone();
                        tree.update(cx, |t, cx| t.create_rust_module(module, body, parent, dir, window, cx));
                    };
                    let title = crate::app::locale::text("Choose Parent Module");
                    this.chooser().clone().update(cx, |c, cx| {
                        c.show(title, crate::app::locale::text("Module"), items, false, pick, window, cx)
                    });
                }
                TreeEvent::NewCrate { workspace, folder } => {
                    this.new_cargo_crate(workspace.clone(), folder.clone(), window, cx)
                }
                TreeEvent::SwiftPackage(operation, path) => this.swift_package(*operation, Some(path.clone()), cx),
                TreeEvent::InstallDependencies(path) => {
                    crate::project::installdeps::start(this, Some(path.clone()), cx)
                }
                TreeEvent::AddDotnetProject(place) => this.add_dotnet_project(place.clone(), window, cx),
                TreeEvent::SolutionFolder(operation, place) => {
                    crate::lang::dotnet::solutionfolders::run(this, *operation, place.clone(), window, cx)
                }
                TreeEvent::Dotnet(command, path) => {
                    crate::lang::dotnet::dotnetcmds::run(this, *command, Some(path.clone()), window, cx)
                }
                TreeEvent::SyncRequirements(path) => {
                    crate::lang::py::packages::reqsync::start(this, Some(path.clone()), window, cx)
                }
                TreeEvent::XcodeContainer { path, delete_derived_data } => {
                    use crate::exec::run::xcode::Operation;
                    let action = if *delete_derived_data { Operation::Delete } else { Operation::Clean };
                    let run = this.run_bar.read(cx).run().clone();
                    let path = path.clone();
                    cx.defer(move |cx| run.update(cx, |r, cx| r.xcode_action_on(action, Some(&path), cx)));
                }
            }),
            cx.subscribe_in(
                &cargo,
                window,
                |this, _, event: &crate::lang::rust::packages::cargo::CargoEvent, window, cx| match event {
                    crate::lang::rust::packages::cargo::CargoEvent::Run(config) => {
                        let run = this.run_bar.read(cx).run().clone();
                        this.show_tool(ToolId::Run, cx);
                        let config = (**config).clone();
                        cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
                    }
                    crate::lang::rust::packages::cargo::CargoEvent::Debug(config) => {
                        let debugger = this.debugger.clone();
                        let config = (**config).clone();
                        cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
                    }
                    crate::lang::rust::packages::cargo::CargoEvent::Open(path) => {
                        let path = path.clone();
                        this.intel.update(cx, |i, cx| i.open(path, None, cx));
                    }
                    crate::lang::rust::packages::cargo::CargoEvent::SourceElsewhere => {
                        this.notify(Level::Info, crate::backend::NOT_HERE, cx)
                    }
                    crate::lang::rust::packages::cargo::CargoEvent::SelectMember => {
                        this.notify(Level::Info, "Select a workspace member in the Cargo window", cx)
                    }
                    crate::lang::rust::packages::cargo::CargoEvent::PublishOrder(package, plan) => {
                        this.show_publish_order(package.clone(), (**plan).clone(), window, cx)
                    }
                },
            ),
            cx.subscribe_in(
                &endpoints,
                window,
                |this, _, event: &crate::http::endpoints::EndpointsEvent, window, cx| {
                    this.endpoints_event(event, window, cx)
                },
            ),
            cx.subscribe(
                &npm_scripts,
                |this, _, event: &crate::lang::web::npm::npmscripts::NpmEvent, cx| match event {
                    crate::lang::web::npm::npmscripts::NpmEvent::Run(config) => {
                        let run = this.run_bar.read(cx).run().clone();
                        this.show_tool(ToolId::Run, cx);
                        let config = (**config).clone();
                        cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
                    }
                    crate::lang::web::npm::npmscripts::NpmEvent::Debug(config) => {
                        let debugger = this.debugger.clone();
                        let config = (**config).clone();
                        cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
                    }
                    crate::lang::web::npm::npmscripts::NpmEvent::Open(path, at) => {
                        let (path, at) = (path.clone(), *at);
                        this.intel.update(cx, |i, cx| i.open(path, at, cx));
                    }
                },
            ),
            cx.subscribe(&unit_tests, |this, _, event: &crate::lang::dotnet::unittests::UnitTestsEvent, cx| {
                use crate::lang::dotnet::unittests::UnitTestsEvent as Event;
                match event {
                    Event::Run(configs) => {
                        let run = this.run_bar.read(cx).run().clone();
                        this.show_tool(ToolId::Run, cx);
                        let configs = configs.clone();
                        cx.defer(move |cx| run.update(cx, |r, cx| r.start_each(configs, cx)));
                    }
                    Event::Debug(config) => this.debug_config((**config).clone(), cx),
                    Event::Coverage(config) => crate::exec::coverage::run(this, (**config).clone(), cx),
                    Event::Open(path, at) => {
                        let (path, at) = (path.clone(), *at);
                        this.intel.update(cx, |i, cx| i.open(path, at, cx));
                    }
                    Event::Tell(text) => this.notify(Level::Info, text.clone(), cx),
                }
            }),
            cx.subscribe(&git, |this, _, event: &crate::vcs::git::GitEvent, cx| match event {
                crate::vcs::git::GitEvent::Pushed(target) => this.offer_merge_request(target.clone(), cx),
                crate::vcs::git::GitEvent::CommittedClean(paths) => {
                    this.editors.update(cx, |a, cx| a.close_committed_diffs(paths, cx))
                }
                crate::vcs::git::GitEvent::RemotesChanged => this.gitlab.update(cx, |g, cx| g.reload(cx)),
                crate::vcs::git::GitEvent::Committed => this.agent_panel().update(cx, |p, cx| p.load_strip(cx)),
                _ => {}
            }),
            cx.subscribe_in(&welcome, window, |this, _, event: &WelcomeEvent, window, cx| match event {
                WelcomeEvent::Browse => this.browse(window, cx),
                WelcomeEvent::Remote => crate::infra::remote::open(cx),
                WelcomeEvent::TrustedLocations => this.manage_trusted_locations(window, cx),
                WelcomeEvent::NewProject => this.new_project(window, cx),
                WelcomeEvent::NewPythonProject => this.new_python_project(window, cx),
                WelcomeEvent::Clone => {
                    this.get_from_vcs(window, cx);
                }
                WelcomeEvent::Open(path) => this.open_project(path.clone(), None, window, cx),
            }),
            cx.subscribe_in(&backend.events.clone(), window, |this, _, event: &BackendEvent, window, cx| {
                if let BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) = event {
                    if !created.is_empty() || !removed.is_empty() {
                        this.check_bookmarks(cx);
                    }
                    // The unmodified tabs of removed files close; a path that is back (an atomic save) keeps its tab.
                    let back: Vec<PathBuf> = created.iter().chain(modified).map(|p| p.to_path_buf()).collect();
                    // Java conversion removes the source before its callback can report warnings and open
                    // the Kotlin file. Only suppress the watcher close, not an explicit close or project switch.
                    let open: Vec<PathBuf> = this
                        .editors
                        .read(cx)
                        .tabs()
                        .iter()
                        .map(|tab| tab.read(cx))
                        .filter(|view| !view.converting_to_kotlin)
                        .map(|view| view.path.clone())
                        .collect();
                    let manifests: Vec<PathBuf> =
                        back.iter().filter(|p| ide_buildfiles::npminstall::watched(p)).cloned().collect();
                    if !manifests.is_empty() {
                        this.check_npm_install(Some(manifests), cx);
                    }
                    for gone in removed.iter().filter(|g| open.iter().any(|t| t.starts_with(&***g))) {
                        // A folder that is back (replaced as a whole) may lack files that have a tab.
                        for tab in open
                            .iter()
                            .filter(|t| t.starts_with(&**gone) && !back.contains(t) && !this.backend.exists(t))
                        {
                            this.editors.update(cx, |a, cx| a.forget_under(tab, window, cx));
                        }
                    }
                }
                if let BackendEvent::Ide(IdeEvent::ExcludedDirsChanged { dirs }) = event {
                    // Only the folders are reported, a build changes thousands of files in them: look for the open files.
                    let gone: Vec<PathBuf> = {
                        let tabs = this.editors.read(cx).tabs().iter().map(|tab| tab.read(cx));
                        tabs.filter(|v| !v.converting_to_kotlin && dirs.iter().any(|d| v.path.starts_with(&**d)))
                            .map(|v| v.path.clone())
                            .collect()
                    };
                    for tab in gone.iter().filter(|p| !this.backend.exists(p)) {
                        this.editors.update(cx, |a, cx| a.forget_under(tab, window, cx));
                    }
                }
                this.on_backend(event, window, cx)
            }),
            cx.observe_in(&editors, window, |this, editors, window, cx| {
                if let Some(view) = editors.read(cx).active().cloned() {
                    let run = this.run_bar.read(cx).run().clone();
                    view.update(cx, |v, cx| crate::edit::paint::decor::adopt_runs(v, &run, cx));
                }
                let path = editors.read(cx).active().map(|v| v.read(cx).path.clone());
                // Restoring a layout changes focus several times while files open. This also
                // covers the final notification, when the last open has already finished.
                if this.contexts.switching_layout {
                    this.contexts.switching_layout = editors.read(cx).restoring();
                } else if path.is_some() && path != this.recent_marked {
                    this.save_on_switch(this.recent_marked.clone(), cx);
                }
                this.mark_recent(path.clone(), cx);
                this.tree.update(cx, |t, cx| t.follow(path, window, cx));
                this.schedule_mcp_report(window, cx);
                this.track_plugin_editors(cx);
                cx.notify()
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.gfx.activation(window, cx);
                this.schedule_mcp_report(window, cx);
                let files = this.files_settings();
                this.plugin_window_active(window.is_window_active(), cx);
                if window.is_window_active() {
                    this.tree.update(cx, |t, cx| t.refresh_linked(cx));
                    crate::shell::entry::filelinks::front(this.project.as_ref().map(|p| p.root.as_path()), cx);
                    this.sync_mode_menus(cx);
                    crate::plugins::ui::sync_tools_menu(&this.backend, true, cx);
                    if files.sync_on_focus {
                        this.sync_from_disk(cx);
                    }
                    this.recheck_editor_servers(cx);
                } else {
                    if files.auto_save {
                        this.editors.update(cx, |e, cx| e.save_all(cx));
                    }
                    this.save_session(cx);
                }
            }),
            cx.observe_keystrokes(|this, ev, _, _| {
                this.double_shift.key(&ev.keystroke.key);
                this.double_ctrl.key(&ev.keystroke.key);
            }),
            cx.observe(&overlay, |_, _, cx| cx.notify()),
            cx.observe(&quick, |_, _, cx| cx.notify()),
            cx.observe(&everywhere, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &everywhere,
                window,
                |this, _, event: &crate::navigate::everywhere::TogglePlugin, window, cx| {
                    this.toggle_plugin(&event.0, window, cx)
                },
            ),
            cx.observe(&find_popup, |_, _, cx| cx.notify()),
            cx.subscribe_in(&find_popup, window, |this, popup, _: &PopupEvent, window, cx| {
                let from = popup.read(cx).panel().clone();
                this.show_tool(ToolId::Search, cx);
                this.search_panel.update(cx, |p, cx| p.adopt(&from, window, cx));
            }),
            cx.observe(&run, |this, run, cx| {
                for view in this.editors.read(cx).tabs().to_vec() {
                    view.update(cx, |v, cx| crate::edit::paint::decor::refresh_states(v, &run, cx));
                }
                cx.notify()
            }),
            cx.observe_in(&git, window, |this, git, window, cx| {
                this.branch_changed(git, window, cx);
            }),
            cx.observe(&git, {
                let mut stamp = None;
                move |this, git, cx| {
                    let g = git.read(cx);
                    let now = Some((g.revision, g.changes.len(), g.repo));
                    let svn = g.svn_roots();
                    if stamp != now {
                        stamp = now;
                        let changes = g.changes.clone();
                        this.tree.update(cx, |t, cx| t.set_status(&changes, cx));
                        this.editors.update(cx, |a, cx| a.set_status(&changes, cx));
                        let changed = crate::exec::coverage::changed_files(git.read(cx));
                        this.coverage().update(cx, |c, cx| c.set_changes(changed, cx));
                    }
                    let branches = &git.read(cx).root_branches;
                    if *branches != this.tree.read(cx).root_branches {
                        let branches = branches.clone();
                        this.tree.update(cx, |t, cx| t.set_root_branches(branches, cx));
                    }
                    this.tree.update(cx, |t, _| t.set_svn_roots(svn));
                    cx.notify()
                }
            }),
            cx.subscribe_in(&reviews, window, |this, _, event, window, cx| this.review_event(event, window, cx)),
            cx.subscribe(&load_changes, |this, _, event: &crate::lang::jvm::build::loadchanges::LoadRequested, cx| {
                match event.0 {
                    crate::lang::jvm::build::loadchanges::LoadTool::Maven => {
                        this.maven.update(cx, |m, cx| m.reload(cx))
                    }
                    crate::lang::jvm::build::loadchanges::LoadTool::Sbt => this.sbt.update(cx, |s, cx| s.reload(cx)),
                    crate::lang::jvm::build::loadchanges::LoadTool::Gradle => {
                        let build = event.1.clone();
                        this.gradle.update(cx, |g, cx| g.reload(build, cx))
                    }
                }
            }),
            cx.subscribe_in(&intel, window, |this, _, event: &IntelEvent, window, cx| match event {
                IntelEvent::Open(path, _)
                    if this.backend.is_dir(path) || crate::project::librarypath::is_archive_dir(path) =>
                {
                    this.open_folder(path.clone(), window, cx)
                }
                IntelEvent::Open(path, pos) => this.open_file(path.clone(), *pos, window, cx),
                IntelEvent::Reveal(path, pos) => {
                    this.editors.update(cx, |area, cx| area.reveal_source(path.clone(), *pos, window, cx))
                }
                IntelEvent::OpenReadOnly(path, pos) => {
                    this.open_file(path.clone(), *pos, window, cx);
                    this.with_synced_view(
                        path.clone(),
                        true,
                        window,
                        cx,
                        |view, _, cx| view.update(cx, |v, cx| v.set_read_only(true, cx)),
                        |_| {},
                    );
                }
                IntelEvent::Show(tool) => this.show_tool(*tool, cx),
                IntelEvent::ShowInDatabase(node) => this.show_in_database(node.clone(), cx),
                IntelEvent::QuickFixes(path, pos) => {
                    this.open_file(path.clone(), Some(*pos), window, cx);
                    if crate::lang::py::notebook::cell_target(path).is_some() {
                        return;
                    }
                    let pos = *pos;
                    this.when_synced(path.clone(), window, cx, move |view, window, cx| {
                        view.update(cx, |v, cx| {
                            if v.fixes_current(pos, cx) {
                                v.show_quick_fixes(window, cx)
                            } else {
                                v.say(
                                    Level::Info,
                                    "The problem is out of date: the file changed since it was reported".into(),
                                    cx,
                                )
                            }
                        })
                    })
                }
                IntelEvent::Usages(path, at) => {
                    let view = this.editors.read(cx).tabs().iter().find(|t| t.read(cx).path == *path).cloned();
                    match view {
                        Some(view) => view.update(cx, |v, cx| v.show_usages(*at, window, cx)),
                        None => this.open_file(path.clone(), Some(*at), window, cx),
                    }
                }
                IntelEvent::Pick(title, items) => {
                    let items = items.iter().map(|(label, path, pos)| lsp::pick_item(label, path, *pos)).collect();
                    this.quick.update(cx, |q, cx| q.pick(title.clone(), items, window, cx));
                }
                IntelEvent::PickItems(title, items) => {
                    this.quick.update(cx, |q, cx| q.pick(title.clone(), items.clone(), window, cx));
                }
                IntelEvent::Diagnostics(path, _) => {
                    this.post_plugin_event(ide_plugin::WorkbenchEvent::ProblemsChanged, cx);
                    this.plugin_problems_changed(path, cx);
                    if let Some(changed) = &mut this.mcp_problems {
                        changed.insert(path.clone());
                    }
                    this.schedule_mcp_problems(cx);
                    cx.notify()
                }
                _ => {}
            }),
            cx.subscribe_in(&editors, window, |this, _, event: &AreaEvent, window, cx| {
                if matches!(event, AreaEvent::Changed)
                    && this.contexts.awaiting_layout
                    && !this.editors.read(cx).restoring()
                {
                    this.branch_changed(this.git(cx), window, cx);
                }
                match event {
                    AreaEvent::Http { path, text, index } => {
                        let source =
                            crate::http::httpclient::Source { path: path.clone(), text: text.clone(), index: *index };
                        this.http.pending = Some(source);
                    }
                    AreaEvent::Command(launch) => this.run_command_line(launch.clone(), window, cx),
                    AreaEvent::Endpoint(endpoint) => this.url_actions((**endpoint).clone(), window, cx),
                    AreaEvent::UrlRequest(url) => this.generate_url_request(url, window, cx),
                    AreaEvent::Assembly(path) => this.assembly_pending = Some(path.clone()),
                    AreaEvent::LargeTable(path) => this.large_table_pending = Some(path.clone()),
                    AreaEvent::TextMoved(path, by) => {
                        let popup = this.find_popup.read(cx).panel().clone();
                        for panel in [this.search_panel.clone(), popup] {
                            panel.update(cx, |p, cx| p.follow_edit(path, by, cx));
                        }
                    }
                    AreaEvent::Edited { path, base_version, version, changes } => {
                        this.plugin_document_changed(path, *base_version, *version, changes, cx)
                    }
                    AreaEvent::Saved(path) => {
                        let path = path.to_string_lossy().into_owned();
                        this.post_plugin_event(ide_plugin::WorkbenchEvent::FileSaved(path), cx)
                    }
                    AreaEvent::Notebook(path) => this.notebook_pending = Some(path.clone()),
                    AreaEvent::Run(config) => {
                        let config = this.listed(config, cx);
                        if config.kind == "just" && this.ask_recipe(&config, window, cx) {
                            return;
                        }
                        this.when_node_known(config, ToolId::Run, cx, |this, config, cx| this.run_config(config, cx))
                    }
                    AreaEvent::Coverage(config) => {
                        let config = (**config).clone();
                        crate::exec::coverage::run(this, config, cx);
                    }
                    AreaEvent::Profile(config) => {
                        let config = (**config).clone();
                        crate::exec::profiler::run(this, config, ide_profiler::ProfileMode::Cpu, cx);
                    }
                    AreaEvent::Debug(config) => {
                        let config = this.listed(config, cx);
                        this.when_node_known(config, ToolId::Debug, cx, Self::debug_config)
                    }
                    AreaEvent::DartSaved(path) => {
                        if this.backend.effective().debugger.flutter_hot_reload_on_save
                            && !this.intel().read(cx).has_errors(path)
                        {
                            let run = this.run_bar().read(cx).run().clone();
                            run.update(cx, |r, cx| r.flutter_restart(false, true, cx));
                            this.debugger().update(cx, |d, cx| d.flutter_restart(false, true, cx));
                        }
                    }
                    AreaEvent::IgnoreSaved(path) => this.offer_unstage_ignored(path.clone(), cx),
                    AreaEvent::SwiftPackage(operation, path) => this.swift_package(*operation, Some(path.clone()), cx),
                    AreaEvent::InstallDependencies(path) => {
                        crate::project::installdeps::start(this, Some(path.clone()), cx)
                    }
                    AreaEvent::SyncRequirements(path) => {
                        crate::lang::py::packages::reqsync::start(this, Some(path.clone()), window, cx)
                    }
                    AreaEvent::Diff(path, line) => this.open_diff_at(path.clone(), Some(*line), cx),
                    AreaEvent::StageHunk(path, start, lines) => {
                        let (path, start, lines) = (path.clone(), *start, *lines);
                        let git = this.git(cx);
                        cx.defer(move |cx| git.update(cx, |g, cx| g.stage_lines(path, start, lines, cx)));
                    }
                    AreaEvent::CommitHunk(shown) => {
                        let shown = shown.as_ref().clone();
                        let git = this.git(cx);
                        // The dialog belongs to this workspace, which is being updated here.
                        window
                            .defer(cx, move |window, cx| git.update(cx, |g, cx| g.ask_commit_hunk(shown, window, cx)));
                    }
                    AreaEvent::FileUsages(path) => {
                        let path = path.clone();
                        this.tree.update(cx, |t, cx| t.find_usages(path, window, cx));
                    }
                    AreaEvent::Created(path) => this.git_created(vec![path.clone()], true, window, cx),
                    AreaEvent::AgentTaskCommand(task, command) => {
                        this.agent_panel().update(cx, |a, cx| a.task_command(task, *command, window, cx));
                    }
                    AreaEvent::Changed => this.schedule_session_save(cx),
                    AreaEvent::UndoFileMove(_) => {}
                }
                cx.notify()
            }),
            cx.observe_in(&overlay, window, |this, _, window, cx| this.next_plugin_prompt(window, cx)),
            cx.observe(&tree, |this, _, cx| this.track_plugin_tree(cx)),
            cx.subscribe(&plugin_navigation, |this, _, event, cx| this.on_navigation(event, cx)),
            cx.observe(&debugger, |this, _, cx| this.check_plugin_debugs(cx)),
            cx.observe_in(&chooser, window, |this, _, window, cx| this.next_plugin_prompt(window, cx)),
            cx.on_focus_lost(window, |this, window, cx| {
                if let Some(view) = this.editors.read(cx).active().cloned() {
                    view.update(cx, |v, cx| v.request_focus(cx));
                }
                this.focus.focus(window, cx);
            }),
        ];
        let assistant = Backend::appearance(cx).map(|a| a.presentation_assistant).unwrap_or_default();
        let mut this = Self {
            focus: cx.focus_handle(),
            tool_focus: ToolId::ALL.into_iter().map(|t| (t, cx.focus_handle())).collect(),
            hidden: Default::default(),
            title: String::new(),
            quick_list: None,
            backend,
            intel,
            tool_prompts,
            own_background: None,
            breakpoints,
            debugger,
            recovery,
            project: None,
            claim: None,
            remote: None,
            remote_secret: cx.new(|cx| InputState::new(window, cx).masked(true)),
            loading: false,
            pending: Vec::new(),
            welcome,
            tree,
            editors,
            overlay,
            run_bar,
            unity,
            build,
            gradle,
            maven,
            sbt,
            load_changes,
            reviews,
            term,
            detached_terminal: None,
            side_split: cx.new(|_| ResizableState::default()),
            low_split: cx.new(|_| ResizableState::default()),
            bottom_split: cx.new(|_| ResizableState::default()),
            sizes: [None; 3],
            sizes_pending: [None; 3],
            laid_out: [false; 3],
            quick,
            everywhere,
            find_popup: find_popup.clone(),
            chooser,
            plugin_prompts: Default::default(),
            reviewed_programs: Default::default(),
            plugin_navigation,
            plugin_events: crate::plugins::events::Events::new(window.is_window_active()),
            plugin_debugs: Vec::new(),
            http: Default::default(),
            clients_pending: None,
            notebook_pending: None,
            assembly_pending: None,
            large_table_pending: None,
            scripts_waiting: HashSet::new(),
            go_jet: Default::default(),
            search_panel: search_panel.clone(),
            double_shift: Default::default(),
            double_ctrl: Default::default(),
            git_bar,
            sync_dialog,
            gitlab,
            gitlab_dialogs: GitLabDialogs::default(),
            conflicts,
            project_widget,
            status_bar,
            status_branch,
            panels,
            left: Some(ToolId::Project),
            left_low: None,
            right: None,
            bookmark_check: None,
            bookmarks_popup: None,
            bookmarks: bookmarks.clone(),
            marked_files,
            pinned: ToolId::PINNED.into_iter().collect(),
            plugin_tools: Vec::new(),
            review_ids: HashMap::new(),
            plugin_panels: HashMap::new(),
            view_badges: HashMap::new(),
            hidden_tools: Default::default(),
            absent_tools: Default::default(),
            more: None,
            stripe_menu: None,
            gear: None,
            trust_dialog: None,
            publish_order: None,
            publish_restore: None,
            main_menu: Default::default(),
            deploy_dialog: None,
            passwords: Vec::new(),
            storing_servers: 0,
            askpass,
            deploy_restore: None,
            trust_question: None,
            whats_new: None,
            mcp_confirm: None,
            mcp_queue: Vec::new(),
            python_project: None,
            new_crate: None,
            export_html: None,
            mcp_reported: None,
            mcp_report: None,
            mcp_watch: None,
            mcp_problems: None,
            mcp_problems_report: None,
            mcp_last_text: None,
            whats_new_pending: false,
            welcome_plugins: None,
            plugins_subscription: None,
            toolbar_menu: None,
            toolbar_dialog: None,
            recent: None,
            recent_marked: None,
            maximized: None,
            options_menu: None,
            window_place: None,
            bottom: None,
            session_root: None,
            sharing: None,
            contexts: contexts::Tracker::default(),
            new_project: None,
            session_task: None,
            _subscriptions: subscriptions,
            agent_tabs: HashMap::new(),
            agent_balloons: HashMap::new(),
            gfx: crate::ui::gfx::Quiet::default(),
            view_mode: crate::shell::modes::Mode::Normal,
            presentation_zoom: None,
            assistant_on: assistant.enabled,
            assistant_seconds: assistant.duration_seconds,
            presented: None,
            presented_count: 0,
        };
        crate::shell::modes::set_assistant(assistant.enabled);
        crate::edit::vim::install(cx);
        // Every window hears every keystroke: the assistant shows only those typed in its own window.
        let own = window.window_handle();
        this.watch_terminal(own, cx);
        this._subscriptions.push(cx.observe_keystrokes(move |this, event, window, cx| {
            let Some(action) = event.action.as_ref().filter(|_| window.window_handle() == own) else { return };
            let keystroke = crate::shell::ctxmenu::keystroke_label(&event.keystroke);
            this.plugin_action(action.as_ref(), keystroke.clone(), cx);
            this.present(action.as_ref(), Some(keystroke), cx);
        }));
        let git = this.git(cx);
        this._subscriptions.push(cx.observe_in(&git, window, |this, _, window, cx| this.update_title(window, cx)));
        window.focus(&this.focus, cx);
        let weak = cx.entity().downgrade();
        window
            .observe_window_visibility({
                let weak = weak.clone();
                move |visibility, window, cx| {
                    weak.update(cx, |this, cx| this.gfx.visibility(visibility, window, cx)).ok();
                }
            })
            .detach();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.should_close(window, cx)).unwrap_or(true)
        });
        let me = (window.window_handle(), cx.weak_entity());
        let windows = cx.default_global::<Windows>();
        windows.list.retain(|(_, w)| w.upgrade().is_some());
        windows.list.push(me);
        cx.defer(reported::show_kept_files);
        cx.on_release(move |this, cx| {
            crate::edit::recorder::release(own, cx);
            if this.presentation_zoom.is_some() {
                crate::shell::modes::leave_presentation();
            }
            this.close_detached_terminal(cx);
            crate::plugins::ui::forget(&this.backend.window, cx);
            this.backend.close_window(cx)
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            this.save_session(cx);
            this.editors.update(cx, |a, cx| a.flush_recovery(cx));
            let recovery = this.recovery.clone();
            async move {
                recovery.sync(RECOVERY_LIMIT);
            }
        })
        .detach();
        if let Some(start) = start {
            let (root, file) = resolve_start(start);
            this.claim = Some(canonical(&root));
            let workspace = cx.entity();
            window.defer(cx, move |window, cx| {
                workspace.update(cx, |w, cx| w.open_project(root, file, window, cx));
            });
        }
        this
    }

    pub fn project(&self) -> Option<&ProjectState> {
        self.project.as_ref()
    }

    /// A configuration from the gutter or a context menu, or the listed one that runs the same thing.
    fn listed(&self, config: &ide_run::RunConfig, cx: &App) -> ide_run::RunConfig {
        let run = self.run_bar.read(cx).run().read(cx);
        run.same_as_listed(config).unwrap_or_else(|| config.clone())
    }

    /// Asks for what a recipe of the open justfile can't run without; `false` when it needs nothing.
    fn ask_recipe(&mut self, config: &ide_run::RunConfig, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use crate::lang::config::justfile;
        let Some(view) = self.active_editor(cx).filter(|v| justfile::is_justfile(&v.read(cx).name())) else {
            return false;
        };
        let needed = justfile::missing_arguments(config, &view.read(cx).text(cx));
        if needed.is_empty() {
            return false;
        }
        let this = cx.weak_entity();
        let overlay = self.overlay.clone();
        justfile::ask_arguments(config.clone(), needed, &overlay, window, cx, move |config, _, cx| {
            this.update(cx, |this, cx| {
                this.when_node_known(config, ToolId::Run, cx, |this, config, cx| this.run_config(config, cx))
            })
            .ok();
        });
        true
    }

    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    pub fn tool_prompts(&self) -> &Entity<crate::code::toolprompt::ToolPrompts> {
        &self.tool_prompts
    }

    pub fn intel(&self) -> &Entity<Intel> {
        &self.intel
    }

    pub fn debugger(&self) -> &Entity<Debugger> {
        &self.debugger
    }

    pub fn breakpoints(&self) -> &Entity<Breakpoints> {
        &self.breakpoints
    }

    pub fn marked_files(&self) -> &Entity<crate::navigate::markedfiles::MarkedFiles> {
        &self.marked_files
    }

    pub fn tree(&self) -> &Entity<Tree> {
        &self.tree
    }

    pub fn terminal(&self) -> &Entity<TermPanel> {
        &self.term
    }

    pub fn build(&self) -> &Entity<crate::exec::build::BuildPanel> {
        &self.build
    }

    pub fn sbt(&self) -> &Entity<crate::lang::jvm::build::sbt::SbtPanel> {
        &self.sbt
    }

    pub fn maven(&self) -> &Entity<crate::lang::jvm::build::maven::MavenPanel> {
        &self.maven
    }

    pub fn reviews(&self) -> &Entity<crate::ai::agent::changes::review::Queue> {
        &self.reviews
    }

    pub fn load_changes(&self) -> &Entity<crate::lang::jvm::build::loadchanges::LoadChanges> {
        &self.load_changes
    }

    pub fn gradle(&self) -> &Entity<crate::lang::jvm::build::gradle::GradlePanel> {
        &self.gradle
    }

    /// The Dependency Analyzer of a Gradle project, in an editor tab (one per project).
    pub fn open_dependency_analyzer(
        &mut self,
        target: crate::lang::jvm::build::depanalyzer::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.project().map(|p| p.root.clone()) else { return };
        let key = target.key();
        let title: SharedString = crate::app::locale::message("Dependencies: {name}", "name", &target.name).into();
        let (weak, backend) = (cx.entity().downgrade(), self.backend.clone());
        let view = cx
            .new(|cx| crate::lang::jvm::build::depanalyzer::DepAnalyzer::new(weak, backend, root, target, window, cx));
        let tab = crate::edit::editor::ViewTab { key, title, icon: "build-dependencies", view: view.into() };
        self.editors.update(cx, |a, cx| a.open_view(tab, cx));
    }

    pub fn editors(&self) -> &Entity<EditorArea> {
        &self.editors
    }

    pub fn quick(&self) -> &Entity<QuickOpen> {
        &self.quick
    }

    pub fn overlay(&self) -> &Entity<Overlay> {
        &self.overlay
    }

    /// Whether Run can start, whether a configuration is selected, and whether Stop has a run to end.
    pub fn run_state(&self, cx: &App) -> (bool, bool, bool) {
        let run = self.run_bar.read(cx).run().read(cx);
        let trusted = self.project.as_ref().is_some_and(|p| p.trusted);
        let selected = run.selected_config().map(|c| c.id.clone());
        (trusted && selected.is_some(), selected.is_some(), run.stop_target().is_some())
    }

    /// The CMake build of the selected run configuration (a target's), which Build Project runs.
    pub fn selected_cmake_build(&self, cx: &App) -> Option<String> {
        let run = self.run_bar.read(cx).run().read(cx);
        crate::lang::native::cmake::build_id(run.selected_config(), run.configs())
    }

    pub fn in_repo(&self, cx: &App) -> bool {
        self.git(cx).read(cx).branch_name().is_some()
    }

    pub fn git(&self, cx: &App) -> Entity<Git> {
        self.git_bar.read(cx).git().clone()
    }

    /// Files the user created or deleted in the IDE: Git adds them or stages the deletion, as the settings say.
    fn git_created(&self, paths: Vec<PathBuf>, created: bool, window: &mut Window, cx: &mut Context<Self>) {
        let git = self.git(cx);
        window.defer(cx, move |window, cx| {
            git.update(cx, |g, cx| if created { g.created(paths, window, cx) } else { g.deleted(paths, window, cx) })
        });
    }

    /// The side tool window and the bottom one: the split state holds the panel sizes.
    pub fn splits(&self) -> (&Entity<ResizableState>, &Entity<ResizableState>) {
        (&self.side_split, &self.bottom_split)
    }

    pub fn unity(&self) -> &Entity<crate::lang::dotnet::unity::UnityBar> {
        &self.unity
    }

    pub(crate) fn plugin_navigation(&self) -> &Entity<crate::plugins::navigation::Navigation> {
        &self.plugin_navigation
    }

    pub fn run_bar(&self) -> &Entity<RunBar> {
        &self.run_bar
    }

    pub fn status_branch(&self) -> &Entity<GitBar> {
        &self.status_branch
    }

    pub fn conflicts(&self) -> &Entity<ConflictsDialog> {
        &self.conflicts
    }

    pub fn sync_dialog(&self) -> &Entity<SyncDialog> {
        &self.sync_dialog
    }

    /// A cloned folder opens in this window when it has no project, else in a new one.
    fn open_cloned(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_none() {
            self.open_project(root, None, window, cx);
        } else {
            // After this update: opening a window reads every workspace, this one included.
            cx.defer(move |cx| {
                Workspace::open_target(root, cx);
            });
        }
    }

    pub fn log_panel(&self) -> Entity<LogPanel> {
        self.panel(ToolId::Git).downcast().expect("the log panel")
    }

    pub fn agent_panel(&self) -> Entity<crate::ai::agent::AgentPanel> {
        self.panel(ToolId::Agent).downcast().expect("the agent panel")
    }

    pub fn services_panel(&self) -> Entity<crate::infra::services::ServicesPanel> {
        self.panel(ToolId::Services).downcast().expect("the services panel")
    }

    pub fn remote_host_panel(&self) -> Entity<crate::infra::deploy::RemoteHostPanel> {
        self.panel(ToolId::RemoteHost).downcast().expect("the remote host panel")
    }

    pub fn variables_panel(&self) -> Entity<crate::lang::py::notebook::VariablesPanel> {
        self.panel(ToolId::JupyterVariables).downcast().expect("the Jupyter Variables panel")
    }

    fn change_container_limits(
        &mut self,
        container: crate::infra::services::limits::DevContainer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::infra::services::limits::{Closed, LimitsDialog};
        let restore = window.focused(cx);
        let view = cx.new(|cx| LimitsDialog::new(self.backend.clone(), container, window, cx));
        cx.subscribe_in(&view, window, |this, _, _: &Closed, window, cx| this.close_dialog(window, cx)).detach();
        self.show_dialog(view.into(), None, window, cx);
        self.deploy_restore = restore;
    }

    pub fn commit_panel(&self) -> Entity<CommitPanel> {
        self.panel(ToolId::Commit).downcast().expect("the commit panel")
    }

    pub fn status_bar(&self) -> &Entity<crate::shell::statusbar::StatusBar> {
        &self.status_bar
    }

    pub fn project_widget(&self) -> &Entity<crate::shell::titlebar::ProjectWidget> {
        &self.project_widget
    }

    pub fn bookmarks_panel(&self) -> Entity<crate::navigate::bookmarks::BookmarksPanel> {
        self.panel(ToolId::Bookmarks).downcast().expect("the bookmarks panel")
    }

    /// Looks which bookmarked files and folders are on disk; the others stay in the list, greyed out.
    fn check_bookmarks(&mut self, cx: &mut Context<Self>) {
        let targets = self.bookmarks.read(cx).targets();
        if targets.is_empty() {
            return;
        }
        let call = self.backend.call(cx, move |host, _| async move {
            let mut missing = HashSet::new();
            for (path, dir) in targets {
                let away = match ide_host::ops::fs::fs_entry_kind(&host, path.clone()).await {
                    Ok(kind) => dir != (kind == ide_vfs::EntryKind::Dir),
                    // Anything else, such as a lost connection, says nothing about the file.
                    Err(e) => matches!(
                        e.kind,
                        ide_core::error::ErrorKind::NotFound | ide_core::error::ErrorKind::InvalidInput
                    ),
                };
                if away {
                    missing.insert((path, dir));
                }
            }
            Ok(missing)
        });
        let bookmarks = self.bookmarks.clone();
        self.bookmark_check = Some(cx.spawn(async move |_, cx| {
            if let Ok(missing) = call.await {
                bookmarks.update(cx, |b, cx| b.set_missing(missing, cx));
            }
        }));
    }

    pub fn bookmarks(&self) -> Entity<crate::navigate::bookmarks::Bookmarks> {
        self.bookmarks.clone()
    }

    pub fn hierarchy(&self) -> Entity<crate::navigate::hierarchy::HierarchyPanel> {
        self.panel(ToolId::Hierarchy).downcast().expect("the hierarchy panel")
    }

    /// Ctrl+H / Ctrl+Alt+H: the hierarchy of the symbol at the caret of the active editor.
    pub fn show_hierarchy(
        &mut self,
        mode: crate::navigate::hierarchy::Mode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if mode == crate::navigate::hierarchy::Mode::Type {
            return self.show_type_hierarchy(window, cx);
        }
        let Some(view) = self.active_editor(cx) else { return };
        self.show_tool(ToolId::Hierarchy, cx);
        self.hierarchy().update(cx, |h, cx| h.show(mode, &view, window, cx));
    }

    /// The type hierarchy of the file selected in the focused Project view, else of the type at the caret. The tool
    /// window opens with the answer, and not at all where there is no type.
    fn show_type_hierarchy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tree = self.tree.read(cx);
        let selected = tree.focus_handle(cx).contains_focused(window, cx).then(|| tree.selection());
        let panel = self.hierarchy();
        let direction = panel.read(cx).type_direction();
        let turn = panel.update(cx, |h, _| h.begin_search());
        let workspace = cx.entity();
        let show = move |found: ide_core::IdeResult<Option<crate::navigate::hierarchy::TypeRoot>>,
                         view: Option<Entity<DocView>>,
                         cx: &mut App| {
            if !panel.read(cx).is_current(turn) {
                return;
            }
            workspace.update(cx, |this, cx| {
                let (level, text) = match found {
                    Ok(Some(found)) => {
                        this.show_tool(ToolId::Hierarchy, cx);
                        return panel.update(cx, |h, cx| h.show_type(found, direction, view.as_ref(), cx));
                    }
                    Ok(None) => (
                        Level::Info,
                        crate::app::locale::text("No type at the caret to show the hierarchy of").to_string(),
                    ),
                    Err(e) => (Level::Error, e.message),
                };
                this.overlay.update(cx, |o, cx| o.notify(level, text, cx));
            });
        };
        if let Some(selected) = selected {
            let [path] = selected.as_slice() else { return };
            if !self.backend.is_file(path) {
                return;
            }
            let path = path.clone();
            let task = self.backend.call_trusted(cx, move |host, w| async move {
                crate::navigate::hierarchy::find_file_type(&host, &w, path, None, direction).await
            });
            cx.spawn(async move |_, cx| {
                let found = task.await;
                cx.update(|cx| show(found, None, cx));
            })
            .detach();
            return;
        }
        let Some(view) = self.active_editor(cx) else { return };
        view.update(cx, |v, cx| {
            let path = v.path.clone();
            v.ask_at(
                None,
                move |host, w, _, doc, at| async move {
                    Ok(crate::navigate::hierarchy::find_type(&host, &w, doc, &path, Some(at), direction).await)
                },
                // The view is in use here.
                move |_, found, window, cx| {
                    let view = cx.entity();
                    window.defer(cx, move |_, cx| show(found, Some(view), cx));
                },
                window,
                cx,
            )
        });
    }

    /// Cmd+F3: the bookmarks as a list.
    pub fn show_bookmarks_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bookmarks_popup = Some(point(window.viewport_size().width / 2. - px(180.), px(140.)));
        cx.notify();
    }

    pub fn structure(&self) -> Entity<crate::navigate::structure::StructurePanel> {
        self.panel(ToolId::Structure).downcast().expect("the structure panel")
    }

    pub fn flutter_properties(&self) -> Entity<crate::lang::mobile::flutter::properties::Properties> {
        self.panel(ToolId::FlutterProperties).downcast().expect("the Flutter Property Editor")
    }

    pub fn git_bar(&self) -> &Entity<GitBar> {
        &self.git_bar
    }

    pub fn active_editor(&self, cx: &App) -> Option<Entity<DocView>> {
        self.editors.read(cx).active().cloned()
    }

    /// A menu item for the editor while the focus is elsewhere (a tool window): it acts on the active tab then. Not
    /// while a text field or a dialog has the focus: those keys are theirs.
    pub fn forward_to_editor(&self, action: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else { return };
        let focus = view.read(cx).state.read(cx).focus_handle(cx);
        let typing = window.context_stack().iter().any(|c| c.contains("Input"));
        if focus.contains_focused(window, cx)
            || typing
            || self.overlay.read(cx).is_open()
            || self.conflicts.read(cx).is_open()
        {
            return;
        }
        window.focus(&focus, cx);
        window.dispatch_action(action.boxed_clone(), cx);
    }

    /// [`Self::run_config`], then `then` once the process ends, with how it ended (none: it never started).
    pub fn run_config_then(
        &mut self,
        config: ide_run::RunConfig,
        then: impl FnOnce(&mut crate::exec::run::Run, Option<crate::exec::run::Exit>, &mut Context<crate::exec::run::Run>)
        + 'static,
        cx: &mut Context<Self>,
    ) {
        let run = self.run_bar.read(cx).run().clone();
        self.show_tool(ToolId::Run, cx);
        cx.defer(move |cx| run.update(cx, |r, cx| r.start_then(config, then, cx)));
    }

    /// View > Recent Changes: the project's latest Local History events; choosing one opens its history.
    /// Runs `config` in the Run window, as the play icons do.
    pub fn run_config(&mut self, config: ide_run::RunConfig, cx: &mut Context<Self>) {
        let run = self.run_bar.read(cx).run().clone();
        self.show_tool(ToolId::Run, cx);
        cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
    }

    pub(crate) fn debug_config(&mut self, config: ide_run::RunConfig, cx: &mut Context<Self>) {
        let debugger = self.debugger.clone();
        cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
    }

    pub fn open_file(&mut self, path: PathBuf, pos: Option<Pos>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((notebook, cell)) = crate::lang::py::notebook::cell_target(&path) {
            return self.open_notebook_cell(notebook, cell, pos, window, cx);
        }
        self.editors.update(cx, |area, cx| area.open(path, pos, window, cx));
    }

    /// A folder a navigation ended in (a `go.mod` replace target): shown open in the Project tree; one outside the
    /// project (the module cache) opens its `go.mod`.
    pub fn open_folder(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.project.as_ref().map(|p| p.root.clone());
        if root.as_ref().is_some_and(|r| dir.starts_with(r)) {
            self.show_tool(ToolId::Project, cx);
            self.tree.update(cx, |t, cx| t.open_folder(&dir, window, cx));
        } else if self.tree.read(cx).in_library(&dir) || ide_vfs::is_archive_path(&dir) {
            self.show_tool(ToolId::Project, cx);
            self.tree.update(cx, |t, cx| t.select_opened(&dir, window, cx));
        } else if self.backend.is_file(&dir.join("go.mod")) {
            self.open_file(dir.join("go.mod"), None, window, cx);
        } else {
            self.notify(Level::Info, format!("{} is outside the project", dir.display()), cx);
        }
    }

    pub fn everywhere(&self) -> &Entity<crate::navigate::everywhere::Everywhere> {
        &self.everywhere
    }

    pub fn search_panel(&self) -> &Entity<SearchPanel> {
        &self.search_panel
    }

    pub fn find_popup(&self) -> &Entity<FindPopup> {
        &self.find_popup
    }

    /// The one line of text a search starts from: selected in an agent's reply or another text of the window, else in
    /// the focused editor, else in the active one.
    fn selected_line(&self, window: &mut Window, cx: &mut App) -> Option<String> {
        const MAX_QUERY: usize = 200;
        let query = |text: &str| {
            let text = text.trim();
            (!text.is_empty() && text.len() <= MAX_QUERY && !text.contains(['\r', '\n'])).then(|| text.to_owned())
        };
        let shown = gpui_kit::base::TextSelection::selected_text(window, cx);
        if !shown.trim().is_empty() {
            return query(&shown);
        }
        let area = self.editors.read(cx);
        let mut views = area.views().into_iter().chain(area.diff_views());
        let focused = views.find(|v| v.read(cx).state.read(cx).focus_handle(cx).contains_focused(window, cx));
        let view = focused.or_else(|| self.active_editor(cx))?;
        let state = view.read(cx).state.read(cx);
        let range = state.selected_range();
        (range.len() <= MAX_QUERY).then(|| query(&state.text().slice(range).to_string())).flatten()
    }

    pub fn find_in_files(&mut self, replacing: bool, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.selected_line(window, cx);
        let active = self.active_editor(cx).map(|v| v.read(cx).path.clone());
        let open: Vec<PathBuf> = self.editors.read(cx).tabs().iter().map(|v| v.read(cx).path.clone()).collect();
        let excluded = self.tree.read(cx).excluded_folder(window, cx);
        self.find_popup.update(cx, |p, cx| {
            p.show(replacing, active, open, window, cx);
            if let Some(text) = selected {
                p.panel().clone().update(cx, |panel, cx| panel.seed(text, window, cx));
            }
            if let Some(dir) = excluded {
                p.panel().clone().update(cx, |panel, cx| panel.search_in(&dir, window, cx));
            }
        });
    }

    pub fn search_everywhere(
        &mut self,
        tab: crate::navigate::everywhere::Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // It would open behind the question.
        if self.overlay.read(cx).title().is_some() {
            return;
        }
        self.publish_plugin_facts(cx);
        let active = self.active_editor(cx).map(|v| v.read(cx).path.clone());
        let libraries = self.tree.read(cx).library_folders();
        let selected = self.selected_line(window, cx);
        self.quick.update(cx, |q, cx| {
            if q.is_open() {
                q.close(window, cx);
            }
        });
        self.everywhere.update(cx, |e, cx| {
            e.set_libraries(libraries);
            e.show(tab, active, window, cx);
            if let Some(text) = selected {
                e.seed(text, window, cx);
            }
        });
    }

    pub fn quick_open(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.read(cx).title().is_some() {
            return;
        }
        self.everywhere.update(cx, |e, cx| {
            if e.is_open() {
                e.close(window, cx);
            }
        });
        let active = self.active_editor(cx).map(|v| v.read(cx).path.clone());
        self.quick.update(cx, |q, cx| q.show(mode, active, window, cx));
    }

    fn is_sharing(&self) -> bool {
        self.sharing.is_some() && self.sharing == self.claim
    }

    fn note_shown(&mut self, tool: ToolId) {
        self.hidden_tools.remove(tool.name());
        let at = [tool.is_left_low(), tool.is_left(), tool.is_right(), true].iter().position(|on| *on).unwrap_or(3);
        self.absent_tools[[1, 0, 3, 2][at]] = None;
    }

    /// Switches the theme in every window and stores it as `appearance.theme`; an explicit choice ends "Sync with OS".
    pub fn choose_theme(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut setting = cx.global::<theme::Setting>().clone();
        setting.theme = id.to_owned();
        setting.sync_with_os = false;
        theme::set_setting(setting, window.appearance() == WindowAppearance::Dark, cx);
        let id = serde_json::Value::from(id).to_string();
        theme::store(&self.backend, cx, move |host, w| async move {
            use ide_host::ops::project::settings_set;
            use ide_workspace::SettingsScope::Global;
            // The theme last: once it is stored, so is the rest.
            settings_set(&host, &w, Global, "appearance.syncWithOs".into(), "false".into())?;
            settings_set(&host, &w, Global, "appearance.theme".into(), id).map(drop)
        });
        self.gear = None;
        cx.notify();
    }

    /// Appearance › "Adjust colors for red-green vision deficiency": flips `appearance.redGreenVision` and stores it.
    pub fn toggle_red_green(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut setting = cx.global::<theme::Setting>().clone();
        setting.red_green = !setting.red_green;
        let on = setting.red_green.to_string();
        theme::set_setting(setting, window.appearance() == WindowAppearance::Dark, cx);
        theme::store(&self.backend, cx, move |host, w| async move {
            use ide_host::ops::project::settings_set;
            use ide_workspace::SettingsScope::Global;
            settings_set(&host, &w, Global, "appearance.redGreenVision".into(), on).map(drop)
        });
        self.gear = None;
        cx.refresh_windows();
    }

    /// Customize Main Toolbar: shows or hides the widget `id` (`None` restores the default toolbar) and stores `appearance.mainToolbar`.
    fn customize_toolbar(&mut self, id: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = cx.global::<theme::Setting>().main_toolbar.clone();
        self.set_main_toolbar(id.map(|id| toolbar::toggle(saved.as_ref(), id)), window, cx);
    }

    /// Saves the title bar layout (`appearance.mainToolbar`); `None` is the default one.
    pub fn set_main_toolbar(
        &mut self,
        layout: Option<ide_core::settings::MainToolbarSettings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut setting = cx.global::<theme::Setting>().clone();
        setting.main_toolbar = layout;
        let json = serde_json::to_string(&setting.main_toolbar).unwrap_or_else(|_| "null".into());
        theme::set_setting(setting, window.appearance() == WindowAppearance::Dark, cx);
        theme::store(&self.backend, cx, move |host, w| async move {
            use ide_host::ops::project::settings_set;
            use ide_workspace::SettingsScope::Global;
            settings_set(&host, &w, Global, "appearance.mainToolbar".into(), json).map(drop)
        });
        self.gear = None;
        self.toolbar_menu = None;
        cx.refresh_windows();
    }

    /// The check items of the toolbar menu (ids `base..`) and "Reset to Default" (id `base + 100`).
    fn toolbar_rows(base: usize, cx: &App) -> Vec<crate::ui::ctxpop::Row> {
        use crate::app::locale::text;
        use crate::ui::ctxpop::Row;
        let layout = toolbar::layout(cx.global::<theme::Setting>().main_toolbar.as_ref());
        let mut rows: Vec<Row> = toolbar::WIDGETS
            .iter()
            .enumerate()
            .map(|(i, (id, label, _))| Row::item(base + i, text(label).to_string()).active(toolbar::shown(&layout, id)))
            .collect();
        rows.push(Row::Sep);
        rows.push(Row::item(base + 101, text("Customize Toolbar\u{2026}").to_string()));
        rows.push(Row::item(base + 100, text("Reset to Default").to_string()));
        rows
    }

    fn pick_toolbar(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if id == 101 {
            return self.customize_main_toolbar(window, cx);
        }
        let widget = (id < 100).then(|| toolbar::WIDGETS[id % 10].0);
        self.customize_toolbar(widget, window, cx);
    }

    /// One title bar widget, or `None` for one that has nothing to show.
    fn title_widget(&self, id: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(match id {
            toolbar::PROJECT => self.project_widget.clone().into_any_element(),
            toolbar::VCS => self.git_bar.clone().into_any_element(),
            toolbar::RUN if self.unity.read(cx).is_unity() => {
                let (run, unity) = (self.run_bar.clone(), self.unity.clone());
                div().flex().flex_row().items_center().gap(px(4.)).child(run).child(unity).into_any_element()
            }
            toolbar::RUN => self.run_bar.clone().into_any_element(),
            toolbar::BUILD => {
                let building = self.build.read(cx).is_running();
                self.title_button("title-build", "toolwindow-build", "Build Project", cx)
                    .debug_selector(|| "title-build".into())
                    .when(building, |b| b.opacity(0.4).cursor_default())
                    .when(!building, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            let cmake = this.selected_cmake_build(cx);
                            this.build().update(cx, |b, cx| b.start(ide_build::compile::BuildKind::Build, cmake, cx));
                        }))
                    })
                    .into_any_element()
            }
            toolbar::SEARCH => self
                .title_button("search-everywhere", "search", "Search Everywhere", cx)
                .on_click(cx.listener(|this, _, window, cx| this.quick_open(Mode::Files, window, cx)))
                .into_any_element(),
            _ => return None,
        })
    }

    /// View › Compact Mode: flips `appearance.compactMode` in every window, stores it and refreshes the menu check mark.
    pub fn toggle_compact_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut setting = cx.global::<theme::Setting>().clone();
        setting.compact_mode = !setting.compact_mode;
        let on = setting.compact_mode.to_string();
        theme::set_setting(setting, window.appearance() == WindowAppearance::Dark, cx);
        cx.set_menus(crate::shell::menus::menus());
        for view in self.editors.read(cx).tabs().to_vec() {
            let state = view.read(cx).state.clone();
            state.update(cx, |s, _| crate::code::hints::Hints::set_density(s));
        }
        theme::store(&self.backend, cx, move |host, w| async move {
            use ide_host::ops::project::settings_set;
            use ide_workspace::SettingsScope::Global;
            settings_set(&host, &w, Global, "appearance.compactMode".into(), on).map(drop)
        });
        cx.refresh_windows();
    }

    pub fn notify(&mut self, level: Level, text: impl Into<String>, cx: &mut Context<Self>) {
        let text = text.into();
        self.tool_prompts.update(cx, |t, cx| t.notify(level, text, cx));
    }

    /// Reads whether the project has a background image of its own; the window then shows it instead of the user's.
    fn read_own_background(&mut self, cx: &mut Context<Self>) {
        let project = self.backend.local_project();
        let own = project
            .filter(|p| p.settings.project_has("appearance.backgroundImage").unwrap_or(false))
            .map(|p| p.settings.effective().appearance.background_image);
        if self.own_background != own {
            self.own_background = own;
            cx.notify();
        }
    }

    /// The background image of the window: the project's own, else the user's or the theme's.
    pub fn background_image(&self, cx: &App) -> ide_core::settings::BackgroundImageSettings {
        self.own_background.clone().unwrap_or_else(|| theme::background_image(cx))
    }

    /// Applies the re-read settings; while an appearance write runs, again once it has ended.
    fn apply_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_own_background(cx);
        let Some(all) = Backend::settings(cx) else { return };
        crate::shell::entry::filelinks::apply(cx);
        if crate::app::locale::set(&all.appearance.locale) {
            crate::plugins::report_ui(&self.backend, cx);
            cx.set_menus(crate::shell::menus::menus());
        }
        let setting = theme::Setting::from_settings(&all);
        // Not while the windows show values still being stored: the files have the ones before
        // (Restore Defaults right after a change), the next re-read the new ones.
        if theme::storing() {
            let stored = theme::stored();
            cx.spawn_in(window, async move |this, cx| {
                if stored.await.is_ok() {
                    this.update_in(cx, |this, window, cx| this.apply_settings(window, cx)).ok();
                }
            })
            .detach();
        } else if setting != *cx.global::<theme::Setting>() {
            let compact = setting.compact_mode != theme::compact();
            theme::set_setting(setting, cx.window_appearance() == WindowAppearance::Dark, cx);
            theme::apply_zoom(window);
            if compact {
                cx.set_menus(crate::shell::menus::menus());
                for view in self.editors.read(cx).tabs().to_vec() {
                    let state = view.read(cx).state.clone();
                    state.update(cx, |s, _| crate::code::hints::Hints::set_density(s));
                }
            }
            cx.refresh_windows();
        }
    }

    fn on_backend(&mut self, event: &BackendEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.plugin_navigation.update(cx, |n, cx| n.on_backend(event, cx));
        crate::lang::go::gojet::on_event(self, event, cx);
        if let BackendEvent::Ide(IdeEvent::SettingsChanged { key }) = event {
            self.backend.refresh_project_values(key);
        }
        match event {
            BackendEvent::Ide(IdeEvent::WorkspaceEditApplied { .. }) | BackendEvent::Refactored { .. } => {
                self.editors.update(cx, |a, cx| a.refactoring_event(event, window, cx));
            }
            BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. }) => {
                crate::ui::filecolor::invalidate(&self.backend.window, cx);
                cx.refresh_windows();
            }
            // Only the hand-edit reload: the app's own `settings_set` calls apply their value themselves.
            BackendEvent::Ide(IdeEvent::SettingsChanged { key }) if key == crate::backend::SETTINGS_FILE => {
                crate::ui::filecolor::invalidate(&self.backend.window, cx);
                crate::config::settingsync::changed(&self.backend, cx);
                cx.refresh_windows();
                crate::config::settings::keymap::sync(cx);
                self.backend.apply_recent_limit();
                self.apply_settings(window, cx);
                self.update_project_name(window, cx);
                self.sync_remote_host(cx);
            }
            BackendEvent::Ide(IdeEvent::Askpass { id, prompt, kind, remember }) => {
                let prompt =
                    crate::infra::askpass::Prompt { id: *id, prompt: prompt.clone(), kind: *kind, remember: *remember };
                self.askpass.update(cx, |a, cx| a.push(prompt, window, cx));
            }
            BackendEvent::Ide(IdeEvent::PluginServerLaunchFailed { plugin_id, program }) => {
                self.plugin_server_failed(plugin_id, program, cx)
            }
            BackendEvent::Ide(IdeEvent::AskpassDone { id }) => {
                self.askpass.update(cx, |a, cx| a.done(*id, window, cx));
            }
            BackendEvent::Ide(IdeEvent::ProjectTrustChanged { root, trusted }) => {
                self.update_restricted_by();
                cx.notify();
                if let Some(p) = self.project.as_mut().filter(|p| p.root == **root) {
                    p.trusted = *trusted;
                    crate::ai::mcp::set_ready(&self.backend, *trusted, cx).detach();
                    self.mcp_reported = None;
                    self.schedule_mcp_report(window, cx);
                    self.mcp_problems = None;
                    self.schedule_mcp_problems(cx);
                    self.unity.update(cx, |u, cx| u.trust_changed(*trusted, cx));
                    self.sync_project_plugins(cx);
                    if *trusted {
                        self.agent_panel().update(cx, |a, cx| a.project_trusted(cx));
                        // Trusted elsewhere, for example with its parent folder in another window: nothing is left to ask.
                        if let Some(question) = &self.trust_question {
                            question.update(cx, |_, cx| cx.emit(crate::shell::entry::trust::QuestionEvent::Dismissed));
                        }
                    }
                    cx.notify();
                }
            }
            BackendEvent::Ide(IdeEvent::UnityEditor { state }) => {
                self.unity.update(cx, |u, cx| u.set_state(*state, cx));
            }
            BackendEvent::Ide(IdeEvent::UnityPipeline { state }) => {
                self.unity.update(cx, |u, cx| u.set_pipeline(*state, cx));
            }
            BackendEvent::Ide(IdeEvent::UnityTests { run }) => {
                let runs = self.run_bar.read(cx).run().clone();
                runs.update(cx, |r, cx| r.unity_tests(run, cx));
            }
            BackendEvent::Ide(IdeEvent::UnityConsole { entries }) => {
                let runs = self.run_bar.read(cx).run().clone();
                runs.update(cx, |r, cx| r.unity_console(entries, cx));
            }
            BackendEvent::Ide(IdeEvent::McpRequest { id, request }) => {
                self.mcp_request(*id, request.clone(), window, cx)
            }
            BackendEvent::Ide(IdeEvent::VcsLogFilterChanged { root, branches, paths }) => {
                if self.project.as_ref().is_some_and(|p| p.root == **root) {
                    let mut filter = self.git(cx).read(cx).filter.clone();
                    if let Some(branches) = branches {
                        filter.set_branches(branches.clone());
                    }
                    if let Some(paths) = paths {
                        filter.set_paths(paths.iter().map(|p| p.to_string_lossy().into_owned()).collect());
                    }
                    self.git(cx).update(cx, |g, cx| g.set_filter(filter, cx));
                }
            }
            BackendEvent::Ide(IdeEvent::McpRequestClosed { id }) => {
                self.mcp_queue.retain(|(i, _)| i != id);
                if self.mcp_confirm.as_ref().is_some_and(|c| c.read(cx).id == *id) {
                    self.mcp_confirm = None;
                    self.mcp_next(window, cx);
                }
                cx.notify();
            }
            BackendEvent::Ide(IdeEvent::DeploymentConflicts { conflicts }) => {
                self.show_upload_conflicts(conflicts.clone(), None, cx)
            }
            BackendEvent::Ide(IdeEvent::Notify { level, title, body }) => {
                let level = match format!("{level:?}").as_str() {
                    "Error" => Level::Error,
                    "Warning" => Level::Warning,
                    _ => Level::Info,
                };
                let text = match body {
                    Some(body) if !body.is_empty() => format!("{title}: {body}"),
                    _ => title.clone(),
                };
                self.notify(level, text, cx);
            }
            BackendEvent::Ide(IdeEvent::SettingsChanged { key }) => {
                if key.starts_with("ssh.") || key.starts_with("deployment") {
                    self.sync_remote_host(cx);
                }
                if [crate::ui::filecolor::SCOPES, crate::ui::filecolor::COLORS].contains(&key.as_str()) {
                    crate::ui::filecolor::invalidate(&self.backend.window, cx);
                    cx.refresh_windows();
                }
                self.post_plugin_event(ide_plugin::WorkbenchEvent::SettingsChanged(Vec::new()), cx)
            }
            BackendEvent::Ide(IdeEvent::VcsChanged { root, .. }) => {
                let root = root.0.to_string_lossy().into_owned();
                self.post_plugin_event(ide_plugin::WorkbenchEvent::VcsChanged(root), cx)
            }
            BackendEvent::Plugin(event) => self.on_plugin_event(event, window, cx),
            BackendEvent::Ide(IdeEvent::LspShowDocument { uri, path, selection, take_focus }) => {
                let path = path.clone().map(|p| p.into_path_buf());
                self.show_document(uri, path, *selection, *take_focus, window, cx);
            }
            _ => {}
        }
    }

    /// Puts the caret at `pos` in the file this window was just opened for, which may still load.
    pub fn go_to_opened(&mut self, file: PathBuf, pos: Pos, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_some() && !self.loading {
            self.open_file(file, Some(pos), window, cx);
        } else {
            self.pending.push((file, Some(pos)));
        }
    }

    /// Run Anything: recent command lines and the run configurations; a typed line runs through the shell.
    pub fn run_anything(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let file = crate::exec::runany::history_file(&self.backend.dirs.data, &root);
        let history = crate::exec::runany::read_history(&file);
        let run = self.run_bar.read(cx).run().clone();
        let configs = run.read(cx).configs().to_vec();
        let (mut items, mut targets) = crate::exec::runany::rows(&history, &configs);
        let recent = self.backend.recent.list_live().into_iter().filter(|r| !r.missing);
        let recent: Vec<_> = recent.map(|r| (r.name, r.path.to_path_buf(), r.branch)).collect();
        let (projects, open) = crate::exec::runany::project_rows(&recent);
        items.extend(projects);
        targets.extend(open);
        let me = cx.weak_entity();
        self.chooser.update(cx, |c, cx| {
            c.show(
                "Run Anything",
                "Command or run configuration",
                items,
                true,
                move |picked, window, cx| {
                    let target = match picked {
                        crate::ui::chooser::Picked::Item(i) => targets[i].clone(),
                        crate::ui::chooser::Picked::Text(line) => crate::exec::runany::Target::Line(line),
                        crate::ui::chooser::Picked::Many(_) | crate::ui::chooser::Picked::Keys(_) => return,
                    };
                    me.update(cx, |this, cx| match target {
                        crate::exec::runany::Target::Project(path) => this.open_project(path, None, window, cx),
                        target => this.run_target(target, cx),
                    })
                    .ok();
                },
                window,
                cx,
            );
            c.set_per_section(Some(crate::exec::runany::GROUP_LIMIT), cx);
        });
    }

    pub fn run_target(&mut self, target: crate::exec::runany::Target, cx: &mut Context<Self>) {
        let Some((root, trusted)) = self.project.as_ref().map(|p| (p.root.clone(), p.trusted)) else { return };
        let run = self.run_bar.read(cx).run().clone();
        let config = match target {
            crate::exec::runany::Target::Project(_) => None,
            crate::exec::runany::Target::Config(id) => run.read(cx).configs().iter().find(|c| c.id == id).cloned(),
            crate::exec::runany::Target::Line(line) => {
                // A line Restricted Mode refuses to run is not remembered either.
                if trusted {
                    crate::exec::runany::push_history(
                        &crate::exec::runany::history_file(&self.backend.dirs.data, &root),
                        &line,
                    );
                }
                Some(crate::exec::runany::shell_config(&line, &root))
            }
        };
        let Some(config) = config else { return };
        self.show_tool(ToolId::Run, cx);
        cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
    }

    /// Runs a command of a Markdown file; nothing in an untrusted project.
    fn run_command_line(
        &mut self,
        launch: crate::lang::markup::mdcommands::Launch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::lang::markup::mdcommands::{BuildTool, Launch, tool_line};
        if !self.project.as_ref().is_some_and(|p| p.trusted) {
            return;
        }
        let line = match launch {
            Launch::Terminal { lines, dir } => {
                self.show_tool(ToolId::Terminal, cx);
                let run = move |t: &mut crate::terminal::term::TermPanel, window: &mut Window, cx: &mut Context<_>| {
                    t.run_lines(&lines, dir, window, cx)
                };
                return self.in_terminal_window(window, cx, run);
            }
            Launch::Line(line) => line,
        };
        let config =
            self.run_bar.read(cx).run().read(cx).configs().iter().find(|c| c.name == line).map(|c| c.id.clone());
        if let Some(id) = config {
            return self.run_target(crate::exec::runany::Target::Config(id), cx);
        }
        // The build tool's panel runs it as its tasks; without a model the shell does.
        let config = match tool_line(&line) {
            Some((BuildTool::Gradle, tasks)) => self.gradle.read(cx).line_config(tasks, cx),
            Some((BuildTool::Maven, goals)) => self.maven.read(cx).line_config(goals),
            None => None,
        };
        match config {
            Some(config) => {
                self.show_tool(ToolId::Run, cx);
                let run = self.run_bar.read(cx).run().clone();
                cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
            }
            None => self.run_target(crate::exec::runany::Target::Line(line), cx),
        }
    }

    pub fn chooser(&self) -> &Entity<crate::ui::chooser::Chooser> {
        &self.chooser
    }

    pub fn todo(&self) -> Entity<crate::navigate::todo::TodoPanel> {
        self.panel(ToolId::Todo).downcast().expect("the todo panel")
    }

    pub fn coverage(&self) -> Entity<crate::exec::coverage::CoveragePanel> {
        self.panel(ToolId::Coverage).downcast().expect("the coverage panel")
    }

    pub fn inspection(&self) -> Entity<crate::code::analysis::inspect::InspectPanel> {
        self.panel(ToolId::Inspection).downcast().expect("the inspection panel")
    }

    pub fn unit_tests(&self) -> Entity<crate::lang::dotnet::unittests::UnitTestsPanel> {
        self.panel(ToolId::UnitTests).downcast().expect("the Unit Tests panel")
    }

    pub fn ios_tools(&self) -> Entity<crate::lang::native::iostools::IosToolsPanel> {
        self.panel(ToolId::IosTools).downcast().expect("the iOS Tools panel")
    }

    pub fn npm_scripts(&self) -> Entity<crate::lang::web::npm::npmscripts::NpmPanel> {
        self.panel(ToolId::NpmScripts).downcast().expect("the npm Scripts panel")
    }

    pub fn python_packages(&self) -> Entity<crate::lang::py::packages::pypackages::PackagesPanel> {
        self.panel(ToolId::PythonPackages).downcast().expect("the Python packages panel")
    }

    pub fn python_console(&self) -> Entity<crate::lang::py::pyconsole::ConsolePanel> {
        self.panel(ToolId::PythonConsole).downcast().expect("the Python console panel")
    }

    pub fn plots(&self) -> Entity<crate::lang::py::plots::PlotsPanel> {
        self.panel(ToolId::Plots).downcast().expect("the Plots panel")
    }

    pub fn actions(&self) -> Entity<crate::vcs::github::actions::ActionsPanel> {
        self.panel(ToolId::Actions).downcast().expect("the GitHub Actions panel")
    }

    pub fn pull_requests(&self) -> Entity<crate::vcs::github::pulls::PullRequestsPanel> {
        self.panel(ToolId::PullRequests).downcast().expect("the Pull Requests panel")
    }

    pub fn logcat(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::lang::mobile::logcat::LogcatPanel> {
        self.make_panel(ToolId::Logcat, window, cx);
        self.panel(ToolId::Logcat).downcast().expect("the logcat panel")
    }

    fn made_logcat(&self) -> Option<Entity<crate::lang::mobile::logcat::LogcatPanel>> {
        self.has_panel(ToolId::Logcat).then(|| self.panel(ToolId::Logcat).downcast().ok()).flatten()
    }

    /// The Android device Logcat watches; none while Logcat was never shown.
    pub fn android_serial(&self, cx: &App) -> Option<String> {
        self.made_logcat().and_then(|l| l.read(cx).android_serial().map(str::to_owned))
    }

    pub fn lsp_console(&self) -> Entity<crate::code::lspconsole::LspConsolePanel> {
        self.panel(ToolId::LspConsole).downcast().expect("the LSP console panel")
    }

    pub fn problems(&self) -> Entity<ProblemsPanel> {
        self.panel(ToolId::Problems).downcast().expect("the problems panel")
    }

    pub(crate) fn panel(&self, tool: ToolId) -> AnyView {
        if let Some(panel) = self.plugin_panels.get(tool.name()) {
            return panel.clone().into();
        }
        self.panels.iter().find(|(id, _)| *id == tool).map(|(_, v)| v.clone()).expect("every tool has a panel")
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod bottom_tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_bottom_panel_leaves_room_for_the_title_status_bar_and_editor() {
        assert_eq!(bottom_max(px(1200.)), px(900.));
        assert_eq!(bottom_max(px(500.)), px(500.) - metrics::titlebar() - px(188.));
        assert_eq!(bottom_max(px(100.)), px(80.));
    }
}
