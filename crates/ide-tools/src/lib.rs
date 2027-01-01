//! Language server / debug adapter installer.
//!
//! A registry of installable tools keyed by the server / adapter `name` used
//! in `languages/*.toml`, detection (managed tools dir, then `PATH`), and
//! installers that never need `sudo`: everything goes to
//! `<app-data>/tools/<name>/` (npm packages to `<app-data>/tools/node_modules`),
//! except toolchain-managed components (`rustup component`, `pip --user`).
//!
//! Language servers find managed tools once [`extend_process_path`] has put
//! [`tools_bin_dirs`] on the process `PATH` at startup.
//!
//! GitHub API downloads prefer `GITHUB_TOKEN`, then `GH_TOKEN`, then the active
//! `github.com` account from `gh auth token --hostname github.com`. The CLI is
//! optional; absent credentials retain anonymous downloads. Tokens are passed
//! to curl over stdin, never stored in tool manifests or command arguments, and
//! are not sent to other download origins. CLI lookup is cancellable and bounded.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

mod install;

pub(crate) use install::in_progress::{INSTALLING, InstallGuard, install_slot, join_install, release_install_slot};
pub use install::maven_file::fetch_maven_file;
pub use install::releases::fetch_verified;
pub(crate) use install::releases::{LOCKED_RETRIES, clear_quarantine, is_locked, move_aside, retry_while_locked};
#[cfg(test)]
pub(crate) use install::releases::{check_sha256, expected_sha256, put_in_place};
pub use install::{archive, sources};
mod bundled;
mod dotnet;
pub mod formatter;
pub mod jdk;
pub mod mirror;
mod moved_venv;
pub mod platform;
#[cfg(any(windows, test))]
pub mod portable_update;
mod process;
pub mod registry;
pub mod server;
pub mod vue;

use ide_core::error::ErrorKind;
use ide_core::settings::ToolDownloadSettings;
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_language::LanguageConfig;
use parking_lot::Mutex;
use platform::{Arch, Os, Platform};
pub use process::progress_event;
pub use process::{
    Emit, Http, PUBLIC_NPM_REGISTRY, Streams, is_npm_registry_miss, npm_public_registry_args,
    run_npm_with_public_fallback, run_quiet, run_split, run_streamed,
};
use process::{npm_view_version, run_collect, run_streamed_picking};
pub use registry::{Method, ReleaseSource, TOOLS, ToolKind, ToolSpec};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub use install::replace::recover_interrupted_installs;
pub use moved_venv::drop_moved_venvs;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ToolStatus {
    /// Installed by the IDE (managed tools dir or a toolchain component it manages).
    Installed,
    /// Found on the system `PATH`.
    OnPath,
    /// The executable chosen in settings.
    Custom,
    Missing,
}

/// UI-facing state of one tool.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolInfo {
    /// Server / adapter name from `languages/*.toml`.
    pub name: String,
    pub display_name: String,
    pub kind: ToolKind,
    /// The executable the IDE launches.
    pub command: String,
    /// Names of the languages using this tool.
    pub languages: Vec<String>,
    pub status: ToolStatus,
    pub path: Option<ide_core::IpcPath>,
    pub version: Option<String>,
    /// How it gets installed, e.g. `npm`, `GitHub release`; `None` when not installable.
    pub install_method: Option<String>,
    pub can_install: bool,
    /// Why install is impossible right now (missing npm, no build for this platform, …).
    pub unavailable_reason: Option<String>,
    pub can_uninstall: bool,
    /// Manual install instructions from the language definition.
    pub install_hint: Option<String>,
    pub homepage: Option<String>,
    /// Why the executable chosen in settings cannot be used (status is then `Missing`).
    pub custom_error: Option<String>,
    /// A language server's arguments from its language definition.
    pub default_args: Vec<String>,
    /// A language server's `initializationOptions` from its language definition, as JSON text.
    pub default_initialization_options: Option<String>,
    /// The interchangeable servers this one belongs to, in preference order: a
    /// server and the `fallback` ones after it. Only itself for a language's main
    /// server without fallbacks; empty for one that only adds to others (ESLint).
    pub alternatives: Vec<String>,
    /// A language server used for part of what its languages need (`features` in its
    /// definition: pylsp-rope's refactorings next to basedpyright). Not offered for install
    /// when missing; the Language Servers page lists it.
    pub companion: bool,
}

/// Streamed install progress.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum InstallEvent {
    /// One line of installer output.
    Line { text: String },
    /// Download progress; `fraction` is 0..1 when the size is known.
    Progress { fraction: Option<f64>, message: String },
}

/// A newer version of a tool the IDE installed, as its install source offers it now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ToolUpdate {
    pub name: String,
    /// The installed version.
    pub current: String,
    /// The version installing the tool again would get.
    pub latest: String,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    version: Option<String>,
    source: Option<String>,
}

const MANIFEST: &str = ".openidea-tool.json";

/// `typescript@6` → `typescript`, `@vue/language-server` unchanged.
fn npm_name(spec: &str) -> &str {
    match spec[1..].find('@') {
        Some(i) => &spec[..i + 1],
        None => spec,
    }
}

/// The version an npm spec names exactly (`pkg@1.2.3`); `None` for `pkg` and for a range such as `pkg@6`.
fn npm_exact_version(spec: &str) -> Option<&str> {
    let version = spec[npm_name(spec).len()..].strip_prefix('@')?;
    (version.split('.').count() == 3 && version.starts_with(|c: char| c.is_ascii_digit())).then_some(version)
}

pub fn tools_dir(app_data: &Path) -> PathBuf {
    app_data.join("tools")
}

/// Where a [`registry::Method::PipTarget`] tool's package lives (`<tools>/<name>/lib`).
pub fn python_lib_dir(tools_root: &Path, name: &str) -> PathBuf {
    tools_root.join(name).join("lib")
}

/// Every directory a managed tool's executables can live in (existing or not,
/// so a `PATH` computed at startup also covers tools installed later).
pub fn tools_bin_dirs(app_data: &Path) -> Vec<PathBuf> {
    bin_dirs_in(&tools_dir(app_data), Platform::current())
}

fn bin_dirs_in(root: &Path, platform: Platform) -> Vec<PathBuf> {
    let mut dirs = vec![root.join("node_modules").join(".bin")];
    for spec in TOOLS {
        if let Some(d) = managed_bin_dir(root, spec, platform)
            && !dirs.contains(&d)
        {
            dirs.push(d);
        }
    }
    dirs
}

/// How long a tool may take to say its version, and whether it is there at all.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
/// The same for Go and Ruby, which read what is installed.
const QUERY_TIMEOUT: Duration = Duration::from_secs(10);
/// The lock shared by every tool in the npm prefix, `<tools>/node_modules`.
const NPM_LOCK: &str = "npm";

/// How many `npm view` runs an update check has going at once: each is a Node process.
const NPM_LOOKUPS: usize = 4;

/// The methods that install into a folder of their own, `<tools>/<name>`.
fn owns_folder(method: Method) -> bool {
    matches!(
        method,
        Method::Go { .. }
            | Method::Gem { .. }
            | Method::DotnetTool { .. }
            | Method::PipVenv { .. }
            | Method::PipTarget { .. }
            | Method::Release { .. }
    )
}

fn not_found_after_install(what: &str) -> IdeError {
    IdeError::new(ErrorKind::Io, format!("installer finished but `{what}` was not found afterwards"))
}

/// How [`Method::DotnetTool`] installs a package.
#[derive(Clone, Copy)]
struct DotnetToolOptions {
    package: &'static str,
    prerelease: bool,
    min_sdk: u32,
}

fn managed_bin_dir(root: &Path, spec: &ToolSpec, platform: Platform) -> Option<PathBuf> {
    match spec.fallback.unwrap_or(spec.method) {
        Method::Npm { .. } => Some(root.join("node_modules").join(".bin")),
        Method::Go { .. } | Method::Gem { .. } | Method::DotnetTool { .. } | Method::Release { .. } => {
            Some(root.join(spec.name).join("bin"))
        }
        Method::PipVenv { .. } => {
            Some(root.join(spec.name).join("venv").join(if platform.os == Os::Windows { "Scripts" } else { "bin" }))
        }
        Method::Bundled { .. }
        | Method::Rustup { .. }
        | Method::PipUser { .. }
        | Method::PipTarget { .. }
        | Method::GemActive { .. } => None,
    }
}

/// Prepends [`tools_bin_dirs`] to this process's `PATH` so language servers,
/// debug adapters and terminals find managed tools, and appends the Windows user
/// `PATH` entries a process may not inherit, for agent detection and for what the
/// tools found there run in turn. Call once at startup, before other threads start
/// (it mutates the process environment).
pub fn extend_process_path(app_data: &Path) {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let extended = path_with_tools(app_data, &ide_core::process::with_user_path(&current));
    if extended != current {
        // SAFETY: documented to run at startup before any other thread reads the environment.
        unsafe { std::env::set_var("PATH", extended) };
    }
}

/// `path` (a `PATH` value) with [`tools_bin_dirs`] in front, those it lacks, and the
/// mise / asdf shims when their shell hook didn't put them there.
pub fn path_with_tools(app_data: &Path, path: &std::ffi::OsStr) -> OsString {
    let path = &ide_core::version_managers::path_with_shims(&ide_core::version_managers::managers(), path);
    let mut dirs = tools_bin_dirs(app_data);
    let current: Vec<PathBuf> = if path.is_empty() { Vec::new() } else { std::env::split_paths(path).collect() };
    dirs.retain(|d| !current.contains(d));
    if dirs.is_empty() {
        return path.to_owned();
    }
    dirs.extend(current);
    std::env::join_paths(dirs).unwrap_or_else(|_| path.to_owned())
}

/// Which languages use which tool, from the language definitions.
#[derive(Default)]
struct Usage {
    languages: Vec<String>,
    command: Option<String>,
    kind: Option<ToolKind>,
    install_hint: Option<String>,
    args: Vec<String>,
    initialization_options: Option<String>,
    alternatives: Vec<String>,
    companion: bool,
    requires_env: Vec<String>,
    env: BTreeMap<String, String>,
}

fn usages(langs: &[LanguageConfig]) -> BTreeMap<String, Usage> {
    let mut map: BTreeMap<String, Usage> = BTreeMap::new();
    let mut add = |name: &str, command: &str, kind: ToolKind, hint: Option<&String>, lang: &str| {
        let u = map.entry(name.to_string()).or_default();
        if !u.languages.iter().any(|l| l == lang) {
            u.languages.push(lang.to_string());
        }
        u.command.get_or_insert_with(|| command.to_string());
        u.kind.get_or_insert(kind);
        if u.install_hint.is_none() {
            u.install_hint = hint.cloned();
        }
    };
    for l in langs {
        if let Some(f) = &l.formatter {
            add(&f.tool, &f.tool, ToolKind::Formatter, None, &l.name);
        }
        for s in &l.language_servers {
            add(&s.name, &s.command, ToolKind::LanguageServer, s.install_hint.as_ref(), &l.name);
        }
    }
    let servers: HashSet<&str> = langs.iter().flat_map(|l| &l.language_servers).map(|s| s.name.as_str()).collect();
    for l in langs {
        if let Some(d) = &l.debugger {
            // An adapter named like a server but launched differently (ElixirLS's
            // `elixir-ls-debugger`) is a tool of its own, listed by its command.
            let name =
                if servers.contains(d.adapter.as_str()) && d.command != d.adapter { &d.command } else { &d.adapter };
            add(name, &d.command, ToolKind::Debugger, d.install_hint.as_ref(), &l.name);
        }
    }
    for s in langs.iter().flat_map(|l| &l.language_servers).filter(|s| !s.features.is_empty()) {
        if let Some(u) = map.get_mut(&s.name) {
            u.companion = true;
        }
    }
    for (tool, lang) in registry::LANGUAGE_CLIS {
        map.entry(tool.to_string()).or_default().languages.push(lang.to_string());
    }
    for (plugin, host) in registry::PLUGIN_HOSTS {
        let languages = map.get(*host).map(|u| u.languages.clone()).unwrap_or_default();
        map.entry(plugin.to_string()).or_default().languages = languages;
    }
    // A server's defaults come from the first definition using it.
    for s in langs.iter().flat_map(|l| &l.language_servers).rev() {
        if let Some(u) = map.get_mut(&s.name) {
            u.args = s.args.clone();
            u.initialization_options =
                s.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok()).map(|v| v.to_string());
            u.requires_env = s.requires_env.clone();
            u.env = s.env.clone();
        }
    }
    for l in langs {
        let servers = &l.language_servers;
        for (i, head) in servers.iter().enumerate().filter(|(_, s)| !s.fallback) {
            let chain: Vec<String> = std::iter::once(head)
                .chain(servers[i + 1..].iter().take_while(|s| s.fallback))
                .map(|s| s.name.clone())
                .collect();
            if chain.len() < 2 {
                continue;
            }
            for name in &chain {
                if let Some(u) = map.get_mut(name).filter(|u| u.alternatives.is_empty()) {
                    u.alternatives = chain.clone();
                }
            }
        }
    }
    // A language's main servers, its first one and the first that serves all its projects (clangd
    // after sourcekit-lsp), are replaced by nothing but their fallbacks. The others only add to them.
    for l in langs {
        let servers = &l.language_servers;
        for main in servers.first().into_iter().chain(servers.iter().find(|s| !s.require_root_marker)) {
            if let Some(u) = map.get_mut(&main.name).filter(|u| u.alternatives.is_empty()) {
                u.alternatives = vec![main.name.clone()];
            }
        }
    }
    map
}

/// Extracts the first version-looking token (`1.2.3`, `v0.16.1`, `2024-12-18`) from tool output.
pub fn parse_version(text: &str) -> Option<String> {
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')' | '"' | '\'' | ';')) {
        let t = token.trim_start_matches(['v', 'V']).trim_end_matches(['.', ':']);
        let t = t.strip_prefix("version").unwrap_or(t);
        if t.starts_with(|c: char| c.is_ascii_digit())
            && t.contains(['.', '-'])
            && t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+' | '_'))
            && t.chars().filter(|c| c.is_ascii_digit()).count() >= 2
        {
            return Some(t.to_string());
        }
    }
    None
}

/// A Windows App Execution Alias (`%LOCALAPPDATA%\Microsoft\WindowsApps\python.exe`).
fn is_app_execution_alias(path: &Path) -> bool {
    path.parent().and_then(Path::file_name).is_some_and(|d| d.eq_ignore_ascii_case("WindowsApps"))
}

/// A tool whose "command" is a plugin jar (e.g. a jdtls bundle) rather than an executable.
fn is_bundle(command: &str) -> bool {
    command.ends_with(".jar")
}

/// Path of an app-provided or installed plugin jar. Embedded jars are materialized on demand.
pub fn managed_bundle(app_data: &Path, name: &str) -> Option<PathBuf> {
    let spec = registry::find(name)?;
    if matches!(spec.method, Method::Bundled { .. }) {
        return bundled::install(&tools_dir(app_data), spec).ok();
    }
    let jar = spec.commands.first().filter(|c| is_bundle(c))?;
    let path = tools_dir(app_data).join(spec.name).join("bin").join(jar);
    path.is_file().then_some(path)
}

/// The `location` of the npm tsserver plugin `name` (the folder holding its `node_modules`),
/// when the package is installed at the registry's pinned version.
pub fn managed_npm_plugin(app_data: &Path, name: &str) -> Option<PathBuf> {
    let spec = registry::find(name)?;
    let root = tools_dir(app_data);
    npm_plugin_version(&root, spec)?.1.then_some(root)
}

/// The installed version of an npm plugin's package, and whether it is the pinned one
/// (any version when unpinned). `None` for other tools or when it is not installed.
fn npm_plugin_version(root: &Path, spec: &ToolSpec) -> Option<(String, bool)> {
    let (ToolKind::Plugin, Method::Npm { packages }) = (spec.kind, spec.method) else { return None };
    let pkg = npm_name(packages[0]);
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("node_modules").join(pkg).join("package.json")).ok()?).ok()?;
    let version = json.get("version")?.as_str()?.to_string();
    let pinned = packages[0].get(pkg.len() + 1..).is_none_or(|pin| pin == version);
    Some((version, pinned))
}

type BeforeReplace = std::sync::Arc<dyn Fn(&Path) + Send + Sync>;
/// Looks up a command the search path doesn't have (see [`Tools::with_locator`]).
type Locator = std::sync::Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;

/// Installer and detector over one tools directory.
#[derive(Clone)]
pub struct Tools {
    root: PathBuf,
    /// Search path for system tools (excludes our own dirs).
    system_path: OsString,
    /// `PATH` handed to installer child processes.
    child_path: OsString,
    platform: Platform,
    /// Executables chosen in settings, by command.
    custom: BTreeMap<String, PathBuf>,
    /// Executables found outside the search path (app bundles), by command.
    found: BTreeMap<String, PathBuf>,
    runtime_commands: BTreeMap<String, PathBuf>,
    runtime_env: BTreeMap<String, String>,
    version_timeout: Duration,
    /// How long one `npm view` of an update check may take.
    npm_view_timeout: Duration,
    /// The project the tools are used for: tools that install into "the active runtime" (gems) run here,
    /// so a version manager picks the project's Ruby.
    work_dir: Option<PathBuf>,
    vue_version: Option<String>,
    /// Tools › Download sources: the mirror prefix and its fallback behaviour.
    downloads: ToolDownloadSettings,
    /// Runs just before an install replaces a tool's folder (see [`Self::with_before_replace`]).
    before_replace: Option<BeforeReplace>,
    /// Finds commands the way their users do when they are not on the search path.
    locator: Option<Locator>,
}

impl Tools {
    /// Tools under `<app_data>/tools` using [`ide_core::tool_path::search_path`].
    pub fn new(app_data: &Path) -> Self {
        Self::with_paths(tools_dir(app_data), ide_core::tool_path::search_path(), Platform::current())
    }

    pub fn with_paths(root: PathBuf, search_path: OsString, platform: Platform) -> Self {
        let ours = bin_dirs_in(&root, platform);
        let system: Vec<PathBuf> = std::env::split_paths(&search_path).filter(|d| !ours.contains(d)).collect();
        let system_path = std::env::join_paths(&system).unwrap_or_default();
        let child_path = std::env::join_paths(ours.iter().chain(system.iter())).unwrap_or_default();
        Self {
            root,
            system_path,
            child_path,
            platform,
            custom: BTreeMap::new(),
            found: BTreeMap::new(),
            runtime_commands: BTreeMap::new(),
            runtime_env: BTreeMap::new(),
            version_timeout: Duration::from_secs(4),
            npm_view_timeout: Duration::from_secs(60),
            work_dir: None,
            vue_version: None,
            downloads: ToolDownloadSettings::default(),
            before_replace: None,
            locator: None,
        }
    }

    /// [`Self::downloads`] from Tools › Download sources.
    pub fn with_downloads(mut self, downloads: ToolDownloadSettings) -> Self {
        self.downloads = downloads;
        self
    }

    /// Applies the project's SDKs to prerequisite lookup, probes and installer children.
    pub fn with_runtime(mut self, commands: BTreeMap<String, PathBuf>, env: BTreeMap<String, String>) -> Self {
        self.runtime_commands = commands;
        self.runtime_env = env;
        self
    }

    fn for_method(&self, method: Method) -> Self {
        let commands: &[&str] = match method {
            Method::Go { .. } => &["go"],
            Method::Npm { .. } => &["node"],
            Method::Gem { .. } | Method::GemActive { .. } => &["ruby"],
            Method::PipVenv { .. } | Method::PipUser { .. } | Method::PipTarget { .. } => &["python"],
            _ => &[],
        };
        let mut runtime = self.clone();
        runtime.runtime_commands.retain(|name, _| commands.contains(&name.as_str()));
        runtime.runtime_env.retain(|name, _| name == "GOROOT" && commands.contains(&"go"));
        let dirs: Vec<PathBuf> =
            runtime.runtime_commands.values().filter_map(|p| p.parent().map(Path::to_path_buf)).collect();
        runtime.system_path =
            std::env::join_paths(dirs.iter().cloned().chain(std::env::split_paths(&self.system_path)))
                .unwrap_or_else(|_| self.system_path.clone());
        runtime.child_path = std::env::join_paths(dirs.iter().cloned().chain(std::env::split_paths(&self.child_path)))
            .unwrap_or_else(|_| self.child_path.clone());
        runtime
    }

    /// Reports the executables chosen in settings (command → path) as the tools' location.
    pub fn with_custom_paths(mut self, custom: BTreeMap<String, PathBuf>) -> Self {
        self.custom = custom;
        self
    }

    /// Reports executables located outside the search path (command → path) as on the PATH.
    pub fn with_found_paths(mut self, found: BTreeMap<String, PathBuf>) -> Self {
        self.found = found;
        self
    }

    /// Reports what `locator` finds for a command missing from the search path as on the PATH, as
    /// the command's users find it (lldb-dap through Xcode's `xcrun`). It runs while the tools are
    /// listed, off the caller's thread.
    pub fn with_locator(mut self, locator: impl Fn(&str) -> Option<PathBuf> + Send + Sync + 'static) -> Self {
        self.locator = Some(std::sync::Arc::new(locator));
        self
    }

    /// [`Self::which`], then the executables found outside the search path.
    fn which_or_found(&self, cmd: &str) -> Option<PathBuf> {
        self.which(cmd)
            .or_else(|| self.found.get(cmd).cloned())
            .or_else(|| self.locator.as_ref().and_then(|locate| locate(cmd)))
    }

    /// Runs per-project installs (see [`registry::Method::GemActive`]) in `dir`.
    pub fn with_work_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.work_dir = dir.filter(|d| d.is_dir());
        self
    }

    /// Called with a tool's folder just before an install changes it: after a release
    /// download has finished, or before an installer that writes in place starts. The host
    /// stops the language servers running from it there (Windows keeps their files locked).
    pub fn with_before_replace(mut self, hook: impl Fn(&Path) + Send + Sync + 'static) -> Self {
        self.before_replace = Some(std::sync::Arc::new(hook));
        self
    }

    fn before_replace(&self, dir: &Path) {
        if let Some(hook) = &self.before_replace {
            hook(dir);
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn http(&self) -> IdeResult<Http> {
        Ok(Http::new(&self.system_path)?.https_only().with_gh_from(&self.child_path))
    }

    /// [`Tools::command`] in the project directory.
    fn command_in_project(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = self.command(program);
        if let Some(dir) = &self.work_dir {
            cmd.current_dir(dir);
        }
        cmd
    }

    fn which(&self, cmd: &str) -> Option<PathBuf> {
        if let Some(path) = self.runtime_commands.get(cmd) {
            return path.is_file().then(|| path.clone());
        }
        ide_core::tool_path::find_command(cmd, &self.system_path, &self.root)
    }

    /// A command [`Self::method_missing`] found when the install began; it may be gone by now.
    fn required(&self, cmd: &str) -> IdeResult<PathBuf> {
        self.which(cmd).ok_or_else(|| IdeError::unavailable(format!("{cmd} not found")))
    }

    fn required_python(&self) -> IdeResult<PathBuf> {
        self.python().ok_or_else(|| IdeError::unavailable("python3 not found"))
    }

    fn which_any(&self, cmds: &[&str]) -> Option<PathBuf> {
        cmds.iter().find_map(|c| self.which(c))
    }

    fn command(&self, program: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = Command::new(program);
        ide_core::process::prepare(&mut cmd).envs(&self.runtime_env).env("PATH", &self.child_path);
        cmd
    }

    /// `python` started in an empty private directory: Python puts the working directory
    /// first on `sys.path` for `-c` / `-m`, and the IDE's own (inherited from wherever it
    /// was launched, e.g. a project) could hold modules that shadow the standard library,
    /// pip or the tool being probed. Not `-I`: that also hides `pip install --user` packages.
    fn python_command(&self, python: impl AsRef<std::ffi::OsStr>) -> Command {
        let mut cmd = self.command(python);
        let dir = self.root.join(".python-cwd");
        if std::fs::create_dir_all(&dir).is_ok() {
            cmd.current_dir(dir);
        }
        cmd
    }

    /// `python` prepared like [`Self::rope_command`], to run a script with a given interpreter.
    pub fn script_command(&self, python: impl AsRef<std::ffi::OsStr>) -> Command {
        self.python_command(python)
    }

    /// The Python of the pylsp-rope environment (the managed one, or the one beside a `pylsp`
    /// on `PATH`), started to run a script that imports rope.
    pub fn rope_command(&self) -> IdeResult<Command> {
        let managed = registry::find("pylsp")
            .and_then(|spec| managed_bin_dir(&self.root, spec, self.platform))
            .and_then(|dir| self.exe_in(&dir, "python"));
        let beside = || {
            let pylsp = std::fs::canonicalize(self.which("pylsp")?).ok()?;
            self.exe_in(pylsp.parent()?, "python")
        };
        let python = managed.or_else(beside).ok_or_else(|| IdeError::missing_tool("pylsp"))?;
        Ok(self.python_command(python))
    }

    /// The machine's own Python, for a helper script that needs only the standard library.
    pub fn system_python(&self) -> Option<PathBuf> {
        self.python()
    }

    /// The interpreter that installs and probes Python tools. Windows installs `python.exe`
    /// and the `py` launcher, not `python3.exe`; its `WindowsApps` entries are App Execution
    /// Aliases that only open the Store unless the Store's Python is installed, so they count
    /// only when they run.
    fn python(&self) -> Option<PathBuf> {
        if self.runtime_commands.contains_key("python") {
            return self.which("python");
        }
        if self.platform.os != Os::Windows {
            return self.which_any(&["python3", "python"]);
        }
        ["python", "py", "python3"]
            .into_iter()
            .flat_map(|command| {
                std::env::split_paths(&self.system_path).filter_map(move |dir| {
                    if dir.as_os_str().is_empty() {
                        return None;
                    }
                    let search = std::env::join_paths([dir]).ok()?;
                    ide_core::tool_path::find_command(command, &search, &self.root)
                })
            })
            .find(|p| {
                !is_app_execution_alias(p) || {
                    let mut c = self.python_command(p);
                    c.arg("--version");
                    run_quiet(c, PROBE_TIMEOUT).is_some_and(|(ok, _)| ok)
                }
            })
    }

    /// Executable `cmd` inside `dir`, honouring Windows suffixes.
    fn exe_in(&self, dir: &Path, cmd: &str) -> Option<PathBuf> {
        let candidates: Vec<String> = if self.platform.os == Os::Windows {
            ["exe", "cmd", "bat"].iter().map(|e| format!("{cmd}.{e}")).chain([cmd.to_string()]).collect()
        } else {
            vec![cmd.to_string()]
        };
        candidates.into_iter().map(|c| dir.join(c)).find(|p| p.is_file())
    }

    fn manifest(&self, name: &str) -> Option<Manifest> {
        let dir = self.root.join(name);
        let bytes = std::fs::read(dir.join(MANIFEST)).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn write_manifest(&self, name: &str, m: &Manifest) -> IdeResult<()> {
        let dir = self.root.join(name);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(MANIFEST), serde_json::to_vec_pretty(m).unwrap_or_default())?;
        Ok(())
    }

    fn npm_package_version(&self, pkg: &str) -> Option<String> {
        let json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(self.root.join("node_modules").join(pkg).join("package.json")).ok()?)
                .ok()?;
        json.get("version")?.as_str().map(String::from)
    }

    /// Whether an installed npm tool other than `tool` also installs `package`.
    fn npm_dependency_in_use(&self, tool: &str, package: &str) -> bool {
        TOOLS.iter().any(|t| match t.method {
            Method::Npm { packages } if t.name != tool => {
                packages.iter().skip(1).any(|p| npm_name(p) == package)
                    && self.npm_package_version(npm_name(packages[0])).is_some()
            }
            _ => false,
        })
    }

    fn query_version(&self, spec: &ToolSpec, found: &Path) -> Option<String> {
        let (cmd, args) = spec.version?;
        let sibling = found.parent().and_then(|d| self.exe_in(d, cmd));
        let program = sibling.or_else(|| self.which(cmd))?;
        let mut c = self.command(program);
        c.args(args);
        let (ok, out) = run_quiet(c, self.version_timeout)?;
        if !ok {
            return None;
        }
        parse_version(&out)
    }

    /// The installer that owns this tool: a managed copy is refreshed and removed by the
    /// fallback that made it, even if the primary installer has appeared since.
    fn install_method(&self, spec: &ToolSpec) -> Method {
        let Some(fallback) = spec.fallback else { return spec.method };
        let managed = managed_bin_dir(&self.root, spec, self.platform)
            .and_then(|dir| self.exe_in(&dir, spec.commands[0]))
            .is_some();
        if managed || self.method_missing(spec.method).is_some() { fallback } else { spec.method }
    }

    /// [`Method::label`], naming the installer that will actually run: a virtualenv is
    /// made with uv when it is on `PATH` (see `install_venv`).
    fn method_label(&self, method: Method) -> &'static str {
        match method {
            Method::PipVenv { .. } if self.which("uv").is_some() => "uv (virtualenv)",
            m => m.label(),
        }
    }

    /// Requirement check for installing `spec` right now.
    fn unavailable_reason(&self, spec: &ToolSpec) -> Option<String> {
        // Where netcoredbg has no prebuilt download, say how to get it instead of "no release asset".
        let (os, arch) = (self.platform.os, self.platform.arch);
        if spec.name == "netcoredbg"
            && let Some(why) = ide_core::tool_path::netcoredbg_no_prebuilt(
                os == Os::Mac && arch == Arch::X64,
                os == Os::Windows && arch == Arch::Arm64,
            )
        {
            return Some(why);
        }
        self.method_missing(self.install_method(spec))
            .or_else(|| spec.needs.iter().find(|(cmd, _)| self.which(cmd).is_none()).map(|(_, why)| why.to_string()))
    }

    /// What the install method itself lacks (npm, a build for this platform, …).
    fn method_missing(&self, method: Method) -> Option<String> {
        let need = |ok: bool, msg: &str| (!ok).then(|| msg.to_string());
        match method {
            Method::Bundled { .. } => None,
            Method::Rustup { .. } => need(self.which("rustup").is_some(), "rustup is required (https://rustup.rs)"),
            Method::Npm { .. } => need(
                self.which_any(&["npm", "pnpm"]).is_some(),
                "npm or pnpm is required: install Node.js (https://nodejs.org)",
            ),
            Method::Go { .. } => need(self.which("go").is_some(), "Go is required (https://go.dev/dl)"),
            Method::Gem { .. } | Method::GemActive { .. } => {
                need(self.which("gem").is_some(), "Ruby is required (https://www.ruby-lang.org)")
            }
            Method::DotnetTool { .. } => {
                need(self.which("dotnet").is_some(), ".NET SDK is required (https://dotnet.microsoft.com/download)")
            }
            Method::PipVenv { .. } => need(
                self.which("uv").is_some() || self.python().is_some(),
                "Python 3 or uv is required (https://www.python.org)",
            ),
            Method::PipUser { .. } | Method::PipTarget { .. } => {
                need(self.python().is_some(), "Python 3 is required (https://www.python.org)")
            }
            Method::Release { assets, .. } => {
                let p = self.platform;
                // Apple silicon also runs x64 builds (Rosetta); an Intel Mac runs no arm64 one.
                let rosetta = p.os == Os::Mac && p.arch == Arch::Arm64;
                let has_rule = assets.iter().any(|r| r.os == p.os && (r.arch.is_none_or(|a| a == p.arch) || rosetta));
                if !has_rule {
                    return Some(format!("No prebuilt release for {:?} {:?}", p.os, p.arch));
                }
                need(self.which("curl").is_some(), "curl is required to download tools")
            }
        }
    }

    fn vue_release(&self) -> &str {
        vue::release(self.work_dir.as_deref(), &self.downloads.vue_language_server_version)
    }

    fn for_tool(&self, spec: &ToolSpec) -> Self {
        let mut tools = self.for_method(spec.method);
        if spec.name == vue::SERVER && self.vue_version.is_none() {
            let release = self.vue_release();
            if release != "latest" {
                tools.root = vue::managed_prefix(&tools.root, release);
                tools.vue_version = Some(release.to_owned());
            }
        }
        tools
    }

    fn install_key(&self, name: &str) -> String {
        self.vue_version.as_ref().map_or_else(|| name.to_owned(), |release| format!("{name}@{release}"))
    }

    fn info_for(&self, name: &str, usage: Option<&Usage>) -> Option<ToolInfo> {
        match registry::find(name) {
            Some(spec) => self.for_tool(spec).info_for_runtime(name, usage),
            None => self.info_for_runtime(name, usage),
        }
    }

    fn info_for_runtime(&self, name: &str, usage: Option<&Usage>) -> Option<ToolInfo> {
        let spec = registry::find(name);
        let languages = usage.map(|u| u.languages.clone()).unwrap_or_default();
        let install_hint = usage.and_then(|u| u.install_hint.clone());
        let env_ok = usage.is_none_or(|u| self.required_env_set(u));
        let mut info = if let Some(spec) = spec {
            let (status, path, version) = self.detect(spec);
            let unavailable_reason = self.unavailable_reason(spec);
            let bundled = matches!(spec.method, Method::Bundled { .. });
            let can_uninstall = status == ToolStatus::Installed && !bundled;
            let info = ToolInfo {
                name: spec.name.to_string(),
                display_name: spec.display.to_string(),
                kind: spec.kind,
                command: usage.and_then(|u| u.command.clone()).unwrap_or_else(|| spec.commands[0].to_string()),
                languages,
                status,
                path: path.map(Into::into),
                version,
                install_method: Some(self.method_label(self.install_method(spec)).to_string()),
                can_install: unavailable_reason.is_none() && !bundled,
                unavailable_reason,
                can_uninstall,
                install_hint,
                homepage: Some(spec.homepage.to_string()),
                custom_error: None,
                default_args: usage.map(|u| u.args.clone()).unwrap_or_default(),
                default_initialization_options: usage.and_then(|u| u.initialization_options.clone()),
                alternatives: usage.map(|u| u.alternatives.clone()).unwrap_or_default(),
                companion: usage.is_some_and(|u| u.companion),
            };
            self.apply_custom(info, Some(spec))
        } else {
            let u = usage?;
            let command = u.command.clone()?;
            let path = self.which_or_found(&command);
            let info = ToolInfo {
                name: name.to_string(),
                display_name: name.to_string(),
                kind: u.kind.unwrap_or(ToolKind::LanguageServer),
                status: if path.is_some() { ToolStatus::OnPath } else { ToolStatus::Missing },
                command,
                languages,
                path: path.map(Into::into),
                version: None,
                install_method: None,
                can_install: false,
                unavailable_reason: None,
                can_uninstall: false,
                install_hint,
                homepage: None,
                custom_error: None,
                default_args: u.args.clone(),
                default_initialization_options: u.initialization_options.clone(),
                alternatives: u.alternatives.clone(),
                companion: u.companion,
            };
            self.apply_custom(info, None)
        };
        if !env_ok {
            return Some(ToolInfo { status: ToolStatus::Missing, path: None, version: None, ..info });
        }
        if info.status == ToolStatus::Missing
            && info.custom_error.is_none()
            && let Some(release) = &self.vue_version
        {
            info.install_hint = Some(vue::install_hint(release));
        }
        Some(info)
    }

    fn required_env_set(&self, u: &Usage) -> bool {
        u.requires_env.iter().all(|key| match u.env.get(key) {
            Some(value) => !value.is_empty(),
            None => match &self.work_dir {
                Some(root) => ide_core::process::host_var_os_in(root, key).is_some_and(|v| !v.is_empty()),
                None => ide_core::process::host_var_os(key).is_some_and(|v| !v.is_empty()),
            },
        })
    }

    /// Overrides the detected location with the executable chosen in settings.
    fn apply_custom(&self, mut info: ToolInfo, spec: Option<&ToolSpec>) -> ToolInfo {
        let Some(path) = self.custom.get(&info.command) else { return info };
        if !path.is_file() {
            info.status = ToolStatus::Missing;
            info.custom_error = Some(format!("{} does not exist", path.display()));
            info.path = None;
            info.version = None;
            return info;
        }
        info.version = spec.and_then(|spec| {
            let (cmd, args) = spec.version?;
            // The version command is the tool itself, whatever the chosen file is called.
            let program =
                if cmd == spec.commands[0] { path.clone() } else { path.parent().and_then(|d| self.exe_in(d, cmd))? };
            let mut c = self.command(program);
            c.args(args);
            let (ok, out) = run_quiet(c, self.version_timeout)?;
            if ok { parse_version(&out) } else { None }
        });
        info.status = ToolStatus::Custom;
        info.path = Some(path.clone().into());
        info
    }

    fn detect(&self, spec: &ToolSpec) -> (ToolStatus, Option<PathBuf>, Option<String>) {
        if let Method::Bundled { version, .. } = spec.method {
            return match bundled::install(&self.root, spec) {
                Ok(path) => (ToolStatus::Installed, Some(path), Some(version.to_owned())),
                Err(_) => (ToolStatus::Missing, None, None),
            };
        }
        if let (ToolKind::Plugin, Method::Npm { packages }) = (spec.kind, spec.method) {
            return match npm_plugin_version(&self.root, spec) {
                Some((version, true)) => (
                    ToolStatus::Installed,
                    Some(self.root.join("node_modules").join(npm_name(packages[0]))),
                    Some(version),
                ),
                _ => (ToolStatus::Missing, None, None),
            };
        }
        let main = spec.commands[0];
        let managed = managed_bin_dir(&self.root, spec, self.platform).and_then(|d| self.exe_in(&d, main));
        if let Some(path) = managed {
            let version = match spec.method {
                Method::Npm { packages } => self.npm_package_version(npm_name(packages[0])),
                _ => self.manifest(spec.name).and_then(|m| m.version),
            }
            .or_else(|| self.query_version(spec, &path));
            // Another version than the pinned one is offered again, as a plugin's is.
            if let Method::Npm { packages } = spec.method
                && npm_exact_version(packages[0]).is_some_and(|pin| version.as_deref() != Some(pin))
            {
                return (ToolStatus::Missing, None, None);
            }
            return (ToolStatus::Installed, Some(path), version);
        }
        if self.vue_version.is_some() {
            return (ToolStatus::Missing, None, None);
        }
        match self.install_method(spec) {
            Method::Rustup { .. } => {
                let Some(path) = self.which(main) else { return (ToolStatus::Missing, None, None) };
                // The rustup proxy exists even without the component; it only answers when installed
                // for the toolchain the project selects (`rust-toolchain.toml`).
                let mut c = self.command_in_project(&path);
                c.arg("--version");
                match run_quiet(c, PROBE_TIMEOUT) {
                    Some((true, out)) => (ToolStatus::Installed, Some(path), parse_version(&out)),
                    _ => (ToolStatus::Missing, None, None),
                }
            }
            Method::PipTarget { module, .. } => {
                let lib = python_lib_dir(&self.root, spec.name);
                if lib.join(module).join("__init__.py").is_file() {
                    let version = self.manifest(spec.name).and_then(|m| m.version);
                    return (ToolStatus::Installed, Some(lib), version);
                }
                // Importable by the default interpreter (pip install --user / a system package).
                let Some(python) = self.python() else { return (ToolStatus::Missing, None, None) };
                let mut c = self.python_command(&python);
                c.args(["-c", &format!("import {module}; print({module}.__version__)")]);
                match run_quiet(c, PROBE_TIMEOUT) {
                    Some((true, out)) => (ToolStatus::OnPath, Some(python), parse_version(&out)),
                    _ => (ToolStatus::Missing, None, None),
                }
            }
            Method::PipUser { module, .. } => {
                let Some(python) = self.python() else { return (ToolStatus::Missing, None, None) };
                let mut c = self.python_command(&python);
                c.args(["-c", &format!("import {module}; print({module}.__version__)")]);
                match run_quiet(c, PROBE_TIMEOUT) {
                    Some((true, out)) => (ToolStatus::Installed, Some(python), parse_version(&out)),
                    _ => (ToolStatus::Missing, None, None),
                }
            }
            Method::GemActive { gem } => {
                // Installed for the Ruby active in the project, not merely a shim of some other version's.
                let Some(gem_cmd) = self.which("gem") else { return (ToolStatus::Missing, None, None) };
                let mut c = self.command_in_project(&gem_cmd);
                c.args(["list", "--exact", gem]);
                match run_quiet(c, QUERY_TIMEOUT) {
                    Some((true, out)) if out.contains(&format!("{gem} (")) => {
                        // Homebrew's Ruby keeps its gem bindir off PATH: ask the Ruby where it is.
                        match self.gem_executable(main) {
                            Some(path) => (ToolStatus::OnPath, Some(path), parse_version(&out)),
                            None => (ToolStatus::Missing, None, None),
                        }
                    }
                    _ => (ToolStatus::Missing, None, None),
                }
            }
            _ => match self.which_or_found(main) {
                Some(path) => {
                    let version = self.query_version(spec, &path);
                    (ToolStatus::OnPath, Some(path), version)
                }
                None => (ToolStatus::Missing, None, None),
            },
        }
    }

    /// Status of every registry tool plus every other server / adapter the
    /// language definitions mention, sorted by display name.
    pub fn list(&self, langs: &[LanguageConfig]) -> Vec<ToolInfo> {
        let usage = usages(langs);
        let mut names: Vec<String> = TOOLS.iter().map(|t| t.name.to_string()).collect();
        for name in usage.keys() {
            if !names.contains(name) {
                names.push(name.clone());
            }
        }
        self.statuses(&names, &usage)
    }

    /// [`Self::list`] for `names` only, without probing the other tools. Unknown names are left out.
    pub fn list_named(&self, names: &[String], langs: &[LanguageConfig]) -> Vec<ToolInfo> {
        self.statuses(names, &usages(langs))
    }

    fn statuses(&self, names: &[String], usage: &BTreeMap<String, Usage>) -> Vec<ToolInfo> {
        let next = AtomicUsize::new(0);
        let results: Mutex<Vec<ToolInfo>> = Mutex::new(Vec::with_capacity(names.len()));
        std::thread::scope(|s| {
            for _ in 0..names.len().min(8) {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(name) = names.get(i) else { break };
                        if let Some(info) = self.info_for(name, usage.get(name)) {
                            results.lock().push(info);
                        }
                    }
                });
            }
        });
        let mut out = results.into_inner();
        out.sort_by_key(|a| a.display_name.to_lowercase());
        out
    }

    pub fn info(&self, name: &str, langs: &[LanguageConfig]) -> IdeResult<ToolInfo> {
        let usage = usages(langs);
        self.info_for(name, usage.get(name)).ok_or_else(|| IdeError::not_found(format!("unknown tool `{name}`")))
    }
}

#[cfg(test)]
mod tests;
