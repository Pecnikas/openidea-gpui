//! The debugger: sessions fed by `IdeEvent::Debug`, the stopped location, frames, variables, watches, the
//! console, and the Debug tool window. One [`Debugger`] entity (a global, like `Intel`) holds the state; the
//! editor draws its gutter from it and the title bar starts sessions through it.
//!
//! Stepping, resuming and the other session keys are global actions handled here, so the workspace needs
//! no wiring of its own. Starting needs a trusted project; a failed start shows the host's message.

mod arrays;
mod coroutines;
mod deadlocks;
mod dotnettests;
mod edit;
mod evaluate;
mod gutter;
mod hotswap;
mod lowlevel;
mod menu;
mod panel;
mod start;
mod stepping;

pub use gutter::{edit_breakpoint, install_gutter, open_breakpoints};
pub use hotswap::{HotSwapAfter, hot_swap_after};
use menu::{
    ADD_INLINE, ADD_WATCH, CLEAR_FILTER, DOTNET_COUNTERS, DOTNET_HEAP, EDIT_INLINE, MARK_OBJECT, PICK_THREAD, PIN,
    RAW_VIEW, SHOW_INSTANCES, TARGET, TRACE_CHAIN, TYPE_SOURCE, VIEW_TABLE, WATCH_DOWN, WATCH_UP,
};
pub use menu::{DbgMenu, EVALUATE, menu_rows};
use panel::first_frame;
pub use panel::{DebugPanel, DebugTab, VarRow, thread_title, watch_label};
pub use start::attach;
use start::missing_tool;

use crate::backend::{Backend, BackendEvent};
use crate::code::lsp::Intel;
use crate::debugger::bpdialog::BreakpointsDialog;
use crate::debugger::breakpoints::{Breakpoints, InlineWatch, Verified};
use crate::debugger::dbgdata::{self, Frame, Saved};
use crate::debugger::exprfield::{ExprEvent, ExprField};
use crate::exec::launch;
use crate::exec::links::Link;
use crate::exec::run::Run;
use crate::lang::go::goroutines;
use crate::lang::jvm::java::javadebug::Module;
use crate::shell::ctxmenu::tip;
use crate::shell::workspace::{ToolId, Workspace};
use crate::ui::ctxpop::{self, Row};
use crate::ui::icons;
use crate::ui::prompt::Level;
use crate::ui::theme;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{EditorState, Input, InputEvent, InputState, LineDecoration, LineDecorationProvider};
use gpui_kit::component::{Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DebugSessionId, IdeError, IdeEvent, IdeResult, Pos};
use ide_dap::{DebugCapabilities, StackFrame, StepInTarget, StepKind, ThreadInfo, Variable};
use ide_host::ops;
use ide_lsp::jdtls::JavaBuildStatus;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
mod gotarget;
mod inline;
mod jvm;
mod marks;
mod memory;
mod pins;
mod snapshot;
mod streams;
mod typesource;
mod xcode;
pub(crate) use xcode::translated as xcode_reason;

pub use arrays::{ArrayView, tab_key as array_tab_key};
pub use evaluate::{EvaluateBox, open_evaluate};
pub use memory::{Dump, DumpThread, Memory, StackLine, find_source, parse_dump, size, stack_line};

const RESTRICTED: &str = "Debugging is off in restricted mode. Trust the project to debug.";
const MAX_CONSOLE: usize = 2000;
const MAX_ROWS: usize = 400;
/// Stops these sessions and waits until the host no longer lists them; gives up after `STOP_GRACE`.
async fn stop_and_wait(host: &ide_host::Host, window: &str, ids: &[DebugSessionId]) -> IdeResult<()> {
    if ids.is_empty() {
        return Ok(());
    }
    for id in ids {
        ops::debug::debug_stop(host, *id).await.ok();
    }
    let end = tokio::time::Instant::now() + STOP_GRACE;
    while ops::debug::debug_sessions(host, window)?.iter().any(|s| ids.contains(&s.id)) {
        if tokio::time::Instant::now() >= end {
            return Err(IdeError::unavailable("the previous session did not stop in time"));
        }
        tokio::time::sleep(ENDED_POLL).await;
    }
    Ok(())
}

/// The time between two looks at whether a session or a process has ended.
const ENDED_POLL: std::time::Duration = std::time::Duration::from_millis(50);
/// How long a program that blocks the build gets to end before it is killed.
const DEBUGGEE_GRACE: std::time::Duration = std::time::Duration::from_secs(3);
const STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(15);

/// How long the program of an ended session may take to exit before a new session of it kills it, as long as after a
/// Stop.
const EXIT_GRACE: std::time::Duration = std::time::Duration::from_secs(10);

actions!(
    debug,
    [
        OpenHeapSnapshot,
        ToggleBreakpoint,
        ToggleFieldWatchpoint,
        ToggleMethodBreakpoint,
        StartDebug,
        AttachToProcess,
        StepOver,
        StepInto,
        StepOut,
        Resume,
        PauseDebug,
        StopDebug,
        RunToCursor,
        SetNextStatement,
        RerunDebug,
        ViewBreakpoints,
        ShowExecutionPoint,
        EvaluateDialog,
        AddInlineWatch,
        MoveWatchUp,
        MoveWatchDown,
        MarkObject,
        PinToTop,
        ViewAsTable,
        ReloadChangedClasses
    ]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThreadState {
    Running,
    Suspended,
    AtBreakpoint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Out,
    Err,
    Info,
    Echo,
}

#[derive(Clone, Debug)]
pub struct Line {
    pub text: String,
    pub kind: Kind,
    open: bool,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub value: String,
    pub type_name: Option<String>,
    pub reference: i64,
    pub children: Option<Vec<Node>>,
    pub open: bool,
    /// Where the value is stored (DAP `memoryReference`): the Memory tab reads there.
    pub memory: Option<String>,
    /// The adapter's name of a variable listed under another one (a map entry's `key` and `value`): requests about
    /// it name this.
    pub variable: Option<String>,
    pub evaluate_name: Option<String>,
    pub read_only: bool,
    /// `(3, 4) float64` of a Python array; empty when it has none, `None` before it was asked for.
    pub shape: Option<String>,
}

impl Node {
    fn from(v: Variable) -> Self {
        Self {
            name: v.name,
            value: v.value,
            type_name: v.type_name,
            reference: v.variables_reference,
            children: None,
            open: false,
            memory: v.memory_reference,
            evaluate_name: v.evaluate_name,
            read_only: v.read_only,
            variable: None,
            shape: None,
        }
    }

    fn text(name: &str, value: String) -> Self {
        Self {
            name: name.to_owned(),
            value,
            type_name: None,
            reference: 0,
            children: None,
            open: false,
            memory: None,
            variable: None,
            evaluate_name: None,
            read_only: true,
            shape: None,
        }
    }

    /// The name the adapter knows the variable by.
    fn adapter_name(&self) -> &str {
        self.variable.as_deref().unwrap_or(&self.name)
    }
}

/// What a breakpoint or exception stop does besides selecting the stopped session (Debugger page).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OnStop {
    /// Bring the Debug tool window to the front.
    pub show: bool,
    /// Bring the IDE's window to the front of the other applications.
    pub focus_app: bool,
    /// Switch the Debug window to Threads & Variables.
    pub variables: bool,
}

impl OnStop {
    pub fn of(settings: &ide_core::workflow_settings::DebuggerSettings) -> Self {
        Self {
            show: settings.show_on_breakpoint,
            focus_app: settings.focus_app_on_breakpoint,
            variables: settings.variables_on_breakpoint,
        }
    }
}

/// Sort values alphabetically: by name, numbers in names (`[2]`, `[10]`) by their value.
pub fn sort_by_name(nodes: &mut [Node]) {
    fn key(name: &str) -> Vec<(bool, u128, String)> {
        let mut out = Vec::new();
        let mut chars = name.chars().peekable();
        while let Some(&c) = chars.peek() {
            let digit = c.is_ascii_digit();
            let mut run = String::new();
            while let Some(&c) = chars.peek().filter(|c| c.is_ascii_digit() == digit) {
                run.push(c);
                chars.next();
            }
            let number = if digit { run.parse().unwrap_or(u128::MAX) } else { 0 };
            out.push((digit, number, if digit { String::new() } else { run.to_lowercase() }));
        }
        out
    }
    nodes.sort_by_cached_key(|n| key(&n.name));
}

/// A map's entry is a `(K, V)` pair: its two fields read as the key and the value.
fn label_entry(children: &mut [Node]) {
    if let [key, value] = children {
        key.variable = Some(std::mem::replace(&mut key.name, "key".into()));
        value.variable = Some(std::mem::replace(&mut value.name, "value".into()));
    }
}

fn node_at<'a>(nodes: &'a mut [Node], path: &[usize]) -> Option<&'a mut Node> {
    let (first, rest) = path.split_first()?;
    let node = nodes.get_mut(*first)?;
    if rest.is_empty() { Some(node) } else { node_at(node.children.as_deref_mut()?, rest) }
}

fn node_in<'a>(nodes: &'a [Node], path: &[usize]) -> Option<&'a Node> {
    let (first, rest) = path.split_first()?;
    let node = nodes.get(*first)?;
    if rest.is_empty() { Some(node) } else { node_in(node.children.as_deref()?, rest) }
}

/// The visible rows of a lazy tree: path, depth and node. The fields in `pins` come first in their object.
pub fn flatten<'a>(nodes: &'a [Node], pins: &pins::Pins) -> Vec<(Vec<usize>, usize, &'a Node)> {
    type Names = std::collections::BTreeSet<String>;
    fn walk<'a>(
        nodes: &'a [Node],
        first: Option<&Names>,
        pins: &pins::Pins,
        path: &mut Vec<usize>,
        out: &mut Vec<(Vec<usize>, usize, &'a Node)>,
    ) {
        let mut order: Vec<(usize, &Node)> = nodes.iter().enumerate().collect();
        if let Some(first) = first {
            order.sort_by_key(|(_, n)| !first.contains(&n.name));
        }
        for (i, node) in order {
            if out.len() >= MAX_ROWS {
                return;
            }
            path.push(i);
            out.push((path.clone(), path.len() - 1, node));
            if node.open
                && let Some(children) = &node.children
            {
                let first = if path.len() > 1 { pins::pinned(pins, node) } else { None };
                walk(children, first, pins, path, out);
            }
            path.pop();
        }
    }
    let mut out = Vec::new();
    walk(nodes, None, pins, &mut Vec::new(), &mut out);
    out
}

/// A tab of the Debug tool window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTab {
    pub id: DebugSessionId,
    /// The session its close button ends: its own, or the launch it stands for.
    pub owner: DebugSessionId,
    pub name: String,
    /// The child processes' sessions, their names and depths, from 1.
    pub children: Vec<(DebugSessionId, String, usize)>,
}

type SessionGroup = (DebugSessionId, DebugSessionId, Vec<(DebugSessionId, usize)>);

/// The tabs of `sessions` (each with its parent): a session, the one its close button ends, and those below it. js-debug
/// runs a `page` in a browser as an empty session for the launch and a child for the page: the tab is the child's.
fn grouped_sessions(
    sessions: &[(DebugSessionId, Option<DebugSessionId>)],
    page: impl Fn(DebugSessionId) -> bool,
) -> Vec<SessionGroup> {
    let parent = |id| sessions.iter().find(|s| s.0 == id).and_then(|s| s.1);
    let is_shown = |id| sessions.iter().any(|s| s.0 == id);
    // A child whose launch is gone gets a tab instead of disappearing.
    let is_root = |id: DebugSessionId| parent(id).is_none_or(|p| !is_shown(p));
    let mut groups: Vec<SessionGroup> = Vec::new();
    for root in sessions.iter().map(|s| s.0).filter(|s| is_root(*s)) {
        let depth = |id| {
            let above = std::iter::successors(Some(id), |id| parent(*id)).take(sessions.len() + 1);
            above.enumerate().find(|(_, id)| *id == root).map(|(depth, _)| depth)
        };
        let below = sessions.iter().filter_map(|s| Some((s.0, depth(s.0).filter(|d| *d > 0)?)));
        let below: Vec<_> = below.collect();
        let pages: Vec<_> = below.iter().filter(|(_, depth)| *depth == 1).map(|(id, _)| *id).collect();
        if !pages.iter().any(|id| page(*id)) {
            groups.push((root, root, below));
            continue;
        }
        for page in pages {
            let above = |id| std::iter::successors(Some(id), |id| parent(*id)).take(sessions.len() + 1);
            let own = below.iter().filter(|(id, depth)| *depth > 1 && above(*id).any(|a| a == page));
            groups.push((page, root, own.map(|(id, depth)| (*id, depth - 1)).collect()));
        }
    }
    groups
}

struct Session {
    /// The session whose adapter started this one, for a process of its program.
    parent: Option<DebugSessionId>,
    flutter_ready: bool,
    flutter_service: Option<String>,
    id: DebugSessionId,
    name: String,
    adapter: String,
    running: bool,
    reason: String,
    thread: Option<i64>,
    /// The thread the last stop event named, why, and whether it stopped all the others.
    stopped: Option<(i64, String, bool)>,
    threads: Vec<ThreadInfo>,
    frames: Vec<StackFrame>,
    frame: usize,
    scopes: Vec<Node>,
    watches: Vec<Node>,
    console: Vec<Line>,
    exit: Option<i32>,
    /// The run configuration this session was started from, as it was when it started: Rerun starts that again.
    config: Option<ide_run::RunConfig>,
    stop_run: Option<crate::exec::run::StopAndroidRun>,
    /// The Maven or Gradle run whose JVM this session debugs: Stop ends it too, the end of one JVM does not.
    launch: Option<crate::exec::run::Launch>,
    /// Stop ends the test run too; a test host that is done leaves it running, to write its results.
    stop_tests: Option<dotnettests::StopTests>,
    /// The user stopped it: how its program exits says nothing.
    stop_asked: bool,
    /// The folder a Rust Single File session compiled into: removed with the session.
    rundir: Option<crate::exec::runtypes::RunDir>,
    /// The Java module the program was built from: HotSwap compiles it again.
    module: Option<Module>,
    /// Answers that arrive for a stop or frame the user has moved on from are dropped.
    epoch: u64,
    /// Stops so far; the goroutines' wait reasons are those of stop `waits.0`.
    stops: u64,
    waits: (u64, BTreeMap<i64, &'static str>),
    /// The stop `threads` were listed at; also read by a wait-reason lookup under way, which ends when it moves on.
    threads_stop: u64,
    /// The last stop whose threads were asked for.
    threads_asked: u64,
    current_stop: std::sync::Arc<std::sync::atomic::AtomicU64>,
    edit_pending: bool,
    /// Labels of JVM objects, by object id.
    marks: BTreeMap<String, String>,
}

impl Session {
    fn new(id: DebugSessionId) -> Self {
        Self {
            id,
            parent: None,
            name: format!("Session {}", id.0),
            adapter: String::new(),
            running: true,
            reason: String::new(),
            thread: None,
            stopped: None,
            threads: Vec::new(),
            frames: Vec::new(),
            frame: 0,
            scopes: Vec::new(),
            watches: Vec::new(),
            console: Vec::new(),
            exit: None,
            config: None,
            stop_run: None,
            launch: None,
            stop_tests: None,
            stop_asked: false,
            rundir: None,
            flutter_ready: false,
            flutter_service: None,
            module: None,
            epoch: 0,
            stops: 0,
            waits: (0, BTreeMap::new()),
            threads_stop: 0,
            threads_asked: 0,
            current_stop: Default::default(),
            edit_pending: false,
            marks: BTreeMap::new(),
        }
    }

    fn say(&mut self, kind: Kind, text: &str) {
        let mut pieces = text.split('\n').peekable();
        let mut first = true;
        while let Some(piece) = pieces.next() {
            let last = pieces.peek().is_none();
            if first && self.console.last().is_some_and(|l| l.open && l.kind == kind) {
                self.console.last_mut().expect("checked").text.push_str(piece);
            } else if !(last && piece.is_empty()) {
                self.console.push(Line { text: piece.to_owned(), kind, open: true });
            }
            if !last && let Some(l) = self.console.last_mut() {
                l.open = false;
            }
            first = false;
        }
        if self.console.len() > MAX_CONSOLE {
            self.console.drain(..self.console.len() - MAX_CONSOLE);
        }
    }

    fn clear_stop(&mut self) {
        self.running = true;
        self.frames.clear();
        self.scopes.clear();
        self.edit_pending = false;
        self.watches.clear();
        self.epoch += 1;
    }

    fn frame(&self) -> Option<&StackFrame> {
        self.frames.get(self.frame)
    }
}

/// The test JVMs of one Maven debug launch, which all listen on the same port one after another.
#[derive(Default)]
struct Forks {
    /// The wait for the next one to listen.
    waiting: std::cell::Cell<Option<ide_core::RequestId>>,
    attached: std::cell::Cell<bool>,
}

/// What is left of a session that ended: its console and how it exited.
pub struct Finished {
    pub name: String,
    pub(crate) config: Option<ide_run::RunConfig>,
    pub code: Option<i32>,
    pub console: Vec<Line>,
    /// Its run while that is still shutting down after a Stop, and what redraws the window when it ends.
    process: Option<(crate::exec::run::Launch, Option<Subscription>)>,
}

/// A debugger the host cannot find, and what can be done about it.
#[derive(Clone, Debug)]
pub struct Missing {
    pub tool: String,
    pub title: String,
    pub note: String,
    pub can_install: bool,
    pub installing: bool,
    request: Option<ide_core::RequestId>,
    retry: Option<Rc<(PathBuf, ide_run::RunConfig)>>,
    pub progress: Option<String>,
    pub error: Option<String>,
}

enum Started {
    /// The session, the Java module it debugs, and CodeLLDB when a Rust program fell back to lldb-dap without it.
    Session(DebugSessionId, Option<Module>, Option<Box<ide_tools::ToolInfo>>),
    Missing(Box<ide_tools::ToolInfo>),
}

/// Told the session a start began, `None` when the debugger attaches later (a build tool's JVM), or why it failed.
pub type DebugReport = Box<dyn FnOnce(Result<Option<DebugSessionId>, String>, &mut App)>;

pub struct Debugger {
    /// Who waits for the start under way (an MCP client).
    report: Option<DebugReport>,
    backend: Backend,
    workspace: Option<WeakEntity<Workspace>>,
    breakpoints: Entity<Breakpoints>,
    intel: Entity<Intel>,
    sessions: Vec<Session>,
    exception_error: Option<String>,
    exception_task: Option<Task<()>>,
    /// Sessions that ended, newest last: a late result or output of one must not bring it back.
    ended: Vec<DebugSessionId>,
    late: Option<Session>,
    active: Option<DebugSessionId>,
    message: Option<String>,
    missing: Option<Missing>,
    finished: Option<Finished>,
    saved: Saved,
    store: PathBuf,
    key: Option<(PathBuf, bool)>,
    /// A start is on its way: another press does nothing.
    starting: bool,
    /// Debug on a Go run target: the first-run answers and the start under way.
    go_target: crate::lang::go::godebugtarget::State,
    /// The before launch steps of a start are running: another press does not run them again.
    steps_running: bool,
    /// The folder of the Rust Single File start under way, which its session takes.
    pending_rundir: Option<crate::exec::runtypes::RunDir>,
    /// The plugin's device the session about to start runs on, once it is ready.
    device: Option<crate::exec::run::devices::Chosen>,
    /// A tab of the Debug window somebody asked for; the panel takes it on its next frame.
    tab_request: Option<DebugTab>,
    evaluate_box: Option<Entity<EvaluateBox>>,
    evaluation: evaluate::Evaluation,
    menu: Option<(Point<Pixels>, DbgMenu)>,
    heap: Memory,
    snapshots: snapshot::Snapshots,
    streams: streams::Streams,
    coroutines: coroutines::Coroutines,
    dump: Option<Dump>,
    /// What tests say the active session can do, in place of asking the host.
    test_caps: Option<DebugCapabilities>,
    /// The row of Variables last clicked: the Memory tab follows it.
    selected_var: Option<Vec<usize>>,
    /// The watch clicked last: Move Watch Up and Down take it.
    selected_watch: Option<usize>,
    /// The focus of the Debug window, set when it is built.
    panel_focus: Option<FocusHandle>,
    pub memory: crate::debugger::memview::MemoryView,
    /// Counts what the Memory tab was asked to show, so the answer of an older lookup does not replace a newer one.
    memory_lookup: u64,
    pub disassembly: crate::debugger::memview::DisassemblyView,
    /// The tab the Debug window shows: Memory and Disassembly are read again at each stop only while shown.
    shown_tab: DebugTab,
    /// Names of the programs attached to (Attach to Process), the last first.
    attach_history: Vec<String>,
    /// The Goroutines tab's filter text and Show user code only.
    goroutine_filter: (String, bool),
    /// The Thread Dump tab's filter text and Merge identical stack traces.
    dump_filter: (String, bool),
    /// The values of the inline watches at the current stop.
    inline: inline::Values,
    _events: [Subscription; 2],
}

/// How many of the first scopes hold the frame's own variables, opened at a stop and shown at the line ends: the
/// first, and GDB's Locals after its Arguments.
fn local_scopes(scopes: &[Node]) -> usize {
    match scopes {
        [] => 0,
        [args, locals, ..] if args.name == "Arguments" && locals.name == "Locals" => 2,
        _ => 1,
    }
}

impl Debugger {
    pub fn new(
        backend: Backend,
        breakpoints: Entity<Breakpoints>,
        intel: Entity<Intel>,
        cx: &mut Context<Self>,
    ) -> Debugger {
        let events = cx.subscribe(&backend.events.clone(), |this: &mut Debugger, _, event: &BackendEvent, cx| {
            if let BackendEvent::Ide(IdeEvent::Debug { session, event }) = event {
                this.on_event(*session, event, cx);
            }
        });
        let inline_events = cx
            .subscribe(&breakpoints, |this, _, _: &crate::debugger::breakpoints::InlineChanged, cx| {
                this.evaluate_inline(false, cx)
            });
        let store = backend.dirs.config.join("debugger.json");
        Debugger {
            backend,
            workspace: None,
            breakpoints,
            intel,
            sessions: Vec::new(),
            exception_error: None,
            exception_task: None,
            ended: Vec::new(),
            late: None,
            active: None,
            message: None,
            missing: None,
            finished: None,
            saved: Saved::default(),
            inline: Default::default(),
            store,
            key: None,
            starting: false,
            go_target: Default::default(),
            steps_running: false,
            pending_rundir: None,
            device: None,
            report: None,
            tab_request: None,
            evaluate_box: None,
            evaluation: Default::default(),
            menu: None,
            heap: Memory::default(),
            snapshots: Default::default(),
            streams: Default::default(),
            coroutines: Default::default(),
            dump: None,
            test_caps: None,
            selected_var: None,
            selected_watch: None,
            panel_focus: None,
            memory: crate::debugger::memview::MemoryView { follow: true, ..Default::default() },
            memory_lookup: 0,
            disassembly: Default::default(),
            shown_tab: DebugTab::Threads,
            attach_history: Vec::new(),
            goroutine_filter: (String::new(), false),
            dump_filter: (String::new(), false),
            _events: [events, inline_events],
        }
    }

    pub fn attach(&mut self, workspace: WeakEntity<Workspace>) {
        self.workspace = Some(workspace);
    }

    /// Follows the project and its trust: breakpoints are loaded and given to the host when either changes.
    pub fn sync(&mut self, cx: &mut Context<Self>) {
        let Some(workspace) = &self.workspace else { return };
        let key = workspace.read_with(cx, |w, _| w.project().map(|p| (p.root.clone(), p.trusted))).ok().flatten();
        if key == self.key {
            return;
        }
        let root_changed = key.as_ref().map(|k| &k.0) != self.key.as_ref().map(|k| &k.0);
        self.key = key.clone();
        // The host closes project snapshots. Forget their rows and any trace text as
        // well, so neither can be displayed in another project or in restricted mode.
        if root_changed || key.as_ref().is_none_or(|(_, trusted)| !trusted) {
            self.snapshots = Default::default();
            self.streams = Default::default();
            self.menu = None;
        }
        if root_changed {
            self.saved = self.key.as_ref().map(|k| dbgdata::load(&self.store, &k.0)).unwrap_or_default();
        }
        let (root, trusted) = key.map_or((None, false), |(r, t)| (Some(r), t));
        if trusted {
            self.send_exception_choices(cx);
        }
        self.breakpoints.update(cx, |b, cx| b.set_project(root, trusted, cx));
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn missing(&self) -> Option<&Missing> {
        self.missing.as_ref()
    }

    #[doc(hidden)]
    pub fn end_session_for_test(&mut self, name: &str, config: ide_run::RunConfig, cx: &mut Context<Self>) {
        self.finished = Some(Finished {
            name: name.into(),
            config: Some(config),
            code: Some(0),
            console: Vec::new(),
            process: None,
        });
        cx.notify();
    }

    #[doc(hidden)]
    pub fn started_for_test(&mut self, id: DebugSessionId, config: ide_run::RunConfig, cx: &mut Context<Self>) {
        self.started(Ok(Started::Session(id, None, None)), Some(config), cx);
    }

    pub fn finished(&self) -> Option<&Finished> {
        self.finished.as_ref()
    }

    pub fn is_live(&self) -> bool {
        !self.sessions.is_empty()
    }

    /// A session was asked for and is not there yet.
    pub fn is_starting(&self) -> bool {
        self.starting
    }

    pub fn exception_choices(&self) -> &BTreeMap<String, bool> {
        &self.saved.exceptions
    }

    pub fn exception_error(&self) -> Option<&str> {
        self.exception_error.as_deref()
    }

    /// Records one filter choice and sends every choice to the host; sends follow each other in order.
    pub fn set_exception_choice(&mut self, filter: &str, on: bool, cx: &mut Context<Self>) {
        self.saved.exceptions.insert(filter.to_owned(), on);
        self.persist();
        self.send_exception_choices(cx);
        cx.notify();
    }

    fn send_exception_choices(&mut self, cx: &mut Context<Self>) {
        let choices = self.saved.exceptions.clone();
        let before = self.exception_task.take();
        self.exception_task = Some(cx.spawn(async move |this, cx| {
            if let Some(before) = before {
                before.await;
            }
            let Ok(task) = this.update(cx, |this, cx| {
                this.backend.call_trusted(cx, move |host, _| async move {
                    ops::debug::debug_set_exception_breakpoints(&host, choices).await
                })
            }) else {
                return;
            };
            let result = task.await;
            this.update(cx, |this, cx| {
                this.exception_error = result.err().map(|e| e.message);
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn sessions(&self) -> Vec<(DebugSessionId, String)> {
        self.sessions.iter().map(|s| (s.id, s.name.clone())).collect()
    }

    /// One tab per launch, with the sessions of its child processes and how deep each is below it.
    pub fn session_tabs(&self) -> Vec<SessionTab> {
        let parents: Vec<_> = self.sessions.iter().map(|s| (s.id, s.parent)).collect();
        let page = |id| self.backend.host.debugger.capabilities(id).is_ok_and(|c| c.js_page);
        let named = |id| self.sessions.iter().find(|s| s.id == id).map(|s| s.name.clone()).unwrap_or_default();
        let tab = |(id, owner, children): (_, _, Vec<_>)| SessionTab {
            id,
            owner,
            name: named(id),
            children: children.into_iter().map(|(id, depth)| (id, named(id), depth)).collect(),
        };
        grouped_sessions(&parents, page).into_iter().map(tab).collect()
    }

    pub fn active(&self) -> Option<DebugSessionId> {
        self.active
    }

    /// The active session when it debugs a .NET program on this machine, and its name.
    pub fn dotnet_session(&self) -> Option<(DebugSessionId, String)> {
        let s = self.current().filter(|s| s.adapter == "netcoredbg" && s.exit.is_none())?;
        self.backend.host.debugger.debuggee_pid(s.id).ok().flatten()?;
        Some((s.id, s.name.clone()))
    }

    fn current(&self) -> Option<&Session> {
        self.sessions.iter().find(|s| Some(s.id) == self.active)
    }

    fn session_mut(&mut self, id: DebugSessionId) -> &mut Session {
        if self.ended.contains(&id) {
            return self.late.insert(Session::new(id));
        }
        let i = match self.sessions.iter().position(|s| s.id == id) {
            Some(i) => i,
            None => {
                self.sessions.push(Session::new(id));
                self.sessions.len() - 1
            }
        };
        &mut self.sessions[i]
    }

    /// A session stopped at `path:line` without an adapter, for tests of what the editor and the window show.
    #[doc(hidden)]
    pub fn stand_at(&mut self, path: PathBuf, line: u32, cx: &mut Context<Self>) {
        let id = DebugSessionId(u32::MAX);
        let s = self.session_mut(id);
        s.running = false;
        s.frames = vec![StackFrame {
            id: 1,
            name: "main".into(),
            path: Some(ide_core::IpcPath(path)),
            line,
            column: 0,
            presentation_hint: None,
            instruction_pointer_reference: None,
            adapter_source: false,
            missing_source: None,
        }];
        self.activate(Some(id));
        cx.notify();
    }

    pub fn is_stopped(&self) -> bool {
        self.current().is_some_and(|s| !s.running)
    }

    /// Where the active session stands: the file and the 0-based line of the selected frame.
    pub fn location(&self) -> Option<(PathBuf, u32)> {
        let s = self.current().filter(|s| !s.running)?;
        let frame = s.frame()?;
        Some((frame.path.as_ref()?.to_path_buf(), frame.line))
    }

    pub fn frames(&self) -> Vec<(String, Option<PathBuf>, u32)> {
        self.current().map_or_else(Vec::new, |s| {
            s.frames.iter().map(|f| (f.name.clone(), f.path.as_ref().map(|p| p.to_path_buf()), f.line)).collect()
        })
    }

    pub fn frame_index(&self) -> usize {
        self.current().map_or(0, |s| s.frame)
    }

    pub fn threads(&self) -> Vec<(i64, String)> {
        self.current().map_or_else(Vec::new, |s| s.threads.iter().map(|t| (t.id, t.name.clone())).collect())
    }

    /// The variables tree as `(depth, name, value)` rows.
    pub fn variable_rows(&self) -> Vec<(usize, String, String)> {
        self.current().map_or_else(Vec::new, |s| {
            flatten(&s.scopes, self.pins()).into_iter().map(|(_, d, n)| (d, n.name.clone(), s.labelled(n))).collect()
        })
    }

    pub fn watch_rows(&self) -> Vec<(String, String)> {
        let value = |e: &String| {
            let s = self.current()?;
            s.watches.iter().find(|n| &n.name == e).map(|n| s.labelled(n))
        };
        self.saved.watches.iter().map(|e| (e.clone(), value(e).unwrap_or_default())).collect()
    }

    pub fn console(&self) -> &[Line] {
        match (self.current(), &self.finished) {
            (Some(s), _) => &s.console,
            (None, Some(f)) => &f.console,
            _ => &[],
        }
    }

    /// Empties the console of the selected session, or of the one that ended last.
    pub fn clear_console(&mut self, cx: &mut Context<Self>) {
        let active = self.active;
        match (self.sessions.iter_mut().find(|s| Some(s.id) == active), &mut self.finished) {
            (Some(s), _) => s.console.clear(),
            (None, Some(f)) => f.console.clear(),
            _ => return,
        }
        cx.notify();
    }

    pub fn console_text(&self) -> String {
        self.console().iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n")
    }

    fn tell(&self, level: Level, text: String, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.clone() else { return };
        cx.spawn(async move |_, cx| {
            workspace.update(cx, |w, cx| w.notify(level, text, cx)).ok();
        })
        .detach();
    }

    fn fail(&mut self, text: String, cx: &mut Context<Self>) {
        self.pending_rundir = None;
        if let Some(report) = self.report.take() {
            report(Err(text.clone()), cx);
        }
        self.tell(Level::Error, text.clone(), cx);
        self.message = Some(text);
        cx.notify();
    }

    fn show(&self, cx: &mut Context<Self>) {
        self.intel.update(cx, |i, cx| i.show(ToolId::Debug, cx));
    }

    #[doc(hidden)]
    pub fn deliver(&mut self, id: DebugSessionId, event: &ide_core::event::DebugEvent, cx: &mut Context<Self>) {
        self.on_event(id, event, cx)
    }

    fn on_event(&mut self, id: DebugSessionId, event: &ide_core::event::DebugEvent, cx: &mut Context<Self>) {
        use ide_core::event::DebugEvent as E;
        match event {
            E::Started { name, adapter, parent } => {
                let s = self.session_mut(id);
                s.parent = *parent;
                s.name.clone_from(name);
                s.adapter.clone_from(adapter);
                self.finished = None;
                if self.active.is_none() {
                    self.activate(Some(id));
                }
                self.breakpoints.update(cx, |b, cx| b.set_live(true, cx));
                self.show(cx);
            }
            E::Stopped { thread_id, reason, description, all_threads_stopped, .. } => {
                self.breakpoints.update(cx, |b, cx| b.verify_others(cx));
                let s = self.session_mut(id);
                s.clear_stop();
                s.running = false;
                s.stops += 1;
                s.current_stop.store(s.stops, std::sync::atomic::Ordering::Relaxed);
                s.thread = Some(*thread_id);
                s.stopped = Some((*thread_id, reason.clone(), *all_threads_stopped));
                s.reason = description.clone().unwrap_or_else(|| reason.clone());
                self.activate(Some(id));
                let on_stop = OnStop::of(&self.backend.effective().debugger);
                if on_stop.show {
                    self.show(cx);
                }
                if on_stop.variables && (reason.contains("breakpoint") || reason == "exception") {
                    self.tab_request = Some(DebugTab::Threads);
                }
                if on_stop.focus_app {
                    cx.activate(true);
                }
                self.fetch_stack(id, *thread_id, cx);
                self.heap_on_stop(id, cx);
            }
            E::Thread { thread_id, started: false } => {
                self.session_mut(id).threads.retain(|t| t.id != *thread_id);
            }
            E::FlutterAppStarted => self.session_mut(id).flutter_ready = true,
            E::FlutterVmService { uri, .. } => self.session_mut(id).flutter_service = Some(uri.clone()),
            E::FlutterNavigate { path, line, column } => {
                self.intel.update(cx, |i, cx| i.open(path.to_path_buf(), Some(Pos::new(*line, *column)), cx));
            }
            E::Continued { .. } => self.session_mut(id).clear_stop(),
            E::Output { category, output } => {
                let kind = match category.as_str() {
                    "stderr" => Kind::Err,
                    "console" | "important" => Kind::Info,
                    "telemetry" => return,
                    _ => Kind::Out,
                };
                self.session_mut(id).say(kind, output);
                return cx.notify();
            }
            E::BreakpointsChanged { path } => {
                let path = path.to_path_buf();
                self.breakpoints.update(cx, |b, cx| b.refresh_states(path, cx));
            }
            E::FunctionBreakpointChanged { index, name, verified, message } => {
                let state = Verified { ok: *verified, message: message.clone() };
                self.breakpoints.update(cx, |b, cx| b.function_judged(*index as usize, name, state, cx));
            }
            E::DataBreakpointChanged { index, data_id, verified, message } => {
                let state = Verified { ok: *verified, message: message.clone() };
                self.breakpoints.update(cx, |b, cx| b.watchpoint_judged(*index as usize, data_id, state, cx));
            }
            E::Exited { code, signal } => {
                let s = self.session_mut(id);
                s.exit = Some(*code);
                s.say(Kind::Info, &exit_line(*code, *signal));
            }
            E::Terminated => self.end(id, cx),
            _ => return,
        }
        self.sync_values(cx);
        cx.notify();
    }

    fn end(&mut self, id: DebugSessionId, cx: &mut Context<Self>) {
        let Some(i) = self.sessions.iter().position(|s| s.id == id) else { return };
        let s = self.sessions.remove(i);
        let waited_for_stop = s.stops == 0 && !s.stop_asked && self.has_line_breakpoints(cx);
        if let Some(code) = s.exit.filter(|code| *code != 0 && waited_for_stop) {
            self.message = Some(ended_early(&s.name, code, &s.console));
        }
        if let Some(stop) = s.stop_run {
            stop(cx);
        }
        self.forget(id);
        let process = s.launch.filter(|l| l.is_stopping(cx)).map(|l| {
            let redraw = l.run().map(|run| cx.observe(&run, |_, _, cx| cx.notify()));
            (l, redraw)
        });
        self.finished = Some(Finished { name: s.name, config: s.config, code: s.exit, console: s.console, process });
        if self.active == Some(id) {
            self.activate(self.sessions.first().map(|s| s.id));
        }
        let live = self.is_live();
        self.breakpoints.update(cx, |b, cx| b.set_live(live, cx));
        if !live && self.backend.effective().debugger.hide_on_termination {
            self.hide_window(cx);
        }
    }

    fn has_line_breakpoints(&self, cx: &App) -> bool {
        self.breakpoints.read(cx).for_host().values().flatten().any(|b| b.enabled)
    }

    /// What `id` still reports no longer opens a session for it.
    fn forget(&mut self, id: DebugSessionId) {
        self.ended.push(id);
        if self.ended.len() > 64 {
            self.ended.remove(0);
        }
    }

    /// Hides the Debug tool window (Hide debug window on process termination).
    fn hide_window(&self, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.clone() else { return };
        cx.spawn(async move |_, cx| {
            workspace
                .update(cx, |w, cx| {
                    if w.tool_shown(ToolId::Debug) {
                        w.toggle_tool(ToolId::Debug, cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    fn fetch_stack(&mut self, id: DebugSessionId, thread: i64, cx: &mut Context<Self>) {
        let epoch = self.session_mut(id).epoch;
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_stack_trace(&host, id, thread, None).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(frames) => this.got_stack(id, epoch, frames, cx),
                Err(e) => {
                    this.session_mut(id).say(Kind::Err, &format!("{}\n", e.message));
                    this.fetch_threads(id, epoch, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn got_stack(&mut self, id: DebugSessionId, epoch: u64, frames: Vec<StackFrame>, cx: &mut Context<Self>) {
        let s = self.session_mut(id);
        if s.epoch != epoch {
            return;
        }
        let core = s.config.as_ref().and_then(|c| c.extras.params.get("goKind")).is_some_and(|k| k == "core");
        let reason = s.stopped.as_ref().map_or("", |(_, reason, _)| reason.as_str());
        let crashed = s.adapter == "delve" && (matches!(reason, "panic" | "exception") || core);
        let first = first_frame(&frames, crashed);
        s.frames = frames;
        // Another process stopped meanwhile and is shown: this one's variables are read when it is selected.
        if self.active != Some(id) {
            self.session_mut(id).frame = first;
            return self.fetch_threads(id, epoch, cx);
        }
        let s = self.session_mut(id);
        // The variables of the frame come before the thread list, except where there are none to wait for.
        let shown = s.frames.get(first).is_some_and(|f| !ide_dap::coroutines::is_async_frame(f.id));
        if !shown {
            self.fetch_threads(id, epoch, cx);
        }
        self.select_frame(first, cx);
    }

    /// Lists the threads of a stop, once: an adapter may answer one request at a time and ask the program for the name
    /// of each thread, which takes seconds over a slow connection, so the frame and its variables are read first. A
    /// stop the user has moved on from (`epoch`) leaves the list to the next one.
    fn fetch_threads(&mut self, id: DebugSessionId, epoch: u64, cx: &mut Context<Self>) {
        let Some(s) = self.sessions.iter_mut().find(|s| s.id == id) else { return };
        let read = s.scopes[..local_scopes(&s.scopes)].iter().all(|n| n.children.is_some() || n.reference <= 0);
        if s.epoch != epoch || s.running || !read || s.threads_asked == s.stops {
            return;
        }
        s.threads_asked = s.stops;
        let stop = s.stops;
        let task =
            self.backend.call_trusted(cx, move |host, _| async move { ops::debug::debug_threads(&host, id).await });
        cx.spawn(async move |this, cx| {
            let threads = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                let Some(s) = this.sessions.iter_mut().find(|s| s.id == id) else { return };
                if s.stops == stop {
                    s.threads = threads;
                    s.threads_stop = stop;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn select_frame(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let s = self.session_mut(id);
        let Some(frame) = s.frames.get(index).cloned() else { return };
        // A coroutine's suspended caller (or the separator above them) has no variables: only its source.
        if ide_dap::coroutines::is_async_frame(frame.id) {
            if let Some(path) = &frame.path {
                self.intel.update(cx, |i, cx| i.open(path.to_path_buf(), Some(Pos::new(frame.line, 0)), cx));
            }
            return cx.notify();
        }
        s.frame = index;
        s.scopes.clear();
        s.edit_pending = false;
        s.watches.clear();
        s.epoch += 1;
        let epoch = s.epoch;
        self.selected_var = None;
        self.refresh_low_level(cx);
        if let Some(path) = frame.path.as_ref().filter(|_| frame.missing_source.as_deref() == Some("file")) {
            let note = crate::app::locale::message("Source file not found: {path}", "path", &path.to_string_lossy());
            self.session_mut(id).say(Kind::Info, &format!("{note}\n"));
        } else if let Some(path) = &frame.path {
            let (path, at) = (path.to_path_buf(), Some(Pos::new(frame.line, 0)));
            self.intel.update(cx, |i, cx| match frame.adapter_source {
                true => i.open_read_only(path, at, cx),
                false => i.open(path, at, cx),
            });
        }
        let scopes = self
            .backend
            .call_trusted(cx, move |host, _| async move { ops::debug::debug_scopes(&host, id, frame.id).await });
        self.evaluate_inline(false, cx);
        let exprs = self.saved.watches.clone();
        let frame_id = frame.id;
        let context = self.eval_context(id);
        let watches = self.backend.call_trusted(cx, move |host, _| async move {
            let mut out = Vec::new();
            for expr in exprs {
                let asked = ops::debug::debug_evaluate_in(&host, id, Some(frame_id), expr.clone(), context.clone());
                let node = match asked.await {
                    Ok(v) => Node { name: expr, ..Node::from(v) },
                    Err(e) => Node::text(&expr, e.message),
                };
                out.push(node);
            }
            Ok(out)
        });
        cx.spawn(async move |this, cx| {
            let (scopes, watches) = (scopes.await, watches.await);
            this.update(cx, |this, cx| {
                let s = this.session_mut(id);
                if s.epoch != epoch {
                    return;
                }
                match scopes {
                    Ok(scopes) => {
                        s.scopes = scopes
                            .into_iter()
                            .map(|sc| Node { reference: sc.variables_reference, ..Node::text(&sc.name, String::new()) })
                            .collect();
                    }
                    Err(e) => s.say(Kind::Err, &format!("{}\n", e.message)),
                }
                s.watches = watches.unwrap_or_default();
                this.fetch_shapes(cx);
                let s = this.session_mut(id);
                for scope in 0..local_scopes(&s.scopes) {
                    this.toggle_node(vec![scope], cx);
                }
                this.fetch_threads(id, epoch, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn select_thread(&mut self, thread: i64, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let s = self.session_mut(id);
        if s.thread != Some(thread) {
            s.frames.clear();
            s.scopes.clear();
            s.watches.clear();
        }
        s.edit_pending = false;
        s.thread = Some(thread);
        s.epoch += 1;
        self.fetch_stack(id, thread, cx);
    }

    /// Delve's session: its threads are goroutines.
    pub fn is_go(&self) -> bool {
        self.current().is_some_and(|s| s.adapter == "delve")
    }

    /// The goroutines of the paused Go session with their status: the reason of the stop for the goroutine that
    /// stopped, `running` for one that was on a thread, else why it waits (once [`Self::fetch_waits`] has looked).
    pub fn goroutines(&self) -> Vec<(goroutines::Goroutine, String)> {
        let Some(s) = self.current().filter(|s| s.adapter == "delve" && !s.running) else { return Vec::new() };
        let waits = (s.waits.0 == s.stops).then_some(&s.waits.1);
        s.threads
            .iter()
            .filter_map(|t| goroutines::parse(&t.name))
            .map(|g| {
                let status = match &s.stopped {
                    Some((id, reason, _)) if *id == g.id => reason.clone(),
                    _ if g.thread.is_some() => "running".to_owned(),
                    _ => waits.and_then(|w| w.get(&g.id)).copied().unwrap_or("waiting").to_owned(),
                };
                (g, status)
            })
            .collect()
    }

    /// [`Self::goroutines`] as the Goroutines tab lists them: matching its filter text and Show user code only.
    pub fn goroutine_rows(&self) -> Vec<(goroutines::Goroutine, String)> {
        let all = self.goroutines();
        let (query, user_only) = &self.goroutine_filter;
        let list: Vec<goroutines::Goroutine> = all.iter().map(|(g, _)| g.clone()).collect();
        let keep: Vec<i64> = goroutines::filter(&list, query, *user_only).iter().map(|g| g.id).collect();
        all.into_iter().filter(|(g, _)| keep.contains(&g.id)).collect()
    }

    pub fn goroutine_filter(&self) -> (&str, bool) {
        (&self.goroutine_filter.0, self.goroutine_filter.1)
    }

    pub fn set_goroutine_filter(&mut self, query: String, user_only: bool, cx: &mut Context<Self>) {
        self.goroutine_filter = (query, user_only);
        cx.notify();
    }

    /// Looks at the stacks of the paused goroutines (once a stop) for why each one waits.
    pub fn fetch_waits(&mut self, cx: &mut Context<Self>) {
        const MOST: usize = 500;
        // The wait reason is in the runtime frames at the top of a blocked goroutine's stack.
        const WAIT_FRAMES: u32 = 8;
        let Some(id) = self.active else { return };
        let s = self.session_mut(id);
        // The goroutines of this stop: the list of the last one may lack those that started since.
        if s.running
            || s.adapter != "delve"
            || s.threads.is_empty()
            || s.waits.0 == s.stops
            || s.threads_stop != s.stops
        {
            return;
        }
        let stop = s.stops;
        s.waits = (stop, BTreeMap::new());
        let ids: Vec<i64> = s.threads.iter().map(|t| t.id).take(MOST).collect();
        let current = s.current_stop.clone();
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            let mut out = BTreeMap::new();
            for g in ids {
                if current.load(std::sync::atomic::Ordering::Relaxed) != stop {
                    break;
                }
                let Ok(frames) = ops::debug::debug_stack_trace(&host, id, g, Some(WAIT_FRAMES)).await else { continue };
                if let Some(reason) = goroutines::wait_reason(frames.iter().map(|f| f.name.as_str())) {
                    out.insert(g, reason);
                }
            }
            Ok(out)
        });
        cx.spawn(async move |this, cx| {
            let Ok(waits) = task.await else { return };
            this.update(cx, |this, cx| {
                let s = this.session_mut(id);
                if s.stops == stop && !s.running {
                    s.waits.1 = waits;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Makes `id` the active session; the memory and disassembly views belong to the one they were read from.
    fn activate(&mut self, id: Option<DebugSessionId>) {
        if self.active != id {
            self.memory_lookup += 1;
            self.memory.address = None;
            self.memory.label.clear();
            self.memory.offset = 0;
            self.memory.block = None;
            self.memory.error = None;
            self.disassembly = crate::debugger::memview::DisassemblyView { session: id, ..Default::default() };
        }
        self.active = id;
    }

    pub fn select_session(&mut self, id: DebugSessionId, cx: &mut Context<Self>) {
        if self.sessions.iter().any(|s| s.id == id) {
            self.activate(Some(id));
            let s = self.session_mut(id);
            let frame = s.frame;
            if !s.running && s.stopped.is_some() && s.scopes.is_empty() && !s.frames.is_empty() {
                return self.select_frame(frame, cx);
            }
            self.refresh_low_level(cx);
            cx.notify();
        }
    }

    /// Opens or closes a node of the variables tree; its children are asked for the first time it opens.
    pub fn toggle_node(&mut self, path: Vec<usize>, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let s = self.session_mut(id);
        let epoch = s.epoch;
        let Some(node) = node_at(&mut s.scopes, &path) else { return };
        node.open = !node.open;
        if node.open && node.children.is_none() && node.reference > 0 {
            let reference = node.reference;
            let sort = self.backend.effective().debugger.sort_values;
            let task = self.backend.call_trusted(cx, move |host, _| async move {
                ops::debug::debug_variables(&host, id, reference).await
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    let s = this.session_mut(id);
                    if s.epoch != epoch {
                        return;
                    }
                    let entry = path.len() > 1
                        && node_at(&mut s.scopes, &path[..path.len() - 1])
                            .is_some_and(|p| p.type_name.as_deref().is_some_and(crate::debugger::dbgdata::is_map));
                    if let Some(node) = node_at(&mut s.scopes, &path) {
                        let mut children: Vec<Node> = match result {
                            Ok(vars) => vars.into_iter().map(Node::from).collect(),
                            Err(e) => vec![Node::text("error", e.message)],
                        };
                        if sort {
                            sort_by_name(&mut children);
                        }
                        if entry {
                            label_entry(&mut children);
                        }
                        node.children = Some(children);
                    }
                    this.fetch_threads(id, epoch, cx);
                    this.fetch_shapes(cx);
                    this.sync_values(cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    fn frame_id(&self) -> Option<i64> {
        self.current().and_then(|s| s.frame()).map(|f| f.id)
    }

    /// The context of an evaluation that is not typed into the console: GDB reads `repl` input as a CLI command, so its
    /// watches, Evaluate Expression and hovers ask in `watch`.
    fn eval_context(&self, id: DebugSessionId) -> Option<String> {
        self.sessions.iter().find(|s| s.id == id).filter(|s| s.adapter == "gdb").map(|_| "watch".to_owned())
    }

    /// Evaluates in the selected frame; the console shows the expression and its value.
    pub fn evaluate(&mut self, expr: String, cx: &mut Context<Self>) {
        let (Some(id), expr) = (self.active, expr.trim().to_owned()) else { return };
        if expr.is_empty() {
            return;
        }
        self.session_mut(id).say(Kind::Echo, &format!("> {expr}\n"));
        let frame = self.frame_id();
        let asked = expr.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, _| async move { ops::debug::debug_evaluate(&host, id, frame, asked).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let (kind, text) = match result {
                    Ok(v) => (Kind::Info, v.value),
                    Err(e) => (Kind::Err, e.message),
                };
                this.session_mut(id).say(kind, &format!("{text}\n"));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn add_watch(&mut self, expr: String, cx: &mut Context<Self>) {
        let expr = expr.trim().to_owned();
        if expr.is_empty() || self.saved.watches.contains(&expr) {
            return;
        }
        self.saved.watches.push(expr);
        self.persist();
        self.refresh_frame(cx);
    }

    pub fn remove_watch(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.saved.watches.len() {
            self.saved.watches.remove(index);
            self.selected_watch = None;
            self.persist();
            self.refresh_frame(cx);
        }
    }

    /// Move Watch Up (-1) and Down (1): the watch changes places with its neighbour and stays selected. Values are not
    /// evaluated again, a watch can have side effects.
    pub fn move_watch(&mut self, index: usize, delta: isize, cx: &mut Context<Self>) {
        let Some(to) = index.checked_add_signed(delta).filter(|to| *to < self.saved.watches.len()) else { return };
        if index >= self.saved.watches.len() {
            return;
        }
        self.saved.watches.swap(index, to);
        self.selected_watch = Some(to);
        self.persist();
        cx.notify();
    }

    /// [`Self::move_watch`] on the selected watch.
    pub fn move_selected_watch(&mut self, delta: isize, cx: &mut Context<Self>) {
        if let Some(index) = self.selected_watch {
            self.move_watch(index, delta, cx);
        }
    }

    pub fn select_watch(&mut self, index: usize, cx: &mut Context<Self>) {
        self.selected_watch = Some(index);
        self.selected_var = None;
        cx.notify();
    }

    /// The expression whose value the row a menu was opened on shows.
    fn menu_expression(&self, menu: &DbgMenu) -> Option<String> {
        match menu {
            DbgMenu::Watch(i) => self.saved.watches.get(*i).cloned(),
            DbgMenu::Inline(watch) => Some(watch.expression.clone()),
            DbgMenu::Variable(path) if path.len() > 1 => {
                let node = node_in(&self.current()?.scopes, path)?;
                let local = path.len() == 2 && path[0] < local_scopes(&self.current()?.scopes);
                let own = || (local && node.variable.is_none()).then(|| node.name.clone());
                node.evaluate_name.clone().filter(|e| !e.is_empty()).or_else(own)
            }
            _ => None,
        }
    }

    /// Replaces the expression of a watch; an empty text removes it.
    pub fn edit_watch(&mut self, index: usize, text: String, cx: &mut Context<Self>) {
        let text = text.trim().to_owned();
        if text.is_empty() {
            return self.remove_watch(index, cx);
        }
        if let Some(w) = self.saved.watches.get_mut(index) {
            *w = text;
            self.persist();
            self.refresh_frame(cx);
        }
    }

    fn persist(&self) {
        if let Some((root, _)) = &self.key {
            dbgdata::save(&self.store, root, &self.saved);
        }
    }

    /// Past expressions of the field `kind` (`evaluate` or `console`), newest first.
    pub fn history(&self, console: bool) -> &[String] {
        if console { &self.saved.console } else { &self.saved.evaluate }
    }

    pub fn remember(&mut self, console: bool, expr: &str) {
        let list = if console { &mut self.saved.console } else { &mut self.saved.evaluate };
        Saved::remember(list, expr);
        self.persist();
    }

    /// The adapter's completions for `text` with the caret at byte `caret`, in the selected frame.
    pub fn complete(
        &self,
        text: String,
        caret: usize,
        cx: &mut Context<Self>,
    ) -> Option<Task<Vec<ide_dap::DebugCompletion>>> {
        let id = self.active.filter(|_| self.is_stopped())?;
        let frame = self.frame_id();
        let column = text[..caret].encode_utf16().count() as u32;
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_completions(&host, id, frame, text, 0, column).await
        });
        Some(cx.spawn(async move |_, _| task.await.unwrap_or_default()))
    }

    /// Puts the values of the selected frame's locals after the line ends of the file the session stands in,
    /// and takes them out of every other tab (and of all of them while the program runs).
    fn sync_values(&self, cx: &mut Context<Self>) {
        let Some(workspace) = &self.workspace else { return };
        // Settings › Debugger › Data Views › Show values inline.
        let shown = self.backend.effective().debugger.inline_values;
        let stopped_at = self.location();
        let scopes = self.current().map_or(&[][..], |s| s.scopes.as_slice());
        let locals: Vec<(String, String)> = scopes[..local_scopes(scopes)]
            .iter()
            .filter_map(|scope| scope.children.as_ref())
            .flatten()
            .filter_map(|n| Some((n.name.clone(), self.current()?.labelled(n))))
            .collect();
        let Ok(tabs) = workspace.read_with(cx, |w, cx| w.editors().read(cx).tabs().to_vec()) else { return };
        for view in tabs {
            let values = match &stopped_at {
                Some((path, line)) if view.read(cx).path == *path => {
                    let text = view.read(cx).text(cx);
                    let shown =
                        if shown { dbgdata::inline_lines(&text, *line as usize, path, &locals) } else { Vec::new() };
                    self.with_inline_watches(shown, cx)
                }
                _ => Vec::new(),
            };
            view.update(cx, |v, cx| v.set_debug_values(values, cx));
        }
    }

    pub fn thread_states(&self) -> Vec<(i64, String, ThreadState)> {
        let Some(s) = self.current() else { return Vec::new() };
        s.threads
            .iter()
            .map(|t| {
                let state = match &s.stopped {
                    _ if s.running => ThreadState::Running,
                    Some((id, reason, _)) if *id == t.id => {
                        if reason.contains("breakpoint") {
                            ThreadState::AtBreakpoint
                        } else {
                            ThreadState::Suspended
                        }
                    }
                    Some((_, _, true)) => ThreadState::Suspended,
                    _ => ThreadState::Running,
                };
                (t.id, thread_title(&t.name).to_owned(), state)
            })
            .collect()
    }

    pub fn selected_thread(&self) -> Option<i64> {
        self.current().and_then(|s| s.thread)
    }

    /// The frames with whether they are library code; `root` is the project folder.
    pub fn frame_list(&self) -> Vec<Frame> {
        let root = self.key.as_ref().map(|k| k.0.as_path());
        self.current().map_or_else(Vec::new, |s| {
            s.frames
                .iter()
                .enumerate()
                .map(|(index, f)| {
                    let path = f.path.as_ref().map(|p| p.to_path_buf());
                    let library = dbgdata::is_library(f.presentation_hint.as_deref(), path.as_deref(), root);
                    Frame { index, name: f.name.clone(), path, line: f.line, library }
                })
                .collect()
        })
    }

    pub fn copy_stack(&self, cx: &mut Context<Self>) {
        let text = self.frame_list().iter().map(dbgdata::label).collect::<Vec<_>>().join("\n");
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn refresh_frame(&mut self, cx: &mut Context<Self>) {
        match self.current().filter(|s| !s.running).map(|s| s.frame) {
            Some(frame) => self.select_frame(frame, cx),
            None => cx.notify(),
        }
    }

    /// Evaluates the identifier under the mouse for a hover; `None` unless a session stands at a frame.
    pub fn hover_value(&self, expr: String, cx: &mut Context<Self>) -> Option<Task<Option<String>>> {
        let id = self.active.filter(|_| self.is_stopped())?;
        if !self.backend.effective().debugger.value_tooltip {
            return None;
        }
        let (frame, context) = (self.frame_id(), self.eval_context(id));
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            ops::debug::debug_evaluate_in(&host, id, frame, expr.clone(), context).await
        });
        Some(cx.spawn(async move |this, cx| {
            let node = Node::from(task.await.ok()?);
            let labelled = this.read_with(cx, |d, _| d.current().map(|s| s.labelled(&node)));
            Some(labelled.ok().flatten().unwrap_or(node.value))
        }))
    }

    fn report(&self, task: Task<IdeResult<()>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                this.update(cx, |this, cx| this.fail(e.message, cx)).ok();
            }
        })
        .detach();
    }

    pub fn flutter_service(&self) -> Option<String> {
        self.current()?.flutter_service.clone()
    }

    pub fn flutter_restart(&mut self, full: bool, save: bool, cx: &mut Context<Self>) {
        let Some(id) = self.current().filter(|s| s.flutter_ready).map(|s| s.id) else {
            if !save {
                self.fail("No Flutter debug session is ready for hot reload.".into(), cx);
            }
            return;
        };
        let task = self.backend.call_trusted(cx, move |host, _| async move {
            if full {
                ops::debug::debug_hot_restart(&host, id).await
            } else {
                use ide_dap::HotReloadReason;
                let reason = if save { HotReloadReason::Save } else { HotReloadReason::Manual };
                ops::debug::debug_hot_reload(&host, id, reason).await
            }
        });
        self.report(task, cx);
    }

    /// The run of the session that ended last, while it shuts down after a Stop.
    pub fn stopping_process(&self, cx: &App) -> Option<&crate::exec::run::Launch> {
        self.finished.as_ref()?.process.as_ref().map(|(l, _)| l).filter(|l| l.is_stopping(cx))
    }

    /// The close button of a session tab: stops the session when its program still runs, then drops it.
    pub fn close_session(&mut self, id: DebugSessionId, cx: &mut Context<Self>) {
        match self.sessions.iter().find(|s| s.id == id) {
            Some(s) if s.exit.is_some() => {
                // An adapter may never report `terminated` (kotlin-lsp's): the host still lists the session.
                let stopped =
                    self.backend.call(cx, move |host, _| async move { ops::debug::debug_stop(&host, id).await });
                cx.spawn(async move |_, _| {
                    stopped.await.ok();
                })
                .detach();
                self.end(id, cx);
                cx.notify();
            }
            Some(_) => self.stop_session(id, cx),
            None => {}
        }
    }

    /// The icon of a session tab: running, paused at a stop, or ended (its program exited).
    pub fn session_icon(&self, id: DebugSessionId) -> &'static str {
        match self.sessions.iter().find(|s| s.id == id) {
            Some(s) if s.exit.is_some() => "stop",
            Some(s) if s.running => "thread-running",
            _ => "thread-suspended",
        }
    }

    /// What the active session can do in place of what the host says, for tests of sessions without an adapter.
    #[doc(hidden)]
    pub fn set_test_caps(&mut self, caps: DebugCapabilities) {
        self.test_caps = Some(caps);
    }

    pub fn caps(&self) -> DebugCapabilities {
        if let Some(caps) = self.test_caps.clone() {
            return caps;
        }
        self.active.and_then(|id| ops::debug::debug_capabilities(&self.backend.host, id).ok()).unwrap_or_default()
    }

    /// The Debug window shows `tab`: Memory and Disassembly are read for the stop when they show.
    pub fn tab_shown(&mut self, tab: DebugTab, cx: &mut Context<Self>) {
        if self.shown_tab != tab {
            self.shown_tab = tab;
            self.refresh_low_level(cx);
        }
    }

    /// `Some(raw)` while the active session debugs a Cargo build: whether Rust values show without the toolchain's
    /// formatters (`languages.rust.debugRawView`).
    pub fn rust_raw_view(&self, _: &App) -> Option<bool> {
        let rust = matches!(self.current()?.config.as_ref()?.kind.as_str(), "cargo" | "rustc");
        rust.then(|| self.backend.effective().languages.rust.debug_raw_view)
    }

    /// Show Raw Rust Values: stored for the project (later sessions start that way) and applied to this one at once,
    /// by turning the formatters' lldb category off or on; the variables are then asked again.
    pub fn toggle_rust_raw_view(&mut self, cx: &mut Context<Self>) {
        let (Some(raw), Some(id)) = (self.rust_raw_view(cx), self.active) else { return };
        let raw = !raw;
        let verb = if raw { "disable" } else { "enable" };
        let command = format!("`type category {verb} {}", ide_dap::rust_formatters::CATEGORY);
        let frame = self.frame_id();
        let task = self.backend.call(cx, move |host, w| async move {
            use ide_workspace::SettingsScope::Project;
            ops::project::settings_set(&host, &w, Project, "languages.rust.debugRawView".into(), raw.to_string())?;
            if let Err(e) = ops::debug::debug_evaluate(&host, id, frame, command).await {
                tracing::debug!("cannot {verb} the Rust formatters now: {}", e.message);
            }
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.session_mut(id).say(Kind::Err, &format!("{}\n", e.message));
                }
                let index = this.current().filter(|s| s.stopped.is_some()).map(|s| s.frame);
                if let Some(index) = index.filter(|_| this.active == Some(id)) {
                    this.select_frame(index, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn cursor_line(&self, cx: &App) -> Option<(PathBuf, u32)> {
        let view = self.workspace.as_ref()?.read_with(cx, |w, cx| w.active_editor(cx)).ok().flatten()?;
        let view = view.read(cx);
        Some((view.path.clone(), view.cursor(cx).line))
    }

    fn rerunnable(&self) -> Option<ide_run::RunConfig> {
        self.current().map_or_else(|| self.finished.as_ref()?.config.clone(), |s| s.config.clone())
    }

    pub fn can_rerun(&self) -> bool {
        self.rerunnable().is_some()
    }

    /// Starts the session's own configuration again; the old session of it stops first.
    pub fn rerun(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.rerunnable() else { return };
        self.start_with(Some(config), cx);
    }

    /// Opens the Debug window on `tab`.
    pub fn show_tab(&mut self, tab: DebugTab, cx: &mut Context<Self>) {
        self.tab_shown(tab, cx);
        self.tab_request = Some(tab);
        self.show(cx);
        cx.notify();
    }

    pub fn show_execution_point(&mut self, cx: &mut Context<Self>) {
        if let Some((path, line)) = self.location() {
            self.intel.update(cx, |i, cx| i.open(path, Some(Pos::new(line, 0)), cx));
        }
    }

    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    /// Programs attached to before, the last first: Attach to Process lists their processes at the top.
    pub fn attach_history(&self) -> &[String] {
        &self.attach_history
    }
}

/// Why no breakpoint was reached, as far as the program said: its last error line, else its last line.
fn ended_early(name: &str, code: i32, console: &[Line]) -> String {
    let last = |kind: Kind| {
        let of_kind = console.iter().rev().filter(|l| l.kind == kind);
        of_kind.map(|l| l.text.trim()).find(|t| !t.is_empty())
    };
    let why = last(Kind::Err).or_else(|| last(Kind::Out)).map(|t| format!(": {t}")).unwrap_or_default();
    format!("{name} ended with exit code {code} before it reached a breakpoint{why}")
}

/// The console's last line: the exit code, and the signal that ended the program.
fn exit_line(code: i32, signal: Option<i32>) -> String {
    let Some(signal) = signal else { return format!("Process finished with exit code {code}\n") };
    let name = match signal {
        1 => "SIGHUP",
        2 => "SIGINT",
        3 => "SIGQUIT",
        4 => "SIGILL",
        5 => "SIGTRAP",
        6 => "SIGABRT",
        8 => "SIGFPE",
        9 => "SIGKILL",
        11 => "SIGSEGV",
        13 => "SIGPIPE",
        14 => "SIGALRM",
        15 => "SIGTERM",
        _ => "signal",
    };
    format!("Process finished with exit code {code} (interrupted by signal {signal}:{name})\n")
}

#[cfg(test)]
mod tests {
    use super::hotswap::{hot_swap_message, redefined};
    #[test]
    fn the_exit_line_names_the_signal_a_stop_sent() {
        assert_eq!(super::exit_line(0, None), "Process finished with exit code 0\n");
        assert_eq!(
            super::exit_line(143, Some(15)),
            "Process finished with exit code 143 (interrupted by signal 15:SIGTERM)\n"
        );
        assert_eq!(
            super::exit_line(137, Some(9)),
            "Process finished with exit code 137 (interrupted by signal 9:SIGKILL)\n"
        );
    }

    #[test]
    fn sorted_values_go_by_name_and_numbers_by_their_value() {
        let mut nodes: Vec<super::Node> =
            ["b", "A", "[10]", "[2]", "a1", "a10", "a2"].iter().map(|n| super::Node::text(n, String::new())).collect();
        super::sort_by_name(&mut nodes);
        let names: Vec<&str> = nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, ["[2]", "[10]", "A", "a1", "a2", "a10", "b"]);
    }

    #[test]
    fn the_execution_point_has_an_arrow_only_in_the_languages_clion_and_rider_debug() {
        let look = crate::ui::theme::Palette::of(true);
        for (language, icon) in [("rust", true), ("cpp", true), ("csharp", true), ("python", false), ("java", false)] {
            let point = super::gutter::execution_point(4, super::gutter::draws_arrow(language), 1, &look);
            assert_eq!((point.row(), point.background()), (4, Some(look.debug_line)), "{language}");
            assert_eq!(point.gutter_icon().is_some(), icon, "{language}");
        }
    }

    #[test]
    fn a_stop_shows_focuses_and_switches_tabs_as_the_debugger_settings_say() {
        let mut s = ide_core::workflow_settings::DebuggerSettings::default();
        assert_eq!(super::OnStop::of(&s), super::OnStop { show: true, focus_app: false, variables: true });
        s.show_on_breakpoint = false;
        s.focus_app_on_breakpoint = true;
        s.variables_on_breakpoint = false;
        assert_eq!(super::OnStop::of(&s), super::OnStop { show: false, focus_app: true, variables: false });
    }

    #[test]
    fn a_build_reloads_asks_or_leaves_the_sessions_as_hotswap_says() {
        use super::{HotSwapAfter, hot_swap_after};
        use ide_core::workflow_settings::HotSwapPolicy as P;
        assert_eq!(hot_swap_after(P::Always, true), Some(HotSwapAfter::Reload));
        assert_eq!(hot_swap_after(P::Ask, true), Some(HotSwapAfter::Ask));
        assert_eq!(hot_swap_after(P::Never, true), None);
        assert_eq!(hot_swap_after(P::Always, false), None, "no session can reload classes");
    }

    #[test]
    fn the_exit_line_names_the_signal_that_ended_the_program() {
        assert_eq!(super::exit_line(3, None), "Process finished with exit code 3\n");
        let killed = "Process finished with exit code 143 (interrupted by signal 15:SIGTERM)\n";
        assert_eq!(super::exit_line(143, Some(15)), killed);
    }

    #[test]
    fn go_skips_the_runtime_frames_only_when_it_crashed() {
        let frame = |name: &str| super::StackFrame {
            id: 0,
            name: name.into(),
            path: Some(std::path::PathBuf::from("/src/x.go").into()),
            line: 1,
            column: 1,
            presentation_hint: None,
            instruction_pointer_reference: None,
            adapter_source: false,
            missing_source: None,
        };
        let frames = [frame("internal/poll.(*FD).Read"), frame("os.(*File).Read"), frame("main.main")];
        assert_eq!(super::first_frame(&frames, false), 0, "a step into the standard library shows where it is");
        let panic = [frame("runtime.gopanic"), frame("main.main")];
        assert_eq!(super::first_frame(&panic, true), 1);
        assert_eq!(super::first_frame(&panic[..1], true), 0);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_refused_attach_names_ptrace_scope_only_when_it_restricts() {
        use super::start::attach_hint;
        let refused = "error: attach failed: Operation not permitted";
        assert!(attach_hint(refused, Some("1\n")).contains("ptrace_scope"));
        assert!(attach_hint(refused, Some("0\n")).contains("another user"));
        assert_eq!(attach_hint("process 4242 not found", Some("1")), "");
    }

    #[test]
    fn gdbs_locals_open_with_its_arguments_and_other_adapters_open_their_first_scope() {
        let scopes = |names: &[&str]| names.iter().map(|n| Node::text(n, String::new())).collect::<Vec<_>>();
        assert_eq!(local_scopes(&scopes(&["Arguments", "Locals", "Registers"])), 2);
        assert_eq!(local_scopes(&scopes(&["Locals", "Globals", "Registers"])), 1);
        assert_eq!(local_scopes(&scopes(&["Arguments", "Registers"])), 1);
        assert_eq!(local_scopes(&[]), 0);
    }

    #[test]
    fn the_adapters_stale_thread_state_is_dropped_from_the_name() {
        use super::thread_title;
        assert_eq!(thread_title("\"main\"@1 in group \"main\": RUNNING"), "\"main\"@1 in group \"main\"");
        assert_eq!(thread_title("worker: pool"), "worker: pool");
    }

    #[test]
    fn plugins_hear_of_the_classes_each_session_reloaded() {
        use super::DebugSessionId;
        let result = |classes: &[&str], error: Option<&str>| {
            let changed_classes = classes.iter().map(|c| (*c).to_owned()).collect();
            Ok(ide_dap::HotSwapResult { changed_classes, error_message: error.map(Into::into) })
        };
        let (id, config) = (DebugSessionId(3), "orders".to_owned());
        assert_eq!(redefined(id, Some(&config), &result(&[], None)), None);
        let event = redefined(id, Some(&config), &result(&["a.App"], None)).unwrap();
        assert_eq!((event.session.as_str(), event.config.as_deref()), ("3", Some("orders")));
        assert_eq!((event.classes, event.error), (vec!["a.App".to_owned()], None));
        let refused = redefined(id, None, &result(&[], Some("add method not implemented"))).unwrap();
        assert_eq!((refused.config, refused.error.as_deref()), (None, Some("add method not implemented")));
    }

    #[test]
    fn the_reload_result_is_worded_as_in_idea() {
        use super::*;
        assert_eq!(hot_swap_message(0, &[]).1, "Loaded classes are up to date. Nothing to reload.");
        assert_eq!(hot_swap_message(1, &[]).1, "1 class reloaded");
        assert_eq!(hot_swap_message(3, &[]).1, "3 classes reloaded");
        let obsolete = ["JVM contains obsolete methods".to_owned()];
        assert_eq!(hot_swap_message(1, &obsolete).0, Level::Warning);
        let (level, text) = hot_swap_message(0, &["add method not implemented".to_owned()]);
        assert_eq!((level, text.as_str()), (Level::Error, "Hot Swap failed: add method not implemented"));
    }

    use super::{
        DbgMenu, DebugSessionId, Kind, MAX_CONSOLE, Node, Session, flatten, label_entry, local_scopes, menu_rows,
        node_at,
    };
    use crate::ui::ctxpop::Row;
    use ide_dap::DebugCapabilities;

    fn enabled(rows: &[Row]) -> Vec<(String, bool)> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Item { label, enabled, .. } => Some((label.clone(), *enabled)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn more_menu_disables_what_the_adapter_or_the_state_cannot_do() {
        let none = DebugCapabilities::default();
        let all = DebugCapabilities { restart_frame: true, jvm_memory: true, goto_targets: true, ..Default::default() };
        let get = |rows: &[Row], l: &str| enabled(rows).into_iter().find(|(n, _)| n == l).map(|(_, e)| e);
        let running = menu_rows(&DbgMenu::More, false, false, &all);
        assert_eq!(get(&running, "Force Step Over"), Some(false));
        assert_eq!(get(&running, "Dump Threads"), Some(true));
        let paused = menu_rows(&DbgMenu::More, true, false, &none);
        assert_eq!(get(&paused, "Smart Step Into"), Some(true));
        assert_eq!(get(&paused, "Reset Frame"), Some(false));
        assert_eq!(get(&paused, "Set Next Statement"), Some(false));
        assert_eq!(get(&menu_rows(&DbgMenu::More, true, false, &all), "Set Next Statement"), Some(true));
        assert_eq!(get(&paused, "Dump Threads"), Some(false));
        let core = DebugCapabilities { core_dump: true, instruction_stepping: true, ..Default::default() };
        let core = menu_rows(&DbgMenu::More, true, false, &core);
        for row in ["Force Step Over", "Smart Step Into", "Step Over Instruction", "Run to Cursor"] {
            assert_eq!(get(&core, row), Some(false), "{row}: a core dump has no program to move");
        }
        assert_eq!(get(&core, "Evaluate Expression\u{2026}"), Some(true));
        let frame = menu_rows(&DbgMenu::Frame(0), true, true, &all);
        assert_eq!(enabled(&frame), [("Jump to Source".to_owned(), true), ("Reset Frame".to_owned(), true)]);
    }

    fn lines(s: &Session) -> Vec<(String, Kind)> {
        s.console.iter().map(|l| (l.text.clone(), l.kind)).collect()
    }

    #[test]
    fn child_sessions_go_under_the_tab_of_their_launch() {
        let id = DebugSessionId;
        let of = |sessions: &[(u64, Option<u64>)], pages: &[u64]| {
            let sessions: Vec<_> = sessions.iter().map(|(s, p)| (id(*s as _), p.map(|p| id(p as _)))).collect();
            let groups = super::grouped_sessions(&sessions, |s| pages.contains(&(s.0 as u64)));
            let plain = |(tab, owner, below): super::SessionGroup| {
                (
                    tab.0 as u64,
                    owner.0 as u64,
                    below.into_iter().map(|(s, depth)| (s.0 as u64, depth)).collect::<Vec<_>>(),
                )
            };
            groups.into_iter().map(plain).collect::<Vec<_>>()
        };
        let launches = [(1, None), (2, Some(1)), (5, None), (3, Some(2)), (4, Some(1))];
        assert_eq!(of(&launches, &[]), [(1, 1, vec![(2, 1), (3, 2), (4, 1)]), (5, 5, vec![])]);
        // A browser's launch has nothing to show: the tab is the page's, and closing it ends the launch.
        assert_eq!(of(&[(1, None), (2, Some(1)), (3, Some(2))], &[2]), [(2, 1, vec![(3, 1)])]);
        assert_eq!(of(&[(1, None)], &[]), [(1, 1, vec![])], "the page is not there yet");
        assert_eq!(of(&[(3, Some(1))], &[]), [(3, 3, vec![])], "the launch is gone");
    }

    #[test]
    fn output_chunks_are_joined_into_lines() {
        let mut s = Session::new(DebugSessionId(1));
        s.say(Kind::Out, "par");
        s.say(Kind::Out, "tial\nnext\n\nlast");
        s.say(Kind::Err, "oops\n");
        s.say(Kind::Out, "more");
        assert_eq!(
            lines(&s),
            [
                ("partial".to_owned(), Kind::Out),
                ("next".to_owned(), Kind::Out),
                (String::new(), Kind::Out),
                ("last".to_owned(), Kind::Out),
                ("oops".to_owned(), Kind::Err),
                ("more".to_owned(), Kind::Out),
            ]
        );
    }

    #[test]
    fn the_console_keeps_its_last_lines() {
        let mut s = Session::new(DebugSessionId(1));
        for i in 0..MAX_CONSOLE + 10 {
            s.say(Kind::Out, &format!("{i}\n"));
        }
        assert_eq!((s.console.len(), s.console[0].text.as_str()), (MAX_CONSOLE, "10"));
    }

    #[test]
    fn a_map_entry_s_fields_keep_their_adapter_names() {
        let mut children = vec![Node::text("0", "\"a\"".into()), Node::text("1", "1".into())];
        label_entry(&mut children);
        let shown: Vec<_> = children.iter().map(|n| (n.name.as_str(), n.adapter_name())).collect();
        assert_eq!(shown, [("key", "0"), ("value", "1")]);
    }

    #[test]
    fn the_variables_tree_lists_only_what_is_open() {
        let leaf = |name: &str| Node::text(name, String::new());
        let mut root = leaf("a");
        root.children = Some(vec![leaf("b"), leaf("c")]);
        let mut tree = vec![root, leaf("d")];
        let names = |t: &[Node]| {
            flatten(t, &Default::default()).into_iter().map(|(p, d, n)| (p, d, n.name.clone())).collect::<Vec<_>>()
        };
        assert_eq!(names(&tree), [(vec![0], 0, "a".into()), (vec![1], 0, "d".into())]);
        node_at(&mut tree, &[0]).unwrap().open = true;
        assert_eq!(names(&tree)[2], (vec![0, 1], 1, "c".into()));
        assert!(node_at(&mut tree, &[0, 5]).is_none());
    }
}
