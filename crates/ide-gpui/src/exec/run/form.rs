//! The form of a run configuration in the Edit Configurations dialog.

use super::*;

pub(super) const KINDS: [&str; 21 + cfg!(target_os = "macos") as usize] = [
    #[cfg(target_os = "macos")]
    "xcode",
    "flutter",
    "shell",
    "program",
    "cargo",
    "npm",
    "node",
    "node-attach",
    "python",
    "pytest",
    "go",
    "application",
    "jar-application",
    "gradle",
    "maven",
    "junit",
    "ruby",
    "rake",
    "rspec",
    "remote-debug",
    "core-dump",
    "compound",
];

/// Debug adapters with a launch template (web: `ADAPTERS` of `ConfigForm.tsx`).
const ADAPTERS: [(&str, &str); 13] = [
    ("dart", "Dart / Flutter"),
    ("netcoredbg", "netcoredbg (.NET)"),
    ("java-debug", "java-debug (Java)"),
    ("kotlin-debug-adapter", "kotlin-lsp or kotlin-debug-adapter (Kotlin)"),
    ("debugpy", "debugpy (Python)"),
    ("js-debug", "js-debug (Node.js / TypeScript)"),
    ("delve", "Delve (Go)"),
    ("codelldb", "CodeLLDB (Rust, C, C++)"),
    ("lldb-dap", "lldb-dap (C, C++, Swift)"),
    ("gdb", "GDB (C, C++)"),
    ("php-debug", "php-debug (PHP)"),
    ("rdbg", "rdbg (Ruby)"),
    ("bun-dap", "bun-dap (Bun)"),
];

#[derive(Clone)]
pub struct Adapter(pub(super) String, pub(super) SharedString);

impl SelectItem for Adapter {
    type Value = String;

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn value(&self) -> &String {
        &self.0
    }
}

/// Whether the form lists `adapter` by itself; the others come from the language definitions.
pub(crate) fn has_template(adapter: &str) -> bool {
    ADAPTERS.iter().any(|(id, _)| *id == adapter)
}

/// The adapters of the form: the ones with a template, then those the language definitions (a plugin's too) name.
pub(super) fn adapter_items(current: &str, languages: &[ide_language::LanguageConfig]) -> Vec<Adapter> {
    let mut items = vec![Adapter(String::new(), "None".into())];
    items.extend(ADAPTERS.iter().map(|(id, label)| Adapter((*id).into(), (*label).into())));
    for language in languages {
        let Some(id) = language.debugger.as_ref().map(|d| d.adapter.trim()).filter(|id| !id.is_empty()) else {
            continue;
        };
        if !items.iter().any(|a| a.0 == id) {
            items.push(Adapter(id.into(), format!("{id} ({})", language.name).into()));
        }
    }
    if !items.iter().any(|a| a.0 == current) {
        items.push(Adapter(current.into(), format!("{current} (no launch template)").into()));
    }
    items
}
const LAUNCH_KINDS: [&str; 6] = ["build", "run", "command", "tool", "maven", "gradle"];

/// The fields of the configuration dialog that have a Browse button.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Browse {
    Cwd,
    EnvFiles,
    Stdin,
}

/// The checkboxes of the configuration dialog beyond the three always shown (the web's "Modify options").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flag {
    ShowOnStdout,
    ShowOnStderr,
    OpenToolWindow,
    FocusToolWindow,
    IsTest,
    Watch,
    StoreAsProjectFile,
}

const FLAGS: [(Flag, &str, &str); 7] = [
    (Flag::ShowOnStdout, "cfg-stdout", "Show console when a message is printed to stdout"),
    (Flag::ShowOnStderr, "cfg-stderr", "Show console when a message is printed to stderr"),
    (Flag::OpenToolWindow, "cfg-open-tool", "Open run/debug tool window when started"),
    (Flag::FocusToolWindow, "cfg-focus-tool", "Focus run/debug tool window when started"),
    (Flag::IsTest, "cfg-is-test", "Show results in the test runner"),
    (Flag::Watch, "cfg-watch", "Watch for changes"),
    (Flag::StoreAsProjectFile, "cfg-shared", "Store as project file"),
];

pub struct ConfigForm {
    pub(super) base: Option<RunConfig>,
    pub(super) kind: String,
    templates: Vec<RunConfig>,
    pub(super) all: Vec<RunConfig>,
    pub name: Entity<InputState>,
    pub command: Entity<InputState>,
    pub args: Entity<InputState>,
    pub cwd: Entity<InputState>,
    pub env: Entity<InputState>,
    pub env_files: Entity<InputState>,
    pub stdin_file: Entity<InputState>,
    pub output_file: Entity<InputState>,
    members: Vec<String>,
    pub adapter: Entity<SelectState<Vec<Adapter>>>,
    pub(super) params: Params,
    pub texts: BTreeMap<&'static str, Entity<InputState>>,
    areas: BTreeMap<&'static str, Entity<TextareaState>>,
    env_base: BTreeMap<String, String>,
    args_base: Vec<String>,
    pub(super) template: bool,
    pub env_editor: Option<Entity<EnvEditor>>,
    pub(super) backend: Backend,
    pub stop_command: Entity<InputState>,
    pub on: target::RunOn,
    pub launch_target: Entity<InputState>,
    typed: bool,
    launch_kind: &'static str,
    root: Option<PathBuf>,
    before_launch: Vec<ide_run::BeforeLaunchTask>,
    allow_parallel: bool,
    emulate_terminal: bool,
    include_system_env: bool,
    show_on_stdout: bool,
    show_on_stderr: bool,
    open_tool_window: Option<bool>,
    focus_tool_window: bool,
    is_test: bool,
    watch: bool,
    local: bool,
    /// The Interpreter field's choices of a Python configuration: (path, label).
    pub interpreters: Vec<(String, String)>,
    interpreters_load: Option<Task<()>>,
    /// The profiles of the project's `.config/nextest.toml`, for a Cargo configuration.
    nextest_profiles: Vec<String>,
    pub main_classes: mainclass::MainClasses,
}

impl ConfigForm {
    pub(super) fn new(
        base: Option<RunConfig>,
        templates: Vec<RunConfig>,
        all: Vec<RunConfig>,
        backend: Backend,
        template: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = |value: String, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
        };
        let b = base.as_ref();
        let name = text(b.map(|c| c.name.clone()).unwrap_or_default(), "Name", window, cx);
        let command = text(b.map(|c| c.command.clone()).unwrap_or_default(), "Command", window, cx);
        let args = text(b.map(|c| join_args(&c.args)).unwrap_or_default(), "Arguments, quotes allowed", window, cx);
        let cwd = text(
            b.and_then(|c| c.cwd.clone()).map(|p| p.0.display().to_string()).unwrap_or_default(),
            "Working directory (project root when empty)",
            window,
            cx,
        );
        let env = text(
            b.map(|c| format_env(&c.env)).unwrap_or_default(),
            "Environment: KEY=VALUE, quotes allowed",
            window,
            cx,
        );
        let x = b.map(|c| &c.extras);
        let env_files = text(
            x.map(|x| x.env_files.join(";")).unwrap_or_default(),
            "Paths to .env, .yaml or .json files, separated by ;",
            window,
            cx,
        );
        let stdin_file =
            text(x.and_then(|x| x.stdin_file.clone()).unwrap_or_default(), "File to redirect input from", window, cx);
        let output_file = text(
            x.and_then(|x| x.output_file.clone()).unwrap_or_default(),
            "File to save console output to",
            window,
            cx,
        );
        let current_adapter = b.and_then(|c| c.debug_adapter.clone()).unwrap_or_default();
        let items = adapter_items(&current_adapter, &backend.host.languages.all());
        let at = items.iter().position(|a| a.0 == current_adapter).map(IndexPath::new);
        let adapter = cx.new(|cx| SelectState::new(items, at, window, cx));
        let stop_command = text(
            x.and_then(|x| x.stop_command.clone()).unwrap_or_default(),
            "Shell command run on Stop, e.g. docker stop app",
            window,
            cx,
        );
        let launch_target = text(String::new(), "Target of the new step", window, cx);
        let on = target::RunOn::new(b, &backend, window, cx);
        name.update(cx, |s, cx| s.focus(window, cx));
        let kind = b.map_or_else(|| "shell".to_owned(), |c| c.kind.clone());
        let ty = runtypes::type_for(&kind);
        let typed = match (&base, ty) {
            (Some(c), Some(ty)) => ty.form_params(c),
            (None, Some(ty)) => Some(ty.new_params()),
            _ => None,
        };
        let mut form = Self {
            all,
            backend,
            template,
            env_editor: None,
            params: Params::new(),
            texts: BTreeMap::new(),
            areas: BTreeMap::new(),
            env_base: b.map(|c| c.env.clone()).unwrap_or_default(),
            args_base: b.map(|c| c.args.clone()).unwrap_or_default(),
            typed: false,
            kind,
            before_launch: x.map(|x| x.before_launch.clone()).unwrap_or_default(),
            allow_parallel: b.is_some_and(|c| c.allow_parallel),
            emulate_terminal: x.is_some_and(|x| x.emulate_terminal),
            include_system_env: x.is_none_or(|x| x.include_system_env),
            show_on_stdout: x.is_some_and(|x| x.show_on_stdout),
            show_on_stderr: x.is_some_and(|x| x.show_on_stderr),
            open_tool_window: x.and_then(|x| x.open_tool_window),
            focus_tool_window: x.is_some_and(|x| x.focus_tool_window),
            is_test: b.is_some_and(|c| c.is_test),
            watch: x.is_some_and(|x| x.watch),
            local: x.is_some_and(|x| x.local),
            interpreters: Vec::new(),
            interpreters_load: None,
            nextest_profiles: Vec::new(),
            main_classes: Default::default(),
            root: None,
            launch_kind: LAUNCH_KINDS[0],
            members: x.map(|x| x.compound.clone()).unwrap_or_default(),
            base,
            templates,
            name,
            command,
            args,
            cwd,
            env,
            env_files,
            stdin_file,
            output_file,
            adapter,
            stop_command,
            on,
            launch_target,
        };
        form.load_params(typed, window, cx);
        form
    }

    pub fn flag(&self, flag: Flag) -> bool {
        match flag {
            Flag::ShowOnStdout => self.show_on_stdout,
            Flag::ShowOnStderr => self.show_on_stderr,
            Flag::OpenToolWindow => self.open_tool_window.unwrap_or(true),
            Flag::FocusToolWindow => self.focus_tool_window,
            Flag::IsTest => self.is_test,
            Flag::Watch => self.watch,
            Flag::StoreAsProjectFile => !self.local,
        }
    }

    pub fn toggle(&mut self, flag: Flag, cx: &mut Context<Self>) {
        let on = !self.flag(flag);
        match flag {
            Flag::ShowOnStdout => self.show_on_stdout = on,
            Flag::ShowOnStderr => self.show_on_stderr = on,
            Flag::OpenToolWindow => self.open_tool_window = Some(on),
            Flag::FocusToolWindow => self.focus_tool_window = on,
            Flag::IsTest => {
                self.is_test = on;
                self.emulate_terminal &= !on;
                self.watch &= on;
            }
            Flag::Watch => self.watch = on,
            Flag::StoreAsProjectFile => self.local = !on,
        }
        cx.notify();
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn before_launch(&self) -> &[ide_run::BeforeLaunchTask] {
        &self.before_launch
    }

    /// Picks the configuration type of a new configuration; a stored template of that type fills the fields in.
    /// A file or folder chosen with a Browse button, written project relative when it lies inside the project.
    pub fn picked(&mut self, field: Browse, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let shown = match self.root.as_deref().and_then(|r| path.strip_prefix(r).ok()) {
            Some(rel) if rel.as_os_str().is_empty() => String::new(),
            Some(rel) => rel.display().to_string(),
            None => path.display().to_string(),
        };
        let (state, append) = match field {
            Browse::Cwd => (&self.cwd, false),
            Browse::EnvFiles => (&self.env_files, true),
            Browse::Stdin => (&self.stdin_file, false),
        };
        let current = state.read(cx).value().to_string();
        let value = if append && !current.trim().is_empty() { format!("{current};{shown}") } else { shown };
        state.update(cx, |s, cx| s.set_value(value, window, cx));
    }

    fn browse(&mut self, field: Browse, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: field != Browse::Cwd,
            directories: field == Browse::Cwd,
            multiple: field == Browse::EnvFiles,
            prompt: Some("Select".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                this.update_in(cx, |this, window, cx| {
                    paths.iter().for_each(|p| this.picked(field, p, window, cx));
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn set_kind(&mut self, kind: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind.to_owned();
        let languages = self.backend.host.languages.all();
        // CodeLLDB evaluates Rust; it is installed on the first Debug when missing.
        if kind == "cargo" && self.adapter.read(cx).selected_value().is_none_or(|a| a.is_empty()) {
            self.adapter.update(cx, |s, cx| {
                s.set_items(adapter_items("codelldb", &languages), window, cx);
                s.set_selected_value(&"codelldb".to_owned(), window, cx)
            });
        }
        let stored = self.templates.iter().find(|t| t.kind == kind).cloned();
        match stored {
            Some(t) => self.fill(&t, window, cx),
            None if self.template => {
                let blank = self.blank_config();
                self.fill(&blank, window, cx)
            }
            None => {
                // Ruby configurations debug with rdbg, as the detected ones do.
                if matches!(kind, "ruby" | "rake" | "rspec") {
                    self.adapter.update(cx, |s, cx| {
                        s.set_items(adapter_items("rdbg", &languages), window, cx);
                        s.set_selected_value(&"rdbg".to_owned(), window, cx)
                    });
                }
                // `dotnet run` builds by itself; the debugger starts what this step built.
                if kind == "dotnet" {
                    self.adapter.update(cx, |s, cx| {
                        s.set_items(adapter_items("netcoredbg", &languages), window, cx);
                        s.set_selected_value(&"netcoredbg".to_owned(), window, cx)
                    });
                    if self.before_launch.is_empty() {
                        self.before_launch
                            .push(ide_run::BeforeLaunchTask { kind: "dotnetBuild".into(), ..Default::default() });
                    }
                }
                // An RSpec run is a test run: its results fill the test tree, as a detected one's do.
                if kind == "rspec" {
                    self.is_test = true;
                    self.emulate_terminal = false;
                }
                self.load_params(runtypes::type_for(kind).map(|ty| ty.new_params()), window, cx)
            }
        }
        cx.notify();
    }

    fn blank_config(&self) -> RunConfig {
        RunConfig {
            id: format!("template:{}", self.kind),
            name: String::new(),
            kind: self.kind.clone(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    /// Puts what a stored template (or a blank one) holds into the fields; the name stays.
    fn fill(&mut self, t: &RunConfig, window: &mut Window, cx: &mut Context<Self>) {
        let set = |state: &Entity<InputState>, text: String, window: &mut Window, cx: &mut Context<Self>| {
            state.update(cx, |s, cx| s.set_value(text, window, cx))
        };
        let x = &t.extras;
        set(&self.command, t.command.clone(), window, cx);
        set(&self.args, join_args(&t.args), window, cx);
        self.args_base = t.args.clone();
        self.env_base = t.env.clone();
        set(&self.cwd, t.cwd.as_ref().map(|p| p.0.display().to_string()).unwrap_or_default(), window, cx);
        set(&self.env, format_env(&t.env), window, cx);
        set(&self.env_files, x.env_files.join(";"), window, cx);
        set(&self.stdin_file, x.stdin_file.clone().unwrap_or_default(), window, cx);
        set(&self.output_file, x.output_file.clone().unwrap_or_default(), window, cx);
        set(&self.stop_command, x.stop_command.clone().unwrap_or_default(), window, cx);
        self.on.load(t, window, cx);
        self.before_launch = x.before_launch.clone();
        self.allow_parallel = t.allow_parallel;
        self.emulate_terminal = x.emulate_terminal;
        self.include_system_env = x.include_system_env;
        self.show_on_stdout = x.show_on_stdout;
        self.show_on_stderr = x.show_on_stderr;
        self.open_tool_window = x.open_tool_window;
        self.focus_tool_window = x.focus_tool_window;
        self.is_test = t.is_test;
        let adapter = t.debug_adapter.clone().unwrap_or_default();
        let languages = self.backend.host.languages.all();
        self.adapter.update(cx, |s, cx| {
            s.set_items(adapter_items(&adapter, &languages), window, cx);
            s.set_selected_value(&adapter, window, cx)
        });
        let ty = runtypes::type_for(&self.kind);
        let params = ty.and_then(|ty| {
            ty.form_params(t).or_else(|| (t.command.is_empty() && t.args.is_empty()).then(|| ty.new_params()))
        });
        self.load_params(params, window, cx);
    }

    /// The type's own fields start from `params`; `None` leaves the command and arguments fields.
    fn load_params(&mut self, params: Option<Params>, window: &mut Window, cx: &mut Context<Self>) {
        self.texts.clear();
        self.areas.clear();
        self.typed = params.is_some();
        self.params = params.unwrap_or_default();
        let Some(ty) = runtypes::type_for(&self.kind).filter(|_| self.typed) else { return };
        if ty.fields.iter().any(|f| f.control == Control::Interpreter) {
            self.load_interpreters(cx);
        }
        if ty.fields.iter().any(|f| f.control == Control::NodeInterpreter) {
            self.load_node_interpreters(cx);
        }
        self.detect_package_manager();
        let shown = |c: Control| {
            matches!(c, Control::Text | Control::Area | Control::NodeInterpreter | Control::NextestProfile)
        };
        self.read_nextest_profiles();
        for field in ty.fields.iter().filter(|f| shown(f.control)) {
            let value = self.params.get(field.key).cloned().unwrap_or_default();
            if field.control == Control::Area {
                let area = cx.new(|cx| TextareaState::new(window, cx).placeholder(field.label).default_value(value));
                self.areas.insert(field.key, area);
            } else {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(field.label).default_value(value));
                self.texts.insert(field.key, input);
            }
        }
        if self.kind == "application" {
            self.offer_main_classes(window, cx);
        }
    }

    /// The type's params as the fields show them now; keys the form has no field for are kept.
    pub fn current_params(&self, cx: &App) -> Params {
        let mut params = self.params.clone();
        let shown = self
            .texts
            .iter()
            .map(|(k, input)| (*k, input.read(cx).value().to_string()))
            .chain(self.areas.iter().map(|(k, area)| (*k, area.read(cx).value().to_string())));
        for (key, value) in shown {
            // A one-line field shows its text without line breaks and tabs; untouched, it keeps the stored one.
            if self.params.get(key).is_some_and(|old| one_line(old) == value) {
                continue;
            }
            if value.is_empty() {
                params.remove(key);
            } else {
                params.insert(key.to_owned(), value);
            }
        }
        params
    }

    pub fn is_typed(&self) -> bool {
        self.typed
    }

    pub fn param(&self, key: &str, cx: &App) -> String {
        self.current_params(cx).get(key).cloned().unwrap_or_default()
    }

    fn load_interpreters(&mut self, cx: &mut Context<Self>) {
        let chosen = crate::lang::py::python::interpreter_choice(&self.params);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            Ok(crate::lang::py::python::interpreter_options(&host, &w, &chosen).await)
        });
        self.interpreters_load = Some(cx.spawn(async move |this, cx| {
            let options = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.interpreters = options;
                this.interpreters_load = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// The project's folder, from which some fields get what they offer.
    pub(super) fn set_root(&mut self, root: Option<PathBuf>) {
        self.root = root;
        // A template names a package manager only when it is chosen.
        if !self.template {
            self.detect_package_manager();
        }
        self.read_nextest_profiles();
    }

    fn read_nextest_profiles(&mut self) {
        let root = self.root.as_deref().filter(|_| self.kind == "cargo");
        self.nextest_profiles = root.map(runtypes::nextest_profiles).unwrap_or_default();
    }

    /// An npm configuration without a package manager shows the one of its package folder.
    fn detect_package_manager(&mut self) {
        if self.kind != "npm" || !self.typed || self.params.contains_key("packageManager") {
            return;
        }
        let Some(root) = &self.root else { return };
        let dir = root.join(self.params.get("packageDir").map_or("", |d| d.trim()));
        self.params.insert("packageManager".into(), ide_core::project_roots::package_manager(&dir).into());
    }

    fn load_node_interpreters(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            Ok(crate::lang::web::npm::node::interpreter_options(&host, &w).await)
        });
        self.interpreters_load = Some(cx.spawn(async move |this, cx| {
            let options = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.interpreters = options;
                this.interpreters_load = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// The Interpreter field's choice: `""` (Project default), an interpreter's path, or Custom command.
    pub fn interpreter(&self, cx: &App) -> String {
        crate::lang::py::python::interpreter_choice(&self.current_params(cx))
    }

    pub fn loading_interpreters(&self) -> bool {
        self.interpreters_load.is_some()
    }

    pub fn choose_interpreter(&mut self, choice: &str, window: &mut Window, cx: &mut Context<Self>) {
        let params = crate::lang::py::python::choose_interpreter(choice, &self.current_params(cx));
        let chosen = params.get("interpreter").cloned().unwrap_or_default();
        self.set_param("interpreter", &chosen, window, cx);
        self.set_param("command", params.get("command").map_or("", String::as_str), window, cx);
    }

    pub fn set_param(&mut self, key: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.texts.get(key) {
            input.update(cx, |s, cx| s.set_value(value.to_owned(), window, cx));
        } else if let Some(area) = self.areas.get(key) {
            area.update(cx, |s, cx| s.set_value(value.to_owned(), window, cx));
        } else if value.is_empty() {
            self.params.remove(key);
        } else {
            self.params.insert(key.to_owned(), value.to_owned());
        }
        cx.notify();
    }

    pub fn open_env(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let env = self.env_value(cx);
        let (include, backend) = (self.include_system_env, self.backend.clone());
        let editor = cx.new(|cx| EnvEditor::new(&env, include, &backend, window, cx));
        self.env_editor = Some(editor.clone());
        let form = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (ok_editor, ok_form) = (editor.clone(), form.clone());
            dialog.title(crate::app::locale::text("Environment Variables")).child(editor.clone()).footer(
                DialogFooter::new()
                    .child(
                        Button::new("env-cancel")
                            .label(crate::app::locale::text("Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(Button::new("env-ok").primary().label(crate::app::locale::text("OK")).on_click(
                        move |_, window, cx| {
                            let include = ok_editor.read(cx).include;
                            if let Ok(env) = ok_editor.read(cx).env(cx) {
                                ok_form.update(cx, |f, cx| f.apply_env(&env, include, window, cx));
                                window.close_dialog(cx);
                            }
                        },
                    )),
            )
        });
    }

    pub fn apply_env(
        &mut self,
        env: &BTreeMap<String, String>,
        include: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.env.update(cx, |s, cx| s.set_value(format_env(env), window, cx));
        self.env_base = env.clone();
        self.include_system_env = include;
        cx.notify();
    }

    pub fn add_step(&mut self, cx: &mut Context<Self>) {
        let target = self.launch_target.read(cx).value().trim().to_owned();
        if target.is_empty() && self.launch_kind != "build" {
            return;
        }
        self.before_launch.push(ide_run::BeforeLaunchTask {
            kind: self.launch_kind.to_owned(),
            target,
            project_dir: None,
        });
        cx.notify();
    }

    pub fn remove_step(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.before_launch.len() {
            self.before_launch.remove(index);
            cx.notify();
        }
    }

    pub fn is_complete(&self, cx: &App) -> bool {
        self.errors(cx).is_empty()
    }

    /// The messages of `validateConfig` (`features/run/configs.ts`), by the field they belong to.
    pub fn errors(&self, cx: &App) -> BTreeMap<&'static str, String> {
        let config = self.config(cx);
        let mut errors = BTreeMap::new();
        if self.template {
            return errors;
        }
        let same = |c: &&RunConfig| c.id != config.id && c.name.trim() == config.name.trim();
        if config.name.trim().is_empty() {
            errors.insert("name", "Name is required".to_owned());
        } else if self.all.iter().any(|c| same(&c)) {
            errors.insert("name", "Another configuration has this name".to_owned());
        }
        if config.kind == "compound" {
            let members = &config.extras.compound;
            if members.is_empty() {
                errors.insert("compound", "Add at least one configuration".to_owned());
            } else if members.contains(&config.id) {
                errors.insert("compound", "A compound configuration can't include itself".to_owned());
            } else if members.iter().any(|m| !self.all.iter().any(|c| &c.id == m)) {
                errors.insert("compound", "Some configurations no longer exist".to_owned());
            }
        } else if let (true, Some(ty)) = (self.typed, runtypes::type_for(&config.kind)) {
            for field in ty.missing(&config.extras.params) {
                errors.insert(field.key, format!("{} is required", field.label));
            }
            if config.kind == "cargo" {
                for (key, error) in runtypes::cargo_errors(&config.extras.params) {
                    errors.insert(key, crate::app::locale::text(error).to_string());
                }
            }
            if config.kind == "android" {
                for (key, error) in runtypes::android_errors(&config.extras.params) {
                    errors.entry(key).or_insert_with(|| error.to_owned());
                }
            }
        } else if config.command.trim().is_empty() {
            errors.insert("command", "Command is required".to_owned());
        }
        for t in &config.extras.before_launch {
            let missing = !self.all.iter().any(|c| c.id == t.target) || t.target == config.id;
            if t.kind == "run" || (t.kind == "build" && !t.target.is_empty()) {
                if missing {
                    errors.insert(
                        "beforeLaunch",
                        "A before launch task runs a missing configuration or this one".to_owned(),
                    );
                }
            } else if !matches!(t.kind.as_str(), "build" | "buildArtifacts" | "dotnetBuild")
                && t.target.trim().is_empty()
            {
                errors.insert("beforeLaunch", "A before launch task is incomplete".to_owned());
            }
        }
        errors
    }

    /// Labels of the command and arguments fields, and whether the type uses a working directory and environment.
    pub(super) fn labels(kind: &str) -> (&'static str, &'static str) {
        match kind {
            "program" => ("Executable", "Program arguments"),
            "shell" => ("Script or command", "Arguments"),
            "npm" => ("Package manager", "Command and arguments"),
            "python" => ("Interpreter", "Script and arguments"),
            "cargo" => ("Cargo", "Arguments"),
            _ => ("Command", "Arguments"),
        }
    }

    /// The environment the field shows; untouched, the stored one with its line breaks.
    fn env_value(&self, cx: &App) -> BTreeMap<String, String> {
        match self.env.read(cx).value().to_string() {
            shown if shown == one_line(&format_env(&self.env_base)) => self.env_base.clone(),
            shown => parse_env(&shown),
        }
    }

    /// The configuration the fields describe; everything the form does not show stays as it was.
    pub fn config(&self, cx: &App) -> RunConfig {
        let value = |s: &Entity<InputState>| s.read(cx).value().to_string();
        let optional = |s: &Entity<InputState>| Some(value(s).trim().to_owned()).filter(|t| !t.is_empty());
        let env = self.env_value(cx);
        let cwd = optional(&self.cwd).map(Into::into);
        let args = match value(&self.args) {
            shown if shown == one_line(&join_args(&self.args_base)) => self.args_base.clone(),
            shown => split_args(&shown),
        };
        let (name, command) = (value(&self.name).trim().to_owned(), value(&self.command).trim().to_owned());
        let blank = RunConfig {
            id: format!(
                "user:{:x}",
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
            ),
            name: String::new(),
            kind: self.kind.clone(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let mut config = RunConfig {
            name,
            command,
            args,
            cwd,
            env,
            allow_parallel: self.allow_parallel,
            ..self.base.clone().unwrap_or(blank)
        };
        config.kind = self.kind.clone();
        let x = &mut config.extras;
        x.env_files =
            value(&self.env_files).split(';').map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned).collect();
        x.stdin_file = optional(&self.stdin_file);
        x.output_file = optional(&self.output_file);
        x.compound = self.members.clone();
        x.before_launch = self.before_launch.clone();
        x.emulate_terminal = self.emulate_terminal;
        x.include_system_env = self.include_system_env;
        x.show_on_stdout = self.show_on_stdout;
        x.show_on_stderr = self.show_on_stderr;
        x.open_tool_window = self.open_tool_window;
        x.focus_tool_window = self.focus_tool_window;
        x.watch = self.watch;
        x.local = self.local;
        x.stop_command = optional(&self.stop_command);
        self.on.write(&mut config, cx);
        config.is_test = self.is_test;
        config.debug_adapter = self.adapter.read(cx).selected_value().cloned().filter(|a| !a.is_empty());
        match runtypes::type_for(&config.kind).filter(|_| self.typed) {
            Some(ty) => ty.apply(config, self.current_params(cx)),
            None => config,
        }
    }
}

impl Render for ConfigForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let muted = cx.theme().muted_foreground;
        let errors = self.errors(cx);
        let danger = cx.theme().danger;
        let browse_row = |label: &'static str, state: &Entity<InputState>, field: Browse, cx: &mut Context<Self>| {
            let id = format!("cfg-browse-{field:?}");
            let tip =
                if field == Browse::EnvFiles { "Browse\u{2026} (.env, .yaml or .json)" } else { "Browse\u{2026}" };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(130.)).flex_none().text_color(muted).child(crate::app::locale::text(label)))
                .child(div().flex_1().child(Input::new(state)))
                .child(
                    div()
                        .id(SharedString::from(id.clone()))
                        .debug_selector(move || id.clone())
                        .cursor_pointer()
                        .p(px(3.))
                        .rounded(metrics::control_radius())
                        .hover(|d| d.bg(p.toolbar_hover))
                        .child(icons::icon("folder", px(14.), cx))
                        .tooltip(theme::tooltip(tip))
                        .on_click(cx.listener(move |this, _, window, cx| this.browse(field, window, cx))),
                )
        };
        let row = |label: &'static str, state: &Entity<InputState>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(130.)).flex_none().text_color(muted).child(crate::app::locale::text(label)))
                .child(div().flex_1().child(Input::new(state)))
        };
        let error = |key: &'static str| {
            errors.get(key).map(|m| {
                div()
                    .id(format!("cfg-error-{key}"))
                    .debug_selector(move || format!("cfg-error-{key}"))
                    .pl(px(138.))
                    .text_color(danger)
                    .text_size(metrics::fs_small())
                    .child(m.clone())
            })
        };
        let (command_label, args_label) = Self::labels(&self.kind);
        let chip = |id: String, label: &str, on: bool| {
            div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .px(px(8.))
                .py(px(2.))
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(on, |d| d.bg(p.tab_selected))
                .when(!on, |d| d.hover(|d| d.bg(p.toolbar_hover)))
                .child(label.to_owned())
        };
        let check = |id: &'static str, label: &'static str, on: bool| {
            div()
                .debug_selector(move || id.to_owned())
                .child(Checkbox::new(id).label(crate::app::locale::text(label)).checked(on))
        };
        let check_dyn = |id: String, label: &'static str, on: bool| {
            let key = id.clone();
            div()
                .debug_selector(move || key.clone())
                .child(Checkbox::new(SharedString::from(id)).label(crate::app::locale::text(label)).checked(on))
        };
        let compound = self.kind == "compound";
        let ty = runtypes::type_for(&self.kind).filter(|_| self.typed);
        let params = self.current_params(cx);
        let preview = {
            let c = self.config(cx);
            std::iter::once(c.command.clone()).chain(c.args.iter().map(|a| quote(a))).collect::<Vec<_>>().join(" ")
        };
        let typed_rows = ty
            .into_iter()
            .flat_map(|ty| ty.fields.iter())
            .filter(|field| (field.visible)(&params))
            .map(|field| {
                let key = field.key;
                let id = format!("cfg-p-{key}");
                let body = match field.control {
                    Control::Text if key == "mainClass" => div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(row(field.label, &self.texts[key]))
                        .children(self.main_class_rows(cx))
                        .into_any_element(),
                    Control::Text => row(field.label, &self.texts[key]).into_any_element(),
                    Control::Area => div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            div()
                                .w(px(130.))
                                .flex_none()
                                .text_color(muted)
                                .child(crate::app::locale::text(field.label)),
                        )
                        .child(div().flex_1().child(Textarea::new(&self.areas[key]).h(px(96.))))
                        .into_any_element(),
                    Control::Select(options) => div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .w(px(130.))
                                .flex_none()
                                .text_color(muted)
                                .child(crate::app::locale::text(field.label)),
                        )
                        .children(options.iter().map(|&(value, label)| {
                            let on = params.get(key).map_or(options[0].0 == value, |v| v == value);
                            chip(format!("{id}-{value}"), label, on).on_click(
                                cx.listener(move |this, _, window, cx| this.set_param(key, value, window, cx)),
                            )
                        }))
                        .into_any_element(),
                    Control::Interpreter => {
                        let current = crate::lang::py::python::interpreter_choice(&params);
                        let choices = std::iter::once((String::new(), "Project default".to_owned()))
                            .chain(self.interpreters.iter().cloned())
                            .chain(std::iter::once((
                                crate::lang::py::python::CUSTOM_INTERPRETER.to_owned(),
                                "Custom command".to_owned(),
                            )));
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .w(px(130.))
                                    .flex_none()
                                    .text_color(muted)
                                    .child(crate::app::locale::text(field.label)),
                            )
                            .children(choices.enumerate().map(|(i, (value, label))| {
                                let on = value == current;
                                chip(format!("{id}-{i}"), &label, on)
                                    .when(i > 0 && value != crate::lang::py::python::CUSTOM_INTERPRETER, |d| {
                                        d.tooltip(theme::tooltip(value.clone()))
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.choose_interpreter(&value, window, cx)
                                    }))
                            }))
                            .into_any_element()
                    }
                    Control::NodeInterpreter | Control::NextestProfile => {
                        let current = params.get(key).map_or("", |v| v.trim()).to_owned();
                        let of_nextest = field.control == Control::NextestProfile;
                        let (none, found) = if of_nextest {
                            let profiles = self.nextest_profiles.iter().map(|name| (name.clone(), name.clone()));
                            ("default", profiles.collect())
                        } else {
                            ("Project default", self.interpreters.clone())
                        };
                        let choices = std::iter::once((String::new(), none.to_owned())).chain(found);
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .w(px(130.))
                                            .flex_none()
                                            .text_color(muted)
                                            .child(crate::app::locale::text(field.label)),
                                    )
                                    .children(choices.enumerate().map(|(i, (value, label))| {
                                        let on = value == current;
                                        chip(format!("{id}-{i}"), &label, on)
                                            .when(i > 0 && !of_nextest, |d| d.tooltip(theme::tooltip(value.clone())))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.set_param(key, &value, window, cx)
                                            }))
                                    })),
                            )
                            .child(row("", &self.texts[key]))
                            .into_any_element()
                    }
                    Control::Check => {
                        let on = params.get(key).is_some_and(|v| v == "true");
                        check_dyn(id.clone(), field.label, on)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    this.set_param(key, if on { "" } else { "true" }, window, cx)
                                }),
                            )
                            .into_any_element()
                    }
                };
                div().flex().flex_col().gap_1().child(body).children(error(key))
            })
            .collect::<Vec<_>>();
        let target_rows = self.target_rows(cx);
        let cwd_row = browse_row("Working dir", &self.cwd, Browse::Cwd, cx);
        let env_files_row = browse_row("Env files", &self.env_files, Browse::EnvFiles, cx);
        let stdin_row = browse_row("Redirect input", &self.stdin_file, Browse::Stdin, cx);
        let kinds = KINDS.iter().filter(|&&k| !self.template || k != "compound").map(|&k| {
            chip(format!("cfg-kind-{k}"), if k == "xcode" { "Xcode App" } else { k }, self.kind == k)
                .when(self.base.is_none() || self.template, |d| {
                    d.on_click(cx.listener(move |this, _, window, cx| this.set_kind(k, window, cx)))
                })
        });
        let steps = self.before_launch.iter().enumerate().map(|(i, t)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(format!("{}  {}", t.kind, t.target)))
                .child(
                    chip(format!("cfg-step-remove-{i}"), "\u{00d7}", false)
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_step(i, cx))),
                )
        });
        let candidates = self.all.iter().filter(|c| Some(&c.id) != self.base.as_ref().map(|b| &b.id));
        let missing = self.members.iter().filter(|m| !self.all.iter().any(|c| &c.id == *m));
        let members = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(div().w(px(130.)).flex_none().text_color(muted).child(crate::app::locale::text("Configurations")))
            .children(
                candidates
                    .map(|c| (c.id.clone(), c.name.clone()))
                    .chain(missing.map(|m| (m.clone(), m.clone())))
                    .enumerate()
                    .map(|(i, (id, name))| {
                        let on = self.members.contains(&id);
                        chip(format!("cfg-member-{i}"), &name, on).on_click(cx.listener(move |this, _, _, cx| {
                            match this.members.iter().position(|m| *m == id) {
                                Some(at) => drop(this.members.remove(at)),
                                None => this.members.push(id.clone()),
                            }
                            cx.notify();
                        }))
                    }),
            );
        let launch_kinds = LAUNCH_KINDS.iter().map(|&k| {
            chip(format!("cfg-launch-{k}"), k, self.launch_kind == k).on_click(cx.listener(move |this, _, _, cx| {
                this.launch_kind = k;
                cx.notify();
            }))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(div().w(px(130.)).text_color(muted).child(crate::app::locale::text("Type")))
                    .children(kinds),
            )
            .when(!self.template, |d| d.child(row("Name", &self.name)).children(error("name")))
            .children(target_rows)
            .when(!compound && self.typed, |d| {
                d.children(typed_rows).child(
                    div()
                        .debug_selector(|| "cfg-preview".into())
                        .pl(px(138.))
                        .text_color(muted)
                        .text_size(metrics::fs_small())
                        .child(crate::app::locale::message("Command line: {command}", "command", &preview)),
                )
            })
            .when(!compound && !self.typed, |d| {
                d.child(row(command_label, &self.command)).children(error("command")).child(row(args_label, &self.args))
            })
            .when(!compound, |d| {
                d.when(ty.is_none_or(|t| !t.owns_cwd), |d| d.child(cwd_row))
                    .child(
                        row("Environment", &self.env).child(
                            chip(
                                "cfg-env-dialog".into(),
                                &format!("{}\u{2026}", crate::app::locale::text_in_context("button", "Edit")),
                                false,
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.open_env(window, cx))),
                        ),
                    )
                    .child(env_files_row)
                    .child(stdin_row)
                    .child(row("Save output to", &self.output_file))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(130.))
                                    .flex_none()
                                    .text_color(muted)
                                    .child(crate::app::locale::text("Debug adapter")),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .debug_selector(|| "cfg-adapter".into())
                                    .child(Select::new(&self.adapter)),
                            ),
                    )
                    .child(row("Stop command", &self.stop_command))
            })
            .when(compound, |d| d.child(members).children(error("compound")))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_x_3()
                    .child(check("cfg-parallel", "Allow multiple instances", self.allow_parallel).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.allow_parallel = !this.allow_parallel;
                            cx.notify();
                        }),
                    ))
                    .child(check("cfg-terminal", "Emulate terminal", self.emulate_terminal).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.emulate_terminal = !this.emulate_terminal;
                            cx.notify();
                        }),
                    ))
                    .child(check("cfg-sysenv", "Include system environment", self.include_system_env).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.include_system_env = !this.include_system_env;
                            cx.notify();
                        }),
                    )),
            )
            .child(div().flex().flex_row().flex_wrap().gap_x_3().children(
                FLAGS.iter().filter(|&&(flag, _, _)| !compound && (flag != Flag::Watch || self.is_test)).map(
                    |&(flag, id, label)| {
                        check(id, label, self.flag(flag))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.toggle(flag, cx)))
                    },
                ),
            ))
            .child(div().text_color(muted).child(crate::app::locale::text("Before launch")))
            .children(steps)
            .children(error("beforeLaunch"))
            .child(div().flex().flex_row().items_center().gap_1().children(launch_kinds))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.launch_target)))
                    .child(
                        chip("cfg-step-add".into(), &crate::app::locale::text("Add"), false)
                            .on_click(cx.listener(|this, _, _, cx| this.add_step(cx))),
                    ),
            )
    }
}

/// A `rustc` configuration that names no compiler needs the project's, else the one on the search path.
pub(super) fn rustc_found(config: &RunConfig, found: impl FnOnce() -> bool) -> Result<(), String> {
    if config.kind == "rustc" && config.extras.params.get("compiler").is_none_or(|c| c.trim().is_empty()) && !found() {
        return Err(format!(
            "'{}' was not started: no Rust compiler was found. Choose the Rust toolchain in Settings › \
             Languages › Rust, or put rustc on the PATH. Nothing is downloaded.",
            config.name
        ));
    }
    Ok(())
}
