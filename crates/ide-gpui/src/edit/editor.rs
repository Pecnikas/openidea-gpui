//! Editor tabs. One tab is one backend document; [`DocSync`] keeps its text and the editor's in step.

mod delimited;

use crate::app::recovery::{self, BUSY, Found, QUIET, Recovery};
use crate::app::serial::Serial;
use crate::backend::{Backend, BackendEvent};
use crate::code::edits::CarriedEdits;
use crate::code::hints::{self, Hints, Only};
use crate::code::lsp::{
    self, ApplyQuickFix, ConvertJavaToKotlin, Diag, ExpandMacroRecursively, FindReferences, FormatDocument,
    GenerateCode, GotoImplementation, GotoRelated, GotoSuperMethod, GotoTypeDeclaration, Intel, IntelEvent,
    NextProblem, ParameterInfo, PrevProblem, Provider, QuickDocumentation, RefactorConstant, RefactorField,
    RefactorInline, RefactorInterface, RefactorMethod, RefactorMove, RefactorParameter, RefactorPullUp,
    RefactorPushDown, RefactorSafeDelete, RefactorSignature, RefactorSuperclass, RefactorThis, RefactorTypeAlias,
    RefactorVariable, RenameSymbol, ShowUsages,
};
use crate::debugger::breakpoints::{Breakpoints, RowEdit};
use crate::debugger::debug;
use crate::edit::paint::deco_ui;
use crate::edit::paint::decor::{self, Decor};
use crate::edit::paint::lens::{self, Lens};
use crate::navigate::everywhere::SearchEverywhere;
use crate::navigate::nav::{Edits, History, Place, Visit, Visits};
use crate::navigate::quick::OpenFile;
use crate::shell::groups::{Dir, Node};
use crate::shell::workspace::Services;
use crate::ui::ctxpop::{self, Row};
use crate::ui::icons;
use crate::ui::prompt::{Choice, Level, Overlay, Prompt};
use crate::ui::theme::{self, metrics};
use crate::vcs::difftab::DiffTab;
use gpui_kit::EntityInputHandler as _;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{
    CodeActionItem, Editor, EditorState, GoToDefinition, GutterColumn, IndentInline, InlayHint, InputEditsEvent,
    InputEvent, InputHitArea, OutdentInline, Position, RopeExt as _, TabSize, ToggleCodeActions, is_quick_fix,
    order_code_actions,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DocId, FileEdit, IdeEvent, Pos, Severity, WorkspaceEdit};
use ide_edit::docsync::{DocSync, Replace, Request};
use ide_edit::snippet::{self, Session};
use ide_host::ops;
use ide_workspace::DocumentInfo;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

mod area;
mod fixes;
mod format;
mod gutter;
mod rename;
mod saving;
mod symbols;
mod sync;
mod templates;
mod view;
mod waiting;

pub use area::{AreaEvent, EditorArea, ExtraTab, TabMark, ViewTab};
use format::{TypedFormat, same_prefix, touch};
pub use format::{apply_format, formatted_lines, formatted_message};
pub(crate) use format::{apply_text_edits, shift_through};
use saving::save_cleaning;
pub(crate) use saving::{SaveStep, is_script_language, organize_imports_action, save_step};
pub use waiting::HostText;

/// Pause in typing after which a Rust file is saved for the external linter (Run external linter on the fly).
const IDLE_SAVE: Duration = Duration::from_millis(1000);

pub enum DocEvent {
    /// The text changed: lists of places in the file follow.
    TextMoved(crate::navigate::search::TextMove),
    /// The diff of the file, from a line of it.
    ShowDiff(PathBuf, u32),
    /// The sources of a library class were found: open them at `Pos` and close the class tab (`from`).
    OpenSources {
        from: PathBuf,
        to: PathBuf,
        at: Pos,
    },
    /// Stage the change at these lines (first, count) of the file.
    StageHunk(PathBuf, u32, u32),
    /// Commit only this change.
    CommitHunk(Box<crate::vcs::git::ShownHunk>),
    Run(Box<ide_run::RunConfig>),
    Debug(Box<ide_run::RunConfig>),
    /// Run with Coverage.
    Coverage(Box<ide_run::RunConfig>),
    /// Run with Profiler.
    Profile(Box<ide_run::RunConfig>),
    /// The play icon of the request on this line of an `.http` file.
    HttpRequest(u32),
    /// Run a command of a Markdown file.
    Command(crate::lang::markup::mdcommands::Launch),
    /// The gutter icon of a request mapping was clicked.
    Endpoint(Box<ide_host::ops::routes::Endpoint>),
    /// Generate Request in HTTP Client on this URL.
    UrlRequest(String),
    /// Find Usages of the file itself: Show component usages.
    FileUsages,
    Saved,
    SaveFailed(String),
    /// An automatic save left the file alone: it changed on disk after this text was edited.
    SaveRefused,
    /// The text was written to this other file (Save As of a recovered file that no longer exists): open it there.
    SavedAs(PathBuf),
    /// The Java file of this view became this Kotlin file: open it in place of the view.
    Converted(PathBuf),
    Refactoring {
        id: u32,
        redo: bool,
        file_move: bool,
    },
    /// The host accepted an edit of this view: the other views of the document take it over.
    Acked {
        base_version: u32,
        version: u32,
        changes: ide_core::ChangeSet,
    },
}

impl EventEmitter<DocEvent> for DocView {}

/// The banner of a library class: where it comes from, and Download / Choose Sources.
#[derive(Clone, Default, Debug)]
pub struct Library {
    pub description: Option<String>,
    pub choose: bool,
    pub download: bool,
    pub busy: Option<ide_core::RequestId>,
    pub message: Option<&'static str>,
}

impl Library {
    /// The links of the banner: Cancel while a download runs, else Download and Choose.
    pub fn links(&self) -> Vec<&'static str> {
        if self.busy.is_some() {
            return vec!["Cancel"];
        }
        [(self.download, "Download Sources"), (self.choose, "Choose Sources\u{2026}")]
            .into_iter()
            .filter_map(|(on, label)| on.then_some(label))
            .collect()
    }
}

/// How breakpoints and bookmarks follow edits that come from the host.
enum Replaced {
    /// Another view of the document moved them already.
    Moved,
    /// A reload or refactoring of this text.
    Text(String),
}

/// What a second view tells its owner about edits the host has not taken.
#[derive(Clone, Copy, Default, PartialEq)]
enum Unsent {
    #[default]
    No,
    Sending,
    Failed,
}

/// The last refactoring that changed this file, while the text is still what it left.
#[derive(Clone, Copy)]
struct Refactor {
    id: u32,
    hash: u64,
    undone: bool,
    /// A file move of the Project tree (a rename that updated imports); it is undone, not redone.
    file_move: bool,
    /// The refactoring changed this editor's text: only then it left a history step to skip when the host undoes it.
    touched: bool,
    stage: Stage,
}

/// Whether the host has changed every file of a refactoring. It says so after the editor shows the change of its own.
#[derive(Clone, Copy, PartialEq)]
enum Stage {
    /// It has not changed this text yet.
    Announced,
    Running,
    /// Undo was pressed meanwhile: it is done for all files once they are written.
    UndoAsked,
    /// The user typed meanwhile: the next undo is an ordinary one.
    Typed,
    Done,
}

/// Scrolls the caret line to the middle when it is outside the visible rows or near their edge.
pub(crate) fn reveal_caret(state: &mut EditorState, cx: &mut Context<EditorState>) {
    let at = state.text().offset_to_position(state.selected_range().start);
    let row = state
        .display_map()
        .buffer_pos_to_display_pos(gpui_kit::component::input::BufferPoint::new(
            at.line as usize,
            at.character as usize,
        ))
        .row;
    if let (Some(rows), Some(line)) = (state.visible_row_range(), state.line_height())
        && (row < rows.start + 5 || row + 5 > rows.end)
    {
        state.set_scroll_y_f64(-(row.saturating_sub(rows.len() / 2) as f64) * f64::from(line), cx);
    }
}

/// The language servers that run tsserver for TypeScript and JavaScript files.
pub const TYPESCRIPT_SERVERS: [&str; 2] = ["vtsls", "typescript-language-server"];

/// The notice of a read-only file (its permissions, an external library, outside the project).
const READ_ONLY: &str = "The file is read-only.";

/// How much of the analysis an editor shows (Configure Current File Analysis…).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Highlighting {
    /// Plain text.
    None,
    /// Syntax and semantic colours without problems.
    Syntax,
    #[default]
    All,
}

impl Highlighting {
    pub const ALL: [Highlighting; 3] = [Self::None, Self::Syntax, Self::All];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Syntax => "Syntax",
            Self::All => "All Problems",
        }
    }
}

pub struct DocView {
    /// Whether it was on screen: a restored tab behind another one has not been.
    seen: bool,
    delimited: delimited::State,
    pub blame: Entity<crate::vcs::blame::Blame>,
    pub path: PathBuf,
    /// The project folder the area was opened on: gutter runs name their file relative to it.
    pub root: Option<PathBuf>,
    pub doc: DocId,
    pub state: Entity<EditorState>,
    pub language: String,
    pub encoding: String,
    pub has_bom: bool,
    pub line_ending: String,
    pub read_only: bool,
    /// Why the editor cannot be typed in, when the file is not simply read-only by choice.
    note: Option<&'static str>,
    /// A library class opened from a language server: its origin and what the banner offers.
    pub library: Option<Library>,
    /// A Python manifest: what its requirements check found (`requirements.rs`).
    pub requirements: Option<Entity<crate::lang::py::packages::requirements::Requirements>>,
    /// A Maven or Gradle build file: whether it changed since the last reload.
    load_changes: Option<Entity<crate::lang::jvm::build::loadchanges::LoadChanges>>,
    /// The window's queue of agent edits waiting for Keep or Undo, and the ones of this file.
    pub(crate) reviews: Entity<crate::ai::agent::changes::review::Queue>,
    pub review: crate::ai::agent::changes::review::Review,
    pub send: crate::ai::agent::prompt::sendto::Button,
    /// A Gemfile: its bundle's check and the locked versions (`bundler.rs`).
    pub bundle: Option<Entity<crate::lang::ruby::bundler::Bundle>>,
    /// A migration or a class of jOOQ's generator: how they differ (`jooq/stale.rs`).
    pub jooq_stale: Option<Entity<crate::lang::jvm::jooq::stale::Stale>>,
    /// The build file of a project that is not loaded (`unlinked.rs`).
    pub unlinked: Option<Entity<crate::project::unlinked::Unlinked>>,
    /// Counts edit events, so an answer to a question asked before an edit can tell the text moved.
    pub(crate) edits: u64,
    /// Where the caret was after the edits made here that the history has not taken yet, one per line.
    edited_at: Vec<Pos>,
    /// `edits` at the last save: a `go.mod` saved with edits since then may need `go mod tidy`.
    edits_at_save: u64,
    /// A `go.mod` was edited and saved since the last `go mod tidy`: its banner offers to run it.
    pub tidy_due: bool,
    /// The actions on save still to run before the file is written; `None` when no save is under way.
    save_steps: Option<Vec<SaveStep>>,
    /// The text the file was read with: Strip Trailing Spaces leaves the lines that are still as they were there.
    read_text: gpui_kit::component::input::Rope,
    /// The last save left spaces because a caret was on their line: Save cleans them although nothing is unsaved.
    spaces_left: bool,
    /// The other views of this document, whose carets a save must not disturb either.
    sibling_views: Vec<WeakEntity<DocView>>,
    /// `edits` when the last action on save was asked for: its answer is dropped if the text moved since.
    step_at: u64,
    pub(crate) pasted: Option<crate::code::importpaste::Pasted>,
    pub import_hint: crate::code::importhint::ImportHint,
    /// The conversion callback owns the transition from the Java tab to the Kotlin tab.
    pub(crate) converting_to_kotlin: bool,
    pub hier: Option<crate::code::refactor::pullup::Dialog>,
    pub sig: Option<crate::lang::jvm::java::javadlg::SignatureCard>,
    pub iface: Option<crate::lang::jvm::java::javadlg::InterfaceCard>,
    /// Move of a Python module's top-level elements (`pymove.rs`).
    pub moving: Option<crate::lang::py::pymove::MoveCard>,
    pub intro: Option<crate::lang::jvm::java::javadlg::IntroduceCard>,
    pub chooser: Option<crate::code::refactor::memberchooser::Chooser>,
    pub(crate) cpp: crate::lang::native::cppcode::State,
    pub(crate) fields: Option<crate::code::refactor::fieldchooser::FieldChooser>,
    /// The file changed (`Some(false)`) or vanished (`Some(true)`) on disk under unsaved edits.
    pub conflict: Option<bool>,
    /// Recovered unsaved text of a file that no longer exists on disk.
    pub gone: bool,
    sync: DocSync,
    /// The connection to the project's machine is gone: nothing is sent, the document may be another one there.
    offline: bool,
    /// The connection is back and the file is being opened again: a save waits for that.
    reopening: bool,
    pub(crate) provider: Option<Rc<Provider>>,
    /// Newer versions of the dependencies of a Gradle script or version catalog.
    pub updates: crate::project::depupdates::Updates,
    /// The check of the names a pydantic `field_validator` lists.
    pub pydantic: crate::lang::py::pydantic::Check,
    pub csharp_unused: crate::lang::dotnet::csharpunused::Check,
    pub httpjson: Option<Task<()>>,
    pub workflow_needs: Option<Task<()>>,
    pub ci_names: Option<Task<()>>,
    pub editorconfig: Option<Task<()>>,
    pub mdproblems: Option<Task<()>>,
    pub pomdup: crate::lang::jvm::build::pomdup::Check,
    pub pommodel: crate::lang::jvm::build::pommodel::Check,
    pub javainspect: crate::lang::jvm::java::javainspect::Check,
    pub configinspect: crate::code::analysis::configinspect::Check,
    pub axumroutes: crate::lang::rust::axumroutes::Check,
    pub koinmissing: crate::lang::jvm::kotlin::koinmissing::Check,
    pub kotlinnames: crate::lang::jvm::kotlin::kotlinnames::Seen,
    pub diesel: crate::lang::rust::diesel::Check,
    /// The checks of the Python inspections.
    pub pyinspect: crate::lang::py::pyinspect::Check,
    /// The checks of a Django template.
    pub django: crate::lang::py::django::Check,
    /// The check of the names of go-jet's columns.
    pub go_jet: crate::lang::go::gojet::AliasCheck,
    /// The check of the SQL in strings.
    pub sql: crate::database::sqlstrings::Check,
    pub cucumber: crate::testing::cucumber::Check,
    pub text_inspections: crate::code::analysis::textinspect::Check,
    pub spelling: crate::code::analysis::spelling::Check,
    /// The tab stops of the snippet just inserted, while the user walks them.
    pub(crate) snippet: Option<Session>,
    /// The `{{ end }}`s added to a Go template that are still as they were written.
    pub(crate) added_ends: Vec<crate::lang::go::goblocks::AddedEnd>,
    /// The one of the edit whose change event has not come yet.
    pub(crate) pending_end: Option<crate::lang::go::goblocks::AddedEnd>,
    /// The closing tags of markup the editor wrote, for whoever types them all the same.
    pub(crate) closing: crate::edit::typing::closetag::Written,
    /// Whether the completion list was open at the last frame: the kit closes it before the Escape key reaches us.
    list_open: bool,
    /// Edits of the snippet's mirrors still to come back through `on_edits`.
    mirrored: usize,
    /// The next edits come from the host, not from typing here.
    replaced: Option<Replaced>,
    /// The text as [`Self::on_edits`] left it: where the next edit starts.
    last_text: gpui_kit::component::input::Rope,
    hints: Hints,
    /// The newer-version check of a `Cargo.toml`.
    manifest: Option<crate::lang::rust::packages::manifest::Check>,
    pub(crate) diags: Vec<Diag>,
    /// The widget's counts of `diags`, set when they are replaced.
    pub(crate) inspections: [usize; 4],
    highlighting: Highlighting,
    /// The file was opened without a highlighter (a large one): it stays without.
    plain: bool,
    /// Edited rows since each producer's last report. A newline change affects all rows below it.
    touched: HashMap<String, Vec<(usize, usize)>>,
    pub(crate) grown: Vec<Vec<crate::edit::actions::Sel>>,
    pub(crate) chord: ide_edit::carets::Chord,
    pub(crate) block: Option<ide_edit::carets::Block>,
    pub tab_size: usize,
    pub margin_column: u32,
    pub indent: crate::edit::indent::Indent,
    format_indent: crate::edit::indent::Indent,
    /// What the indent is worked out from besides the settings: the language's convention, the
    /// file's EditorConfig and the indent detected in its text when it opened.
    format_inputs: (
        Option<(usize, bool)>,
        Option<ide_workspace::editorconfig::EditorConfigProps>,
        Option<crate::edit::indent::Detected>,
    ),
    pub find: crate::edit::find::Find,
    refactor: Option<Refactor>,
    /// The file moves before the one in `refactor`, the latest last: once that one is undone, undo goes on with them.
    earlier_moves: Vec<Refactor>,
    /// The refactoring that the host undoes or redoes right now: its id, and whether it is a file move.
    host_undo: Option<(u32, bool)>,
    /// The file move of the Project tree that is updating the references in this file.
    file_move: Option<Stage>,
    /// F1 or ctrl-J asked for the hover: the diagnostic goes into it (the pointer gets the kit's popover instead).
    pub(crate) key_hover: bool,
    plain_tab: bool,
    away: u64,
    /// Where a Kotlin call that takes arguments was accepted: the caret goes inside the `()` the server inserts there.
    pub(crate) call_inside: Option<usize>,
    pub(crate) quick: crate::code::quickdoc::QuickDoc,
    pub(crate) token_panel: bool,
    /// Expand Macro Recursively's popup.
    pub macros: crate::lang::rust::macroexp::MacroPopup,
    pub(crate) rename: Option<crate::code::refactor::rename::Session>,
    pub(crate) rename_old: Option<(String, usize)>,
    pub(crate) rename_marks: gpui_kit::component::input::RangeDecorationCollection,
    /// The import block folds once, when the parser has found the folds.
    fold_open: bool,
    /// Method bodies fold once too, when the outline is there as well.
    fold_bodies: bool,
    pub decor: Decor,
    pub(crate) plugin_marks: crate::plugins::editor::decorations::Marks,
    pub(crate) tab_title: crate::plugins::editor::tabtitles::TabTitle,
    /// What the plugin's gutter icon under the pointer means: where the pointer came over it, its row and slot.
    pub(crate) marker_tip: Option<(Point<Pixels>, usize, usize, String)>,
    pub lens: Lens,
    jumped: bool,
    pub(crate) menu: Option<crate::shell::ctxmenu::Menu>,
    pub(crate) surround: Option<crate::edit::snippets::tplui::Surround>,
    /// What a smart key just typed, until the next key.
    pub(crate) added: Option<crate::edit::typing::smartkeys::Added>,
    /// What Find Next steps through after Find Usages in File.
    pub(crate) usages: Option<crate::edit::fileusages::Usages>,
    focus_pending: bool,
    /// First row to scroll to once the editor has been laid out (a restored session).
    pending_top: Option<usize>,
    /// A jump scrolled by the last layout, which a tool window opened since may have made too tall.
    reveal_pending: bool,
    pub(crate) overlay: Entity<Overlay>,
    pub(crate) intel: Entity<Intel>,
    breakpoints: Entity<Breakpoints>,
    /// The line of the breakpoint pressed in the gutter: released there it goes, on another line it moves.
    pressed_breakpoint: Option<u32>,
    pub(crate) bookmarks: Entity<crate::navigate::bookmarks::Bookmarks>,
    backend_dirty: bool,
    pub(crate) features: FontFeatures,
    /// Names this view's requests among those of the other views of the same document.
    client: u64,
    /// Set on a second view of a document: the view that owns recovery, saving and closing.
    owner: Option<WeakEntity<DocView>>,
    /// The preview below a list of usages: what the project lacks is said in the editor tabs only.
    pub(crate) in_preview: bool,
    /// Versions of patches that come from a sibling view; they stay out of the undo history.
    quiet: Vec<u32>,
    /// Set while this view has edits the host has not acknowledged; the owner reads it through `siblings`.
    unsent: Rc<Cell<Unsent>>,
    siblings: Vec<std::rc::Weak<Cell<Unsent>>>,
    save_wanted: bool,
    /// The wanted save is automatic: it does not overwrite a file that changed on disk.
    save_auto: bool,
    /// The wanted automatic save is the idle one: it skips the actions on save so the text stays as typed.
    save_idle: bool,
    /// Who waits for the host to have the text ([`DocView::host_has`]).
    waiting: Vec<waiting::Waiter>,
    /// Runs the idle save of a Rust file; a new edit or an explicit save drops it.
    idle_task: Option<Task<()>>,
    /// The next edit event is the editor's own (restored text): it does not start the pause.
    idle_skip: bool,
    /// The file changed on disk, and the host refused an idle save or the user kept this text: no more until an explicit
    /// save or a reload.
    idle_refused: bool,
    saving: bool,
    typed: Option<TypedFormat>,
    /// Saves started on this document (owner views only).
    saves: u32,
    reload_wanted: bool,
    /// Backend events that arrived while an input method was composing, in order.
    held: Vec<BackendEvent>,
    watching: Option<Task<()>>,
    pub(crate) backend: Backend,
    recovery: Recovery,
    /// Hash of the disk text the buffer is based on, when known.
    base: Option<u64>,
    /// Permission bits the file had on the project's machine when its text was read last.
    mode: Option<u32>,
    save_base: Option<u64>,
    rec_first: Option<Instant>,
    rec_last: Instant,
    rec_task: Option<Task<()>>,
    related_task: Option<Task<()>>,
    /// The user threw the unsaved text away: nothing is written until they type again.
    discarded: bool,
    _subscriptions: Vec<Subscription>,
}

/// The note above a big JSON Lines file, whose lines are checked at any size.
fn json_lines_note(too_large: bool) -> &'static str {
    const { assert!(ide_formats::jsonl::MAX_CHECKED == 100 << 20, "the note names the limit") };
    if too_large {
        "The file is too large: editing is disabled. Its records are checked up to 100 MB, other code insight is disabled."
    } else {
        "The file is large: its records are checked, other code insight is disabled."
    }
}

/// Sets the squiggles of `state` to `diags` (typos aside), ranges in its current text.
pub(crate) fn show_diags(state: &Entity<EditorState>, diags: Vec<lsp::Diag>, cx: &mut App) {
    state.update(cx, |state, cx| {
        let text = state.text().clone();
        let Some(set) = state.diagnostics_mut() else { return };
        set.reset(&text);
        for d in diags.into_iter().filter(|d| !d.typo) {
            let (start, end) = (text.offset_to_position(d.range.start), text.offset_to_position(d.range.end));
            let severity = match d.severity {
                Severity::Error => lsp_types::DiagnosticSeverity::ERROR,
                Severity::Warning => lsp_types::DiagnosticSeverity::WARNING,
                Severity::Info => lsp_types::DiagnosticSeverity::INFORMATION,
                Severity::Hint => lsp_types::DiagnosticSeverity::HINT,
            };
            set.push(lsp_types::Diagnostic {
                range: lsp_types::Range::new(start, end),
                severity: Some(severity),
                message: d.message,
                ..Default::default()
            });
        }
        cx.notify();
    });
}

/// What came of asking for a rename.
enum Renaming {
    /// The files changed, and what to add to that.
    Done(usize, Option<String>),
    Review(crate::code::refactor::renamepreview::Review),
    Refused(String),
}

impl DocView {
    /// The menu of a right-click, at the caret; at the top of the text when the caret is scrolled away.
    fn menu_at_caret(&mut self, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let caret = state.cursor();
        let rows = state.visible_row_range().unwrap_or_default();
        let first = state.row_bounds(rows.start).map(|b| b.bottom_left());
        let Some(at) = state.range_to_bounds(&(caret..caret)).map(|b| b.bottom_left()).or(first) else { return };
        self.state.update(cx, |state, cx| state.clear_hover_state(cx));
        self.menu = Some(crate::shell::ctxmenu::Menu::Text(at));
        cx.notify();
    }

    /// The `\u{2026}` chip of a folded block, in the colour of the current theme.
    fn fold_chip(state: &Entity<EditorState>, tints: &decor::FoldTints, cx: &mut App) {
        let (chip, tints) = (theme::palette(cx).fold_placeholder, tints.clone());
        state.update(cx, |state, cx| {
            state.set_fold_placeholder_renderer(
                Some(Rc::new(move |line| {
                    let chip = tints.borrow().get(&line).copied().unwrap_or(chip);
                    div().mx(px(4.)).px(px(4.)).rounded(px(4.)).bg(chip).child("\u{2026}").into_any_element()
                })),
                cx,
            );
        });
    }

    fn new(
        info: DocumentInfo,
        overlay: Entity<Overlay>,
        services: Services,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Services {
            backend,
            intel,
            breakpoints,
            bookmarks,
            debugger,
            recovery,
            requirements,
            load_changes,
            reviews,
        } = services;
        let plain = info.too_large || info.large;
        bookmarks.update(cx, |b, cx| b.settle_text(&info.path, || info.text.to_string(), cx));
        let language = info.language.0.clone();
        let language_id = language.clone();
        let settings = backend.effective();
        let grammar = crate::edit::paint::syntax::grammar_of(&backend.host, &language);
        crate::edit::indent::install_editing(&backend.host, &language, &grammar, cx);
        let state = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .line_number(true)
                .gutter_order(theme::GUTTER_ORDER)
                .folding(!plain)
                .searchable(false)
                .default_value(info.text.clone());
            if !plain {
                state = state.language(grammar);
                let own = crate::edit::paint::manifesthl::factory(&language, &info.path)
                    .or_else(|| crate::edit::paint::templatehl::factory_of(&language, &info.path));
                if let Some(factory) = own {
                    state.set_highlighter_factory(factory, cx);
                }
                if let Some(factory) = crate::edit::paint::paintedhl::factory(&language, &info.path) {
                    state.set_highlighter_factory(factory, cx);
                }
            }
            state
        });
        crate::shell::viewopts::reapply(&state, &info.path, plain, &settings, window, cx);
        crate::edit::paint::rainbow::set_look(crate::edit::paint::rainbow::Look::of(&settings), cx);
        let features = theme::code_features(settings.editor.ligatures);
        let known = crate::edit::indent::convention(&backend.host, &language);
        let detected = crate::edit::indent::detect(&info.text);
        let indent = crate::edit::indent::effective(&settings, &language, known, info.editorconfig.as_ref(), detected);
        let format_indent =
            crate::edit::indent::effective(&settings, &language, known, info.editorconfig.as_ref(), None);
        state.update(cx, |state, cx| {
            state.set_tab_size(TabSize { tab_size: indent.width(), hard_tabs: !indent.insert_spaces }, cx);
        });
        if info.read_only || info.too_large {
            state.update(cx, |state, cx| state.set_readonly(true, cx));
        }
        let python = language == "python";
        let mut hints = Hints::new();
        hints.cron = matches!(&*language, "java" | "kotlin");
        let provider = (!plain).then(|| {
            Provider::new(cx.weak_entity(), info.id, python, backend.clone(), intel.clone(), debugger.clone())
        });
        if let Some(provider) = &provider {
            let weak = cx.weak_entity();
            state.update(cx, |state, _| {
                provider.install(state);
                Hints::install(provider, hints.answer(), state);
                crate::lang::jvm::build::pomdup::Fix::install(weak.clone(), &info.path, state);
                if language == "properties" {
                    let fix = crate::code::analysis::configinspect::Fix { view: weak.clone() };
                    state.lsp_mut().code_action_providers.push(Rc::new(CarriedEdits(fix)));
                }
                if language == "rust" {
                    let fix = crate::lang::rust::axumroutes::Fix { view: weak.clone() };
                    state.lsp_mut().code_action_providers.push(Rc::new(CarriedEdits(fix)));
                }
                crate::lang::py::pyinspect::Fixes::install(weak.clone(), &info.path, state);
                crate::lang::py::django::Fixes::install(weak.clone(), &language, state);
                crate::testing::cucumber::Fix::install(weak.clone(), &info.path, state);
                if crate::project::depupdates::applies(&info.path) {
                    crate::project::depupdates::Fix::install(weak, state);
                }
            });
        }
        let requirements = (provider.is_some() && crate::lang::py::packages::requirements::is_manifest(&info.path))
            .then_some(requirements);
        if let Some(r) = &requirements {
            let fixes = crate::lang::py::packages::requirements::Fixes {
                requirements: r.clone(),
                path: info.path.to_path_buf(),
                view: cx.weak_entity(),
            };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(fixes)));
        }
        if provider.is_some() && crate::lang::py::pyintent::applies(&info.path) {
            let intentions = crate::lang::py::pyintent::Intentions {
                backend: backend.clone(),
                intel: intel.clone(),
                path: info.path.to_path_buf(),
                view: cx.weak_entity(),
            };
            // Ahead of the servers' actions, as PyCharm lists Create function before a suppression comment.
            state.update(cx, |state, _| {
                state.lsp_mut().code_action_providers.insert(0, Rc::new(CarriedEdits(intentions)))
            });
        }
        if provider.is_some() && crate::lang::py::pyintent::applies(&info.path) {
            let fixes = crate::lang::py::packages::pyinstall::Fixes {
                backend: backend.clone(),
                intel: intel.clone(),
                path: info.path.to_path_buf(),
                view: cx.weak_entity(),
            };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.insert(0, Rc::new(fixes)));
        }
        if provider.is_some() && crate::lang::jvm::java::javaintent::applies(&info.path) {
            let strings =
                crate::lang::jvm::java::javaintent::Strings { backend: backend.clone(), view: cx.weak_entity() };
            let fixes = crate::lang::jvm::java::javainspect::Fix { backend: backend.clone(), view: cx.weak_entity() };
            state.update(cx, |state, _| {
                state.lsp_mut().code_action_providers.push(Rc::new(strings));
                state.lsp_mut().code_action_providers.push(Rc::new(CarriedEdits(fixes)));
            });
            for producer in crate::lang::jvm::java::javainspect::PRODUCERS {
                crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
        }
        if language == "rust" {
            for producer in [
                crate::lang::rust::axumroutes::PRODUCER,
                crate::lang::rust::diesel::SCHEMA,
                crate::lang::rust::diesel::MODEL,
                crate::lang::rust::diesel::ROWS,
            ] {
                crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
        }
        if language == "kotlin" {
            let producer = crate::lang::jvm::kotlin::koinmissing::PRODUCER;
            crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
        }
        if let Some(producer) = crate::code::analysis::configinspect::producer(&language) {
            crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
        }
        if provider.is_some() && !info.read_only && crate::lang::web::cssintent::applies(&language) {
            let intentions = crate::lang::web::cssintent::Intentions { language: language.to_string() };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(CarriedEdits(intentions))));
        }
        if let Some(provider) =
            provider.clone().filter(|_| !info.read_only && crate::lang::json::schemafix::applies(&language))
        {
            let fixes = crate::lang::json::schemafix::Fixes {
                provider,
                intel: intel.clone(),
                path: info.path.to_path_buf(),
                language: language.to_string(),
                view: cx.weak_entity(),
            };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(fixes)));
        }
        if provider.is_some() && !info.read_only && language == "http" {
            let separate = crate::http::httpintent::Separate { indent: indent.unit() };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(CarriedEdits(separate))));
        }
        if provider.is_some() && crate::http::httpintent::has_urls(&language) {
            let request = crate::http::httpintent::UrlRequest {
                backend: backend.clone(),
                view: cx.weak_entity(),
                language: language.clone(),
            };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(request)));
        }
        if provider.is_some() && language == "php" {
            let intentions = crate::lang::php::phpintent::Intentions { backend: backend.clone() };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(CarriedEdits(intentions))));
        }
        if provider.is_some() && crate::infra::services::image::PullIntention::applies(&info.path) {
            let pull = crate::infra::services::image::PullIntention { path: info.path.to_path_buf() };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(pull)));
        }
        if let Some(provider) =
            provider.as_ref().filter(|_| crate::code::analysis::intentions::supported(&backend, &language))
        {
            let intentions = crate::code::analysis::intentions::Intentions {
                backend: backend.clone(),
                language: language.to_string(),
                provider: provider.clone(),
                view: cx.weak_entity(),
            };
            state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(intentions)));
        }
        if let Some(provider) =
            provider.as_ref().filter(|_| crate::lang::rust::packages::manifest::is_manifest(&info.path))
        {
            provider.cargo_manifest.set(!info.read_only);
            if !info.read_only {
                let toggle = crate::lang::rust::packages::cargofeatures::Toggle { view: cx.weak_entity() };
                let specification = crate::code::analysis::intentions::Intentions {
                    backend: backend.clone(),
                    language: crate::code::analysis::langactions::CARGO.to_owned(),
                    provider: provider.clone(),
                    view: cx.weak_entity(),
                };
                state.update(cx, |state, _| {
                    let providers = &mut state.lsp_mut().code_action_providers;
                    providers.push(Rc::new(toggle));
                    providers.push(Rc::new(specification));
                });
            }
        }
        if let Some(provider) = provider.as_ref().filter(|_| ide_buildfiles::pomcomplete::is_pom(&info.path)) {
            provider.pom.set(!info.read_only);
        }
        if let Some(provider) = &provider {
            provider.rust.set(language == "rust" && !info.read_only);
        }
        let manifest =
            (provider.is_some() && !info.read_only && crate::lang::rust::packages::manifest::is_manifest(&info.path))
                .then(|| {
                    crate::lang::py::pydantic::track(
                        info.path.to_path_buf(),
                        crate::lang::rust::packages::manifest::PRODUCER,
                        intel.clone(),
                        cx,
                    );
                    crate::lang::rust::packages::manifest::Check::default()
                });
        if provider.is_some() && crate::lang::py::pydantic::applies(&info.path) {
            crate::lang::py::pydantic::track(
                info.path.to_path_buf(),
                crate::lang::py::pydantic::PRODUCER,
                intel.clone(),
                cx,
            );
        }
        if provider.is_some() && crate::lang::dotnet::csharpunused::applies(&info.path) {
            crate::lang::py::pydantic::track(
                info.path.to_path_buf(),
                crate::lang::dotnet::csharpunused::PRODUCER,
                intel.clone(),
                cx,
            );
        }
        if crate::lang::config::editorconfig::applies(&info.path) {
            for producer in crate::lang::config::editorconfig::PRODUCERS {
                crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
            if provider.is_some() && !info.read_only {
                let fixes = crate::lang::config::editorconfig::Fixes { backend: backend.clone() };
                state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(CarriedEdits(fixes))));
            }
        }
        if info.language.as_str() == "markdown" {
            for producer in crate::lang::markup::mdproblems::PRODUCERS {
                crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
            if !info.read_only {
                let fixes = crate::lang::markup::mdproblems::Fixes { backend: backend.clone() };
                state.update(cx, |state, _| state.lsp_mut().code_action_providers.push(Rc::new(CarriedEdits(fixes))));
            }
        }
        if crate::http::httpjson::applies(&info.path) {
            crate::lang::py::pydantic::track(
                info.path.to_path_buf(),
                crate::http::httpjson::PRODUCER,
                intel.clone(),
                cx,
            );
        }
        if crate::lang::config::workflowneeds::applies(&info.path) {
            for producer in [crate::lang::config::workflowneeds::UNDEFINED, crate::lang::config::workflowneeds::CYCLIC]
            {
                crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
        }
        if crate::lang::config::cinames::applies(&info.path) {
            for producer in crate::lang::config::cinames::PRODUCERS {
                crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
            if provider.is_some() && !info.read_only {
                let fixes =
                    crate::lang::config::cinames::Fixes { backend: backend.clone(), path: info.path.to_path_buf() };
                // Ahead of the intentions of YAML: what is wrong is fixed first.
                state.update(cx, |state, _| {
                    state.lsp_mut().code_action_providers.insert(0, Rc::new(CarriedEdits(fixes)))
                });
            }
        }
        if crate::lang::jvm::build::pomdup::is_xml(&info.path) {
            for producer in std::iter::once(crate::lang::jvm::build::pomdup::PRODUCER)
                .chain(crate::lang::jvm::build::pommodel::PRODUCERS)
            {
                crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
        }
        if crate::lang::py::pyinspect::applies(&info.path) {
            for producer in crate::lang::py::pyinspect::producers() {
                crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
        }
        if crate::lang::py::django::applies(&language) {
            for producer in crate::lang::py::django::PRODUCERS {
                crate::lang::py::pydantic::track(info.path.to_path_buf(), producer, intel.clone(), cx);
            }
        }
        if language == "go" {
            crate::lang::py::pydantic::track(
                info.path.to_path_buf(),
                crate::lang::go::gojet::ALIASES,
                intel.clone(),
                cx,
            );
        }
        if crate::database::sqlstrings::applies(&language) {
            crate::lang::py::pydantic::track(
                info.path.to_path_buf(),
                crate::database::sqlstrings::PRODUCER,
                intel.clone(),
                cx,
            );
        }
        if crate::testing::cucumber::is_feature(&info.path) {
            crate::lang::py::pydantic::track(
                info.path.to_path_buf(),
                crate::testing::cucumber::PRODUCER,
                intel.clone(),
                cx,
            );
        }
        if provider.is_some() && !info.read_only {
            crate::code::analysis::textinspect::install(&backend, &language, &info.path, &intel, &state, cx);
            crate::code::analysis::spelling::install(&state, cx);
        }
        let find = crate::edit::find::Find::new(&state, window, cx);
        let rename_marks = crate::code::refactor::rename::new_marks(&state, cx);
        let path = info.path.to_path_buf();
        let mut decor = state.update(cx, Decor::new);
        Self::fold_chip(&state, &decor.fold_tints, cx);
        decor.look = crate::edit::paint::rainbow::Look::of(&settings);
        let agent_button = settings.editor.appearance.agent_selection_button;
        let plugin_marks = state.update(cx, crate::plugins::editor::decorations::Marks::new);
        let lens = Lens::default();
        let review = crate::ai::agent::changes::review::Review::default();
        state.update(cx, |state, cx| lens.install(state, review.shown.clone(), cx));
        state.update(cx, |state, cx| {
            debug::install_gutter(
                state,
                path,
                breakpoints.clone(),
                bookmarks.clone(),
                debugger.clone(),
                decor.marks.clone(),
                &language,
                cx,
            )
        });
        let events = backend.events.clone();
        let bundle = crate::lang::ruby::bundler::is_gemfile(&info.path).then(|| {
            cx.new(|cx| crate::lang::ruby::bundler::Bundle::new(backend.clone(), info.path.to_path_buf(), cx))
        });
        let unlinked = crate::project::unlinked::applies(&info.path).then(|| {
            cx.new(|cx| crate::project::unlinked::Unlinked::new(backend.clone(), info.path.to_path_buf(), cx))
        });
        let jooq_stale = crate::lang::jvm::jooq::stale::applies(&info.path).then(|| {
            cx.new(|cx| crate::lang::jvm::jooq::stale::Stale::new(backend.clone(), info.path.to_path_buf(), cx))
        });
        let mut subscriptions = vec![
            cx.observe(&breakpoints, |this, _, cx| this.state.update(cx, |_, cx| cx.notify())),
            cx.observe(&bookmarks, |this, _, cx| this.state.update(cx, |_, cx| cx.notify())),
            cx.observe(&debugger, |this, _, cx| this.state.update(cx, |_, cx| cx.notify())),
            cx.subscribe_in(&intel, window, |this, _, event: &IntelEvent, window, cx| {
                if let IntelEvent::Diagnostics(path, source) = event
                    && *path == this.path
                {
                    if let Some(source) = source {
                        this.touched.remove(source);
                    }
                    this.refresh_diags(cx);
                }
                if matches!(event, IntelEvent::Ready) {
                    this.ask_again(window, cx);
                }
                if matches!(event, IntelEvent::Cucumber) {
                    crate::testing::cucumber::schedule(this, false, cx);
                }
            }),
            cx.subscribe_in(&state, window, |this, _, event: &InputEditsEvent, window, cx| {
                this.on_edits(event, window, cx)
            }),
            cx.subscribe_in(&state, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::Typed(text) = event
                    && let Some(ch) = match text.as_str() {
                        ";" => Some(';'),
                        "}" => Some('}'),
                        _ => None,
                    }
                {
                    this.format_typed(ch, window, cx);
                }
                if let InputEvent::Typed(text) = event {
                    crate::edit::typing::smartkeys::typed(this, text.as_str(), window, cx);
                }
                if matches!(event, InputEvent::Typed(text) if text.as_str() == "/") {
                    this.document_typed(window, cx);
                }
                if matches!(event, InputEvent::Typed(text) if text.as_str() == "#") {
                    this.hash_typed(window, cx);
                }
                if let (InputEvent::CompletionAccepted(data), Some(p)) = (event, &this.provider) {
                    let calls = p.accepted(data.as_ref().and_then(|d| d.as_u64()).map(|n| n as usize), cx);
                    this.call_inside = calls.then(|| this.state.read(cx).cursor());
                }
            }),
            cx.subscribe_in(&events, window, |this, _, event: &BackendEvent, window, cx| {
                this.on_backend(event, window, cx)
            }),
            cx.observe(&state, |this, _, cx| {
                this.drop_stale_typed(cx);
                cx.notify()
            }),
            cx.observe_global::<gpui_kit::component::Theme>(|this, cx| {
                Self::fold_chip(&this.state, &this.decor.fold_tints, cx);
                this.plugin_marks.paint(cx);
                this.show_plugin_messages(cx);
                crate::ai::agent::changes::review::hunks::recolour(this, cx);
            }),
            crate::plugins::editor::decorations::observe(cx, |this, cx| this.load_plugin_marks(cx)),
            crate::plugins::editor::decorations::observe_notices(cx),
        ];
        let load_changes = crate::lang::jvm::build::loadchanges::applies(&info.path).then_some(load_changes);
        if let Some(l) = &load_changes {
            subscriptions.push(cx.observe(l, |_, _, cx| cx.notify()));
            subscriptions.push(cx.observe_self(|this, cx| {
                let path = this.is_dirty().then(|| this.path.clone());
                let (view, Some(changes)) = (cx.entity_id(), this.load_changes.clone()) else { return };
                changes.update(cx, |c, cx| c.set_unsaved(view, path.as_deref(), cx));
            }));
            let (view, changes) = (cx.entity_id(), l.clone());
            subscriptions.push(cx.on_release(move |_, cx| changes.update(cx, |c, cx| c.set_unsaved(view, None, cx))));
        }
        subscriptions
            .push(cx.observe(&reviews, |this, _, cx| crate::ai::agent::changes::review::hunks::refresh(this, cx)));
        if let Some(r) = &requirements {
            subscriptions.push(cx.subscribe(
                r,
                |this, _, _: &crate::lang::py::packages::requirements::RequirementsEvent, cx| {
                    this.check_requirements(cx)
                },
            ));
            subscriptions.push(cx.observe(r, |_, _, cx| cx.notify()));
        }
        let interpreters =
            intel.read(cx).interpreters.clone().filter(|_| crate::lang::py::pyintent::applies(&info.path));
        if let Some(python) = interpreters.and_then(|p| p.upgrade()) {
            subscriptions.push(cx.observe(&python, |_, _, cx| cx.notify()));
        }
        if let Some(u) = &unlinked {
            subscriptions.push(cx.observe(u, |_, _, cx| cx.notify()));
        }
        if let Some(s) = &jooq_stale {
            subscriptions.push(cx.observe(s, |_, _, cx| cx.notify()));
        }
        if let Some(b) = &bundle {
            subscriptions.push(cx.observe(b, |this, _, cx| this.show_locked_versions(cx)));
            subscriptions.push(cx.subscribe(b, |this, _, event: &crate::lang::ruby::bundler::BundleEvent, cx| {
                match event {
                    crate::lang::ruby::bundler::BundleEvent::Failed(text) => this.say(Level::Error, text.clone(), cx),
                }
            }));
        }
        let blame = cx.new(|cx| {
            crate::vcs::blame::Blame::new(info.path.to_path_buf(), info.id, state.clone(), backend.clone(), cx)
        });
        let last_text = state.read(cx).text().clone();
        let read_text = last_text.clone();
        let mut this = Self {
            fields: None,
            blame,
            plugin_marks,
            tab_title: Default::default(),
            marker_tip: None,
            seen: false,
            delimited: delimited::State::load(&info.path, &backend.dirs.data),
            path: info.path.to_path_buf(),
            root: None,
            doc: info.id,
            state,
            language,
            encoding: info.encoding,
            has_bom: info.has_bom,
            line_ending: info.line_ending.name().to_owned(),
            read_only: info.read_only || info.too_large,
            library: None,
            requirements,
            load_changes,
            reviews,
            review,
            send: crate::ai::agent::prompt::sendto::Button::new(agent_button),
            bundle,
            jooq_stale,
            unlinked,
            edits: 0,
            edited_at: Vec::new(),
            edits_at_save: 0,
            tidy_due: false,
            save_steps: None,
            read_text,
            spaces_left: false,
            sibling_views: Vec::new(),
            step_at: 0,
            pasted: None,
            import_hint: Default::default(),
            converting_to_kotlin: false,
            hier: None,
            cpp: Default::default(),
            sig: None,
            intro: None,
            iface: None,
            moving: None,
            chooser: None,
            note: if info.language.as_str() == "jsonl" && (info.too_large || info.large) {
                Some(json_lines_note(info.too_large))
            } else if info.too_large {
                Some("The file is too large: editing and code insight are disabled.")
            } else if info.read_only {
                Some(if info.text.is_empty() {
                    "This file appears to be binary and is shown read-only."
                } else {
                    READ_ONLY
                })
            } else if info.large {
                Some("The file is large: code insight is disabled.")
            } else {
                None
            },
            conflict: None,
            gone: false,
            sync: DocSync::new(&info.text, info.version),
            provider,
            updates: Default::default(),
            pydantic: Default::default(),
            csharp_unused: Default::default(),
            httpjson: None,
            workflow_needs: None,
            ci_names: None,
            editorconfig: None,
            mdproblems: None,
            pomdup: Default::default(),
            pommodel: Default::default(),
            javainspect: Default::default(),
            configinspect: Default::default(),
            axumroutes: Default::default(),
            koinmissing: Default::default(),
            kotlinnames: Default::default(),
            diesel: Default::default(),
            pyinspect: Default::default(),
            django: Default::default(),
            sql: Default::default(),
            go_jet: Default::default(),
            cucumber: Default::default(),
            text_inspections: Default::default(),
            spelling: Default::default(),
            snippet: None,
            added_ends: Vec::new(),
            pending_end: None,
            closing: Default::default(),
            list_open: false,
            mirrored: 0,
            replaced: None,
            last_text,
            hints,
            manifest,
            diags: Vec::new(),
            inspections: [0; 4],
            highlighting: Highlighting::All,
            plain: false,
            touched: HashMap::new(),
            grown: Vec::new(),
            chord: Default::default(),
            block: None,
            tab_size: indent.tab_size,
            margin_column: Backend::hard_wrap_of(&settings, &language_id),
            indent,
            format_indent,
            format_inputs: (known, info.editorconfig.clone(), detected),
            find,
            refactor: None,
            earlier_moves: Vec::new(),
            host_undo: None,
            file_move: None,
            key_hover: false,
            plain_tab: false,
            away: 0,
            call_inside: None,
            quick: Default::default(),
            token_panel: false,
            macros: Default::default(),
            rename: None,
            rename_old: None,
            rename_marks,
            fold_open: !plain,
            fold_bodies: !plain,
            decor,
            lens,
            jumped: false,
            menu: None,
            surround: None,
            added: None,
            usages: None,
            focus_pending: true,
            pending_top: None,
            reveal_pending: false,
            overlay,
            intel,
            breakpoints: breakpoints.clone(),
            pressed_breakpoint: None,
            bookmarks: bookmarks.clone(),
            backend_dirty: info.dirty,
            features,
            client: cx.entity_id().as_u64(),
            owner: None,
            in_preview: false,
            quiet: Vec::new(),
            unsent: Rc::default(),
            offline: false,
            reopening: false,
            siblings: Vec::new(),
            save_wanted: false,
            save_auto: false,
            save_idle: false,
            waiting: Vec::new(),
            idle_task: None,
            idle_skip: false,
            idle_refused: false,
            saving: false,
            typed: None,
            saves: 0,
            reload_wanted: false,
            held: Vec::new(),
            watching: None,
            backend,
            recovery,
            base: (!info.dirty).then(|| recovery::hash(&info.text)),
            mode: info.mode,
            save_base: None,
            rec_first: None,
            rec_last: Instant::now(),
            rec_task: None,
            related_task: None,
            discarded: false,
            _subscriptions: subscriptions,
        };
        this.refresh_diags(cx);
        this.load_plugin_marks(cx);
        decor::open(&mut this, cx);
        crate::ai::agent::changes::review::hunks::refresh(&mut this, cx);
        crate::project::depupdates::schedule(&mut this, true, cx);
        crate::lang::py::pydantic::schedule(&mut this, true, cx);
        crate::lang::dotnet::csharpunused::schedule(&mut this, cx);
        crate::http::httpjson::schedule(&mut this, true, cx);
        crate::lang::config::workflowneeds::schedule(&mut this, true, cx);
        crate::lang::config::cinames::schedule(&mut this, true, cx);
        crate::lang::config::editorconfig::schedule(&mut this, true, cx);
        crate::lang::markup::mdproblems::schedule(&mut this, true, cx);
        crate::lang::jvm::build::pomdup::schedule(&mut this, true, cx);
        crate::lang::jvm::java::javainspect::schedule(&mut this, true, cx);
        crate::code::analysis::configinspect::schedule(&mut this, true, cx);
        crate::lang::rust::axumroutes::schedule(&mut this, true, cx);
        crate::lang::jvm::kotlin::koinmissing::schedule(&mut this, true, cx);
        crate::lang::jvm::kotlin::kotlinnames::schedule(&mut this, true, window, cx);
        crate::lang::rust::diesel::schedule(&mut this, true, cx);
        crate::lang::py::pyinspect::schedule(&mut this, true, cx);
        crate::lang::py::django::schedule(&mut this, true, cx);
        crate::database::sqlstrings::schedule(&mut this, true, cx);
        crate::lang::go::gojet::schedule(&mut this, true, cx);
        crate::testing::cucumber::schedule(&mut this, true, cx);
        crate::code::analysis::textinspect::schedule(&mut this, true, cx);
        crate::code::analysis::spelling::schedule(&mut this, true, cx);
        this.ktlint_check(cx);
        this.check_requirements(cx);
        // The file may have its lost lines again since it was last open.
        this.move_marks(None, cx);
        this
    }

    /// A second view of the document `owner` holds: its own caret, selection and scroll, edits shared through the host.
    pub(crate) fn new_sibling(
        info: DocumentInfo,
        owner: &Entity<DocView>,
        overlay: Entity<Overlay>,
        services: Services,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self::new(info, overlay, services, window, cx);
        this.owner = Some(owner.downgrade());
        cx.observe(owner, |this, _, cx| this.drop_stale_typed(cx)).detach();
        this.focus_pending = false;
        this
    }

    /// An edit another view of the document got accepted: take it over without recording it in the undo history.
    pub(crate) fn sibling_patch(
        &mut self,
        base_version: u32,
        version: u32,
        changes: ide_core::ChangeSet,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quiet.push(version);
        let event = BackendEvent::Ide(IdeEvent::DocPatched {
            doc: self.doc,
            base_version,
            version,
            changes: changes.changes,
            workspace_edit: false,
            from_disk: false,
            refactoring: None,
        });
        if self.state.read(cx).is_composing() || !self.held.is_empty() {
            self.held.push(event);
            return self.watch_composition(window, cx);
        }
        self.apply_backend(&event, window, cx);
    }

    pub(crate) fn sync_version(&self) -> u32 {
        self.sync.version()
    }

    /// `Some(true)`: the host holds exactly the editor's `len` bytes; `Some(false)`: still on its way;
    /// `None`: the text moved on, or edits cannot reach the host.
    pub fn sync_state(&self, len: usize) -> Option<bool> {
        (self.sync.len_bytes() == len && self.sync.failure().is_none()).then(|| self.sync.is_idle())
    }

    /// The length of the text the host is being brought to.
    pub fn sync_len(&self) -> usize {
        self.sync.len_bytes()
    }

    /// The server became ready: lookups that ran while it started are repeated.
    fn ask_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.provider.clone() else { return };
        let state = self.state.clone();
        self.hints.lookup_inlay(&provider, &state, hints::INLAY_DELAY, hints::INLAY_RETRIES, cx);
        self.hints.bulb_again(&provider, &state, cx);
        lens::later(self, lens::AFTER, cx);
        state.update(cx, |s, cx| s.refresh_semantic_tokens(window, cx));
        provider.learn_triggers(&self.language, cx);
    }

    /// Whether `c` is before `at` in the text as it was before the edit under way.
    pub(crate) fn typed_after(&self, at: usize, c: char) -> bool {
        at <= self.last_text.len() && self.last_text.chars_at(at).reversed().next() == Some(c)
    }

    /// The quick documentation window: whether it is pinned, and its text.
    pub fn quick_doc(&self) -> Option<(bool, String)> {
        self.quick.text()
    }

    /// The import statement Quick Documentation offers to copy.
    pub fn quick_doc_import(&self) -> Option<&str> {
        self.quick.extra().0
    }

    pub fn quick_doc_coloured(&self) -> usize {
        self.quick.coloured()
    }

    pub(crate) fn provider(&self) -> Option<Rc<Provider>> {
        self.provider.clone()
    }

    /// The version Gemfile.lock resolved, after each `gem` line of a Gemfile.
    fn show_locked_versions(&mut self, cx: &mut Context<Self>) {
        let Some(check) = self.bundle.as_ref().and_then(|b| b.read(cx).check().cloned()) else { return };
        let state = self.state.clone();
        let text = state.read(cx).text().clone();
        let values: Vec<gpui_kit::component::input::InlayHint> =
            crate::lang::ruby::bundler::line_versions(&text.to_string(), &check.locked)
                .into_iter()
                .filter(|(row, _)| (*row as usize) < text.lines_len())
                .map(|(row, version)| gpui_kit::component::input::InlayHint {
                    offset: text.line_end_offset(row as usize),
                    label: format!(" {version}").into(),
                    color: None,
                })
                .collect();
        self.hints_mut().set_values(values, &state, cx);
    }

    fn load_plugin_marks(&mut self, cx: &mut Context<Self>) {
        let (path, state) = (self.path.clone(), self.state.clone());
        self.plugin_marks.load(&path, &state, cx);
        self.show_plugin_messages(cx);
    }

    /// The byte ranges plugins marked.
    pub fn plugin_marked(&self) -> Vec<std::ops::Range<usize>> {
        self.plugin_marks.ranges()
    }

    /// The labels plugins put over the text, as they were painted last.
    pub fn drawn_plugin_labels(&self) -> Vec<crate::plugins::editor::decorations::DrawnLabel> {
        self.plugin_marks.drawn_labels()
    }

    fn plugin_labels(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        self.plugin_marks.has_labels().then(|| self.plugin_marks.paint_labels(&self.state, cx))
    }

    /// The byte ranges plugins coloured from the syntax tree.
    pub fn plugin_coloured(&self, cx: &App) -> Vec<std::ops::Range<usize>> {
        self.plugin_marks.coloured(cx)
    }

    fn show_plugin_messages(&mut self, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let messages = self.plugin_marks.messages(state.read(cx).text(), cx);
        self.hints.set_plugins(messages, &state, cx);
    }

    pub fn hints(&self) -> &Hints {
        &self.hints
    }

    /// Closes Parameter Info, the unpinned Quick Documentation and the macro expansion; whether one was open.
    pub(crate) fn close_hints(&mut self) -> bool {
        self.hints.close_signature() | self.quick.close_unpinned() | self.macros.close()
    }

    fn key_context(&self) -> KeyContext {
        let mut context = KeyContext::default();
        match self.language.as_str() {
            "python" => context.add("PythonEditor"),
            "ruby" => context.add("RubyEditor"),
            "http" => context.add("HttpEditor"),
            "rust" => context.add("RustEditor"),
            "markdown" | "mdx" => context.add("MarkdownEditor"),
            _ => {}
        }
        if self.hints.has_overloads() {
            context.add("ParameterOverloads");
        }
        context
    }

    fn switch_overload(&mut self, forward: bool, cx: &mut Context<Self>) {
        let before = {
            let s = self.state.read(cx);
            s.text().slice(0..s.cursor()).to_string()
        };
        if self.hints.switch_overload(&before, &self.language, forward) {
            cx.notify();
        }
    }

    pub fn hints_mut(&mut self) -> &mut Hints {
        &mut self.hints
    }

    /// Shows `label` after the end of each 0-based line of `values` (painted, not in the buffer); empty clears them.
    pub fn set_debug_values(&mut self, values: Vec<(u32, String)>, cx: &mut Context<Self>) {
        if values.is_empty() && !self.hints.has_values() {
            return;
        }
        let state = self.state.clone();
        let text = state.read(cx).text().to_string();
        let mut ends = Vec::new();
        let mut at = 0;
        for line in text.split('\n') {
            ends.push(at + line.trim_end_matches('\r').len());
            at += line.len() + 1;
        }
        let hints = values
            .into_iter()
            .filter_map(|(line, label)| {
                Some(InlayHint { offset: *ends.get(line as usize)?, label: label.into(), color: None })
            })
            .collect();
        self.hints.set_values(hints, &state, cx);
    }

    /// What is reported for the file, as the host sent it.
    pub(crate) fn problems(&self, cx: &App) -> Vec<ide_core::Diagnostic> {
        self.intel.read(cx).diagnostics_for(&self.path)
    }

    /// The messages of the diagnostics that cover `offset`, for the hover popup.
    pub fn diagnostics_at(&self, offset: usize) -> Vec<String> {
        let covers = |d: &&Diag| d.range.start <= offset && offset < d.range.end.max(d.range.start + 1);
        self.diags.iter().filter(covers).map(|d| d.message.clone()).collect()
    }

    pub fn note(&self) -> Option<&'static str> {
        self.note
    }

    pub fn sync_failure(&self) -> Option<&str> {
        self.sync.failure()
    }

    /// The indent Reformat Code asks the formatter for: the Code Style settings of the language.
    pub fn format_indent(&self) -> crate::edit::indent::Indent {
        self.format_indent
    }

    pub fn diagnostics_shown(&self, cx: &App) -> usize {
        self.state.read(cx).diagnostics().map_or(0, |d| d.len())
    }

    pub fn request_focus(&mut self, cx: &mut Context<Self>) {
        self.focus_pending = true;
        cx.notify();
    }

    /// The highlighting level of this editor; it is not saved.
    pub fn highlighting(&self) -> Highlighting {
        self.highlighting
    }

    pub fn set_highlighting(&mut self, level: Highlighting, window: &mut Window, cx: &mut Context<Self>) {
        let was = std::mem::replace(&mut self.highlighting, level);
        if was == level {
            return;
        }
        if (was == Highlighting::None) != (level == Highlighting::None) {
            if level == Highlighting::None {
                self.plain = self.state.read(cx).language_name().is_empty();
            }
            if !self.plain {
                let grammar = match level {
                    Highlighting::None => "text".into(),
                    _ => crate::edit::paint::syntax::grammar_of(&self.backend.host, &self.language),
                };
                self.state.update(cx, |s, cx| s.set_highlighter(grammar, cx));
            }
            self.state.update(cx, |s, cx| s.refresh_semantic_tokens(window, cx));
            decor::suspend_calls(self, cx);
        }
        self.refresh_diags(cx);
        cx.notify();
    }

    fn refresh_diags(&mut self, cx: &mut Context<Self>) {
        let mut items = self.intel.read(cx).diagnostics_for(&self.path);
        if self.highlighting != Highlighting::All {
            items.clear();
        }
        // The host analysed the text it held; with edits still on their way the columns can be a few off until it reports again.
        self.diags = lsp::diags_in(self.state.read(cx).text(), &items);
        self.diags.extend(crate::project::depupdates::diags(&self.updates));
        self.inspections = deco_ui::inspection_counts(&self.diags);
        let inset = deco_ui::corner_inset(self.inspections);
        self.state.update(cx, |s, _| s.set_corner_inset(inset));
        self.push_diags(cx);
        decor::stripe(self, cx);
        crate::code::importpaste::published(self, cx);
        crate::code::importhint::schedule(self, cx);
    }

    /// Whether a problem the host reported at `line` still sits there: no edit since touched that line or changed the line count above it.
    pub(crate) fn diagnostic_current(&self, line: u32, source: Option<&str>) -> bool {
        let touched =
            |parts: &Vec<(usize, usize)>| parts.iter().any(|&(first, last)| (first..=last).contains(&(line as usize)));
        match source {
            Some(source) => !self.touched.get(source).is_some_and(touched),
            None => !self.touched.values().any(touched),
        }
    }

    pub(crate) fn has_stale_reports(&self) -> bool {
        !self.touched.is_empty()
    }

    pub(crate) fn fixes_current(&self, pos: ide_core::Pos, cx: &App) -> bool {
        if self.diagnostic_current(pos.line, None) {
            return true;
        }
        let mut line_current = false;
        let mut exact = None;
        for (source, d) in self.intel.read(cx).reports(&self.path) {
            if d.range.start.line == pos.line {
                let current = self.diagnostic_current(pos.line, Some(source));
                line_current |= current;
                if d.range.start == pos {
                    *exact.get_or_insert(false) |= current;
                }
            }
        }
        exact.unwrap_or(line_current)
    }

    fn push_diags(&mut self, cx: &mut Context<Self>) {
        show_diags(&self.state, self.diags.clone(), cx);
    }

    /// Runs `call` on the host once it holds the editor's text, then hands the answer to `done`.
    pub(crate) fn ask<T, F>(
        &mut self,
        call: impl FnOnce(std::sync::Arc<ide_host::Host>, std::sync::Arc<str>, ide_core::RequestId, DocId, Pos) -> F
        + Send
        + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        F: std::future::Future<Output = ide_core::IdeResult<T>> + Send + 'static,
    {
        self.ask_at(None, call, done, window, cx)
    }

    pub(crate) fn ask_at<T, F>(
        &mut self,
        at: Option<usize>,
        call: impl FnOnce(std::sync::Arc<ide_host::Host>, std::sync::Arc<str>, ide_core::RequestId, DocId, Pos) -> F
        + Send
        + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) where
        T: Send + 'static,
        F: std::future::Future<Output = ide_core::IdeResult<T>> + Send + 'static,
    {
        let Some(provider) = self.provider.clone() else { return };
        let state = self.state.read(cx);
        let (len, pos) = (state.text().len(), lsp::pos_at(state.text(), at.unwrap_or_else(|| state.cursor())));
        let task = provider.ask(&provider.action, len, cx, move |host, w, id, doc| call(host, w, id, doc, pos));
        cx.spawn_in(window, async move |this, cx| match task.await {
            Ok(value) => {
                this.update_in(cx, |this, window, cx| done(this, value, window, cx)).ok();
            }
            Err(e) => {
                this.update(cx, |this, cx| {
                    if let Some(card) = this.sig.as_mut() {
                        card.busy = false;
                    }
                    this.say(Level::Error, crate::code::hints::failure(e.as_ref()).message, cx)
                })
                .ok();
            }
        })
        .detach();
    }

    /// The dialog a generator or a refactoring of this file has open. The workspace draws it over the whole window.
    pub(crate) fn dialog_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = self
            .hierarchy_view(cx)
            .or_else(|| self.java_card_view(cx))
            .or_else(|| self.move_card_view(cx))
            .or_else(|| self.chooser_view(cx))
            .or_else(|| crate::code::refactor::fieldchooser::render(self, cx))?;
        let view = cx.weak_entity();
        let close = move |window: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| {
                this.close_card(window, cx);
                this.close_move_card(window, cx);
                this.close_chooser(window, cx);
                crate::code::refactor::fieldchooser::close(this, window, cx);
            })
            .ok();
        };
        Some(crate::ui::dialog::scrim("editor-dialog", close, cx).child(card).into_any_element())
    }

    pub(crate) fn ask_prompt(&self, prompt: Prompt, window: &mut Window, cx: &mut Context<Self>) {
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Checks a Python manifest's requirements against the project interpreter.
    pub fn check_requirements(&mut self, cx: &mut Context<Self>) {
        let (Some(r), Some(provider)) = (self.requirements.clone(), self.provider.clone()) else { return };
        let text = self.state.read(cx).text().to_string();
        let path = self.path.clone();
        r.update(cx, |r, cx| r.check(path, &provider, text, cx));
    }

    fn missing_interpreter(&self, cx: &App) -> Option<&'static str> {
        let python = self.intel.read(cx).interpreters.as_ref()?.upgrade()?;
        crate::lang::py::python::missing_interpreter(python.read(cx).status()?, self.root.as_deref()?, &self.path)
    }

    /// Installs requirements of this manifest into `python`; failures end in one notification.
    pub fn install_requirements(&mut self, python: PathBuf, wanted: Vec<String>, cx: &mut Context<Self>) {
        let Some(r) = self.requirements.clone() else { return };
        let task = r.update(cx, |r, cx| r.install(python, wanted, cx));
        cx.spawn(async move |this, cx| {
            let failures = task.await;
            if !failures.is_empty() {
                let text = format!("Cannot install package requirements:\n{}", failures.join("\n"));
                this.update(cx, |this, cx| this.say(Level::Error, text, cx)).ok();
            }
        })
        .detach();
    }

    pub(crate) fn say(&self, level: Level, text: String, cx: &mut Context<Self>) {
        self.overlay.update(cx, |o, cx| o.notify(level, text, cx));
    }

    /// The Python name at the caret, for what is looked up about it.
    pub(crate) fn asked_python(&self, cx: &App) -> crate::lang::py::pydoc::Asked {
        let state = self.state.read(cx);
        crate::lang::py::pydoc::Asked {
            doc: self.doc,
            path: self.path.clone(),
            text: state.text().clone(),
            caret: state.cursor(),
        }
    }

    pub(crate) fn has_provider(&self) -> bool {
        self.provider.is_some()
    }

    fn json_path(&self, cx: &App) -> Option<Vec<crate::lang::json::jsonpath::Step>> {
        let state = self.state.read(cx);
        crate::lang::json::jsonpath::is_json(&self.language)
            .then(|| crate::lang::json::jsonpath::at(&state.text().to_string(), state.selected_range().start))
    }

    /// The RFC 6901 pointer to the JSON value at the caret; `None` outside JSON and at the root of the document.
    pub(crate) fn json_pointer(&self, cx: &App) -> Option<String> {
        self.json_path(cx).map(|path| crate::lang::json::jsonpath::pointer(&path)).filter(|p| !p.is_empty())
    }

    /// The path (from the project root unless `absolute`) and the caret's line, as `src/main.rs:12`.
    pub(crate) fn path_with_line(&self, absolute: bool, cx: &App) -> String {
        let state = self.state.read(cx);
        let line = lsp::pos_at(state.text(), state.cursor()).line + 1;
        let inside = self.root.as_ref().filter(|_| !absolute).and_then(|r| self.path.strip_prefix(r).ok());
        format!("{}:{line}", inside.unwrap_or(&self.path).display())
    }

    pub(crate) fn word(&self, cx: &App) -> String {
        let state = self.state.read(cx);
        state.text().word_at(state.cursor())
    }

    /// The file's path below the project root, whether or not the project was opened through a symlink (`/var` for
    /// `/private/var`); the whole path when it is outside.
    pub(crate) fn rel_path(&self) -> PathBuf {
        let under = |root: &Path| {
            self.path.strip_prefix(root).map(Path::to_path_buf).ok().or_else(|| {
                self.path.canonicalize().ok()?.strip_prefix(root.canonicalize().ok()?).map(Path::to_path_buf).ok()
            })
        };
        self.root.as_deref().and_then(under).unwrap_or_else(|| self.path.clone())
    }

    /// What Run Context Configuration runs here: the test or suite on the caret's line, else the file's `main` or first
    /// suite, else the file itself when it runs as a script (a TypeScript file).
    pub fn context_target(&self, cx: &App) -> Option<crate::exec::targets::Target> {
        if !crate::exec::targets::has_language(&self.path) {
            return None;
        }
        let rel = self.rel_path().to_string_lossy().into_owned();
        let state = self.state.read(cx);
        let text = state.text().to_string();
        let loose = self.decor.marks.is_loose();
        let mut found = crate::exec::targets::find_as(&rel, &text, loose);
        found.retain(|t| !crate::exec::targets::kotlin_main_runs_nothing(t, &self.path));
        crate::lang::jvm::scala::retain_runnable(&mut found, &self.path, &rel, &text);
        let row = state.cursor_position().line;
        use crate::exec::targets::Kind;
        let kinds = [Kind::Test, Kind::Suite, Kind::Script, Kind::Make, Kind::Just, Kind::Entry];
        let found_at = |kind| found.iter().find(|t| t.kind == kind);
        let target = found
            .iter()
            .find(|t| t.row == row && kinds.contains(&t.kind))
            .or_else(|| found_at(crate::exec::targets::Kind::Main))
            .cloned()
            .or_else(|| crate::exec::targets::loose_whole(&found, &self.path, loose))
            .or_else(|| found_at(crate::exec::targets::Kind::Suite).cloned())
            .or_else(|| crate::exec::targets::script_in(&rel, &text));
        if target.as_ref().is_some_and(|t| crate::exec::targets::script(&t.name).is_some())
            && let Some(dir) = crate::exec::targets::script_dir(&self.path, &rel)
        {
            crate::exec::targets::warm_project_node_version(dir, &self.backend);
        }
        target
    }

    /// Run or Debug [`Self::context_target`] as its play icon would.
    pub fn run_context(&mut self, debug: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.context_target(cx) else { return };
        if let Some(native) = crate::edit::paint::decor::native_kotlin(self, &target, cx) {
            let jvm = crate::edit::paint::decor::target_config(self, target.row, &target, cx).filter(|_| native.jvm);
            let mut choices = if debug { Vec::new() } else { native.native };
            choices.extend(jvm.filter(|c| !debug || crate::exec::targets::can_debug(&target, c)));
            let trusted = self.backend.host.require_trust(&self.backend.window).is_ok();
            match choices.len() {
                0 if debug => self.say(Level::Info, "Debugging Kotlin/Native is not supported".into(), cx),
                0 if !trusted => self.say(Level::Info, "Trust the project to find its native executables".into(), cx),
                0 => self.say(Level::Info, native.blocked.join("\n"), cx),
                1 => {
                    let config = Box::new(choices.remove(0));
                    cx.emit(if debug { DocEvent::Debug(config) } else { DocEvent::Run(config) });
                }
                _ => {
                    use crate::ui::chooser::{Item, Picked};
                    let items: Vec<Item> = choices
                        .iter()
                        .map(|c| {
                            let how = if c.id.starts_with(crate::lang::jvm::kotlin::kotlinnative::ID) {
                                "Kotlin/Native"
                            } else {
                                "JVM"
                            };
                            Item::new(c.name.clone()).detail(how)
                        })
                        .collect();
                    let view = cx.entity();
                    window.defer(cx, move |window, cx| {
                        let Some(ws) = crate::shell::workspace::Workspace::of_window(window, cx) else { return };
                        let chooser = ws.read(cx).chooser().clone();
                        chooser.update(cx, |c, cx| {
                            let pick = move |picked: Picked, _: &mut Window, cx: &mut App| {
                                let Picked::Item(i) = picked else { return };
                                let config = Box::new(choices[i].clone());
                                view.update(cx, |_, cx| cx.emit(DocEvent::Run(config)));
                            };
                            c.show("Run", "Choose what to run", items, false, pick, window, cx)
                        });
                    });
                }
            }
            return;
        }
        let Some(config) = crate::edit::paint::decor::target_config(self, target.row, &target, cx) else { return };
        if debug && !crate::exec::targets::can_debug(&target, &config) {
            return;
        }
        let config = Box::new(config);
        cx.emit(if debug { DocEvent::Debug(config) } else { DocEvent::Run(config) });
    }

    pub fn name(&self) -> String {
        let path = self.path.to_string_lossy();
        if ide_core::is_virtual_uri(&path) {
            return path.split('?').next().and_then(|p| p.rsplit('/').next()).unwrap_or_default().to_owned();
        }
        self.path.file_name().map_or_else(|| self.path.display().to_string(), |n| n.to_string_lossy().into_owned())
    }

    /// What its tab is called: as a plugin names it, else the file's name.
    pub fn tab_name(&self) -> String {
        if let Some(title) = crate::lang::jvm::build::maven::effective_title(&self.path) {
            return title;
        }
        self.tab_title.title().map_or_else(|| self.name(), str::to_owned)
    }

    /// Unsaved work: what the backend holds unsaved, what has not reached it yet, and recovered text of a file that no
    /// longer exists (even empty text).
    pub fn is_dirty(&self) -> bool {
        self.backend_dirty || !self.sync.is_idle() || self.siblings_unsent() || self.gone
    }

    /// Edits have not reached the host yet.
    pub fn is_unsent(&self) -> bool {
        !self.sync.is_idle()
    }

    fn siblings_unsent(&self) -> bool {
        self.siblings.iter().any(|s| s.upgrade().is_some_and(|s| s.get() != Unsent::No))
    }

    fn siblings_failed(&self) -> bool {
        self.siblings.iter().any(|s| s.upgrade().is_some_and(|s| s.get() == Unsent::Failed))
    }

    fn publish_unsent(&self) {
        self.unsent.set(match (self.sync.is_idle(), self.sync.failure()) {
            (_, Some(_)) => Unsent::Failed,
            (false, None) => Unsent::Sending,
            (true, None) => Unsent::No,
        });
    }

    /// Lets the owner see when this view has unsent edits.
    pub(crate) fn watch_sibling(&mut self, other: &Entity<DocView>, cx: &App) {
        self.siblings.retain(|s| s.strong_count() > 0);
        self.siblings.push(Rc::downgrade(&other.read(cx).unsent));
        self.sibling_views.retain(|v| v.upgrade().is_some());
        self.sibling_views.push(other.downgrade());
    }

    /// Sends what waits for the siblings to be acknowledged: a save, a reload.
    pub(crate) fn poke(&mut self, cx: &mut Context<Self>) {
        self.pump(cx);
    }

    /// Where the quick-fix lightbulb was painted last.
    pub fn bulb_bounds(&self) -> Option<Bounds<Pixels>> {
        self.hints.bulb_bounds()
    }

    /// The row the quick-fix lightbulb belongs to, once the language server has found actions for the caret.
    pub fn bulb(&self) -> Option<usize> {
        self.hints.bulb_row().get()
    }

    /// Whether edits of this view are still on their way to the host.
    pub(crate) fn sending(&self) -> bool {
        !self.sync.is_idle()
    }

    /// How many edits the view has seen; it moves when the text does, whoever typed.
    pub fn edit_count(&self) -> u64 {
        self.edits
    }

    pub fn text(&self, cx: &App) -> String {
        self.state.read(cx).text().to_string()
    }

    /// Adds `text` at the end of the buffer as one undoable edit, as Create New Test… adds a Rust test module.
    pub fn append_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let end = self.state.read(cx).text().len();
        self.replace_text(end..end, text, window, cx);
    }

    /// Replaces the byte `range` with `text` as one undoable edit, as typing would.
    pub fn replace_text(
        &mut self,
        range: std::ops::Range<usize>,
        text: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.read_only {
            return;
        }
        self.show(vec![Replace { start: range.start, end: range.end, text }], window, cx);
    }

    /// Replaces the byte `edits` (ascending, not overlapping) as one undoable edit; the text between is untouched.
    pub fn replace_texts(
        &mut self,
        edits: Vec<(std::ops::Range<usize>, String)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A batch goes from the end of the text to its start.
        let replaces = edits.into_iter().rev().map(|(r, text)| Replace { start: r.start, end: r.end, text });
        self.show(replaces.collect(), window, cx);
    }

    /// Diagnostics again after a producer of the editor's own changed (dependency updates), keeping what the edits
    /// since the host's last report made stale.
    pub(crate) fn refresh_extra_diags(&mut self, cx: &mut Context<Self>) {
        self.refresh_diags(cx);
    }

    /// The file and the lines (0-based, inclusive) the selection covers; a caret alone covers its line.
    pub fn selected_lines(&self, cx: &App) -> (PathBuf, (u32, u32)) {
        let state = self.state.read(cx);
        let range = state.selected_range();
        let line = |offset| state.text().offset_to_position(offset).line;
        let end = if range.is_empty() { range.end } else { range.end.saturating_sub(1).max(range.start) };
        (self.path.clone(), (line(range.start), line(end)))
    }

    pub fn ligatures(&self) -> bool {
        self.features.0.iter().any(|(_, on)| *on == 1)
    }

    /// A per-file indent chosen in the status bar; the text stays as it is.
    pub fn set_indent(&mut self, indent: crate::edit::indent::Indent, cx: &mut Context<Self>) {
        self.indent = indent;
        self.tab_size = indent.tab_size;
        self.state.update(cx, |state, cx| {
            state.set_tab_size(TabSize { tab_size: indent.width(), hard_tabs: !indent.insert_spaces }, cx);
        });
        cx.notify();
    }

    pub fn set_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        self.read_only = read_only;
        // The notice a read-only file opens with follows the change.
        if read_only && self.note.is_none() {
            self.note = Some(READ_ONLY);
        } else if !read_only && self.note == Some(READ_ONLY) {
            self.note = None;
        }
        self.state.update(cx, |state, cx| state.set_readonly(read_only, cx));
        cx.notify();
    }

    pub fn cursor(&self, cx: &App) -> Position {
        self.state.read(cx).cursor_position()
    }

    /// The start and the end of the selection; the caret twice without one.
    pub fn selection_ends(&self, cx: &App) -> [Pos; 2] {
        let state = self.state.read(cx);
        let range = state.selected_range();
        [range.start, range.end].map(|at| lsp::pos_at(state.text(), at))
    }

    /// Caret and first visible row, for the saved session.
    pub fn view_state(&self, cx: &App) -> crate::app::session::View {
        let state = self.state.read(cx);
        let range = state.selected_range();
        let row = (state.scroll_y_f64().abs() / f64::from(crate::shell::viewopts::code_line_height())).floor() as usize;
        let top_line = state.display_map().display_row_to_buffer_line(row);
        crate::app::session::View { anchor: range.start, head: range.end, top_line }
    }

    pub fn set_view_state(&mut self, view: crate::app::session::View, cx: &mut Context<Self>) {
        let len = self.state.read(cx).text().len();
        let (anchor, head) = (view.anchor.min(len), view.head.min(len));
        let text = self.state.read(cx).text().clone();
        let on_boundary = |i: usize| text.is_char_boundary(i);
        if on_boundary(anchor) && on_boundary(head) {
            self.state.update(cx, |state, cx| state.set_selected_range(anchor.min(head)..anchor.max(head), cx));
        }
        self.pending_top = (view.top_line > 0).then_some(view.top_line);
        cx.notify();
    }

    /// Scrolls `line` to the middle; the caret stays.
    pub(crate) fn show_line(&mut self, line: u32, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let point = gpui_kit::component::input::BufferPoint::new(line as usize, 0);
            let row = state.display_map().buffer_pos_to_display_pos(point).row;
            if let (Some(rows), Some(height)) = (state.visible_row_range(), state.line_height()) {
                state.set_scroll_y_f64(-(row.saturating_sub(rows.len() / 2) as f64) * f64::from(height), cx);
            }
        });
    }

    /// Selects `range` (host positions); the caret is at its end.
    pub fn select_range(&mut self, range: ide_core::Range, cx: &mut Context<Self>) {
        let text = self.state.read(cx).text().clone();
        let (start, end) = (lsp::offset_of(&text, range.start), lsp::offset_of(&text, range.end));
        self.state.update(cx, |state, cx| {
            state.set_selected_range(start.min(end)..start.max(end), cx);
            reveal_caret(state, cx);
        });
        cx.notify();
    }

    pub fn goto(&mut self, pos: Pos, window: &mut Window, cx: &mut Context<Self>) {
        let position = lsp::char_pos(self.state.read(cx).text(), pos);
        self.state.update(cx, |state, cx| {
            state.set_cursor_position(position, window, cx);
            reveal_caret(state, cx);
        });
        self.focus_pending = true;
        self.jumped = true;
        self.reveal_pending = true;
    }

    /// Shows the caret where it was just put, and gives the editor the keyboard.
    pub(crate) fn show_caret(&mut self, cx: &mut Context<Self>) {
        self.state.update(cx, reveal_caret);
        self.focus_pending = true;
        self.jumped = true;
        self.reveal_pending = true;
        cx.notify();
    }

    /// `goto` for a list that shows its rows in the editor: the keyboard stays where it is.
    pub(crate) fn show_at(&mut self, pos: Pos, cx: &mut Context<Self>) {
        self.state.update(cx, |state, cx| {
            let at = lsp::offset_of(state.text(), pos);
            state.set_selected_range(at..at, cx);
            reveal_caret(state, cx);
        });
        self.jumped = true;
    }
}
