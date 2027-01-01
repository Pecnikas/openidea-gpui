//! The per-type forms of the run configuration dialog (web: `features/run/types.ts`, `goTypes.ts`,
//! `pythonTypes.ts`, `jvmTypes.ts`): each type has fields stored in `params`, and the command line they produce.

mod android;
mod cargo;
mod dotnet;
mod jvm;
mod native;
mod ruby;
mod script;

use android::{ANDROID, FLUTTER, android_stop, sh_quote};
pub use android::{
    ANDROID_SCRIPT, ANDROID_STOP_SCRIPT, adb, android_display, android_errors, apk_dir, assemble_task, finds_sh,
    unavailable, valid_activity, valid_application_id,
};
use cargo::{CARGO, feature_list};
pub use cargo::{cargo_errors, nextest_profiles};
use dotnet::DOTNET;
pub use dotnet::{dotnet_program_args, dotnet_resolved};
use jvm::{APPLICATION, GRADLE, JAR, JUNIT, MAVEN};
use native::{CC, CMAKE_APPLICATION, KOTLIN_FILE, RUSTC, build_step, step_lines};
pub use native::{
    RunDir, cc_build_line, cc_output, cc_step, kotlin_unavailable, run_dir, rustc_build_line, rustc_compiles,
    rustc_output, rustc_step,
};
use ruby::{RAKE, RSPEC, RUBY};
use script::{DJANGO, GO, NODE, NODE_ATTACH, NPM, PYTEST, PYTHON, SPHINX};
pub use script::{NODE_INSPECTOR_PORT, go_remote_address, node_inspector_address, split_node_args};

use crate::exec::run::join_args;
use ide_run::RunConfig;
use ide_run::import::split_args;
use std::collections::BTreeMap;

pub type Params = BTreeMap<String, String>;

pub const CLASSPATH: &str = "${classpath}";
pub const TEST_CLASSPATH: &str = "${testClasspath}";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Control {
    Text,
    Area,
    Select(&'static [(&'static str, &'static str)]),
    Check,
    /// The Python interpreter: Project default, a detected interpreter, or a command of its own.
    Interpreter,
    /// The Node interpreter: Project default (empty), a detected install, or the path typed in the field.
    NodeInterpreter,
    /// A profile of cargo-nextest: the default one (empty), one of the project's, or the name typed in the field.
    NextestProfile,
}

pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub control: Control,
    pub required: bool,
    pub visible: fn(&Params) -> bool,
}

pub struct Line {
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
}

pub struct Type {
    pub id: &'static str,
    pub label: &'static str,
    pub owns_cwd: bool,
    pub defaults: &'static [(&'static str, &'static str)],
    pub fields: &'static [Field],
    pub line: fn(&Params) -> Line,
    pub from: fn(&RunConfig) -> Option<Params>,
}

const fn f(key: &'static str, label: &'static str) -> Field {
    Field { key, label, control: Control::Text, required: false, visible: |_| true }
}
const fn req(key: &'static str, label: &'static str) -> Field {
    Field { required: true, ..f(key, label) }
}
const fn sel(key: &'static str, label: &'static str, options: &'static [(&'static str, &'static str)]) -> Field {
    Field { control: Control::Select(options), ..f(key, label) }
}
const fn node_interpreter(key: &'static str) -> Field {
    Field { control: Control::NodeInterpreter, ..f(key, "Node interpreter") }
}
const fn check(key: &'static str, label: &'static str) -> Field {
    Field { control: Control::Check, ..f(key, label) }
}
const fn only(field: Field, visible: fn(&Params) -> bool) -> Field {
    Field { visible, ..field }
}

fn p<'a>(params: &'a Params, key: &str) -> &'a str {
    params.get(key).map_or("", String::as_str)
}
fn words(params: &Params, key: &str) -> Vec<String> {
    split_args(p(params, key))
}
fn line(command: impl Into<String>, args: Vec<String>) -> Line {
    Line { command: command.into(), args, cwd: None }
}
/// The JRE's `java` when one is chosen, else the stored executable (`jreJava` in `jvmTypes.ts`).
fn java(params: &Params) -> String {
    let (home, executable) = (p(params, "jre"), p(params, "executable"));
    if home.is_empty() {
        return if executable.is_empty() { "java".to_owned() } else { executable.to_owned() };
    }
    let name = if cfg!(windows) { "java.exe" } else { "java" };
    let slashed = home.to_ascii_lowercase().replace('\\', "/");
    let named = slashed.strip_suffix(".exe").unwrap_or(&slashed).ends_with("/bin/java");
    if named { home.to_owned() } else { format!("{}/bin/{name}", home.trim_end_matches(['/', '\\'])) }
}
fn main_class(args: &[String]) -> Option<&String> {
    let cp = args.iter().position(|a| a == "-cp" || a == "-classpath" || a == "--class-path")?;
    args.get(cp + 2)
}
fn cwd_of(params: &Params, key: &str) -> Option<String> {
    Some(p(params, key).trim().to_owned()).filter(|d| !d.is_empty())
}
fn name_of(command: &str) -> &str {
    let base = command.rsplit(['/', '\\']).next().unwrap_or(command);
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".cmd"))
        .or_else(|| base.strip_suffix(".bat"))
        .unwrap_or(base)
}
fn dir(c: &RunConfig) -> String {
    c.cwd.as_ref().map(|d| d.0.display().to_string()).unwrap_or_default()
}
fn params(pairs: &[(&str, String)]) -> Params {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()
}

static SHELL: Type = Type {
    id: "shell",
    label: "Shell Script",
    owns_cwd: false,
    defaults: &[("mode", "file")],
    fields: &[
        sel("mode", "Execute", &[("file", "Script file"), ("text", "Script text"), ("command", "Command line")]),
        only(req("path", "Script path"), |q| p(q, "mode") == "file"),
        only(f("options", "Script options"), |q| p(q, "mode") == "file"),
        only(f("interpreter", "Interpreter path"), |q| p(q, "mode") == "file"),
        only(f("interpreterOptions", "Interpreter options"), |q| {
            p(q, "mode") == "file" && !p(q, "interpreter").is_empty()
        }),
        only(Field { control: Control::Area, ..req("script", "Script text") }, |q| p(q, "mode") == "text"),
        only(req("command", "Command"), |q| p(q, "mode") == "command"),
        only(f("args", "Arguments"), |q| p(q, "mode") == "command"),
    ],
    line: |q| match p(q, "mode") {
        "text" => line(p(q, "script"), vec![]),
        "file" if p(q, "interpreter").trim().is_empty() => line(p(q, "path"), words(q, "options")),
        "file" => {
            let args = [words(q, "interpreterOptions"), vec![p(q, "path").to_owned()], words(q, "options")].concat();
            line(p(q, "interpreter").trim(), args)
        }
        _ => line(p(q, "command"), words(q, "args")),
    },
    from: |c| Some(params(&[("mode", "command".into()), ("command", c.command.clone()), ("args", join_args(&c.args))])),
};

static PROGRAM: Type = Type {
    id: "program",
    label: "Program",
    owns_cwd: false,
    defaults: &[],
    fields: &[req("program", "Executable"), f("arguments", "Program arguments")],
    line: |q| line(p(q, "program"), words(q, "arguments")),
    from: |c| {
        (!c.args.is_empty() || !c.command.contains(char::is_whitespace))
            .then(|| params(&[("program", c.command.clone()), ("arguments", join_args(&c.args))]))
    },
};

const BUNDLER: Field = check("bundler", "Run with Bundler (bundle exec)");
const LAUNCHER: Field = f("command", "Launcher");

/// A Meson executable, as a CMake Application: built by the before launch step the detection added.
static MESON_APPLICATION: Type = Type { id: "meson-application", label: "Meson Application", ..CMAKE_APPLICATION };

const NATIVE_DEBUGGERS: &[(&str, &str)] = &[("gdb", "GDB"), ("lldb-dap", "LLDB")];

/// `remote=local` pairs, one per comma or line: where the program's sources are here.
pub fn path_mappings(text: &str) -> Vec<(String, String)> {
    text.split([',', '\n'])
        .filter_map(|pair| pair.split_once('='))
        .map(|(remote, local)| (remote.trim().to_owned(), local.trim().to_owned()))
        .filter(|(remote, local)| !remote.is_empty() && !local.is_empty())
        .collect()
}

/// CLion's Remote Debug: GDB (`target remote`) or LLDB (`gdb-remote`) connects to the gdbserver or lldb-server at
/// `target`, with the program's symbols from `program`. Run lets the remote program go on to its end.
static REMOTE_DEBUG: Type = Type {
    id: "remote-debug",
    label: "Remote Debug",
    owns_cwd: false,
    defaults: &[("debugger", "gdb")],
    fields: &[
        sel("debugger", "Debugger", NATIVE_DEBUGGERS),
        req("target", "Target (host:port)"),
        req("program", "Symbol file"),
        only(f("pathMappings", "Path mappings (remote=local, \u{2026})"), |q| p(q, "debugger") == "lldb-dap"),
    ],
    line: |q| {
        let (target, program) = (p(q, "target").trim().to_owned(), p(q, "program").trim().to_owned());
        let (debugger, run, connect) = match p(q, "debugger") {
            "lldb-dap" => ("lldb", ["--batch", "-o"], format!("gdb-remote {target}")),
            _ => ("gdb", ["-batch", "-ex"], format!("target remote {target}")),
        };
        let args = [run[0], run[1], &connect, run[1], "continue", &program];
        line(debugger, args.iter().map(|a| (*a).to_owned()).collect())
    },
    from: |_| None,
};

/// A core dump with the executable that wrote it: Debug opens it in LLDB (GDB's debug adapter cannot open one), Run
/// prints its backtrace.
static CORE_DUMP: Type = Type {
    id: "core-dump",
    label: "Core Dump",
    owns_cwd: false,
    defaults: &[],
    fields: &[req("coreFile", "Core dump"), req("program", "Executable")],
    line: |q| {
        let (core, program) = (p(q, "coreFile").trim().to_owned(), p(q, "program").trim().to_owned());
        line("gdb", vec!["-batch".into(), "-ex".into(), "bt".into(), program, core])
    },
    from: |_| None,
};

static MAKE: Type = Type {
    id: "make",
    label: "Makefile",
    owns_cwd: true,
    defaults: &[],
    fields: &[f("target", "Target"), f("makefileDir", "Makefile directory"), f("arguments", "Arguments")],
    line: |q| {
        let args = [words(q, "arguments"), words(q, "target")].concat();
        let dir = p(q, "makefileDir").trim();
        Line { command: "make".into(), args, cwd: (!dir.is_empty()).then(|| dir.to_owned()) }
    },
    from: |c| {
        if c.command != "make" {
            return None;
        }
        let target = c.args.last().filter(|a| !a.starts_with('-') && !a.contains('='));
        let rest = &c.args[..c.args.len() - usize::from(target.is_some())];
        Some(params(&[
            ("target", target.cloned().unwrap_or_default()),
            ("makefileDir", dir(c)),
            ("arguments", join_args(rest)),
        ]))
    },
};

/// A recipe of a justfile, with the arguments for its parameters.
static JUST: Type = Type {
    id: "just",
    label: "Just",
    owns_cwd: true,
    defaults: &[],
    fields: &[req("recipe", "Recipe"), f("arguments", "Arguments"), f("justfileDir", "Justfile directory")],
    line: |q| {
        let args = [words(q, "recipe"), words(q, "arguments")].concat();
        let dir = p(q, "justfileDir").trim();
        Line { command: "just".into(), args, cwd: (!dir.is_empty()).then(|| dir.to_owned()) }
    },
    from: |c| {
        let recipe = c.args.first().filter(|a| c.command == "just" && !a.starts_with('-') && !a.contains('='))?;
        Some(params(&[("recipe", recipe.clone()), ("arguments", join_args(&c.args[1..])), ("justfileDir", dir(c))]))
    },
};

#[cfg(any(target_os = "macos", test))]
static XCODE: Type = Type {
    id: "xcode",
    label: "Xcode App",
    owns_cwd: false,
    defaults: &[],
    fields: &[
        req("container", "Project or workspace"),
        req("scheme", "Scheme"),
        f("configuration", "Build configuration"),
        f("simulator", "Destination (UDID or macos)"),
        f("arguments", "Launch arguments"),
    ],
    line: |params| line("xcodebuild", ide_run::xcode::build_args(params, None).unwrap_or_default()),
    from: |c| {
        let mut result = Params::new();
        for pair in c.args.as_chunks::<2>().0 {
            let key = match pair[0].as_str() {
                "-workspace" | "-project" => "container",
                "-scheme" => "scheme",
                "-configuration" => "configuration",
                _ => return None,
            };
            result.insert(key.to_owned(), pair[1].clone());
        }
        Some(result)
    },
};

/// Tests the running Unity Editor runs (`run::unity`): there is no command line.
static UNITY_TEST: Type = Type {
    id: crate::exec::run::unity::TEST,
    label: "Unity Tests",
    owns_cwd: false,
    defaults: &[("mode", "editMode")],
    fields: &[
        sel("mode", "Test mode", &[("editMode", "EditMode"), ("playMode", "PlayMode")]),
        f("filter", "Test name filter"),
    ],
    line: |_| line("", Vec::new()),
    from: |_| None,
};

/// A GPUI application whose edits show in the running window: `dx serve --hot-patch …`.
static GPUI: Type = Type {
    id: "gpui",
    label: "GPUI Hot Reload",
    owns_cwd: false,
    defaults: &[("features", "gpui/hot-reload")],
    fields: &[
        f("package", "Package (-p)"),
        f("bin", "Binary (--bin)"),
        f("features", "Features"),
        f("arguments", "dx arguments"),
        f("programArgs", "Program arguments"),
    ],
    line: |q| {
        let mut args =
            ide_run::gpui_arguments(p(q, "package").trim(), p(q, "bin").trim(), &feature_list(p(q, "features")));
        args.extend(words(q, "arguments"));
        let program = p(q, "programArgs").trim();
        if !program.is_empty() {
            args.extend(["--args".to_owned(), program.to_owned()]);
        }
        line("dx", args)
    },
    from: |c| {
        let own = ide_run::gpui_arguments("", "", "");
        let mut rest = c.args.strip_prefix(own.as_slice()).filter(|_| name_of(&c.command) == "dx")?.iter();
        let (mut q, mut extra) = (Params::new(), Vec::new());
        while let Some(a) = rest.next() {
            let key = match a.as_str() {
                "-p" => "package",
                "--bin" => "bin",
                "--features" => "features",
                "--args" => "programArgs",
                _ => {
                    extra.push(a.clone());
                    continue;
                }
            };
            q.insert(key.into(), rest.next()?.clone());
        }
        q.insert("arguments".into(), join_args(&extra));
        Some(q)
    },
};

/// What the running Unity Editor writes to its Console.
static UNITY_CONSOLE: Type = Type {
    id: crate::exec::run::unity::CONSOLE,
    label: "Unity Console",
    owns_cwd: false,
    defaults: &[],
    fields: &[],
    line: |_| line("", Vec::new()),
    from: |_| Some(Params::new()),
};

pub static TYPES: [&Type; 34 + cfg!(target_os = "macos") as usize] = [
    #[cfg(target_os = "macos")]
    &XCODE,
    &SHELL,
    &PROGRAM,
    &CARGO,
    &GPUI,
    &NPM,
    &NODE,
    &PYTHON,
    &PYTEST,
    &DJANGO,
    &SPHINX,
    &GO,
    &APPLICATION,
    &JAR,
    &GRADLE,
    &MAVEN,
    &JUNIT,
    &DOTNET,
    &RUBY,
    &RAKE,
    &RSPEC,
    &ANDROID,
    &FLUTTER,
    &CC,
    &KOTLIN_FILE,
    &RUSTC,
    &CMAKE_APPLICATION,
    &MESON_APPLICATION,
    &MAKE,
    &JUST,
    &REMOTE_DEBUG,
    &CORE_DUMP,
    &NODE_ATTACH,
    &UNITY_TEST,
    &UNITY_CONSOLE,
];

pub fn type_for(kind: &str) -> Option<&'static Type> {
    TYPES.iter().copied().find(|t| t.id == kind)
}

impl Type {
    pub fn new_params(&self) -> Params {
        self.defaults.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    /// The params the form edits for `config`: its own, else derived from its command line when the
    /// type reproduces exactly what runs today; `None` when the command line is edited as a command.
    pub fn form_params(&self, config: &RunConfig) -> Option<Params> {
        // Bookkeeping `ide-sdk` writes beside a Ruby configuration's params: not a form field.
        let own: Params = (config.extras.params.iter())
            .filter(|(k, _)| !matches!(k.as_str(), "derivedRubyLauncher" | "derivedRubyPath"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        // A CMake target's params are the detection's own (its sources): the form's come from its command line.
        if matches!(self.id, "cmake-application" | "meson-application") {
            let mut merged = own.clone();
            for (key, value) in (self.from)(config)? {
                merged.entry(key).or_insert(value);
            }
            return Some(merged);
        }
        if !own.is_empty() && (self.id != "go" || own.contains_key("goKind")) {
            return Some(own.clone());
        }
        let derived = (self.from)(config)?;
        if self.id == "go" || (self.id == "flutter" && config.command == "flutter") {
            return Some(derived);
        }
        let line = (self.line)(&derived);
        let cwd_ok = !self.owns_cwd || line.cwd.as_deref() == Some(dir(config).as_str()).filter(|d| !d.is_empty());
        (line.command == config.command && line.args == config.args && cwd_ok).then_some(derived)
    }

    /// `config` with `params` and the command line they produce.
    pub fn apply(&self, mut config: RunConfig, params: Params) -> RunConfig {
        let line = (self.line)(&params);
        if matches!(self.id, "cc" | "rustc" | "kotlin-file") {
            // The compile step follows the file, compiler and flags; one saved with older quoting, or as the `sh`
            // line on Windows, goes too.
            let old = step_lines(self.id, &config.extras.params);
            let steps = &mut config.extras.before_launch;
            steps.retain(|t| !(t.kind == "command" && old.contains(&t.target)));
            if let Some(target) = build_step(self.id, &params, cfg!(windows)) {
                steps.insert(0, ide_run::BeforeLaunchTask { kind: "command".into(), target, project_dir: None });
            }
        }
        let new_main = (self.id == "application").then(|| main_class(&line.args).cloned());
        if let Some(main) = new_main {
            config.extras.module = match p(&params, "module") {
                "" if main_class(&config.args) != main.as_ref() => None,
                "" => config.extras.module,
                "." => Some(String::new()),
                module => Some(module.to_owned()),
            };
        }
        config.command = line.command;
        config.args = line.args;
        if self.owns_cwd {
            config.cwd = line.cwd.map(Into::into);
        }
        let had_backtrace = self.form_params(&config).is_some_and(|q| !p(&q, "backtrace").is_empty());
        config.extras.params = params;
        if matches!(self.id, "junit" | crate::exec::run::unity::TEST) {
            config.is_test = true;
        }
        if self.id == "rustc" {
            config.is_test = p(&config.extras.params, "test") == "true";
        }
        if self.id == "cargo" {
            let q = &config.extras.params;
            config.is_test = matches!(p(q, "command"), "test" | "nextest" | "bench");
            match p(q, "backtrace") {
                "" if had_backtrace => {
                    config.env.remove("RUST_BACKTRACE");
                }
                "" => {}
                value => {
                    config.env.insert("RUST_BACKTRACE".into(), value.to_owned());
                }
            }
        }
        if self.id == "gpui" {
            // `dx` sends what is built to its makers otherwise.
            config.env.entry("DX_TELEMETRY_ENABLED".into()).or_insert_with(|| "false".into());
        }
        if self.id == "flutter" {
            config.debug_adapter = Some("dart".into());
        }
        if self.id == "android" {
            let q = &config.extras.params;
            config.extras.stop_command = android_stop(p(q, "package").trim());
        }
        if self.id == "remote-debug" {
            config.debug_adapter = Some(p(&config.extras.params, "debugger").to_owned()).filter(|d| !d.is_empty());
        }
        if matches!(self.id, "core-dump" | "xcode") {
            config.debug_adapter = Some("lldb-dap".into());
        }
        if self.id == "node-attach" {
            config.debug_adapter = Some("js-debug".into());
        }
        if self.id == "dotnet" && config.debug_adapter.is_none() {
            config.debug_adapter = Some("netcoredbg".into());
        }
        if self.id == "go" {
            let q = &mut config.extras.params;
            q.insert("programArgv".into(), serde_json::to_string(&split_args(p(q, "programArgs"))).unwrap_or_default());
            config.is_test = p(&config.extras.params, "goKind") == "test";
            if config.debug_adapter.is_none() {
                config.debug_adapter = Some("delve".into());
            }
        }
        config
    }

    /// Required fields that are shown and empty, by key.
    pub fn missing(&self, params: &Params) -> Vec<&'static Field> {
        self.fields
            .iter()
            .filter(|fl| fl.required && (fl.visible)(params) && p(params, fl.key).trim().is_empty())
            .collect()
    }
}

/// Why a GPUI Hot Reload configuration cannot start: it needs the Dioxus CLI, which nothing installs by itself.
pub fn gpui_unavailable(config: &RunConfig, root: &std::path::Path, found: impl FnOnce() -> bool) -> Option<String> {
    (config.kind == "gpui" && !found()).then(|| {
        format!(
            "'{}' was not started: dx, the Dioxus CLI that patches the running program, was not found. Install the \
             version this project's GPUI needs with `cargo install dioxus-cli --version {} --locked`.",
            config.name,
            ide_run::gpui_dx_version(root)
        )
    })
}

/// What edits a GPUI Hot Reload run does not show, for a package whose views are in its library.
pub fn gpui_notice(config: &RunConfig, root: &std::path::Path) -> Option<&'static str> {
    if config.kind != "gpui" {
        return None;
    }
    let at = config.args.iter().position(|a| a == "-p").and_then(|i| config.args.get(i + 1));
    ide_run::gpui_has_library(root, at.map_or("", String::as_str)).then_some(
        "Edits in the library of this package (src/lib.rs) will not show in the running window: dx patches the binary \
         and the other crates of the workspace. Move the binary into a package of its own to see them.",
    )
}

#[cfg(test)]
mod tests;
