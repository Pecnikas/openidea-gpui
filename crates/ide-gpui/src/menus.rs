//! The application menus. A menu item is available while some view in the focus path handles its
//! action, so actions that cannot run now are simply not handled (and the menu disables them).

use crate::actions::*;
use crate::everywhere::SearchEverywhere;
use crate::find::{FindInFile, ReplaceInFile};
use crate::lsp::{FindReferences, FormatDocument, RenameSymbol};
use crate::quick::{GoToLine, OpenClass, OpenFile, OpenSymbol};
use crate::search::FindInFiles;
use crate::workspace::{
    CloseTab, NewWindow, NextTab, OpenFolder, OpenInNewWindow, PrevTab, Quit, ReopenClosedTab, Save, SaveAll, ToolId,
    Workspace,
};
use gpui_kit::component::input::{Copy, Cut, GoToDefinition, Paste, Redo, SelectAll, ShowCompletions, Undo};
use gpui_kit::*;

actions!(
    menu,
    [
        ViewProject,
        ViewFind,
        ViewCommit,
        ViewGit,
        ViewProblems,
        ViewTodo,
        ViewStructure,
        ViewBookmarks,
        ViewTerminal,
        ViewRun,
        ViewDebug,
        RunSelected,
        StopSelected,
        BuildProject,
        NewConfiguration,
        EditConfiguration,
        DeleteConfiguration,
        GitRefresh,
        GitFetch,
        GitPull,
        GitPush,
        GitInit,
        GitCommit,
        GitShowHistory,
        GitShowHistoryForSelection,
        GitCommitAndPush,
        GitBranches,
        LocalHistoryShow,
        LocalHistoryPutLabel,
        RecentChanges,
        ToggleCompactMode,
    ]
);

/// Handlers for the actions that act on the workspace; each exists only while it can run.
pub fn attach(mut root: Div, ws: &Workspace, cx: &Context<Workspace>) -> Div {
    macro_rules! on {
        ($cond:expr, $action:ty, |$this:ident, $window:tt, $cx:ident| $body:expr) => {
            if $cond {
                root = root.on_action(cx.listener(|$this, _: &$action, $window, $cx| $body));
            }
        };
    }
    if ws.active_editor(cx).is_some() {
        macro_rules! forward {
            ($($action:ty),*) => {
                $(root = root.on_action(cx.listener(|this, a: &$action, window, cx| this.forward_to_editor(a, window, cx)));)*
            };
        }
        forward!(
            Undo,
            Redo,
            FindInFile,
            ReplaceInFile,
            FormatDocument,
            RenameSymbol,
            FindReferences,
            GoToDefinition,
            ShowCompletions,
            DuplicateLine,
            DeleteLine,
            MoveLineUp,
            MoveLineDown,
            MoveStatementUp,
            MoveStatementDown,
            CommentLine,
            CommentBlock,
            ExtendSelection,
            ShrinkSelection,
            AddNextOccurrence,
            SelectAllOccurrences,
            crate::templates::InsertLiveTemplate,
            crate::templates::SurroundWith,
            crate::templates::SurroundWithLiveTemplate,
            OptimizeImports,
            JoinLines,
            ToggleCase,
            StartNewLine,
            PasteFromHistory
        );
    }
    let project = ws.project().map(|p| p.trusted);
    let (run, configured, running) = ws.run_state(cx);
    let in_repo = ws.in_repo(cx);
    on!(true, ViewProject, |this, window, cx| this.open_tool(ToolId::Project, window, cx));
    on!(true, ViewFind, |this, window, cx| this.open_tool(ToolId::Search, window, cx));
    on!(true, ViewCommit, |this, window, cx| this.open_tool(ToolId::Commit, window, cx));
    on!(true, ViewGit, |this, window, cx| this.open_tool(ToolId::Git, window, cx));
    on!(true, crate::services::ViewServices, |this, window, cx| this.open_tool(ToolId::Services, window, cx));
    on!(true, ViewProblems, |this, window, cx| this.open_tool(ToolId::Problems, window, cx));
    on!(true, ViewTodo, |this, window, cx| this.open_tool(ToolId::Todo, window, cx));
    on!(true, crate::db::ViewDatabase, |this, window, cx| this.open_tool(ToolId::Database, window, cx));
    on!(true, crate::deploy::BrowseRemoteHost, |this, window, cx| this.open_tool(ToolId::RemoteHost, window, cx));
    on!(true, crate::notebook::ShowJupyterVariables, |this, window, cx| {
        this.open_tool(ToolId::JupyterVariables, window, cx)
    });
    on!(true, crate::agent::ShowAgent, |this, window, cx| this.open_tool(ToolId::Agent, window, cx));
    on!(true, crate::deploy::DeploymentConfiguration, |this, window, cx| this.deployment_configuration(window, cx));
    on!(project == Some(true), crate::deploy::UploadToDefaultServer, |this, window, cx| {
        this.upload_to_default_server(window, cx)
    });
    on!(project == Some(true), crate::deploy::SyncWithDeployed, |this, window, cx| this.sync_with_deployed(window, cx));
    on!(true, ViewBookmarks, |this, window, cx| this.open_tool(ToolId::Bookmarks, window, cx));
    let editing = ws.active_editor(cx).is_some();
    on!(editing, crate::bookmarks::ToggleBookmark, |this, _, cx| {
        this.bookmarks_panel().update(cx, |b, cx| b.toggle_at_caret(None, cx))
    });
    on!(editing, crate::bookmarks::ToggleBookmarkWithMnemonic, |this, window, cx| {
        this.bookmarks_panel().update(cx, |b, cx| b.ask_mnemonic(window, cx))
    });
    on!(editing, crate::bookmarks::RenameBookmarkAtCaret, |this, window, cx| {
        this.bookmarks_panel().update(cx, |b, cx| b.rename_at_caret(window, cx))
    });
    on!(true, crate::bookmarks::ShowBookmarks, |this, window, cx| this.show_bookmarks_popup(window, cx));
    on!(editing, crate::hierarchy::TypeHierarchy, |this, window, cx| {
        this.show_hierarchy(crate::hierarchy::Mode::Type, window, cx)
    });
    on!(editing, crate::hierarchy::CallHierarchy, |this, window, cx| {
        this.show_hierarchy(crate::hierarchy::Mode::Call, window, cx)
    });
    macro_rules! mnemonics {
        ($($toggle:ident $goto:ident $c:literal),*) => {$(
            on!(editing, crate::bookmarks::$toggle, |this, _, cx| {
                this.bookmarks_panel().update(cx, |b, cx| b.toggle_at_caret(Some($c), cx))
            });
            on!(true, crate::bookmarks::$goto, |this, window, cx| {
                this.bookmarks_panel().update(cx, |b, cx| b.goto_mnemonic($c, window, cx))
            });
        )*};
    }
    mnemonics!(
        ToggleMnemonic0 GotoMnemonic0 '0', ToggleMnemonic1 GotoMnemonic1 '1', ToggleMnemonic2 GotoMnemonic2 '2',
        ToggleMnemonic3 GotoMnemonic3 '3', ToggleMnemonic4 GotoMnemonic4 '4', ToggleMnemonic5 GotoMnemonic5 '5',
        ToggleMnemonic6 GotoMnemonic6 '6', ToggleMnemonic7 GotoMnemonic7 '7', ToggleMnemonic8 GotoMnemonic8 '8',
        ToggleMnemonic9 GotoMnemonic9 '9'
    );
    on!(true, ViewStructure, |this, window, cx| this.open_tool(ToolId::Structure, window, cx));
    on!(true, ViewTerminal, |this, window, cx| this.open_tool(ToolId::Terminal, window, cx));
    on!(true, ViewRun, |this, window, cx| this.open_tool(ToolId::Run, window, cx));
    on!(true, ViewDebug, |this, window, cx| this.open_tool(ToolId::Debug, window, cx));
    on!(run, RunSelected, |this, window, cx| {
        let bar = this.run_bar().clone();
        window.defer(cx, move |_, cx| bar.update(cx, |b, cx| b.start(cx)))
    });
    on!(project == Some(true), BuildProject, |this, _, cx| {
        this.show_tool(ToolId::Build, cx);
        this.build().update(cx, |b, cx| b.start(ide_build::compile::BuildKind::Build, cx));
    });
    on!(running, StopSelected, |this, _, cx| this.run_bar().update(cx, |b, cx| b.stop(cx)));
    on!(project == Some(true), NewConfiguration, |this, window, cx| {
        let bar = this.run_bar().clone();
        window.defer(cx, move |window, cx| bar.update(cx, |b, cx| b.edit(true, window, cx)))
    });
    on!(configured, EditConfiguration, |this, window, cx| {
        let bar = this.run_bar().clone();
        window.defer(cx, move |window, cx| bar.update(cx, |b, cx| b.edit(false, window, cx)))
    });
    on!(configured, DeleteConfiguration, |this, window, cx| {
        let bar = this.run_bar().clone();
        window.defer(cx, move |window, cx| bar.update(cx, |b, cx| b.ask_delete(window, cx)))
    });
    on!(in_repo, GitRefresh, |this, _, cx| this.git(cx).update(cx, |g, cx| g.refresh(cx)));
    on!(in_repo, GitFetch, |this, _, cx| this.git(cx).update(cx, |g, cx| g.fetch(cx)));
    on!(in_repo, GitPull, |this, window, cx| this.sync_dialog().update(cx, |d, cx| d.open_update(window, cx)));
    on!(in_repo, GitPush, |this, window, cx| this.sync_dialog().update(cx, |d, cx| d.open_push(window, cx)));
    on!(project.is_some() && !in_repo, GitInit, |this, _, cx| this.git(cx).update(cx, |g, cx| g.init_repository(cx)));
    on!(in_repo, GitCommit, |this, window, cx| {
        this.show_tool(ToolId::Commit, cx);
        this.commit_panel().update(cx, |p, cx| p.focus_message(window, cx));
    });
    on!(in_repo, GitCommitAndPush, |this, window, cx| {
        this.show_tool(ToolId::Commit, cx);
        let panel = this.commit_panel();
        window.defer(cx, move |_, cx| panel.update(cx, |p, cx| p.commit_and_push(cx)));
    });
    on!(in_repo, GitShowHistory, |this, _, cx| {
        if let Some(path) = this.active_editor(cx).map(|v| v.read(cx).path.clone()) {
            this.show_file_history(path, cx);
        }
    });
    on!(in_repo, GitShowHistoryForSelection, |this, _, cx| {
        if let Some((path, lines)) = this.active_editor(cx).map(|v| v.read(cx).selected_lines(cx)) {
            this.show_selection_history(path, lines, cx);
        }
    });
    on!(true, LocalHistoryShow, |this, _, cx| {
        if let Some(path) = this.active_editor(cx).map(|v| v.read(cx).path.clone()) {
            this.open_local_history(path, cx);
        }
    });
    on!(true, RecentChanges, |this, window, cx| this.show_recent_changes(window, cx));
    on!(true, crate::viewopts::IncreaseFontSize, |this, _, cx| this.zoom_editors(1, cx));
    on!(true, crate::viewopts::DecreaseFontSize, |this, _, cx| this.zoom_editors(-1, cx));
    on!(true, crate::viewopts::ResetFontSize, |this, _, cx| this.zoom_editors(0, cx));
    on!(true, crate::viewopts::ZoomIdeIn, |this, window, cx| this.zoom_ide(1, window, cx));
    on!(true, crate::viewopts::ZoomIdeOut, |this, window, cx| this.zoom_ide(-1, window, cx));
    on!(true, crate::viewopts::ZoomIdeReset, |this, window, cx| this.zoom_ide(0, window, cx));
    on!(editing, crate::viewopts::ToggleSoftWrap, |this, window, cx| this.toggle_soft_wrap(window, cx));
    on!(editing, crate::viewopts::ToggleWhitespaces, |this, window, cx| this.toggle_whitespaces(window, cx));
    on!(in_repo, crate::viewopts::ToggleInlineBlame, |this, _, cx| this.toggle_inline_blame(cx));
    on!(true, ToggleCompactMode, |this, window, cx| this.toggle_compact_mode(window, cx));
    on!(true, LocalHistoryPutLabel, |this, window, cx| this.put_label(window, cx));
    on!(in_repo, GitBranches, |this, _, cx| this.git_bar().update(cx, |b, cx| b.toggle(cx)));
    crate::debug::attach(root, ws, cx)
}

fn tools() -> Vec<MenuItem> {
    vec![
        MenuItem::action("Project", ViewProject),
        MenuItem::action("Git", ViewGit),
        MenuItem::action("Services", crate::services::ViewServices),
        MenuItem::action("Problems", ViewProblems),
        MenuItem::action("TODO", ViewTodo),
        MenuItem::action("Database", crate::db::ViewDatabase),
        MenuItem::action("Remote Host", crate::deploy::BrowseRemoteHost),
        MenuItem::action("Jupyter Variables", crate::notebook::ShowJupyterVariables),
        MenuItem::action("Agent", crate::agent::ShowAgent),
        MenuItem::action("Structure", ViewStructure),
        MenuItem::action("Bookmarks", ViewBookmarks),
        MenuItem::action("Find in Files", FindInFiles),
        MenuItem::action("Terminal", ViewTerminal),
        MenuItem::action("Run", ViewRun),
        MenuItem::action("Debug", ViewDebug),
        MenuItem::separator(),
        MenuItem::action("Compact Mode", ToggleCompactMode).checked(crate::theme::compact()),
        MenuItem::separator(),
        MenuItem::action("Soft-Wrap", crate::viewopts::ToggleSoftWrap).checked(crate::viewopts::checks()[0]),
        MenuItem::action("Show Whitespaces", crate::viewopts::ToggleWhitespaces).checked(crate::viewopts::checks()[1]),
        MenuItem::action("Increase Font Size", crate::viewopts::IncreaseFontSize),
        MenuItem::action("Decrease Font Size", crate::viewopts::DecreaseFontSize),
        MenuItem::action("Reset Font Size", crate::viewopts::ResetFontSize),
        MenuItem::separator(),
        MenuItem::action("Zoom IDE In", crate::viewopts::ZoomIdeIn),
        MenuItem::action("Zoom IDE Out", crate::viewopts::ZoomIdeOut),
        MenuItem::action("Reset IDE Zoom", crate::viewopts::ZoomIdeReset),
    ]
}

/// Items of the Debug menu; the debugger fills it.
pub fn debug_items() -> Vec<MenuItem> {
    use crate::debug::{
        PauseDebug, ReloadChangedClasses, Resume, RunToCursor, StartDebug, StepInto, StepOut, StepOver, StopDebug,
        ToggleBreakpoint, ViewBreakpoints,
    };
    vec![
        MenuItem::action("Debug", StartDebug),
        MenuItem::action("Resume", Resume),
        MenuItem::action("Pause", PauseDebug),
        MenuItem::action("Step Over", StepOver),
        MenuItem::action("Step Into", StepInto),
        MenuItem::action("Step Out", StepOut),
        MenuItem::action("Run to Cursor", RunToCursor),
        MenuItem::action("Stop Debugging", StopDebug),
        MenuItem::action("Reload Changed Classes", ReloadChangedClasses),
        MenuItem::separator(),
        MenuItem::action("Toggle Breakpoint", ToggleBreakpoint),
        MenuItem::action("View Breakpoints\u{2026}", ViewBreakpoints),
    ]
}

pub fn menus() -> Vec<Menu> {
    let menu = |name: &str, items: Vec<MenuItem>| Menu { name: name.to_owned().into(), items, disabled: false };
    let mut run = vec![
        MenuItem::action("Run Anything\u{2026}", crate::runany::RunAnything),
        MenuItem::action("Run", RunSelected),
        MenuItem::action("Stop", StopSelected),
        MenuItem::action("Build Project", BuildProject),
        MenuItem::separator(),
        MenuItem::action("New Configuration\u{2026}", NewConfiguration),
        MenuItem::action("Edit Configuration\u{2026}", EditConfiguration),
        MenuItem::action("Delete Configuration\u{2026}", DeleteConfiguration),
    ];
    let debug = debug_items();
    if !debug.is_empty() {
        run.push(MenuItem::separator());
        run.extend(debug);
    }
    vec![
        menu("OpenIDEA GPUI", vec![MenuItem::action("Quit", Quit)]),
        menu(
            "File",
            vec![
                MenuItem::action("New Project\u{2026}", crate::newproject::NewProject),
                MenuItem::action("New Window", NewWindow),
                MenuItem::action("New Scratch File\u{2026}", crate::scratch::NewScratchFile),
                MenuItem::action("Open Folder\u{2026}", OpenFolder),
                MenuItem::action("Open in New Window\u{2026}", OpenInNewWindow),
                MenuItem::separator(),
                MenuItem::action("Trusted Locations\u{2026}", crate::trust::ManageTrustedLocations),
                MenuItem::action("Edit File Templates\u{2026}", crate::newproject::EditFileTemplates),
                MenuItem::separator(),
                MenuItem::action("Save", Save),
                MenuItem::action("Save All", SaveAll),
                MenuItem::action("Close Tab", CloseTab),
                MenuItem::action("Reopen Closed Tab", ReopenClosedTab),
            ],
        ),
        menu(
            "Edit",
            vec![
                MenuItem::action("Undo", Undo),
                MenuItem::action("Redo", Redo),
                MenuItem::separator(),
                MenuItem::action("Cut", Cut),
                MenuItem::action("Copy", Copy),
                MenuItem::action("Paste", Paste),
                MenuItem::action("Paste from History\u{2026}", PasteFromHistory),
                MenuItem::action("Select All", SelectAll),
                MenuItem::separator(),
                MenuItem::action("Join Lines", JoinLines),
                MenuItem::action("Toggle Case", ToggleCase),
                MenuItem::action("Start New Line", StartNewLine),
                MenuItem::separator(),
                MenuItem::action("Find\u{2026}", FindInFile),
                MenuItem::action("Replace\u{2026}", ReplaceInFile),
                MenuItem::action("Find in Files\u{2026}", FindInFiles),
                MenuItem::action("Replace in Files\u{2026}", crate::find_popup::ReplaceInFiles),
            ],
        ),
        menu("View", tools()),
        menu(
            "Navigate",
            vec![
                MenuItem::action("Search Everywhere", SearchEverywhere),
                MenuItem::action("Go to Class\u{2026}", OpenClass),
                MenuItem::action("Go to File\u{2026}", OpenFile),
                MenuItem::action("Go to Symbol\u{2026}", OpenSymbol),
                MenuItem::action("Go to Line\u{2026}", GoToLine),
                MenuItem::action("File Structure", FileStructure),
                MenuItem::separator(),
                MenuItem::action("Go to Definition", GoToDefinition),
                MenuItem::action("Find References", FindReferences),
                MenuItem::separator(),
                MenuItem::action("Next Tab", NextTab),
                MenuItem::action("Previous Tab", PrevTab),
            ],
        ),
        menu(
            "Code",
            vec![
                MenuItem::action("Rename\u{2026}", RenameSymbol),
                MenuItem::action("Reformat Code", FormatDocument),
                MenuItem::action("Optimize Imports", OptimizeImports),
                MenuItem::action("Completion", ShowCompletions),
                MenuItem::action("Insert Live Template\u{2026}", crate::templates::InsertLiveTemplate),
                MenuItem::action("Surround With\u{2026}", crate::templates::SurroundWith),
                MenuItem::action("Surround with Live Template\u{2026}", crate::templates::SurroundWithLiveTemplate),
                MenuItem::separator(),
                MenuItem::action("Comment with Line Comment", CommentLine),
                MenuItem::action("Comment with Block Comment", CommentBlock),
                MenuItem::action("Duplicate Line or Selection", DuplicateLine),
                MenuItem::action("Delete Line", DeleteLine),
                MenuItem::action("Move Line Up", MoveLineUp),
                MenuItem::action("Move Line Down", MoveLineDown),
                MenuItem::action("Move Statement Up", MoveStatementUp),
                MenuItem::action("Move Statement Down", MoveStatementDown),
                MenuItem::separator(),
                MenuItem::action("Extend Selection", ExtendSelection),
                MenuItem::action("Shrink Selection", ShrinkSelection),
                MenuItem::action("Add Selection for Next Occurrence", AddNextOccurrence),
                MenuItem::action("Select All Occurrences", SelectAllOccurrences),
            ],
        ),
        menu("Run", run),
        menu(
            "Git",
            vec![
                MenuItem::action("Commit\u{2026}", GitCommit),
                MenuItem::action("Commit and Push", GitCommitAndPush),
                MenuItem::action("Show History", GitShowHistory),
                MenuItem::action("Show History for Selection", GitShowHistoryForSelection),
                MenuItem::action("Show Inline Blame", crate::viewopts::ToggleInlineBlame).checked(crate::viewopts::checks()[2]),
                MenuItem::action("Show Local History", LocalHistoryShow),
                MenuItem::action("Recent Changes", RecentChanges),
                MenuItem::action("Local History: Put Label\u{2026}", LocalHistoryPutLabel),
                MenuItem::action("Branches\u{2026}", GitBranches),
                MenuItem::separator(),
                MenuItem::action("Fetch", GitFetch),
                MenuItem::action("Pull", GitPull),
                MenuItem::action("Push", GitPush),
                MenuItem::action("Refresh", GitRefresh),
                MenuItem::separator(),
                MenuItem::action("Initialize Repository", GitInit),
            ],
        ),
        menu(
            "Tools",
            vec![
                MenuItem::action("HTTP Client: Select Environment\u{2026}", crate::httpclient::SelectHttpEnvironment),
                MenuItem::action("HTTP Client: Show History\u{2026}", crate::httpclient::ShowHttpHistory),
                MenuItem::separator(),
                MenuItem::submenu(Menu {
                    name: "Deployment".into(),
                    items: vec![
                        MenuItem::action("Upload to Default Server", crate::deploy::UploadToDefaultServer),
                        MenuItem::action("Sync with Deployed\u{2026}", crate::deploy::SyncWithDeployed),
                        MenuItem::action("Browse Remote Host", crate::deploy::BrowseRemoteHost),
                        MenuItem::separator(),
                        MenuItem::action("Configuration\u{2026}", crate::deploy::DeploymentConfiguration),
                    ],
                    disabled: false,
                }),
                MenuItem::separator(),
                MenuItem::action("Plugins\u{2026}", crate::plugins::ShowPlugins),
                MenuItem::action("Install Plugin from Disk\u{2026}", crate::plugins::InstallPluginFromDisk),
                MenuItem::action("Import IntelliJ Theme\u{2026}", crate::plugins::ImportIntellijTheme),
                MenuItem::separator(),
                MenuItem::action("MCP Server", crate::mcp::ToggleMcpServer).checked(crate::mcp::is_on()),
            ],
        ),
        menu("Help", vec![MenuItem::action("What's New", crate::whatsnew::WhatsNew)]),
    ]
}
