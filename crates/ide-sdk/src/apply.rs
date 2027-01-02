//! Applying the selected interpreters / toolchains (`languages.*` settings) to
//! language servers, run configurations and terminals.

mod gradle;
mod java;
mod maven;
mod run;
mod typescript;
pub(crate) use gradle::{add_gradle_installations, is_gradle_build, resolve_gradle_command};
pub use gradle::{
    add_gradle_toolchain_env, configure_gradle_classpath, configure_gradle_import, configure_gradle_runtime,
    configure_gradle_toolchains, configure_kotlin_gradle_jvm, gradle_build_env, gradle_command, gradle_env,
    gradle_jdk_to_download, hold_gradle_import_without_toolchain, missing_gradle_toolchain,
    refresh_buildship_toolchain_args,
};
#[cfg(test)]
pub(crate) use gradle::{gradle_distribution_version, gradle_import_env, jdtls_gradle_command, kotlin_gradle_jvm};
pub use java::{
    SERIAL_VERSION_INSPECTION, chose_java_analyzer, configure_java_analyzer_exclusions,
    configure_java_analyzer_hard_wrap, configure_java_analyzer_libraries, configure_java_compiler,
    configure_java_compiler_with_level, effective_java_language_level, jdbc_jdks, jdtls_jdk, maven_build_env,
    maven_jdk, module_jdk, project_jdk,
};
#[cfg(test)]
pub(crate) use maven::{MVN, maven_user_settings_for_m2e_in, settings_repository, with_local_repository};
pub(crate) use maven::{
    add_maven_options, configured_maven, default_maven_repository_in, generated_maven_goal, m2e_user_settings,
    maven_goal_prefix, maven_option_flag, maven_option_groups, maven_user_settings, plain_maven,
};
pub use maven::{
    apply_maven_env, configure_maven_import, configure_maven_sources, default_maven_repository, maven_command,
    maven_global_settings, maven_local_repository, maven_local_repository_in, maven_options,
    maven_user_settings_for_java_analyzer, maven_user_settings_for_m2e, mvnd_command, prepare_maven_run,
    prepare_maven_run_in, project_maven_repository, sbt_command,
};
pub(crate) use run::{apply_java_home, java_home_is_derived};
pub use run::{
    apply_to_run_configs, apply_to_run_configs_in, conda_env_prefix, is_python_command, run_target,
    terminal_activation, without_derived, without_derived_in,
};
pub(crate) use typescript::{
    configure_angular, configure_vue_typescript, native_tsdk_in, push_global_plugin, tsdk_in, vue_plugin_package,
    vue_tsdk_compatible, workspace_tsdk_in,
};
pub use typescript::{
    configure_css_modules, configure_path_aliases, configure_styled, configure_tsconfig_plugins,
    configure_vue_module_resolution, drop_css_modules_route, native_tsdk, native_tsdk_with_trust, tsdk,
    tsdk_with_trust,
};
mod terminal;
pub use terminal::apply_terminal_sdks;

use crate::discover::{project_venv_python, workspace_tsdk};
use crate::exec::{path_with, search_path, which};
use crate::languages::javascript::npm::{has_ts_api, native_typescript, own_typescript};
use crate::{bin_dir, exe, venv_of};
use crate::{
    godot,
    languages::javascript::{angular, astro, svelte, vue},
    pinned,
};
pub use ide_core::json::merge;
use ide_core::json::object_at;
use ide_core::settings::{
    DependencyScope, InspectionLevel, InspectionSettings, LanguageServerSettings, ProjectLibrary, Settings, TsServerLog,
};
use ide_core::version_managers::Tool;
use ide_core::{IdeError, IdeResult};
use ide_language::{LanguageConfig, LanguageServerConfig};
use ide_run::RunConfig;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

fn non_empty(s: &str) -> Option<&str> {
    let s = s.trim();
    (!s.is_empty()).then_some(s)
}

/// Resolves `~/` and project-relative paths of a setting.
pub fn setting_path(root: &Path, s: &str) -> Option<PathBuf> {
    let s = non_empty(s)?;
    let p = match s.strip_prefix("~/") {
        Some(rest) => crate::home_dir()?.join(rest),
        None => PathBuf::from(s),
    };
    Some(if p.is_absolute() { p } else { root.join(p) })
}

/// Whether the TOML `file` has the dotted `table` (`tool.ruff`).
pub fn toml_has_table(file: &Path, table: &str) -> bool {
    let Ok(text) = std::fs::read_to_string(file) else { return false };
    let Ok(value) = toml::from_str::<toml::Value>(&text) else { return false };
    table.split('.').try_fold(&value, |value, key| value.get(key)).is_some_and(toml::Value::is_table)
}

/// The Ruff configuration file selected by `languages.ruff.configurationDirectory`.
/// A file can be chosen directly; a directory resolves `ruff.toml`, `.ruff.toml`,
/// then a `pyproject.toml` containing `[tool.ruff]`.
pub fn ruff_configuration(root: &Path, configured: &str) -> IdeResult<Option<PathBuf>> {
    let Some(path) = setting_path(root, configured) else { return Ok(None) };
    if path.is_file() {
        return Ok(Some(path));
    }
    if !path.is_dir() {
        return Err(IdeError::invalid(format!("Ruff configuration path does not exist: {}", path.display())));
    }
    for name in ["ruff.toml", ".ruff.toml"] {
        let file = path.join(name);
        if file.is_file() {
            return Ok(Some(file));
        }
    }
    let pyproject = path.join("pyproject.toml");
    if toml_has_table(&pyproject, "tool.ruff") {
        return Ok(Some(pyproject));
    }
    Err(IdeError::invalid(format!(
        "Ruff configuration directory has no ruff.toml, .ruff.toml, or pyproject.toml with [tool.ruff]: {}",
        path.display()
    )))
}

/// The project interpreter: the configured one, else a project virtualenv
/// (`.venv`, `venv`, …) or pixi environment (`.pixi/envs/<env>`) in the project
/// root, else the project's Pipenv environment, else its `default` Hatch environment,
/// else the Python the project pins for mise / asdf. A configured interpreter whose executable is gone (uninstalled,
/// moved) is skipped like PyCharm's "Invalid" SDKs, so runs fall back instead of
/// failing on a dead path.
/// `None` when the project interpreter is a run target's (see [`crate::container_python`]).
pub fn python_interpreter(root: &Path, s: &Settings) -> Option<PathBuf> {
    if s.languages.python.run_target().is_some() {
        return None;
    }
    setting_path(root, &s.languages.python.interpreter)
        .filter(|p| p.is_file())
        .or_else(|| project_venv_python(root))
        .or_else(|| pinned::pinned_python(root))
}

/// An absolute or `~/` path from the settings; `None` for anything else.
pub fn absolute_setting_path(s: &str) -> Option<PathBuf> {
    setting_path(Path::new(""), s).filter(|p| p.is_absolute())
}

/// Why a folder added to an interpreter's paths stays off the import path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UserPathProblem {
    /// Not an existing folder.
    Missing,
    /// Not absolute or `~/`, or it holds the separator of `PYTHONPATH`.
    Invalid,
}

/// A folder added to an interpreter's paths (All Interpreters › Show Paths), as it goes on the
/// import path.
pub fn user_path(s: &str) -> Result<PathBuf, UserPathProblem> {
    let path = absolute_setting_path(s).ok_or(UserPathProblem::Invalid)?;
    // `PYTHONPATH` cannot hold a path with its separator in it: joining would fail every launch.
    if std::env::join_paths([&path]).is_err() {
        return Err(UserPathProblem::Invalid);
    }
    if !path.is_dir() {
        return Err(UserPathProblem::Missing);
    }
    Ok(path)
}

/// Whether the settings key `key` names the interpreter `python`. Paths are compared as
/// written, not through symlinks: a virtualenv's `python` links to its base interpreter, and
/// the two are different interpreters.
fn names_interpreter(key: &str, python: &Path) -> bool {
    let Some(key) = absolute_setting_path(key) else { return false };
    if cfg!(windows) {
        let fold = |p: &Path| p.to_string_lossy().replace('\\', "/").to_lowercase();
        fold(&key) == fold(python)
    } else {
        key == python
    }
}

/// The folders the user added to `python`'s paths that can be imported from.
pub fn interpreter_user_paths(python: &Path, s: &Settings) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for (interpreter, paths) in &s.languages.python.interpreter_paths {
        if !names_interpreter(interpreter, python) {
            continue;
        }
        for path in paths.iter().filter_map(|p| user_path(p).ok()) {
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

/// The interpreter a Python language server started for `server_root` analyses with: that
/// folder's own virtualenv unless an interpreter is configured, else the project interpreter.
pub fn python_server_interpreter(root: &Path, server_root: &Path, s: &Settings) -> Option<PathBuf> {
    project_venv_python(server_root)
        .filter(|_| non_empty(&s.languages.python.interpreter).is_none())
        .or_else(|| python_interpreter(root, s))
}

/// An explicit project interpreter wins; otherwise use the closest virtualenv to the file.
pub fn python_interpreter_near(root: &Path, near: Option<&Path>, s: &Settings) -> Option<PathBuf> {
    if s.languages.python.run_target().is_some() {
        return None;
    }
    if let Some(python) = setting_path(root, &s.languages.python.interpreter).filter(|p| p.is_file()) {
        return Some(python);
    }
    let near = near.filter(|dir| dir.starts_with(root)).unwrap_or(root);
    near.ancestors()
        .take_while(|dir| dir.starts_with(root))
        .find_map(project_venv_python)
        .or_else(|| pinned::pinned_python(near))
}

/// The project Ruby: the configured one, else the `.ruby-version` / mise / asdf
/// install, else `ruby` on PATH.
pub fn ruby_interpreter(root: &Path, s: &Settings) -> Option<PathBuf> {
    setting_path(root, &s.languages.ruby.interpreter).or_else(|| crate::ruby::project_ruby(root))
}

/// The configured `node` executable's directory, else the `bin` of the Node.js the
/// project pins for mise / asdf, nvm, fnm or Volta.
pub fn node_dir(root: &Path, s: &Settings) -> Option<PathBuf> {
    match setting_path(root, &s.languages.node.interpreter) {
        Some(p) => p.parent().map(Path::to_path_buf),
        None => pinned::pinned_install(root, Tool::Node)
            .map(|(dir, _)| dir.join("bin"))
            .filter(|bin| bin.join(exe("node")).is_file())
            .or_else(|| pinned::node_for_version_file(root)),
    }
}

/// The directory of the configured `php` executable (it also holds the matching `phpize`,
/// `pecl`…): put on the `PATH` so `#!/usr/bin/env php` scripts such as `vendor/bin/phpunit`
/// and Composer run on the selected interpreter.
pub(crate) fn php_dir(root: &Path, s: &Settings) -> Option<PathBuf> {
    setting_path(root, &s.languages.php.interpreter).and_then(|p| p.parent().map(Path::to_path_buf))
}

/// The configured Rust toolchain's `bin` directory and rustup toolchain name.
pub(crate) fn rust_bin(root: &Path, s: &Settings) -> Option<(PathBuf, Option<String>)> {
    let dir = setting_path(root, &s.languages.rust.toolchain)?;
    let bin = if dir.join("bin").join(exe("rustc")).is_file() || dir.join("bin").join(exe("cargo")).is_file() {
        dir.join("bin")
    } else {
        dir
    };
    let home = bin.parent();
    let toolchain = home
        .filter(|h| h.parent().is_some_and(|p| p.ends_with("toolchains")))
        .and_then(|h| h.file_name())
        .map(|n| n.to_string_lossy().into_owned());
    Some((bin, toolchain))
}

/// The configured GOROOT, else the Go the project pins for mise / asdf.
pub(crate) fn goroot(root: &Path, s: &Settings) -> Option<PathBuf> {
    setting_path(root, &s.languages.go.goroot)
        .or_else(|| pinned::pinned_install(root, Tool::Go).and_then(|(dir, _)| pinned::goroot_in_install(&dir)))
}

/// The directory of the configured Zig install (holding `zig`), else `None` for `PATH`.
pub(crate) fn zig_bin(root: &Path, s: &Settings) -> Option<PathBuf> {
    setting_path(root, &s.languages.zig.zig)
        .map(|p| if p.is_file() { p.parent().map(Path::to_path_buf).unwrap_or(p) } else { p })
}

/// Runtime choices for package-manager based IDE tool installs.
#[derive(Default)]
pub struct ToolInstallEnvironment {
    pub commands: std::collections::BTreeMap<String, PathBuf>,
    pub env: std::collections::BTreeMap<String, String>,
}

/// Uses the same configured / project-pinned SDKs as Run and language servers.
/// Build tags and target OS settings intentionally do not apply to host tools.
pub fn tool_install_environment(root: &Path, s: &Settings) -> ToolInstallEnvironment {
    let mut runtime = ToolInstallEnvironment::default();
    if let Some(go) = goroot(root, s) {
        runtime.commands.insert("go".into(), go.join("bin").join(exe("go")));
        runtime.env.insert("GOROOT".into(), go.to_string_lossy().into_owned());
    }
    if let Some(node) = node_dir(root, s) {
        let node = setting_path(root, &s.languages.node.interpreter).unwrap_or_else(|| node.join(exe("node")));
        runtime.commands.insert("node".into(), node);
    }
    if let Some(ruby) = ruby_interpreter(root, s) {
        runtime.commands.insert("ruby".into(), ruby);
    }
    if let Some(python) = python_interpreter(root, s) {
        runtime.commands.insert("python".into(), python);
    }
    runtime
}

/// Trust policy for loading repository-supplied TypeScript (`node_modules/typescript`)
/// when configuring language servers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkspaceTrust<'a> {
    /// Untrusted: never load repository-supplied TypeScript or project server binaries.
    Untrusted,
    /// Trusted project rooted at the `root` argument passed to [`configure_server_with_trust`].
    Trusted,
    /// Trusted external directory whose workspace TypeScript lookup is bounded by `Path`
    /// instead of falling back to the window project's `node_modules`.
    TrustedExternal(&'a Path),
}

impl<'a> WorkspaceTrust<'a> {
    fn is_trusted(self) -> bool {
        !matches!(self, Self::Untrusted)
    }

    fn ts_root(self, default_root: &'a Path) -> &'a Path {
        match self {
            Self::TrustedExternal(ext) => ext,
            Self::Trusted | Self::Untrusted => default_root,
        }
    }
}

/// Walks `server_root` upward up to `boundary` (inclusive), handling symlinked paths on macOS.
pub(crate) fn walk_up_to<T>(
    boundary: &Path,
    server_root: &Path,
    mut probe: impl FnMut(&Path) -> Option<T>,
) -> Option<T> {
    if server_root.starts_with(boundary) {
        return server_root.ancestors().take_while(|dir| dir.starts_with(boundary)).find_map(probe);
    }
    if let (Ok(canon_boundary), Ok(canon_server)) = (dunce::canonicalize(boundary), dunce::canonicalize(server_root))
        && canon_server.starts_with(&canon_boundary)
    {
        return canon_server.ancestors().take_while(|dir| dir.starts_with(&canon_boundary)).find_map(probe);
    }
    probe(server_root).or_else(|| probe(boundary))
}

const PYTHON_SERVERS: [&str; 8] =
    ["basedpyright", "pyright", "ty", "pyrefly", "pylsp", "jedi-language-server", "ruff", "djlsp"];

pub(crate) fn merge_init_options(cfg: &mut LanguageServerConfig, layer: Value) {
    let mut current =
        cfg.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok()).unwrap_or_else(|| json!({}));
    if !current.is_object() {
        current = json!({});
    }
    merge(&mut current, layer);
    match toml::Value::try_from(current) {
        Ok(v) => cfg.initialization_options = Some(v),
        Err(e) => tracing::warn!("{}: cannot apply settings to initialization options: {e}", cfg.name),
    }
}

/// The settings section basedpyright and Pyright read `analysis.extraPaths` from:
/// basedpyright uses its own section, Pyright the `python` one. `None` for the other
/// Python servers: ty and Pyrefly take extra roots on `PYTHONPATH` instead (see
/// [`configure_python_extra_paths`]), Ruff does not use `PYTHONPATH` for import
/// classification, and the Python-implemented servers (pylsp, jedi-language-server,
/// djlsp) must not have project roots on their own `sys.path`.
fn python_analysis_section(name: &str) -> Option<&'static str> {
    match name {
        "basedpyright" => Some("basedpyright"),
        "pyright" => Some("python"),
        _ => None,
    }
}

/// `PYTHONPATH` for ty/Pyrefly: the usable `roots` first, in order, then `existing`
/// (the server's configured or inherited `PYTHONPATH`), de-duplicated keeping the first
/// occurrence. A root holding the platform path-list separator is skipped (on Windows
/// `join_paths` quotes it instead of failing, and each consumer would have to strip the
/// quotes), as is one that cannot be joined; one bad entry does not lose the rest.
/// `None` when there are no usable roots, leaving the environment as it was.
pub(crate) fn python_path_with_roots(roots: &[PathBuf], existing: Option<OsString>) -> Option<String> {
    let separator = if cfg!(windows) { ';' } else { ':' };
    let mut paths: Vec<PathBuf> = Vec::new();
    for root in roots {
        let holds_separator = root.as_os_str().to_string_lossy().contains(separator);
        if !holds_separator && std::env::join_paths([root]).is_ok() && !paths.contains(root) {
            paths.push(root.clone());
        }
    }
    if paths.is_empty() {
        return None;
    }
    if let Some(existing) = existing {
        for path in std::env::split_paths(&existing) {
            if !path.as_os_str().is_empty() && !paths.contains(&path) && std::env::join_paths([&path]).is_ok() {
                paths.push(path);
            }
        }
    }
    let joined = std::env::join_paths(&paths).ok()?;
    Some(joined.to_string_lossy().into_owned())
}

/// Gives attached dependency roots (Project Structure › Dependencies) and the folders
/// added to the interpreter's paths to the Python type checkers, so imports into those
/// projects resolve in the editor too — not just in the IDE's own index/navigation.
///
/// basedpyright and Pyright read `analysis.extraPaths`: existing paths (from the user's
/// `pyrightconfig.json` / `[tool.basedpyright]`, or a container run target) are kept
/// first and de-duplicated: `merge` replaces arrays wholesale, so it cannot be used
/// here. Paths are IPC-style (`/`-separated) to match the container snapshot's
/// `extraPaths`.
///
/// ty and Pyrefly read `PYTHONPATH` from their process environment instead: the roots
/// go in front of the server's own `PYTHONPATH` in `cfg.env`, or the inherited one,
/// de-duplicated. User-configured server environment is applied later by
/// [`server_protocol_overrides`] and still wins. Ruff does not use `PYTHONPATH` for its
/// import classification, and the Python-implemented servers (pylsp,
/// jedi-language-server, djlsp) must not have project roots on their own `sys.path`,
/// where they could shadow stdlib modules inside the server process; both are left
/// untouched.
pub fn configure_python_extra_paths(cfg: &mut LanguageServerConfig, roots: &[PathBuf]) {
    if roots.is_empty() {
        return;
    }
    if matches!(cfg.name.as_str(), "ty" | "pyrefly") {
        let existing = cfg.env.get("PYTHONPATH").map(OsString::from).or_else(|| std::env::var_os("PYTHONPATH"));
        if let Some(value) = python_path_with_roots(roots, existing) {
            cfg.env.insert("PYTHONPATH".into(), value);
        }
        return;
    }
    let Some(section) = python_analysis_section(&cfg.name) else { return };
    let mut current =
        cfg.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok()).unwrap_or_else(|| json!({}));
    let analysis =
        object_at(&mut current, &["settings", section, "analysis"]).entry("extraPaths").or_insert_with(|| json!([]));
    let mut paths: Vec<String> = analysis
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    for root in roots {
        let path = ide_core::ipc_path::to_ipc(root);
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    *analysis = json!(paths);
    match toml::Value::try_from(current) {
        Ok(v) => cfg.initialization_options = Some(v),
        Err(e) => tracing::warn!("{}: cannot add extraPaths to initialization options: {e}", cfg.name),
    }
}

/// Adjusts a language server's launch configuration from settings: interpreter
/// paths, toolchain `PATH`, env (`GOROOT`, `RUST_SRC_PATH`, `VIRTUAL_ENV`) and
/// server settings (`python.pythonPath`, rust-analyzer `check.command`, `typescript.tsdk`).
/// `root` is the project root, `server_root` the server's workspace root.
/// The executable to launch for `command`: the one chosen in settings, else for
/// commands with well-known install locations (Godot) the one found there.
pub fn tool_command(root: &Path, s: &Settings, command: &str) -> Option<PathBuf> {
    let custom = s.tool_path(command).and_then(|p| setting_path(root, p));
    if command == godot::COMMAND {
        return godot::find(custom);
    }
    custom.or_else(|| flutter_sdk_tool(root, s, command))
}

/// The Ruff language server executable: Tools › Tools path, else the Ruff formatter page's path.
fn ruff_server_command(root: &Path, s: &Settings) -> Option<PathBuf> {
    if s.tool_path("ruff").is_some() {
        tool_command(root, s, "ruff")
    } else {
        setting_path(root, &s.languages.ruff.path)
    }
}

/// `flutter` / `dart` of the Flutter SDK in Settings › Languages & Frameworks › Flutter, else
/// `None` (the search path). Dart is the SDK's own (`bin/cache/dart-sdk`), else its `bin/dart`
/// wrapper, which downloads it on first use.
pub fn flutter_sdk_tool(root: &Path, s: &Settings, command: &str) -> Option<PathBuf> {
    let bin = setting_path(root, &s.languages.flutter.sdk)?.join("bin");
    let script = |name: &str| bin.join(if cfg!(windows) { format!("{name}.bat") } else { name.to_owned() });
    match command {
        "flutter" => Some(script("flutter")),
        "dart" => Some(
            Some(bin.join("cache/dart-sdk/bin").join(exe("dart")))
                .filter(|d| d.is_file())
                .unwrap_or_else(|| script("dart")),
        ),
        _ => None,
    }
}

/// Points a run configuration launching a bare tool name at the executable from
/// [`tool_command`] (Godot apps live outside the search path; `flutter` / `dart` follow the
/// Flutter SDK setting).
pub fn resolve_run_command(config: &mut RunConfig, root: &Path, s: &Settings) {
    if matches!(config.command.as_str(), godot::COMMAND | "flutter" | "dart")
        && let Some(path) = tool_command(root, s, &config.command)
    {
        config.command = path.to_string_lossy().into_owned();
    }
}

/// The environment folder holding `python` (`<env>/bin/python`, `<env>/Scripts/python.exe`):
/// a virtualenv, or a conda or pixi environment.
fn environment_of(python: &Path) -> Option<PathBuf> {
    venv_of(python).or_else(|| {
        let bin = python.parent()?;
        let env = bin.parent()?;
        matches!(bin.file_name()?.to_str()?, "bin" | "Scripts").then(|| env.to_path_buf())
    })
}

/// rust-analyzer's `inlayHints` for the hints that are not at their default.
fn rust_inlay_hints(hints: &ide_core::settings::RustInlayHints) -> serde_json::Map<String, Value> {
    let default = ide_core::settings::RustInlayHints::default();
    let mut out = serde_json::Map::new();
    for (now, before, key, value) in [
        (hints.chaining, default.chaining, "chainingHints", json!({ "enable": hints.chaining })),
        (hints.closing_braces, default.closing_braces, "closingBraceHints", json!({ "enable": hints.closing_braces })),
        (
            hints.closure_return_types,
            default.closure_return_types,
            "closureReturnTypeHints",
            json!({ "enable": if hints.closure_return_types { "always" } else { "with_block" } }),
        ),
        (
            hints.closure_captures,
            default.closure_captures,
            "closureCaptureHints",
            json!({ "enable": hints.closure_captures }),
        ),
        (
            hints.lifetimes,
            default.lifetimes,
            "lifetimeElisionHints",
            json!({ "enable": if hints.lifetimes { "skip_trivial" } else { "never" }, "useParameterNames": true }),
        ),
        (
            hints.adjustments,
            default.adjustments,
            "expressionAdjustmentHints",
            json!({ "enable": if hints.adjustments { "always" } else { "never" }, "hideOutsideUnsafe": false }),
        ),
        (hints.binding_modes, default.binding_modes, "bindingModeHints", json!({ "enable": hints.binding_modes })),
        (
            hints.discriminants,
            default.discriminants,
            "discriminantHints",
            json!({ "enable": if hints.discriminants { "fieldless" } else { "never" } }),
        ),
    ] {
        if now != before {
            out.insert(key.to_owned(), value);
        }
    }
    out
}

pub fn configure_server(cfg: &mut LanguageServerConfig, root: &Path, server_root: &Path, s: &Settings) {
    configure_server_with_trust(cfg, root, server_root, s, WorkspaceTrust::Trusted);
}

pub fn configure_server_with_trust(
    cfg: &mut LanguageServerConfig,
    root: &Path,
    server_root: &Path,
    s: &Settings,
    trust: WorkspaceTrust<'_>,
) {
    let trusted = trust.is_trusted();
    let ts_root = trust.ts_root(root);
    let mut path_dirs: Vec<PathBuf> = Vec::new();
    let custom = if cfg.name == "ruff" && cfg.command == "ruff" {
        ruff_server_command(root, s)
    } else {
        tool_command(root, s, &cfg.command)
    };
    if let Some(custom) = custom {
        // An executable chosen from a Node.js installation (`~/.nvm/versions/node/v26/bin/tsc`,
        // its `npx`) runs on that Node: its `#!/usr/bin/env node` finds the `node` beside it.
        if let Some(bin) = custom.parent().filter(|bin| bin.join(exe("node")).is_file()) {
            path_dirs.push(bin.to_path_buf());
        }
        cfg.command = custom.to_string_lossy().into_owned();
    }
    // `java -jar` servers run on the project JDK when there is one, like JAR Application runs.
    if cfg.command == "java"
        && let Some(java) =
            project_jdk(root, s).map(|jdk| crate::java::java_executable(&jdk.home)).filter(|j| j.is_file())
    {
        cfg.command = java.to_string_lossy().into_owned();
    }
    let name = cfg.name.clone();
    let name = name.as_str();

    if PYTHON_SERVERS.contains(&name) {
        let python = python_server_interpreter(root, server_root, s);
        if let Some(python) = python {
            let p = python.to_string_lossy().into_owned();
            match name {
                "basedpyright" | "pyright" => merge_init_options(cfg, json!({ "python": { "pythonPath": p } })),
                "pylsp" => merge_init_options(cfg, json!({ "pylsp": { "plugins": { "jedi": { "environment": p } } } })),
                "jedi-language-server" => merge_init_options(cfg, json!({ "workspace": { "environmentPath": p } })),
                // Django's template tags, filters and template folders are read by running a script
                // with the interpreter in one of these environment folders.
                "djlsp" => {
                    if let Some(env) = environment_of(&python) {
                        merge_init_options(cfg, json!({ "env_directories": [env.to_string_lossy()] }));
                    }
                }
                _ => {}
            }
            if let Some(venv) = venv_of(&python) {
                cfg.env.insert("VIRTUAL_ENV".into(), venv.to_string_lossy().into_owned());
                path_dirs.push(venv.join(bin_dir()));
            } else if let Some(prefix) = conda_env_prefix(&python) {
                // Conda and Pixi environments have no `pyvenv.cfg`: give the server what
                // `conda activate` sets for Run/Debug, with the environment's folders first on PATH.
                cfg.env.insert("CONDA_PREFIX".into(), prefix.to_string_lossy().into_owned());
                cfg.env.insert("CONDA_DEFAULT_ENV".into(), ide_run::python_path::conda_env_name(&prefix));
                path_dirs.splice(0..0, ide_run::python_path::conda_dirs(&prefix, cfg!(windows)));
            }
        }
    }

    if name == "ruff" {
        match ruff_configuration(root, &s.languages.ruff.configuration_directory) {
            Ok(Some(path)) => {
                let mut settings = cfg.settings.take().filter(Value::is_object).unwrap_or_else(|| json!({}));
                settings["configuration"] = json!(path.to_string_lossy());
                cfg.settings = Some(settings);
            }
            Ok(None) => {}
            Err(e) => cfg.launch_error = Some(e.message),
        }
    }

    if name == "yaml-language-server" && !s.files.compose_file_overrides.is_empty() {
        let mut settings = cfg.settings.take().unwrap_or_else(|| json!({}));
        let mut kept = Vec::new();
        let mut excluded = Vec::new();
        for (path, status) in &s.files.compose_file_overrides {
            let p = Path::new(path);
            let abs = if p.is_absolute() { p.to_path_buf() } else { root.join(p) };
            let normalized = abs.to_string_lossy().replace('\\', "/");
            match status {
                ide_core::settings::ComposeFileOverride::Kept => kept.push(normalized),
                ide_core::settings::ComposeFileOverride::Excluded => excluded.push(normalized),
            }
        }
        let schemas = object_at(&mut settings, &["yaml", "schemas"]);
        let entry = schemas.entry(ide_language::COMPOSE_SCHEMA_URL).or_insert_with(|| json!([]));
        if let Value::String(single) = entry {
            *entry = json!([single.clone()]);
        }
        if let Some(list) = entry.as_array_mut() {
            for p in kept {
                if !list.iter().any(|v| v.as_str() == Some(&p)) {
                    list.push(Value::String(p));
                }
            }
            for p in &excluded {
                let neg = format!("!{p}");
                if !list.iter().any(|v| v.as_str() == Some(&neg)) {
                    list.push(Value::String(neg));
                }
            }
        }
        cfg.settings = Some(settings);
    }

    if name == "rust-analyzer" {
        let r = &s.languages.rust;
        let extra_args = ide_run::import::split_args(&r.rustfmt_args);
        // Only non-default values: rust-analyzer's own defaults (and the
        // language definition's options) stay untouched otherwise.
        let mut layer = serde_json::Map::new();
        if !r.check_on_save {
            layer.insert("checkOnSave".into(), json!(false));
        }
        let mut check = serde_json::Map::new();
        if let Some(cmd) = non_empty(&r.check_command).filter(|c| *c != "check") {
            check.insert("command".into(), json!(cmd));
        }
        let mut check_args = ide_run::import::split_args(&r.check_args);
        let release = r.profile == "release";
        // Checks of the release profile build it, as the runs do, unless the arguments pick a profile.
        if release && !check_args.iter().any(|a| a == "--release" || a == "--profile" || a.starts_with("--profile=")) {
            check_args.insert(0, "--release".into());
        }
        if !check_args.is_empty() {
            check.insert("extraArgs".into(), json!(check_args));
        }
        if !check.is_empty() {
            layer.insert("check".into(), Value::Object(check));
        }
        if !extra_args.is_empty() {
            layer.insert("rustfmt".into(), json!({ "extraArgs": extra_args }));
        }
        let hints = rust_inlay_hints(&r.inlay_hints);
        if !hints.is_empty() {
            layer.insert("inlayHints".into(), Value::Object(hints));
        }
        let mut cargo = serde_json::Map::new();
        if !r.features.is_empty() {
            cargo.insert("features".into(), json!(r.features));
        }
        if release {
            // rust-analyzer's default cfgs less `debug_assertions`, which release builds turn off.
            cargo.insert("cfgs".into(), json!(["miri"]));
        }
        if !cargo.is_empty() {
            layer.insert("cargo".into(), Value::Object(cargo));
        }
        if !layer.is_empty() {
            merge_init_options(cfg, Value::Object(layer));
        }
        if let Some((bin, toolchain)) = rust_bin(root, s) {
            path_dirs.push(bin);
            if let Some(t) = toolchain {
                cfg.env.insert("RUSTUP_TOOLCHAIN".into(), t);
            }
        }
        if let Some(src) = setting_path(root, &r.stdlib) {
            cfg.env.insert("RUST_SRC_PATH".into(), src.to_string_lossy().into_owned());
        }
    }

    if name == "gopls" {
        let mut build = crate::go::build_settings(&s.languages.go.build_tags);
        let module_env = crate::go::module_environment(server_root, &s.languages.go.modules);
        for (key, value) in module_env {
            build["env"][key] = json!(value);
        }
        if s.languages.go.gofumpt {
            build["gofumpt"] = json!(true);
        }
        if s.languages.go.staticcheck {
            build["staticcheck"] = json!(true);
        }
        for (name, on) in &s.languages.go.analyses {
            build["analyses"][name] = json!(on);
        }
        let mut settings = cfg.settings.take().unwrap_or_else(|| json!({}));
        // gopls retains omitted keys on reconfiguration. Explicit empty values
        // restore defaults when the last project constraint is cleared.
        // Settings › Language Servers options are merged later, so look at them too.
        let init = cfg.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok());
        let user_init = s.language_servers.get(&cfg.name).and_then(|ls| ls.initialization_options.as_ref());
        // `staticcheck` stays unset: gopls then runs its own curated set of staticcheck's analyzers.
        let defaults = [
            ("buildFlags", json!([])),
            ("env", json!({})),
            ("gofumpt", json!(false)),
            ("directoryFilters", json!(crate::go::directory_filters(server_root))),
        ];
        for (key, default) in defaults {
            if settings.get(key).is_none() {
                let explicit = user_init.and_then(|v| v.get(key)).or_else(|| init.as_ref()?.get(key));
                object_at(&mut settings, &[]).insert(key.into(), explicit.cloned().unwrap_or(default));
            }
        }
        merge(&mut settings, build);
        // Every category is sent, so a toggle reaches a running gopls. An override of one category,
        // from the user or the server definition, leaves the others to the Go setting. `all_settings`
        // lets `settings` win over the initialization options, so the override is copied here.
        let user_settings = s.language_servers.get(&cfg.name).and_then(|ls| ls.settings.as_ref());
        for (key, on) in s.languages.go.inlay_hints.categories() {
            let hint = |v: Option<&Value>| v?.get("hints")?.get(key)?.as_bool();
            let explicit = hint(user_settings)
                .or_else(|| hint(user_init))
                .or_else(|| hint(Some(&settings)))
                .or_else(|| hint(init.as_ref()));
            object_at(&mut settings, &["hints"]).insert(key.into(), json!(explicit.unwrap_or(on)));
        }
        cfg.settings = Some(settings);
        if let Some(goroot) = goroot(root, s) {
            path_dirs.push(goroot.join("bin"));
            cfg.env.insert("GOROOT".into(), goroot.to_string_lossy().into_owned());
        }
        if let Some(gopath) = setting_path(root, &s.languages.go.gopath) {
            cfg.env.insert("GOPATH".into(), gopath.to_string_lossy().into_owned());
        }
    }

    // `gleam lsp` runs on the Gleam the project pins for mise / asdf, as `gleam` in the
    // project's terminal does; an explicit executable still wins. A `path:` pin can name any
    // folder, so an untrusted project keeps the `gleam` on `PATH`.
    if name == "gleam"
        && trusted
        && let Some(dir) =
            pinned::pinned_install(server_root, Tool::Gleam).and_then(|(dir, _)| pinned::gleam_dir_in_install(&dir))
    {
        path_dirs.push(dir);
    }

    // These import the build by running `mvn` and `gradle` from `PATH` when the project has no
    // wrapper: give them the ones the IDE's own builds use. java-analyzer uses the same Maven
    // lookup when it needs to fetch a dependency during import.
    if trusted && ["java-analyzer", "kotlin-lsp", "kotlin-language-server", "metals"].contains(&name) {
        let gradle = resolve_gradle_command(root, server_root, s, false);
        let tools = [plain_maven(root, s), Some(gradle).filter(|p| p.is_file())];
        path_dirs.extend(tools.iter().flatten().filter_map(|tool| tool.parent()).map(Path::to_path_buf));
    }

    if name == "jdtls" {
        // The jdtls launcher forwards `--jvm-arg=` values to the JVM it starts.
        let args = s.languages.java.jdtls_vm_args.split_whitespace().map(|a| format!("--jvm-arg={a}"));
        cfg.args.extend(args);
        // m2e (the Maven import) reads mirrors, servers and `<localRepository>`
        // from the settings file — never from `-Dmaven.repo.local`. The
        // derived file carries the configured local repository so the import
        // downloads where the IDE's own `mvn` runs do (#1739).
        if let Some(file) =
            maven_user_settings_for_m2e(root, s).or_else(|| maven_user_settings(root, &s.languages.java.maven))
        {
            let file = file.to_string_lossy();
            merge_init_options(
                cfg,
                json!({ "settings": { "java": { "configuration": { "maven": { "userSettings": file } } } } }),
            );
        }
        if let Some(file) = maven_global_settings(root, s) {
            let file = file.to_string_lossy();
            merge_init_options(
                cfg,
                json!({ "settings": { "java": { "configuration": { "maven": { "globalSettings": file } } } } }),
            );
        }
        // The JVM system property is still forwarded for JVM-level consumers,
        // but it is the settings file above that m2e honors. A
        // `-Dmaven.repo.local` the user put in their own jdtls VM options wins.
        if let Some(repo) = maven_local_repository(root, s) {
            let arg = format!("-Dmaven.repo.local={}", repo.to_string_lossy());
            let taken = cfg.args.iter().enumerate().any(|(i, a)| {
                let value = a
                    .strip_prefix("--jvm-arg=")
                    .or_else(|| (i > 0 && cfg.args[i - 1] == "--jvm-arg").then_some(a.as_str()));
                value.is_some_and(|a| a.split('=').next() == Some("-Dmaven.repo.local"))
            });
            if !taken {
                cfg.args.push(format!("--jvm-arg={arg}"));
            }
        }
    }

    if name == "java-analyzer" {
        // Unset, java-analyzer finds a JDK and the Maven local repository the way Maven does;
        // the server's own `initializationOptions` in settings are merged later and win.
        let mut layer = serde_json::Map::new();
        if let Some(jdk) = project_jdk(root, s) {
            layer.insert("jdkHome".into(), json!(jdk.home.to_string_lossy()));
        }
        if let Some(repo) = maven_local_repository(root, s) {
            layer.insert("maven".into(), json!({ "localRepository": repo.to_string_lossy() }));
        }
        // Read for the closed sources of modules whose build declares no encoding; UTF-8 is
        // the server's own default.
        let encoding = s.editor.encodings.project.trim().to_ascii_lowercase();
        if !matches!(encoding.as_str(), "" | "utf-8" | "utf8") {
            layer.insert("encoding".into(), json!(encoding));
        }
        if !layer.is_empty() {
            merge_init_options(cfg, Value::Object(layer));
        }
    }

    // Walks the project, so only for the server whose Vue support it decides.
    let vue_pkg = if name == "vtsls" {
        vue_plugin_package(root, server_root, s, trusted).filter(|_| vue::used(server_root, ts_root))
    } else {
        None
    };
    if let Some(lib) = tsdk_in(root, ts_root, server_root, s, trusted) {
        let lib_s = lib.to_string_lossy().into_owned();
        match name {
            // vtsls keeps its bundled TypeScript unless told to use the configured one.
            // The Vue plugin loads in an older one, but its templates lose their types.
            "vtsls" if vue_pkg.is_none() || vue_tsdk_compatible(&lib, s, (5, 0)) => merge_init_options(
                cfg,
                json!({ "typescript": { "tsdk": lib_s }, "vtsls": { "autoUseWorkspaceTsdk": true } }),
            ),
            "typescript-language-server" => {
                merge_init_options(cfg, json!({ "tsserver": { "path": lib.join("tsserver.js").to_string_lossy() } }))
            }
            _ => {}
        }
    }
    // TypeScript 7 serves LSP itself: it replaces the tsserver-based server, whose plugin
    // host goes away with it. The Vue language server's `@vue/typescript-plugin` loads into
    // that host, so a Vue project that has the server keeps the vtsls route and its `.vue`
    // support; elsewhere the native server still wins. Svelte's `typescript-svelte-plugin`
    // doesn't: `.svelte` files work without it, so the TypeScript 7 the user chose stays.
    if matches!(name, "vtsls" | "typescript-language-server")
        && vue_pkg.is_none()
        && let Some(native) = native_tsdk_in(root, ts_root, server_root, s, trusted)
    {
        cfg.command = native.to_string_lossy().into_owned();
        cfg.args = vec!["--lsp".into(), "--stdio".into()];
        cfg.display_name = Some("TypeScript 7".into());
        cfg.initialization_options = None;
        // Completing a JSX prop adds `=""` or `={}` by its type, as vtsls does by default;
        // TypeScript 7 adds no value unless asked.
        let jsx = json!({ "preferences": { "jsxAttributeCompletionStyle": "auto" } });
        merge_init_options(cfg, json!({ "typescript": jsx, "javascript": jsx }));
        cfg.tsserver_project = false;
        return;
    }
    if let Some(vue) = vue_pkg {
        let plugin = vue::tsserver_plugin(&vue);
        merge_init_options(cfg, json!({ "vtsls": { "tsserver": { "globalPlugins": [plugin] } } }));
        cfg.tsserver_project_extras.extensions = vec![vue::EXTENSION.into()];
        // Hybrid mode: one program holds every .vue's virtual TypeScript, so the
        // heap must clear it (vtsls' default 3072 dies in a GC death spiral), and
        // the syntax tsserver duplicates the plugin and its file watching.
        merge_init_options(
            cfg,
            json!({ "typescript": { "tsserver": { "useSyntaxServer": "never", "maxTsServerMemory": 8192 } } }),
        );
    }
    // Walks the project, so only for vtsls.
    let svelte_plugin = if name == "vtsls" {
        let command = s.tool_path(svelte::COMMAND).and_then(|p| setting_path(root, p));
        let command = command.as_deref().map_or(svelte::COMMAND.into(), Path::to_string_lossy);
        svelte::plugin_location(&command, &search_path()).filter(|_| svelte::used(server_root, ts_root))
    } else {
        None
    };
    if let Some(location) = svelte_plugin {
        push_global_plugin(cfg, svelte::tsserver_plugin(&location));
        cfg.tsserver_project_extras.extensions.push(svelte::EXTENSION.into());
    }
    if name == "vtsls"
        && server_root.ancestors().any(|d| d.join("tsconfig.json").is_file() || d.join("jsconfig.json").is_file())
    {
        // A configured project resolves its own types; the typings installer only
        // serves inferred projects and keeps scanning npm in the background.
        merge_init_options(cfg, json!({ "typescript": { "disableAutomaticTypeAcquisition": true } }));
    }
    let memory = s.languages.typescript.tsserver_max_memory;
    if name == "vtsls" && memory > 0 {
        merge_init_options(cfg, json!({ "typescript": { "tsserver": { "maxTsServerMemory": memory } } }));
    }
    if name == "vtsls" {
        // Move to File asks the IDE for the target file (vtsls hides the action by default).
        merge_init_options(cfg, json!({ "vtsls": { "enableMoveToFileCodeAction": true } }));
        let log = s.languages.typescript.tsserver_log;
        if log != TsServerLog::Off {
            merge_init_options(cfg, json!({ "typescript": { "tsserver": { "log": log } } }));
        }
    }
    if name == "vtsls"
        && cfg.tsserver_project
        && !server_root.ancestors().any(|d| d.join("tsconfig.json").is_file() || d.join("jsconfig.json").is_file())
    {
        let mut paths = if trusted {
            let node = node_dir(root, s).map(|d| d.join(exe("node"))).filter(|p| p.is_file()).or_else(|| which("node"));
            vue::cli_paths(server_root, node.as_deref())
        } else {
            Default::default()
        };
        // The project's own Vite / Rollup / esbuild aliases replace the Vue template's `@`.
        paths.extend(crate::languages::javascript::path_aliases::paths(server_root));
        cfg.tsserver_project_extras.paths = paths;
    }
    if name == vue::SERVER {
        configure_vue_typescript(cfg, root, ts_root, server_root, s, trusted);
    }

    // Intelephense reads it as `intelephense.environment.phpVersion` (`workspace/configuration`).
    if name == "intelephense"
        && let Some(level) = crate::php::language_level(root, s)
    {
        merge_init_options(cfg, json!({ "environment": { "phpVersion": level.version } }));
    }
    if name == "intelephense" {
        if let Some(stubs) = crate::php::intelephense_stubs(root, s) {
            merge_init_options(cfg, json!({ "stubs": stubs }));
        }
        let include_paths = crate::php::include_paths(root, s);
        if !include_paths.is_empty() {
            merge_init_options(cfg, json!({ "environment": { "includePaths": include_paths } }));
        }
    }

    if name == "phoxite" {
        crate::php::configure_phoxite(cfg, root, s);
    }

    // Node-based servers (`#!/usr/bin/env node`) run on the selected Node.js.
    if let Some(dir) = node_dir(root, s) {
        path_dirs.push(dir);
    }
    if name == "phpantom" {
        crate::php::configure_phpantom(cfg, s);
    }
    // PHP servers (phpactor, `php intelephense`-style wrappers) on the selected PHP.
    if let Some(dir) = php_dir(root, s) {
        path_dirs.push(dir);
    }

    // Gems install to the Ruby's bindir, which is not always on `PATH` (Homebrew).
    if name == "ruby-lsp"
        && let Some(ruby) = ruby_interpreter(root, s)
    {
        path_dirs.extend(crate::ruby::gem_bin_dirs(&ruby, server_root));
    }

    if !path_dirs.is_empty() {
        let dirs: Vec<&Path> = path_dirs.iter().map(PathBuf::as_path).collect();
        cfg.env.insert("PATH".into(), path_with(&dirs));
    }

    // Last: it finds the server on the `PATH` set above.
    if name == angular::SERVER {
        configure_angular(cfg, root, ts_root, server_root, s, trusted);
    }
    if name == astro::SERVER {
        astro::configure(cfg, root, ts_root, server_root, s, trusted);
    }
    // Biome lints with the project's own version (its configuration follows that version's
    // schema); an explicit executable setting still wins.
    if trusted
        && name == "biome"
        && cfg.command == "biome"
        && let Some(bin) = crate::languages::javascript::npm::project_bin("biome", ts_root, server_root)
    {
        cfg.command = bin.to_string_lossy().into_owned();
    }
    if name == crate::languages::javascript::mdx::SERVER {
        crate::languages::javascript::mdx::configure(cfg, root, ts_root, server_root, s, trusted);
    }
    if name == crate::arduino::SERVER {
        crate::arduino::configure(cfg, root, server_root, s);
    }
}

/// The servers `language` uses after Settings › Language Servers: the
/// definition's ones that aren't disabled, then the ones defined in settings for it. A server the
/// IDE does without ([`LanguageServerConfig::native`]) is only there when settings have an entry for it.
pub fn language_servers(language: &str, defined: &[LanguageServerConfig], s: &Settings) -> Vec<LanguageServerConfig> {
    let enabled = |c: &&LanguageServerConfig| s.language_servers.get(&c.name).map_or(!c.native, |ls| ls.enabled);
    let mut out: Vec<LanguageServerConfig> = defined.iter().filter(enabled).cloned().collect();
    for (name, ls) in &s.language_servers {
        if ls.enabled && ls.languages.iter().any(|l| l == language) && !out.iter().any(|c| &c.name == name) {
            out.push(custom_server(name, ls));
        }
    }
    if non_empty(&s.languages.ruff.configuration_directory).is_some() {
        for cfg in out.iter_mut().filter(|cfg| cfg.name == "ruff") {
            cfg.require_root_marker = false;
        }
    }
    out
}

/// Built-in servers given an executable path in Settings › Language Servers, as
/// (definition's command, path): they run that executable (see [`server_launch_overrides`]).
pub fn server_command_paths<'a>(
    servers: impl IntoIterator<Item = &'a LanguageServerConfig>,
    root: &Path,
    s: &Settings,
) -> Vec<(String, PathBuf)> {
    servers
        .into_iter()
        .filter_map(|server| {
            let configured = s.language_servers.get(&server.name).map_or("", |ls| ls.command.trim());
            if configured.contains(['/', '\\']) {
                let path = setting_path(root, configured)?;
                return Some((server.command.clone(), path));
            }
            // The Ruff server follows the Ruff formatter page's path when Tools › Tools leaves it empty.
            if server.name == "ruff"
                && (configured.is_empty() || configured == server.command)
                && s.tool_path("ruff").is_none()
                && let Some(path) = setting_path(root, &s.languages.ruff.path)
            {
                return Some((server.command.clone(), path));
            }
            None
        })
        .collect()
}

/// Adds the servers defined in settings to the languages they serve (to list
/// them with the tools); disabled ones stay so they can be turned back on.
pub fn with_custom_servers(langs: &mut [LanguageConfig], s: &Settings) {
    for (name, ls) in s.language_servers.iter().filter(|(_, ls)| ls.is_custom()) {
        for lang in langs.iter_mut().filter(|l| ls.languages.iter().any(|id| id == l.id.as_str())) {
            if !lang.language_servers.iter().any(|c| &c.name == name) {
                lang.language_servers.push(custom_server(name, ls));
            }
        }
    }
}

fn custom_server(name: &str, ls: &LanguageServerSettings) -> LanguageServerConfig {
    LanguageServerConfig {
        name: name.to_owned(),
        command: ls.command.trim().to_owned(),
        args: Vec::new(),
        env: Default::default(),
        requires_env: Vec::new(),
        root_markers: ls.root_markers.clone(),
        require_root_marker: false,
        initialization_options: None,
        settings: None,
        install_hint: Some(match ls.command.trim() {
            "" => format!("Set the command of `{name}` in Settings › Language Servers"),
            command => format!("`{command}` was not found: install it, or set its path in Settings › Language Servers"),
        }),
        connect: None,
        fallback: false,
        replaces: Vec::new(),
        dynamic_documents: false,
        language_id: None,
        joins: None,
        files: Vec::new(),
        features: Vec::new(),
        code_action_kinds: Vec::new(),
        max_java: None,
        launch_error: None,
        tsserver_project: false,
        tsserver_project_extras: Default::default(),
        resync_on_configuration: false,
        native: false,
        ignored_progress_token_prefixes: vec![],
        display_name: None,
        pinned: None,
    }
}

/// Command and arguments from Settings › Language Servers; applied before
/// [`configure_server`] so toolchain adjustments (a custom path, JVM args) still follow.
pub fn server_launch_overrides(cfg: &mut LanguageServerConfig, s: &Settings) {
    let Some(ls) = s.language_servers.get(&cfg.name) else { return };
    if let Some(command) = non_empty(ls.command.trim()) {
        cfg.command = command.to_owned();
        // The user's own program, not the one approved for a plugin.
        cfg.pinned = None;
    }
    if let Some(args) = &ls.args {
        cfg.args = args.clone();
    }
    // A server shipped as a runnable jar (groovy-language-server-all.jar) runs on `java -jar`;
    // `configure_server` then picks the project JDK's `java`.
    if Path::new(&cfg.command).extension().is_some_and(|e| e.eq_ignore_ascii_case("jar")) {
        let jar = std::mem::replace(&mut cfg.command, "java".to_owned());
        cfg.args.splice(0..0, ["-jar".to_owned(), jar]);
    }
}

/// Environment, features, `initializationOptions` and `workspace/configuration`
/// settings from Settings › Language Servers; applied last so they win over derived values.
pub fn server_protocol_overrides(cfg: &mut LanguageServerConfig, s: &Settings) {
    let Some(ls) = s.language_servers.get(&cfg.name) else { return };
    cfg.env.extend(ls.env.iter().map(|(k, v)| (k.clone(), v.clone())));
    if let Some(features) = &ls.features {
        cfg.features = features.clone();
    }
    if let Some(kinds) = &ls.code_action_kinds {
        cfg.code_action_kinds = kinds.clone();
    }
    if let Some(options) = &ls.initialization_options {
        let resolved_tsdk = matches!(cfg.name.as_str(), astro::SERVER | crate::languages::javascript::mdx::SERVER)
            .then(|| cfg.initialization_options.as_ref()?.get("typescript")?.get("tsdk")?.as_str().map(str::to_owned))
            .flatten();
        merge_init_options(cfg, options.clone());
        if let Some(tsdk) = resolved_tsdk {
            merge_init_options(cfg, json!({ "typescript": { "tsdk": tsdk } }));
        }
    }
    if let Some(settings) = &ls.settings {
        let mut current = cfg.settings.take().filter(Value::is_object).unwrap_or_else(|| json!({}));
        merge(&mut current, settings.clone());
        cfg.settings = Some(current);
    }
}

#[cfg(test)]
mod python_user_path_tests {
    use super::*;

    fn venv(dir: &Path) -> PathBuf {
        let python = dir.join(".venv").join(crate::bin_dir()).join(crate::exe("python"));
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, "").unwrap();
        std::fs::write(dir.join(".venv/pyvenv.cfg"), "").unwrap();
        python
    }

    fn text(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn user_paths_follow_the_interpreter_and_skip_what_cannot_be_imported() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let (lib, other) = (root.join("shared"), root.join("other"));
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let python = venv(&root);
        let other_python = root.join("other-python");

        let mut s = Settings::default();
        s.languages.python.interpreter_paths = [
            // Gone, duplicated, relative and a file: none of them reach the import path.
            (text(&python), vec![text(&lib), text(&root.join("gone")), text(&lib), "relative".into(), text(&python)]),
            (text(&other_python), vec![text(&other)]),
        ]
        .into();
        assert_eq!(interpreter_user_paths(&python, &s), std::slice::from_ref(&lib));
        assert_eq!(interpreter_user_paths(&other_python, &s), [other]);
        assert!(interpreter_user_paths(&root.join("unknown-python"), &s).is_empty());
    }

    #[test]
    fn a_folder_that_stays_off_the_import_path_says_why() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        assert_eq!(user_path(&text(&root)), Ok(root.clone()));
        assert_eq!(user_path(&text(&root.join("gone"))), Err(UserPathProblem::Missing));
        assert_eq!(user_path("relative/dir"), Err(UserPathProblem::Invalid));
        assert_eq!(user_path(" "), Err(UserPathProblem::Invalid));
        // One entry with the separator in it would make `PYTHONPATH` impossible to build.
        #[cfg(unix)]
        {
            let odd = root.join("libs:v2");
            std::fs::create_dir(&odd).unwrap();
            assert_eq!(user_path(&text(&odd)), Err(UserPathProblem::Invalid));
            let mut s = Settings::default();
            s.languages.python.interpreter_paths = [("/bin/python".into(), vec![text(&odd), text(&root)])].into();
            assert_eq!(interpreter_user_paths(Path::new("/bin/python"), &s), [root]);
        }
    }

    #[test]
    fn a_language_server_takes_the_interpreter_of_its_own_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let sub = root.join("services/api");
        let (python, sub_python) = (venv(&root), venv(&sub));
        let mut s = Settings::default();
        assert_eq!(python_server_interpreter(&root, &root, &s), Some(python.clone()));
        assert_eq!(python_server_interpreter(&root, &sub, &s), Some(sub_python));
        // A configured interpreter is the one every server of the project uses.
        s.languages.python.interpreter = text(&python);
        assert_eq!(python_server_interpreter(&root, &sub, &s), Some(python));
        s.languages.python.interpreter = "target:docker".into();
        assert_eq!(python_server_interpreter(&root, &root, &s), None);
    }
}

#[cfg(all(test, unix))]
mod ruby_lsp_tests {
    use super::*;

    #[test]
    fn ruby_lsp_is_found_in_the_rubys_gem_bindir_when_that_is_off_path() {
        let tmp = tempfile::tempdir().unwrap();
        let bindir = tmp.path().join("gems/bin");
        std::fs::create_dir_all(&bindir).unwrap();
        // Homebrew's Ruby: `Gem.bindir` is not on `PATH`.
        let ruby = tmp.path().join("ruby");
        std::fs::write(&ruby, format!("#!/bin/sh\necho '{}'\necho '/nonexistent/user/bin'\n", bindir.display()))
            .unwrap();
        ide_core::script::make_executable(&ruby);
        let mut s = Settings::default();
        s.languages.ruby.interpreter = ruby.to_string_lossy().into_owned();
        let mut cfg = custom_server("ruby-lsp", &LanguageServerSettings::default());
        configure_server(&mut cfg, tmp.path(), tmp.path(), &s);
        let path = cfg.env.get("PATH").expect("PATH set");
        let dirs: Vec<PathBuf> = std::env::split_paths(path).collect();
        assert!(dirs.contains(&bindir), "{dirs:?}");
        assert!(!dirs.iter().any(|d| d.starts_with("/nonexistent")), "{dirs:?}");
    }
}

#[cfg(test)]
mod biome_tests {
    use super::*;

    fn binary(dir: &Path) -> PathBuf {
        let bin = dir.join(if cfg!(windows) { "biome.cmd" } else { "biome" });
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(&bin, "").unwrap();
        #[cfg(unix)]
        ide_core::script::make_executable(&bin);
        bin
    }

    #[test]
    fn biome_runs_the_projects_own_biome_unless_an_executable_is_set() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        let web = root.join("apps/web");
        let configured = |s: &Settings, server_root: &Path| {
            let mut cfg = custom_server("biome", &LanguageServerSettings::default());
            cfg.command = "biome".into();
            configure_server(&mut cfg, &root, server_root, s);
            PathBuf::from(cfg.command)
        };
        let workspace = binary(&root.join("node_modules/.bin"));
        assert_eq!(configured(&Settings::default(), &web), workspace);
        let member = binary(&web.join("node_modules/.bin"));
        assert_eq!(configured(&Settings::default(), &web), member);
        // Outside the project: not the project's installation.
        binary(&tmp.path().join("node_modules/.bin"));
        assert_eq!(configured(&Settings::default(), &tmp.path().join("other")), PathBuf::from("biome"));
        let custom = binary(&tmp.path().join("custom"));
        let mut s = Settings::default();
        s.tools
            .insert("biome".into(), ide_core::settings::ToolSettings { path: custom.to_string_lossy().into_owned() });
        assert_eq!(configured(&s, &web), custom);
    }
}
