//! The project's Python interpreter as the status bar shows it:
//! the effective interpreter, the detected ones to choose from, and the choice written to
//! `languages.python.interpreter`. The host restarts the Python language servers on that change and
//! applies the interpreter to runs and terminals.

mod fixtures;
mod results;
mod runtargets;

pub use fixtures::{
    FixtureRename, fixture_completions, fixture_definition, fixture_rename_target, fixture_where, maybe_fixture_slot,
    maybe_pydantic_slot, references, rename_fixture,
};
pub use results::{
    RECORD_MARK, RecordFilter, RecordsParser, pytest_declaration, pytest_group_of, pytest_verbose, reports_records,
    rerun_args, result_of_target, with_reporter,
};
pub(crate) use runtargets::is_unittest_module;
pub use runtargets::{target_config, targets, test_runner, whole_file, with_test_runner};

use crate::backend::{Backend, BackendEvent};
use crate::exec::targets::{Kind, Target, ident, indent_of};
use crate::project::homepath::home_relative;
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_core::settings::DebuggerSettings;
use ide_dap::LaunchConfig;
use ide_host::ops;
use ide_run::RunConfig;
use ide_sdk::{Sdk, SdkKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Files that make a project a Python project even before a `.py` file is indexed.
const MARKERS: [&str; 12] = [
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "requirements.txt",
    "Pipfile",
    "pyrightconfig.json",
    "ty.toml",
    "uv.lock",
    "poetry.lock",
    "SConstruct",
    "SConscript",
    ".python-version",
];

const SETTING: &str = "languages.python.interpreter";

/// Whether `path` is a Python source or a file that marks a Python project.
pub fn is_python_path(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    matches!(path.extension().and_then(|e| e.to_str()), Some("py" | "pyi" | "pyw"))
        || MARKERS.contains(&name)
        || (name.starts_with("requirements") && name.ends_with(".txt"))
}

/// A row of the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub path: PathBuf,
    pub name: String,
    pub source: String,
    /// Shown next to the name when another choice has the same name.
    pub detail: Option<String>,
}

/// What the item last resolved for the project.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub root: PathBuf,
    /// `languages.python.interpreter` as written (empty: detected).
    pub configured: String,
    /// The project has Python files.
    pub visible: bool,
    /// The interpreter runs and the language servers use; `None` when there is none.
    pub python: Option<PathBuf>,
    /// The configured interpreter's executable is gone (runs fall back to the detected one).
    pub missing: bool,
    pub sdks: Vec<Sdk>,
}

/// What an interpreter is: its virtualenv (whose `python` links to the base binary), else the resolved binary.
fn identity(python: &Path) -> Option<PathBuf> {
    match ide_sdk::venv_of(python) {
        Some(home) => home.canonicalize().ok(),
        None => python.canonicalize().ok(),
    }
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || identity(a).is_some_and(|a| identity(b).is_some_and(|b| a == b))
}

actions!(python, [ConfigurePythonInterpreter, PythonInterpreterSettings]);

/// The warning above every Python file of a project no interpreter resolves for, as PyCharm shows it. It follows the
/// status bar's lookup, so it appears only once that has answered.
pub fn missing_interpreter(status: &Status, root: &Path, path: &Path) -> Option<&'static str> {
    let python = matches!(path.extension().and_then(|e| e.to_str()), Some("py" | "pyi"));
    if !python || !path.starts_with(root) || !status.warns() {
        return None;
    }
    Some(match status.invalid() {
        false => "No Python interpreter configured for the project",
        true => "Invalid Python interpreter selected for the project",
    })
}

pub fn banner(text: &'static str, cx: &mut Context<crate::edit::editor::DocView>) -> AnyElement {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::component::button::Button;
    let p = *crate::ui::theme::palette(cx);
    div()
        .debug_selector(|| "python-interpreter-banner".into())
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .bg(p.feedback_warning)
        .child(crate::ui::icons::icon("warning", px(16.), cx))
        .child(div().flex_1().min_w_0().truncate().child(text))
        .child(
            div().debug_selector(|| "python-interpreter-configure".into()).child(
                Button::new("python-interpreter-configure")
                    .small()
                    .label("Configure Python Interpreter")
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ConfigurePythonInterpreter), cx)),
            ),
        )
        .child(
            Button::new("python-interpreter-settings")
                .small()
                .label("Interpreter Settings")
                .on_click(|_, window, cx| window.dispatch_action(Box::new(PythonInterpreterSettings), cx)),
        )
        .into_any_element()
}

impl Status {
    /// Shown when the project has Python files or names an interpreter.
    pub fn shown(&self) -> bool {
        self.visible || !self.configured.trim().is_empty()
    }

    /// A Docker or Compose run target chosen as the interpreter (`target:<id>`).
    pub fn target(&self) -> Option<&str> {
        let c = self.configured.trim();
        c.strip_prefix("target:").map(str::trim)
    }

    /// A configured interpreter the host cannot resolve (its executable is gone).
    pub fn invalid(&self) -> bool {
        self.target().is_none() && !self.configured.trim().is_empty() && (self.missing || self.python.is_none())
    }

    /// The detected interpreters, each once and without the hidden ones, plus the current one when detection missed it.
    pub fn choices(&self, hidden: &[String]) -> Vec<Choice> {
        let mut out: Vec<Choice> = Vec::new();
        for sdk in &self.sdks {
            let path = sdk.path.to_path_buf();
            if out.iter().any(|c| same(&c.path, &path)) || hidden.iter().any(|h| same(Path::new(h), &path)) {
                continue;
            }
            out.push(Choice { path, name: sdk.name.clone(), source: sdk.source.clone(), detail: None });
        }
        if let Some(current) = &self.python
            && !out.iter().any(|c| same(&c.path, current))
        {
            out.push(Choice {
                path: current.clone(),
                name: current.display().to_string(),
                source: String::new(),
                detail: None,
            });
        }
        // Several system interpreters share a name ("Python 3.12"); their paths tell them apart.
        let names: Vec<String> = out.iter().map(|c| c.name.clone()).collect();
        for c in &mut out {
            if names.iter().filter(|n| **n == c.name).count() > 1 {
                c.detail = Some(home_relative(&c.path));
            }
        }
        out
    }

    /// The choice that is in use.
    pub fn is_current(&self, choice: &Choice) -> bool {
        self.target().is_none() && self.python.as_deref().is_some_and(|p| same(p, &choice.path))
    }

    pub fn label(&self, hidden: &[String]) -> String {
        if let Some(target) = self.target() {
            return format!("Python ({target})");
        }
        if self.invalid() {
            return "Invalid interpreter".into();
        }
        self.choices(hidden)
            .into_iter()
            .find(|c| self.is_current(c))
            .map_or_else(|| "No interpreter".into(), |c| c.name)
    }

    pub fn tooltip(&self) -> String {
        if let Some(target) = self.target() {
            return format!("The Python of run target {target}");
        }
        if self.invalid() {
            let fallback = self.python.as_ref().map(|p| format!("; runs use {}", p.display())).unwrap_or_default();
            return format!("The configured interpreter does not exist: {}{fallback}", self.configured.trim());
        }
        self.python.as_ref().map_or_else(|| "No interpreter".into(), |p| p.display().to_string())
    }

    /// Whether the label carries a warning icon.
    pub fn warns(&self) -> bool {
        self.target().is_none() && (self.python.is_none() || self.invalid())
    }
}

/// The value written to the setting: a path inside the project is stored relative to it, so the
/// project settings stay valid in another checkout (the host resolves it against the root).
pub fn setting_value(root: &Path, python: &Path) -> String {
    match python.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('\\', "/"),
        _ => python.to_string_lossy().into_owned(),
    }
}

pub enum InterpretersEvent {
    /// The interpreter was chosen; the text tells the user.
    Selected(String),
    Failed(String),
}

impl EventEmitter<InterpretersEvent> for Interpreters {}

pub struct Interpreters {
    backend: Backend,
    status: Option<Status>,
    /// The project and trust the status was asked for; a change refreshes.
    key: Option<(PathBuf, bool)>,
    /// Detection is slow (it runs every interpreter): kept until something may have changed.
    detected: Option<Vec<Sdk>>,
    refresh: Option<Task<()>>,
    _subscription: Subscription,
}

impl Interpreters {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| {
            let BackendEvent::Ide(event) = event else { return };
            match event {
                IdeEvent::SettingsChanged { .. } => {
                    this.detected = None;
                    this.schedule(cx);
                }
                IdeEvent::IndexState { indexing: false, .. } => this.schedule(cx),
                IdeEvent::FsChanged { created, modified, removed, .. } => {
                    if !created.is_empty() || !removed.is_empty() {
                        this.detected = None;
                    }
                    let marker = |p: &ide_core::IpcPath| {
                        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| MARKERS.contains(&n))
                    };
                    if !created.is_empty() || !removed.is_empty() || modified.iter().any(marker) {
                        this.schedule(cx);
                    }
                }
                _ => {}
            }
        });
        Self { backend, status: None, key: None, detected: None, refresh: None, _subscription: subscription }
    }

    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref().filter(|s| s.shown() && self.key.as_ref().is_some_and(|(root, _)| *root == s.root))
    }

    /// Interpreters removed in Settings › Python › All Interpreters.
    pub fn hidden(&self) -> Vec<String> {
        self.backend.read_effective(|s| s.languages.python.hidden_interpreters.clone())
    }

    /// Follows the window's project; called with every render of the status bar.
    pub fn sync(&mut self, root: Option<&Path>, trusted: bool, cx: &mut Context<Self>) {
        let key = root.map(|r| (r.to_path_buf(), trusted));
        if key == self.key {
            return;
        }
        self.key = key;
        self.status = None;
        self.detected = None;
        self.refresh = None;
        if self.key.as_ref().is_some_and(|(_, trusted)| *trusted) {
            self.start(Duration::ZERO, cx);
        }
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        if self.key.as_ref().is_some_and(|(_, trusted)| *trusted) {
            self.start(Duration::from_millis(300), cx);
        }
    }

    /// Asks the host again now (tests, and after a choice).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.detected = None;
        self.schedule_now(cx);
    }

    fn schedule_now(&mut self, cx: &mut Context<Self>) {
        if self.key.as_ref().is_some_and(|(_, trusted)| *trusted) {
            self.start(Duration::ZERO, cx);
        }
    }

    fn start(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some((root, _)) = self.key.clone() else { return };
        let detected = self.detected.clone();
        let call = move |host: std::sync::Arc<ide_host::Host>, w: std::sync::Arc<str>| async move {
            let configured = crate::backend::effective_settings(&host, &w).languages.python.interpreter;
            let visible = has_python_files(&host, &w, &root).await;
            if !visible && configured.trim().is_empty() {
                return Ok(Status { root, configured, visible, ..Default::default() });
            }
            let python = ops::sdk::sdk_python_effective(&host, &w, None).await?.map(|p| p.to_path_buf());
            let missing = !configured.trim().starts_with("target:")
                && host.remote_link().is_none()
                && ide_sdk::apply::setting_path(&root, &configured).is_some_and(|p| !p.is_file());
            let sdks = match detected {
                Some(sdks) => sdks,
                None => ops::sdk::sdk_detect(&host, &w, SdkKind::Python).await?,
            };
            Ok(Status { root, configured, visible, python, missing, sdks })
        };
        // The wait is on the UI side so a newer request drops it; a sweep already running is not cancelled.
        self.refresh = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok(task) = this.update(cx, |this, cx| this.backend.call_trusted(cx, call)) else { return };
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(status) if this.key.as_ref().is_some_and(|(root, _)| *root == status.root) => {
                        if status.shown() {
                            this.detected = Some(status.sdks.clone());
                        }
                        this.status = Some(status);
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("cannot refresh the Python interpreter: {}", e.message),
                }
                this.refresh = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Whether a refresh is on its way.
    pub fn busy(&self) -> bool {
        self.refresh.is_some()
    }

    /// Makes `python` the project interpreter.
    pub fn select(&mut self, python: PathBuf, cx: &mut Context<Self>) {
        let Some((root, _)) = self.key.clone() else { return };
        let value = setting_value(&root, &python);
        let name = self
            .status
            .as_ref()
            .and_then(|s| s.sdks.iter().find(|sdk| same(&sdk.path, &python)).map(|sdk| sdk.name.clone()))
            .unwrap_or_else(|| python.display().to_string());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let json = serde_json::to_string(&value).unwrap_or_default();
            ops::project::settings_set(&host, &w, ide_workspace::SettingsScope::Project, SETTING.into(), json)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => {
                    cx.emit(InterpretersEvent::Selected(format!("Python interpreter: {name}")));
                    this.refresh(cx);
                }
                Err(e) => {
                    cx.emit(InterpretersEvent::Failed(format!("Cannot select the Python interpreter: {}", e.message)))
                }
            })
            .ok();
        })
        .detach();
    }

    /// Adds an interpreter the user picked: a Python executable or a virtualenv folder.
    pub fn add(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::sdk::sdk_python_interpreter(&host, &w, path.clone()).await.map(|sdk| (path, sdk))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok((_, Some(sdk))) => {
                    if let Some(status) = &mut this.status
                        && !status.sdks.iter().any(|s| same(&s.path, &sdk.path))
                    {
                        status.sdks.push(sdk.clone());
                    }
                    this.select(sdk.path.to_path_buf(), cx);
                }
                Ok((path, None)) => cx.emit(InterpretersEvent::Failed(format!(
                    "{} is not a Python interpreter that can run.",
                    path.display()
                ))),
                Err(e) => cx.emit(InterpretersEvent::Failed(format!("Cannot add the interpreter: {}", e.message))),
            })
            .ok();
        })
        .detach();
    }
}

/// Whether the project has Python files, by the file index.
async fn has_python_files(host: &ide_host::Host, window: &str, root: &Path) -> bool {
    if host.remote_link().is_none() && MARKERS.iter().any(|m| root.join(m).is_file()) {
        return true;
    }
    for query in [".py", "requirements"] {
        if let Ok(found) = ops::nav::find_files(host, window, query.into(), 200).await
            && found.iter().any(|f| is_python_path(&f.path))
        {
            return true;
        }
    }
    false
}

/// A saved member configuration is listed as detected, with its own interpreter already in `command`: another
/// pass would replace that choice with the project's.
fn names_an_interpreter(config: &RunConfig) -> bool {
    config.detected && Path::new(&config.command).components().count() > 1
}

/// `config` ready to launch: a gutter test on the Default test runner, then the project interpreter in
/// place of a bare `python3` (and a detected pytest's), as the host applies it to the configurations it
/// lists. Other kinds are returned as they are.
pub async fn with_project_interpreter(
    host: &std::sync::Arc<ide_host::Host>,
    window: &str,
    config: RunConfig,
) -> RunConfig {
    if !ide_run::is_python_kind(&config.kind) || names_an_interpreter(&config) {
        return config;
    }
    let runner = crate::backend::effective_settings(host, window).languages.python.test_runner;
    let config = with_test_runner(config, &runner);
    match ops::run::run_apply_settings(host, window, vec![config.clone()]).await {
        Ok(mut applied) if applied.len() == 1 => applied.pop().unwrap_or(config),
        _ => config,
    }
}

/// The Interpreter choice that shows the Command field (`uv`, `poetry`, a relative path).
pub const CUSTOM_INTERPRETER: &str = "custom";

fn is_plain_python(command: &str) -> bool {
    matches!(command, "python" | "python3")
}

/// The Interpreter field's value: `""` (Project default), an interpreter's path, or
/// [`CUSTOM_INTERPRETER`]. The command is what runs; `interpreter` only records a choice the command
/// cannot tell, so configurations made before the field open with the choice their command means.
pub fn interpreter_choice(params: &crate::exec::runtypes::Params) -> String {
    let command = params.get("command").map_or("", |c| c.trim());
    let chosen = params.get("interpreter").map_or("", String::as_str);
    if chosen == CUSTOM_INTERPRETER || (!chosen.is_empty() && chosen == command) {
        return chosen.to_owned();
    }
    if command.is_empty() || is_plain_python(command) {
        return String::new();
    }
    if ide_core::host_path::is_absolute_anywhere(command) && ide_sdk::apply::is_python_command(command) {
        command.to_owned()
    } else {
        CUSTOM_INTERPRETER.to_owned()
    }
}

/// `params` after choosing `choice`: Project default runs a plain `python3`, which the host swaps for the
/// project interpreter at launch; an interpreter runs as itself.
pub fn choose_interpreter(choice: &str, params: &crate::exec::runtypes::Params) -> crate::exec::runtypes::Params {
    let mut out = params.clone();
    out.remove("interpreter");
    match choice {
        CUSTOM_INTERPRETER => {
            out.insert("interpreter".into(), CUSTOM_INTERPRETER.into());
        }
        "" => {
            out.insert("command".into(), "python3".into());
        }
        path => {
            out.insert("interpreter".into(), path.into());
            out.insert("command".into(), path.into());
        }
    }
    out
}

/// The Command field shows for the Custom command choice.
pub fn custom_command_visible(params: &crate::exec::runtypes::Params) -> bool {
    interpreter_choice(params) == CUSTOM_INTERPRETER
}

/// The detected interpreters (those removed from the list left out) as (path, label), and the chosen one
/// when detection misses it: by its name if it still runs, else marked as not found. None when the
/// project interpreter is a run target's: a local path would not run there.
pub async fn interpreter_options(
    host: &std::sync::Arc<ide_host::Host>,
    window: &str,
    chosen: &str,
) -> Vec<(String, String)> {
    let python = crate::backend::effective_settings(host, window).languages.python;
    if python.interpreter.trim().starts_with("target:") {
        return Vec::new();
    }
    let key = |p: &str| p.trim_end_matches('/').to_owned();
    let hidden: Vec<String> = python.hidden_interpreters.iter().map(|h| key(h)).collect();
    let sdks = ops::sdk::sdk_detect(host, window, SdkKind::Python).await.unwrap_or_default();
    let mut out: Vec<(String, String)> = Vec::new();
    for sdk in sdks {
        let path = sdk.path.to_path_buf().display().to_string();
        if hidden.contains(&key(&path)) || out.iter().any(|(p, _)| *p == path) {
            continue;
        }
        let label = if sdk.name.is_empty() { path.clone() } else { sdk.name.clone() };
        out.push((path, label));
    }
    if !chosen.is_empty() && chosen != CUSTOM_INTERPRETER && !out.iter().any(|(p, _)| p == chosen) {
        let found = ops::sdk::sdk_python_interpreter(host, window, PathBuf::from(chosen)).await.ok().flatten();
        let label = match found {
            Some(sdk) if !sdk.name.is_empty() => sdk.name,
            Some(_) => chosen.to_owned(),
            None => format!("{chosen} (not found)"),
        };
        out.push((chosen.to_owned(), label));
    }
    // Several interpreters share a name ("Python 3.12"); their paths tell them apart.
    let names: Vec<String> = out.iter().map(|(_, l)| l.clone()).collect();
    for (path, label) in &mut out {
        if names.iter().filter(|n| *n == label).count() > 1 {
            *label = format!("{label}  {}", home_relative(Path::new(path)));
        }
    }
    out
}

/// Applies the debugger settings to a debugpy launch: Just My Code (`skipLibraryCode`), attaching to
/// subprocesses and gevent. A Flask server runs without Werkzeug's in-browser debugger (it would catch
/// exceptions first) and, without subprocess attach, without its reloader (whose child process serves
/// the requests); uvicorn likewise drops `--reload`. java-debug takes the Stepping filters, js-debug
/// skips Node's internals and `node_modules` with Do not step into library code. Other adapters are
/// left alone.
pub fn apply_debugger_settings(launch: &mut LaunchConfig, settings: &DebuggerSettings) {
    match launch.adapter.as_str() {
        crate::lang::jvm::java::javadebug::JAVA_ADAPTER => {
            return crate::lang::jvm::java::javadebug::apply_step_filters(launch, &settings.stepping);
        }
        "js-debug" => return skip_library_files(launch, settings.skip_library_code),
        "netcoredbg" => {
            let extra = launch.extra_json.as_deref().and_then(|e| serde_json::from_str(e).ok());
            let mut extra: serde_json::Map<String, serde_json::Value> = extra.unwrap_or_default();
            extra.insert("justMyCode".into(), settings.skip_library_code.into());
            launch.extra_json = Some(serde_json::Value::Object(extra).to_string());
            return;
        }
        "debugpy" => {}
        _ => return,
    }
    let mut extra = match launch.extra_json.as_deref().map(serde_json::from_str::<serde_json::Value>) {
        Some(Ok(serde_json::Value::Object(map))) => map,
        _ => serde_json::Map::new(),
    };
    let attach = settings.python.attach_subprocess;
    extra.insert("justMyCode".into(), settings.skip_library_code.into());
    extra.insert("subProcess".into(), attach.into());
    if settings.python.gevent {
        extra.insert("gevent".into(), true.into());
    }
    if settings.python.show_return_values {
        extra.insert("showReturnValue".into(), true.into());
    }
    let module = extra.get("module").and_then(|m| m.as_str()).unwrap_or_default().to_owned();
    if module == "flask"
        && let Some(run) = launch.args.iter().position(|a| a == "run")
    {
        // Flask takes the last of `--debugger` / `--no-debugger` (`--reload` / `--no-reload`).
        let on = |a: &String| a == "--debugger" || (!attach && a == "--reload");
        let kept: Vec<String> = launch.args.drain(run + 1..).filter(|a| !on(a)).collect();
        launch.args.extend(kept);
        let off = ["--no-debugger"].into_iter().chain((!attach).then_some("--no-reload"));
        let missing: Vec<String> = off.filter(|a| !launch.args.iter().any(|x| x == a)).map(str::to_owned).collect();
        launch.args.splice(run + 1..run + 1, missing);
    } else if module == "uvicorn" && !attach {
        launch.args.retain(|a| a != "--reload");
    }
    launch.extra_json = Some(serde_json::Value::Object(extra).to_string());
}

/// js-debug's `skipFiles` with Node's internals and the installed packages, unless the launch names its own.
fn skip_library_files(launch: &mut LaunchConfig, skip: bool) {
    let mut extra = match launch.extra_json.as_deref().map(serde_json::from_str::<serde_json::Value>) {
        Some(Ok(serde_json::Value::Object(map))) => map,
        _ => serde_json::Map::new(),
    };
    if !skip || extra.contains_key("skipFiles") {
        return;
    }
    extra.insert("skipFiles".into(), serde_json::json!(["<node_internals>/**", "**/node_modules/**"]));
    launch.extra_json = Some(serde_json::Value::Object(extra).to_string());
}

/// The tool to offer when the host reports that the debuggee's interpreter has no debugpy
/// (`DEBUGPY_MISSING`): OpenIDEA's private copy, which works with every interpreter. The tool list
/// can call debugpy found when only the default interpreter has it (a venv still lacks it), so this
/// asks for anything short of the private copy being installed.
pub async fn missing_debugpy(host: &ide_host::Host, window: &str, error: &str) -> Option<ide_tools::ToolInfo> {
    if !error.starts_with(ide_dap::adapter::DEBUGPY_MISSING) {
        return None;
    }
    let list = ops::tools::tools_list(host, window, Some(vec![ide_dap::adapter::DEBUGPY_TOOL.into()])).await.ok()?;
    list.into_iter().find(|t| t.name == ide_dap::adapter::DEBUGPY_TOOL && t.status != ide_tools::ToolStatus::Installed)
}

#[cfg(test)]
mod tests {
    use super::results::pytest_config;
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_interpreter_choice_follows_the_command_and_a_choice_sets_it() {
        let params = |pairs: &[(&str, &str)]| -> crate::exec::runtypes::Params {
            pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
        };
        assert_eq!(interpreter_choice(&params(&[("command", "python3")])), "");
        assert_eq!(interpreter_choice(&params(&[])), "");
        let venv = if cfg!(windows) { r"C:\p\.venv\Scripts\python.exe" } else { "/p/.venv/bin/python3.12" };
        assert_eq!(interpreter_choice(&params(&[("command", venv)])), venv);
        assert_eq!(interpreter_choice(&params(&[("command", ".venv/bin/python")])), CUSTOM_INTERPRETER);
        assert_eq!(interpreter_choice(&params(&[("command", "uv")])), CUSTOM_INTERPRETER);
        assert_eq!(interpreter_choice(&params(&[("command", "/opt/py"), ("interpreter", "/opt/py")])), "/opt/py");
        assert_eq!(interpreter_choice(&params(&[("command", "python3"), ("interpreter", "custom")])), "custom");

        let chosen = choose_interpreter("/p/.venv/bin/python", &params(&[("command", "uv"), ("script", "a.py")]));
        assert_eq!(
            chosen,
            params(&[("command", "/p/.venv/bin/python"), ("interpreter", "/p/.venv/bin/python"), ("script", "a.py")])
        );
        let default = choose_interpreter("", &chosen);
        assert_eq!(default, params(&[("command", "python3"), ("script", "a.py")]));
        let custom = choose_interpreter(CUSTOM_INTERPRETER, &default);
        assert!(custom_command_visible(&custom) && !custom_command_visible(&default));
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_interpreter_path_is_an_interpreter_choice() {
        let params: crate::exec::runtypes::Params =
            [("command".to_owned(), r"C:\Python312\python.exe".to_owned())].into();
        assert_eq!(interpreter_choice(&params), r"C:\Python312\python.exe");
    }

    #[test]
    fn a_listed_configuration_keeps_its_interpreter_path() {
        let mut saved = pytest_config("/opt/b/bin/python", &["app.py"]);
        saved.detected = true;
        assert!(names_an_interpreter(&saved));
        saved.command = "python3".into();
        assert!(!names_an_interpreter(&saved));
    }

    #[tokio::test]
    async fn a_member_configuration_keeps_its_interpreter_after_applying_the_project_one() {
        let dir = tempfile::tempdir().unwrap();
        let host = std::sync::Arc::new(ide_host::Host::new(ide_host::HostConfig {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
            local_data_dir: dir.path().join("data"),
            languages: std::sync::Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Default::default(),
            sink_for: Box::new(|_| std::sync::Arc::new(ide_core::NullSink)),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        let mut saved = pytest_config("/opt/b/bin/python", &["app.py"]);
        saved.detected = true;
        assert_eq!(with_project_interpreter(&host, "w", saved.clone()).await, saved);
    }

    fn debugpy(module: Option<&str>, args: &[&str]) -> LaunchConfig {
        let extra = module.map_or(serde_json::json!({"justMyCode": true}), |m| serde_json::json!({"module": m}));
        LaunchConfig {
            name: "app".into(),
            adapter: "debugpy".into(),
            request: "launch".into(),
            program: None,
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: None,
            env: Default::default(),
            extra_json: Some(extra.to_string()),
        }
    }

    fn extra(l: &LaunchConfig) -> serde_json::Value {
        serde_json::from_str(l.extra_json.as_deref().unwrap()).unwrap()
    }

    #[test]
    fn debugger_settings_reach_a_debugpy_launch() {
        let mut settings = DebuggerSettings::default();
        let mut l = debugpy(None, &[]);
        apply_debugger_settings(&mut l, &settings);
        assert_eq!((extra(&l)["justMyCode"].clone(), extra(&l)["subProcess"].clone()), (true.into(), true.into()));
        assert!(extra(&l).get("gevent").is_none() && extra(&l).get("showReturnValue").is_none());

        settings.skip_library_code = false;
        settings.python.attach_subprocess = false;
        settings.python.gevent = true;
        settings.python.show_return_values = true;
        let mut l = debugpy(None, &[]);
        apply_debugger_settings(&mut l, &settings);
        let e = extra(&l);
        assert_eq!(
            (e["justMyCode"].clone(), e["subProcess"].clone(), e["gevent"].clone()),
            (false.into(), false.into(), true.into())
        );

        assert_eq!(e["showReturnValue"], true);

        let mut flask = debugpy(Some("flask"), &["--app", "app", "run", "--port", "5001"]);
        apply_debugger_settings(&mut flask, &settings);
        assert_eq!(flask.args, ["--app", "app", "run", "--no-debugger", "--no-reload", "--port", "5001"]);
        let mut uvicorn = debugpy(Some("uvicorn"), &["main:app", "--reload"]);
        apply_debugger_settings(&mut uvicorn, &settings);
        assert_eq!(uvicorn.args, ["main:app"]);

        let mut flask = debugpy(Some("flask"), &["run", "--reload", "--debugger", "--port", "5001"]);
        apply_debugger_settings(&mut flask, &settings);
        assert_eq!(flask.args, ["run", "--no-debugger", "--no-reload", "--port", "5001"], "the IDE's choice wins");

        settings.python.attach_subprocess = true;
        let mut flask = debugpy(Some("flask"), &["run", "--reload", "--debugger"]);
        apply_debugger_settings(&mut flask, &settings);
        assert_eq!(flask.args, ["run", "--no-debugger", "--reload"]);
        let mut flask = debugpy(Some("flask"), &["run", "--no-debugger"]);
        apply_debugger_settings(&mut flask, &settings);
        assert_eq!(flask.args, ["run", "--no-debugger"], "the reloader stays and no flag is doubled");
        let mut uvicorn = debugpy(Some("uvicorn"), &["main:app", "--reload"]);
        apply_debugger_settings(&mut uvicorn, &settings);
        assert_eq!(uvicorn.args, ["main:app", "--reload"]);

        let mut other = LaunchConfig { adapter: "delve".into(), extra_json: None, ..debugpy(None, &[]) };
        apply_debugger_settings(&mut other, &settings);
        assert_eq!(other.extra_json, None);
    }

    fn sdk(path: &str, name: &str, source: &str) -> Sdk {
        Sdk {
            path: PathBuf::from(path).into(),
            name: name.into(),
            version: None,
            source: source.into(),
            home: None,
            extra: None,
        }
    }

    #[test]
    fn python_paths_and_markers() {
        for p in ["a/b.py", "x.pyi", "w.pyw", "pyproject.toml", "requirements-dev.txt", "sub/uv.lock"] {
            assert!(is_python_path(Path::new(p)), "{p}");
        }
        for p in ["a.rs", "requirements.md", "notes.txt", "pyproject.toml.bak"] {
            assert!(!is_python_path(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn the_label_names_the_effective_interpreter_or_says_why_there_is_none() {
        let mut s = Status {
            root: "/p".into(),
            visible: true,
            python: Some("/p/.venv/bin/python".into()),
            sdks: vec![
                sdk("/p/.venv/bin/python", "Python 3.12 (.venv)", "venv"),
                sdk("/usr/bin/python3", "Python 3.12", "system"),
            ],
            ..Default::default()
        };
        assert_eq!(s.label(&[]), "Python 3.12 (.venv)");
        assert!(!s.warns());
        s.python = None;
        assert_eq!(s.label(&[]), "No interpreter");
        assert!(s.warns());
        let banner = |s: &Status, path: &str| missing_interpreter(s, Path::new("/p"), Path::new(path));
        assert_eq!(banner(&s, "/p/src/a.py"), Some("No Python interpreter configured for the project"));
        assert_eq!((banner(&s, "/p/README.md"), banner(&s, "/q/a.py")), (None, None));
        s.configured = "/gone/bin/python".into();
        s.missing = true;
        assert!(s.invalid());
        assert_eq!(s.label(&[]), "Invalid interpreter");
        assert_eq!(banner(&s, "/p/a.pyi"), Some("Invalid Python interpreter selected for the project"));
        s.configured = "target:web".into();
        assert!(!s.invalid() && !s.warns() && banner(&s, "/p/a.py").is_none());
        assert_eq!(s.label(&[]), "Python (web)");
        assert!(!Status { visible: false, ..Default::default() }.shown());
        assert!(Status { configured: "x".into(), ..Default::default() }.shown());
    }

    #[cfg(unix)]
    #[test]
    fn a_virtualenv_is_not_the_interpreter_it_links_to() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base/bin/python3");
        let venv = dir.path().join("venv/bin/python");
        std::fs::create_dir_all(base.parent().unwrap()).unwrap();
        std::fs::create_dir_all(venv.parent().unwrap()).unwrap();
        std::fs::write(&base, "").unwrap();
        std::fs::write(dir.path().join("venv/pyvenv.cfg"), "").unwrap();
        std::os::unix::fs::symlink(&base, &venv).unwrap();
        let s = Status {
            visible: true,
            python: Some(venv.clone()),
            sdks: vec![
                sdk(base.to_str().unwrap(), "Python 3.12", "system"),
                sdk(venv.to_str().unwrap(), "Python 3.12 (venv)", "venv"),
            ],
            ..Default::default()
        };
        assert_eq!(s.choices(&[]).len(), 2);
        assert_eq!(s.choices(&[base.to_string_lossy().into_owned()]).len(), 1);
        let choices = s.choices(&[]);
        assert!(s.is_current(&choices[1]) && !s.is_current(&choices[0]));
    }

    #[test]
    fn choices_are_unique_without_hidden_ones_and_keep_an_undetected_current_one() {
        let s = Status {
            root: "/p".into(),
            visible: true,
            python: Some("/opt/py/bin/python".into()),
            sdks: vec![
                sdk("/usr/bin/python3", "Python 3.12", "system"),
                sdk("/usr/bin/python3", "Python 3.12", "system"),
                sdk("/usr/local/bin/python3", "Python 3.12", "system"),
                sdk("/usr/bin/python3.11", "Python 3.11", "system"),
            ],
            ..Default::default()
        };
        let choices = s.choices(&["/usr/bin/python3.11".into()]);
        let paths: Vec<_> = choices.iter().map(|c| c.path.to_string_lossy().into_owned()).collect();
        assert_eq!(paths, ["/usr/bin/python3", "/usr/local/bin/python3", "/opt/py/bin/python"]);
        assert!(choices[0].detail.is_some() && choices[1].detail.is_some(), "equal names show their paths");
        assert!(choices[2].detail.is_none());
        assert!(s.is_current(&choices[2]));
        assert_eq!(s.label(&[]), "/opt/py/bin/python");
    }

    #[test]
    fn a_project_interpreter_is_stored_relative_to_the_project() {
        assert_eq!(setting_value(Path::new("/p"), Path::new("/p/.venv/bin/python")), ".venv/bin/python");
        assert_eq!(setting_value(Path::new("/p"), Path::new("/usr/bin/python3")), "/usr/bin/python3");
    }
}
