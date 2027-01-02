//! The tool windows: which there are, where they are, showing and hiding them, and their stripe buttons and headers.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolId {
    Project,
    Commit,
    Structure,
    Bookmarks,
    Search,
    Run,
    Terminal,
    Debug,
    Problems,
    Git,
    Build,
    Hierarchy,
    Todo,
    Gradle,
    Maven,
    Sbt,
    Inspection,
    Coverage,
    Database,
    Services,
    RemoteHost,
    JupyterVariables,
    Agent,
    Cargo,
    NpmScripts,
    IosTools,
    PythonPackages,
    PythonConsole,
    Plots,
    MergeRequests,
    Pipelines,
    Actions,
    PullRequests,
    Logcat,
    LspConsole,
    FlutterProperties,
    Endpoints,
    UnitTests,
    /// The ports open on a remote project's machine.
    Ports,
    Plugin(&'static crate::plugins::view::PluginTool),
}

impl ToolId {
    /// In stripe order: the upper group, then the bottom tools.
    pub const ALL: [ToolId; 39] = [
        ToolId::Project,
        ToolId::Commit,
        ToolId::Structure,
        ToolId::Bookmarks,
        ToolId::Search,
        ToolId::Build,
        ToolId::Run,
        ToolId::Terminal,
        ToolId::Debug,
        ToolId::Problems,
        ToolId::Todo,
        ToolId::Inspection,
        ToolId::UnitTests,
        ToolId::Services,
        ToolId::PythonPackages,
        ToolId::PythonConsole,
        ToolId::Git,
        ToolId::MergeRequests,
        ToolId::Pipelines,
        ToolId::Logcat,
        ToolId::LspConsole,
        ToolId::FlutterProperties,
        ToolId::Hierarchy,
        ToolId::Gradle,
        ToolId::Maven,
        ToolId::Sbt,
        ToolId::Coverage,
        ToolId::Database,
        ToolId::RemoteHost,
        ToolId::JupyterVariables,
        ToolId::Agent,
        ToolId::Cargo,
        ToolId::NpmScripts,
        ToolId::IosTools,
        ToolId::Endpoints,
        ToolId::Plots,
        ToolId::Actions,
        ToolId::PullRequests,
        ToolId::Ports,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ToolId::Project => "Project",
            ToolId::Commit => "Commit",
            ToolId::Structure => "Structure",
            ToolId::Bookmarks => "Bookmarks",
            ToolId::Hierarchy => "Hierarchy",
            ToolId::Git => "Git",
            ToolId::Problems => "Problems",
            ToolId::Todo => "TODO",
            ToolId::PythonPackages => "Python Packages",
            ToolId::PythonConsole => "Python Console",
            ToolId::Plots => "Plots",
            ToolId::Pipelines => "Pipelines",
            ToolId::MergeRequests => "Merge Requests",
            ToolId::Actions => "GitHub Actions",
            ToolId::PullRequests => "Pull Requests",
            ToolId::Search => "Find",
            ToolId::Terminal => "Terminal",
            ToolId::Run => "Run",
            ToolId::Debug => "Debug",
            ToolId::Build => "Build",
            ToolId::Gradle => "Gradle",
            ToolId::Maven => "Maven",
            ToolId::Sbt => "sbt",
            ToolId::Inspection => "Inspection Results",
            ToolId::Coverage => "Coverage",
            ToolId::UnitTests => "Unit Tests",
            ToolId::Database => "Database",
            ToolId::RemoteHost => "Remote Host",
            ToolId::Services => "Services",
            ToolId::JupyterVariables => "Jupyter Variables",
            ToolId::Agent => "Agent",
            ToolId::Cargo => "Cargo",
            ToolId::NpmScripts => "npm Scripts",
            ToolId::IosTools => "iOS Tools",
            ToolId::Endpoints => "Endpoints",
            ToolId::Logcat => "Logcat",
            ToolId::LspConsole => "LSP Console",
            ToolId::FlutterProperties => "Flutter Property Editor",
            ToolId::Ports => "Ports",
            ToolId::Plugin(t) => &t.title,
        }
    }

    /// The label as shown, in the interface language.
    pub fn title(self) -> gpui_kit::SharedString {
        match self {
            ToolId::Plugin(t) => t.title.clone().into(),
            _ => crate::app::locale::text_in_context("tool window", self.label()),
        }
    }

    /// What tells the tool window from the others: the title of a plugin's may be that of another one.
    pub fn name(self) -> &'static str {
        match self {
            ToolId::Plugin(t) => &t.key,
            _ => self.label(),
        }
    }

    /// Structure stands below Project, in the lower half of the left side.
    pub fn is_left_low(self) -> bool {
        match self {
            ToolId::Plugin(t) => t.location == "left" && t.secondary,
            _ => matches!(self, ToolId::Structure | ToolId::Bookmarks),
        }
    }

    pub fn is_left(self) -> bool {
        if let ToolId::Plugin(t) = self {
            return t.location == "left";
        }
        matches!(self, ToolId::Project | ToolId::Commit | ToolId::PullRequests | ToolId::Structure | ToolId::Bookmarks)
    }

    pub fn is_right(self) -> bool {
        if let ToolId::Plugin(t) = self {
            return t.location == "right";
        }
        matches!(
            self,
            ToolId::Hierarchy
                | ToolId::Gradle
                | ToolId::Maven
                | ToolId::Sbt
                | ToolId::Coverage
                | ToolId::Database
                | ToolId::RemoteHost
                | ToolId::Agent
                | ToolId::Cargo
                | ToolId::NpmScripts
                | ToolId::IosTools
                | ToolId::Endpoints
                | ToolId::FlutterProperties
                | ToolId::Plots
        )
    }

    /// The icon of the tool window's stripe button.
    pub fn icon(self) -> &'static str {
        match self {
            ToolId::Project => "toolwindow-project",
            ToolId::Commit => "toolwindow-commit",
            ToolId::Structure => "toolwindow-structure",
            ToolId::Bookmarks => "toolwindow-bookmarks",
            ToolId::Hierarchy => "toolwindow-hierarchy",
            ToolId::Git => "toolwindow-git",
            ToolId::Problems => "toolwindow-problems",
            ToolId::Todo => "toolwindow-todo",
            ToolId::PythonPackages => "package",
            ToolId::PythonConsole => "file-python",
            ToolId::Plots => "file-image",
            ToolId::Pipelines => "toolwindow-services",
            ToolId::MergeRequests => "toolwindow-pull-requests",
            ToolId::Actions => "github",
            ToolId::PullRequests => "toolwindow-pull-requests",
            ToolId::Search => "toolwindow-find",
            ToolId::Terminal => "toolwindow-terminal",
            ToolId::Run => "toolwindow-run",
            ToolId::Debug => "toolwindow-debug",
            ToolId::Build => "toolwindow-build",
            ToolId::Gradle => "toolwindow-gradle",
            ToolId::Maven => "toolwindow-maven",
            ToolId::Sbt => "toolwindow-sbt",
            ToolId::Inspection => "toolwindow-inspection",
            ToolId::Coverage => "toolwindow-coverage",
            ToolId::UnitTests => "toolwindow-unit-tests",
            ToolId::Database => "toolwindow-database",
            ToolId::RemoteHost => "toolwindow-remote-host",
            ToolId::Services => "toolwindow-services",
            ToolId::JupyterVariables => "toolwindow-jupyter",
            ToolId::Agent => "toolwindow-agents",
            ToolId::Cargo => "file-cargo",
            ToolId::NpmScripts => "file-npm",
            ToolId::IosTools => "toolwindow-ios",
            ToolId::Endpoints => "toolwindow-endpoints",
            ToolId::Logcat => "toolwindow-logcat",
            ToolId::LspConsole => "file-json",
            ToolId::FlutterProperties => "file-dart",
            ToolId::Ports => "toolwindow-remote-host",
            ToolId::Plugin(_) => "plugin",
        }
    }

    /// The tools whose stripe button shows from the start.
    pub const PINNED: [ToolId; 6] =
        [ToolId::Project, ToolId::Commit, ToolId::Structure, ToolId::Terminal, ToolId::Problems, ToolId::Git];

    /// The action that shows the tool window, for the keys in its tooltip.
    pub fn action(self) -> Option<Box<dyn Action>> {
        use crate::shell::menus::*;
        match self {
            ToolId::Project => Some(Box::new(ViewProject)),
            ToolId::Bookmarks => Some(Box::new(ViewBookmarks)),
            ToolId::Search => Some(Box::new(ViewFind)),
            ToolId::Run => Some(Box::new(ViewRun)),
            ToolId::Debug => Some(Box::new(ViewDebug)),
            ToolId::Problems => Some(Box::new(ViewProblems)),
            ToolId::Structure => Some(Box::new(ViewStructure)),
            ToolId::Services => Some(Box::new(crate::infra::services::ViewServices)),
            ToolId::Git => Some(Box::new(ViewGit)),
            ToolId::Commit => Some(Box::new(ViewCommit)),
            ToolId::Terminal => Some(Box::new(ViewTerminal)),
            ToolId::Build => Some(Box::new(ViewBuild)),
            ToolId::Hierarchy => Some(Box::new(ViewHierarchy)),
            ToolId::Todo => Some(Box::new(ViewTodo)),
            ToolId::PythonPackages => Some(Box::new(crate::lang::py::packages::pypackages::ShowPythonPackages)),
            ToolId::PythonConsole => Some(Box::new(crate::lang::py::pyconsole::ShowPythonConsole)),
            ToolId::Plots => Some(Box::new(crate::lang::py::plots::ShowPlots)),
            ToolId::Pipelines => Some(Box::new(crate::vcs::gitlab::ShowPipelines)),
            ToolId::MergeRequests => Some(Box::new(crate::vcs::gitlab::ShowMergeRequests)),
            ToolId::Actions => Some(Box::new(ViewGitHubActions)),
            ToolId::PullRequests => Some(Box::new(ViewPullRequests)),
            ToolId::Cargo => Some(Box::new(ViewCargo)),
            ToolId::NpmScripts => Some(Box::new(crate::lang::web::npm::npmscripts::ShowNpmScripts)),
            ToolId::IosTools => Some(Box::new(crate::lang::native::iostools::ShowIosTools)),
            ToolId::Endpoints => Some(Box::new(crate::http::endpoints::ViewEndpoints)),
            ToolId::Database => Some(Box::new(crate::database::db::ViewDatabase)),
            ToolId::RemoteHost => Some(Box::new(crate::infra::deploy::BrowseRemoteHost)),
            ToolId::JupyterVariables => Some(Box::new(crate::lang::py::notebook::ShowJupyterVariables)),
            ToolId::Agent => Some(Box::new(crate::ai::agent::ShowAgent)),
            ToolId::Gradle => Some(Box::new(ViewGradle)),
            ToolId::Maven => Some(Box::new(ViewMaven)),
            ToolId::Sbt => Some(Box::new(ViewSbt)),
            ToolId::Inspection => Some(Box::new(ViewInspection)),
            ToolId::Coverage => Some(Box::new(ViewCoverage)),
            ToolId::UnitTests => Some(Box::new(crate::lang::dotnet::unittests::ShowUnitTests)),
            ToolId::FlutterProperties => Some(Box::new(FlutterProperties)),
            ToolId::Logcat => Some(Box::new(ViewLogcat)),
            ToolId::LspConsole => Some(Box::new(crate::code::lspconsole::ViewLspConsole)),
            ToolId::Ports => Some(Box::new(ViewPorts)),
            ToolId::Plugin(_) => None,
        }
    }
}

/// The tallest bottom panel: the title bar, the status bar and a few lines of editor always stay.
pub fn bottom_max(window_height: Pixels) -> Pixels {
    (window_height - metrics::titlebar() - px(28.) - px(160.)).clamp(px(80.), px(900.))
}

impl Workspace {
    /// Where the size of the left side, the bottom and the right side is.
    pub(super) fn split_of(&self, side: usize) -> (&Entity<ResizableState>, usize) {
        match side {
            0 => (&self.side_split, 0),
            1 => (&self.bottom_split, 1),
            _ => (&self.side_split, 2),
        }
    }

    /// Gives the open panels the sizes of the session.
    pub(super) fn apply_sizes(&mut self, open: [bool; 3], window: &mut Window, cx: &mut Context<Self>) {
        // A panel that was hidden until now takes a size only once it is laid out.
        let drawn = std::mem::replace(&mut self.laid_out, open);
        let mut applied = [false; 3];
        for i in 0..3 {
            let Some(size) = self.sizes_pending[i].filter(|_| open[i] && drawn[i]) else { continue };
            // A resize starts from the last layout, so the other side of the same split waits for the next frame.
            if i == 2 && applied[0] {
                continue;
            }
            let (split, ix) = self.split_of(i);
            let split = split.clone();
            if split.read(cx).sizes().get(ix).is_some_and(|s| *s > px(0.)) {
                split.update(cx, |s, cx| s.resize_panel(ix, px(size), window, cx));
                self.sizes_pending[i] = None;
                applied[i] = true;
            }
        }
        if self.sizes_pending != [None; 3] && (open != drawn || applied != [false; 3]) {
            cx.notify();
        }
    }

    /// The area of the tool windows and the editor, which follows a drag of one of its [`Self::corners`].
    pub(super) fn corner_drags(&self, cx: &mut Context<Self>) -> Div {
        let gap = metrics::island_gap();
        div().relative().flex_1().min_w_0().pr(gap).on_drag_move(cx.listener(
            move |this, e: &DragMoveEvent<CornerDrag>, window, cx| {
                let (at, area) = (e.event.position, e.bounds);
                let side = match e.drag(cx) {
                    CornerDrag::Left => (0, at.x - area.left()),
                    CornerDrag::Right => (2, area.right() - gap - at.x),
                };
                this.side_split.update(cx, |s, cx| s.resize_panel(side.0, side.1, window, cx));
                this.bottom_split.update(cx, |s, cx| s.resize_panel(1, area.bottom() - at.y, window, cx));
            },
        ))
    }

    /// Where the gap of a side tool window meets that of the bottom one: a drag there resizes both.
    pub(super) fn corners(&self, sides: [bool; 2], cx: &App) -> Vec<Stateful<Div>> {
        if self.bottom.is_none() {
            return Vec::new();
        }
        let size = |split: &Entity<ResizableState>, ix: usize| split.read(cx).sizes().get(ix).copied();
        let Some(bottom) = size(&self.bottom_split, 1).filter(|s| *s > px(0.)) else { return Vec::new() };
        let reach = metrics::CORNER_HANDLE / 2.;
        let corner = |name: &'static str, drag: CornerDrag, cursor: CursorStyle| {
            div()
                .id(name)
                .debug_selector(move || name.to_owned())
                .absolute()
                .size(metrics::CORNER_HANDLE)
                .bottom(bottom - reach)
                .occlude()
                .cursor(cursor)
                .on_drag(drag, |_, _, _, cx| cx.new(|_| Empty))
        };
        let left = size(&self.side_split, 0).filter(|s| sides[0] && *s > px(0.));
        let left = left.map(|width| {
            corner("resize-corner-left", CornerDrag::Left, CursorStyle::ResizeUpRightDownLeft).left(width - reach)
        });
        let right = size(&self.side_split, 2).filter(|s| sides[1] && *s > px(0.));
        let right = right.map(|width| {
            corner("resize-corner-right", CornerDrag::Right, CursorStyle::ResizeUpLeftDownRight)
                .right(metrics::island_gap() + width - reach)
        });
        left.into_iter().chain(right).collect()
    }

    /// Whether `tool`'s window is on screen.
    pub fn tool_shown(&self, tool: ToolId) -> bool {
        [self.left, self.left_low, self.right, self.bottom].contains(&Some(tool))
    }

    /// The tool windows shown on the left and at the bottom.
    pub fn open_tools(&self) -> (Option<ToolId>, Option<ToolId>) {
        (self.left, self.bottom)
    }

    /// The tool window on the right side.
    pub fn open_right(&self) -> Option<ToolId> {
        self.right
    }

    /// The tool window in the lower half of the left side.
    pub fn open_left_low(&self) -> Option<ToolId> {
        self.left_low
    }

    pub(super) fn slot(&mut self, tool: ToolId) -> &mut Option<ToolId> {
        match (tool.is_left_low(), tool.is_left()) {
            _ if tool.is_right() => &mut self.right,
            (true, _) => &mut self.left_low,
            (_, true) => &mut self.left,
            _ => &mut self.bottom,
        }
    }

    pub fn show_tool(&mut self, tool: ToolId, cx: &mut Context<Self>) {
        if self.focus_detached_terminal(tool, cx) {
            return;
        }
        self.note_shown(tool);
        *self.slot(tool) = Some(tool);
        self.pinned.insert(tool);
        if tool == ToolId::LspConsole {
            self.lsp_console().update(cx, |p, cx| p.reload(cx));
        }
        self.schedule_session_save(cx);
        cx.notify();
    }

    /// A tool key: shows the window and gives it the focus; a window without a focus target takes it from the one before.
    pub fn open_tool(&mut self, tool: ToolId, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_detached_terminal(tool, cx) {
            return;
        }
        self.show_tool(tool, cx);
        let focus = match tool {
            ToolId::Project => self.tree.read(cx).focus_handle(cx),
            ToolId::Commit => self.commit_panel().read(cx).focus_handle(cx),
            ToolId::Actions => self.actions().read(cx).focus_handle(cx),
            ToolId::PullRequests => self.pull_requests().read(cx).focus_handle(cx),
            ToolId::Terminal => match self.term.read(cx).active_view() {
                Some(view) => view.read(cx).focus_handle(cx),
                None => self.focus.clone(),
            },
            ToolId::Search => {
                self.search_panel.update(cx, |p, cx| p.focus_query(cx));
                return;
            }
            ToolId::Inspection => self.inspection().read(cx).focus_handle().clone(),
            ToolId::Coverage => self.coverage().read(cx).focus_handle().clone(),
            ToolId::Logcat => self.logcat(window, cx).read(cx).focus_handle().clone(),
            ToolId::NpmScripts => {
                let panel = self.npm_scripts();
                // The panel reads the workspace, which is being updated here.
                let later = panel.clone();
                cx.defer(move |cx| later.update(cx, |p, cx| p.select_first(cx)));
                panel.read(cx).focus_handle(cx)
            }
            ToolId::IosTools => self.ios_tools().read(cx).focus_handle(cx),
            ToolId::UnitTests => self.unit_tests().read(cx).focus_handle().clone(),
            ToolId::LspConsole => self.lsp_console().read(cx).focus_handle().clone(),
            ToolId::Endpoints => self.endpoints().read(cx).focus_handle(cx),
            ToolId::Plugin(t) => match self.plugin_panels.get(&t.key) {
                Some(panel) => panel.read(cx).focus_handle(cx),
                None => self.focus.clone(),
            },
            _ => self.tool_focus[&tool].clone(),
        };
        window.focus(&focus, cx);
    }

    /// Maximize / Restore Size of a tool window: it fills the area of the editors and the other windows.
    pub fn toggle_maximized(&mut self, tool: ToolId, cx: &mut Context<Self>) {
        self.maximized = if self.maximized == Some(tool) { None } else { Some(tool) };
        self.options_menu = None;
        cx.notify();
    }

    pub fn maximized(&self) -> Option<ToolId> {
        self.maximized
    }

    pub fn gear_open(&self) -> bool {
        self.gear.is_some()
    }

    /// The stripe button menu's Hide: the button goes under More Tool Windows and the window closes.
    pub fn hide_stripe_button(&mut self, tool: ToolId, cx: &mut Context<Self>) {
        self.pinned.remove(&tool);
        if matches!(tool, ToolId::Plugin(_)) {
            self.hidden_tools.insert(tool.name().to_owned());
        }
        let slot = self.slot(tool);
        if *slot == Some(tool) {
            *slot = None;
        }
        self.stripe_menu = None;
        self.schedule_session_save(cx);
        cx.notify();
    }

    pub fn pinned(&self, tool: ToolId) -> bool {
        self.pinned.contains(&tool)
    }

    pub fn toggle_tool(&mut self, tool: ToolId, cx: &mut Context<Self>) {
        if self.focus_detached_terminal(tool, cx) {
            return;
        }
        let slot = self.slot(tool);
        *slot = if *slot == Some(tool) { None } else { Some(tool) };
        if *slot == Some(tool) {
            self.note_shown(tool);
            self.pinned.insert(tool);
            if tool == ToolId::LspConsole {
                self.lsp_console().update(cx, |p, cx| p.reload(cx));
            }
        } else if self.maximized == Some(tool) {
            self.maximized = None;
        }
        self.schedule_session_save(cx);
        cx.notify();
    }

    /// The count on a stripe button: errors on Problems, changed files on Git.
    pub fn badge(&self, tool: ToolId, cx: &App) -> Option<String> {
        if let ToolId::Plugin(t) = tool {
            return self.plugin_tool_badge(t, cx);
        }
        let n = match tool {
            ToolId::Problems => crate::code::analysis::problems::counts(self.intel.read(cx)).0,
            ToolId::Agent => self.agent_panel().read(cx).badge_count(),
            ToolId::Commit => {
                let git = self.git_bar.read(cx).git().read(cx);
                if git.repo == crate::vcs::git::RepoState::Repo { git.changes.len() } else { 0 }
            }
            _ => 0,
        };
        (n > 0).then(|| if n > 99 { "99+".into() } else { n.to_string() })
    }

    pub(super) fn stripe_button(&self, tool: ToolId, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = [self.left, self.left_low, self.right, self.bottom].contains(&Some(tool));
        let p = *theme::palette(cx);
        let tip = match tool.action() {
            Some(action) => crate::shell::ctxmenu::tip(&tool.title(), action.as_ref(), cx),
            None => tool.title().to_string(),
        };
        div()
            .id(tool.name())
            .debug_selector(move || format!("stripe-{}", tool.name()))
            .size(metrics::stripe_button())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::toolbar_button_radius())
            .cursor_pointer()
            .when(active, |d| d.bg(p.stripe_selected))
            .when(!active, |d| d.hover(|d| d.bg(p.stripe_hover)))
            .relative()
            .child(match tool {
                ToolId::Plugin(t) => crate::plugins::view::icon(t, metrics::ICON_STRIPE, &self.backend, cx),
                _ => icons::icon(tool.icon(), metrics::ICON_STRIPE, cx),
            })
            .children(self.badge(tool, cx).map(|text| {
                div()
                    .absolute()
                    .top(px(-2.))
                    .right(px(-2.))
                    .min_w(px(14.))
                    .h(px(14.))
                    .px(px(3.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .bg(p.counter_bg)
                    .text_color(p.counter_fg)
                    .text_size(px(10.))
                    .child(text)
            }))
            .tooltip(theme::tooltip(tip))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_tool(tool, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.stripe_menu = Some((tool, e.position));
                    cx.notify();
                }),
            )
    }

    fn header(&self, tool: ToolId, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let menu_open = (tool == ToolId::Project && self.tree.read(cx).options_open())
            || self.options_menu.is_some_and(|(open, _)| open == tool);
        let button = |id: SharedString, icon: &'static str, tip: &'static str, cx: &App| {
            div()
                .id(id.clone())
                .debug_selector(move || id.to_string())
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.toolbar_hover))
                .child(icons::icon(icon, metrics::ICON, cx))
                .when(!menu_open, |d| d.tooltip(theme::tooltip(tip)))
        };
        let project = tool == ToolId::Project;
        let (tree, autoscroll) = (self.tree.clone(), self.tree.read(cx).autoscroll());
        let title = div()
            .id("tree-title")
            .debug_selector(|| "tree-title".into())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .child(tool.title())
            .when(project, |d| {
                let tree = tree.clone();
                d.cursor_pointer()
                    .child(icons::icon_tinted("chevron-down", px(12.), Some(p.fg_muted), cx))
                    .on_click(move |e, _, cx| tree.update(cx, |t, cx| t.open_options(e.position(), cx)))
            });
        let actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .when(project, |d| {
                let (locate, expand, collapse, options) = (tree.clone(), tree.clone(), tree.clone(), tree.clone());
                d.when(!autoscroll, |d| {
                    d.child(button("tree-locate".into(), "locate", "Select Opened File", cx).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if let Some(path) = this.editors.read(cx).active().map(|v| v.read(cx).path.clone()) {
                                locate.update(cx, |t, cx| t.select_opened(&path, window, cx));
                            }
                        },
                    )))
                })
                .child(
                    button("tree-expand".into(), "expand-all", "Expand Selected", cx)
                        .on_click(move |_, window, cx| expand.update(cx, |t, cx| t.expand_selected(window, cx))),
                )
                .child(
                    button("tree-collapse".into(), "collapse-all", "Collapse All", cx)
                        .on_click(move |_, _, cx| collapse.update(cx, |t, cx| t.collapse_all(cx))),
                )
                .child(
                    button("tree-options-button".into(), "settings", "Options", cx)
                        .on_click(move |e, _, cx| options.update(cx, |t, cx| t.open_options(e.position(), cx))),
                )
            })
            .child(button(format!("options-{}", tool.name()).into(), "more", "Options", cx).on_click(cx.listener(
                move |this, e: &ClickEvent, _, cx| {
                    this.options_menu = Some((tool, e.position()));
                    cx.notify();
                },
            )))
            .child(
                button(format!("hide-{}", tool.name()).into(), "hide", "Hide", cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_tool(tool, cx))),
            )
            .when(project, |d| d.opacity(0.).group_hover("island", |s| s.opacity(1.)));
        div()
            .h(metrics::header())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pl(px(12.))
            .pr(px(8.))
            .text_size(metrics::fs_ui())
            .text_color(p.fg_strong)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    if e.click_count == 2 {
                        this.toggle_maximized(tool, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| this.toggle_tool(tool, cx)),
            )
            .child(title)
            .child(actions)
    }

    pub(super) fn island(&self, tool: ToolId, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        div()
            .debug_selector(move || format!("island-{}", tool.name()))
            .when_some(self.tool_focus.get(&tool), |d, focus| d.track_focus(focus))
            .group("island")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(metrics::island_radius())
            .bg(p.island)
            .child(self.header(tool, cx))
            .child(div().flex_1().min_h_0().child(self.panel(tool).cached(StyleRefinement::default().size_full())))
            .relative()
            .children(crate::shell::look::island_outline(&p))
    }

    pub(super) fn title_button(
        &self,
        id: &'static str,
        icon: &'static str,
        tip: &'static str,
        cx: &App,
    ) -> Stateful<Div> {
        let p = theme::palette(cx);
        div()
            .id(id)
            .size(metrics::titlebar_button())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::toolbar_button_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.toolbar_hover))
            .child(icons::icon(icon, metrics::ICON, cx))
            .when(id != "title-gear" || self.gear.is_none(), |d| d.tooltip(theme::tooltip(tip)))
    }

    /// Whether the content of `tool`'s window exists yet.
    pub fn has_panel(&self, tool: ToolId) -> bool {
        self.panels.iter().any(|(id, _)| *id == tool)
    }

    /// Makes the content of a window that waits for its first use: these read a server or a device from the start.
    pub(super) fn make_panel(&mut self, tool: ToolId, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_panel(tool) {
            return;
        }
        let gitlab = self.gitlab.clone();
        let view: AnyView = match tool {
            ToolId::Logcat => {
                let root = self.project.as_ref().map(|p| p.root.clone());
                let logcat = cx.new(|cx| {
                    let mut panel = crate::lang::mobile::logcat::LogcatPanel::new(window, cx);
                    panel.set_root(root, cx);
                    panel
                });
                cx.subscribe_in(
                    &logcat,
                    window,
                    |this, _, event: &crate::lang::mobile::logcat::FrameClicked, window, cx| {
                        let (own, backend, link) = (cx.entity().downgrade(), this.backend.clone(), event.0.clone());
                        let handle = window.window_handle();
                        cx.defer(move |cx| crate::exec::run::open_link(link, &own, Some(handle), &backend, None, cx));
                    },
                )
                .detach();
                logcat.into()
            }
            ToolId::MergeRequests => {
                let git = self.git(cx);
                cx.new(|cx| crate::vcs::gitlab::mr::MrPanel::new(gitlab, git, window, cx)).into()
            }
            ToolId::Pipelines => {
                let (git, overlay) = (self.git(cx), self.overlay.clone());
                cx.new(|cx| {
                    let mut panel = crate::vcs::gitlab::pipelines::PipelinesPanel::new(gitlab, overlay, window, cx);
                    panel.follow_git(&git, cx);
                    panel
                })
                .into()
            }
            _ => return,
        };
        self.panels.push((tool, view));
    }
}
