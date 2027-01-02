//! The editor area: groups of tabs side by side, and what opens, moves and closes them.

use super::*;

mod closing;
mod extras;
mod inspecting;
mod layout;
mod opening;
mod tabs;

enum DocOp {
    /// The path, and for a recovered file that no longer exists the permission bits it had (`Some(None)`: unknown).
    Open(
        PathBuf,
        Option<Option<u32>>,
        futures::channel::oneshot::Sender<ide_core::IdeResult<(DocumentInfo, bool, Library)>>,
    ),
    Close(DocId),
}

type Then = Box<dyn FnOnce(&mut Window, &mut App)>;

pub enum AreaEvent {
    /// Run a command of a Markdown file.
    Command(crate::lang::markup::mdcommands::Launch),
    /// A .NET assembly: it opens as its types.
    Assembly(PathBuf),
    /// A CSV or TSV file too large to edit: it opens as a read-only table.
    LargeTable(PathBuf),
    /// The text of an open file changed: lists of places in it follow.
    TextMoved(PathBuf, crate::navigate::search::TextMove),
    /// The host accepted an edit of the document.
    Edited {
        path: PathBuf,
        base_version: u32,
        version: u32,
        changes: ide_core::ChangeSet,
    },
    Saved(PathBuf),
    DartSaved(PathBuf),
    IgnoreSaved(PathBuf),
    Changed,
    Diff(PathBuf, u32),
    StageHunk(PathBuf, u32, u32),
    CommitHunk(Box<crate::vcs::git::ShownHunk>),
    /// Find Usages of this file.
    FileUsages(PathBuf),
    Run(Box<ide_run::RunConfig>),
    Debug(Box<ide_run::RunConfig>),
    Coverage(Box<ide_run::RunConfig>),
    Profile(Box<ide_run::RunConfig>),
    Endpoint(Box<ide_host::ops::routes::Endpoint>),
    UrlRequest(String),
    /// Send request `index` of `text`, the buffer of the `.http` file `path`.
    Http {
        path: PathBuf,
        text: String,
        index: u32,
    },
    /// Open the notebook `path` in the notebook editor.
    Notebook(PathBuf),
    /// Resolve or Update Swift Packages on this `Package.swift`.
    SwiftPackage(crate::lang::native::swift::PackageOperation, PathBuf),
    /// Sync Requirements from Imports on this requirements file.
    SyncRequirements(PathBuf),
    /// Install the dependencies of this package manifest.
    InstallDependencies(PathBuf),
    /// Undo in a tab the Project tree's file move `id` left: the tree takes the move back.
    UndoFileMove(u32),
    /// Save As wrote this file.
    Created(PathBuf),
    /// A command of the task's menu, by its number there.
    AgentTaskCommand(String, usize),
}

impl EventEmitter<AreaEvent> for EditorArea {}

/// A tab dragged by its title: the ghost under the pointer.
#[derive(Clone)]
struct DraggedDocTab {
    view: Entity<DocView>,
    from: usize,
    name: String,
}

impl Render for DraggedDocTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div().px(px(8.)).py(px(3.)).rounded(metrics::TAB_RADIUS).bg(p.tab_selected).child(self.name.clone())
    }
}

/// The tab being dragged, so that its own slot shows empty; the ghost dies with the drag.
struct DragFrom(EntityId, WeakEntity<DraggedDocTab>);

impl Global for DragFrom {}

/// The view of the tab being dragged now: none for a drag of something else (a tree row, a Finder file).
/// A menu hint: `text`, or its last characters after an ellipsis when it is long.
fn clipped(text: &str) -> String {
    const MAX: usize = 40;
    let count = text.chars().count();
    if count <= MAX {
        return text.to_owned();
    }
    let tail: String = text.chars().skip(count - (MAX - 1)).collect();
    format!("\u{2026}{tail}")
}

fn dragged_tab(cx: &App) -> Option<EntityId> {
    let from = cx.try_global::<DragFrom>()?;
    (cx.has_active_drag() && from.1.upgrade().is_some()).then_some(from.0)
}

/// One tab strip with its tabs. A document open in two groups is the same [`DocView`] in both.
struct Group {
    id: usize,
    tabs: Vec<Entity<DocView>>,
    active: usize,
    scroll: ScrollHandle,
    /// The diff viewer tab of this group, one at most; `diff_front` tells it is the shown one.
    diff: Option<Entity<DiffTab>>,
    diff_front: bool,
    /// The second view of the file the diff shows side by side: while the diff is in front it is the active editor.
    diff_doc: Option<Entity<DocView>>,
    /// Tabs that show a view of their own (What's New, an HTTP response, a SQL console); `extra_front` is the shown one.
    extras: Vec<ExtraTab>,
    extra_front: Option<usize>,
}

impl Group {
    /// The place of the shown tab in the strip: the documents, the diff, then the views of their own.
    fn front_slot(&self) -> usize {
        let diff = self.tabs.len();
        match self.extra_front {
            Some(i) => diff + usize::from(self.diff.is_some()) + i,
            None if self.diff_front => diff,
            None => self.active,
        }
    }

    pub(super) fn new(id: usize) -> Self {
        Self {
            id,
            tabs: Vec::new(),
            active: 0,
            scroll: ScrollHandle::new(),
            diff: None,
            diff_front: false,
            diff_doc: None,
            extras: Vec::new(),
            extra_front: None,
        }
    }

    /// Nothing but file tabs is in front.
    fn show_files(&mut self) {
        self.diff_front = false;
        self.extra_front = None;
    }

    pub(super) fn is_empty(&self) -> bool {
        self.tabs.is_empty() && self.diff.is_none() && self.extras.is_empty()
    }
}

/// A tab that is not a file: `key` names it, so opening the same key again shows the tab it has.
#[derive(Clone)]
pub struct ExtraTab {
    pub key: String,
    pub title: SharedString,
    pub icon: &'static str,
    pub view: AnyView,
    /// A status dot after the title, with its tooltip.
    pub mark: Option<(TabMark, SharedString)>,
}

/// The tone of a tab's status dot: work running, something waiting for the user, a failure, or news.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabMark {
    Busy,
    Warning,
    Danger,
    Success,
}

impl TabMark {
    pub fn id(self) -> &'static str {
        match self {
            TabMark::Busy => "busy",
            TabMark::Warning => "warning",
            TabMark::Danger => "danger",
            TabMark::Success => "success",
        }
    }
}

/// An editor tab that is not a file: `key` names what it shows, so opening it again brings the same tab forward.
#[derive(Clone)]
pub struct ViewTab {
    pub key: String,
    pub title: SharedString,
    pub icon: &'static str,
    pub view: AnyView,
}

/// What a session restore still waits for: the opens in flight and the order the tabs had.
#[derive(Default)]
struct Restoring {
    open: usize,
    order: HashMap<usize, Vec<PathBuf>>,
    active: HashMap<usize, PathBuf>,
    views: HashMap<PathBuf, crate::app::session::View>,
    focus: Option<usize>,
}

/// The menu being shown: a tab's, or the list of every tab of a group.
enum Pop {
    Tab {
        at: Point<Pixels>,
        gid: usize,
        view: Entity<DocView>,
    },
    Overflow {
        at: Point<Pixels>,
        gid: usize,
    },
    /// The tab of an extra view, by its key.
    Extra {
        at: Point<Pixels>,
        key: String,
    },
}

mod cmd {
    /// The first of the plugins' entries.
    pub const PLUGIN: usize = 1_000_000;
    pub const CLOSE: usize = 0;
    pub const OTHERS: usize = 1;
    pub const ALL: usize = 2;
    pub const UNMODIFIED: usize = 3;
    pub const LEFT: usize = 4;
    pub const RIGHT: usize = 5;
    pub const COPY_ABSOLUTE: usize = 6;
    pub const COPY_NAME: usize = 7;
    pub const COPY_RELATIVE: usize = 8;
    pub const SPLIT_RIGHT: usize = 9;
    pub const MOVE_RIGHT: usize = 10;
    pub const SPLIT_DOWN: usize = 11;
    pub const MOVE_DOWN: usize = 12;
    pub const MOVE_OPPOSITE: usize = 13;
    pub const OPEN_OPPOSITE: usize = 14;
    pub const FLIP: usize = 15;
    pub const MAXIMIZE: usize = 16;
    pub const UNSPLIT: usize = 17;
    pub const UNSPLIT_ALL: usize = 18;
    pub const PIN: usize = 19;
    pub const ALL_BUT_PINNED: usize = 20;
    pub const READ_ONLY: usize = 21;
    pub const NEW_WINDOW: usize = 22;
    pub const REOPEN: usize = 23;
    pub const REVEAL: usize = 24;
    pub const COPY_REFERENCE: usize = 25;
    pub const SWIFT_RESOLVE: usize = 26;
    pub const SWIFT_UPDATE: usize = 27;
    pub const SYNC_REQUIREMENTS: usize = 28;
    pub const INSTALL_DEPENDENCIES: usize = 29;
    pub const COPY_ABSOLUTE_LINE: usize = 39;
    pub const BOOKMARK_TABS: usize = 41;
    /// Rows of the File Color submenu: `COLOR + index`, then `CLEAR_COLOR`.
    pub const COLOR: usize = 30;
    pub const CLEAR_COLOR: usize = 37;
    pub const COPY_RELATIVE_LINE: usize = 38;
    /// Rows of the overflow list: `TAB + index`.
    pub const TAB: usize = 100;
}

/// How long opening a library source waits for the Java server before the archive's own file shows.
const LIBRARY_SOURCE_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenMode {
    Focus,
    KeepTreeFocus,
    Behind,
    Restore,
}

/// A tab whose file a refactoring moves.
struct MovedTab {
    from: PathBuf,
    to: PathBuf,
    pos: Pos,
    group: usize,
    mode: OpenMode,
}

pub struct EditorArea {
    menu: Option<Pop>,
    menu_focus: FocusHandle,
    root: Option<PathBuf>,
    /// Every open document once, whatever groups show it.
    tabs: Vec<Entity<DocView>>,
    /// Library classes no server has a document of: the next open shows the file.
    as_itself: std::collections::HashSet<PathBuf>,
    /// The files a Java server keeps for library classes.
    library_files: std::collections::HashSet<PathBuf>,
    /// The user was told the Java server uses another JDK than the library's.
    other_java_said: bool,
    groups: Vec<Group>,
    layout: Node,
    focus: usize,
    next_group: usize,
    /// The group with the keyboard as [`Self::changed`] saw it last, and the one before it.
    visited: (usize, Option<usize>),
    maximized: bool,
    /// Whether the Project tool window is hidden: only then the empty editor offers it.
    pub project_hidden: bool,
    hint_keys: Vec<Option<String>>,
    /// The file the user asked for last: a slower earlier open must not take the focus from it.
    wanted: Option<(PathBuf, OpenMode)>,
    overlay: Entity<Overlay>,
    services: Services,
    status: std::collections::HashMap<PathBuf, ide_vcs::ChangeKind>,
    /// Opens and closes of documents run in the order they were asked: a reopen must see the close before it.
    docs: Serial<DocOp>,
    reveal: bool,
    /// The group and the place in its strip that `reveal` was last set for.
    revealed: (usize, usize),
    close_when_clean: Vec<Entity<DocView>>,
    when_clean: Option<Then>,
    /// Recovered text waiting for its tab to open.
    recovered: HashMap<PathBuf, Found>,
    nav: History,
    visits: Visits,
    /// The file Back or Forward is opening: the history waits until it is shown.
    nav_target: Option<PathBuf>,
    edit_places: Edits,
    /// The file Last Edit Location is opening.
    edit_target: Option<PathBuf>,
    restoring: Restoring,
    /// The second views of a file, by group and tab: only the first group that shows a file shows the tab's own view.
    mirrors: HashMap<(usize, EntityId), Entity<DocView>>,
    /// Paths a diff viewer asked to open behind the tabs, and the tabs it opened that way.
    diff_wanted: std::collections::HashSet<PathBuf>,
    diff_opened: Vec<Entity<DocView>>,
    /// Files that [`Self::inspect_file`] is looking at, which stay open without a tab until it is done.
    inspecting: Vec<PathBuf>,
    /// The tabs the open diff viewers hold on to (the viewer drops its token when it goes), and their second views,
    /// which stay until what was typed in them has reached the host.
    claims: Vec<(Entity<DocView>, std::rc::Weak<()>)>,
    diff_views: Vec<(Entity<DocView>, std::rc::Weak<()>)>,
    mirror_wait: std::collections::HashSet<(usize, EntityId)>,
    /// The focused group waits for its second view and should take the keyboard when it is there.
    focus_mirror: bool,
    /// Pinned tabs sit first in their group and keep to it when other tabs are closed.
    pinned: std::collections::HashSet<EntityId>,
    /// The preview tab: the next preview open replaces it; an edit, a double click or a pin makes it a normal tab.
    preview: Option<EntityId>,
    /// The file a preview open waits for until its tab is there.
    want_preview: Option<PathBuf>,
    /// A file move of the Project tree and where it put a file whose tab opens again there.
    file_move: Option<(u32, PathBuf)>,
    /// Undo was pressed in a tab that closed while the Project tree's file move ran.
    file_move_undo: bool,
    /// The files the last refactoring that moved any moved: its undo and redo take their tabs along.
    moves: (u32, Vec<ide_core::FileMove>),
    /// The tabs an undo or redo on its way moves, asked before the watcher closes them.
    moving: Vec<MovedTab>,
    /// The files whose tab opens again after refactoring `id` moved them, and whether it was undone.
    moved: HashMap<PathBuf, (u32, bool)>,
    /// Paths of the documents closed last, newest at the end.
    closed: Vec<PathBuf>,
    /// Where the caret and the scroll were in the files whose tab was closed.
    left_at: HashMap<PathBuf, crate::app::session::View>,
}

impl EditorArea {
    pub fn new(overlay: Entity<Overlay>, services: Services, cx: &mut Context<Self>) -> Self {
        Self {
            menu: None,
            menu_focus: cx.focus_handle(),
            root: None,
            tabs: Vec::new(),
            groups: vec![Group::new(0)],
            layout: Node::Leaf(0),
            focus: 0,
            next_group: 1,
            visited: (0, None),
            maximized: false,
            project_hidden: false,
            hint_keys: Vec::new(),
            wanted: None,
            overlay,
            docs: Serial::new(services.backend.clone(), cx, |host, w, op| async move {
                match op {
                    DocOp::Open(path, missing, reply) => {
                        let uri = path.to_string_lossy().into_owned();
                        let opened = if let Some(mode) = missing {
                            let opened = ops::doc::doc_open_missing(&host, &w, path, mode).await;
                            opened.map(|info| (info, false, Library::default()))
                        } else if ide_core::is_virtual_uri(&uri) {
                            // The host caches the contents, so the second look costs nothing.
                            let document = ops::lsp::lsp_virtual_document(&host, &w, uri.clone()).await;
                            match document {
                                Ok(document) => {
                                    let decompiled = document.decompiled;
                                    let library = uri.starts_with("jdt:") || uri.starts_with("jar:");
                                    let trusted = host.require_trust(&w).is_ok();
                                    let choose = decompiled && trusted && library;
                                    let download = choose
                                        && ops::lsp::lsp_can_download_sources(&host, &w, uri.clone())
                                            .await
                                            .unwrap_or(false);
                                    let info = Library {
                                        description: document.description,
                                        choose,
                                        download,
                                        ..Default::default()
                                    };
                                    ops::doc::doc_open_virtual(&host, &w, uri).await.map(|doc| (doc, decompiled, info))
                                }
                                Err(e) => Err(e),
                            }
                        } else {
                            ops::doc::doc_open(&host, &w, path).await.map(|info| (info, false, Library::default()))
                        };
                        reply.send(opened).ok();
                        Ok(())
                    }
                    DocOp::Close(doc) => ops::doc::doc_close(&host, &w, doc).await,
                }
            }),
            services,
            status: std::collections::HashMap::new(),
            reveal: true,
            revealed: (0, 0),
            close_when_clean: Vec::new(),
            when_clean: None,
            recovered: HashMap::new(),
            nav: History::default(),
            visits: Visits::default(),
            nav_target: None,
            edit_places: Edits::default(),
            edit_target: None,
            restoring: Restoring::default(),
            mirrors: HashMap::new(),
            diff_wanted: Default::default(),
            diff_opened: Vec::new(),
            inspecting: Vec::new(),
            claims: Vec::new(),
            diff_views: Vec::new(),
            mirror_wait: Default::default(),
            focus_mirror: false,
            pinned: Default::default(),
            preview: None,
            want_preview: None,
            file_move: None,
            file_move_undo: false,
            moves: Default::default(),
            moving: Vec::new(),
            moved: HashMap::new(),
            as_itself: Default::default(),
            library_files: Default::default(),
            other_java_said: false,
            closed: Vec::new(),
            left_at: HashMap::new(),
        }
    }

    pub fn requirements(&self) -> &Entity<crate::lang::py::packages::requirements::Requirements> {
        &self.services.requirements
    }

    /// The project's machine is out of reach.
    pub fn set_offline(&mut self, cx: &mut Context<Self>) {
        for view in self.every_view() {
            view.update(cx, |v, _| v.set_offline());
        }
    }

    fn views_of(&self, doc: DocId, path: &Path, cx: &App) -> Vec<Entity<DocView>> {
        self.every_view().into_iter().filter(|v| v.read(cx).doc == doc && v.read(cx).path == path).collect()
    }

    /// The project's machine is back: every document is opened again there. A server that kept running answers
    /// with the same document; a new one gets the unsaved text.
    pub fn reconnected(&mut self, restarted: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.file_move.take_if(|_| restarted);
        for tab in self.tabs.clone() {
            let (path, doc) = (tab.read(cx).path.clone(), tab.read(cx).doc);
            let (reply, answer) = futures::channel::oneshot::channel();
            for view in self.views_of(doc, &path, cx) {
                view.update(cx, |v, _| v.reopening = v.offline);
            }
            self.docs.push(DocOp::Open(path.clone(), None, reply));
            cx.spawn_in(window, async move |this, cx| {
                let opened = answer.await.unwrap_or_else(|_| Err(ide_core::IdeError::cancelled()));
                this.update_in(cx, |this, window, cx| {
                    let of_file = this.views_of(doc, &path, cx);
                    let info = match opened {
                        Ok((info, ..)) => info,
                        Err(e) => {
                            for view in of_file {
                                view.update(cx, |v, cx| v.reopen_failed(cx));
                            }
                            let message = format!("Cannot open {}: {}", path.display(), e.message);
                            return this.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
                        }
                    };
                    // The server let go of this window's references when the connection ended, so the tab keeps the
                    // new one. A tab closed meanwhile has closed `doc`, which is not the document opened now.
                    if info.id != doc && !this.tabs.contains(&tab) {
                        this.docs.push(DocOp::Close(info.id));
                    }
                    let unsent = |v: &Entity<DocView>, cx: &App| !v.read(cx).sync.is_idle();
                    // One view sends the unsaved text to a new server; the others receive it as its edit.
                    let keeper = of_file
                        .iter()
                        .find(|v| unsent(v, cx))
                        .or_else(|| of_file.iter().find(|v| v.read(cx).is_dirty()));
                    let keeper = keeper.cloned();
                    for view in of_file {
                        let keep = keeper.as_ref() == Some(&view);
                        view.update(cx, |v, cx| v.reopened(&info, restarted, keep, window, cx));
                    }
                    this.changed(cx);
                })
                .ok();
            })
            .detach();
        }
    }

    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    pub fn set_root(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            tab.update(cx, |v, _| v.root = root.clone());
        }
        self.root = root;
        self.other_java_said = false;
        self.services.requirements.update(cx, |r, cx| r.project_changed(cx));
    }

    /// The shortcuts of the empty-editor hints, looked up only while a group has no tab.
    pub fn hints_looked_up(&self) -> bool {
        !self.hint_keys.is_empty()
    }

    /// Every open document once.
    pub fn tabs(&self) -> &[Entity<DocView>] {
        &self.tabs
    }

    /// Every editor of the area: the tabs, and the views of a file shown in a second group.
    pub fn views(&self) -> Vec<Entity<DocView>> {
        self.tabs.iter().chain(self.mirrors.values()).cloned().collect()
    }

    /// The editable diff views, which `views` leaves out.
    pub fn diff_views(&self) -> Vec<Entity<DocView>> {
        self.diff_views.iter().map(|(v, _)| v.clone()).collect()
    }

    /// The views of every document: the tabs, the second views of split files and the diff views.
    fn every_view(&self) -> Vec<Entity<DocView>> {
        self.views().into_iter().chain(self.diff_views()).collect()
    }

    pub(super) fn at(&self, id: usize) -> Option<usize> {
        self.groups.iter().position(|g| g.id == id)
    }

    fn cur(&self) -> &Group {
        &self.groups[self.at(self.focus).unwrap_or(0)]
    }

    fn cur_mut(&mut self) -> &mut Group {
        let i = self.at(self.focus).unwrap_or(0);
        &mut self.groups[i]
    }

    /// The paths of the tabs of every group, groups in visual order.
    pub fn group_paths(&self, cx: &App) -> Vec<Vec<PathBuf>> {
        let paths = |g: &Group| g.tabs.iter().map(|t| t.read(cx).path.clone()).collect();
        self.layout.leaves().into_iter().filter_map(|id| self.at(id)).map(|i| paths(&self.groups[i])).collect()
    }

    /// The group next to the active one; a new one when there is only one.
    fn beside(&mut self) -> usize {
        let leaves = self.layout.leaves();
        if leaves.len() > 1 {
            leaves[(leaves.iter().position(|l| *l == self.focus).unwrap_or(0) + 1) % leaves.len()]
        } else {
            let id = self.next_group;
            self.next_group += 1;
            self.layout.split(self.focus, Dir::Row, id);
            self.groups.push(Group::new(id));
            id
        }
    }

    /// Open in Right Split: the file shows in the group next to the active one (a new group when there is only one).
    pub fn open_beside(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.beside();
        self.focus = target;
        if let Some(view) = self.tabs.iter().find(|t| t.read(cx).path == path).cloned() {
            if let Some(gi) = self.at(target) {
                let g = &mut self.groups[gi];
                if !g.tabs.contains(&view) {
                    g.tabs.push(view.clone());
                }
                g.active = g.tabs.iter().position(|t| *t == view).unwrap_or(0);
                g.show_files();
            }
            view.update(cx, |v, cx| v.request_focus(cx));
            return self.changed(cx);
        }
        self.open_in(path, None, target, OpenMode::Focus, window, cx);
    }

    pub fn focused_id(&self) -> usize {
        self.focus
    }

    /// Index (visual order) of the group that has the keyboard.
    pub fn focused_group(&self) -> usize {
        self.layout.leaves().iter().position(|id| *id == self.focus).unwrap_or(0)
    }

    /// Whether the active tab lies inside the visible part of the tab strip.
    pub fn active_tab_visible(&self) -> bool {
        let g = self.cur();
        let (strip, shift) = (g.scroll.bounds(), g.scroll.offset().x);
        let tab = g.scroll.bounds_for_item(g.front_slot());
        tab.is_some_and(|tab| tab.left() + shift >= strip.left() && tab.right() + shift <= strip.right() + px(1.))
    }

    /// The editor that has the keyboard: the one the active group shows for its active tab, which is a second
    /// view when another group shows the same file in its first view.
    pub fn active(&self) -> Option<&Entity<DocView>> {
        let g = self.cur();
        if g.extra_front.is_some() {
            return None;
        }
        if g.diff_front {
            // A diff without a document hides the file tab behind it: what acts on the editor has none then.
            return g.diff_doc.as_ref();
        }
        let tab = g.tabs.get(g.active)?;
        Some(self.mirrors.get(&(g.id, tab.entity_id())).unwrap_or(tab))
    }

    /// The dialog of a generator or a refactoring that is open over an editor on screen.
    pub(crate) fn dialog_view(&self, cx: &mut App) -> Option<AnyElement> {
        let views: Vec<_> = self.active().cloned().into_iter().chain(self.shown()).collect();
        views.into_iter().find_map(|view| view.update(cx, |view, cx| view.dialog_view(cx)))
    }

    /// The editor each group shows for its active tab, groups in visual order.
    pub fn shown(&self) -> Vec<Entity<DocView>> {
        let at = |id: &usize| self.at(*id).map(|i| &self.groups[i]);
        let tab =
            |g: &Group| g.tabs.get(g.active).map(|t| self.mirrors.get(&(g.id, t.entity_id())).unwrap_or(t).clone());
        self.layout.leaves().iter().filter_map(at).filter_map(tab).collect()
    }

    /// The tab a second view belongs to; a tab is its own.
    pub fn tab_of(&self, view: &Entity<DocView>, cx: &App) -> Entity<DocView> {
        view.read(cx).owner.as_ref().and_then(|o| o.upgrade()).unwrap_or_else(|| view.clone())
    }

    /// The tab of the active group that is active: the document, whichever view shows it.
    pub fn active_tab(&self) -> Option<&Entity<DocView>> {
        let g = self.cur();
        g.tabs.get(g.active)
    }

    /// Gives every group that shows a file already shown in a group before it a view of its own, drops the views
    /// of groups that show something else now.
    fn sync_mirrors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut homes = std::collections::HashSet::new();
        let mut want = Vec::new();
        for id in self.layout.leaves() {
            let Some(g) = self.at(id).map(|i| &self.groups[i]) else { continue };
            let Some(tab) = g.tabs.get(g.active) else { continue };
            if !homes.insert(tab.entity_id()) {
                want.push(((id, tab.entity_id()), tab.clone()));
            }
        }
        self.mirrors.retain(|k, m| want.iter().any(|(w, _)| w == k) || m.read(cx).unsent.get() == Unsent::Sending);
        self.mirror_wait.retain(|k| want.iter().any(|(w, _)| w == k));
        for (key, tab) in want {
            if self.mirrors.contains_key(&key) || !self.mirror_wait.insert(key) {
                continue;
            }
            let doc = tab.read(cx).doc;
            let task = self
                .services
                .backend
                .call(cx, move |host, w| async move { ops::doc::doc_snapshot(&host, &w, doc).await });
            cx.spawn_in(window, async move |this, cx| {
                let info = task.await;
                this.update_in(cx, |this, window, cx| {
                    if !this.mirror_wait.remove(&key) {
                        return;
                    }
                    let Ok(info) = info else { return };
                    let (overlay, services) = (this.overlay.clone(), this.services.clone());
                    if info.version != tab.read(cx).sync_version() {
                        return cx.notify();
                    }
                    let view = cx.new(|cx| DocView::new_sibling(info, &tab, overlay, services, window, cx));
                    view.update(cx, |v, _| v.root = this.root.clone());
                    let place = tab.read(cx).view_state(cx);
                    view.update(cx, |v, cx| v.set_view_state(place, cx));
                    cx.subscribe_in(&view, window, Self::on_doc_event).detach();
                    cx.observe(&view, |_, _, cx| cx.notify()).detach();
                    tab.update(cx, |t, cx| t.watch_sibling(&view, cx));
                    if std::mem::take(&mut this.focus_mirror) {
                        view.update(cx, |v, cx| v.request_focus(cx));
                    }
                    this.mirrors.insert(key, view);
                    this.changed(cx);
                })
                .ok();
            })
            .detach();
        }
        let g = self.cur();
        if let Some(tab) = g.tabs.get(g.active).cloned() {
            let key = (g.id, tab.entity_id());
            let wanted = tab.update(cx, |v, _| std::mem::take(&mut v.focus_pending));
            if let Some(mirror) = self.mirrors.get(&key).cloned() {
                if wanted {
                    mirror.update(cx, |v, cx| v.request_focus(cx));
                }
            } else if self.mirror_wait.contains(&key) {
                self.focus_mirror |= wanted;
                tab.update(cx, |v, _| v.focus_pending = false);
            } else {
                tab.update(cx, |v, _| v.focus_pending = wanted);
            }
        }
    }

    /// Colours the tab labels of the files git reports as changed.
    pub fn set_status(&mut self, changes: &[ide_vcs::FileStatus], cx: &mut Context<Self>) {
        let status: std::collections::HashMap<PathBuf, ide_vcs::ChangeKind> =
            changes.iter().filter_map(|c| Some((c.path.to_path_buf(), c.unstaged.or(c.staged)?))).collect();
        if status != self.status {
            self.status = status;
            cx.notify();
        }
    }

    pub(crate) fn mark(&self, view: &Entity<DocView>, cx: &App) -> (Option<ide_vcs::ChangeKind>, bool) {
        let path = &view.read(cx).path;
        let errors = self.services.intel.read(cx).has_errors(path);
        (self.status.get(path).copied(), errors)
    }

    /// Per tab of the active group: the VCS status of its file and whether the file has errors.
    pub fn tab_marks(&self, cx: &App) -> Vec<(Option<ide_vcs::ChangeKind>, bool)> {
        self.cur().tabs.iter().map(|view| self.mark(view, cx)).collect()
    }

    /// A prompt about unsaved text is about to open: no pause may write it meanwhile.
    pub fn drop_idle_saves(&mut self, cx: &mut Context<Self>) {
        for view in self.dirty(cx) {
            view.update(cx, |v, cx| v.drop_idle_save(cx));
        }
    }

    pub fn dirty(&self, cx: &App) -> Vec<Entity<DocView>> {
        self.tabs.iter().filter(|t| t.read(cx).is_dirty()).cloned().collect()
    }

    /// What an operation saves before it runs ([`Self::save_all_then`]): the unsaved tabs except recovered text of a
    /// file that no longer exists, which only the user's Save or Save As writes.
    pub fn to_save(&self, cx: &App) -> Vec<Entity<DocView>> {
        self.tabs.iter().filter(|t| t.read(cx).is_dirty() && !t.read(cx).gone).cloned().collect()
    }

    pub fn dirty_notebooks(&self, cx: &App) -> Vec<Entity<crate::lang::py::notebook::NotebookView>> {
        let notebooks = self.groups.iter().flat_map(|g| &g.extras).filter_map(|x| x.view.clone().downcast().ok());
        notebooks.filter(|n: &Entity<crate::lang::py::notebook::NotebookView>| n.read(cx).is_dirty(cx)).collect()
    }

    /// Files and notebooks with unsaved work.
    pub fn unsaved(&self, cx: &App) -> usize {
        self.dirty(cx).len() + self.dirty_notebooks(cx).len()
    }

    pub fn dirty_under(&self, path: &Path, cx: &App) -> bool {
        self.tabs.iter().any(|t| t.read(cx).path.starts_with(path) && t.read(cx).is_dirty())
    }

    pub(super) fn changed(&mut self, cx: &mut Context<Self>) {
        if self.visited.0 != self.focus {
            self.visited = (self.focus, Some(self.visited.0));
        }
        let front = (self.focus, self.cur().front_slot());
        if self.revealed != front {
            (self.revealed, self.reveal) = (front, true);
        }
        // What is shown or open changed: a model's file may be one of them.
        for view in self.shown() {
            cx.defer(move |cx| view.update(cx, |v, cx| crate::lang::py::pydantic::schedule(v, false, cx)));
        }
        cx.emit(AreaEvent::Changed);
        cx.notify();
    }

    /// Records the edits made in any view where they were made: the host confirms them later, when the caret may be
    /// somewhere else.
    fn take_edits(&mut self, cx: &mut Context<Self>) {
        for view in self.views().into_iter().chain(self.diff_views()) {
            if view.read(cx).edited_at.is_empty() {
                continue;
            }
            let edits = view.update(cx, |v, cx| {
                let edited = std::mem::take(&mut v.edited_at);
                edited.into_iter().map(|pos| (pos, v.line_excerpt(pos.line, cx))).collect::<Vec<_>>()
            });
            let path = view.read(cx).path.clone();
            for (pos, text) in edits {
                let place = Place { path: path.clone(), line: pos.line, col: pos.col };
                self.edit_places.record(place.clone());
                self.visits.record(Visit { place, text, changed: true, at: std::time::SystemTime::now() });
            }
        }
    }

    /// Keeps the history at the caret of the active tab; a jump the tab made (go to declaration, a usage, a line)
    /// or a switch of file leaves the place it came from behind.
    fn nav_tick(&mut self, cx: &mut Context<Self>) {
        self.take_edits(cx);
        let Some(view) = self.active().cloned() else { return };
        let (place, jumped, text) = view.update(cx, |v, cx| {
            let state = v.state.read(cx);
            let pos = lsp::pos_at(state.text(), state.cursor());
            let place = Place { path: v.path.clone(), line: pos.line, col: pos.col };
            (place, std::mem::take(&mut v.jumped), v.line_excerpt(pos.line, cx))
        });
        let latest = self.visits.list().first();
        if latest.is_none_or(|l| l.place != place || l.text != text) {
            self.visits.record(Visit { place: place.clone(), text, changed: false, at: std::time::SystemTime::now() });
        }
        if self.edit_target.as_ref() == Some(&place.path) {
            self.edit_target = None;
            self.edit_places.arrived(place.clone());
        }
        if let Some(target) = &self.nav_target {
            if *target != place.path {
                return;
            }
            self.nav_target = None;
        }
        self.nav.update(place, jumped);
    }

    /// Recent Locations: the places of the caret and of edits, newest first, as a list to pick from.
    pub fn recent_locations(&mut self, cx: &mut Context<Self>) {
        self.nav_tick(cx);
        let now = std::time::SystemTime::now();
        let items = self
            .visits
            .list()
            .iter()
            .filter(|v| v.place.path.exists())
            .map(|v| {
                let secs = now.duration_since(v.at).map_or(0, |d| d.as_secs());
                let name = v.place.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let changed = if v.changed { " \u{b7} changed" } else { "" };
                crate::navigate::quick::Item {
                    label: if v.text.is_empty() { format!("{name}:{}", v.place.line + 1) } else { v.text.clone() },
                    detail: format!("{} \u{b7} {}{changed}", v.place.line + 1, crate::navigate::nav::ago(secs)),
                    path: v.place.path.clone(),
                    pos: Some(Pos::new(v.place.line, v.place.col)),
                    find: None,
                    run: None,
                    pinned: false,
                }
            })
            .collect();
        self.services.intel.update(cx, |i, cx| i.pick_items("Recent Locations", items, cx));
    }

    /// Back (`forward` false) or Forward in the history, across files and tabs.
    pub fn navigate(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.nav_tick(cx);
        let backend = self.services.backend.clone();
        let reachable = |p: &Place| backend.exists(&p.path);
        let target = if forward { self.nav.forward(reachable) } else { self.nav.back(reachable) };
        if let Some(place) = target {
            self.nav_target = Some(place.path.clone());
            self.open(place.path, Some(Pos::new(place.line, place.col)), window, cx);
        }
    }

    /// Last Edit Location, or Next Edit Location (`forward`).
    pub fn go_to_edit(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.nav_tick(cx);
        let caret = self.active().map(|v| {
            let v = v.read(cx);
            let state = v.state.read(cx);
            let pos = lsp::pos_at(state.text(), state.cursor());
            Place { path: v.path.clone(), line: pos.line, col: pos.col }
        });
        let backend = self.services.backend.clone();
        let reachable = |p: &Place| backend.exists(&p.path);
        let target = match forward {
            true => self.edit_places.forward(caret.as_ref(), reachable),
            false => self.edit_places.back(caret.as_ref(), reachable),
        };
        if let Some(place) = target {
            self.edit_target = Some(place.path.clone());
            self.open(place.path, Some(Pos::new(place.line, place.col)), window, cx);
            self.nav_tick(cx);
        }
    }

    /// Shows tab `index` of the active group.
    pub fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.cur().tabs.len() {
            if let Some(old) = self.active().cloned() {
                old.update(cx, |v, cx| {
                    v.away += 1;
                    v.state.update(cx, |s, cx| s.clear_hover_state(cx));
                    v.quick.close_unpinned();
                });
            }
            self.cur_mut().active = index;
            self.cur_mut().show_files();
            self.reveal = true;
            self.cur().tabs[index].clone().update(cx, |v, cx| v.request_focus(cx));
            self.changed(cx);
        }
    }

    pub fn next(&mut self, step: isize, cx: &mut Context<Self>) {
        let (n, active) = (self.cur().tabs.len() as isize, self.cur().active as isize);
        if n > 0 {
            self.activate((active + step).rem_euclid(n) as usize, cx);
        }
    }

    /// Selects the tab at `position` (0-based) of the focused group as its strip shows them, or its last one.
    pub fn go_to_tab(&mut self, position: Option<usize>, cx: &mut Context<Self>) {
        let g = self.cur();
        let (files, diff) = (g.tabs.len(), usize::from(g.diff.is_some()));
        let count = files + diff + g.extras.len();
        let Some(at) = position.or(count.checked_sub(1)).filter(|at| *at < count) else { return };
        if at < files {
            return self.activate(at, cx);
        }
        let g = self.cur_mut();
        (g.diff_front, g.extra_front) = (at < files + diff, (at - files).checked_sub(diff));
        self.changed(cx);
    }

    /// Gives the keyboard to group `id`.
    pub fn focus_group(&mut self, id: usize, cx: &mut Context<Self>) {
        if self.at(id).is_none() {
            return;
        }
        let was = self.focus;
        self.focus = id;
        self.reveal = true;
        if let Some(view) = self.active().cloned() {
            view.update(cx, |v, cx| v.request_focus(cx));
        }
        if was != id {
            self.changed(cx);
        }
    }

    /// Alt+Tab: the next (or previous) group, wrapping.
    pub fn next_group_by(&mut self, step: isize, cx: &mut Context<Self>) {
        let leaves = self.layout.leaves();
        let at = leaves.iter().position(|l| *l == self.focus).unwrap_or(0) as isize;
        self.focus_group(leaves[(at + step).rem_euclid(leaves.len() as isize) as usize], cx);
    }

    /// Vim's `<C-w>` commands that move between the groups or rearrange them; `false` for a key it does not know.
    pub fn window_command(&mut self, key: char, count: usize, cx: &mut Context<Self>) -> bool {
        let (id, leaves) = (self.focus, self.layout.leaves());
        let count = count.clamp(1, 1000);
        let side = |key: char| match key.to_ascii_lowercase() {
            'h' => (Dir::Row, false),
            'l' => (Dir::Row, true),
            'k' => (Dir::Column, false),
            _ => (Dir::Column, true),
        };
        let moved = match key {
            'h' | 'j' | 'k' | 'l' => {
                let (dir, forward) = side(key);
                let mut to = id;
                for _ in 0..count.min(leaves.len()) {
                    to = self.layout.adjacent(to, dir, forward).unwrap_or(to);
                }
                self.focus_group(to, cx);
                return true;
            }
            'w' => {
                self.next_group_by(count as isize, cx);
                return true;
            }
            'W' => {
                self.next_group_by(-(count as isize), cx);
                return true;
            }
            'p' | 't' | 'b' => {
                let to = match key {
                    'p' => self.visited.1,
                    't' => leaves.first().copied(),
                    _ => leaves.last().copied(),
                };
                if let Some(to) = to {
                    self.focus_group(to, cx);
                }
                return true;
            }
            'x' => self.layout.swap(id),
            'r' | 'R' => self.layout.rotate(id, key == 'r'),
            'H' | 'J' | 'K' | 'L' => {
                let (dir, forward) = side(key);
                self.layout.move_to_edge(id, dir, !forward)
            }
            _ => return false,
        };
        if moved {
            self.changed(cx);
        }
        true
    }

    pub fn flush_recovery(&mut self, cx: &mut Context<Self>) {
        for view in self.tabs.clone() {
            view.update(cx, |v, cx| v.recovery_flush(cx));
        }
    }

    /// "Don't Save": the unsaved text of every dirty tab is gone for good.
    pub fn discard_recovery(&mut self, cx: &mut Context<Self>) {
        for view in self.dirty(cx) {
            view.update(cx, |v, _| v.recovery_discard());
        }
    }

    fn on_doc_event(&mut self, view: &Entity<DocView>, event: &DocEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            DocEvent::TextMoved(by) => cx.emit(AreaEvent::TextMoved(view.read(cx).path.clone(), by.clone())),
            DocEvent::ShowDiff(path, line) => cx.emit(AreaEvent::Diff(path.clone(), *line)),
            DocEvent::SavedAs(path) | DocEvent::Converted(path) => {
                self.remove(view, window, cx);
                self.open(path.clone(), None, window, cx);
                if matches!(event, DocEvent::SavedAs(_)) {
                    cx.emit(AreaEvent::Created(path.clone()));
                }
            }
            DocEvent::OpenSources { from, to, at } => {
                self.open(to.clone(), Some(*at), window, cx);
                if self.tabs.iter().any(|t| t.read(cx).path == *to) {
                    self.close(view, window, cx);
                }
                let _ = from;
            }
            DocEvent::StageHunk(path, start, lines) => cx.emit(AreaEvent::StageHunk(path.clone(), *start, *lines)),
            DocEvent::CommitHunk(shown) => cx.emit(AreaEvent::CommitHunk(shown.clone())),
            DocEvent::Run(config) => cx.emit(AreaEvent::Run(config.clone())),
            DocEvent::Command(launch) => cx.emit(AreaEvent::Command(launch.clone())),
            DocEvent::Endpoint(endpoint) => cx.emit(AreaEvent::Endpoint(endpoint.clone())),
            DocEvent::UrlRequest(url) => cx.emit(AreaEvent::UrlRequest(url.clone())),
            DocEvent::FileUsages => cx.emit(AreaEvent::FileUsages(view.read(cx).path.clone())),
            DocEvent::HttpRequest(row) => {
                let text = view.read(cx).text(cx);
                let found = ide_http::parse::requests(&text).unwrap_or_default().into_iter().find(|r| r.line == *row);
                if let Some(request) = found {
                    cx.emit(AreaEvent::Http { path: view.read(cx).path.clone(), text, index: request.index });
                }
            }
            DocEvent::Debug(config) => cx.emit(AreaEvent::Debug(config.clone())),
            DocEvent::Coverage(config) => cx.emit(AreaEvent::Coverage(config.clone())),
            DocEvent::Profile(config) => cx.emit(AreaEvent::Profile(config.clone())),
            // The tree that made the move takes it back, and the tabs it moved with it.
            DocEvent::Refactoring { id, redo: false, file_move: true } => cx.emit(AreaEvent::UndoFileMove(*id)),
            DocEvent::Refactoring { file_move: true, .. } => {}
            DocEvent::Refactoring { id, redo, file_move: false } => {
                let (id, redo) = (*id, *redo);
                self.pause_for(id, false, cx);
                self.moving = if self.moves.0 == id { self.moved_tabs(!redo, window, cx) } else { Vec::new() };
                view.read(cx).backend.call_ordered(move |host, w| async move {
                    let result = if redo {
                        ops::lsp::redo_workspace_edit(&host, &w, id).await
                    } else {
                        ops::lsp::undo_workspace_edit(&host, &w, id).await
                    };
                    BackendEvent::Refactored { id, redo, file_move: false, result }
                });
            }
            DocEvent::Acked { base_version, version, changes } => {
                let doc = view.read(cx).doc;
                let others: Vec<_> = self
                    .tabs
                    .iter()
                    .chain(self.mirrors.values())
                    .cloned()
                    .chain(self.diff_views.iter().map(|(v, _)| v.clone()))
                    .filter(|v| v != view && v.read(cx).doc == doc)
                    .collect();
                for other in others {
                    other.update(cx, |v, cx| v.sibling_patch(*base_version, *version, changes.clone(), window, cx));
                }
                self.tab_of(view, cx).update(cx, |v, cx| v.poke(cx));
                let path = view.read(cx).path.clone();
                let (base_version, version) = (*base_version, *version);
                cx.emit(AreaEvent::Edited { path, base_version, version, changes: changes.clone() });
                cx.notify();
            }
            DocEvent::Saved => {
                cx.emit(AreaEvent::Saved(view.read(cx).path.clone()));
                // Typed again while saving: what was asked for is not true any more.
                if view.read(cx).is_dirty() {
                    self.when_clean = None;
                    self.close_when_clean.retain(|v| v != view);
                } else if view.read(cx).path.extension().is_some_and(|e| e == "dart") {
                    cx.emit(AreaEvent::DartSaved(view.read(cx).path.clone()));
                } else if view.read(cx).path.file_name().is_some_and(|n| n == ".gitignore") {
                    cx.emit(AreaEvent::IgnoreSaved(view.read(cx).path.clone()));
                }
                self.after_save(window, cx)
            }
            DocEvent::SaveFailed(message) => {
                self.close_when_clean.clear();
                self.when_clean = None;
                let message = format!("Not saved: {message}");
                self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
            }
            // The editor shows the conflict bar; an operation waiting for the save does not run.
            DocEvent::SaveRefused => {
                if self.when_clean.take().is_some() {
                    let name = view.read(cx).name();
                    let message =
                        format!("Not saved: {name} changed on disk. Load it from disk or save it to overwrite.");
                    self.overlay.update(cx, |o, cx| o.notify(Level::Warning, message, cx));
                }
            }
        }
    }

    fn after_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready: Vec<_> = self.close_when_clean.iter().filter(|v| !v.read(cx).is_dirty()).cloned().collect();
        self.close_when_clean.retain(|v| v.read(cx).is_dirty());
        for view in ready {
            self.remove(&view, window, cx);
        }
        if self.to_save(cx).is_empty()
            && let Some(then) = self.when_clean.take()
        {
            window.defer(cx, then);
        }
        cx.notify();
    }

    /// Closes the tabs under `path` (deleted or moved on disk).
    pub fn overlay(&self) -> &Entity<Overlay> {
        &self.overlay
    }

    /// The Project tree starts a file move that updates the references in `edited`. [`Self::file_moved`] ends it, or
    /// [`Self::file_move_failed`].
    pub fn file_move_begins(&mut self, edited: &[PathBuf], cx: &mut Context<Self>) {
        self.file_move_undo = false;
        for view in self.every_view() {
            if edited.contains(&view.read(cx).path) {
                view.update(cx, |v, _| v.file_move_runs(true));
            }
        }
    }

    pub fn file_move_failed(&mut self, cx: &mut Context<Self>) {
        self.file_move_undo = false;
        for view in self.every_view() {
            view.update(cx, |v, _| v.file_move_runs(false));
        }
    }

    /// Whether undo was pressed while the file move ran. To ask before the tabs of the moved files close.
    pub fn take_file_move_undo(&mut self, cx: &App) -> bool {
        std::mem::take(&mut self.file_move_undo) || self.every_view().iter().any(|v| v.read(cx).file_move_undo_asked())
    }

    /// The file of file move `id` whose tab is still on its way.
    pub fn take_reopening(&mut self, id: u32) -> Option<PathBuf> {
        self.file_move.take_if(|(of, _)| *of == id).map(|(_, path)| path)
    }

    /// The Project tree's file move `id` updated the references in `edited` (paths after the move) and moved the file
    /// of a tab that opens again at `reopened`: undo in those tabs takes the move back while their text is what the
    /// move left.
    pub fn file_moved(&mut self, id: u32, edited: &[PathBuf], reopened: Option<PathBuf>, cx: &mut Context<Self>) {
        for view in self.every_view() {
            // A moved tab that was typed in keeps its old path: for it the move is over as well.
            let edited = edited.contains(&view.read(cx).path);
            view.update(cx, |v, cx| if edited { v.remember_file_move(id, cx) } else { v.file_move_runs(false) });
        }
        self.file_move = reopened.map(|path| (id, path));
    }

    /// The tabs of files a refactoring moved, or its undo or redo, open again where the files are now.
    pub fn refactoring_event(&mut self, event: &BackendEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            BackendEvent::Ide(IdeEvent::WorkspaceEditApplied { id, moves, .. }) if !moves.is_empty() => {
                self.moves = (*id, moves.clone());
                let tabs = self.moved_tabs(false, window, cx);
                self.follow_moves(*id, false, tabs, window, cx);
            }
            BackendEvent::Refactored { id, redo, file_move: false, result } => {
                let tabs = std::mem::take(&mut self.moving);
                if result.is_ok() {
                    self.follow_moves(*id, !*redo, tabs, window, cx);
                }
            }
            _ => {}
        }
    }

    /// The tabs of the files in `moves`, or with `back` of the files where they were moved to.
    fn moved_tabs(&self, back: bool, window: &Window, cx: &App) -> Vec<MovedTab> {
        let active = self.active().cloned();
        let mut tabs = Vec::new();
        for view in &self.tabs {
            let v = view.read(cx);
            let to = self.moves.1.iter().find_map(|m| {
                let (from, to) = if back { (&m.to, &m.from) } else { (&m.from, &m.to) };
                let rest = v.path.strip_prefix(&**from).ok()?;
                Some(if rest.as_os_str().is_empty() { to.to_path_buf() } else { to.join(rest) })
            });
            let Some(to) = to else { continue };
            let state = v.state.read(cx);
            let elsewhere =
                window.focused(cx).is_some_and(|f| !gpui_kit::Focusable::focus_handle(state, cx).contains(&f, window));
            tabs.push(MovedTab {
                from: v.path.clone(),
                to,
                pos: lsp::pos_at(state.text(), state.cursor()),
                group: self.groups.iter().find(|g| g.tabs.contains(view)).map_or(self.focus, |g| g.id),
                mode: match active.as_ref() == Some(view) {
                    true if elsewhere => OpenMode::KeepTreeFocus,
                    true => OpenMode::Focus,
                    false => OpenMode::Behind,
                },
            });
        }
        tabs
    }

    fn follow_moves(
        &mut self,
        id: u32,
        undone: bool,
        tabs: Vec<MovedTab>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for tab in tabs {
            self.forget_under(&tab.from, window, cx);
            // One typed in since stays as it is.
            let kept = self.tabs.iter().any(|t| t.read(cx).path == tab.from);
            if kept || !self.services.backend.is_file(&tab.to) {
                continue;
            }
            self.moved.insert(tab.to.clone(), (id, undone));
            let group = if self.at(tab.group).is_some() { tab.group } else { self.focus };
            self.open_in(tab.to, Some(tab.pos), group, tab.mode, window, cx);
        }
    }

    /// Edits the host makes while refactoring `id` is undone stay out of the tabs' histories.
    pub fn pause_for(&mut self, id: u32, file_move: bool, cx: &mut Context<Self>) {
        for tab in self.every_view() {
            tab.update(cx, |v, cx| v.pause_for(id, file_move, cx));
        }
    }
}

impl EditorArea {
    /// Shows `tab` in front: the tab with its key wherever it is (its view replaced by the new one), else a new tab in the
    /// focused group.
    pub fn open_view(&mut self, tab: ViewTab, cx: &mut Context<Self>) {
        let extra = ExtraTab { key: tab.key, title: tab.title, icon: tab.icon, view: tab.view, mark: None };
        let (gi, i) = match self.find_extra(&extra.key) {
            Some((gi, i)) => {
                self.groups[gi].extras[i] = extra;
                (gi, i)
            }
            None => {
                let gi = self.at(self.focus).unwrap_or(0);
                self.groups[gi].extras.push(extra);
                (gi, self.groups[gi].extras.len() - 1)
            }
        };
        let g = &mut self.groups[gi];
        (g.extra_front, g.diff_front) = (Some(i), false);
        self.focus = g.id;
        self.changed(cx);
    }

    /// The view tabs of every group, in visual order of the groups.
    pub fn view_tabs(&self) -> Vec<ViewTab> {
        let tab =
            |e: &ExtraTab| ViewTab { key: e.key.clone(), title: e.title.clone(), icon: e.icon, view: e.view.clone() };
        self.groups.iter().flat_map(|g| g.extras.iter().map(tab)).collect()
    }

    /// The key of the view tab shown in front of the focused group.
    pub fn front_view(&self) -> Option<String> {
        self.front_extra()
    }

    pub fn close_view(&mut self, key: &str, cx: &mut Context<Self>) {
        self.close_extra(key, cx)
    }
}

#[cfg(test)]
mod cmd_ids {
    #[test]
    fn are_unique() {
        let src = include_str!("area.rs");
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
