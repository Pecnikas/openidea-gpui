//! The terminal: a VT engine (`alacritty_terminal`) behind a GPUI view, and the tool window with its tabs.
//!
//! Output reaches the view through a bounded [`pipe`]: the host thread that reads the pty blocks
//! when the UI falls behind, so a flood (`yes`) costs time, not memory. The view drains the pipe
//! in budgeted batches, one repaint per batch; the grid keeps at most [`SCROLLBACK`] lines.

pub mod completion;
mod images;
mod paint;
mod panel;
mod replay;
mod typing;

pub(crate) use paint::default_color;
use paint::{from_rgb, size_of};
pub use panel::{TermPanel, shell_labels, tab_options};
pub use typing::encode_key;

pub use replay::{replayed, without_queries};

use crate::app::serial::Serial;
use crate::backend::{Backend, BackendEvent};
use crate::exec::links::{self, Link};
use crate::plugins::ui::console::Look;
use crate::shell::workspace::Workspace;
use crate::terminal::findbar::{Closed, FindBar};
use crate::ui::ctxpop;
use crate::ui::icons;
use crate::ui::theme::{self, metrics};
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Grid, Scroll};
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Processor, Rgb};
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, TerminalId};
use ide_host::ops::{self, Channel};
use ide_terminal::TerminalOptions;
use std::cell::{Cell as StdCell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::time::Duration;

pub const SCROLLBACK: usize = 10_000;
const QUEUED_CHUNKS: usize = 256;
const BATCH_BYTES: usize = 256 * 1024;
const FRAME: Duration = Duration::from_millis(8);

actions!(terminal, [Tab, BackTab, Interrupt, Find, NewTab]);
actions!(terminal, [CompletionUp, CompletionDown, CompletionEnter, CompletionTab, CompletionCancel, CompleteCommand]);

/// Key bindings that must beat the root's (tab moves focus, ctrl-c / cmd-c copy there).
fn bind_keys(cx: &mut App) {
    if cx.has_global::<Bound>() {
        return;
    }
    cx.set_global(Bound);
    let ctx = Some("Terminal");
    cx.bind_keys([
        KeyBinding::new("tab", Tab, ctx),
        KeyBinding::new("shift-tab", BackTab, ctx),
        KeyBinding::new("ctrl-c", Interrupt, ctx),
        KeyBinding::new("ctrl-space", CompleteCommand, ctx),
        KeyBinding::new("up", CompletionUp, Some("TerminalCompletion")),
        KeyBinding::new("down", CompletionDown, Some("TerminalCompletion")),
        KeyBinding::new("enter", CompletionEnter, Some("TerminalCompletion")),
        KeyBinding::new("tab", CompletionTab, Some("TerminalCompletion")),
        KeyBinding::new("escape", CompletionCancel, Some("TerminalCompletion")),
        // Ctrl+C and Ctrl+V belong to the shell.
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-c", input::Copy, ctx),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-shift-v", input::Paste, ctx),
        KeyBinding::new("cmd-c", input::Copy, ctx),
        KeyBinding::new("cmd-v", input::Paste, ctx),
    ]);
    // Ctrl+C is the shell's own key there.
    if !cfg!(target_os = "macos") {
        cx.bind_keys([
            KeyBinding::new("ctrl-shift-c", input::Copy, ctx),
            KeyBinding::new("ctrl-shift-v", input::Paste, ctx),
        ]);
    }
}

struct Bound;

impl Global for Bound {}

#[derive(Clone)]
pub struct Sink {
    tx: SyncSender<String>,
    wake: UnboundedSender<()>,
    armed: Arc<AtomicBool>,
}

pub struct Feed {
    rx: Receiver<String>,
    wake: UnboundedReceiver<()>,
    armed: Arc<AtomicBool>,
}

/// Starts a tab's process at the given columns and rows, sending its output to the sink.
type Spawn = Box<dyn FnOnce(u16, u16, Sink, &mut App) -> Task<ide_core::IdeResult<ide_terminal::TerminalInfo>>>;

pub fn pipe() -> (Sink, Feed) {
    let (tx, rx) = sync_channel(QUEUED_CHUNKS);
    let (wake_tx, wake) = unbounded();
    let armed = Arc::new(AtomicBool::new(false));
    (Sink { tx, wake: wake_tx, armed: armed.clone() }, Feed { rx, wake, armed })
}

impl Sink {
    /// Blocks while the queue is full; for host threads only.
    pub fn send(&self, text: String) {
        if self.tx.send(text).is_ok() {
            self.arm();
        }
    }

    /// Drops the text instead of blocking; for the UI thread.
    pub fn try_send(&self, text: String) {
        if self.tx.try_send(text).is_ok() {
            self.arm();
        }
    }

    fn arm(&self) {
        if !self.armed.swap(true, Ordering::SeqCst) {
            self.wake.unbounded_send(()).ok();
        }
    }
}

#[derive(Clone, Default)]
struct Proxy(Rc<RefCell<Vec<Event>>>);

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        self.0.borrow_mut().push(event);
    }
}

struct Dims {
    cols: usize,
    rows: usize,
}

impl Dimensions for Dims {
    fn total_lines(&self) -> usize {
        self.rows
    }

    fn screen_lines(&self) -> usize {
        self.rows
    }

    fn columns(&self) -> usize {
        self.cols
    }
}

pub type Send_ = Box<dyn Fn(String, &mut App)>;
pub type Resized = Box<dyn Fn(u16, u16, &mut App)>;
/// The most rows a line is followed up or down from the one asked about.
const MAX_WRAPPED: i32 = 50;

/// A printed line and where each of its characters sits, as (grid line, column).
struct WholeLine {
    first: i32,
    last: i32,
    text: String,
    cells: Vec<(i32, usize)>,
}

pub type LinkOpened = Rc<dyn Fn(Link, &mut App)>;
pub type IsFile = Rc<dyn Fn(&str) -> bool>;
/// The links of `loggerlinks::find` that lead somewhere.
pub type KnownClasses = Rc<dyn Fn(Vec<Link>, &App) -> Task<Vec<Link>>>;

/// Columns of a grid that does not wrap: longer lines are scrolled sideways.
const UNWRAPPED_COLS: u16 = 512;

struct InlinePicture {
    row: i32,
    col: usize,
    rows: usize,
    cols: usize,
    image: Rc<RefCell<Option<Arc<RenderImage>>>>,
    _decode: Task<()>,
}

pub struct TermView {
    graphics: images::Decoder,
    pictures: Vec<InlinePicture>,
    /// Painted pictures that left the grid, until their textures leave the GPU atlas.
    evicted: Vec<Arc<RenderImage>>,
    term: Term<Proxy>,
    parser: Processor,
    events: Rc<RefCell<Vec<Event>>>,
    send: Send_,
    resized: Resized,
    /// A plain pipe has no line discipline: show what is typed and send `\n` for enter.
    line_mode: bool,
    pub title: String,
    focus: FocusHandle,
    cell: Size2,
    bounds: Bounds<Pixels>,
    selecting: bool,
    scrolled: f32,
    /// Text the input method is composing; shown at the cursor, sent when committed.
    marked: Option<String>,
    task: Option<Task<()>>,
    opened: Option<LinkOpened>,
    /// Whether a path in the output is a file (terminals): such output also links names without an extension and
    /// results grouped under their file.
    is_file: Option<IsFile>,
    known_classes: Option<KnownClasses>,
    /// The line under the pointer whose logger classes were looked up last, and those the project has.
    classes: (String, Vec<Link>),
    /// The link under the pointer: the viewport row of its line, its column range, counted on over the rows the line
    /// wraps to, and what a plugin says about it.
    hover: Option<(i32, usize, usize, Option<String>)>,
    /// The window whose plugins may style this output and add links to it (Run consoles).
    pub(crate) plugin_rules: Option<Arc<str>>,
    down_at: Option<Point<Pixels>>,
    no_wrap: bool,
    hscroll: usize,
    viewport_cols: u16,
    /// The latched Scroll to End: new output keeps the view at the bottom until the user scrolls up.
    follow: bool,
    /// The query of the find bar: every match of it on screen is tinted, the selected one stronger.
    found: String,
    prefs: Prefs,
    completion: completion::Completion,
}

/// Settings › Tools › Terminal options a view applies as it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    /// The cursor while the program has not asked for another one.
    pub cursor: CursorShape,
    /// Mouse clicks and the wheel go to programs that ask for them (vim, htop).
    pub mouse_reporting: bool,
    pub copy_on_selection: bool,
    /// The font family and size; `None`: the editor's.
    pub font: Option<(SharedString, f32)>,
    /// Multiple of the default line spacing.
    pub line_height: f32,
    /// Lines kept above the screen.
    pub scrollback: usize,
    /// When the command completion popup opens by itself.
    pub popups: completion::Popups,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            cursor: CursorShape::Block,
            mouse_reporting: true,
            copy_on_selection: false,
            font: None,
            line_height: 1.,
            scrollback: SCROLLBACK,
            popups: Default::default(),
        }
    }
}

impl Prefs {
    pub fn of(settings: &ide_core::workflow_settings::TerminalSettings) -> Self {
        let cursor = match settings.cursor_shape.as_str() {
            "underline" => CursorShape::Underline,
            "bar" => CursorShape::Beam,
            _ => CursorShape::Block,
        };
        let family = settings.font_family.trim();
        let font = (!settings.use_editor_font && !family.is_empty())
            .then(|| (SharedString::from(family.to_owned()), settings.font_size.clamp(6., 72.)));
        Self {
            cursor,
            mouse_reporting: settings.mouse_reporting,
            copy_on_selection: settings.copy_on_selection,
            font,
            line_height: if settings.use_editor_font || !settings.line_height.is_finite() {
                1.
            } else {
                settings.line_height.clamp(0.5, 3.)
            },
            scrollback: settings.scrollback_lines.min(MAX_SCROLLBACK) as usize,
            popups: completion::Popups::of(&settings.completion_popup),
        }
    }

    /// The family and size the grid is drawn in: the configured font, else the editor's.
    fn font(&self, theme: &gpui_kit::component::Theme) -> (SharedString, Pixels) {
        match &self.font {
            Some((family, size)) => (family.clone(), px(*size)),
            None => (theme.mono_font_family.clone(), theme.mono_font_size),
        }
    }
}

/// The most scrollback lines a terminal keeps, whatever the settings say.
pub const MAX_SCROLLBACK: u32 = 100_000;

#[derive(Clone, Copy)]
struct Size2 {
    w: Pixels,
    h: Pixels,
}

impl EventEmitter<()> for TermView {}

impl Focusable for TermView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TermView {
    pub fn new(send: Send_, resized: Resized, line_mode: bool, cx: &mut Context<Self>) -> Self {
        bind_keys(cx);
        cx.on_release(|this, cx| {
            this.evict(|_| false);
            this.release_pictures(None, cx);
        })
        .detach();
        let proxy = Proxy::default();
        let config = Config { scrolling_history: SCROLLBACK, ..Config::default() };
        Self {
            events: proxy.0.clone(),
            term: Term::new(config, &Dims { cols: 80, rows: 24 }, proxy),
            parser: Processor::new(),
            graphics: images::Decoder::default(),
            pictures: Vec::new(),
            evicted: Vec::new(),
            send,
            resized,
            line_mode,
            title: String::new(),
            focus: cx.focus_handle(),
            cell: Size2 { w: px(8.), h: px(16.) },
            bounds: Bounds::default(),
            selecting: false,
            scrolled: 0.,
            marked: None,
            task: None,
            opened: None,
            is_file: None,
            known_classes: None,
            classes: Default::default(),
            hover: None,
            plugin_rules: None,
            down_at: None,
            no_wrap: false,
            hscroll: 0,
            viewport_cols: 80,
            follow: true,
            found: String::new(),
            prefs: Prefs::default(),
            completion: Default::default(),
        }
    }

    pub fn set_prefs(&mut self, prefs: Prefs, cx: &mut Context<Self>) {
        if self.prefs != prefs {
            self.apply_prefs(prefs);
            cx.notify();
        }
    }

    fn apply_prefs(&mut self, prefs: Prefs) {
        if prefs.scrollback != self.prefs.scrollback {
            self.term.set_options(Config { scrolling_history: prefs.scrollback, ..Config::default() });
        }
        self.prefs = prefs;
    }

    pub fn prefs(&self) -> &Prefs {
        &self.prefs
    }

    pub fn size(&self) -> (u16, u16) {
        (self.term.columns() as u16, self.term.screen_lines() as u16)
    }

    pub fn grid(&self) -> &Grid<Cell> {
        self.term.grid()
    }

    pub fn history(&self) -> usize {
        self.term.history_size()
    }

    pub fn display_offset(&self) -> usize {
        self.term.grid().display_offset()
    }

    /// Everything the terminal holds, scrollback included, rows joined by newlines.
    pub fn text(&self) -> String {
        let (top, bottom) = (self.term.topmost_line(), self.term.bottommost_line());
        self.term.bounds_to_string(GridPoint::new(top, Column(0)), GridPoint::new(bottom, self.term.last_column()))
    }

    /// Clears the screen, the scrollback and the modes, as a new terminal has them.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.process("\x1bc\x1b[3J", cx);
    }

    pub fn attach(&mut self, feed: Feed, cx: &mut Context<Self>) {
        let Feed { rx, mut wake, armed } = feed;
        self.task = Some(cx.spawn(async move |this, cx| {
            while wake.next().await.is_some() {
                armed.store(false, Ordering::SeqCst);
                loop {
                    let mut batch = String::new();
                    let mut closed = false;
                    while batch.len() < BATCH_BYTES {
                        match rx.try_recv() {
                            Ok(chunk) => batch.push_str(&chunk),
                            Err(TryRecvError::Empty) => break,
                            Err(TryRecvError::Disconnected) => {
                                closed = true;
                                break;
                            }
                        }
                    }
                    if batch.is_empty() {
                        break;
                    }
                    if this.update(cx, |this, cx| this.process(&batch, cx)).is_err() {
                        return;
                    }
                    if closed {
                        break;
                    }
                    if batch.len() >= BATCH_BYTES {
                        cx.background_executor().timer(FRAME).await;
                    }
                }
            }
        }));
    }

    fn advance_text(&mut self, bytes: &[u8]) {
        if self.pictures.is_empty() && self.completion.prompt.is_none() {
            self.parser.advance(&mut self.term, bytes);
            return;
        }
        let before = self.history();
        let last = i32::from(self.size().1) - 1;
        let cell = |grid: &Grid<Cell>, row: i32| std::ptr::from_ref(&grid[GridPoint::new(Line(row), Column(0))]);
        let bottom = cell(self.grid(), last);
        self.parser.advance(&mut self.term, bytes);
        let history = self.history();
        let mut shift = history.saturating_sub(before);
        if history == self.prefs.scrollback || self.term.mode().contains(TermMode::ALT_SCREEN) {
            // A full ring scrolls without increasing history, including on soft wraps.
            // Alacritty rotates the rows. Compare addresses only, never dereference a
            // pointer after feeding the parser. Release images if that row disappeared.
            let lines = bytes.iter().filter(|b| **b == b'\n').count();
            let capacity = history + self.size().1 as usize;
            if lines >= capacity {
                self.completion.prompt = None;
                self.evict(|_| false);
                return;
            }
            let Some(moved) =
                (shift..capacity).take(bytes.len() + 1).find(|&n| cell(self.grid(), last - n as i32) == bottom)
            else {
                self.completion.prompt = None;
                self.evict(|_| false);
                return;
            };
            shift = moved;
        }
        self.move_prompt(-(shift as i32));
        self.evict(|picture| {
            picture.row -= shift as i32;
            picture.row + picture.rows as i32 > -(history as i32)
        });
    }

    /// The prompt moves with the grid, until it leaves the history.
    fn move_prompt(&mut self, rows: i32) {
        let top = -(self.history() as i32);
        self.completion.prompt =
            self.completion.prompt.map(|(row, col)| (row + rows, col)).filter(|(row, _)| *row >= top);
    }

    fn evict(&mut self, mut keep: impl FnMut(&mut InlinePicture) -> bool) {
        let evicted = &mut self.evicted;
        self.pictures.retain_mut(|picture| {
            let kept = keep(picture);
            if !kept && let Some(image) = picture.image.borrow().clone() {
                evicted.push(image);
            }
            kept
        });
    }

    /// `window` is the one being updated, which `App::drop_image` cannot reach on its own.
    fn release_pictures(&mut self, mut window: Option<&mut Window>, cx: &mut App) {
        for image in self.evicted.drain(..) {
            cx.drop_image(image, window.as_deref_mut());
        }
    }

    fn place_picture(&mut self, picture: images::Picture, cx: &mut Context<Self>) {
        let point = self.grid().cursor.point;
        let (width, height) = self.size();
        let cols = picture
            .cols
            .unwrap_or_else(|| picture.width.div_ceil(f32::from(self.cell.w).ceil().max(1.) as usize))
            .clamp(1, (width as usize).saturating_sub(point.column.0).max(1));
        let rows = picture
            .rows
            .unwrap_or_else(|| picture.height.div_ceil(f32::from(self.cell.h).ceil().max(1.) as usize))
            .clamp(1, height as usize);
        let advance = picture.advance;
        // Drop the task together with its anchor. No detached queue of pending decodes.
        if self.pictures.len() >= 8 {
            let mut first = true;
            self.evict(|_| !std::mem::take(&mut first));
        }
        let image = Rc::new(RefCell::new(None));
        let slot = image.clone();
        let task = cx.background_spawn(async move {
            let mut rgba = picture.decode()?;
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2); // GPUI stores BGRA.
            }
            Some(Arc::new(RenderImage::new(vec![::image::Frame::new(rgba)])))
        });
        let decode = cx.spawn(async move |this, cx| {
            let result = task.await;
            *slot.borrow_mut() = result;
            this.update(cx, |_, cx| cx.notify()).ok();
        });
        self.pictures.push(InlinePicture {
            row: point.line.0,
            col: point.column.0,
            rows,
            cols,
            image,
            _decode: decode,
        });
        if advance {
            self.advance_text(&b"\r\n".repeat(rows));
        }
    }

    #[cfg(feature = "test-support")]
    pub fn picture_images(&self) -> Vec<Arc<RenderImage>> {
        self.pictures.iter().filter_map(|p| p.image.borrow().clone()).collect()
    }

    #[cfg(feature = "test-support")]
    pub fn picture_positions(&self) -> Vec<(i32, usize)> {
        self.pictures.iter().filter(|p| p.image.borrow().is_some()).map(|p| (p.row, p.col)).collect()
    }

    pub fn process(&mut self, text: &str, cx: &mut Context<Self>) {
        if !self.graphics.active() && !text.as_bytes().contains(&27) {
            self.advance_text(text.as_bytes());
        } else {
            for part in self.graphics.feed(text.as_bytes()) {
                match part {
                    images::Part::Text(bytes) => self.advance_text(&bytes),
                    images::Part::Clear => {
                        self.completion.prompt = None;
                        self.evict(|_| false)
                    }
                    images::Part::Mark(mark) => self.shell_mark(&mark),
                    images::Part::Reply(reply) => (self.send)(reply, cx),
                    images::Part::Picture(picture) => self.place_picture(picture, cx),
                }
            }
        }
        if self.follow {
            self.term.scroll_display(Scroll::Bottom);
        }
        let events: Vec<Event> = self.events.borrow_mut().drain(..).collect();
        for event in events {
            match event {
                Event::PtyWrite(reply) => (self.send)(reply, cx),
                Event::Title(title) => self.title = title,
                Event::ResetTitle => self.title.clear(),
                Event::ClipboardStore(_, text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                Event::ColorRequest(index, format) => {
                    let color = self.palette(index, cx);
                    (self.send)(format(color), cx);
                }
                Event::TextAreaSizeRequest(format) => {
                    let (cols, rows) = self.size();
                    let size = WindowSize {
                        num_lines: rows,
                        num_cols: cols,
                        cell_width: f32::from(self.cell.w) as u16,
                        cell_height: f32::from(self.cell.h) as u16,
                    };
                    (self.send)(format(size), cx);
                }
                _ => {}
            }
        }
        // A hidden view does not paint, so it does not release its pictures either.
        if self.evicted.len() > 8 {
            self.release_pictures(None, cx);
        }
        self.completion_echoed(cx);
        cx.emit(());
        cx.notify();
    }

    /// Typed or pasted text to the process.
    pub fn marked(&self) -> Option<&str> {
        self.marked.as_deref()
    }

    pub fn write(&mut self, text: String, cx: &mut Context<Self>) {
        self.completion_input(&text);
        self.marked = None;
        self.term.selection = None;
        self.follow = true;
        self.term.scroll_display(Scroll::Bottom);
        if self.line_mode {
            self.process(&text.replace('\r', "\r\n"), cx);
            (self.send)(text.replace('\r', "\n"), cx);
        } else {
            (self.send)(text, cx);
        }
    }

    /// The selected text, when there is any.
    pub fn selection(&self) -> Option<String> {
        self.term.selection_to_string().filter(|t| !t.is_empty())
    }

    /// Selects everything the terminal holds, scrollback included.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        let top = GridPoint::new(self.term.topmost_line(), Column(0));
        let bottom = GridPoint::new(self.term.bottommost_line(), self.term.last_column());
        let mut selection = Selection::new(SelectionType::Simple, top, Side::Left);
        selection.update(bottom, Side::Right);
        self.term.selection = Some(selection);
        cx.notify();
    }

    /// Whether the program gets the clicks.
    pub fn takes_mouse(&self) -> bool {
        self.prefs.mouse_reporting && self.term.mode().intersects(TermMode::MOUSE_MODE)
    }

    pub fn copy(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = self.term.selection_to_string().filter(|t| !t.is_empty()) {
            cx.default_global::<crate::edit::actions::ClipHistory>().record(text.clone(), false);
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        } else if !cfg!(target_os = "macos") && self.term.mode().intersects(TermMode::MOUSE_MODE) {
            // A program that tracks the mouse keeps its own selection and copies it on ^C.
            self.write("\x03".into(), cx);
        }
    }

    /// Whether the program asked for pasted text to be bracketed (it reads input as an editor does).
    pub fn bracketed_paste(&self) -> bool {
        self.term.mode().contains(TermMode::BRACKETED_PASTE)
    }

    /// Sends `text` to the program, in order with the keys typed into this view.
    pub fn input(&self, text: String, cx: &mut App) {
        (self.send)(text, cx);
    }

    pub fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        self.paste_text(&text, cx);
    }

    fn paste_text(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if self.term.mode().contains(TermMode::BRACKETED_PASTE) {
            // An embedded end marker would let pasted text escape the bracket.
            let text = text.replace("\x1b[201~", "");
            self.write(format!("\x1b[200~{text}\x1b[201~"), cx);
        } else {
            self.write(text, cx);
        }
    }

    pub fn resize(&mut self, cols: u16, rows: u16, cx: &mut App) {
        if self.size() != (cols, rows) {
            let reflows = cols != self.size().0;
            if reflows {
                // Reflow can split the anchor's logical line at an arbitrary cell.
                self.evict(|_| false);
            }
            self.completion.close();
            let point = self.grid().cursor.point;
            let cursor = point.line.0;
            // Nothing is typed yet: the prompt ends where the cursor goes. Else the shell draws a new one.
            let fresh = self.completion.prompt == Some((cursor, point.column.0));
            let before = self.history();
            self.term.resize(Dims { cols: cols as usize, rows: rows as usize });
            self.reclaim_blank_rows(before, cols as usize, rows as usize);
            let shift = self.grid().cursor.point.line.0 - cursor;
            let history = self.history() as i32;
            if reflows {
                let point = self.grid().cursor.point;
                self.completion.prompt = fresh.then_some((point.line.0, point.column.0));
            } else {
                self.move_prompt(shift);
            }
            self.evict(|picture| {
                picture.row += shift;
                picture.row < rows as i32 && picture.row + picture.rows as i32 > -history
            });
            (self.resized)(cols, rows, cx);
        }
    }

    /// Tells a program that just started the size, which can have changed since it was asked to start.
    pub fn tell_size(&mut self, cx: &mut App) {
        let (cols, rows) = self.size();
        (self.resized)(cols, rows, cx);
    }

    /// Reflowing a narrower grid pushes the head of a wrapped line into the scrollback while blank rows stay below
    /// the cursor; growing and shrinking the height again takes those blank rows instead. The rows below the cursor
    /// that hold text and a view scrolled up stay as they are; the cursors follow their text.
    /// shortcut: with the scrollback full the history size does not grow, so nothing is reclaimed then.
    fn reclaim_blank_rows(&mut self, history_before: usize, cols: usize, rows: usize) {
        let pushed = self.history().saturating_sub(history_before);
        if pushed == 0 || self.display_offset() > 0 {
            return;
        }
        let cursor = self.term.grid().cursor.point.line.0.max(0) as usize;
        let blank = (cursor + 1..rows).rev().take_while(|r| self.row_is_blank(Line(*r as i32))).count();
        let take = pushed.min(blank);
        if take == 0 {
            return;
        }
        self.term.resize(Dims { cols, rows: rows + take });
        self.term.resize(Dims { cols, rows });
    }

    fn set_grid(&mut self, cols: u16, rows: u16, cell: Size2, bounds: Bounds<Pixels>, cx: &mut App) {
        self.cell = cell;
        self.bounds = bounds;
        self.viewport_cols = cols;
        self.hscroll = self.hscroll.min(self.max_hscroll());
        self.resize(if self.no_wrap { cols.max(UNWRAPPED_COLS) } else { cols }, rows, cx);
    }

    fn max_hscroll(&self) -> usize {
        if self.no_wrap { (self.term.columns()).saturating_sub(self.viewport_cols as usize) } else { 0 }
    }

    /// Clicking a link in the output calls `opened`.
    pub fn on_link(&mut self, opened: LinkOpened) {
        self.opened = Some(opened);
    }

    /// The output may name classes: `known` tells which of them the project has.
    pub fn look_up_classes(&mut self, known: KnownClasses) {
        self.known_classes = Some(known);
    }

    /// Looks the logger classes of the line at `position` up, once while the pointer stays on it.
    fn hover_classes(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(known) = self.known_classes.clone() else { return };
        let Some(line) = self.printed_line(self.cell_at(position).0.line) else { return };
        if line.text == self.classes.0 {
            return;
        }
        self.classes = (line.text.clone(), Vec::new());
        let found = crate::exec::loggerlinks::find(&line.text, &links::find_links(&line.text));
        if found.is_empty() {
            return;
        }
        let known = known(found, cx);
        cx.spawn(async move |this, cx| {
            let known = known.await;
            this.update(cx, |this, cx| {
                if this.classes.0 == line.text && !known.is_empty() {
                    this.classes.1 = known;
                    this.hover_link(position, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn hover_link(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let hover = self.link_at(position, cx).map(|(row, s, e, link)| {
            let tooltip = if let Link::Plugin { tooltip, .. } = link { tooltip } else { None };
            (row, s, e, tooltip)
        });
        if hover != self.hover {
            self.hover = hover;
            cx.notify();
        }
    }

    pub fn check_files(&mut self, is_file: IsFile) {
        self.is_file = Some(is_file);
    }

    /// The links of a terminal's line besides those its text alone tells.
    fn terminal_links(&self, line: &WholeLine, found: &[Link]) -> Vec<Link> {
        let Some(is_file) = &self.is_file else { return Vec::new() };
        let mut next = line.first;
        let mut above = || {
            next = Some(next - 1).filter(|l| *l >= self.term.topmost_line().0)?;
            let line = self.whole_line(Line(next));
            next = line.first;
            Some(line.text)
        };
        let grouped = crate::terminal::termlinks::grouped(&line.text, &mut above)
            .filter(|g| found.iter().all(|l| l.range().0 >= g.range().1));
        let located = crate::terminal::termlinks::located(&line.text, found).into_iter();
        let located = located.filter(|l| matches!(l, Link::File { target, .. } if is_file(&target.path)));
        grouped.into_iter().chain(located).collect()
    }

    pub fn set_soft_wrap(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.no_wrap == !on {
            return;
        }
        self.no_wrap = !on;
        self.hscroll = 0;
        let (_, rows) = self.size();
        let cols = if on { self.viewport_cols } else { self.viewport_cols.max(UNWRAPPED_COLS) };
        self.resize(cols, rows, cx);
        cx.notify();
    }

    pub fn soft_wrap(&self) -> bool {
        !self.no_wrap
    }

    pub fn hscroll(&self) -> usize {
        self.hscroll
    }

    /// Erases the screen and the scrollback.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.process("\x1bc", cx);
        cx.notify();
    }

    /// Window position of the centre of the cell at viewport (`row`, `col`).
    pub fn position_of(&self, row: usize, col: usize) -> Point<Pixels> {
        self.bounds.origin + point(self.cell.w * (col as f32 + 0.5), self.cell.h * (row as f32 + 0.5))
    }

    pub fn unselect(&mut self) {
        self.term.selection = None;
    }

    pub fn following(&self) -> bool {
        self.follow
    }

    pub fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.follow = true;
        self.term.scroll_display(Scroll::Bottom);
        cx.notify();
    }

    /// Every cell is a space on the default background with no attribute.
    fn row_is_blank(&self, line: Line) -> bool {
        let grid = self.term.grid();
        (0..self.term.columns()).all(|c| {
            let cell = &grid[GridPoint::new(line, Column(c))];
            cell.c == ' ' && cell.flags.is_empty() && cell.bg == Color::Named(NamedColor::Background)
        })
    }

    fn line_text(&self, line: Line) -> String {
        let grid = self.term.grid();
        (0..self.term.columns()).map(|c| grid[GridPoint::new(line, Column(c))].c).collect()
    }

    /// The printed line `line` is part of, put together from the rows it wrapped to.
    fn whole_line(&self, line: Line) -> WholeLine {
        let grid = self.term.grid();
        let last = Column(self.term.columns() - 1);
        let wraps = |l: i32| grid[GridPoint::new(Line(l), last)].flags.contains(Flags::WRAPLINE);
        let (top, bottom) = (self.term.topmost_line().0, self.term.bottommost_line().0);
        let mut first = line.0;
        while first > top && line.0 - first < MAX_WRAPPED && wraps(first - 1) {
            first -= 1;
        }
        let mut out = WholeLine { first, last: first, text: String::new(), cells: Vec::new() };
        loop {
            for col in 0..=last.0 {
                let cell = &grid[GridPoint::new(Line(out.last), Column(col))];
                if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                    out.text.push(cell.c);
                    out.cells.push((out.last, col));
                }
            }
            if out.last >= bottom || out.last - first >= 2 * MAX_WRAPPED || !wraps(out.last) {
                break;
            }
            out.last += 1;
        }
        let text = out.text.trim_end().len();
        out.text.truncate(text);
        out.cells.truncate(out.text.chars().count());
        out
    }

    /// The part of a URL that grid row `l` consists of, its indent, and whether it fills the row up to its margin,
    /// which is as wide as the one on the left.
    fn url_row(&self, l: i32) -> Option<(usize, String, bool)> {
        let (top, bottom, columns) = (self.term.topmost_line().0, self.term.bottommost_line().0, self.term.columns());
        let wraps = |l: i32| {
            let last = GridPoint::new(Line(l), Column(columns - 1));
            (top..=bottom).contains(&l) && self.term.grid()[last].flags.contains(Flags::WRAPLINE)
        };
        if !(top..=bottom).contains(&l) || wraps(l) || wraps(l - 1) {
            return None;
        }
        let row = self.line_text(Line(l));
        let part = row.trim();
        let url = |c: char| c.is_ascii_alphanumeric() || "-.~:/?#[]@!$&'()*+,;=%_".contains(c);
        if part.is_empty() || !part.chars().all(url) {
            return None;
        }
        let indent = row.len() - row.trim_start().len();
        Some((indent, part.to_owned(), indent * 2 + part.len() >= columns))
    }

    /// The URL holding row `line` when the program broke it into rows itself, as terminal UIs do with a long sign-in
    /// link: rows of nothing but the URL, all but the last one filled.
    fn broken_url(&self, line: Line) -> Option<WholeLine> {
        let starts = |part: &str| part.starts_with("https://") || part.starts_with("http://");
        let (indent, mut part, _) = self.url_row(line.0)?;
        let mut first = line.0;
        while !starts(&part) {
            first -= 1;
            let (above, text, full) = self.url_row(first).filter(|_| line.0 - first < MAX_WRAPPED)?;
            if above != indent || !full {
                return None;
            }
            part = text;
        }
        let mut out = WholeLine { first, last: first, text: String::new(), cells: Vec::new() };
        let mut next = self.url_row(first);
        while let Some((_, part, full)) = next {
            out.cells.extend((0..part.len()).map(|i| (out.last, indent + i)));
            out.text.push_str(&part);
            next = Some(out.last + 1)
                .filter(|l| full && l - first < MAX_WRAPPED)
                .and_then(|l| self.url_row(l))
                .filter(|(i, part, _)| *i == indent && !starts(part));
            out.last += i32::from(next.is_some());
        }
        (out.last > first).then_some(out)
    }

    /// `whole_line` when the program printed it: the IDE's own lines are dim.
    fn printed_line(&self, line: Line) -> Option<WholeLine> {
        let line = self.whole_line(line);
        let (_, at) = line.text.chars().zip(&line.cells).find(|(c, _)| *c != ' ')?;
        let own = self.term.grid()[GridPoint::new(Line(at.0), Column(at.1))].flags.contains(Flags::DIM);
        (!own).then_some(line)
    }

    fn rules(&self, cx: &App) -> Option<Arc<crate::plugins::ui::console::Rules>> {
        let window = self.plugin_rules.as_ref()?;
        Some(crate::plugins::ui::console::rules(window, cx)).filter(|r| !r.is_empty())
    }

    /// How plugins want the cells on screen to look, by grid line and column.
    pub fn plugin_looks(&self, cx: &App) -> HashMap<(i32, usize), Look> {
        let mut out = HashMap::new();
        let Some(rules) = self.rules(cx) else { return out };
        let offset = self.display_offset() as i32;
        let mut line = -offset;
        while line < self.term.screen_lines() as i32 - offset {
            if let Some(whole) = self.printed_line(Line(line)) {
                let chars: Vec<usize> = whole.text.char_indices().map(|(i, _)| i).collect();
                for (range, look) in rules.looks(&whole.text) {
                    let from = chars.partition_point(|i| *i < range.start);
                    let to = chars.partition_point(|i| *i < range.end);
                    out.extend(whole.cells[from..to].iter().map(|c| (*c, look)));
                }
                line = whole.last.max(line);
            }
            line += 1;
        }
        out
    }

    /// The link under `position`, as `hover` has it, and the link itself. A long one goes on over the rows the terminal
    /// wrapped it to.
    fn link_at(&self, position: Point<Pixels>, cx: &App) -> Option<(i32, usize, usize, Link)> {
        self.opened.as_ref()?;
        let (point, _) = self.cell_at(position);
        let rules = self.rules(cx);
        let line = match self.broken_url(point.line) {
            Some(url) => url,
            None if rules.is_some() => self.printed_line(point.line)?,
            None => self.whole_line(point.line),
        };
        let columns = self.term.columns();
        let at = |(l, c): (i32, usize)| (l - line.first) as usize * columns + c;
        let col = at((point.line.0, point.column.0));
        let row = line.first + self.display_offset() as i32;
        let mut found = rules.map_or_else(|| links::find_links(&line.text), |r| r.links(&line.text));
        let more = self.terminal_links(&line, &found);
        found.extend(more);
        if line.text == self.classes.0 {
            found.extend(self.classes.1.iter().cloned());
        }
        found.into_iter().find_map(|l| {
            let (s, e) = l.range();
            let last = *line.cells.get(e.checked_sub(1)?)?;
            // A wide character takes two cells: the second one is no part of the text.
            let wide = self.term.grid()[GridPoint::new(Line(last.0), Column(last.1))].flags.contains(Flags::WIDE_CHAR);
            let (s, e) = (at(*line.cells.get(s)?), at(last) + if wide { 2 } else { 1 });
            (s <= col && col < e).then_some((row, s, e, l))
        })
    }

    /// The link at a point of the window, for tests.
    #[doc(hidden)]
    pub fn link_shown_at(&self, position: Point<Pixels>, cx: &App) -> Option<Link> {
        self.link_at(position, cx).map(|(.., link)| link)
    }

    /// Every match of `query` (case-insensitive) in the scrollback, as (line, column) in reading order.
    fn matches(&self, query: &str) -> Vec<(i32, usize)> {
        self.matches_in(query, self.term.topmost_line().0..=self.term.bottommost_line().0)
    }

    fn matches_in(&self, query: &str, lines: std::ops::RangeInclusive<i32>) -> Vec<(i32, usize)> {
        let q: Vec<char> = query.to_lowercase().chars().collect();
        if q.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for line in lines {
            let lower: Vec<char> =
                self.line_text(Line(line)).chars().map(|c| c.to_lowercase().next().unwrap_or(c)).collect();
            out.extend((0..lower.len()).filter(|&c| lower.get(c..c + q.len()) == Some(&q[..])).map(|c| (line, c)));
        }
        out
    }

    fn selected_start(&self) -> Option<(i32, usize)> {
        let range = self.term.selection.as_ref()?.to_range(&self.term)?;
        Some((range.start.line.0, range.start.column.0))
    }

    /// Selects the next (or previous) match of `query` from the current selection and scrolls to it.
    pub fn find(&mut self, query: &str, forward: bool, cx: &mut Context<Self>) -> bool {
        self.find_counted(query, forward, cx).1 > 0
    }

    /// Like [`find`](Self::find), from one pass over the scrollback: the number (1-based, 0 when none) of the
    /// match now selected and the number of matches.
    pub fn find_counted(&mut self, query: &str, forward: bool, cx: &mut Context<Self>) -> (usize, usize) {
        self.found = query.to_owned();
        cx.notify();
        let hits = self.matches(query);
        if hits.is_empty() {
            return (0, 0);
        }
        let from = self.selected_start();
        let index = match (from, forward) {
            (None, true) => 0,
            (None, false) => hits.len() - 1,
            (Some(f), true) => hits.iter().position(|h| *h > f).unwrap_or(0),
            (Some(f), false) => hits.iter().rposition(|h| *h < f).unwrap_or(hits.len() - 1),
        };
        let (line, col) = hits[index];
        let mut selection = Selection::new(SelectionType::Simple, GridPoint::new(Line(line), Column(col)), Side::Left);
        selection
            .update(GridPoint::new(Line(line), Column(col + query.to_lowercase().chars().count() - 1)), Side::Right);
        self.term.selection = Some(selection);
        let visible = self.term.screen_lines() as i32;
        let offset = self.display_offset() as i32;
        if line + offset < 0 || line + offset >= visible {
            self.term.scroll_display(Scroll::Delta(-(line + offset) + visible / 2));
            self.follow = self.display_offset() == 0;
        }
        cx.notify();
        (index + 1, hits.len())
    }

    /// Which cells of the screen (row by row) lie in a match of the find bar's query; only the visible rows are scanned.
    pub fn found_cells(&self) -> Vec<bool> {
        let (columns, screen) = (self.term.columns(), self.term.screen_lines() as i32);
        let mut hit = vec![false; columns * screen as usize];
        if self.found.is_empty() {
            return hit;
        }
        let offset = self.display_offset() as i32;
        let len = self.found.to_lowercase().chars().count();
        for (line, col) in self.matches_in(&self.found, -offset..=screen - 1 - offset) {
            let row = (line + offset) as usize;
            let end = (col + len).min(columns);
            hit[row * columns + col..row * columns + end].fill(true);
        }
        hit
    }

    /// Stops tinting the matches of the find bar.
    pub fn end_find(&mut self, cx: &mut Context<Self>) {
        self.found = String::new();
        cx.notify();
    }

    /// The number (1-based, 0 when none is selected) of the selected match of `query` and the number of matches.
    pub fn find_status(&self, query: &str) -> (usize, usize) {
        let hits = self.matches(query);
        let at = self.selected_start().and_then(|f| hits.iter().position(|h| *h == f)).map_or(0, |i| i + 1);
        (at, hits.len())
    }

    fn palette(&self, index: usize, cx: &App) -> Rgb {
        match self.term.colors()[index] {
            Some(rgb) => rgb,
            None => {
                let c: Rgba = default_color(index, cx).into();
                Rgb { r: (c.r * 255.) as u8, g: (c.g * 255.) as u8, b: (c.b * 255.) as u8 }
            }
        }
    }

    fn hsla(&self, color: Color, cx: &App) -> Hsla {
        match color {
            Color::Spec(rgb) => from_rgb(rgb),
            Color::Named(name) => self.lookup(name as usize, cx),
            Color::Indexed(i) => self.lookup(i as usize, cx),
        }
    }

    fn lookup(&self, index: usize, cx: &App) -> Hsla {
        self.term.colors()[index].map_or_else(|| default_color(index, cx), from_rgb)
    }

    fn cell_at(&self, position: Point<Pixels>) -> (GridPoint, Side) {
        let local = position - self.bounds.origin;
        let (cols, rows) = self.size();
        let x = (local.x / self.cell.w).max(0.);
        let column = ((x as usize) + self.hscroll).min(cols as usize - 1);
        let row = ((local.y / self.cell.h).max(0.) as usize).min(rows as usize - 1);
        let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
        let line = Line(row as i32 - self.display_offset() as i32);
        (GridPoint::new(line, Column(column)), side)
    }

    fn report_mouse(&mut self, code: u8, press: bool, position: Point<Pixels>, cx: &mut Context<Self>) -> bool {
        let mode = *self.term.mode();
        if !self.prefs.mouse_reporting || !mode.intersects(TermMode::MOUSE_MODE) || !mode.contains(TermMode::SGR_MOUSE)
        {
            return false;
        }
        let (point, _) = self.cell_at(position);
        let row = point.line.0 + self.display_offset() as i32 + 1;
        let report = format!("\x1b[<{code};{};{row}{}", point.column.0 + 1, if press { 'M' } else { 'm' });
        (self.send)(report, cx);
        true
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        let button = match event.button {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            _ => 2,
        };
        if !event.modifiers.shift && self.report_mouse(button, true, event.position, cx) {
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        self.down_at = Some(event.position);
        let ty = match event.click_count {
            1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let (point, side) = self.cell_at(event.position);
        self.term.selection = Some(Selection::new(ty, point, side));
        self.selecting = true;
        cx.notify();
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.opened.is_some() && event.pressed_button.is_none() {
            self.hover_classes(event.position, cx);
            self.hover_link(event.position, cx);
        }
        if !self.selecting || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        let (point, side) = self.cell_at(event.position);
        if let Some(selection) = self.term.selection.as_mut() {
            selection.update(point, side);
        }
        cx.notify();
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let clicked = self.down_at.take().is_some_and(|d| (d - event.position).magnitude() < 4.);
        if self.selecting {
            self.selecting = false;
            if !clicked && self.prefs.copy_on_selection {
                self.copy(cx);
            }
            if clicked && let Some((.., link)) = self.link_at(event.position, cx) {
                self.term.selection = None;
                if let Some(opened) = self.opened.clone() {
                    opened(link, cx);
                }
                cx.notify();
            }
        } else if !event.modifiers.shift {
            let button = match event.button {
                MouseButton::Left => 0,
                MouseButton::Middle => 1,
                _ => 2,
            };
            self.report_mouse(button, false, event.position, cx);
        }
    }

    fn on_wheel(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        self.completion.close();
        let sideways = event.delta.pixel_delta(self.cell.w).x / self.cell.w;
        if self.no_wrap && sideways.abs() >= 1. {
            self.hscroll = (self.hscroll as i32 - sideways as i32).clamp(0, self.max_hscroll() as i32) as usize;
            cx.notify();
            return;
        }
        self.scrolled += event.delta.pixel_delta(self.cell.h).y / self.cell.h;
        let lines = self.scrolled as i32;
        if lines == 0 {
            return;
        }
        self.scrolled -= lines as f32;
        let mode = *self.term.mode();
        if self.prefs.mouse_reporting && mode.intersects(TermMode::MOUSE_MODE) && !event.modifiers.shift {
            let code = if lines > 0 { 64 } else { 65 };
            for _ in 0..lines.abs() {
                self.report_mouse(code, true, event.position, cx);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            let key = if lines > 0 { "up" } else { "down" };
            let arrow = encode_key(key, None, &Modifiers::default(), mode.contains(TermMode::APP_CURSOR));
            (self.send)(arrow.unwrap_or_default().repeat(lines.unsigned_abs() as usize), cx);
        } else {
            self.term.scroll_display(Scroll::Delta(lines));
            self.follow = self.display_offset() == 0;
            cx.notify();
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let app_cursor = self.term.mode().contains(TermMode::APP_CURSOR);
        let key = &event.keystroke;
        let m = &key.modifiers;
        // Text comes from the input method (layouts, composition, dead keys, emoji, dictation), not from key codes.
        if (key.key == "space" || key.key.chars().count() == 1) && !m.control && !m.alt && !m.platform {
            return;
        }
        if let Some(text) = encode_key(&key.key, key.key_char.as_deref(), &key.modifiers, app_cursor) {
            self.write(text, cx);
            cx.stop_propagation();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::paint::is_console_black;
    use super::{Prefs, SCROLLBACK, tab_options};
    use gpui_kit::SharedString;

    #[test]
    fn black_is_the_background_of_windows_10_consoles_on_a_light_terminal_only() {
        let (light, dark) = (gpui_kit::hsla(0., 0., 1., 1.), gpui_kit::hsla(0., 0., 0.1, 1.));
        assert!(is_console_black(Some(19045), light, false));
        assert!(!is_console_black(Some(22000), light, false), "Windows 11");
        assert!(!is_console_black(None, light, false), "another system");
        assert!(!is_console_black(Some(19045), dark, false));
        assert!(!is_console_black(Some(19045), light, true), "a full-screen program");
    }

    #[test]
    fn the_terminal_font_applies_only_without_the_editor_font_and_the_scrollback_is_capped() {
        let defaults = TerminalSettings::default();
        let prefs = Prefs::of(&defaults);
        assert_eq!((prefs.font.clone(), prefs.line_height, prefs.scrollback), (None, 1., SCROLLBACK));
        let own = TerminalSettings {
            use_editor_font: false,
            font_family: "Fira Code".into(),
            font_size: 15.,
            line_height: 1.4,
            scrollback_lines: u32::MAX,
            ..defaults
        };
        let prefs = Prefs::of(&own);
        assert_eq!(prefs.font, Some((SharedString::from("Fira Code"), 15.)));
        assert_eq!(prefs.line_height, 1.4);
        assert_eq!(prefs.scrollback, super::MAX_SCROLLBACK as usize);
        let editor_font = TerminalSettings { use_editor_font: true, ..own };
        assert_eq!(Prefs::of(&editor_font).line_height, 1., "the line height goes with the font setting");
    }
    use ide_core::workflow_settings::TerminalSettings;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_new_tab_takes_the_configured_shell_directory_and_environment_unless_the_tab_names_its_own() {
        let settings = TerminalSettings {
            shell_path: "/bin/bash".into(),
            shell_integration: true,
            start_directory: "sub".into(),
            env: [("A".to_owned(), "1".to_owned())].into(),
            ..Default::default()
        };
        let root = Path::new("/p");
        let options = tab_options(&settings, root, None, None, 80, 24);
        assert_eq!(options.shell.as_deref(), Some("/bin/bash"));
        assert!(options.shell_integration);
        assert_eq!(options.cwd.0, PathBuf::from("/p/sub"));
        assert_eq!(options.env.get("A").map(String::as_str), Some("1"));

        let options = tab_options(&settings, root, Some("/bin/zsh".into()), Some("/elsewhere".into()), 80, 24);
        assert_eq!(options.shell.as_deref(), Some("/bin/zsh"));
        assert_eq!(options.cwd.0, PathBuf::from("/elsewhere"));
        let plain = tab_options(&TerminalSettings::default(), root, None, None, 80, 24);
        assert_eq!((plain.shell, plain.cwd.0), (None, PathBuf::from("/p")));
        assert!(!plain.shell_integration);
    }
}
