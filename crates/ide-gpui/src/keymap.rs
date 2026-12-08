//! Every key binding of the app in one table, in the order of the web keymap
//! (`src/platform/keymaps/intellij-macos.ts`); the web action id stands in the comment of each group.
//! A command that the web keymap leaves unbound has no key here either. Terminal and tree bindings
//! (`term.rs`, "Tree") stay with their views.

use crate::actions::*;
use crate::debug::{
    EvaluateDialog, RerunDebug, Resume, RunToCursor, ShowExecutionPoint, StartDebug, StepInto, StepOut, StepOver,
    StopDebug, ToggleBreakpoint, ViewBreakpoints,
};
use crate::find::{FindInFile, ReplaceInFile};
use crate::lsp::{
    ApplyQuickFix, FindReferences, FormatDocument, GenerateCode, GotoImplementation, GotoSuperMethod,
    GotoTypeDeclaration, NavBack, NavForward, NextProblem, ParameterInfo, PrevProblem, QuickDocumentation,
    RefactorConstant, RefactorInline, RefactorMethod, RefactorMove, RefactorSafeDelete, RefactorSignature,
    RefactorThis, RefactorVariable, RenameSymbol, ShowUsages,
};
use crate::menus::*;
use crate::quick::{
    GoToLine, NavigationBar, OpenClass, OpenFile, OpenSymbol, QuickClose, QuickDown, QuickLeft, QuickRight, QuickUp,
    RecentFiles,
};
use crate::search::{FindInFiles, ResultDown, ResultOpen, ResultUp};
use crate::tree;
use crate::workspace::{
    CloseNotifications, CloseTab, NextSplitter, NextTab, OpenFolder, PrevSplitter, PrevTab, Quit, ReopenClosedTab,
    Save, SplitRight,
};
use gpui_kit::component::input::{
    GoToDefinition, MoveToEnd, MoveToStart, SelectToEnd, SelectToStart, ToggleCodeActions,
};
use gpui_kit::*;

/// The editor text field, without the single-line fields of dialogs and search boxes.
pub const EDITOR: &str = "Input && mode == editor";
const WS: &str = "Workspace";

pub fn bind(cx: &mut App) {
    crate::exprfield::bind_keys(cx);
    crate::indent::install_rules(cx);
    let (ws, ed) = (Some(WS), Some(EDITOR));
    cx.bind_keys([
        // navigate.back / forward (Meta+[ Meta+]) belong to history; the kit's indent on those keys is gone.
        KeyBinding::new("cmd-[", Unbind("input::Outdent".into()), Some("Input")),
        KeyBinding::new("cmd-]", Unbind("input::Indent".into()), Some("Input")),
        KeyBinding::new("escape", CloseNotifications, ws),
        KeyBinding::new("cmd-[", NavBack, ws),
        KeyBinding::new("cmd-]", NavForward, ws),
        KeyBinding::new("cmd-alt-left", NavBack, ws),
        KeyBinding::new("cmd-alt-right", NavForward, ws),
        // navigate.findAction
        KeyBinding::new("cmd-shift-a", crate::everywhere::SearchActions, ws),
        // navigate.gotoFile, gotoSymbol, gotoLine
        KeyBinding::new("cmd-o", OpenClass, ws),
        KeyBinding::new("cmd-shift-o", OpenFile, ws),
        KeyBinding::new("cmd-alt-o", OpenSymbol, ws),
        KeyBinding::new("cmd-e", RecentFiles, ws),
        KeyBinding::new("cmd-shift-e", crate::lsp::RecentLocations, ws),
        KeyBinding::new("cmd-up", NavigationBar, ws),
        KeyBinding::new("alt-home", NavigationBar, ws),
        KeyBinding::new("cmd-l", GoToLine, ws),
        // navigate.declaration
        KeyBinding::new("cmd-b", GoToDefinition, ws),
        // navigate.implementation, navigate.typeDeclaration
        KeyBinding::new("cmd-alt-b", GotoImplementation, ws),
        KeyBinding::new("cmd-shift-b", GotoTypeDeclaration, ws),
        KeyBinding::new("ctrl-shift-b", GotoTypeDeclaration, ws),
        // code.parameterInfo, code.quickDocumentation, code.showIntentions
        KeyBinding::new("cmd-p", ParameterInfo, ed),
        KeyBinding::new("f1", QuickDocumentation, ed),
        KeyBinding::new("ctrl-j", QuickDocumentation, ed),
        KeyBinding::new("alt-enter", ToggleCodeActions, ed),
        KeyBinding::new("alt-shift-enter", ApplyQuickFix, ed),
        // code.insertLiveTemplate, code.surroundWith, code.surroundWithLiveTemplate
        KeyBinding::new("cmd-j", crate::templates::InsertLiveTemplate, ed),
        KeyBinding::new("cmd-alt-t", crate::templates::SurroundWith, ed),
        KeyBinding::new("cmd-alt-j", crate::templates::SurroundWithLiveTemplate, ed),
        // editor.nextTab / prevTab
        KeyBinding::new("cmd-shift-]", NextTab, ws),
        KeyBinding::new("cmd-shift-[", PrevTab, ws),
        KeyBinding::new("cmd-}", NextTab, ws),
        KeyBinding::new("cmd-{", PrevTab, ws),
        KeyBinding::new("ctrl-right", NextTab, ws),
        KeyBinding::new("ctrl-left", PrevTab, ws),
        // editor.splitRight, nextSplitter, prevSplitter
        KeyBinding::new("cmd-\\", SplitRight, ws),
        KeyBinding::new("alt-tab", NextSplitter, ws),
        KeyBinding::new("alt-shift-tab", PrevSplitter, ws),
        // navigate.fileStructure
        KeyBinding::new("cmd-f12", FileStructure, ws),
        // macOS delivers a shifted punctuation key as the character it types, without the shift modifier.
        KeyBinding::new("ctrl->", crate::viewopts::IncreaseFontSize, ws),
        KeyBinding::new("ctrl-<", crate::viewopts::DecreaseFontSize, ws),
        // view.zoomIn, view.zoomOut, view.resetZoom
        KeyBinding::new("ctrl-alt-=", crate::viewopts::ZoomIdeIn, ws),
        KeyBinding::new("ctrl-alt--", crate::viewopts::ZoomIdeOut, ws),
        KeyBinding::new("ctrl-alt-0", crate::viewopts::ZoomIdeReset, ws),
        // find.inFile (kit), find.replaceInFile, find.next / previous, find.inPath, find.usages
        KeyBinding::new("cmd-f", FindInFile, ed),
        KeyBinding::new("cmd-r", ReplaceInFile, ed),
        KeyBinding::new("cmd-g", FindNext, ed),
        KeyBinding::new("cmd-shift-g", FindPrevious, ed),
        KeyBinding::new("cmd-home", MoveToStart, Some("Input")),
        KeyBinding::new("cmd-end", MoveToEnd, Some("Input")),
        KeyBinding::new("cmd-shift-home", SelectToStart, Some("Input")),
        KeyBinding::new("cmd-shift-end", SelectToEnd, Some("Input")),
        KeyBinding::new("cmd-shift-f", FindInFiles, Some("Input")),
        KeyBinding::new("cmd-shift-f", FindInFiles, ws),
        KeyBinding::new("cmd-shift-r", crate::find_popup::ReplaceInFiles, ws),
        KeyBinding::new("cmd-shift-r", crate::find_popup::ReplaceInFiles, Some("Input")),
        KeyBinding::new("escape", QuickClose, Some("FindPopup")),
        KeyBinding::new("alt-f7", FindReferences, ws),
        KeyBinding::new("cmd-alt-f7", ShowUsages, ws),
        // navigate.nextError, navigate.prevError
        KeyBinding::new("f2", NextProblem, ed),
        KeyBinding::new("shift-f2", PrevProblem, ed),
        // navigate.superMethod
        KeyBinding::new("cmd-u", GotoSuperMethod, ws),
        // code.reformat, code.optimizeImports
        KeyBinding::new("cmd-alt-l", FormatDocument, ws),
        KeyBinding::new("ctrl-alt-o", OptimizeImports, ws),
        // code.commentLine / commentBlock
        KeyBinding::new("cmd-/", CommentLine, ed),
        KeyBinding::new("cmd-alt-/", CommentBlock, ed),
        KeyBinding::new("ctrl-shift-/", CommentBlock, ed),
        KeyBinding::new("ctrl-?", CommentBlock, ed),
        // code.extendSelection / shrinkSelection
        KeyBinding::new("alt-up", ExtendSelection, ed),
        KeyBinding::new("alt-down", ShrinkSelection, ed),
        // code.duplicateLine, deleteLine, moveLine, moveStatement
        KeyBinding::new("cmd-d", DuplicateLine, ed),
        KeyBinding::new("cmd-backspace", DeleteLine, ed),
        KeyBinding::new("alt-shift-up", MoveLineUp, ed),
        KeyBinding::new("alt-shift-down", MoveLineDown, ed),
        KeyBinding::new("cmd-shift-up", MoveStatementUp, ed),
        KeyBinding::new("cmd-shift-down", MoveStatementDown, ed),
        // code.joinLines, toggleCase, startNewLine; editor.pasteHistory
        KeyBinding::new("ctrl-shift-j", JoinLines, ed),
        KeyBinding::new("cmd-shift-u", ToggleCase, ed),
        KeyBinding::new("shift-enter", StartNewLine, ed),
        KeyBinding::new("cmd-shift-v", PasteFromHistory, ed),
        // code.addCaretNextOccurrence, selectAllOccurrences, addCaretsToLineEnds
        KeyBinding::new("ctrl-g", AddNextOccurrence, ed),
        KeyBinding::new("ctrl-cmd-g", SelectAllOccurrences, ed),
        KeyBinding::new("ctrl-shift-g", UnselectOccurrence, ed),
        KeyBinding::new("alt-shift-g", CaretsToLineEnds, ed),
        // editor.toggleColumnSelection
        KeyBinding::new("cmd-shift-8", ToggleColumnMode, ed),
        // editor.cloneCaretAbove / Below is the double Alt press, which a key table cannot hold; the kit's cmd-alt-Up/Down stay
        // refactor.rename
        KeyBinding::new("shift-f6", RenameSymbol, ws),
        // refactor.thisMenu, move, extractVariable, extractMethod, extractConstant, inline; code.generate
        KeyBinding::new("ctrl-t", RefactorThis, ed),
        KeyBinding::new("f6", RefactorMove, ed),
        KeyBinding::new("cmd-alt-v", RefactorVariable, ed),
        KeyBinding::new("cmd-alt-m", RefactorMethod, ed),
        KeyBinding::new("cmd-alt-c", RefactorConstant, ed),
        KeyBinding::new("cmd-alt-n", RefactorInline, ed),
        KeyBinding::new("cmd-n", GenerateCode, ed),
        // code.overrideMethods, code.implementMethods
        KeyBinding::new("ctrl-o", crate::chooser::OverrideMethods, ed),
        KeyBinding::new("ctrl-i", crate::chooser::ImplementMethods, ed),
        // refactor.changeSignature, safeDelete
        KeyBinding::new("cmd-f6", RefactorSignature, ed),
        // localHistory.recentChanges
        KeyBinding::new("alt-shift-c", RecentChanges, ws),
        KeyBinding::new("cmd-delete", RefactorSafeDelete, ed),
        // file.save, file.openProject, editor.closeTab
        KeyBinding::new("cmd-s", Save, ws),
        KeyBinding::new("cmd-shift-alt-o", OpenFolder, ws),
        KeyBinding::new("cmd-w", CloseTab, ws),
        // navigate.gotoTest takes ⇧⌘T as in IntelliJ; editor.reopenClosedTab moves to ⌥⇧⌘T.
        KeyBinding::new("cmd-shift-t", crate::gototest::GotoTest, ws),
        KeyBinding::new("cmd-alt-shift-t", ReopenClosedTab, ws),
        // analyze.inspectFile and Run Inspection by Name, as in IntelliJ
        KeyBinding::new("alt-shift-i", crate::inspect::InspectCurrentFile, ws),
        KeyBinding::new("cmd-alt-shift-i", crate::inspect::RunInspectionByName, ws),
        KeyBinding::new("alt-enter", crate::inspect::InspectionQuickFixes, Some("InspectionResults")),
        KeyBinding::new("cmd-q", Quit, ws),
        // toolwindow.project, find, commit, run, debug, problems, git, terminal
        KeyBinding::new("cmd-1", ViewProject, ws),
        KeyBinding::new("cmd-3", ViewFind, ws),
        KeyBinding::new("cmd-0", ViewCommit, ws),
        KeyBinding::new("cmd-4", ViewRun, ws),
        KeyBinding::new("cmd-5", ViewDebug, ws),
        KeyBinding::new("cmd-6", ViewProblems, ws),
        KeyBinding::new("cmd-7", ViewStructure, ws),
        KeyBinding::new("cmd-2", ViewBookmarks, ws),
        KeyBinding::new("f3", crate::bookmarks::ToggleBookmark, ws),
        KeyBinding::new("cmd-f3", crate::bookmarks::ShowBookmarks, ws),
        KeyBinding::new("alt-f3", crate::bookmarks::ToggleBookmarkWithMnemonic, ws),
        KeyBinding::new("alt-enter", crate::problems::ShowQuickFixes, Some("ProblemsPanel")),
        KeyBinding::new("enter", crate::bookmarks::OpenBookmark, Some("BookmarksPanel")),
        KeyBinding::new("f2", crate::bookmarks::RenameBookmark, Some("BookmarksPanel")),
        KeyBinding::new("delete", crate::bookmarks::DeleteBookmark, Some("BookmarksPanel")),
        KeyBinding::new("backspace", crate::bookmarks::DeleteBookmark, Some("BookmarksPanel")),
        KeyBinding::new("ctrl-h", crate::hierarchy::TypeHierarchy, ws),
        KeyBinding::new("ctrl-alt-h", crate::hierarchy::CallHierarchy, ws),
        KeyBinding::new("ctrl-shift-0", crate::bookmarks::ToggleMnemonic0, ws),
        KeyBinding::new("ctrl-0", crate::bookmarks::GotoMnemonic0, ws),
        KeyBinding::new("ctrl-shift-1", crate::bookmarks::ToggleMnemonic1, ws),
        KeyBinding::new("ctrl-1", crate::bookmarks::GotoMnemonic1, ws),
        KeyBinding::new("ctrl-shift-2", crate::bookmarks::ToggleMnemonic2, ws),
        KeyBinding::new("ctrl-2", crate::bookmarks::GotoMnemonic2, ws),
        KeyBinding::new("ctrl-shift-3", crate::bookmarks::ToggleMnemonic3, ws),
        KeyBinding::new("ctrl-3", crate::bookmarks::GotoMnemonic3, ws),
        KeyBinding::new("ctrl-shift-4", crate::bookmarks::ToggleMnemonic4, ws),
        KeyBinding::new("ctrl-4", crate::bookmarks::GotoMnemonic4, ws),
        KeyBinding::new("ctrl-shift-5", crate::bookmarks::ToggleMnemonic5, ws),
        KeyBinding::new("ctrl-5", crate::bookmarks::GotoMnemonic5, ws),
        KeyBinding::new("ctrl-shift-6", crate::bookmarks::ToggleMnemonic6, ws),
        KeyBinding::new("ctrl-6", crate::bookmarks::GotoMnemonic6, ws),
        KeyBinding::new("ctrl-shift-7", crate::bookmarks::ToggleMnemonic7, ws),
        KeyBinding::new("ctrl-7", crate::bookmarks::GotoMnemonic7, ws),
        KeyBinding::new("ctrl-shift-8", crate::bookmarks::ToggleMnemonic8, ws),
        KeyBinding::new("ctrl-8", crate::bookmarks::GotoMnemonic8, ws),
        KeyBinding::new("ctrl-shift-9", crate::bookmarks::ToggleMnemonic9, ws),
        KeyBinding::new("ctrl-9", crate::bookmarks::GotoMnemonic9, ws),
        KeyBinding::new("cmd-9", ViewGit, ws),
        KeyBinding::new("alt-f12", ViewTerminal, ws),
        // run.run, run.debug, run.stop; a terminal keeps ctrl-r and ctrl-d for the shell
        KeyBinding::new("ctrl-r", RunSelected, ws),
        KeyBinding::new("ctrl-d", StartDebug, ws),
        KeyBinding::new("ctrl-r", NoAction, Some("Terminal")),
        KeyBinding::new("ctrl-d", NoAction, Some("Terminal")),
        KeyBinding::new("cmd-f", crate::term::Find, Some("Terminal")),
        KeyBinding::new("cmd-t", crate::term::NewTab, Some("Terminal")),
        KeyBinding::new("escape", QuickClose, Some("FindBar")),
        KeyBinding::new("cmd-f2", StopSelected, ws),
        KeyBinding::new("cmd-f9", BuildProject, ws),
        KeyBinding::new("cmd-f2", StopDebug, ws),
        // debug.toggleBreakpoint, stepOver, stepInto, stepOut, resume, runToCursor
        KeyBinding::new("cmd-f8", ToggleBreakpoint, ws),
        KeyBinding::new("f8", StepOver, ws),
        KeyBinding::new("f7", StepInto, ws),
        KeyBinding::new("shift-f8", StepOut, ws),
        KeyBinding::new("f9", Resume, ws),
        KeyBinding::new("alt-f9", RunToCursor, ws),
        KeyBinding::new("cmd-r", RerunDebug, Some("DebugPanel")),
        KeyBinding::new("cmd-alt-r", Resume, ws),
        KeyBinding::new("cmd-shift-f8", ViewBreakpoints, ws),
        KeyBinding::new("alt-f10", ShowExecutionPoint, ws),
        KeyBinding::new("alt-f8", EvaluateDialog, ws),
        // vcs.update, vcs.push, vcs.commit
        KeyBinding::new("cmd-t", GitPull, ws),
        KeyBinding::new("cmd-shift-k", GitPush, ws),
        KeyBinding::new("cmd-k", GitCommit, ws),
        KeyBinding::new("cmd-alt-k", GitCommitAndPush, ws),
        KeyBinding::new("ctrl-alt-shift-down", crate::difftab::NextChange, Some("DiffTab")),
        KeyBinding::new("ctrl-alt-shift-up", crate::difftab::PreviousChange, Some("DiffTab")),
        KeyBinding::new("ctrl-alt-m", crate::git::ToggleAmend, Some("CommitPanel")),
        KeyBinding::new("ctrl-m", crate::git::ShowHistory, Some("CommitPanel")),
        // project view: project.rename, project.open, project.delete
        KeyBinding::new("enter", tree::Open, Some("Tree")),
        KeyBinding::new("f4", tree::Open, Some("Tree")),
        KeyBinding::new("cmd-down", tree::Open, Some("Tree")),
        KeyBinding::new("shift-f6", tree::Rename, Some("Tree")),
        KeyBinding::new("f6", tree::MoveTo, Some("Tree")),
        KeyBinding::new("f5", tree::CopyTo, Some("Tree")),
        KeyBinding::new("cmd-backspace", tree::Delete, Some("Tree")),
        KeyBinding::new("delete", tree::Delete, Some("Tree")),
        KeyBinding::new("backspace", tree::Delete, Some("Tree")),
        KeyBinding::new("up", tree::Up, Some("Tree")),
        KeyBinding::new("down", tree::Down, Some("Tree")),
        KeyBinding::new("left", tree::Left, Some("Tree")),
        KeyBinding::new("right", tree::Right, Some("Tree")),
        KeyBinding::new("home", tree::Home, Some("Tree")),
        KeyBinding::new("end", tree::End, Some("Tree")),
        KeyBinding::new("pageup", tree::PageUp, Some("Tree")),
        KeyBinding::new("pagedown", tree::PageDown, Some("Tree")),
        KeyBinding::new("shift-up", tree::ExtendUp, Some("Tree")),
        KeyBinding::new("shift-down", tree::ExtendDown, Some("Tree")),
        KeyBinding::new("ctrl-enter", tree::NewPopup, Some("Tree")),
        KeyBinding::new("cmd--", tree::CollapseAll, Some("Tree")),
        KeyBinding::new("cmd--", crate::testtree::CollapseAll, Some("TestTree")),
        KeyBinding::new("cmd-=", crate::testtree::ExpandAll, Some("TestTree")),
        KeyBinding::new("cmd-=", tree::ExpandSelected, Some("Tree")),
        KeyBinding::new("escape", tree::Cancel, Some("Tree")),
        // lists of the quick open and the search results
        KeyBinding::new("up", QuickUp, Some("QuickOpen > Input")),
        KeyBinding::new("down", QuickDown, Some("QuickOpen > Input")),
        KeyBinding::new("left", QuickLeft, Some("QuickOpen > Input")),
        KeyBinding::new("right", QuickRight, Some("QuickOpen > Input")),
        KeyBinding::new("escape", QuickClose, Some("QuickOpen > Input")),
        KeyBinding::new("up", ResultUp, Some("SearchResults")),
        KeyBinding::new("down", ResultDown, Some("SearchResults")),
        KeyBinding::new("enter", ResultOpen, Some("SearchResults")),
    ]);
    // the shell and its programs own these
    for key in [
        "ctrl-h",
        "ctrl-alt-h",
        "f3",
        "alt-f3",
        "ctrl-0",
        "ctrl-1",
        "ctrl-2",
        "ctrl-3",
        "ctrl-4",
        "ctrl-5",
        "ctrl-6",
        "ctrl-7",
        "ctrl-8",
        "ctrl-9",
        "ctrl-shift-0",
        "ctrl-shift-1",
        "ctrl-shift-2",
        "ctrl-shift-3",
        "ctrl-shift-4",
        "ctrl-shift-5",
        "ctrl-shift-6",
        "ctrl-shift-7",
        "ctrl-shift-8",
        "ctrl-shift-9",
    ] {
        cx.bind_keys([KeyBinding::new(key, NoAction, Some("Terminal"))]);
    }
}
