//! The status bar as the web one: breadcrumbs and the notice on the left, the widgets of the active
//! file and the background tasks on the right (lowest priority first), the ones that do not fit in a
//! "..." popup, and a popup per widget.

use crate::backend::{Backend, BackendEvent};
use crate::editor::{DocView, EditorArea};
use crate::git::GitBar;
use crate::icons;
use crate::indent::Indent;
use crate::lsp::Intel;
use crate::prompt::{Choice, Level, Overlay, Prompt};
use crate::python::{Interpreters, InterpretersEvent};
use crate::quick::Mode;
use crate::theme::{self, metrics};
use crate::titlebar::{popup_frame, popup_row, popup_rule};
use crate::workspace::ToolId;
use crate::workspace::Workspace;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, TaskId};
use ide_text::LineEnding;
use std::collections::HashSet;
use std::time::Duration;

const DONE_LINGER: Duration = Duration::from_millis(600);
/// A task that ends sooner (a language server's work per keystroke) never reaches the bar.
const SHOW_DELAY: Duration = Duration::from_millis(500);
const ENCODINGS: [(&str, &str); 12] = [
    ("utf-8", "UTF-8"),
    ("utf-16le", "UTF-16LE"),
    ("utf-16be", "UTF-16BE"),
    ("gbk", "GBK"),
    ("gb18030", "GB18030"),
    ("big5", "Big5"),
    ("shift_jis", "Shift_JIS"),
    ("euc-kr", "EUC-KR"),
    ("windows-1252", "windows-1252"),
    ("iso-8859-1", "ISO-8859-1"),
    ("iso-8859-15", "ISO-8859-15"),
    ("koi8-r", "KOI8-R"),
];
const LINE_ENDINGS: [(&str, &str, LineEnding); 3] = [
    ("crlf", "Windows (\\r\\n)", LineEnding::CrLf),
    ("lf", "Unix and macOS (\\n)", LineEnding::Lf),
    ("cr", "Classic Mac OS (\\r)", LineEnding::Cr),
];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Item {
    Servers,
    Tasks,
    Caret,
    LineEnding,
    Encoding,
    Indent,
    ReadOnly,
    Branch,
    Interpreter,
}

impl Item {
    /// Web priorities: a lower one sits further left and overflows first.
    pub fn priority(self) -> u32 {
        match self {
            Item::Tasks => 0,
            Item::Servers => 90,
            Item::Caret => 20,
            Item::LineEnding => 30,
            Item::Encoding => 40,
            Item::Indent => 50,
            Item::ReadOnly => 55,
            Item::Branch => 60,
            Item::Interpreter => 58,
        }
    }

    const ALL: [Item; 9] = [
        Item::Servers,
        Item::Tasks,
        Item::Caret,
        Item::LineEnding,
        Item::Encoding,
        Item::Indent,
        Item::ReadOnly,
        Item::Interpreter,
        Item::Branch,
    ];

    fn name(self) -> &'static str {
        match self {
            Item::Servers => "servers",
            Item::Tasks => "tasks",
            Item::Caret => "caret",
            Item::LineEnding => "line-ending",
            Item::Encoding => "encoding",
            Item::Indent => "indent",
            Item::ReadOnly => "read-only",
            Item::Branch => "branch",
            Item::Interpreter => "python-interpreter",
        }
    }
}

/// The items that go into the overflow popup: the lowest priorities first, until the rest and the
/// button fit (`overflowingStatusItems` of the web version). Empty items take no room.
pub fn overflowing(items: &[(Item, f32)], available: f32, gap: f32, more: f32) -> HashSet<Item> {
    let shown: Vec<_> = items.iter().filter(|(_, w)| *w > 0.).collect();
    let mut total: f32 = shown.iter().map(|(_, w)| w + gap).sum();
    let mut out = HashSet::new();
    if total <= available {
        return out;
    }
    let budget = available - more - gap;
    let mut by_priority = shown;
    by_priority.sort_by_key(|(i, _)| i.priority());
    for (item, width) in by_priority {
        if total <= budget {
            break;
        }
        out.insert(*item);
        total -= width + gap;
    }
    out
}

struct Task {
    id: TaskId,
    title: String,
    message: Option<String>,
    fraction: Option<f32>,
    done: bool,
    cancellable: bool,
    shown: bool,
}

pub struct StatusBar {
    workspace: WeakEntity<Workspace>,
    editors: Entity<EditorArea>,
    overlay: Entity<Overlay>,
    intel: Entity<Intel>,
    branch: Entity<GitBar>,
    python: Entity<Interpreters>,
    backend: Backend,
    tasks: Vec<Task>,
    search: Entity<InputState>,
    open: Option<Item>,
    more: bool,
    venv: Option<Entity<crate::venv::VenvDialog>>,
    _subscription: Subscription,
}

impl StatusBar {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        editors: Entity<EditorArea>,
        overlay: Entity<Overlay>,
        intel: Entity<Intel>,
        branch: Entity<GitBar>,
        backend: Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe_in(&backend.events.clone(), window, |this, _, event: &BackendEvent, _, cx| {
            if let BackendEvent::Ide(IdeEvent::Task { id, title, message, fraction, done, cancellable }) = event {
                this.upsert(
                    Task {
                        id: *id,
                        title: title.clone(),
                        message: message.clone(),
                        fraction: *fraction,
                        done: *done,
                        cancellable: *cancellable,
                        shown: false,
                    },
                    cx,
                );
            }
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let python = cx.new(|cx| Interpreters::new(backend.clone(), cx));
        cx.observe(&python, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&python, |this, _, event: &InterpretersEvent, cx| {
            let (level, text) = match event {
                InterpretersEvent::Selected(text) => (Level::Info, text.clone()),
                InterpretersEvent::Failed(text) => (Level::Error, text.clone()),
            };
            this.overlay.update(cx, |o, cx| o.notify(level, text, cx));
        })
        .detach();
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        Self {
            search,
            workspace,
            editors,
            overlay,
            intel,
            branch,
            python,
            backend,
            tasks: Vec::new(),
            open: None,
            more: false,
            venv: None,
            _subscription: subscription,
        }
    }

    fn upsert(&mut self, task: Task, cx: &mut Context<Self>) {
        let id = task.id;
        let done = task.done;
        match self.tasks.iter_mut().find(|t| t.id == id) {
            Some(t) => *t = Task { shown: t.shown, ..task },
            None if !done => {
                self.tasks.push(task);
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SHOW_DELAY).await;
                    this.update(cx, |this, cx| {
                        if let Some(t) = this.tasks.iter_mut().find(|t| t.id == id && !t.done) {
                            t.shown = true;
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            None => return,
        }
        if done && !self.tasks.iter().any(|t| t.id == id && t.shown) {
            self.tasks.retain(|t| t.id != id);
        } else if done {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DONE_LINGER).await;
                this.update(cx, |this, cx| {
                    this.tasks.retain(|t| !(t.id == id && t.done));
                    if this.tasks.is_empty() && this.open == Some(Item::Tasks) {
                        this.open = None;
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    pub fn tasks(&self) -> Vec<(String, bool)> {
        self.tasks.iter().filter(|t| t.shown).map(|t| (t.title.clone(), t.done)).collect()
    }

    pub fn open_item(&self) -> Option<Item> {
        self.open
    }

    pub fn toggle(&mut self, item: Item, cx: &mut Context<Self>) {
        self.open = if self.open == Some(item) { None } else { Some(item) };
        cx.notify();
    }

    fn set_bom(&mut self, has_bom: bool, cx: &mut Context<Self>) {
        self.open = None;
        let Some(view) = self.view(cx) else { return };
        let doc = view.read(cx).doc;
        let task = self.backend.call(cx, move |host, w| async move {
            ide_host::ops::doc::commands::doc_set_bom(&host, &w, doc, has_bom).await
        });
        let overlay = self.overlay.clone();
        cx.spawn(async move |this, cx| match task.await {
            Ok(enc) => {
                view.update(cx, |v, cx| {
                    v.has_bom = enc.has_bom;
                    cx.notify();
                });
            }
            Err(e) => overlay
                .update(cx, |o, cx| o.notify(Level::Error, format!("Cannot change the UTF-8 BOM: {}", e.message), cx)),
        })
        .detach();
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_some() | std::mem::take(&mut self.more) {
            cx.notify();
        }
    }

    pub fn interpreters(&self) -> &Entity<Interpreters> {
        &self.python
    }

    /// A Python executable or virtualenv folder picked from disk becomes the project interpreter.
    fn add_interpreter(&mut self, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Add Interpreter".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.python.update(cx, |p, cx| p.add(path, cx))).ok();
            }
        })
        .detach();
    }

    /// The Create Virtual Environment dialog while it is open.
    pub fn venv_dialog(&self) -> Option<&Entity<crate::venv::VenvDialog>> {
        self.venv.as_ref()
    }

    /// Opens Create Virtual Environment; the environment it creates becomes the project interpreter.
    pub fn create_venv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::venv::{VenvDialog, VenvEvent};
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::component::button::{Button, ButtonVariants as _};
        use gpui_kit::component::dialog::DialogFooter;
        let Some(root) = self.python.read(cx).status().map(|s| s.root.clone()).filter(|r| !r.as_os_str().is_empty())
        else {
            return;
        };
        let (backend, python) = (self.backend.clone(), self.python.clone());
        let dialog = cx.new(|cx| VenvDialog::new(backend, root, python, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &VenvEvent, window, cx| match event {
            VenvEvent::Created(_) => {
                this.venv = None;
                window.close_dialog(cx);
            }
        })
        .detach();
        self.venv = Some(dialog.clone());
        let bar = cx.entity().downgrade();
        window.open_dialog(cx, move |d, _, cx| {
            let (create, cancel, close) = (dialog.clone(), dialog.clone(), bar.clone());
            let busy = dialog.read(cx).busy();
            d.title("Create Virtual Environment")
                .child(dialog.clone())
                .on_close(move |_, _, cx| {
                    cancel.update(cx, |d, cx| d.cancel(cx));
                    close.update(cx, |b, _| b.venv = None).ok();
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("venv-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("venv-create")
                                .primary()
                                .label(if busy { "Creating\u{2026}" } else { "Create" })
                                .on_click(move |_, _, cx| create.update(cx, |d, cx| d.create(cx))),
                        ),
                )
        });
    }

    /// The project settings file, where the interpreter is stored, until the Settings window has its page.
    pub(crate) fn interpreter_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.backend.host.clone();
        let file = host
            .project(&self.backend.window)
            .ok()
            .and_then(|p| p.settings.file(ide_workspace::SettingsScope::Project).map(|f| f.to_path_buf()));
        match file.filter(|f| f.is_file()) {
            Some(file) => {
                self.workspace.update(cx, |w, cx| w.open_file(file, None, window, cx)).ok();
            }
            None => self.overlay.update(cx, |o, cx| {
                o.notify(Level::Info, "The project has no settings file yet: choose an interpreter to create it.", cx)
            }),
        }
    }

    fn view(&self, cx: &App) -> Option<Entity<DocView>> {
        self.editors.read(cx).active().cloned()
    }

    fn label(&self, item: Item, cx: &App) -> Option<String> {
        let view = self.view(cx);
        let v = view.as_ref().map(|v| v.read(cx));
        match item {
            Item::Tasks => {
                let running: Vec<_> = self.tasks.iter().filter(|t| t.shown && !t.done).collect();
                let current = running.last().copied().or(self.tasks.iter().rfind(|t| t.shown))?;
                let more = running.len().saturating_sub(1);
                Some(if more > 0 { format!("{} +{more}", current.title) } else { current.title.clone() })
            }
            Item::Caret => v.map(|v| {
                let c = v.cursor(cx);
                format!("{}:{}", c.line + 1, c.character + 1)
            }),
            Item::LineEnding => v.map(|v| match v.line_ending.as_str() {
                "crLf" => "CRLF".to_owned(),
                other => other.to_uppercase(),
            }),
            Item::Encoding => v.map(|v| {
                let lower = v.encoding.to_lowercase();
                let name = ENCODINGS
                    .iter()
                    .find(|(k, _)| *k == lower)
                    .map_or_else(|| v.encoding.clone(), |(_, l)| (*l).to_owned());
                if v.has_bom { format!("{name} BOM") } else { name }
            }),
            Item::Indent => {
                v.map(|v| crate::outline::indent_label(v.indent.tab_size.min(255) as u8, v.indent.insert_spaces))
            }
            Item::ReadOnly => v.map(|_| String::new()),
            Item::Servers => Some(String::new()),
            Item::Branch => (self.branch.read(cx).git().read(cx).repo == crate::git::RepoState::Repo).then(String::new),
            Item::Interpreter => {
                let python = self.python.read(cx);
                python.status().map(|s| s.label(&python.hidden()))
            }
        }
    }

    /// The width the branch widget takes: padding, gap and icon of its button around the measured name.
    pub fn branch_width(&self, window: &Window, cx: &App) -> f32 {
        let info = self.branch.read(cx).git().read(cx).info.clone().unwrap_or_default();
        let mut label = info.head.unwrap_or_else(|| "detached HEAD".into());
        if info.ahead > 0 {
            label.push_str(&format!(" \u{2191}{}", info.ahead));
        }
        if info.behind > 0 {
            label.push_str(&format!(" \u{2193}{}", info.behind));
        }
        text_width(window, &label) + 16. + 6. + f32::from(crate::theme::metrics::ICON)
    }

    fn width(&self, item: Item, label: &str, window: &Window, cx: &App) -> f32 {
        match item {
            Item::ReadOnly | Item::Servers => 30.,
            Item::Branch => self.branch_width(window, cx),
            Item::Interpreter if self.python.read(cx).status().is_some_and(|s| s.warns()) => {
                text_width(window, label) + 16. + 6. + 14.
            }
            _ => text_width(window, label) + 16.,
        }
    }

    fn set_line_ending(&mut self, ending: LineEnding, cx: &mut Context<Self>) {
        self.open = None;
        let Some(view) = self.view(cx) else { return };
        let doc = view.read(cx).doc;
        let task = self.backend.call(cx, move |host, w| async move {
            ide_host::ops::doc::commands::doc_set_line_ending(&host, &w, doc, ending).await
        });
        let (target, overlay) = (view.downgrade(), self.overlay.clone());
        cx.spawn(async move |_, cx| match task.await {
            Ok(()) => {
                target
                    .update(cx, |v, cx| {
                        v.line_ending = ending.name().to_owned();
                        cx.notify();
                    })
                    .ok();
            }
            Err(e) => overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx)),
        })
        .detach();
        cx.notify();
    }

    fn choose_encoding(
        &mut self,
        value: &'static str,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open = None;
        cx.notify();
        let Some(view) = self.view(cx) else { return };
        let (doc, dirty, read_only, same) = {
            let v = view.read(cx);
            (v.doc, v.is_dirty(), v.read_only, v.encoding.eq_ignore_ascii_case(value))
        };
        if same {
            return;
        }
        let apply = |reload: bool, label: &'static str| {
            let backend = self.backend.clone();
            let overlay = self.overlay.clone();
            let target = view.downgrade();
            move |_: &mut Window, cx: &mut App| {
                let task = backend.call(cx, move |host, w| async move {
                    ide_host::ops::doc::commands::doc_set_encoding(&host, &w, doc, value.to_owned(), reload).await
                });
                let target = target.clone();
                cx.spawn(async move |cx| match task.await {
                    Ok(enc) => {
                        target
                            .update(cx, |v, cx| {
                                v.encoding = enc.encoding;
                                cx.notify();
                            })
                            .ok();
                    }
                    Err(e) => overlay.update(cx, |o, cx| {
                        o.notify(Level::Error, format!("Cannot change the encoding to {label}: {}", e.message), cx)
                    }),
                })
                .detach();
            }
        };
        let mut choices = Vec::new();
        if !dirty {
            let reload = apply(true, label);
            choices.push(Choice::new("Reload", move |_, window, cx| reload(window, cx)).primary());
        }
        if !read_only {
            let convert = apply(false, label);
            choices.push(Choice::new("Convert", move |_, window, cx| convert(window, cx)));
        }
        choices.push(Choice::cancel());
        let prompt = Prompt {
            title: "Change File Encoding".into(),
            body: format!(
                "Use {label} for this file?\nReload reads the file again. Convert keeps the current text and changes its encoding on save."
            ),
            input: None,
            choices,
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn set_indent(&mut self, indent: Indent, cx: &mut Context<Self>) {
        self.open = None;
        if let Some(view) = self.view(cx) {
            view.update(cx, |v, cx| v.set_indent(indent, cx));
        }
        cx.notify();
    }

    fn toggle_read_only(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.view(cx) else { return };
        let (path, read_only) = {
            let v = view.read(cx);
            (v.path.clone(), v.read_only)
        };
        let backend = self.backend.clone();
        let target = view.downgrade();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let prompt = Prompt {
            title: if read_only { "Make file writable?" } else { "Make file read-only?" }.into(),
            body: name,
            input: None,
            choices: vec![
                Choice::new(if read_only { "Make Writable" } else { "Make Read-only" }, move |_, _, cx| {
                    let p = path.clone();
                    let task = backend.call(cx, move |host, w| async move {
                        ide_host::ops::fs::fs_set_writable(&host, &w, p, read_only).await
                    });
                    let target = target.clone();
                    cx.spawn(async move |cx| {
                        if let Ok(now) = task.await {
                            target.update(cx, |v, cx| v.set_read_only(now, cx)).ok();
                        }
                    })
                    .detach();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn button(&self, item: Item, label: String, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        let read_only = self.view(cx).is_some_and(|v| v.read(cx).read_only);
        div()
            .id(("status", item as usize))
            .debug_selector(move || format!("status-{}", item.name()))
            .h(px(22.))
            .px(px(8.))
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .gap(px(6.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(self.open == Some(item), |d| d.bg(p.hover))
            .hover(|d| d.bg(p.hover))
            .when(item == Item::ReadOnly, |d| {
                d.child(div().when(!read_only, |d| d.opacity(0.45)).child(icons::icon("lock", px(14.), cx)))
            })
            .when(item == Item::Tasks, |d| {
                let current =
                    self.tasks.iter().rev().find(|t| t.shown && !t.done).or(self.tasks.iter().rfind(|t| t.shown));
                let fraction = current.map_or(0., |t| if t.done { 1. } else { t.fraction.unwrap_or(0.) });
                d.child(div().child(label.clone())).child(progress(fraction, px(80.), &p))
            })
            .when(item == Item::Servers, |d| {
                let (errors, warnings) = crate::problems::counts(self.intel.read(cx));
                let (name, tint) = match (errors, warnings) {
                    (0, 0) => ("check", None),
                    (0, _) => ("warning", Some(p.warning)),
                    _ => ("error", Some(p.wave_error)),
                };
                d.child(icons::icon_tinted(name, px(14.), tint, cx))
            })
            .when(item == Item::Interpreter, |d| {
                let status = self.python.read(cx).status().cloned().unwrap_or_default();
                d.when(status.warns(), |d| d.child(icons::icon_tinted("warning", px(14.), Some(p.warning), cx)))
                    .tooltip(theme::tooltip(status.tooltip()))
            })
            .when(!matches!(item, Item::ReadOnly | Item::Tasks | Item::Servers), |d| d.child(label))
            .on_click(cx.listener(move |this, _, window, cx| match item {
                Item::Caret => {
                    this.close(cx);
                    let ws = this.workspace.clone();
                    window.defer(cx, move |window, cx| {
                        ws.update(cx, |w, cx| w.quick_open(Mode::Line, window, cx)).ok();
                    });
                }
                Item::ReadOnly => this.toggle_read_only(window, cx),
                Item::Encoding => {
                    this.search.update(cx, |s, cx| {
                        s.set_value("", window, cx);
                        s.focus(window, cx);
                    });
                    this.toggle(item, cx)
                }
                _ => this.toggle(item, cx),
            }))
    }

    fn popup(&self, item: Item, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let view = self.view(cx);
        let v = view.as_ref().map(|v| v.read(cx));
        let frame = |width: f32, cx: &mut Context<Self>| {
            popup_frame("status-popup", true, px(width), cx)
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, _, cx| this.close(cx)))
        };
        let row = |id: String, text: String, checked: bool, cx: &App| {
            let sel = id.clone();
            popup_row(SharedString::from(id), Some(if checked { "check" } else { "" }), text, None, cx)
                .debug_selector(move || sel.clone())
        };
        Some(match item {
            Item::Servers => {
                let (errors, warnings) = crate::problems::counts(self.intel.read(cx));
                let servers = self.intel.read(cx).server_lines();
                frame(260., cx)
                    .child(
                        row("servers-problems".into(), format!("{errors} errors, {warnings} warnings"), false, cx)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close(cx);
                                this.intel.update(cx, |i, cx| i.show(ToolId::Problems, cx));
                            })),
                    )
                    .children(servers.into_iter().enumerate().map(|(i, text)| {
                        div()
                            .id(("server", i))
                            .debug_selector(move || format!("server-{i}"))
                            .px(px(8.))
                            .py(px(4.))
                            .child(text)
                    }))
                    .into_any_element()
            }
            Item::LineEnding => {
                let current = v?.line_ending.clone();
                let frame = frame(240., cx);
                frame
                    .children(LINE_ENDINGS.iter().map(|(id, text, ending)| {
                        let ending = *ending;
                        row(format!("eol-{id}"), (*text).into(), current == ending.name(), cx)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_line_ending(ending, cx)))
                    }))
                    .into_any_element()
            }
            Item::Encoding => {
                let current = v?.encoding.to_lowercase();
                let read_only = v?.read_only;
                let query = self.search.read(cx).value().trim().to_lowercase();
                let has_bom = v?.has_bom;
                let frame = frame(240., cx)
                    .child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("Change File Encoding"))
                    .child(div().px(px(8.)).pb(px(4.)).child(Input::new(&self.search)));
                frame
                    .children(ENCODINGS.iter().filter(|(_, text)| text.to_lowercase().contains(&query)).map(
                        |(value, text)| {
                            let (value, text) = (*value, *text);
                            row(format!("enc-{value}"), text.into(), current == value, cx).on_click(
                                cx.listener(move |this, _, window, cx| this.choose_encoding(value, text, window, cx)),
                            )
                        },
                    ))
                    .children((current == "utf-8" && !read_only).then(|| {
                        row(
                            "enc-bom".into(),
                            if has_bom { "Remove UTF-8 BOM" } else { "Add UTF-8 BOM" }.into(),
                            false,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.set_bom(!has_bom, cx)))
                    }))
                    .into_any_element()
            }
            Item::Indent => {
                let indent = v?.indent;
                let mut choices: Vec<(String, Indent)> = [2usize, 4, 8]
                    .into_iter()
                    .chain(indent.insert_spaces.then_some(indent.tab_size))
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .map(|w| (format!("{w} spaces"), Indent { tab_size: w, insert_spaces: true, indent_size: None }))
                    .collect();
                choices.push((
                    format!("Tab ({})", indent.tab_size),
                    Indent { tab_size: indent.tab_size, insert_spaces: false, indent_size: None },
                ));
                frame(200., cx)
                    .children(choices.into_iter().map(|(text, to)| {
                        let checked = to.insert_spaces == indent.insert_spaces && to.tab_size == indent.tab_size;
                        row(
                            format!("indent-{}-{}", if to.insert_spaces { "s" } else { "t" }, to.tab_size),
                            text,
                            checked,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.set_indent(to, cx)))
                    }))
                    .into_any_element()
            }
            Item::Tasks => {
                let rows: Vec<_> = self
                    .tasks
                    .iter()
                    .filter(|t| t.shown)
                    .map(|t| {
                        let id = t.id;
                        let fraction = if t.done { 1. } else { t.fraction.unwrap_or(0.) };
                        div()
                            .px(px(8.))
                            .py(px(4.))
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().child(t.title.clone()))
                            .children(
                                t.message
                                    .clone()
                                    .map(|m| div().text_size(metrics::FS_SMALL).text_color(p.fg_muted).child(m)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(progress(fraction, px(180.), &p))
                                    .children(t.fraction.map(|f| {
                                        div().text_color(p.fg_muted).child(format!("{}%", (f * 100.).round()))
                                    }))
                                    .when(t.cancellable && !t.done, |d| {
                                        d.child(
                                            div()
                                                .id(SharedString::from(format!("task-cancel-{id:?}")))
                                                .debug_selector(move || format!("task-cancel-{id:?}"))
                                                .cursor_pointer()
                                                .child(icons::icon("stop", px(14.), cx))
                                                .tooltip(theme::tooltip("Cancel"))
                                                .on_click(move |_, _, _| {
                                                    ide_host::ops::project::cancel_task(id);
                                                }),
                                        )
                                    }),
                            )
                    })
                    .collect();
                let empty = rows.is_empty();
                frame(320., cx)
                    .child(div().px(px(8.)).py(px(4.)).font_weight(FontWeight::MEDIUM).child("Background Tasks"))
                    .child(popup_rule(cx))
                    .children(rows)
                    .when(empty, |d| {
                        d.child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("No background tasks"))
                    })
                    .into_any_element()
            }
            Item::Interpreter => {
                let python = self.python.read(cx);
                let status = python.status()?.clone();
                let choices = status.choices(&python.hidden());
                frame(300., cx)
                    .child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("Python Interpreter"))
                    .children(choices.into_iter().enumerate().map(|(i, c)| {
                        let checked = status.is_current(&c);
                        let path = c.path.clone();
                        popup_row(
                            SharedString::from(format!("python-interpreter-{i}")),
                            Some(if checked { "check" } else { "" }),
                            c.name,
                            c.detail,
                            cx,
                        )
                        .debug_selector(move || format!("python-interpreter-{i}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.close(cx);
                            let path = path.clone();
                            this.python.update(cx, |p, cx| p.select(path, cx));
                        }))
                    }))
                    .child(popup_rule(cx))
                    .child(row("python-add".into(), "Add Interpreter\u{2026}".into(), false, cx).on_click(cx.listener(
                        |this, _, _, cx| {
                            this.close(cx);
                            this.add_interpreter(cx);
                        },
                    )))
                    .child(
                        row("python-create-venv".into(), "Create Virtual Environment\u{2026}".into(), false, cx)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close(cx);
                                this.create_venv(window, cx);
                            })),
                    )
                    .child(row("python-settings".into(), "Interpreter Settings\u{2026}".into(), false, cx).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.close(cx);
                            this.interpreter_settings(window, cx);
                        }),
                    ))
                    .child(row("python-packages".into(), "Manage Packages\u{2026}".into(), false, cx).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.close(cx);
                            let tool = crate::workspace::ToolId::PythonPackages;
                            this.workspace.update(cx, |w, cx| w.open_tool(tool, window, cx)).ok();
                        }),
                    ))
                    .into_any_element()
            }
            Item::Caret | Item::ReadOnly | Item::Branch => return None,
        })
    }
}

/// The width the text takes in the status bar font.
pub fn text_width(window: &Window, text: &str) -> f32 {
    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    f32::from(window.text_system().shape_line(text.to_owned().into(), metrics::FS_UI, &[run], None).width)
}

fn progress(fraction: f32, width: Pixels, p: &theme::Palette) -> Div {
    div()
        .w(width)
        .h(px(4.))
        .flex_none()
        .rounded(px(2.))
        .bg(p.border)
        .child(div().h_full().w(width * fraction.clamp(0., 1.)).rounded(px(2.)).bg(p.accent))
}

impl Render for StatusBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let view = self.view(cx);
        let root = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        let restricted = self.workspace.read_with(cx, |w, _| w.project().is_some_and(|p| !p.trusted)).unwrap_or(false);
        self.python.update(cx, |py, cx| py.sync(root.as_deref(), !restricted, cx));
        let crumbs = view.as_ref().map(|v| crate::deco_ui::crumbs(v.read(cx), root.as_deref(), cx)).unwrap_or_default();
        let crumb_width: f32 = crumbs.iter().map(|c| text_width(window, &c.label) + 36.).sum();
        let last = crumbs.len().saturating_sub(1);
        let crumb_row = div().flex().flex_row().items_center().flex_none().gap(px(2.)).children(
            crumbs.into_iter().enumerate().map(|(i, c)| {
                let at = c.at;
                div()
                    .id(("crumb", i))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .px(px(4.))
                    .rounded(metrics::control_radius())
                    .when(at.is_some(), |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                    .when_some(at, |d, at| {
                        d.on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(v) = this.view(cx) {
                                v.update(cx, |v, cx| v.goto(at, window, cx));
                            }
                        }))
                    })
                    .when(i > 0, |d| d.child(icons::icon("chevron-right", px(12.), cx)))
                    .child(icons::icon(c.icon, px(14.), cx))
                    .child(div().when(i == last, |d| d.text_color(p.fg)).child(c.label))
            }),
        );
        let unread = self.overlay.read(cx).unread();
        let bell = div()
            .id("notifications-bell")
            .debug_selector(|| "notifications-bell".into())
            .relative()
            .flex_none()
            .cursor_pointer()
            .child(icons::icon("bell", px(14.), cx))
            .when(unread > 0, |d| {
                d.child(
                    div()
                        .absolute()
                        .top(px(-4.))
                        .right(px(-6.))
                        .px(px(3.))
                        .rounded(px(6.))
                        .bg(p.accent)
                        .text_color(p.on_accent)
                        .text_size(px(9.))
                        .child(unread.to_string()),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.overlay.update(cx, |o, cx| o.toggle_log(cx))),
            );
        let labelled: Vec<(Item, String)> =
            Item::ALL.into_iter().filter_map(|i| Some((i, self.label(i, cx)?))).collect();
        let widths: Vec<(Item, f32)> = labelled.iter().map(|(i, l)| (*i, self.width(*i, l, window, cx))).collect();
        let available = f32::from(window.viewport_size().width) - crumb_width - 140.;
        let hidden = overflowing(&widths, available, 4., 30.);
        let mut shown = Vec::new();
        let mut overflow = Vec::new();
        for (item, label) in labelled {
            let button = self.button(item, label, cx);
            let popup = (self.open == Some(item)).then(|| self.popup(item, cx)).flatten();
            let element = if item == Item::Branch {
                self.branch.clone().into_any_element()
            } else {
                div().relative().flex_none().child(button).children(popup.map(|p| deferred(p))).into_any_element()
            };
            if hidden.contains(&item) {
                overflow.push(element);
            } else {
                shown.push(element);
            }
        }
        let more = (!overflow.is_empty()).then(|| {
            div()
                .relative()
                .flex_none()
                .child(
                    div()
                        .id("status-more")
                        .debug_selector(|| "status-more".into())
                        .h(px(22.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .rounded(metrics::control_radius())
                        .cursor_pointer()
                        .hover(|d| d.bg(p.hover))
                        .child("\u{2026}")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.more = !this.more;
                            cx.notify();
                        })),
                )
                .when(self.more, |d| {
                    d.child(deferred(
                        popup_frame("status-more-popup", true, px(260.), cx)
                            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close(cx)))
                            .items_start()
                            .children(overflow),
                    ))
                })
        });
        div()
            .flex()
            .flex_row()
            .items_center()
            .flex_none()
            .h(metrics::statusbar())
            .px(px(10.))
            .gap(px(4.))
            .text_size(metrics::FS_UI)
            .text_color(p.fg_muted)
            .child(crumb_row)
            .child(div().flex_1().min_w_0())
            .children(restricted.then(|| div().px(px(4.)).flex_none().text_color(p.warning).child("Restricted mode")))
            .children(more)
            .children(shown)
            .child(bell)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_lowest_priorities_overflow_first_and_empty_items_take_no_room() {
        let items =
            [(Item::Tasks, 100.), (Item::Caret, 60.), (Item::Encoding, 70.), (Item::Indent, 0.), (Item::Branch, 80.)];
        assert!(overflowing(&items, 400., 4., 30.).is_empty());
        let out = overflowing(&items, 250., 4., 30.);
        assert!(out.contains(&Item::Tasks) && !out.contains(&Item::Branch) && !out.contains(&Item::Indent), "{out:?}");
    }
}
