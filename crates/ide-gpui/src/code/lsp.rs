//! Code intelligence: the editor's completion, hover and definition providers backed by the host,
//! the diagnostics store and the language server state.
//!
//! Editor positions are character columns, the host's are UTF-16 columns; every conversion goes
//! through [`pos_at`] and [`offset_of`].

use crate::backend::{Backend, BackendEvent};
use crate::edit::editor::{DocView, HOST_TEXT_POLL};
use crate::shell::workspace::ToolId;
use futures::future::{Either, Future};
use gpui_kit::component::input::{CompletionProvider, DefinitionProvider, HoverProvider, Rope, RopeExt as _};
use gpui_kit::*;
use ide_core::event::ServerStatus;
use ide_core::{DocId, IdeEvent, Location, Pos, RequestId, Severity};
use ide_edit::snippet::{self, Snippet};
use ide_host::Host;
use ide_language::InheritDoc;
use ide_lsp::types::{CompletionItem, GotoKind, Hover};
use regex::Regex;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

mod completion;
mod definition;
mod hover;
mod intel;

pub(crate) use completion::line_before;
pub use completion::{completion_kind, highlight, identifier_end, in_code, kind_icon, text_before, word_start};
use completion::{insertion, lsp_item, rank, server_inserts, takes_arguments, without_duplicates};
pub use hover::with_diagnostics;
use hover::{appended, lsp_hover};
pub use intel::{Intel, IntelEvent, UsageList, is_gradle_script, pick_item, server_text};

pub mod cells;

actions!(
    lsp,
    [
        FindReferences,
        RenameSymbol,
        FormatDocument,
        GotoImplementation,
        GotoTypeDeclaration,
        GotoSourceDefinition,
        GotoProjectConfig,
        OpenTsServerLog,
        RestartTypeScriptService,
        ChooseLookupItemReplace,
        ParameterInfo,
        PreviousMethodOverload,
        NextMethodOverload,
        QuickDocumentation,
        ExternalDocumentation,
        NavBack,
        NavForward,
        LastEditLocation,
        NextEditLocation,
        RecentLocations,
        ShowUsages,
        GotoSuperMethod,
        GotoRelated,
        SwitchHeaderSource,
        ShowMacroExpansion,
        ExpressionTypeInfo,
        NextProblem,
        PrevProblem,
        ApplyQuickFix,
        GenerateCode,
        ExpandMacroRecursively,
        RefactorThis,
        RefactorMove,
        RefactorVariable,
        RefactorConstant,
        RefactorParameter,
        RefactorField,
        RefactorMethod,
        RefactorInline,
        RefactorSignature,
        RefactorInterface,
        RefactorSuperclass,
        RefactorTypeAlias,
        RefactorSafeDelete,
        RefactorPullUp,
        RefactorPushDown,
        ConvertJavaToKotlin
    ]
);

/// Looks at whether the host has the text, before a request on it is given up: two seconds.
const HOST_TEXT_POLLS: usize = 200;

/// A C, C++ or Objective-C file (by extension), whose `#include` lines and macros clangd knows.
pub fn is_c_family(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(
            "c" | "cc"
                | "cpp"
                | "cxx"
                | "c++"
                | "h"
                | "hh"
                | "hpp"
                | "hxx"
                | "h++"
                | "ipp"
                | "inl"
                | "tpp"
                | "cu"
                | "cuh"
                | "m"
                | "mm"
        )
    )
}

/// The byte range of the path of an `#include` / `#import` line, quotes or angle brackets included.
pub fn include_span(line: &str) -> Option<Range<usize>> {
    let t = line.trim_start();
    let rest = t.strip_prefix('#')?.trim_start();
    let rest = rest
        .strip_prefix("include_next")
        .or_else(|| rest.strip_prefix("include"))
        .or_else(|| rest.strip_prefix("import"))?;
    let path = rest.trim_start();
    let close = match path.chars().next()? {
        '"' => '"',
        '<' => '>',
        _ => return None,
    };
    let start = line.len() - path.len();
    let end = path[1..].find(close)? + 2;
    Some(start..start + end)
}

/// The host column (UTF-16 units) of byte `offset`.
pub fn pos_at(text: &Rope, offset: usize) -> Pos {
    let offset = offset.min(text.len());
    let row = text.offset_to_point(offset).row;
    let start = text.line_start_offset(row);
    Pos::new(row as u32, text.slice(start..offset).to_string().encode_utf16().count() as u32)
}

/// The byte offset of a host position; a position past the end of its line or of the text is clamped.
pub fn offset_of(text: &Rope, pos: Pos) -> usize {
    let row = (pos.line as usize).min(text.lines_len().saturating_sub(1));
    let start = text.line_start_offset(row);
    let line = text.slice(start..text.line_end_offset(row)).to_string();
    start + utf16_to_byte(&line, pos.col)
}

/// The byte index in `line` of UTF-16 column `col`, rounded up to a character boundary.
pub fn utf16_to_byte(line: &str, col: u32) -> usize {
    let (mut units, mut byte) = (0, 0);
    for c in line.chars() {
        if units >= col {
            break;
        }
        units += c.len_utf16() as u32;
        byte += c.len_utf8();
    }
    byte
}

pub fn char_pos(text: &Rope, pos: Pos) -> lsp_types::Position {
    text.offset_to_position(offset_of(text, pos))
}

fn char_range(text: &Rope, range: ide_core::Range) -> lsp_types::Range {
    lsp_types::Range::new(char_pos(text, range.start), char_pos(text, range.end))
}

/// `file:` URI of an absolute path; the editor's definition API wants one.
pub fn uri_of(path: &Path) -> Option<lsp_types::Uri> {
    ide_lsp::path_to_uri_string(path).parse().ok()
}

/// The path of a `file:` URI, with its drive or share on Windows; another URI stands for itself (a virtual document).
pub fn path_of(uri: &lsp_types::Uri) -> PathBuf {
    let path = ide_lsp::uri_target(uri.as_str()).0;
    // `file:///C:/x` of a Windows host, seen from here.
    let drive = path.to_str().and_then(|p| p.strip_prefix('/')).map(Path::new);
    match drive.filter(|p| !cfg!(windows) && ide_core::host_path::is_windows(p)) {
        Some(p) => p.to_path_buf(),
        None => path,
    }
}

/// Where `range` ends up after the text `start..old_end` was replaced by `start..new_end`.
pub fn shift(range: Range<usize>, start: usize, old_end: usize, new_end: usize) -> Range<usize> {
    let map = |p: usize| match p {
        p if p <= start => p,
        p if p >= old_end => p - old_end + new_end,
        _ => start,
    };
    map(range.start)..map(range.end)
}

/// A diagnostic as the editor shows it: byte range in the current text.
#[derive(Clone, Debug, PartialEq)]
pub struct Diag {
    pub range: Range<usize>,
    pub severity: Severity,
    pub message: String,
    /// Shown at the Typo level (the spelling producer), as the web's `cm-lsp-typo`.
    pub typo: bool,
    pub unnecessary: bool,
}

/// Whether the spelling producer reported it.
pub fn is_typo(d: &ide_core::Diagnostic) -> bool {
    d.server.as_deref().or(d.source.as_deref()) == Some("spelling")
}

/// Converts host diagnostics to byte ranges in `text`, widening empty ones so they can be seen.
pub fn diags_in(text: &Rope, items: &[ide_core::Diagnostic]) -> Vec<Diag> {
    let mut diags: Vec<Diag> = items
        .iter()
        .map(|d| {
            let start = offset_of(text, d.range.start);
            let mut end = offset_of(text, d.range.end).max(start);
            if end == start && start < text.len() {
                end = text.char_at(start).map_or(start, |c| start + c.len_utf8());
            }
            Diag {
                range: start..end,
                severity: d.severity,
                message: d.message.clone(),
                typo: is_typo(d),
                unnecessary: d.unnecessary,
            }
        })
        .collect();
    diags.sort_by_key(|d| d.range.start);
    diags
}

struct Extra {
    index: usize,
    start: usize,
    snippet: Snippet,
    edits: Vec<ide_core::TextEdit>,
    /// Those behind the item: how far their start and end are from its own end.
    behind: Vec<(Range<usize>, String)>,
    /// The resolve of the item answered: `edits` are final.
    resolved: bool,
}

/// What an accepted completion brings along besides its text.
pub struct Taken {
    pub edits: Vec<ide_core::TextEdit>,
    /// Edits behind the item, by their distance from its end.
    pub behind: Vec<(Range<usize>, String)>,
    pub snippet: Snippet,
    /// The listed item, accepted before its resolve answered: its edits may still come
    /// ([`Provider::resolve_accepted`]).
    pub unresolved: Option<usize>,
}

/// Edits an accepted completion brings along (imports); the editor applies only the main one.
#[derive(Default)]
pub struct Extras(RefCell<Vec<Extra>>);

impl Extras {
    pub fn take(&self, start: usize, text: &str, index: Option<usize>) -> Option<Taken> {
        let mut all = self.0.borrow_mut();
        let i = all
            .iter()
            .position(|e| e.start == start && e.snippet.text == text && index.is_none_or(|n| e.index == n))?;
        let e = all.swap_remove(i);
        let unresolved = (!e.resolved).then_some(e.index);
        Some(Taken { edits: e.edits, behind: e.behind, snippet: e.snippet, unresolved })
    }

    /// A snippet about to replace text at `start` that no completion item carries (Tab on an abbreviation).
    pub fn expect(&self, start: usize, snippet: Snippet) {
        let (edits, behind) = (Vec::new(), Vec::new());
        self.0.borrow_mut().push(Extra { index: usize::MAX, start, snippet, edits, behind, resolved: true });
    }

    /// The edits a resolve brought for item number `index` of the list (a late import).
    fn resolved(&self, index: usize, edits: Vec<ide_core::TextEdit>) {
        if let Some(e) = self.0.borrow_mut().iter_mut().find(|e| e.index == index) {
            e.edits = edits;
            e.resolved = true;
        }
    }
}

/// The last request of one kind; a newer one cancels it on the host.
#[derive(Default, Clone)]
pub struct Slot(Rc<Cell<Option<RequestId>>>);

pub(crate) struct Guard {
    host: Arc<Host>,
    slot: Rc<Cell<Option<RequestId>>>,
    pub(crate) id: RequestId,
}

impl Slot {
    fn cancel(&self, host: &Arc<Host>) {
        if let Some(id) = self.0.take() {
            host.cancel_request(id);
        }
    }

    pub(crate) fn begin(&self, host: &Arc<Host>) -> Guard {
        let id = RequestId::next();
        if let Some(previous) = self.0.replace(Some(id)) {
            host.cancel_request(previous);
        }
        Guard { host: host.clone(), slot: self.0.clone(), id }
    }
}

impl Guard {
    pub(crate) fn finish(&self) {
        if self.slot.get() == Some(self.id) {
            self.slot.set(None);
        }
    }
}

impl Drop for Guard {
    /// A request dropped before it finished (the editor moved on) is cancelled on the host.
    fn drop(&mut self) {
        if self.slot.get() == Some(self.id) {
            self.slot.set(None);
            self.host.cancel_request(self.id);
        }
    }
}

pub struct Provider {
    view: WeakEntity<DocView>,
    doc: DocId,
    backend: Backend,
    intel: Entity<Intel>,
    debugger: Entity<crate::debugger::debug::Debugger>,
    pub extras: Rc<Extras>,
    completion: Slot,
    /// What the language server still owes a list that shows the plugins' items so far.
    remainder: Rc<RefCell<Remainder>>,
    hover: Slot,
    /// What plugins add to the pointer's documentation once it is on screen.
    appending: Slot,
    /// The suggestion shown at the caret, and until when typing doesn't ask because nothing offers one.
    inline: Slot,
    inline_backoff: Rc<Cell<Option<Instant>>>,
    /// F1 asks on its own slot: a pointer resting on another word must not cancel it.
    pub help: Slot,
    definition: Slot,
    pub action: Slot,
    /// Find Usages: it goes on while the user looks at the first ones and asks for other things.
    pub usages: Slot,
    /// Formatting as the user types `;` or `}`: its own slot, so a newer keystroke is the only thing that replaces it.
    pub typing: Slot,
    definitions: Rc<RefCell<Vec<Location>>>,
    /// What to say about `definitions` the server did not find.
    note: Rc<Cell<Option<&'static str>>>,
    listed: Rc<RefCell<Listed>>,
    shown: Cell<bool>,
    resolving: Slot,
    applying: Slot,
    /// The characters the document's servers open the list on, once they said so.
    triggers: Rc<RefCell<Option<Vec<String>>>>,
    asking_triggers: Slot,
    /// Insert Live Template (cmd-J): the next list holds the templates only.
    pub templates_only: Cell<bool>,
    /// Completion was asked for again while the list was open, for the word that starts here: a Python file then lists
    /// the project's top-level names too.
    pub project_names: Cell<Option<usize>>,
    /// The caret of the completion request that has not been answered yet; held by its task.
    asking: RefCell<Weak<usize>>,
    /// Generate / Refactor menu items: the next code action list holds those actions only.
    pub only: Cell<Option<crate::code::hints::Only>>,
    /// What the list being filled was limited to, for the providers asked after the first one.
    pub limited: Cell<Option<crate::code::hints::Only>>,
    /// Why the server refused what the limited list was for (a disabled action's reason).
    pub refusal: std::cell::RefCell<Option<String>>,
    /// The outdated dependencies of a `Cargo.toml`, for its quick fixes.
    pub outdated: RefCell<crate::lang::rust::packages::manifest::Checked>,
    /// The document is a `Cargo.toml`: completion asks crates.io first.
    pub cargo_manifest: Cell<bool>,
    /// The document is a `pom.xml` that can be edited: `<` opens the completion list.
    pub pom: Cell<bool>,
    /// The document is Rust source that can be edited: Generate and Alt+Enter offer derives.
    pub rust: Cell<bool>,
    /// A Python document: pytest fixtures are asked for besides the server.
    python: bool,
    /// The C / C++ rows the IDE adds to the code action list.
    pub cpp: RefCell<crate::lang::native::cppcode::Shared>,
}

/// An answer on its way, or arrived, for the text and caret it was asked at.
#[derive(Default)]
enum Remainder {
    #[default]
    None,
    Waiting(#[allow(dead_code)] Task<()>),
    Arrived(Rope, usize, ide_lsp::types::CompletionList),
}

/// The last completion answer: what a resolve needs to turn an item back into the host's.
#[derive(Default)]
struct Listed {
    text: Option<Rope>,
    offset: usize,
    items: Vec<CompletionItem>,
}

impl Provider {
    /// Whether a list for the caret at `offset` is still on its way.
    pub fn completing_at(&self, offset: usize) -> bool {
        self.asking.borrow().upgrade().is_some_and(|at| *at == offset)
    }

    /// Whether completion was asked for at `offset` of `text` and found nothing.
    pub fn completed_nothing(&self, text: &Rope, offset: usize) -> bool {
        let listed = self.listed.borrow();
        listed.items.is_empty() && listed.offset == offset && listed.text.as_ref().is_some_and(|t| t == text)
    }

    /// Cancels the request of the code action slot, which a refactoring card is waiting for.
    pub fn cancel_action(&self) {
        self.action.cancel(&self.backend.host);
    }

    /// The tab the provider answers for.
    pub fn view(&self) -> WeakEntity<DocView> {
        self.view.clone()
    }

    pub fn doc(&self) -> DocId {
        self.doc
    }

    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    /// The language the document is edited as, while its tab is open.
    pub fn language(&self, cx: &App) -> Option<ide_core::LanguageId> {
        self.view.upgrade().map(|v| ide_core::LanguageId::new(&v.read(cx).language))
    }

    /// Whether the document is C, C++ or Objective-C.
    pub fn is_c_family(&self, cx: &App) -> bool {
        self.view.upgrade().is_some_and(|v| is_c_family(&v.read(cx).path))
    }

    /// Whether inactive preprocessor branches are greyed out (`editor.dimInactiveCode`).
    pub fn dims_inactive(&self) -> bool {
        ide_host::ops::project::settings_get(&self.backend.host, &self.backend.window).editor.dim_inactive_code
    }

    /// The end of the range Tab replaces for the listed item `item`, when the server gave one (`replaceRangeTab`).
    pub fn tab_end(&self, item: &lsp_types::CompletionItem, caret: usize) -> Option<usize> {
        let listed = self.listed.borrow();
        let host = listed.items.get(item.data.as_ref()?.as_u64()? as usize)?;
        let end = offset_of(listed.text.as_ref()?, host.replace_range_tab?.end);
        Some(if end < listed.offset { end } else { end + caret.saturating_sub(listed.offset) })
    }

    /// Code Completion > Insert parentheses automatically.
    fn parens(&self) -> bool {
        let host = &self.backend.host;
        let read = |s: &ide_core::settings::Settings| s.editor.completion.insert_parentheses;
        match host.project(&self.backend.window) {
            Ok(project) => project.settings.read_effective(read),
            Err(_) => host.global_settings.read_effective(read),
        }
    }

    /// Code Completion > Show the parameter info popup in N ms: the delay of the automatic popup, none when it is off.
    pub fn parameter_info_delay(&self) -> Option<std::time::Duration> {
        let host = &self.backend.host;
        let read = |s: &ide_core::settings::Settings| {
            let c = &s.editor.completion;
            c.parameter_info.then_some(c.parameter_info_delay)
        };
        let ms = match host.project(&self.backend.window) {
            Ok(project) => project.settings.read_effective(read),
            Err(_) => host.global_settings.read_effective(read),
        };
        ms.map(|ms| std::time::Duration::from_millis(ms.into()))
    }

    /// An item whose server inserts it (kotlin-lsp: empty text and a command): runs the command, whose edit
    /// comes back as `workspace/applyEdit` and reaches the editor through DocSync. True when it is a call with arguments.
    pub fn accepted(&self, data: Option<usize>, cx: &mut App) -> bool {
        let item = {
            let listed = self.listed.borrow();
            let item = data.and_then(|n| listed.items.get(n)).cloned();
            item.zip(listed.text.as_ref().map(Rope::len))
        };
        let Some((item, len)) = item else { return false };
        let Some(command) = item.command.clone().filter(|_| server_inserts(&item)) else { return false };
        self.ask(&self.applying, len, cx, move |host, w, _, doc| async move {
            ide_host::ops::lsp::lsp_execute_command(&host, &w, doc, command).await
        })
        .detach();
        takes_arguments(&item)
    }

    /// The edits of listed item `index` (vtsls' auto-import), accepted before its resolve answered; `None` when the
    /// server has nothing to resolve. Asked once the host holds the text, with whatever was typed after the item.
    pub fn resolve_accepted(&self, index: usize, cx: &mut App) -> Option<Task<Result<Vec<ide_core::TextEdit>>>> {
        let item = self.listed.borrow().items.get(index).filter(|i| i.data.is_some()).cloned()?;
        Some(self.ask_at(&self.resolving, None, cx, move |host, w, _, doc| async move {
            ide_host::ops::lsp::lsp_resolve_completion(&host, &w, doc, item).await.map(|i| i.additional_edits)
        }))
    }

    /// Drops the last completion list (server data, a text snapshot) once its menu has been shown and is gone.
    pub fn menu_is_open(&self, open: bool) {
        if open {
            self.shown.set(true);
        } else if self.shown.replace(false) {
            self.templates_only.set(false);
            self.remainder.take();
            *self.listed.borrow_mut() = Listed::default();
            self.extras.0.borrow_mut().clear();
        }
    }

    /// `python`: the document is Python (its language never changes once open).
    pub fn new(
        view: WeakEntity<DocView>,
        doc: DocId,
        python: bool,
        backend: Backend,
        intel: Entity<Intel>,
        debugger: Entity<crate::debugger::debug::Debugger>,
    ) -> Rc<Self> {
        Rc::new(Self {
            view,
            doc,
            backend,
            intel,
            debugger,
            extras: Rc::default(),
            completion: Slot::default(),
            remainder: Rc::default(),
            hover: Slot::default(),
            appending: Slot::default(),
            inline: Slot::default(),
            inline_backoff: Rc::default(),
            help: Slot::default(),
            definition: Slot::default(),
            action: Slot::default(),
            usages: Slot::default(),
            typing: Slot::default(),
            definitions: Rc::default(),
            note: Rc::default(),
            listed: Rc::default(),
            shown: Cell::new(false),
            resolving: Slot::default(),
            applying: Slot::default(),
            triggers: Rc::default(),
            asking_triggers: Slot::default(),
            templates_only: Cell::new(false),
            project_names: Cell::new(None),
            asking: Default::default(),
            only: Cell::new(None),
            limited: Cell::new(None),
            refusal: Default::default(),
            outdated: RefCell::default(),
            cargo_manifest: Cell::new(false),
            pom: Cell::new(false),
            rust: Cell::new(false),
            python,
            cpp: RefCell::default(),
        })
    }

    pub fn intel(&self) -> &Entity<Intel> {
        &self.intel
    }

    /// Hands the providers to the editor. Cmd-click and F12 end in `show_document`.
    pub fn install(self: &Rc<Self>, state: &mut gpui_kit::component::input::EditorState) {
        let lsp = state.lsp_mut();
        lsp.completion_provider = Some(self.clone());
        lsp.hover_provider = Some(self.clone());
        lsp.definition_provider = Some(self.clone());
        let me = self.clone();
        lsp.show_document = Some(Rc::new(move |params, window, cx| {
            use crate::code::doclinks::Target;
            match crate::code::doclinks::followed(params.uri.as_str()) {
                Some(Target::Url(url)) => {
                    gpui_kit::component::open_link(&url, window, cx);
                    return true;
                }
                Some(Target::Missing(name)) => {
                    let text = crate::app::locale::message("Cannot find file '{file}'", "file", &name);
                    me.view.update(cx, |v, cx| v.say(crate::ui::prompt::Level::Error, text, cx)).ok();
                    return true;
                }
                _ => {}
            }
            let several: Vec<Location> = me.definitions.borrow().clone();
            let at = params.selection.map(|r| Pos::new(r.start.line, r.start.character));
            // A link to a file without a place in it leaves the caret of an open editor alone.
            let at = at.filter(|at| !several.is_empty() || *at != Pos::new(0, 0));
            // A library target is no file: its URI travels as the path and opens as a virtual document.
            let (target, at) = match several.as_slice() {
                [one] if one.uri.is_some() => (one.path.to_path_buf(), Some(one.range.start)),
                _ => (path_of(&params.uri), at),
            };
            let items: Vec<(String, PathBuf, Pos)> = several
                .iter()
                .map(|l| {
                    let label = match l.path.is_dir() {
                        true => l.path.display().to_string(),
                        false => format!("{}:{}", l.path.display(), l.range.start.line + 1),
                    };
                    (label, l.path.to_path_buf(), l.range.start)
                })
                .collect();
            let note = me.note.get();
            me.intel.update(cx, |intel, cx| match (items.len() > 1, at) {
                (true, _) => intel.pick(note.unwrap_or("Definitions"), items, cx),
                (false, at) => intel.open(target, at, cx),
            });
            if let Some(note) = note.filter(|_| several.len() == 1) {
                let text = crate::app::locale::text(note).to_string();
                me.view.update(cx, |v, cx| v.say(crate::ui::prompt::Level::Info, text, cx)).ok();
            }
            true
        }));
    }

    /// Waits until the host holds exactly the text the request was made on.
    /// Waits until the host holds the text of `len` bytes; `None`: whatever text the editor has by then.
    async fn synced(view: &WeakEntity<DocView>, len: Option<usize>, cx: &mut AsyncApp) -> bool {
        for _ in 0..HOST_TEXT_POLLS {
            match view.read_with(cx, |v, _| v.sync_state(len.unwrap_or_else(|| v.sync_len()))) {
                Ok(Some(true)) => return true,
                Ok(Some(false)) => cx.background_executor().timer(HOST_TEXT_POLL).await,
                _ => return false,
            }
        }
        false
    }

    /// Runs a host call on the text of `len` bytes once the host has it.
    /// Shows `items` as the diagnostics `source` reports for `path`, as if the host had raised them.
    pub fn publish(&self, path: PathBuf, source: &str, items: Vec<ide_core::Diagnostic>, cx: &mut App) {
        let source = source.to_owned();
        self.backend
            .events
            .update(cx, |_, cx| cx.emit(BackendEvent::Ide(IdeEvent::Diagnostics { path: path.into(), source, items })));
    }

    /// Asks the servers which characters open the list, unless the language has its own.
    pub fn learn_triggers(&self, language: &str, cx: &mut App) {
        if has_own_triggers(language) || self.asking_triggers.0.get().is_some() {
            return;
        }
        let ask = self.ask_at(&self.asking_triggers, None, cx, |host, w, _, doc| async move {
            ide_host::ops::lsp::lsp_completion_triggers(&host, &w, doc).await
        });
        let known = self.triggers.clone();
        cx.spawn(async move |_| {
            // None yet: the server is still to start.
            if let Ok(found) = ask.await
                && !found.is_empty()
            {
                *known.borrow_mut() = Some(found);
            }
        })
        .detach();
    }

    pub fn ask<T, F>(
        &self,
        slot: &Slot,
        len: usize,
        cx: &mut App,
        call: impl FnOnce(Arc<Host>, Arc<str>, RequestId, DocId) -> F + Send + 'static,
    ) -> Task<Result<T>>
    where
        T: Send + 'static,
        F: Future<Output = ide_core::IdeResult<T>> + Send + 'static,
    {
        self.ask_at(slot, Some(len), cx, call)
    }

    fn ask_at<T, F>(
        &self,
        slot: &Slot,
        len: Option<usize>,
        cx: &mut App,
        call: impl FnOnce(Arc<Host>, Arc<str>, RequestId, DocId) -> F + Send + 'static,
    ) -> Task<Result<T>>
    where
        T: Send + 'static,
        F: Future<Output = ide_core::IdeResult<T>> + Send + 'static,
    {
        let (view, backend, doc) = (self.view.clone(), self.backend.clone(), self.doc);
        let guard = slot.begin(&backend.host);
        cx.spawn(async move |cx| {
            if !Self::synced(&view, len, cx).await {
                return Err(ide_core::IdeError::cancelled().into());
            }
            let id = guard.id;
            let task = cx.update(|cx| backend.call_trusted(cx, move |host, w| call(host, w, id, doc)));
            let result = task.await;
            guard.finish();
            Ok(result?)
        })
    }
}

/// What the place `offset` adds to `language` for the live templates.
pub fn template_context(language: &str, text: &Rope, offset: usize) -> Option<&'static str> {
    match language {
        "http" => {
            crate::http::httpedit::starts_request(&text.to_string(), offset).then_some(crate::http::httpedit::REQUEST)
        }
        "python" => crate::edit::snippets::templates::python_context(&text.to_string(), offset),
        _ => None,
    }
}

/// `Site::go_return` at `offset`, when a Go postfix key is typed there.
pub fn go_return(backend: &Backend, language: &str, text: &Rope, offset: usize, cx: &App) -> Task<Option<String>> {
    if language != "go"
        || crate::edit::snippets::templates::postfix_target(&text_before(text, offset), language).is_none()
    {
        return Task::ready(None);
    }
    let text = text.to_string();
    let task = backend.call(cx, move |host, _| async move { Ok(host.syntax().go_error_return(&text, offset)) });
    cx.spawn(async move |_| task.await.ok().flatten())
}

/// What the templates add to the list at `offset`: live templates by the word before it, postfix templates after a dot.
fn template_rows(
    view: &WeakEntity<DocView>,
    config: &Path,
    text: &Rope,
    offset: usize,
    only_templates: bool,
    go_return: Option<&str>,
    cx: &mut AsyncApp,
) -> Vec<crate::edit::snippets::templates::Row> {
    use crate::edit::snippets::templates as t;
    let Ok((language, path, unit, in_code)) = view.read_with(cx, |v, cx| {
        (v.language.clone(), v.path.to_string_lossy().into_owned(), v.indent.unit(), in_code(v.state.read(cx), offset))
    }) else {
        return Vec::new();
    };
    let user = t::User::load(config);
    let before = text_before(text, offset);
    let context = template_context(&language, text, offset);
    let site = t::Site { before: &before, language: &language, path: &path, in_code, context, unit: &unit, go_return };
    let after_dot = t::word_before(before.rsplit('\n').next().unwrap_or(""))
        .map_or(before.ends_with('.'), |w| before[..before.len() - w.len()].ends_with('.'));
    // After a dot, Insert Live Template lists the postfix templates that fit the expression.
    let postfix = if after_dot { t::postfix_rows(&site, &user, only_templates) } else { Vec::new() };
    if postfix.is_empty() && (only_templates || (!after_dot && user.live.show_in_completion)) {
        t::live_rows(&site, &user, false)
    } else {
        postfix
    }
}

/// Languages whose completion opens on the characters `is_completion_trigger` names itself. Their servers declare more
/// (pyright `[`, clangd `<`), which would open the list in the middle of ordinary typing.
fn has_own_triggers(language: &str) -> bool {
    const LANGUAGES: &str = "c cpp objective-c objective-cpp csharp fsharp razor java kotlin scala groovy gsp jsp go \
        gohtml rust python ruby erb php blade twig javascript javascriptreact typescript typescriptreact vue svelte \
        astro html css scss less sass xml json jsonc yaml toml properties sql swift dart markdown mdx";
    LANGUAGES.split_whitespace().any(|own| own == language)
}

impl Provider {
    /// Asks plugins for more about the documentation in `source`, and puts it under `shown` while that is on screen.
    fn append_hover(
        self: Rc<Self>,
        (revision, markup): (u32, ide_lsp::types::Markup),
        shown: lsp_types::Hover,
        cx: &mut App,
    ) {
        let Some(state) = self.view.upgrade().map(|v| v.read(cx).state.downgrade()) else { return };
        let on_screen = {
            let shown = shown.clone();
            move |s: &gpui_kit::component::input::EditorState| {
                s.hover_popover().is_some_and(|p| p.hover.contents == shown.contents)
            }
        };
        cx.spawn(async move |cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(20)).await;
            if !state.read_with(cx, |s, _| on_screen(s)).unwrap_or(false) {
                return;
            }
            let ask = cx.update(|cx| {
                self.ask_at(&self.appending, None, cx, move |host, w, id, doc| async move {
                    ide_host::ops::lsp::lsp_hover_append(&host, &w, id, doc, revision, markup).await
                })
            });
            let Ok(more) = ask.await else { return };
            let hover = appended(shown, &more);
            state
                .update(cx, |s, cx| {
                    if !more.is_empty() && on_screen(s) {
                        s.replace_hover(Some(hover), cx);
                    }
                })
                .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::completion::label_columns;
    use super::{
        Path, PathBuf, Pos, Rope, ServerStatus, Severity, diags_in, include_span, is_c_family, offset_of, path_of,
        pick_item, pos_at, server_text, shift, uri_of,
    };

    #[test]
    fn the_path_of_an_include_line_is_its_link() {
        let line = "#include \"geo/lib.h\" // the shapes";
        assert_eq!(include_span(line).map(|r| &line[r]), Some("\"geo/lib.h\""));
        let line = "  #  include_next <vector>";
        assert_eq!(include_span(line).map(|r| &line[r]), Some("<vector>"));
        assert_eq!(include_span("#import <Foundation/Foundation.h>").map(|r| r.len()), Some(25));
        assert_eq!(include_span("#define INCLUDE \"x\""), None);
        assert_eq!(include_span("#include MACRO_HEADER"), None);
        assert!(is_c_family(Path::new("a/lib.hpp")) && !is_c_family(Path::new("a/lib.rs")));
    }

    #[test]
    fn a_rust_completion_names_the_module_it_is_imported_from() {
        let columns = |label: &str, detail: &str, description: &str| {
            let item = serde_json::json!({
                "label": label, "labelDetail": detail, "labelDescription": description, "detail": null, "kind": "struct",
                "documentation": null, "preselect": false, "deprecated": false, "insertText": label, "isSnippet": false,
                "additionalEdits": [], "commitCharacters": [], "server": 1,
            });
            let (detail, description) = label_columns(&serde_json::from_value(item).unwrap());
            (detail.unwrap_or_default(), description.unwrap_or_default())
        };
        let own = |d: &str, t: &str| (d.to_owned(), t.to_owned());
        assert_eq!(columns("Duration", " (use std::time::Duration)", "Duration"), own("", "std::time"));
        assert_eq!(columns("HashMap", "(use std::collections::HashMap)", "HashMap<K, V>"), own("", "std::collections"));
        assert_eq!(
            columns("write_str", "(…) (use std::fmt::Write)", "fn(&mut self, &str)"),
            own("(…)", "fn(&mut self, &str) (std::fmt::Write)")
        );
        assert_eq!(columns("push", "(…)", "fn(&mut self, T)"), own("(…)", "fn(&mut self, T)"));
    }

    #[test]
    fn a_picked_row_shows_the_line_and_the_file_not_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("shapes.rs");
        std::fs::write(&file, "mod a;\n    impl Shape for Circle {\n").unwrap();
        let item = pick_item("/full/path:2", &file, Pos::new(1, 4));
        assert_eq!((item.label.as_str(), item.detail.as_str()), ("impl Shape for Circle {", "shapes.rs:2"));
        assert_eq!(pick_item("kept", &dir.path().join("none.rs"), Pos::new(0, 0)).label, "kept");
    }

    #[test]
    fn positions_count_utf16_units() {
        let text = Rope::from("a\u{1F600}b\n\u{1F600}x");
        let b = "a\u{1F600}".len();
        assert_eq!(pos_at(&text, b), Pos::new(0, 3));
        assert_eq!(offset_of(&text, Pos::new(0, 3)), b);
        let x = "a\u{1F600}b\n\u{1F600}".len();
        assert_eq!(pos_at(&text, x), Pos::new(1, 2));
        assert_eq!(offset_of(&text, Pos::new(1, 2)), x);
        assert_eq!(offset_of(&text, Pos::new(1, 99)), text.len());
        assert_eq!(offset_of(&text, Pos::new(9, 0)), "a\u{1F600}b\n".len());
        // The middle of a surrogate pair rounds up to the end of the character.
        assert_eq!(offset_of(&text, Pos::new(0, 2)), b);
    }

    #[test]
    fn parentheses_follow_the_setting() {
        let item = ide_lsp::types::CompletionItem {
            label: "len".into(),
            label_detail: None,
            label_description: None,
            detail: Some("fn(&self) -> usize".into()),
            kind: Some(ide_lsp::types::CompletionKind::Method),
            documentation: None,
            sort_text: None,
            filter_text: None,
            preselect: false,
            deprecated: false,
            insert_text: "len".into(),
            is_snippet: false,
            replace_range: None,
            replace_range_tab: None,
            additional_edits: Vec::new(),
            commit_characters: Vec::new(),
            command: None,
            data: None,
            server: ide_core::ServerId(0),
            distance: None,
        };
        let text = Rope::from("x.le");
        assert_eq!(super::insertion(&item, &text, 4, true).1.text, "len()");
        assert_eq!(super::insertion(&item, &text, 4, false).1.text, "len");
        let derive =
            ide_lsp::types::CompletionItem { insert_text: "Debug".into(), detail: Some("macro Debug".into()), ..item };
        assert_eq!(super::insertion(&derive, &text, 4, true).1.text, "Debug", "a macro takes none");
    }

    #[test]
    fn hover_carries_the_diagnostics() {
        let md = lsp_types::Hover {
            contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value: "fn f()".into(),
            }),
            range: None,
        };
        let text = |h: Option<lsp_types::Hover>| match h.unwrap().contents {
            lsp_types::HoverContents::Markup(m) => m.value,
            _ => unreachable!(),
        };
        assert_eq!(text(super::with_diagnostics(Some(md.clone()), &["bad".into()])), "bad\n\n---\n\nfn f()");
        assert_eq!(text(super::with_diagnostics(None, &["bad".into(), "worse".into()])), "bad\n\nworse");
        assert!(super::with_diagnostics(None, &[]).is_none());
    }

    fn bare(label: &str) -> ide_lsp::types::CompletionItem {
        ide_lsp::types::CompletionItem {
            label: label.into(),
            label_detail: None,
            label_description: None,
            detail: None,
            kind: None,
            documentation: None,
            sort_text: None,
            filter_text: None,
            preselect: false,
            deprecated: false,
            insert_text: label.into(),
            is_snippet: false,
            replace_range: None,
            replace_range_tab: None,
            additional_edits: Vec::new(),
            commit_characters: Vec::new(),
            command: None,
            data: None,
            server: ide_core::ServerId(0),
            distance: None,
        }
    }

    #[test]
    fn equal_matches_go_by_the_servers_rank_then_the_nearest_declaration() {
        use ide_lsp::types::CompletionKind::{Function, Variable};
        let item = |label: &str, sort: Option<&str>, distance, kind| ide_lsp::types::CompletionItem {
            sort_text: sort.map(Into::into),
            distance,
            kind: Some(kind),
            ..bare(label)
        };
        let ranked = |items: Vec<ide_lsp::types::CompletionItem>| {
            let items = items.into_iter().map(|i| (0, "va".to_owned(), i)).collect();
            super::rank(items).into_iter().map(|i| i.label).collect::<Vec<_>>()
        };
        // basedpyright: one bucket for all names, a later one for the library's.
        let python = vec![
            item("value_far", Some("12.9999.value_far"), Some(90), Variable),
            item("vars", Some("15.9999.vars"), Some(0), Function),
            item("value_unknown", Some("12.9999.value_unknown"), None, Variable),
            item("value_near", Some("12.9999.value_near"), Some(2), Variable),
        ];
        assert_eq!(ranked(python), ["value_near", "value_far", "value_unknown", "vars"]);
        // rust-analyzer's own ranking stays; without one, values go before callables.
        let rust =
            vec![item("vac", Some("7fffffff"), Some(1), Variable), item("vab", Some("7ffffff2"), None, Function)];
        assert_eq!(ranked(rust), ["vab", "vac"]);
        assert_eq!(ranked(vec![item("vaa", None, None, Function), item("vab", None, None, Variable)]), ["vab", "vaa"]);
    }

    #[test]
    fn matched_letters_are_found_behind_the_trigger_dot() {
        let item = |label: &str| lsp_types::CompletionItem { label: label.into(), ..Default::default() };
        assert_eq!(super::highlight(".ti", &item("time")), vec![0..2]);
        assert_eq!(super::highlight("date.ti", &item("time")), vec![0..2]);
        assert_eq!(super::highlight(".ti", &item("timezoneOffset")), vec![0..2]);
        assert_eq!(super::highlight(".gY", &item("getYear")), vec![0..1, 3..4]);
        assert!(super::highlight(".", &item("time")).is_empty());
    }

    #[test]
    fn every_completion_kind_but_the_keyword_has_an_icon() {
        use lsp_types::CompletionItemKind as K;
        for n in 1..=25 {
            let kind: K = serde_json::from_value(n.into()).unwrap();
            let name = super::completion::kind_icon_name(kind);
            assert_eq!(name.is_empty(), kind == K::KEYWORD, "{kind:?}");
            assert!(name.is_empty() || crate::ui::icons::known(name), "{kind:?} -> {name}");
        }
    }

    #[test]
    fn a_row_without_a_kind_gets_a_function_or_variable_icon() {
        let mut call = bare("rangeTo");
        call.label_detail = Some("(that: Date)".into());
        let mut plain = bare("x");
        plain.detail = Some("ClosedRange<Date>".into());
        assert_eq!(
            super::lsp_item(&call, &Rope::from("a."), 2, 0, true).kind,
            Some(lsp_types::CompletionItemKind::FUNCTION)
        );
        assert_eq!(
            super::lsp_item(&plain, &Rope::from("a."), 2, 0, true).kind,
            Some(lsp_types::CompletionItemKind::VARIABLE)
        );
        let mut kinded = bare("k");
        kinded.kind = Some(ide_lsp::types::CompletionKind::Class);
        assert_eq!(
            super::lsp_item(&kinded, &Rope::from("a."), 2, 0, true).kind,
            Some(lsp_types::CompletionItemKind::CLASS)
        );
    }

    #[test]
    fn identical_items_are_listed_once() {
        let mut one = bare("takeIf");
        one.detail = Some("(predicate: (T) -> Boolean): T?".into());
        let mut other = one.clone();
        other.detail = None;
        let mut items = vec![one.clone(), one.clone(), other];
        super::without_duplicates(&mut items);
        assert_eq!(items.len(), 2);
    }

    #[test]
    fn namesakes_with_distinct_resolve_data_keep_their_order() {
        let mut first = bare("Button");
        first.data = Some(serde_json::json!({"module": "mod_one"}));
        let mut second = first.clone();
        second.data = Some(serde_json::json!({"module": "mod_two"}));
        let mut items = vec![first.clone(), first.clone(), second.clone()];
        super::without_duplicates(&mut items);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].data, first.data);
        assert_eq!(items[1].data, second.data);
    }

    #[test]
    fn completion_items_keep_kind_documentation_and_commit_characters() {
        let item = ide_lsp::types::CompletionItem {
            label: "len".into(),
            label_detail: None,
            label_description: None,
            detail: Some("fn() -> usize".into()),
            kind: Some(ide_lsp::types::CompletionKind::Method),
            documentation: Some(ide_lsp::types::Markup { kind: "markdown".into(), value: "Length.".into() }),
            sort_text: None,
            filter_text: None,
            preselect: false,
            deprecated: true,
            insert_text: "len".into(),
            is_snippet: false,
            replace_range: None,
            replace_range_tab: None,
            additional_edits: Vec::new(),
            commit_characters: vec![".".into()],
            command: None,
            data: None,
            server: ide_core::ServerId(0),
            distance: None,
        };
        let got = super::lsp_item(&item, &Rope::from("x.le"), 4, 0, true);
        assert_eq!(got.kind, Some(lsp_types::CompletionItemKind::METHOD));
        assert_eq!(got.deprecated, Some(true));
        assert_eq!(got.commit_characters, Some(vec![".".to_owned()]));
        let Some(lsp_types::Documentation::MarkupContent(doc)) = got.documentation else { panic!("no documentation") };
        assert_eq!(doc.value, "```\nfn() -> usize\n```\n\nLength.");
    }

    #[test]
    fn uris_round_trip() {
        let path = PathBuf::from("/tmp/my dir/\u{43F}\u{440}#1.rs");
        let uri = uri_of(&path).unwrap();
        assert_eq!(uri.as_str(), "file:///tmp/my%20dir/%D0%BF%D1%80%231.rs");
        assert_eq!(path_of(&uri), path);
    }

    /// The files of a Windows host, seen from another system: Go to Definition opens them.
    #[cfg(not(windows))]
    #[test]
    fn paths_of_a_windows_host_round_trip() {
        let path = Path::new("C:/src/my app/a.rs");
        let uri = uri_of(path).unwrap();
        assert_eq!(uri.as_str(), "file:///C:/src/my%20app/a.rs");
        assert_eq!(path_of(&uri), path);
    }

    /// A drive or a share survives the round trip: Go to Definition with one target opens it.
    #[cfg(windows)]
    #[test]
    fn windows_paths_round_trip() {
        for (path, uri) in
            [(r"C:\p\a b.rs", "file:///C:/p/a%20b.rs"), (r"\\server\share\p\a.rs", "file://server/share/p/a.rs")]
        {
            let got = uri_of(Path::new(path)).unwrap();
            assert_eq!(got.as_str(), uri);
            assert_eq!(path_of(&got), Path::new(path));
        }
    }

    #[test]
    fn ranges_follow_edits() {
        // "abc" -> "aXbc": an insert at 1
        assert_eq!(shift(3..5, 1, 1, 2), 4..6);
        assert_eq!(shift(0..1, 1, 1, 2), 0..1);
        assert_eq!(shift(0..5, 1, 1, 2), 0..6);
        // a deletion over the end of the range
        assert_eq!(shift(2..6, 4, 8, 4), 2..4);
        assert_eq!(shift(10..12, 4, 8, 4), 6..8);
    }

    #[test]
    fn diagnostics_become_byte_ranges() {
        let text = Rope::from("\u{1F600}x\ny");
        let d = |l, c, l2, c2| ide_core::Diagnostic {
            range: ide_core::Range::new(Pos::new(l, c), Pos::new(l2, c2)),
            severity: Severity::Error,
            message: "m".into(),
            source: None,
            code: None,
            unnecessary: false,
            deprecated: false,
            server: None,
        };
        let got = diags_in(&text, &[d(1, 0, 1, 0), d(0, 2, 0, 3)]);
        assert_eq!(got.iter().map(|d| d.range.clone()).collect::<Vec<_>>(), [4..5, 6..7]);
    }

    #[test]
    fn server_state_is_spelled_out() {
        assert_eq!(server_text("rust-analyzer", ServerStatus::Ready, Some("x")), "rust-analyzer: ready");
        assert_eq!(
            server_text("gopls", ServerStatus::Missing, Some("not installed")),
            "gopls: missing (not installed)"
        );
        assert_eq!(server_text("a", ServerStatus::Starting, None), "a: starting");
    }
}
