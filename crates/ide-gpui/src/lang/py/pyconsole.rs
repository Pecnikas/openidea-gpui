//! The Python Console tool window (`features/python-console` of the web version, PyCharm's Python
//! Console): the project interpreter running the web version's driver (`console.py`, embedded
//! with its completion moved to the prelude) under `run_start`. Requests are JSON lines on its stdin; its own messages come back on
//! stdout as `\x1e`+JSON lines (`ready`, `done` with the variables). The native app puts a small
//! prelude ahead of the driver that answers its completion requests (`pyconsole.py`).

use crate::backend::{Backend, BackendEvent};
use crate::edit::editor::EditorArea;
use crate::terminal::term::TermView;
use crate::ui::theme::{self, metrics};
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{InputEvent, MoveDown, MoveUp, Position, TextDecoration, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, RunId};
use ide_host::ops::{self, Channel};
use ide_run::{OutputChunk, RunConfig};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

actions!(
    python,
    [
        ShowPythonConsole,
        ClearPythonConsole,
        ShowVariables,
        ExecuteSelectionInPythonConsole,
        RunFileInPythonConsole,
        ConsoleEnter,
        ConsoleUp,
        ConsoleDown,
        ConsoleComplete,
        ConsoleTab,
        ConsoleEscape
    ]
);

/// Whether the variables pane is shown, kept for the user.
const SHOW_VARIABLES: &str = "python-console-variables";

/// The commands run in each project, newest last.
const HISTORIES: &str = "python-console-history";

const DRIVER: &str = include_str!("../../../data/console.py");
const PRELUDE: &str = include_str!("pyconsole.py");
const HISTORY: usize = 200;
const SHOWN_COMPLETIONS: usize = 8;
const COMPLETION_DELAY: Duration = Duration::from_millis(120);
const RS: char = '\x1e';
/// The longest unfinished driver message the output waits for.
const MESSAGE_LIMIT: usize = 16 << 20;

pub fn bind_keys(cx: &mut App) {
    let input = Some("PythonConsole > Input");
    cx.bind_keys([
        KeyBinding::new("enter", ConsoleEnter, input),
        KeyBinding::new("up", ConsoleUp, input),
        KeyBinding::new("down", ConsoleDown, input),
        KeyBinding::new("tab", ConsoleTab, input),
        KeyBinding::new("ctrl-space", ConsoleComplete, input),
        KeyBinding::new("escape", ConsoleEscape, input),
    ]);
}

// --- the driver's protocol (`protocol.ts`) ---

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub kind: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub name: String,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Message {
    Ready { version: String, ipython: Option<String>, django: Option<String>, flask: Option<String> },
    Done(Vec<Variable>),
    Completions { id: Option<u64>, prefix: String, items: Vec<Completion> },
}

fn message(json: &str) -> Option<Message> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    let text = |v: &serde_json::Value, key: &str| v.get(key).and_then(|s| s.as_str()).map(str::to_owned);
    if let Some(ready) = value.get("ready") {
        return Some(Message::Ready {
            version: text(ready, "version").unwrap_or_default(),
            ipython: text(ready, "ipython"),
            django: text(ready, "django"),
            flask: text(ready, "flask"),
        });
    }
    if let Some(done) = value.get("done") {
        let rows = done.get("variables")?.as_array()?;
        let variables = rows
            .iter()
            .map(|r| Variable {
                name: text(r, "name").unwrap_or_default(),
                kind: text(r, "type").unwrap_or_default(),
                value: text(r, "value").unwrap_or_default(),
            })
            .collect();
        return Some(Message::Done(variables));
    }
    let found = value.get("completions")?;
    let items = found.get("items")?.as_array()?;
    Some(Message::Completions {
        id: found.get("id").and_then(|i| i.as_u64()),
        prefix: text(found, "prefix").unwrap_or_default(),
        items: items
            .iter()
            .map(|i| Completion {
                name: text(i, "name").unwrap_or_default(),
                kind: text(i, "kind").unwrap_or_default(),
            })
            .collect(),
    })
}

/// Splits stdout into the text to show and the driver's messages; a message cut across chunks
/// waits for the rest (`stdoutParser`).
#[derive(Default)]
pub struct StdoutParser {
    pending: String,
}

impl StdoutParser {
    pub fn feed(&mut self, chunk: &str) -> (String, Vec<Message>) {
        let mut rest = std::mem::take(&mut self.pending) + chunk;
        let mut text = String::new();
        let mut messages = Vec::new();
        while let Some(first) = rest.find(RS) {
            let Some(end) = rest[first..].find('\n').map(|e| first + e) else {
                // Only what can still become a message waits: the last \x1e and the start of a JSON object.
                let last = rest.rfind(RS).unwrap_or(first);
                let tail = &rest[last + RS.len_utf8()..];
                if (tail.is_empty() || tail.starts_with('{')) && tail.len() <= MESSAGE_LIMIT {
                    self.pending = rest.split_off(last);
                }
                break;
            };
            // A message starts a line's last \x1e: an earlier one there is output that didn't end its line.
            let start = rest[..end].rfind(RS).unwrap_or(first);
            text.push_str(&rest[..start]);
            match message(&rest[start + RS.len_utf8()..end]) {
                Some(m) => messages.push(m),
                None => text.push_str(&rest[start..=end]),
            }
            rest = rest.split_off(end + 1);
        }
        text.push_str(&rest);
        (text, messages)
    }
}

/// The stdin line that asks the driver to run `code`.
pub fn request(code: &str) -> String {
    format!("{}\n", serde_json::json!({ "code": code }))
}

/// The stdin line that asks the driver to run the script at `path`.
pub fn file_request(path: &str) -> String {
    format!("{}\n", serde_json::json!({ "file": path }))
}

/// `path` as a Python string, for the echo of a file run.
fn python_string(path: &str) -> String {
    format!("'{}'", path.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// The stdin line that asks the prelude for the completions of `text`, the input up to the caret.
pub fn completion_request(text: &str, id: u64) -> String {
    format!("{{\"complete\": {}, \"id\": {id}}}\n", serde_json::Value::String(text.to_owned()))
}

/// The selection, or the caret's line when nothing is selected (`selectionCode`). A selection that
/// starts after a line's indentation gets that indentation back, so its lines dedent together.
pub fn selection_code(text: &str, selection: std::ops::Range<usize>) -> String {
    let line_start = text[..selection.start].rfind('\n').map_or(0, |i| i + 1);
    if selection.is_empty() {
        let end = text[selection.start..].find('\n').map_or(text.len(), |i| selection.start + i);
        return text[line_start..end].to_owned();
    }
    let lead = &text[line_start..selection.start];
    let lead = if lead.chars().all(|c| c == ' ' || c == '\t') { lead } else { "" };
    format!("{lead}{}", &text[selection])
}

/// Whether Enter should add a line rather than run `code`: an open bracket or triple-quoted string,
/// a line continued with `\`, or a block (a line ending in `:`, a decorator) whose last line is not
/// blank yet, as at the `...` prompt of the interactive interpreter.
pub fn needs_more(code: &str) -> bool {
    if code.trim().is_empty() {
        return false;
    }
    let mut depth = 0i32;
    let mut quote: Option<&str> = None;
    let mut block = false;
    let mut line_end_open = false;
    for line in code.split('\n') {
        let mut i = 0;
        let bytes = line.as_bytes();
        let mut code_end = line.len();
        while i < bytes.len() {
            let rest = &line[i..];
            if let Some(q) = quote {
                if let Some(escaped) = rest.strip_prefix('\\') {
                    i += 1 + escaped.chars().next().map_or(0, char::len_utf8);
                    continue;
                }
                if rest.starts_with(q) {
                    quote = None;
                    i += q.len();
                    continue;
                }
                i += rest.chars().next().map_or(1, char::len_utf8);
                continue;
            }
            match bytes[i] {
                b'#' => {
                    code_end = i;
                    break;
                }
                b'"' | b'\'' => {
                    let q = if rest.starts_with("\"\"\"") {
                        "\"\"\""
                    } else if rest.starts_with("'''") {
                        "'''"
                    } else if bytes[i] == b'"' {
                        "\""
                    } else {
                        "'"
                    };
                    quote = Some(q);
                    i += q.len();
                    continue;
                }
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                _ => {}
            }
            i += rest.chars().next().map_or(1, char::len_utf8);
        }
        // A one-quote string ends with its line.
        if matches!(quote, Some("\"") | Some("'")) {
            quote = None;
        }
        let stripped = line[..code_end.min(line.len())].trim_end();
        line_end_open = stripped.ends_with('\\');
        if quote.is_none() && depth <= 0 && (stripped.ends_with(':') || stripped.trim_start().starts_with('@')) {
            block = true;
        }
    }
    let last_blank = code.rsplit('\n').next().is_some_and(|l| l.trim().is_empty());
    depth > 0 || quote.is_some() || line_end_open || (block && !last_blank)
}

/// The indentation a new line of `code` gets: the last line's, one level deeper after a `:`.
fn continuation(code: &str) -> String {
    let last = code.rsplit('\n').next().unwrap_or("");
    let mut indent: String = last.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    if last.trim_end().ends_with(':') {
        indent.push_str("    ");
    }
    indent
}

/// The settings `languages.python.interpreter` of the window's project.
fn interpreter_setting(backend: &Backend) -> String {
    backend.effective().languages.python.interpreter.clone()
}

/// What of `history` is written to disk: a command that seems to carry a password or a token stays in the session, as in
/// Run Anything.
fn remembered(history: &[String]) -> Vec<String> {
    history.iter().filter(|code| !crate::exec::runany::looks_secret(code)).cloned().collect()
}

static CONSOLES: AtomicU64 = AtomicU64::new(1);

/// The `manage.py` for `near`: the deepest one whose folder holds it, else the project's shallowest. Copies inside
/// installed packages and virtualenvs don't count.
fn pick_manage(paths: Vec<PathBuf>, near: Option<&Path>) -> Option<PathBuf> {
    let installed = |p: &PathBuf| {
        p.iter().any(|part| ["site-packages", "node_modules", ".venv", "venv"].iter().any(|folder| part == *folder))
    };
    let own: Vec<PathBuf> = paths.into_iter().filter(|p| !installed(p)).collect();
    let depth = |p: &PathBuf| p.components().count();
    let holding = own.iter().filter(|p| near.is_some_and(|near| p.parent().is_some_and(|dir| near.starts_with(dir))));
    let holding = holding.max_by_key(|p| depth(p)).cloned();
    holding.or_else(|| own.into_iter().min_by(|a, b| depth(a).cmp(&depth(b)).then_with(|| a.cmp(b))))
}

/// The settings module `manage.py` names: `os.environ.setdefault("DJANGO_SETTINGS_MODULE", "site.settings")`.
fn settings_module(manage: &str) -> Option<String> {
    manage.lines().find_map(|line| {
        let code = line.split('#').next()?;
        let rest = code.split_once("DJANGO_SETTINGS_MODULE")?.1.trim_start_matches(['"', '\'']).trim_start();
        let rest = rest.strip_prefix(',').or_else(|| rest.strip_prefix(']')?.trim_start().strip_prefix('='))?;
        let rest = rest.trim_start();
        let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let name = rest[1..].split(quote).next()?;
        let module = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'));
        module.then(|| name.to_owned())
    })
}

/// What has the driver set the project's Django or Flask application up, as PyCharm's Django and Flask consoles.
async fn framework_env(host: &ide_host::Host, w: &str, root: &Path, near: Option<&Path>) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let found = ops::nav::find_files_named(host, w, "manage.py".into()).await.unwrap_or_default();
    let manage = pick_manage(found.into_iter().map(|p| p.0).collect(), near);
    let settings = match &manage {
        Some(path) => ops::fs::fs_read_text(host, w, path.clone()).await.ok().and_then(|t| settings_module(&t)),
        None => None,
    };
    // Flask's app is looked for on this machine's disk.
    let root = host.remote_link().is_none().then(|| root.to_path_buf());
    let flask = tokio::task::spawn_blocking(move || root.and_then(|root| ide_run::flask_app(&root)));
    let flask = flask.await.unwrap_or_default();
    if let Some(dir) = manage.as_deref().and_then(Path::parent) {
        env.insert("OPENIDEA_DJANGO_DIR".into(), dir.to_string_lossy().into_owned());
        // Without a literal settings module, Django is set up only if the environment names one.
        env.extend(settings.map(|s| ("OPENIDEA_DJANGO_SETTINGS".to_owned(), s)));
    }
    // An own name: a FLASK_APP inherited from the user's shell doesn't start Flask by itself.
    env.extend(flask.map(|app| ("OPENIDEA_FLASK_APP".to_owned(), app)));
    env
}

fn config(python: String, cwd: PathBuf, env: BTreeMap<String, String>) -> RunConfig {
    RunConfig {
        id: format!("python-console:{}:{}", std::process::id(), CONSOLES.fetch_add(1, Ordering::SeqCst)),
        name: "Python Console".into(),
        // "python" puts the project's source roots on PYTHONPATH and unbuffers output.
        kind: "python".into(),
        command: python,
        args: vec!["-u".into(), "-c".into(), format!("{PRELUDE}\n{DRIVER}")],
        cwd: Some(cwd.into()),
        env,
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Stopped,
    Starting,
    Idle,
    Busy,
}

/// What the console runs next.
enum Queued {
    Code(String),
    File(PathBuf),
}

pub struct ConsolePanel {
    backend: Backend,
    editors: Entity<EditorArea>,
    workspace: WeakEntity<crate::shell::workspace::Workspace>,
    pub output: Entity<TermView>,
    pub input: Entity<TextareaState>,
    pub status: Status,
    /// "Python 3.12.1 (IPython 8.20.0)" once the driver is up.
    pub header: Option<String>,
    pub variables: Vec<Variable>,
    show_variables: bool,
    /// No interpreter is selected for the project.
    pub no_interpreter: bool,
    pub history: Vec<String>,
    browse: Option<usize>,
    /// The project whose history is loaded.
    history_root: Option<PathBuf>,
    queue: VecDeque<Queued>,
    run: Option<RunId>,
    generation: u64,
    /// Exits that arrived before their start call returned (an interpreter that fails at once).
    early: Vec<(RunId, Option<i32>)>,
    /// The interpreter setting the console started with: a change restarts it.
    setting: Option<String>,
    started: bool,
    pub completions: Vec<Completion>,
    pub completion_index: usize,
    /// The part of the name before the caret that a completion replaces.
    completion_prefix: String,
    asked: u64,
    completing: Option<Task<()>>,
    _reader: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ConsolePanel {
    pub fn new(
        backend: Backend,
        editors: Entity<EditorArea>,
        workspace: WeakEntity<crate::shell::workspace::Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let output = cx.new(|cx| {
            let mut view = TermView::new(Box::new(|_, _| {}), Box::new(|_, _, _| {}), false, cx);
            let (workspace, backend, handle) = (workspace.clone(), backend.clone(), window.window_handle());
            view.on_link(std::rc::Rc::new(move |link, cx| {
                crate::exec::run::open_link(link, &workspace, Some(handle), &backend, None, cx)
            }));
            view
        });
        let input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).placeholder(">>>");
            state.set_auto_grow(1, 8, cx);
            state
        });
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.typed(cx);
                }
            }),
            cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
                BackendEvent::Ide(IdeEvent::RunExited { run, code }) => {
                    if this.run == Some(*run) {
                        this.exited(*code, cx);
                    } else if this.run.is_none() && this.status == Status::Starting {
                        this.early.push((*run, *code));
                    }
                }
                BackendEvent::Ide(IdeEvent::SettingsChanged { key })
                    if key.is_empty() || key == "settings.toml" || key.starts_with("languages.python") =>
                {
                    let now = interpreter_setting(&this.backend);
                    if this.status != Status::Stopped && this.setting.as_ref().is_some_and(|s| *s != now) {
                        this.note("\nThe project interpreter changed: restarting the console.\n", cx);
                        this.stop(cx);
                        this.start(cx);
                    }
                }
                _ => {}
            }),
        ];
        let show_variables = crate::app::session::ui_load(&backend.dirs.data, SHOW_VARIABLES).unwrap_or(true);
        Self {
            backend,
            editors,
            workspace,
            output,
            input,
            status: Status::Stopped,
            header: None,
            variables: Vec::new(),
            show_variables,
            no_interpreter: false,
            history: Vec::new(),
            browse: None,
            history_root: None,
            queue: VecDeque::new(),
            run: None,
            generation: 0,
            early: Vec::new(),
            setting: None,
            started: false,
            completions: Vec::new(),
            completion_index: 0,
            completion_prefix: String::new(),
            asked: 0,
            completing: None,
            _reader: None,
            _subscriptions: subscriptions,
        }
    }

    fn folder(editors: &Entity<EditorArea>, cx: &App) -> Option<PathBuf> {
        editors.read(cx).active().and_then(|v| v.read(cx).path.parent().map(Path::to_path_buf))
    }

    /// Everything the output pane holds.
    pub fn output_text(&self, cx: &App) -> String {
        self.output.read(cx).text()
    }

    fn write(&self, text: &str, cx: &mut Context<Self>) {
        let text = text.replace("\r\n", "\n").replace('\n', "\r\n");
        self.output.update(cx, |t, cx| t.process(&text, cx));
    }

    fn note(&self, text: &str, cx: &mut Context<Self>) {
        self.write(&format!("\x1b[2m{text}\x1b[0m"), cx);
    }

    fn echo(&self, code: &str, cx: &mut Context<Self>) {
        let lines: Vec<String> = code
            .trim_end_matches('\n')
            .split('\n')
            .enumerate()
            .map(|(i, l)| format!("{}{l}", if i == 0 { ">>> " } else { "... " }))
            .collect();
        self.write(&format!("\x1b[34m{}\x1b[0m\n", lines.join("\n")), cx);
    }

    /// Starts the console on the interpreter the status bar shows: in a workspace, the one of the
    /// member the active file is in; a container interpreter runs as `python` in its target.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        if self.status != Status::Stopped {
            return;
        }
        let Some(root) = self.backend.host.project_root(&self.backend.window).ok() else {
            return;
        };
        self.generation += 1;
        let generation = self.generation;
        self.status = Status::Starting;
        (self.no_interpreter, self.header) = (false, None);
        self.variables.clear();
        self.early.clear();
        self.setting = Some(interpreter_setting(&self.backend));
        cx.notify();
        self.load_history(&root);
        let near = Self::folder(&self.editors, cx);
        let (tx, mut rx) = unbounded::<OutputChunk>();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let active = near.clone();
            let python = match ops::sdk::sdk_python_effective(&host, &w, near).await? {
                Some(python) => python.to_string_lossy().into_owned(),
                None if ops::sdk::sdk_container_python(&host, &w).await.ok().flatten().is_some() => "python".into(),
                None => return Ok(None),
            };
            let channel = Channel::new(move |chunk: OutputChunk| {
                tx.unbounded_send(chunk).ok();
            });
            let mut env = framework_env(&host, &w, &root, active.as_deref()).await;
            let ipython: bool = crate::backend::project_setting(&host, &w, "languages.python.useIpython").await?;
            env.insert("OPENIDEA_CONSOLE_IPYTHON".into(), if ipython { "1" } else { "0" }.into());
            ops::run::run_start(&host, &w, config(python, root, env), channel, None).await.map(Some)
        });
        self._reader = Some(cx.spawn(async move |this, cx| {
            let mut parser = StdoutParser::default();
            while let Some(chunk) = rx.next().await {
                let kept = this.update(cx, |this, cx| {
                    if this.generation != generation {
                        return;
                    }
                    match chunk {
                        OutputChunk::Stdout { text } => {
                            let (text, messages) = parser.feed(&text);
                            this.write(&text, cx);
                            for m in messages {
                                this.received(m, cx);
                            }
                        }
                        OutputChunk::Stderr { text } => this.write(&format!("\x1b[31m{text}\x1b[0m"), cx),
                        // The command line it echoes is the driver's source.
                        OutputChunk::System { .. } => {}
                    }
                });
                if kept.is_err() {
                    return;
                }
            }
        }));
        cx.spawn(async move |this, cx| {
            let started = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    if let Ok(Some(info)) = started {
                        this.stop_run(info.id, cx);
                    }
                    return;
                }
                match started {
                    Ok(Some(info)) => {
                        this.run = Some(info.id);
                        if let Some(at) = this.early.iter().position(|(run, _)| *run == info.id) {
                            let (_, code) = this.early.remove(at);
                            this.exited(code, cx);
                        } else if this.status == Status::Idle {
                            // The driver may be ready before the start call returns.
                            this.next(cx);
                        }
                    }
                    Ok(None) => {
                        this.queue.clear();
                        (this.status, this.no_interpreter) = (Status::Stopped, true);
                    }
                    Err(e) => {
                        this.queue.clear();
                        this.status = Status::Stopped;
                        this.note(&format!("{}\n", e.message), cx);
                    }
                }
                this.early.clear();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn received(&mut self, message: Message, cx: &mut Context<Self>) {
        match message {
            Message::Ready { version, ipython, django, flask } => {
                let frameworks = [django.map(|d| format!("Django {d}")), flask.map(|f| format!("Flask {f}"))];
                let extras: Vec<String> = ipython.into_iter().chain(frameworks.into_iter().flatten()).collect();
                self.header = Some(if extras.is_empty() {
                    format!("Python {version}")
                } else {
                    format!("Python {version} ({})", extras.join(", "))
                });
                self.status = Status::Idle;
                self.next(cx);
            }
            Message::Done(variables) => {
                (self.variables, self.status) = (variables, Status::Idle);
                self.next(cx);
            }
            Message::Completions { id, prefix, items } => {
                if id == Some(self.asked) {
                    (self.completions, self.completion_index, self.completion_prefix) = (items, 0, prefix);
                }
            }
        }
        cx.notify();
    }

    fn stdin(&self, text: String, cx: &mut Context<Self>) {
        let Some(id) = self.run else { return };
        let task = self.backend.call_trusted(cx, move |host, _| async move { ops::run::run_stdin(&host, id, text) });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                this.update(cx, |this, cx| this.note(&format!("{}\n", e.message), cx)).ok();
            }
        })
        .detach();
    }

    fn next(&mut self, cx: &mut Context<Self>) {
        // Before the start call returns there is no run to write to yet: the code waits.
        if self.run.is_none() || self.status != Status::Idle {
            return;
        }
        let Some(queued) = self.queue.pop_front() else { return };
        self.status = Status::Busy;
        self.close_completions(cx);
        match queued {
            Queued::Code(code) => {
                self.echo(&code, cx);
                self.stdin(request(&code), cx);
            }
            Queued::File(path) => {
                let path = path.to_string_lossy();
                self.echo(&format!("runfile({})", python_string(&path)), cx);
                self.stdin(file_request(&path), cx);
            }
        }
        cx.notify();
    }

    /// Runs `code` now, or after the statement in progress, starting the console first if needed.
    pub fn execute(&mut self, code: String, cx: &mut Context<Self>) {
        if code.trim().is_empty() {
            return;
        }
        if self.history.last() != Some(&code) {
            self.history.push(code.clone());
            let over = self.history.len().saturating_sub(HISTORY);
            self.history.drain(..over);
            self.store_history();
        }
        self.enqueue(Queued::Code(code), cx);
    }

    /// Runs the script at `path` in the console, as `python path` would, and keeps its variables.
    pub fn execute_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.enqueue(Queued::File(path), cx);
    }

    fn load_history(&mut self, root: &Path) {
        if self.history_root.as_deref() == Some(root) {
            return;
        }
        let mut all: BTreeMap<String, Vec<String>> =
            crate::app::session::ui_load(&self.backend.dirs.data, HISTORIES).unwrap_or_default();
        let mut history = all.remove(&root.display().to_string()).unwrap_or_default();
        history.append(&mut self.history);
        let over = history.len().saturating_sub(HISTORY);
        history.drain(..over);
        (self.history, self.history_root) = (history, Some(root.to_path_buf()));
    }

    fn store_history(&self) {
        let Some(root) = &self.history_root else { return };
        let data = &self.backend.dirs.data;
        let mut all: BTreeMap<String, Vec<String>> = crate::app::session::ui_load(data, HISTORIES).unwrap_or_default();
        all.insert(root.display().to_string(), remembered(&self.history));
        crate::app::session::ui_store(data, HISTORIES, &all);
    }

    fn enqueue(&mut self, queued: Queued, cx: &mut Context<Self>) {
        self.queue.push_back(queued);
        match self.status {
            Status::Stopped => self.start(cx),
            Status::Idle => self.next(cx),
            Status::Starting | Status::Busy => {}
        }
    }

    /// A line typed while code runs: what its `input()` reads.
    pub fn send_input(&mut self, line: String, cx: &mut Context<Self>) {
        if self.run.is_none() {
            return;
        }
        self.write(&format!("{line}\n"), cx);
        self.stdin(format!("{line}\n"), cx);
    }

    fn stop_run(&self, id: RunId, cx: &mut Context<Self>) {
        self.backend.call(cx, move |host, w| async move { ops::run::run_stop(&host, &w, id) }).detach();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.queue.clear();
        if let Some(id) = self.run.take() {
            self.stop_run(id, cx);
        }
        self.status = Status::Stopped;
        self.variables.clear();
        self.close_completions(cx);
        cx.notify();
    }

    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.stop(cx);
        self.clear(cx);
        self.start(cx);
    }

    pub fn shows_variables(&self) -> bool {
        self.show_variables
    }

    fn toggle_variables(&mut self, cx: &mut Context<Self>) {
        self.show_variables = !self.show_variables;
        crate::app::session::ui_store(&self.backend.dirs.data, SHOW_VARIABLES, &self.show_variables);
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.output.update(cx, |t, cx| t.clear(cx));
    }

    fn exited(&mut self, code: Option<i32>, cx: &mut Context<Self>) {
        self.run = None;
        self.queue.clear();
        self.status = Status::Stopped;
        self.close_completions(cx);
        let code = code.map_or("?".to_owned(), |c| c.to_string());
        self.note(&format!("\n[Process finished with exit code {code}]\n"), cx);
        cx.notify();
    }

    // --- the input ---

    fn text_and_caret(&self, cx: &App) -> (String, usize) {
        let state = self.input.read(cx);
        (state.text().to_string(), state.cursor())
    }

    fn set_input(&self, text: &str, caret: usize, window: &mut Window, cx: &mut Context<Self>) {
        let line = text[..caret].matches('\n').count() as u32;
        let column = text[..caret].rsplit('\n').next().unwrap_or("").encode_utf16().count() as u32;
        self.input.update(cx, |s, cx| {
            s.set_value(text.to_owned(), window, cx);
            s.set_cursor_position(Position { line, character: column }, window, cx);
        });
        self.colour(cx);
    }

    /// Paints the input in the editor's Python colours; what the running code reads is no Python.
    fn colour(&self, cx: &mut Context<Self>) {
        let mut found = Vec::new();
        if self.status != Status::Busy {
            let text = self.input.read(cx).text().to_string();
            let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
            let mut start = 0;
            for (line, styles) in lines.iter().zip(crate::edit::paint::syntax::line_styles("python", &lines, cx)) {
                let moved = styles.into_iter().map(|(r, style)| (start + r.start..start + r.end, style));
                found.extend(moved.map(|(range, style)| TextDecoration::new(range, style)));
                start += line.len() + 1;
            }
        }
        self.input.update(cx, |s, cx| s.set_decorations(found, cx));
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        self.browse = None;
        self.colour(cx);
        let (text, caret) = self.text_and_caret(cx);
        let before = &text[..caret];
        // The list follows typing; a `.` opens it.
        if !self.completions.is_empty() || before.ends_with('.') {
            self.ask_completions(cx);
        }
        cx.notify();
    }

    fn ask_completions(&mut self, cx: &mut Context<Self>) {
        if self.status != Status::Idle {
            return;
        }
        self.asked += 1;
        let asked = self.asked;
        self.completing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(COMPLETION_DELAY).await;
            this.update(cx, |this, cx| {
                if this.asked != asked || this.status != Status::Idle {
                    return;
                }
                let (text, caret) = this.text_and_caret(cx);
                let line = text[..caret].rsplit('\n').next().unwrap_or("").to_owned();
                this.stdin(completion_request(&line, asked), cx);
            })
            .ok();
        }));
    }

    pub fn close_completions(&mut self, cx: &mut Context<Self>) {
        self.asked += 1;
        self.completing = None;
        if !self.completions.is_empty() {
            self.completions.clear();
            cx.notify();
        }
    }

    pub fn accept_completion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.completions.get(self.completion_index).cloned() else { return };
        let (text, caret) = self.text_and_caret(cx);
        let start = caret.saturating_sub(self.completion_prefix.len());
        let start = if text[..caret].ends_with(&self.completion_prefix) { start } else { caret };
        let next = format!("{}{}{}", &text[..start], item.name, &text[caret..]);
        self.close_completions(cx);
        self.set_input(&next, start + item.name.len(), window, cx);
        self.close_completions(cx);
    }

    fn enter(&mut self, _: &ConsoleEnter, window: &mut Window, cx: &mut Context<Self>) {
        if !self.completions.is_empty() {
            return self.accept_completion(window, cx);
        }
        let (text, caret) = self.text_and_caret(cx);
        if self.status == Status::Busy {
            self.set_input("", 0, window, cx);
            return self.send_input(text, cx);
        }
        if caret == text.len() && needs_more(&text) {
            let indent = continuation(&text);
            let next = format!("{text}\n{indent}");
            return self.set_input(&next, next.len(), window, cx);
        }
        let code = text.trim_end_matches([' ', '\t', '\n']).to_owned();
        self.set_input("", 0, window, cx);
        self.browse = None;
        self.execute(code, cx);
    }

    /// Up and Down recall the history from the first and the last line; elsewhere they move the caret.
    fn recall(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let (text, caret) = self.text_and_caret(cx);
        let at_edge = if older { !text[..caret].contains('\n') } else { !text[caret..].contains('\n') };
        if !at_edge || self.history.is_empty() || self.status == Status::Busy {
            return false;
        }
        let at = self.browse.unwrap_or(self.history.len());
        let next = if older { at.saturating_sub(1) } else { (at + 1).min(self.history.len()) };
        let recalled = self.history.get(next).cloned().unwrap_or_default();
        self.set_input(&recalled, recalled.len(), window, cx);
        self.browse = Some(next);
        true
    }

    fn up(&mut self, _: &ConsoleUp, window: &mut Window, cx: &mut Context<Self>) {
        if !self.completions.is_empty() {
            self.completion_index = self.completion_index.checked_sub(1).unwrap_or(self.completions.len() - 1);
            return cx.notify();
        }
        if !self.recall(true, window, cx) {
            window.dispatch_action(Box::new(MoveUp), cx);
        }
    }

    fn down(&mut self, _: &ConsoleDown, window: &mut Window, cx: &mut Context<Self>) {
        if !self.completions.is_empty() {
            self.completion_index = (self.completion_index + 1) % self.completions.len();
            return cx.notify();
        }
        if !self.recall(false, window, cx) {
            window.dispatch_action(Box::new(MoveDown), cx);
        }
    }

    fn tab(&mut self, _: &ConsoleTab, window: &mut Window, cx: &mut Context<Self>) {
        if !self.completions.is_empty() {
            return self.accept_completion(window, cx);
        }
        let (text, caret) = self.text_and_caret(cx);
        let token = text[..caret].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.');
        if token {
            return self.ask_completions(cx);
        }
        let next = format!("{}    {}", &text[..caret], &text[caret..]);
        self.set_input(&next, caret + 4, window, cx);
    }

    fn escape(&mut self, _: &ConsoleEscape, _: &mut Window, cx: &mut Context<Self>) {
        if self.completions.is_empty() {
            return cx.propagate();
        }
        self.close_completions(cx);
    }

    fn interpreter_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |w, cx| {
                w.status_bar().clone().update(cx, |b, cx| b.interpreter_settings(window, cx));
            })
            .ok();
    }
}

/// Execute Selection in Python Console: the selection of the active Python editor, or its caret's
/// line, runs as one block; the console shows (keeping the focus in the editor) and starts if needed.
pub fn execute_selection(
    ws: &mut crate::shell::workspace::Workspace,
    cx: &mut Context<crate::shell::workspace::Workspace>,
) {
    let Some(view) = ws.active_editor(cx) else { return };
    let view = view.read(cx);
    if view.language != "python" {
        return;
    }
    let state = view.state.read(cx);
    let code = selection_code(&state.text().to_string(), state.selected_range());
    if code.trim().is_empty() {
        return;
    }
    ws.show_tool(crate::shell::workspace::ToolId::PythonConsole, cx);
    ws.python_console().update(cx, |c, cx| c.execute(code, cx));
}

/// Run File in Python Console: the active Python file is saved and run in the console as a script.
pub fn run_file(ws: &mut crate::shell::workspace::Workspace, cx: &mut Context<crate::shell::workspace::Workspace>) {
    let Some(view) = ws.active_editor(cx) else { return };
    if view.read(cx).language != "python" {
        return;
    }
    let path = view.read(cx).path.clone();
    let console = ws.python_console();
    let editors = ws.editors().clone();
    // The script and the modules it imports are read from disk.
    let unsaved = editors.read(cx).to_save(cx).iter().map(|v| v.read(cx).path.clone()).collect();
    let saved = editors.update(cx, |e, cx| e.save_files(&unsaved, cx));
    cx.spawn(async move |ws, cx| {
        if saved.await {
            ws.update(cx, |ws, cx| {
                ws.show_tool(crate::shell::workspace::ToolId::PythonConsole, cx);
                console.update(cx, |c, cx| c.execute_file(path, cx));
            })
            .ok();
        }
    })
    .detach();
}

impl Focusable for ConsolePanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

pub(crate) fn icon_button(
    id: &'static str,
    name: &'static str,
    tip: &'static str,
    enabled: bool,
    cx: &App,
) -> Stateful<Div> {
    let p = *theme::palette(cx);
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .size(px(22.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(metrics::control_radius())
        .tooltip(theme::tooltip(tip.to_owned()))
        .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
        .when(!enabled, |d| d.opacity(0.4))
        .child(crate::ui::icons::icon(name, metrics::ICON, cx))
}

impl ConsolePanel {
    fn render_variables(&self, cx: &App) -> Div {
        let p = *theme::palette(cx);
        let mono = cx.theme().mono_font_family.clone();
        let pane = div()
            .id("python-console-variables")
            .debug_selector(|| "python-console-variables".into())
            .w(px(280.))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(p.border)
            .overflow_y_scroll();
        if self.variables.is_empty() {
            return div()
                .child(pane.flex().items_center().justify_center().text_color(p.fg_muted).child("No variables"));
        }
        div().h_full().child(pane.children(self.variables.iter().enumerate().map(|(i, v)| {
            let selector = format!("console-variable-{i}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .flex()
                .flex_row()
                .gap_2()
                .px_2()
                .py(px(2.))
                .tooltip(theme::tooltip_raw(v.value.clone()))
                .child(div().flex_none().child(v.name.clone()))
                .child(div().flex_none().text_color(p.fg_muted).child(v.kind.clone()))
                .child(div().flex_1().min_w_0().truncate().font_family(mono.clone()).child(v.value.clone()))
        })))
    }

    fn render_completions(&self, cx: &App) -> Option<Div> {
        if self.completions.is_empty() {
            return None;
        }
        let p = *theme::palette(cx);
        let first = self.completion_index.saturating_sub(SHOWN_COMPLETIONS - 1);
        let rows = self.completions.iter().enumerate().skip(first).take(SHOWN_COMPLETIONS).map(|(i, c)| {
            let selector = format!("console-completion-{i}");
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .flex()
                .flex_row()
                .justify_between()
                .px_2()
                .when(i == self.completion_index, |d| d.bg(p.selected))
                .child(c.name.clone())
                .child(div().text_color(p.fg_muted).child(c.kind.clone()))
        });
        Some(div().border_t_1().border_color(p.border).bg(p.island).children(rows))
    }
}

impl Render for ConsolePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.started {
            self.started = true;
            cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.start(cx)).ok().unwrap_or_default())
                .detach();
        }
        let p = *theme::palette(cx);
        let base = div().id("python-console").size_full().text_size(metrics::fs_ui());
        if self.no_interpreter && self.status == Status::Stopped {
            return base
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("No Python interpreter"))
                .child(
                    div()
                        .text_color(p.fg_muted)
                        .child("Select an interpreter for this project to use the Python Console."),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            div().debug_selector(|| "console-interpreter-settings".into()).child(
                                gpui_kit::component::button::Button::new("console-interpreter-settings")
                                    .label("Interpreter Settings\u{2026}")
                                    .on_click(cx.listener(|this, _, window, cx| this.interpreter_settings(window, cx))),
                            ),
                        )
                        .child(
                            gpui_kit::component::button::Button::new("console-retry")
                                .label("Retry")
                                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                        ),
                );
        }
        let running = self.status != Status::Stopped;
        let header = match (&self.header, self.status) {
            (Some(h), _) => h.clone(),
            (None, Status::Starting) => "Starting\u{2026}".into(),
            _ => String::new(),
        };
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1()
            .h(px(28.))
            .flex_none()
            .child(
                icon_button("console-restart", "rerun", "Restart Console", true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.restart(cx))),
            )
            .child(
                icon_button("console-stop", "stop", "Stop Console", running, cx)
                    .when(running, |d| d.on_click(cx.listener(|this, _, _, cx| this.stop(cx)))),
            )
            .child(
                icon_button("console-clear", "trash", "Clear", true, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
            )
            .child(
                icon_button("console-show-variables", "symbol-variable", "Show Variables", true, cx)
                    .when(self.show_variables, |d| d.bg(p.tab_selected))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_variables(cx))),
            )
            .child(div().pl_2().text_color(p.fg_muted).truncate().child(header));
        let busy = self.status == Status::Busy;
        let placeholder = if busy { "Input for the running code" } else { ">>>" };
        self.input.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
        let input = div()
            .key_context("PythonConsole")
            .on_action(cx.listener(Self::enter))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::tab))
            .on_action(cx.listener(|this, _: &ConsoleComplete, _, cx| this.ask_completions(cx)))
            .on_action(cx.listener(Self::escape))
            .flex_none()
            .border_t_1()
            .border_color(p.border)
            .font_family(cx.theme().mono_font_family.clone())
            .child(Textarea::new(&self.input).appearance(false));
        let main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(div().id("python-console-output").flex_1().min_h_0().child(self.output.clone()))
            .children(self.render_completions(cx))
            .child(input);
        base.flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &ClearPythonConsole, _, cx| this.clear(cx)))
            .on_action(cx.listener(|this, _: &crate::exec::run::ClearConsole, _, cx| this.clear(cx)))
            .on_action(cx.listener(|this, _: &ShowVariables, _, cx| this.toggle_variables(cx)))
            .child(toolbar)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(main)
                    .when(self.show_variables, |d| d.child(self.render_variables(cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn stdout_keeps_output_and_takes_the_drivers_messages_even_when_split() {
        let mut parser = StdoutParser::default();
        let (text, messages) = parser.feed("42\n\x1e{\"done\": {\"variables\": [{\"name\": \"x\", \"type\": \"int\", ");
        assert_eq!((text.as_str(), messages.len()), ("42\n", 0));
        let (text, messages) = parser.feed("\"value\": \"42\"}]}}\nafter");
        assert_eq!(text, "after");
        let x = Variable { name: "x".into(), kind: "int".into(), value: "42".into() };
        assert_eq!(messages, vec![Message::Done(vec![x])]);
        // Output that didn't end its line before the message stays output, and so does a bad message.
        let (text, messages) = parser.feed("no newline\x1e{\"ready\": {\"version\": \"3.12\", \"ipython\": null}}\n");
        assert_eq!(text, "no newline");
        assert_eq!(messages, vec![Message::Ready { version: "3.12".into(), ipython: None, django: None, flask: None }]);
        let (text, messages) = parser.feed("\x1enot json\n");
        assert_eq!((text.as_str(), messages.len()), ("\x1enot json\n", 0));
    }

    #[test]
    fn a_record_separator_that_cannot_start_a_message_does_not_hold_back_output() {
        let mut parser = StdoutParser::default();
        assert_eq!(parser.feed("\x1e").0, "");
        assert_eq!(parser.feed("...").0, "\x1e...");
        assert_eq!(parser.feed(".").0, ".");
        // A message can only start at the line's last \x1e.
        assert_eq!(parser.feed("a\x1eb\x1e{\"rea").0, "a\x1eb");
        let (text, messages) = parser.feed("dy\": {\"version\": \"3.12\"}}\n");
        assert_eq!((text.as_str(), messages.len()), ("", 1));
        let long = format!("\x1e{{{}", "x".repeat(MESSAGE_LIMIT));
        assert_eq!(parser.feed(&long).0, long);
    }

    #[test]
    fn the_editor_menu_offers_execute_selection_in_python_files_only() {
        let last = |python| {
            crate::shell::ctxmenu::entries(false, false, python).last().and_then(|e| e.label().map(str::to_owned))
        };
        assert_eq!(last(true), Some("Run File in Python Console".into()));
        assert_ne!(last(false), Some("Run File in Python Console".into()));
    }

    #[test]
    fn the_manage_py_of_the_active_file_wins_and_names_its_settings() {
        let found = || ["/p/b/manage.py", "/p/a/site/manage.py", "/p/.venv/x/manage.py"].map(PathBuf::from).to_vec();
        let of = |near: Option<&str>| pick_manage(found(), near.map(Path::new));
        assert_eq!(of(Some("/p/a/site/shop")), Some("/p/a/site/manage.py".into()));
        assert_eq!(of(Some("/p/docs")), Some("/p/b/manage.py".into()));
        assert_eq!(of(None), Some("/p/b/manage.py".into()));
        let call = "import os\n# setdefault('DJANGO_SETTINGS_MODULE', 'old')\n    os.environ.setdefault('DJANGO_SETTINGS_MODULE', 'site.settings')\n";
        assert_eq!(settings_module(call).as_deref(), Some("site.settings"));
        assert_eq!(settings_module("os.environ[\"DJANGO_SETTINGS_MODULE\"] = \"a.b\"").as_deref(), Some("a.b"));
        assert_eq!(settings_module("os.environ.setdefault('DJANGO_SETTINGS_MODULE', name)"), None);
    }

    /// Runs the driver with `env` on `requests` and gives its output and messages.
    fn driven(dir: &Path, env: &[(&str, &str)], requests: &str) -> (String, Vec<Message>) {
        use std::io::Write;
        let mut child = std::process::Command::new("python3")
            .args(["-c", &format!("{PRELUDE}\n{DRIVER}")])
            .current_dir(dir)
            .envs(env.iter().copied())
            .env_remove("FLASK_APP")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(requests.as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        StdoutParser::default().feed(&String::from_utf8_lossy(&out.stdout))
    }

    #[test]
    fn a_file_runs_as_a_script_and_leaves_its_variables() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("jobs")).unwrap();
        std::fs::write(dir.path().join("jobs/helper.py"), "value = 6\n").unwrap();
        let script = dir.path().join("jobs/run.py");
        std::fs::write(&script, "import helper\nif __name__ == '__main__':\n    total = helper.value * 7\n").unwrap();
        let requests = format!("{}{}", file_request(&script.to_string_lossy()), request("print(total)"));
        let (text, messages) = driven(dir.path(), &[], &requests);
        assert!(text.contains("42"), "{text}");
        let total = Variable { name: "total".into(), kind: "int".into(), value: "42".into() };
        assert!(messages.iter().any(|m| matches!(m, Message::Done(v) if v.contains(&total))), "{messages:?}");
        assert_eq!(python_string(r"C:\it's.py"), r"'C:\\it\'s.py'");
    }

    #[test]
    fn a_command_with_a_secret_is_not_written_to_the_history() {
        let history =
            ["x = 1", "password = 'hunter2'", "get(url, headers={'Authorization': 'Bearer a'}, token=t)", "x"];
        assert_eq!(super::remembered(&history.map(str::to_owned)), ["x = 1", "x"]);
    }

    #[test]
    fn a_flask_application_or_factory_is_set_up() {
        let dir = tempfile::tempdir().unwrap();
        let flask = "class Context:\n    def push(self): print('pushed')\nclass Flask:\n    name = 'shop'\n    def __init__(self, name): pass\n    def app_context(self): return Context()\n";
        std::fs::write(dir.path().join("flask.py"), flask).unwrap();
        std::fs::write(
            dir.path().join("web.py"),
            "from flask import Flask\ndef create_app():\n    return Flask(__name__)\n",
        )
        .unwrap();
        for spec in ["web:create_app()", "web.py"] {
            let (text, messages) = driven(dir.path(), &[("OPENIDEA_FLASK_APP", spec)], &request("print(app.name)"));
            assert!(text.contains("pushed") && text.contains("shop"), "{spec}: {text}");
            let ready = messages.iter().any(|m| matches!(m, Message::Ready { flask: Some(_), .. }));
            assert!(ready, "{spec}: {messages:?}");
        }
    }

    #[test]
    fn requests_are_json_lines() {
        assert_eq!(request("x = 1\nprint(x)"), "{\"code\":\"x = 1\\nprint(x)\"}\n");
        assert_eq!(completion_request("a.\"b", 3), "{\"complete\": \"a.\\\"b\", \"id\": 3}\n");
    }

    #[test]
    fn the_selection_or_the_caret_line_with_its_indentation() {
        let text = "def f():\n    a = 1\n    b = 2\n";
        let a = text.find("a =").unwrap();
        assert_eq!(selection_code(text, a..a), "    a = 1");
        let end = text.find("2").unwrap() + 1;
        assert_eq!(selection_code(text, a..end), "    a = 1\n    b = 2");
        let mid = text.find("1").unwrap();
        assert_eq!(selection_code(text, mid..end), "1\n    b = 2");
        assert_eq!(selection_code("x", 1..1), "x");
    }

    #[test]
    fn enter_adds_a_line_inside_brackets_strings_and_blocks() {
        assert!(!needs_more("x = 40 + 2"));
        assert!(!needs_more("print('a:')"));
        assert!(!needs_more("x = {'a': 1}  # trailing:"));
        assert!(needs_more("def f():"));
        assert!(needs_more("def f():\n    return 1"));
        assert!(!needs_more("def f():\n    return 1\n"));
        assert!(needs_more("x = (1,"));
        assert!(needs_more("s = \"\"\"doc"));
        assert!(!needs_more("s = \"\"\"doc\"\"\""));
        assert!(needs_more("x = 1 + \\"));
        assert!(needs_more("@decorator"));
        assert!(!needs_more("s = 'it\\'s: fine'"));
        assert!(!needs_more(""));
        assert_eq!(continuation("def f():"), "    ");
        assert_eq!(continuation("def f():\n    if x:"), "        ");
        assert_eq!(continuation("def f():\n    a = 1"), "    ");
    }

    #[test]
    fn a_backslash_before_a_multibyte_character_in_a_string_does_not_split_it() {
        assert!(!needs_more("print(r'\\\u{e9}')"));
    }

    #[test]
    fn a_line_the_running_code_reads_is_never_taken_for_a_completion_request() {
        use std::io::Write;
        let mut child = std::process::Command::new("python3")
            .args(["-c", &format!("{PRELUDE}\n{DRIVER}")])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(completion_request("pri", 1).as_bytes()).unwrap();
        stdin.write_all(request("reply = input()\nprint(repr(reply))").as_bytes()).unwrap();
        stdin.write_all(b"{\"complete\":true}\n").unwrap();
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        let (text, messages) = StdoutParser::default().feed(&String::from_utf8_lossy(&out.stdout));
        assert!(text.contains("'{\"complete\":true}'"), "{text}");
        let completions = messages.iter().filter(|m| matches!(m, Message::Completions { .. })).count();
        assert_eq!(completions, 1, "{messages:?}");
    }

    #[test]
    fn completion_lists_attributes_without_running_the_objects_code() {
        let code = format!(
            "{PRELUDE}\nclass A:\n    y = 1\n    def __dir__(self):\n        print('side effect')\n        return ['x']\n    @property\n    def __class__(self):\n        print('side effect')\n        return A\nnamespace = {{'a': A()}}\nprint(_oi_complete('a.y'))"
        );
        let out = std::process::Command::new("python3").args(["-c", &code]).output().unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(!out.contains("side effect"), "{out}");
        assert!(out.contains("'y'"), "{out}");
    }
}
