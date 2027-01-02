//! The project tree: directories load one level at a time and reload when the host reports a change.

use crate::backend::{Backend, BackendEvent};
use crate::edit::editor::{AreaEvent, EditorArea};
use crate::plugins::ui::{MenuEntry, RunCommand};
use crate::project::homepath::home_relative;
use crate::ui::ctxpop::{self, Row as MenuRow};
use crate::ui::icons;
use crate::ui::prompt::{Choice, Level, Overlay, Prompt};
use crate::ui::theme::{self, metrics};
use gpui_kit::component::input::{self, Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_core::event::LspRefreshKind;
use ide_core::ignored::{DEFAULT_IGNORED_NAMES, IgnoredNames};
use ide_host::ops;
use ide_sdk::libraries::LibraryGroup;
use ide_vcs::{ChangeKind, FileStatus};
use ide_vfs::{EntryKind, FileEntry};
use ide_workspace::LibraryRoots;
use ide_workspace::roots::{RootKind, SourceFolder};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

mod change;
mod create;
mod kinds;
mod libraries;
mod menu;
mod view;

pub use change::drop_dir;
use change::valid_name;
pub(crate) use change::{delete_permanently_prompt, no_trash};
pub(crate) use kinds::status_colour;
use kinds::{JVM_SOURCES, ends_chain, folder_status, new_rows, within};
pub use kinds::{PackageKind, chain_label, folder_kind, package_kind, package_segments};

actions!(
    tree,
    [
        Open,
        Rename,
        MoveTo,
        CopyTo,
        ConvertToPackage,
        ConvertToModule,
        Delete,
        Up,
        Down,
        Left,
        Right,
        Home,
        End,
        PageUp,
        PageDown,
        ExtendUp,
        ExtendDown,
        NewPopup,
        CollapseAll,
        ExpandSelected,
        Cancel
    ]
);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Sort {
    Name,
    Type,
    Modified,
}

mod flatten;
mod nesting;
pub mod panes;
pub mod solution;

pub mod cmd {
    /// The first of the plugins' entries.
    pub const PLUGIN: usize = 1_000_000;
    /// The built-in pane; the plugins' ones follow.
    pub const PANE: usize = 900_000;
    pub const NEW_FILE: usize = 0;
    pub const NEW_DIR: usize = 1;
    pub const CUT: usize = 2;
    pub const COPY: usize = 3;
    pub const PASTE: usize = 4;
    pub const P_ABS: usize = 5;
    pub const P_NAME: usize = 6;
    pub const P_REL: usize = 7;
    pub const OPEN: usize = 8;
    pub const RENAME: usize = 9;
    pub const DELETE: usize = 10;
    pub const BESIDE: usize = 11;
    pub const FINDER: usize = 12;
    pub const TERMINAL: usize = 13;
    pub const RUN: usize = 14;
    pub const DEBUG: usize = 15;
    pub const MOVE: usize = 16;
    pub const COPY_TO: usize = 17;
    pub const GIT_ADD: usize = 18;
    pub const GIT_UNSTAGE: usize = 19;
    pub const AUTOSCROLL: usize = 20;
    pub const FOLDERS_FIRST: usize = 21;
    pub const SORT_NAME: usize = 22;
    pub const SORT_TYPE: usize = 23;
    pub const SORT_MODIFIED: usize = 24;
    pub const GIT_ROLLBACK: usize = 25;
    pub const USAGES: usize = 26;
    pub const SHOW_HIDDEN: usize = 27;
    pub const SHOW_EXCLUDED: usize = 28;
    pub const SINGLE_CLICK_OPEN: usize = 29;
    pub const SHOW_ROOT_PATHS: usize = 31;
    pub const FILE_DETAILS: usize = 32;
    pub const REFORMAT: usize = 33;
    pub const OPTIMIZE_IMPORTS: usize = 34;
    pub const REARRANGE: usize = 62;
    pub const SAFE_DELETE: usize = 35;
    pub const ASSOCIATED_APP: usize = 36;
    pub const GIT_HISTORY: usize = 37;
    pub const GIT_COMPARE: usize = 64;
    pub const SVN_UPDATE: usize = 65;
    pub const SVN_IGNORE: usize = 66;
    pub const SVN_LOCK: usize = 67;
    pub const SVN_UNLOCK: usize = 68;
    pub const SVN_PROPERTIES: usize = 69;
    pub const SVN_LINE: usize = 70;
    pub const SVN_RELOCATE: usize = 71;
    pub const SVN_CLEANUP: usize = 72;
    pub const SVN_MERGE: usize = 73;
    pub const SVN_SWITCH: usize = 74;
    pub const BOOKMARK: usize = 40;
    pub const COMPACT: usize = 41;
    pub const FLATTEN: usize = 86;
    pub const PREVIEW_TAB: usize = 42;
    pub const GO_GENERATE_FILE: usize = 43;
    pub const GO_GENERATE_PACKAGE: usize = 44;
    /// `GO_MODULE + i`: the `i`-th command of `golang::ModOp::for_file`.
    pub const GO_MODULE: usize = 45;
    pub const GO_WORK_ADD: usize = 50;
    pub const COMPARE_DIRS: usize = 51;
    pub const COMPARE_WITH: usize = 52;
    pub const SWIFT_RESOLVE: usize = 53;
    pub const SWIFT_UPDATE: usize = 54;
    pub const XCODE_CLEAN: usize = 55;
    pub const XCODE_DELETE_DATA: usize = 56;
    pub const FILE_NESTING: usize = 57;
    pub const NESTING_RULES: usize = 58;
    pub const COMPARE_FILES: usize = 59;
    pub const CONVERT_PY_PACKAGE: usize = 60;
    pub const CONVERT_PY_MODULE: usize = 61;
    pub const SYNC_REQUIREMENTS: usize = 63;
    pub const INSTALL_DEPENDENCIES: usize = 80;
    pub const ADD_MAVEN: usize = 81;
    pub const EFFECTIVE_POM: usize = 87;
    pub const UNITY_META: usize = 85;
    /// `DOTNET + i`: the `i`-th of `dotnetcmds::COMMANDS`.
    pub const DOTNET: usize = 110;
    pub const SOLUTION_PANE: usize = 104;
    pub const ADD_DOTNET_PROJECT: usize = 105;
    pub const OPEN_PROJECT_FILE: usize = 106;
    pub const NEW_SOLUTION_FOLDER: usize = 75;
    pub const RENAME_SOLUTION_FOLDER: usize = 76;
    pub const REMOVE_SOLUTION_FOLDER: usize = 77;
    pub const UNMARK: usize = 82;
    pub const STICKY: usize = 83;
    pub const OPEN_PROJECT: usize = 84;
    /// `MARK + i`: the `i`-th entry of [`super::ROLES`].
    pub const MARK: usize = 90;
    pub const LOCAL_HISTORY: usize = 38;
    pub const PUT_LABEL: usize = 39;
    pub const NEW_PACKAGE: usize = 100;
    pub const NEW_PY_PACKAGE: usize = 101;
    pub const NEW_CRATE: usize = 102;
    pub const GO_PLAYGROUND: usize = 103;
    pub const NEW_BUNDLE: usize = 107;
    pub const EXPORT_HTML: usize = 108;
    /// `NEW_TEMPLATE + template * KINDS + kind`: an entry of `newfile::TEMPLATES`.
    pub const SEND_TO_AGENT: usize = 78;
    pub const NEW_TEMPLATE: usize = 1000;
    pub const KINDS: usize = 16;
    /// `EXTERNAL_TOOL + i`: the `i`-th tool of `exttools::grouped`.
    pub const EXTERNAL_TOOL: usize = 100_000;
}

/// The roles of Mark Directory as, with the label that takes each away.
const ROLES: [(RootKind, &str, &str); 5] = [
    (RootKind::Source, "Sources Root", "Unmark as Sources Root"),
    (RootKind::Test, "Test Sources Root", "Unmark as Test Sources Root"),
    (RootKind::Resources, "Resources Root", "Unmark as Resources Root"),
    (RootKind::TestResources, "Test Resources Root", "Unmark as Test Resources Root"),
    (RootKind::Excluded, "Excluded", "Cancel Exclusion"),
];

/// The toggles of the options menu, kept in the UI state file under `tree`.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Options {
    always_select: bool,
    /// The former duplicate of `single_click_open`: read from older files, no longer written.
    #[serde(skip_serializing)]
    autoscroll_to_source: bool,
    sort: Sort,
    folders_first: bool,
    show_hidden: bool,
    show_excluded: bool,
    single_click_open: bool,
    preview_tab: bool,
    show_root_paths: bool,
    file_details: bool,
    compact: bool,
    flatten_packages: bool,
    /// Not stored until the user turns File Nesting on or off. The previous version stored `false` with any option of
    /// the view, which is taken as off: it cannot be told from a choice.
    #[serde(skip_serializing_if = "Option::is_none")]
    nesting: Option<bool>,
    /// Not stored while they are the default ones, which later versions may extend.
    #[serde(skip_serializing_if = "Option::is_none")]
    nesting_rules: Option<nesting::Rules>,
    /// The plugin and the id of the pane shown instead of the built-in one.
    pane: Option<(String, String)>,
    unity_meta_warnings: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            always_select: false,
            autoscroll_to_source: false,
            sort: Sort::Name,
            folders_first: true,
            show_hidden: false,
            show_excluded: true,
            single_click_open: false,
            preview_tab: false,
            show_root_paths: true,
            file_details: false,
            compact: true,
            flatten_packages: false,
            nesting: None,
            nesting_rules: None,
            pane: None,
            unity_meta_warnings: true,
        }
    }
}

/// The File Nesting rules of a saved `tree` state. The previous version stored its default ones with any other option
/// of the view: while nothing nests, nobody chose them.
fn rules_of(nesting: bool, saved: Option<nesting::Rules>) -> nesting::Rules {
    saved.filter(|rules| nesting || !nesting::former_defaults(rules)).unwrap_or_else(nesting::defaults)
}

/// `2026/11/11 22:43, 1.5 KB` in the local zone: what File Details shows beside a file (no modification time: the size only).
pub fn file_details(size: u64, mtime_ms: f64) -> String {
    file_details_in(size, mtime_ms, &jiff::tz::TimeZone::system())
}

fn file_details_in(size: u64, mtime_ms: f64, zone: &jiff::tz::TimeZone) -> String {
    let mut value = size as f64;
    let mut unit = 0;
    while unit < 4 && (value * 10.).round() / 10. >= 1024. {
        value /= 1024.;
        unit += 1;
    }
    let size = if unit == 0 {
        format!("{size} B")
    } else {
        format!("{} {}", (value * 10.).round() / 10., ["B", "KB", "MB", "GB", "TB"][unit])
    };
    if mtime_ms <= 0. {
        return size;
    }
    let Ok(stamp) = jiff::Timestamp::from_millisecond(mtime_ms as i64) else { return size };
    format!("{}, {size}", stamp.to_zoned(zone.clone()).strftime("%Y/%m/%d %H:%M"))
}

pub(crate) fn open_with_system(path: &Path, cx: &App) -> std::io::Result<()> {
    if cfg!(windows) {
        // No program to start there: the shell itself knows the file's application.
        cx.open_with_system(path);
        return Ok(());
    }
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    std::process::Command::new(opener).arg(path).spawn().map(drop)
}

enum Pop {
    Item(Point<Pixels>),
    New(Point<Pixels>),
    Options(Point<Pixels>),
}

/// What a drag in the tree carries: the rows being moved.
pub(crate) struct TreeDrag {
    pub paths: Vec<PathBuf>,
    label: String,
}

impl Render for TreeDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag_label(&self.label, cx)
    }
}

/// The label under the pointer while files are dragged.
pub(crate) fn drag_label(label: &str, cx: &App) -> Div {
    let p = *theme::palette(cx);
    div()
        .px_2()
        .h(metrics::row())
        .flex()
        .items_center()
        .rounded(metrics::control_radius())
        .bg(p.popup)
        .border_1()
        .border_color(p.border_popup)
        .text_color(p.fg)
        .child(label.to_owned())
}

struct Inline {
    dir: PathBuf,
    folder: bool,
    package: Option<PackageKind>,
    template: Option<(usize, usize)>,
    input: Entity<InputState>,
    _subscription: Subscription,
}

pub enum TreeEvent {
    Open(PathBuf),
    /// Add New Project on a solution or a solution folder.
    AddDotnetProject(solution::Place),
    /// New Solution Folder in a solution or a solution folder, Rename and Remove on a solution folder.
    SolutionFolder(crate::lang::dotnet::solutionfolders::Operation, solution::Place),
    /// Autoscroll to Source: the selected file shows in the editor, the focus stays in the tree.
    Peek(PathBuf),
    /// A single click opened the file: it shows in the preview tab.
    Preview(PathBuf),
    /// Reformat Code, Optimize Imports or Rearrange Code on a file: it opens, then the editor command runs on it.
    InFile(PathBuf, FileCommand),
    /// Where other files use a file: shown in the Find window.
    Usages(String, Vec<(PathBuf, ide_core::Range)>),
    Git(GitCommand, Vec<PathBuf>),
    /// The user created these files or folders (New, paste): Git may add them.
    Created(Vec<PathBuf>),
    /// The user deleted these files or folders: Git may stage the deletion.
    Deleted(Vec<PathBuf>),
    /// Compare Directories: the left folder and the right one.
    CompareDirectories(PathBuf, PathBuf),
    CompareFiles(Vec<PathBuf>),
    Terminal(PathBuf),
    SendToAgent(Vec<PathBuf>),
    /// Open In › OpenIDEA: the folder opens as a project of its own.
    OpenProject(PathBuf),
    Run(Box<ide_run::RunConfig>),
    Debug(Box<ide_run::RunConfig>),
    /// An external tool of the settings, by name, on this file or folder.
    ExternalTool(String, PathBuf),
    /// A `go mod` / `go work` command on this `go.mod` or `go.work`.
    GoModule(crate::lang::go::golang::ModOp, PathBuf),
    /// Resolve or Update Swift Packages on this `Package.swift`.
    SwiftPackage(crate::lang::native::swift::PackageOperation, PathBuf),
    /// A .NET command on this solution, project or T4 template.
    Dotnet(crate::lang::dotnet::dotnetcmds::Command, PathBuf),
    /// Sync Requirements from Imports on this requirements file.
    SyncRequirements(PathBuf),
    /// Install the dependencies of this package manifest.
    InstallDependencies(PathBuf),
    XcodeContainer {
        path: PathBuf,
        delete_derived_data: bool,
    },
    /// New › Rust File › Module where several files can declare it: the user picks one.
    ChooseRustParent {
        module: crate::lang::rust::rustmodule::Module,
        body: String,
        parents: Vec<PathBuf>,
        dir: PathBuf,
    },
    /// New › Resource Bundle in this folder.
    NewResourceBundle(PathBuf),
    /// New › Cargo Crate: in the workspace at `workspace`, from the clicked `folder`.
    NewCrate {
        workspace: PathBuf,
        folder: PathBuf,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileCommand {
    Reformat,
    OptimizeImports,
    Rearrange,
}

/// Files whose language has a Rearrange Code arrangement.
pub(crate) fn rearrangeable(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str());
    matches!(ext, Some("py" | "pyi" | "pyw" | "ts" | "mts" | "cts" | "tsx" | "js" | "mjs" | "cjs" | "jsx"))
}

fn sticky_setting(cx: &App) -> Option<usize> {
    let appearance = Backend::appearance(cx)?;
    appearance.tree_sticky_scroll.then(|| usize::from(appearance.tree_sticky_scroll_max_rows.clamp(1, 20)))
}

/// Whether the folder `name` is a native project of the Flutter, React Native or Capacitor app whose root holds the
/// files `siblings`.
fn is_native_folder(name: &str, siblings: &[&str]) -> bool {
    let has = |file: &str| siblings.contains(&file);
    let config = |stem: &str, exts: &[&str]| {
        siblings.iter().any(|s| s.strip_prefix(stem).is_some_and(|ext| exts.contains(&ext)))
    };
    let mobile = matches!(name, "android" | "ios");
    // `.metadata` tells a Flutter app from a plain Dart package.
    ((mobile || matches!(name, "macos" | "linux" | "windows" | "web")) && has("pubspec.yaml") && has(".metadata"))
        || (mobile
            && has("package.json")
            && (config("metro.config.", &["js", "cjs", "mjs"])
                || config("capacitor.config.", &["ts", "json", "js", "cjs", "mjs"])))
}

/// The folders pinned over the top of the list, as row index and top edge: those holding the row under each slot.
/// `rows` are depth and whether the row is a folder. The last one is pushed up while its contents scroll out.
fn sticky_rows(rows: &[(usize, bool)], scroll: f32, height: f32, max: usize) -> Vec<(usize, f32)> {
    let mut pinned: Vec<(usize, f32)> = Vec::new();
    while pinned.len() < max {
        let slot = pinned.len();
        let top = scroll + slot as f32 * height;
        let probe = (top / height).max(0.) as usize;
        let Some(&(mut depth, dir)) = rows.get(probe) else { break };
        let mut chain = Vec::new();
        // The row itself, partly under the slot already.
        if dir && probe as f32 * height < top && rows.get(probe + 1).is_some_and(|next| next.0 > depth) {
            chain.push(probe);
        }
        for i in (0..probe).rev() {
            if depth == 0 {
                break;
            }
            if rows[i].0 < depth {
                depth = rows[i].0;
                if rows[i].1 {
                    chain.push(i);
                }
            }
        }
        chain.reverse();
        let Some(&row) = chain.get(slot) else { break };
        if slot > 0 && chain[slot - 1] != pinned[slot - 1].0 {
            break;
        }
        let end = (row + 1..rows.len()).find(|&i| rows[i].0 <= rows[row].0).unwrap_or(rows.len());
        let rest = slot as f32 * height;
        let y = rest.min((end as f32 - 1.) * height - scroll);
        pinned.push((row, y));
        if y < rest {
            break;
        }
    }
    pinned
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitCommand {
    Add,
    Unstage,
    Rollback,
    History,
    /// Compare with Branch or Revision.
    Compare,
    /// An entry of the Subversion submenu, by its `cmd` id.
    Svn(usize),
    LocalHistory,
    PutLabel,
}

impl EventEmitter<TreeEvent> for Tree {}

struct Row {
    path: PathBuf,
    name: String,
    depth: usize,
    dir: bool,
    dimmed: bool,
    kind: icons::FolderKind,
    /// The row of the name editor of a new file or folder.
    new: bool,
    /// Grey text after the name: where a module root lies.
    detail: Option<String>,
}

/// A folder outside the project shown as a top-level row: a module root or the scratches.
struct Extra {
    path: PathBuf,
    label: String,
    /// Shows its path beside the name (Show Root Paths).
    module: bool,
}

/// The path of the virtual row of an SDK under External Libraries.
fn sdk_node(group: &LibraryGroup) -> PathBuf {
    libraries_node().join(format!("{}:{}", group.kind, group.name))
}

/// The path of the virtual External Libraries row.
fn libraries_node() -> &'static Path {
    Path::new("External Libraries")
}

fn tip(marks: &[(String, ide_plugin::FileDecoration)]) -> Option<String> {
    let lines: Vec<&str> = marks.iter().filter_map(|(_, m)| m.tooltip.as_deref()).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

pub struct Tree {
    root: Option<PathBuf>,
    children: HashMap<PathBuf, Vec<FileEntry>>,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    /// The rest of a multiple selection; `selected` is its lead.
    multi: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    query: String,
    inline: Option<Inline>,
    menu: Option<Pop>,
    /// The Cargo workspace of the folder the open menu acts on.
    crate_workspace: Option<PathBuf>,
    /// What the file under the open context menu can run: its `main` or its tests.
    runnable: Option<crate::exec::targets::Target>,
    /// The CMake target that runs `runnable` of a C / C++ file.
    native: Option<ide_run::RunConfig>,
    runs: Option<gpui::WeakEntity<crate::exec::run::Run>>,
    autoscroll: bool,
    show_root_paths: bool,
    file_details: bool,
    compact: bool,
    flatten: bool,
    nesting: bool,
    /// The user turned File Nesting on or off; otherwise it is at its default.
    nesting_chosen: bool,
    nested_parents: HashSet<PathBuf>,
    /// The parents whose nested files are shown; the others are closed.
    open_parents: HashSet<PathBuf>,
    /// The rows closed parents hide, each with the number of shown rows before it: typing in the tree finds them.
    nested_away: Vec<(usize, PathBuf, String)>,
    /// Parents the text typed so far opened: they close again when more of it leads elsewhere.
    opened_by_typing: Vec<PathBuf>,
    /// Files just created: a parent they nest under opens once they are listed.
    fresh: HashSet<PathBuf>,
    nesting_rules: nesting::Rules,
    panes: panes::Panes,
    solution: solution::Pane,
    /// Set while a Unity project is open.
    unity: Option<ide_buildfiles::unitytree::Marks>,
    unity_meta_warnings: bool,
    sort: Sort,
    folders_first: bool,
    show_hidden: bool,
    show_excluded: bool,
    single_click_open: bool,
    preview_tab: bool,
    followed: Option<PathBuf>,
    reveal: Option<PathBuf>,
    clip: Option<(Vec<PathBuf>, bool)>,
    rows: Vec<Row>,
    ignored: IgnoredNames,
    status: HashMap<PathBuf, ChangeKind>,
    /// The part of `status` that the project's own repositories report.
    git_status: HashMap<PathBuf, ChangeKind>,
    /// Whether each file opened through a link has changes in the repository its target is in.
    linked: HashMap<PathBuf, bool>,
    linked_task: Option<Task<()>>,
    /// The branch shown beside each repository root.
    pub root_branches: HashMap<PathBuf, crate::vcs::git::RootBranch>,
    dirs: HashMap<PathBuf, ChangeKind>,
    /// The Subversion working copies of the project; the Subversion menu shows in them.
    svn_roots: Vec<PathBuf>,
    roots: Vec<SourceFolder>,
    extras: Vec<Extra>,
    /// The library roots of the External Libraries node, read when the project opens, with whether each is a folder (a
    /// jar is not).
    libs: Option<Vec<(PathBuf, bool)>>,
    /// The same libraries with links resolved, which nothing is written to (`LibraryRoots`).
    library_roots: LibraryRoots,
    /// Library rows not named after their folder: a Swift dependency and its version.
    lib_names: HashMap<PathBuf, String>,
    /// The project's SDKs under External Libraries, read when the node first opens.
    sdks: Option<Vec<LibraryGroup>>,
    sdks_request: usize,
    swift_packages: Vec<PathBuf>,
    libs_request: usize,
    /// Stops the last [`Self::load_classpaths`].
    classpaths_cancel: ide_core::CancellationToken,
    /// Counts the files looked for with [`Self::select_opened`], so a late answer for an earlier one is dropped.
    locate_request: usize,
    /// The file to select once the SDKs are read.
    locate_later: Option<PathBuf>,
    sdks_loading: bool,
    caches: crate::project::modules::Caches,
    focus: FocusHandle,
    overlay: Entity<Overlay>,
    bookmarks: Option<Entity<crate::navigate::bookmarks::Bookmarks>>,
    maven: Option<Entity<crate::lang::jvm::build::maven::MavenPanel>>,
    editors: Entity<EditorArea>,
    backend: Backend,
    scroll: UniformListScrollHandle,
    /// The most folders kept pinned over the list while it scrolls; `None` with Sticky Folders off.
    sticky: Option<usize>,
    /// The renames and moves (`refactor_move_files`), the latest last, which Undo takes back with the references they
    /// updated: as many as the host keeps.
    renamed: Vec<Renamed>,
    /// The host takes one of them back.
    undoing: bool,
    /// A rename or move is on its way, and whether Undo was chosen in the tree meanwhile.
    moving: Option<bool>,
    _plugin_marks: Subscription,
    _subscription: Subscription,
    _area: Subscription,
}

struct Renamed {
    id: u32,
    /// Each file or folder, from where it was to where it is.
    moves: Vec<(PathBuf, PathBuf)>,
    /// The folders whose listing the move (and its undo) changes, and the item Undo selects.
    reload: Vec<PathBuf>,
    restored: PathBuf,
    /// The files whose tabs closed for a move that is taken back at once: Undo opens them again.
    closed: Vec<PathBuf>,
    /// It could not be undone. When that happens again it makes room for the move before it.
    stuck: bool,
}

impl Tree {
    /// The run list the context menu's Run of a C / C++ file looks its CMake target up in.
    pub fn set_runs(&mut self, run: &Entity<crate::exec::run::Run>) {
        self.runs = Some(run.downgrade());
    }

    pub fn new(
        overlay: Entity<Overlay>,
        editors: Entity<EditorArea>,
        backend: Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe_in(&backend.events.clone(), window, |this, _, event, window, cx| {
            if matches!(event, BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. })) {
                this.load_roots(cx);
                this.load_extras(cx);
                // Which entries are excluded comes with the listings.
                let shown: Vec<PathBuf> = this
                    .children
                    .keys()
                    .filter(|d| this.root.as_ref().is_some_and(|r| d.starts_with(r)))
                    .cloned()
                    .collect();
                this.load_all(shown, cx);
            }
            // Another interpreter or JDK, or the tools may run now.
            if matches!(
                event,
                BackendEvent::Ide(
                    IdeEvent::SettingsChanged { .. } | IdeEvent::ProjectTrustChanged { trusted: true, .. }
                )
            ) && (this.sdks.is_some() || this.expanded.contains(libraries_node()))
            {
                this.load_sdks(window, cx);
            }
            if matches!(event, BackendEvent::Ide(IdeEvent::PythonPackagesChanged))
                && (this.sdks.is_some() || this.expanded.contains(libraries_node()))
            {
                this.load_sdks(window, cx);
            }
            // The Java server resolved the build: versions a BOM sets are known now.
            if matches!(event, BackendEvent::Ide(IdeEvent::LspRefresh { kind: LspRefreshKind::JavaClasspath, .. })) {
                this.load_classpaths(cx);
            }
            // The build model, which names the jars, is read in a trusted project only.
            if matches!(event, BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. })) {
                this.load_libs(cx);
            }
            if matches!(event, BackendEvent::Ide(IdeEvent::SettingsChanged { .. })) {
                this.sticky = sticky_setting(cx);
                cx.notify();
            }
            if let BackendEvent::LinkedFile { path, changed } = event {
                this.set_linked(path.clone(), *changed, cx);
            }
            if let BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) = event {
                let touched = |p: &PathBuf| created.iter().chain(modified).chain(removed).any(|c| p.starts_with(&**c));
                if this.linked.keys().any(touched) {
                    this.refresh_linked(cx);
                }
                // `go work use` and `go mod tidy`: the module folders and libraries are read again.
                let go = created
                    .iter()
                    .chain(modified)
                    .chain(removed)
                    .any(|p| p.file_name().is_some_and(|n| n == "go.work" || n == "go.mod" || n == "go.sum"));
                // An install changes the lockfile: the libraries, and which files are read-only, are read again.
                let installed = created.iter().chain(modified).chain(removed).any(|p| {
                    p.file_name().is_some_and(|n| {
                        ["package.json", "package-lock.json", "pnpm-lock.yaml", "yarn.lock", "Cargo.lock"]
                            .iter()
                            .any(|m| n == *m)
                    })
                });
                if go {
                    this.load_extras(cx);
                }
                if created.iter().chain(modified).chain(removed).any(|p| solution::matters(p)) {
                    this.load_solutions(cx);
                }
                if go || installed {
                    this.load_libs(cx);
                }
                let changed: HashSet<PathBuf> = created
                    .iter()
                    .chain(modified)
                    .chain(removed)
                    .filter_map(|p| p.parent().map(Path::to_path_buf))
                    .collect();
                let stale: Vec<PathBuf> = this.children.keys().filter(|dir| changed.contains(*dir)).cloned().collect();
                for dir in stale {
                    this.load(dir, window, cx);
                }
            }
        });
        let area = cx.subscribe_in(&editors, window, |this, _, event: &AreaEvent, window, cx| {
            if let AreaEvent::UndoFileMove(id) = event {
                this.undo_rename(Some(*id), window, cx);
            }
        });
        let o: Options = crate::app::session::ui_load(&backend.dirs.data, "tree").unwrap_or_default();
        Self {
            root: None,
            children: HashMap::new(),
            expanded: HashSet::new(),
            selected: None,
            multi: HashSet::new(),
            anchor: None,
            query: String::new(),
            inline: None,
            menu: None,
            crate_workspace: None,
            runnable: None,
            native: None,
            runs: None,
            autoscroll: o.always_select,
            show_root_paths: o.show_root_paths,
            file_details: o.file_details,
            compact: o.compact,
            flatten: o.flatten_packages,
            nesting: o.nesting.unwrap_or(true),
            nesting_chosen: o.nesting.is_some(),
            nesting_rules: rules_of(o.nesting == Some(true), o.nesting_rules),
            panes: panes::Panes::new(o.pane),
            solution: solution::Pane::default(),
            unity: None,
            unity_meta_warnings: o.unity_meta_warnings,
            nested_parents: HashSet::new(),
            open_parents: HashSet::new(),
            nested_away: Vec::new(),
            opened_by_typing: Vec::new(),
            fresh: HashSet::new(),
            sort: o.sort,
            folders_first: o.folders_first,
            show_hidden: o.show_hidden,
            show_excluded: o.show_excluded,
            single_click_open: o.single_click_open || o.autoscroll_to_source,
            preview_tab: o.preview_tab,
            followed: None,
            reveal: None,
            clip: None,
            rows: Vec::new(),
            ignored: IgnoredNames::new(&DEFAULT_IGNORED_NAMES.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()),
            status: HashMap::new(),
            git_status: HashMap::new(),
            linked: HashMap::new(),
            linked_task: None,
            root_branches: HashMap::new(),
            dirs: HashMap::new(),
            svn_roots: Vec::new(),
            roots: Vec::new(),
            extras: Vec::new(),
            libs: None,
            library_roots: LibraryRoots::default(),
            lib_names: HashMap::new(),
            sdks: None,
            sdks_request: 0,
            swift_packages: Vec::new(),
            libs_request: 0,
            classpaths_cancel: Default::default(),
            locate_request: 0,
            locate_later: None,
            sdks_loading: false,
            caches: crate::project::modules::Caches::from_env(),
            focus: cx.focus_handle(),
            overlay,
            bookmarks: None,
            maven: None,
            editors,
            backend,
            scroll: UniformListScrollHandle::new(),
            sticky: sticky_setting(cx),
            renamed: Vec::new(),
            undoing: false,
            moving: None,
            _subscription: subscription,
            _plugin_marks: crate::plugins::editor::decorations::observe(cx, |_, cx| cx.notify()),
            _area: area,
        }
    }

    pub fn set_root(&mut self, root: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.children.clear();
        self.open_parents.clear();
        self.expanded.clear();
        self.linked.clear();
        self.show_status(cx);
        self.panes.forget();
        self.forget_solutions();
        self.selected = None;
        self.multi.clear();
        self.inline = None;
        self.root = root.clone();
        self.renamed.clear();
        self.roots.clear();
        self.extras.clear();
        self.libs = None;
        self.library_roots = LibraryRoots::default();
        self.lib_names.clear();
        self.sdks = None;
        self.sdks_loading = false;
        self.sdks_request += 1;
        self.swift_packages.clear();
        self.classpaths_cancel.cancel();
        self.caches.classpaths.clear();
        self.locate_request += 1;
        self.libs_request += 1;
        if let Some(root) = root {
            self.expanded.insert(root.clone());
            self.load(root, window, cx);
            self.load_roots(cx);
            self.load_extras(cx);
            self.load_solutions(cx);
            // Their files open read-only however they are reached, so they are known before the node opens.
            self.load_libs(cx);
        }
        self.rebuild();
        cx.notify();
    }

    /// The selected folder when the tree has the keyboard and the folder is excluded: a search of the whole
    /// project would leave it out.
    pub fn excluded_folder(&self, window: &Window, cx: &App) -> Option<PathBuf> {
        let [path] = self.selection().try_into().ok()?;
        if !self.focus.contains_focused(window, cx) || !self.rows.iter().any(|r| r.path == path && r.dir) {
            return None;
        }
        let rel = path.strip_prefix(self.root.as_ref()?).ok().map(|_| self.relative(&path))?;
        let holders = self.roots.iter().filter(|r| within(&rel, &r.path));
        holders.max_by_key(|r| r.path.len()).is_some_and(|r| r.kind == RootKind::Excluded).then_some(path)
    }

    /// The name and the path (home as `~`) the root row shows.
    pub fn root_label(&self) -> Option<(String, String)> {
        let root = self.root.as_deref()?;
        let name = root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
        Some((name, home_relative(root)))
    }

    /// Reads the library roots from `caches` instead of the environment, when External Libraries opens.
    pub fn set_caches(&mut self, caches: crate::project::modules::Caches) {
        self.caches = caches;
        self.libs = None;
        self.libs_request += 1;
    }

    /// The extra top-level rows: module roots outside the project (with their path) and the scratches.
    pub fn extra_roots(&self) -> Vec<(String, Option<String>)> {
        self.rows.iter().filter(|r| r.depth == 0).map(|r| (r.name.clone(), r.detail.clone())).collect()
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref().filter(|p| !self.panes.virtuals.contains_key(*p))
    }

    pub fn select(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.multi.clear();
        self.anchor = Some(path.clone());
        self.selected = Some(path);
        cx.notify();
    }

    /// Selects `paths` together, as Cmd-click does; the last one leads.
    pub fn select_many(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.selected = paths.last().cloned();
        self.anchor = self.selected.clone();
        self.multi = paths.into_iter().collect();
        cx.notify();
    }

    /// The selected paths in the order of the rows; a virtual folder has none.
    pub fn selection(&self) -> Vec<PathBuf> {
        let mut paths = self.selected_rows();
        paths.retain(|p| !self.panes.virtuals.contains_key(p));
        paths
    }

    fn selected_rows(&self) -> Vec<PathBuf> {
        if self.multi.is_empty() {
            return self.selected.iter().cloned().collect();
        }
        self.rows.iter().filter(|r| self.multi.contains(&r.path)).map(|r| r.path.clone()).collect()
    }

    fn is_selected(&self, path: &Path) -> bool {
        self.selected.as_deref() == Some(path) || self.multi.contains(path)
    }

    pub fn autoscroll(&self) -> bool {
        self.autoscroll
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn inline_input(&self) -> Option<Entity<InputState>> {
        self.inline.as_ref().map(|i| i.input.clone())
    }

    fn index_of(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|r| !r.new && r.path == path)
    }

    /// Selection by click: plain, Cmd/Ctrl toggles one, Shift takes the range from the anchor.
    fn click_select(&mut self, i: usize, mods: Modifiers) {
        let Some(path) = self.rows.get(i).map(|r| r.path.clone()) else { return };
        if mods.shift {
            let from = self.anchor.as_deref().and_then(|a| self.index_of(a)).unwrap_or(i);
            let (lo, hi) = (from.min(i), from.max(i));
            self.multi = self.rows[lo..=hi].iter().filter(|r| !r.new).map(|r| r.path.clone()).collect();
            self.selected = Some(path);
        } else if mods.platform || mods.control {
            let mut all = self.selected_rows();
            if let Some(at) = all.iter().position(|p| *p == path) {
                all.remove(at);
            } else {
                all.push(path.clone());
            }
            self.selected = all.contains(&path).then(|| path.clone()).or_else(|| all.last().cloned());
            self.multi = all.into_iter().collect();
            self.anchor = Some(path);
        } else {
            self.multi.clear();
            self.anchor = Some(path.clone());
            self.selected = Some(path);
        }
    }

    /// The open folders whose contents are on screen.
    pub fn open_folders(&self) -> std::collections::BTreeSet<PathBuf> {
        let open = self.rows.iter().filter(|r| r.dir && self.expanded.contains(&r.path));
        open.filter(|r| !self.panes.virtuals.contains_key(&r.path)).map(|r| r.path.clone()).collect()
    }

    pub fn is_loaded(&self, dir: &Path) -> bool {
        self.children.contains_key(dir)
    }

    pub fn visible_depth(&self, path: &Path) -> Option<usize> {
        self.rows.iter().find(|r| r.path == path).map(|r| r.depth)
    }

    pub fn visible(&self) -> Vec<String> {
        self.rows.iter().filter(|r| r.depth > 0).map(|r| r.name.clone()).collect()
    }

    /// The grey text after each of [`Self::visible`].
    pub fn details(&self) -> Vec<Option<String>> {
        self.rows.iter().filter(|r| r.depth > 0).map(|r| r.detail.clone()).collect()
    }

    fn load(&mut self, dir: PathBuf, _: &mut Window, cx: &mut Context<Self>) {
        self.load_all(vec![dir], cx);
    }

    /// The project's machine is back. A server that was started again knows none of the moves, and gives their ids to
    /// others.
    pub fn reconnected(&mut self, restarted: bool, window: &mut Window, cx: &mut Context<Self>) {
        if restarted {
            self.renamed.clear();
        }
        self.reload(window, cx);
    }

    /// Reads every folder shown again: the changes made while the connection was down were not reported.
    pub fn reload(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.load_all(self.children.keys().cloned().collect(), cx);
        self.load_extras(cx);
    }

    /// Reads the folders together and rebuilds the rows once.
    fn load_all(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        let tasks: Vec<_> = dirs
            .iter()
            .map(|dir| {
                let dir = dir.clone();
                self.backend.call(cx, move |host, w| async move { ops::fs::fs_read_dir(&host, &w, dir).await })
            })
            .collect();
        cx.spawn(async move |this, cx| {
            let results = futures::future::join_all(tasks).await;
            this.update(cx, |this, cx| {
                for (dir, result) in dirs.into_iter().zip(results) {
                    match result {
                        Ok(entries) => {
                            this.children.insert(dir.clone(), entries);
                            this.mark_unity(&dir, cx);
                            this.prefetch(&dir, cx);
                        }
                        Err(e) => {
                            // A folder deleted since it was listed only leaves the tree; the project's own is missed.
                            let gone = e.kind == ide_core::error::ErrorKind::NotFound;
                            if !gone || this.root.as_ref() == Some(&dir) {
                                let message = format!("Cannot read {}: {}", dir.display(), e.message);
                                this.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
                            }
                            this.children.remove(&dir);
                            this.expanded.remove(&dir);
                        }
                    }
                }
                this.rebuild();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set_root_branches(
        &mut self,
        branches: HashMap<PathBuf, crate::vcs::git::RootBranch>,
        cx: &mut Context<Self>,
    ) {
        self.root_branches = branches;
        cx.notify();
    }

    /// The branch after the name of a repository root, with its commits to push and pull and a mark for local changes.
    fn root_branch(&self, row: &str, path: &Path, cx: &App) -> Option<Div> {
        let b = self.root_branches.get(path)?;
        let selector = format!("tree-branch-{row}");
        let p = *theme::palette(cx);
        let count = |icon: &str, n: u32| {
            (n > 0).then(|| {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .child(icons::icon_tinted(icon, px(12.), Some(p.accent), cx))
                    .child(n.to_string())
            })
        };
        // The path after it gives way first.
        let label = div()
            .debug_selector(move || selector)
            .flex_none()
            .max_w(relative(0.6))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .text_size(metrics::fs_small())
            .text_color(p.fg_muted)
            .child(
                div()
                    .id(SharedString::from(format!("tree-branch-name-{row}")))
                    .min_w_0()
                    .truncate()
                    .child(b.branch.clone())
                    .when_some(b.detached.clone(), |d, commit| {
                        let text = crate::app::locale::message("Detached HEAD at {commit}", "commit", &commit);
                        d.tooltip(theme::tooltip_raw(text))
                    }),
            )
            .children(count("vcs-outgoing", b.outgoing))
            .children(count("vcs-incoming", b.incoming))
            .children((b.changed > 0).then(|| {
                div()
                    .id(SharedString::from(format!("tree-branch-changed-{row}")))
                    .flex_none()
                    .text_color(p.vcs_modified)
                    .tooltip(theme::tooltip_raw(crate::app::locale::message(
                        "{n} changed files",
                        "n",
                        &b.changed.to_string(),
                    )))
                    .child("*")
            }));
        Some(label)
    }

    pub fn set_svn_roots(&mut self, roots: Vec<PathBuf>) {
        self.svn_roots = roots;
    }

    /// Whether the project that opens next is a Unity project.
    pub fn set_unity(&mut self, unity: bool) {
        self.unity = unity.then(Default::default);
    }

    fn mark_unity(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let (Some(root), Some(marks)) = (self.root.clone(), self.unity.as_mut()) else { return };
        for path in marks.folder(&root, dir, &self.children) {
            let file = path.clone();
            let task =
                self.backend.call(cx, move |host, w| async move { ops::fs::fs_read_text(&host, &w, file).await });
            let root = root.clone();
            cx.spawn(async move |this, cx| {
                let Ok(text) = task.await else { return };
                this.update(cx, |this, cx| {
                    if let Some(marks) = this.unity.as_mut().filter(|_| this.root.as_ref() == Some(&root)) {
                        marks.set_name(path, &text);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// What the tree shows beside `path` in a Unity project: a missing `.meta` file and its assembly's name.
    pub fn unity_marks(&self, path: &Path) -> (bool, Option<String>) {
        let Some(marks) = &self.unity else { return (false, None) };
        (self.unity_meta_warnings && marks.missing_meta(path), marks.assembly(path).map(str::to_owned))
    }

    /// Colours the names of the files git reports as changed.
    pub fn set_status(&mut self, changes: &[FileStatus], cx: &mut Context<Self>) {
        self.git_status =
            changes.iter().filter_map(|c| Some((c.path.to_path_buf(), c.unstaged.or(c.staged)?))).collect();
        self.show_status(cx);
    }

    /// A file opened through a link, which only the editor knows about: its colour stays when its tab closes. The
    /// status of the project's own repositories comes first.
    fn set_linked(&mut self, path: PathBuf, changed: Option<bool>, cx: &mut Context<Self>) {
        match changed {
            Some(changed) => self.linked.insert(path, changed),
            None => self.linked.remove(&path),
        };
        self.show_status(cx);
    }

    /// Asks again for the changes of the files opened through links: a commit in their repository sends no event.
    pub fn refresh_linked(&mut self, cx: &mut Context<Self>) {
        if self.linked.is_empty() {
            return;
        }
        let paths: Vec<PathBuf> = self.linked.keys().cloned().collect();
        let task = self.backend.call(cx, move |host, w| async move {
            let mut found = Vec::new();
            for path in paths {
                // It fails while the tab of the file closes: then the colour stays until the next time.
                if let Ok((hunks, linked)) = crate::edit::paint::decor::changes_of(&host, &w, path.clone()).await {
                    found.push((path, linked.then_some(!hunks.is_empty())));
                }
            }
            Ok(found)
        });
        self.linked_task = Some(cx.spawn(async move |this, cx| {
            let Ok(found) = task.await else { return };
            this.update(cx, |this, cx| {
                for (path, changed) in found {
                    // The project may have been closed meanwhile.
                    if this.linked.contains_key(&path) {
                        this.set_linked(path, changed, cx);
                    }
                }
            })
            .ok();
        }));
    }

    fn show_status(&mut self, cx: &mut Context<Self>) {
        let linked = self.linked.iter().filter(|(_, changed)| **changed);
        let mut status: HashMap<PathBuf, ChangeKind> =
            linked.map(|(path, _)| (path.clone(), ChangeKind::Modified)).collect();
        status.extend(self.git_status.iter().map(|(path, kind)| (path.clone(), *kind)));
        if status != self.status {
            let dirs = folder_status(&status);
            self.dirs = dirs;
            self.status = status;
            cx.notify();
        }
    }

    fn load_roots(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move { ide_host::ops::project::project_roots(&host, &w) });
        cx.spawn(async move |this, cx| {
            if let Ok(found) = task.await {
                this.update(cx, |this, cx| {
                    this.roots = found.roots;
                    this.read_flat_packages(cx);
                    this.rebuild();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The module folders outside the project and the scratches folder, listed after the project's own rows.
    fn load_extras(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let started = root.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let build = ops::build::build_model(&host, &w).await.ok();
            let attached = ops::project::project_workspace_members(&host, &w)
                .map(|members| members.into_iter().map(|m| m.root.into_path_buf()).collect())
                .unwrap_or_default();
            let modules = {
                let host = host.clone();
                tokio::task::spawn_blocking(move || {
                    crate::project::modules::module_dirs(&host, &root, build.as_ref(), attached)
                })
            }
            .await
            .unwrap_or_default();
            let scratches = ops::fs::fs_scratches_dir(&host).await.ok().map(|d| d.into_path_buf());
            Ok((modules, scratches))
        });
        cx.spawn(async move |this, cx| {
            if let Ok((modules, scratches)) = task.await {
                this.update(cx, |this, cx| {
                    if this.root.as_ref() != Some(&started) {
                        return;
                    }
                    let name = |p: &Path| {
                        p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
                    };
                    this.extras = modules
                        .into_iter()
                        .map(|path| Extra { label: name(&path), path, module: true })
                        .chain(scratches.map(|path| Extra {
                            path,
                            label: "Scratches and Consoles".into(),
                            module: false,
                        }))
                        .collect();
                    this.rebuild();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn folder_kinds(&self) -> Vec<(String, icons::FolderKind)> {
        self.rows.iter().filter(|r| r.dir).map(|r| (r.name.clone(), r.kind)).collect()
    }

    pub fn file_status(&self, path: &Path) -> Option<ChangeKind> {
        self.status.get(path).copied()
    }

    pub fn dir_status(&self, dir: &Path) -> Option<ChangeKind> {
        self.dirs.get(dir).copied()
    }

    /// The one folder a compacted chain continues into: the only visible entry of `dir`, if it is a folder.
    fn chain_next(&self, dir: &FileEntry) -> Option<&FileEntry> {
        let mut shown = self.shown(&dir.path);
        let only = shown.next().filter(|_| shown.next().is_none())?;
        (only.kind == EntryKind::Dir
            && only.ignored == dir.ignored
            && only.excluded == dir.excluded
            && !self.panes.inlined.contains(&*dir.path)
            && !self.panes.inlined.contains(&*only.path)
            && self.inline.as_ref().is_none_or(|i| *i.dir != *only.path))
        .then_some(only)
    }

    fn shown<'a>(&'a self, dir: &Path) -> impl Iterator<Item = &'a FileEntry> {
        self.children
            .get(dir)
            .into_iter()
            .flatten()
            .filter(|e| self.show_hidden || !self.ignored.is_ignored_name(&e.name))
            .filter(|e| self.show_excluded || !e.excluded)
    }

    /// Whether the folder was read and has nothing to show: its row has no arrow. The project's own row keeps it.
    pub fn reads_empty(&self, dir: &Path) -> bool {
        self.children.contains_key(dir)
            && self.root.as_deref() != Some(dir)
            && !self.shown(dir).any(|e| self.flat_root(dir) || !self.listed_flat(dir, e))
    }

    /// A compacted chain needs the folders it runs into: below an open folder every folder is read, then only the
    /// single folder a chain continues with.
    fn prefetch(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let packages = self.unread_packages(dir);
        if !packages.is_empty() {
            self.load_all(packages, cx);
        }
        if !self.compact {
            return;
        }
        let open = self.expanded.contains(dir);
        let next: Vec<PathBuf> = {
            let shown: Vec<&FileEntry> = self.shown(dir).collect();
            shown
                .iter()
                .filter(|e| e.kind == EntryKind::Dir && (open || shown.len() == 1))
                .filter(|e| !self.children.contains_key(&*e.path))
                .map(|e| e.path.to_path_buf())
                .collect()
        };
        if !next.is_empty() {
            self.load_all(next, cx);
        }
    }

    /// `path` below the project root, `/`-separated (the whole path outside it).
    fn relative(&self, path: &Path) -> String {
        let below = self.root.as_deref().and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path);
        below.to_string_lossy().replace('\\', "/")
    }

    fn rebuild(&mut self) {
        if self.panes.is_active()
            && let Some(path) = self.reveal.clone()
        {
            self.open_groups_above(&path);
        }
        let solutions = self.is_solution_pane();
        if solutions && let Some(path) = self.reveal.clone() {
            self.open_solutions_above(&path);
        }
        self.note_inlined();
        let mut rows = Vec::new();
        if let Some(root) = self.root.as_ref().filter(|r| self.expanded.contains(*r)) {
            if solutions {
                self.walk_solutions(&mut rows);
            } else {
                self.walk(root, 1, &mut rows);
            }
        }
        let mut libraries_done = false;
        for extra in &self.extras {
            if !extra.module && !libraries_done {
                self.push_libraries(&mut rows);
                libraries_done = true;
            }
            rows.push(Row {
                path: extra.path.clone(),
                name: if extra.module {
                    extra.label.clone()
                } else {
                    crate::app::locale::text(&extra.label).to_string()
                },
                depth: 0,
                dir: true,
                dimmed: false,
                kind: icons::FolderKind::Plain,
                new: false,
                detail: extra.module.then(|| home_relative(&extra.path)),
            });
            if self.expanded.contains(&extra.path) {
                self.walk(&extra.path, 1, &mut rows);
            }
        }
        if !libraries_done {
            self.push_libraries(&mut rows);
        }
        self.nested_parents.clear();
        self.nested_away.clear();
        if self.nesting && !self.panes.is_active() {
            // Hide folded rows only after walking the actual directory. Reveal can reopen
            // every visual parent even when the directory finished loading asynchronously.
            self.nested_parents.extend(rows.windows(2).filter_map(|pair| {
                let parent = &pair[0];
                (!parent.dir && !parent.new && parent.depth < pair[1].depth).then(|| parent.path.clone())
            }));
            // Neither what is looked for, nor the selection, nor a new file is hidden.
            let mut above: Vec<usize> = Vec::new();
            for (i, row) in rows.iter().enumerate() {
                above.truncate(above.partition_point(|&j| rows[j].depth < row.depth));
                let wanted = !row.new
                    && (self.reveal.as_ref() == Some(&row.path)
                        || self.selected.as_ref() == Some(&row.path)
                        || self.fresh.remove(&row.path));
                if wanted {
                    let parents = above.iter().map(|&j| &rows[j].path).filter(|p| self.nested_parents.contains(*p));
                    self.open_parents.extend(parents.cloned());
                }
                above.push(i);
            }
            let mut closed_at = None;
            let mut shown = 0;
            let (open, parents, away) = (&self.open_parents, &self.nested_parents, &mut self.nested_away);
            rows.retain(|row| {
                if closed_at.is_some_and(|depth| row.depth > depth) {
                    away.push((shown, row.path.clone(), row.name.clone()));
                    return false;
                }
                closed_at = (parents.contains(&row.path) && !open.contains(&row.path)).then_some(row.depth);
                shown += 1;
                true
            });
        }
        self.rows = rows;
        self.note_virtuals();
        self.find_ungrouped();
        if let Some(path) = self.reveal.clone()
            && let Some(i) = self.index_of(&path)
        {
            self.reveal = None;
            self.multi.clear();
            self.anchor = Some(path.clone());
            self.selected = Some(path);
            self.scroll.scroll_to_item(i, ScrollStrategy::Center);
        }
    }

    fn walk(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        if let Some(inline) = self.inline.as_ref().filter(|i| i.dir == dir) {
            rows.push(Row {
                path: dir.join(""),
                name: String::new(),
                depth,
                dir: inline.folder,
                dimmed: false,
                kind: icons::FolderKind::Plain,
                new: true,
                detail: None,
            });
        }
        let from = rows.len();
        self.push_contents(dir, depth, rows);
        self.name_origins(dir, depth, &mut rows[from..]);
    }

    fn push_contents(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        if !self.walk_grouped(dir, depth, rows) {
            self.entry_rows(dir, depth).into_iter().for_each(|row| self.push_entry(row, rows));
        }
    }

    /// A row for each entry of `dir` that is shown, in order, without what is below them.
    fn entry_rows(&self, dir: &Path, depth: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        // The packages of a flattened source root have a qualified name.
        let mut entries: Vec<(&FileEntry, Option<String>)> =
            self.shown(dir).filter(|e| !self.listed_flat(dir, e)).map(|e| (e, None)).collect();
        entries.extend(self.flat_packages(dir).into_iter().map(|(name, e)| (e, Some(name))));
        let is_dir = |e: &FileEntry| e.kind == EntryKind::Dir || e.target_kind == Some(EntryKind::Dir);
        let extension = |e: &FileEntry| e.name.rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default();
        entries.sort_by(|(a, a_name), (b, b_name)| {
            let by_name =
                || ide_vfs::natural_cmp(a_name.as_ref().unwrap_or(&a.name), b_name.as_ref().unwrap_or(&b.name));
            let first = if self.folders_first { is_dir(b).cmp(&is_dir(a)) } else { std::cmp::Ordering::Equal };
            first.then_with(|| match self.sort {
                Sort::Name => by_name(),
                Sort::Type => extension(a).cmp(&extension(b)).then_with(by_name),
                Sort::Modified => b.mtime_ms.total_cmp(&a.mtime_ms),
            })
        });
        let order = if self.nesting && !self.panes.is_active() {
            let names = entries.iter().map(|(e, _)| (!is_dir(e)).then_some(e.name.as_str())).collect::<Vec<_>>();
            nesting::order(&names, &self.nesting_rules)
        } else {
            (0..entries.len()).map(|i| (i, 0)).collect()
        };
        for (index, indent) in order {
            let (entry, package) = &entries[index];
            let entry = *entry;
            let depth = depth + indent;
            let is_dir = is_dir(entry);
            if is_dir && self.is_other_project(&entry.path) {
                continue;
            }
            let mut end = entry;
            let mut names = vec![entry.name.clone()];
            while self.compact
                && package.is_none()
                && is_dir
                && entry.kind == EntryKind::Dir
                && !ends_chain(&self.relative(&end.path))
                && let Some(next) = self.chain_next(end)
            {
                end = next;
                names.push(next.name.clone());
            }
            let path = end.path.to_path_buf();
            let name = match package {
                Some(package) => package.clone(),
                None if names.len() > 1 => chain_label(&names, &self.relative(dir)),
                None => entry.name.clone(),
            };
            rows.push(Row {
                path: path.clone(),
                name,
                depth,
                dir: is_dir,
                dimmed: entry.ignored || entry.excluded || entry.hidden,
                kind: if is_dir {
                    folder_kind(&self.relative(&path), &self.roots, end.excluded)
                } else {
                    icons::FolderKind::Plain
                },
                new: false,
                detail: None,
            });
        }
        rows
    }

    fn push_entry(&self, row: Row, rows: &mut Vec<Row>) {
        if row.dir && self.is_inlined(&row.path) {
            return self.push_contents(&row.path, row.depth, rows);
        }
        let open = (row.dir && self.expanded.contains(&row.path)).then(|| (row.path.clone(), row.depth + 1));
        rows.push(row);
        if let Some((path, depth)) = open {
            self.walk(&path, depth, rows);
        }
    }

    pub fn options_open(&self) -> bool {
        matches!(self.menu, Some(Pop::Options(_)))
    }

    /// Opens `dir` and the loaded folders above it that a compacted chain row folds into it.
    fn open_chain(&mut self, dir: &Path) {
        self.expanded.insert(dir.to_path_buf());
        for up in dir.ancestors().skip(1).take_while(|a| self.children.contains_key(*a)) {
            if !self.expanded.insert(up.to_path_buf()) {
                break;
            }
        }
    }

    fn toggle(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.expanded.remove(&path) {
            self.open_chain(&path);
            if let Some(row) = self.panes.virtuals.get(&path) {
                // Its rows are the folder's own, or those of a project's folder.
                if let Some(dir) = row.files.clone().filter(|d| !self.children.contains_key(d)) {
                    self.load(dir, window, cx);
                }
            } else if path == libraries_node() {
                if self.libs.is_none() {
                    self.load_libs(cx);
                }
                if self.sdks.is_none() {
                    self.load_sdks(window, cx);
                }
            } else if path.starts_with(libraries_node()) {
                // An SDK, whose folders came with it.
            } else if self.children.contains_key(&path) {
                self.prefetch(&path, cx);
            } else {
                self.load(path, window, cx);
            }
        }
        self.rebuild();
        cx.notify();
    }

    fn toggle_nested(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.open_parents.remove(&path) {
            self.open_parents.insert(path.clone());
        }
        self.select(path, cx);
        self.rebuild();
        cx.notify();
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index).filter(|r| !r.new) else { return };
        let (path, dir) = (row.path.clone(), row.dir);
        self.select(path.clone(), cx);
        if !dir && path.extension().is_some_and(|e| e == "jar") {
            return;
        }
        if dir {
            return self.toggle(path, window, cx);
        }
        let path = match self.panes.virtuals.get(&path) {
            Some(row) => row.file.clone(),
            None => Some(path),
        };
        if let Some(path) = path {
            cx.emit(TreeEvent::Open(path));
        }
    }

    fn open_selected(&mut self, _: &Open, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.selected.as_ref().and_then(|s| self.index_of(s)) {
            self.activate(i, window, cx);
        }
    }

    fn current(&self) -> Option<usize> {
        self.selected.as_ref().and_then(|s| self.index_of(s))
    }

    /// Moves the selection to row `to`; `extend` keeps the anchor and selects the range up to it.
    fn go(&mut self, to: usize, extend: bool, cx: &mut Context<Self>) {
        let Some(path) = self.rows.get(to).filter(|r| !r.new).map(|r| r.path.clone()) else { return };
        if extend {
            let from = self.anchor.as_deref().and_then(|a| self.index_of(a)).or_else(|| self.current()).unwrap_or(to);
            self.multi =
                self.rows[from.min(to)..=from.max(to)].iter().filter(|r| !r.new).map(|r| r.path.clone()).collect();
            self.selected = Some(path);
        } else {
            self.select(path, cx);
            self.peek(cx);
        }
        self.show_row(to);
        cx.notify();
    }

    /// Scrolls to the row when it is out of sight or under the pinned folders.
    fn show_row(&self, i: usize) {
        let holders = self.holders(i);
        let slots = self.sticky.map_or(0, |max| holders.min(max));
        let (scroll, height) = self.scrolled();
        if slots > 0 && (i as f32) * height < scroll + slots as f32 * height {
            self.scroll.scroll_to_item_strict_with_offset(i, ScrollStrategy::Top, slots);
        } else {
            self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
    }

    /// How many folders above row `i` hold it.
    fn holders(&self, i: usize) -> usize {
        let Some(mut depth) = self.rows.get(i).map(|r| r.depth) else { return 0 };
        let mut found = 0;
        for row in self.rows[..i].iter().rev() {
            if depth == 0 {
                break;
            }
            if row.depth < depth {
                depth = row.depth;
                found += usize::from(row.dir);
            }
        }
        found
    }

    /// How far the list is scrolled, and the height of a row.
    fn scrolled(&self) -> (f32, f32) {
        (-f32::from(self.scroll.0.borrow().base_handle.offset().y), f32::from(metrics::row()))
    }

    /// The pinned folders over the list: a click selects the folder and scrolls back to it, the chevron folds it.
    fn sticky_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let max = self.sticky?;
        let p = *theme::palette(cx);
        let (scroll, height) = self.scrolled();
        let shape: Vec<(usize, bool)> = self.rows.iter().map(|r| (r.depth, r.dir)).collect();
        let pinned = sticky_rows(&shape, scroll, height, max);
        let bottom = pinned.last()?.1 + height;
        // The first ones last: a pushed folder slides under the one that holds it.
        let rows = pinned.into_iter().enumerate().rev().filter_map(|(slot, (i, y))| {
            let row = self.rows.get(i)?;
            let selected = self.is_selected(&row.path);
            Some(
                div()
                    .id(("sticky", i))
                    .debug_selector(move || format!("tree-sticky-{slot}"))
                    .absolute()
                    .top(px(y))
                    .left_0()
                    .right_0()
                    .h(metrics::row())
                    .px(px(6.))
                    .bg(p.island)
                    .child(
                        div()
                            .size_full()
                            .pl(px(4.) + metrics::TREE_INDENT * row.depth as f32)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .cursor_pointer()
                            .rounded(metrics::control_radius())
                            .when(selected, |d| d.bg(p.selected))
                            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                            .text_color(if row.dimmed { p.fg_subtle } else { p.fg })
                            .child(
                                div()
                                    .id(("sticky-toggle", i))
                                    .debug_selector(move || format!("tree-sticky-toggle-{slot}"))
                                    .size(metrics::ICON)
                                    .flex_none()
                                    .child(icons::icon("chevron-down", metrics::ICON, cx))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        window.focus(&this.focus, cx);
                                        this.scroll_to_slot(i, slot);
                                        this.activate(i, window, cx);
                                    })),
                            )
                            .child(icons::folder_icon(row.kind, metrics::ICON, cx))
                            .child(div().min_w_0().truncate().child(row.name.clone())),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            if this.rows.get(i).is_some_and(|r| !this.is_selected(&r.path)) {
                                this.click_select(i, Modifiers::none());
                            }
                            this.open_menu(Pop::Item(event.position), cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.click_select(i, event.modifiers());
                        this.scroll_to_slot(i, slot);
                        cx.notify();
                    })),
            )
        });
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(bottom))
                .overflow_hidden()
                .block_mouse_except_scroll()
                .border_b_1()
                .border_color(p.border)
                .children(rows)
                .into_any_element(),
        )
    }

    /// Scrolls the row to the pinned slot at once, so the folders pinned in the next frame are the right ones.
    fn scroll_to_slot(&self, row: usize, slot: usize) {
        let handle = self.scroll.0.borrow().base_handle.clone();
        let y = metrics::row() * row.saturating_sub(slot) as f32;
        handle.set_offset(point(handle.offset().x, -y.min(handle.max_offset().y)));
    }

    fn toggle_sticky(&mut self, cx: &mut Context<Self>) {
        let on = self.sticky.is_none();
        let task = self.backend.call(cx, move |host, w| async move {
            let scope = ide_workspace::SettingsScope::Global;
            ops::project::settings_set(&host, &w, scope, "appearance.treeStickyScroll".into(), on.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
                }
                this.sticky = sticky_setting(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows the selected file as the options ask, keeping the focus in the tree: in the preview tab, else in a tab
    /// of its own. A file another tool opens waits for a double click or Enter.
    fn peek(&self, cx: &mut Context<Self>) {
        if !(self.preview_tab || self.single_click_open) || !self.multi.is_empty() {
            return;
        }
        let Some(path) = self.selected.clone() else { return };
        if path.extension().is_some_and(|e| e == "jar" || e == "cpuprofile")
            || self.panes.virtuals.contains_key(&path)
            || !self.rows.iter().any(|r| r.path == path && !r.dir && !r.new)
        {
            return;
        }
        cx.emit(if self.preview_tab { TreeEvent::Preview(path) } else { TreeEvent::Peek(path) });
    }

    fn step(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        if !extend && !self.query.is_empty() && delta.unsigned_abs() == 1 {
            let from = self.current().map(|i| (i + 1, 0));
            let found = self.matches();
            let next = match (from, delta > 0) {
                (Some(from), true) => found.iter().find(|(at, _)| *at > from).or(found.first()),
                (Some(from), false) => found.iter().rev().find(|(at, _)| *at < from).or(found.last()),
                (None, true) => found.first(),
                (None, false) => found.last(),
            };
            if let Some((_, path)) = next.cloned() {
                self.go_to(path, cx);
            }
            return;
        }
        let next = self.current().map_or(0, |i| (i as isize + delta).clamp(0, self.rows.len() as isize - 1) as usize);
        self.go(next, extend, cx);
    }

    /// Right opens a folder, then walks into it; Left closes it, then walks out to the parent.
    fn sideways(&mut self, right: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.current() else { return };
        let (path, dir, depth) = (self.rows[i].path.clone(), self.rows[i].dir, self.rows[i].depth);
        let open = self.expanded.contains(&path);
        if self.nested_parents.contains(&path) && right != self.open_parents.contains(&path) {
            self.toggle_nested(path, cx);
        } else if right && dir && !open {
            self.toggle(path, window, cx);
        } else if right && self.rows.get(i + 1).is_some_and(|r| r.depth > depth) {
            self.go(i + 1, false, cx);
        } else if !right && dir && open {
            self.toggle(path, window, cx);
        } else if !right && let Some(parent) = (0..i).rev().find(|j| self.rows[*j].depth < depth) {
            self.go(parent, false, cx);
        }
    }

    pub fn open_options(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.open_menu(Pop::Options(at), cx);
    }

    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.expanded.clear();
        self.open_parents.clear();
        self.expanded.extend(self.root.clone());
        // The selection does not keep its parent open here.
        let selected = self.selected.take();
        self.rebuild();
        self.selected = selected;
        if self.selected.as_ref().is_some_and(|s| self.index_of(s).is_none()) {
            self.selected = None;
            self.multi.clear();
        }
        cx.notify();
    }

    /// Opens the selected folder and every folder below it that is already loaded.
    pub fn expand_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folders = self.selected_rows().into_iter().filter(|p| self.panes.virtuals.contains_key(p));
        self.expanded.extend(folders.collect::<Vec<_>>());
        for path in self.selection() {
            let all: Vec<PathBuf> = self.children.keys().filter(|d| d.starts_with(&path)).cloned().collect();
            if self.rows.iter().any(|r| r.path == path && r.dir) {
                self.expanded.insert(path.clone());
                if !self.children.contains_key(&path) {
                    self.load(path.clone(), window, cx);
                }
            }
            self.open_parents.extend(self.nested_parents.iter().filter(|file| file.starts_with(&path)).cloned());
            self.expanded.extend(all);
        }
        self.rebuild();
        cx.notify();
    }

    /// Shows `path` in the tree: its folders open (and load), then it is selected and scrolled to.
    pub fn select_opened(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.locate_request += 1;
        self.locate_later = None;
        let Some(root) = self.root.clone().filter(|r| path.starts_with(r)) else {
            return self.select_library_file(path, window, cx);
        };
        for dir in path.ancestors().skip(1).take_while(|d| d.starts_with(&root)) {
            self.expanded.insert(dir.to_path_buf());
            if !self.children.contains_key(dir) {
                self.load(dir.to_path_buf(), window, cx);
            }
        }
        self.reveal = Some(path.to_path_buf());
        self.rebuild();
        cx.notify();
    }

    /// Shows the folder `dir` selected and open.
    pub fn open_folder(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.select_opened(dir, window, cx);
        if self.expanded.insert(dir.to_path_buf()) && !self.children.contains_key(dir) {
            self.load(dir.to_path_buf(), window, cx);
        }
        self.select(dir.to_path_buf(), cx);
        self.rebuild();
    }

    /// With "Always Select Opened File" on, the tree follows the editor.
    pub fn follow(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.autoscroll
            && path != self.followed
            && let Some(path) = path.as_deref()
        {
            self.select_opened(path, window, cx);
        }
        // A file of an SDK is read-only: they are read when a file outside the project may be one of theirs.
        if self.sdks.is_none()
            && !self.sdks_loading
            && path != self.followed
            && path.as_ref().is_some_and(|p| {
                p.is_absolute() && !self.root.as_ref().is_some_and(|r| p.starts_with(r)) && !ide_vfs::is_archive_path(p)
            })
        {
            self.load_sdks(window, cx);
        }
        self.followed = path;
    }

    pub fn set_autoscroll(&mut self, on: bool, cx: &mut Context<Self>) {
        self.autoscroll = on;
        self.followed = None;
        cx.notify();
    }

    /// Typing in the tree: the first row whose name holds the text is selected.
    fn type_ahead(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.query.is_empty() {
            self.opened_by_typing.clear();
        }
        self.query.push_str(text);
        self.jump(cx);
    }

    fn jump(&mut self, cx: &mut Context<Self>) {
        let from = (self.current().unwrap_or(0) + 1, 0);
        let found = self.matches();
        if let Some((_, path)) = found.iter().find(|(at, _)| *at >= from).or(found.first()).cloned() {
            for parent in std::mem::take(&mut self.opened_by_typing) {
                self.open_parents.remove(&parent);
            }
            let open = self.open_parents.clone();
            self.selected = Some(path.clone());
            self.rebuild();
            self.opened_by_typing = self.open_parents.difference(&open).cloned().collect();
            self.go_to(path, cx);
        }
        cx.notify();
    }

    /// The rows whose name holds the typed text, from the top, those of closed parents too: their place is the number
    /// of the shown row, counted from 1, then the place under it.
    fn matches(&self) -> Vec<((usize, usize), PathBuf)> {
        let query = self.query.to_lowercase();
        let hit = |name: &str| name.to_lowercase().contains(&query);
        let shown = self.rows.iter().enumerate().filter(|(_, r)| !r.new && hit(&r.name));
        let mut found: Vec<_> = shown.map(|(i, r)| ((i + 1, 0), r.path.clone())).collect();
        let away = self.nested_away.iter().enumerate().filter(|(_, (_, _, name))| hit(name));
        found.extend(away.map(|(n, (at, path, _))| ((*at, n + 1), path.clone())));
        found.sort_unstable_by_key(|(at, _)| *at);
        found
    }

    /// Selects the row of `path`; a closed parent that hides it opens.
    fn go_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.index_of(&path).is_none() {
            self.reveal = Some(path.clone());
            self.rebuild();
        }
        if let Some(i) = self.index_of(&path) {
            self.go(i, false, cx);
        }
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inline.take().is_some() {
            window.focus(&self.focus, cx);
            self.rebuild();
        }
        self.query.clear();
        self.menu = None;
        cx.notify();
    }

    pub fn set_maven(&mut self, maven: Entity<crate::lang::jvm::build::maven::MavenPanel>) {
        self.maven = Some(maven);
    }

    pub fn set_bookmarks(&mut self, bookmarks: Entity<crate::navigate::bookmarks::Bookmarks>) {
        self.bookmarks = Some(bookmarks);
    }

    fn toggle_bookmark(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.bookmarks.clone() else { return };
        let targets: Vec<crate::navigate::bookmarks::PathBookmark> = self
            .selection()
            .into_iter()
            .filter(|p| !self.is_fixed(p))
            .map(|path| crate::navigate::bookmarks::PathBookmark { dir: self.backend.is_dir(&path), path })
            .collect();
        store.update(cx, |s, cx| s.toggle_paths(&targets, cx));
    }
}

impl Focusable for Tree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

#[cfg(test)]
mod details_tests {
    use super::file_details_in;
    use core::prelude::v1::test;

    #[test]
    fn details_are_date_time_and_size() {
        let utc = jiff::tz::TimeZone::UTC;
        let plus3 = jiff::tz::TimeZone::fixed(jiff::tz::offset(3));
        assert_eq!(file_details_in(1536, 1_700_000_000_000., &utc), "2023/11/14 22:13, 1.5 KB");
        assert_eq!(file_details_in(1536, 1_700_000_000_000., &plus3), "2023/11/15 01:13, 1.5 KB");
        assert_eq!(file_details_in(12, 0., &utc), "12 B");
    }
}

#[cfg(test)]
mod cmd_ids {
    #[test]
    fn are_unique() {
        let src = include_str!("tree.rs");
        let body = &src[src.find("mod cmd {").unwrap()..];
        let body = &body[..body.find("\n}").unwrap()];
        let mut seen = std::collections::HashMap::new();
        for line in body.lines().filter_map(|l| l.trim().strip_prefix("pub const ")) {
            let (name, value) = line.split_once(": usize = ").unwrap();
            if name == "KINDS" {
                continue;
            }
            let value = value.trim_end_matches(';').to_string();
            if let Some(other) = seen.insert(value.clone(), name.to_string()) {
                panic!("{other} and {name} share command id {value}");
            }
        }
    }
}
