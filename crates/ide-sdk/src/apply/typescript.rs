//! The TypeScript a project's servers load, and the plugins of tsserver.

use super::*;

enum WorkspaceTs {
    TsServer(PathBuf),
    Native(PathBuf),
}

/// Nearest usable `node_modules/typescript` walking from `server_root` up to `boundary`.
/// Stops at the first directory with either `lib/tsserver.js` or a native TypeScript 7 binary
/// so a sub-package's local TypeScript wins over a different major version hoisted at the root.
fn nearest_workspace_ts(boundary: &Path, server_root: &Path) -> Option<WorkspaceTs> {
    walk_up_to(boundary, server_root, |dir| {
        if let Some(lib) = workspace_tsdk(dir) {
            return Some(WorkspaceTs::TsServer(lib));
        }
        native_typescript(&dir.join("node_modules/typescript")).map(WorkspaceTs::Native)
    })
}

/// Nearest `node_modules/typescript/lib` (with `tsserver.js`) walking from `server_root` up to `boundary`.
pub(crate) fn workspace_tsdk_in(boundary: &Path, server_root: &Path) -> Option<PathBuf> {
    walk_up_to(boundary, server_root, workspace_tsdk)
}

/// TypeScript `lib` directory for the selected version in a trusted project;
/// `None` = the server's bundled one.
pub fn tsdk(root: &Path, s: &Settings) -> Option<PathBuf> {
    tsdk_with_trust(root, s, true)
}

/// Like [`tsdk`], returning `None` (bundled) when the project is not trusted so untrusted
/// projects never load repository-supplied TypeScript code.
pub fn tsdk_with_trust(root: &Path, s: &Settings, trusted: bool) -> Option<PathBuf> {
    tsdk_in(root, root, root, s, trusted)
}

pub(crate) fn tsdk_in(
    settings_root: &Path,
    ts_root: &Path,
    server_root: &Path,
    s: &Settings,
    trusted: bool,
) -> Option<PathBuf> {
    if !trusted {
        return None;
    }
    match s.languages.typescript.version.trim() {
        "bundled" => None,
        "" | "auto" | "workspace" => match nearest_workspace_ts(ts_root, server_root) {
            Some(WorkspaceTs::TsServer(lib)) => Some(lib),
            Some(WorkspaceTs::Native(_)) | None => None,
        },
        custom => {
            let p = setting_path(settings_root, custom)?;
            Some(if p.extension().is_some_and(|e| e == "js") { p.parent()?.to_path_buf() } else { p })
        }
    }
}

/// TypeScript 7's native executable when the selected TypeScript is one (see
/// [`native_typescript`]); `None` for the bundled one and TypeScript 6 and older.
pub fn native_tsdk(root: &Path, s: &Settings) -> Option<PathBuf> {
    native_tsdk_with_trust(root, s, true)
}

/// Like [`native_tsdk`], returning `None` when the project is not trusted.
pub fn native_tsdk_with_trust(root: &Path, s: &Settings, trusted: bool) -> Option<PathBuf> {
    native_tsdk_in(root, root, root, s, trusted)
}

pub(crate) fn native_tsdk_in(
    settings_root: &Path,
    ts_root: &Path,
    server_root: &Path,
    s: &Settings,
    trusted: bool,
) -> Option<PathBuf> {
    if !trusted {
        return None;
    }
    match s.languages.typescript.version.trim() {
        "bundled" => None,
        "" | "auto" | "workspace" => match nearest_workspace_ts(ts_root, server_root) {
            Some(WorkspaceTs::Native(bin)) => Some(bin),
            Some(WorkspaceTs::TsServer(_)) | None => None,
        },
        custom => native_typescript(&setting_path(settings_root, custom)?),
    }
}

/// Registers the companion module-resolution plugin for the Vue hybrid mode's tsserver.
/// The Vue plugin only resolves imports that name the
/// `.vue` file: a directory `index.js` re-exporting a sibling `.vue`
/// (`import ChildButton from './ChildButton'`) leaves the component `any`, and with it every
/// `@event="method"` handler type in the project's templates (#3728; VS Code patches tsserver
/// itself for this). The companion plugin retries only what tsserver and the Vue plugin left
/// unresolved, so it is registered after theirs. No-op without it (no Vue language server).
pub fn configure_vue_module_resolution(cfg: &mut LanguageServerConfig, data_dir: &Path) -> bool {
    let Some(vue_at) = cfg.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok()).and_then(|v| {
        v.pointer("/vtsls/tsserver/globalPlugins")
            .and_then(Value::as_array)
            .and_then(|plugins| plugins.iter().position(|p| p.get("name").and_then(Value::as_str) == Some(vue::PLUGIN)))
    }) else {
        return false;
    };
    let Some(plugin) = vue::module_resolution_plugin(data_dir) else {
        return false;
    };
    let mut current =
        cfg.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok()).unwrap_or_else(|| json!({}));
    let Some(plugins) = current.pointer_mut("/vtsls/tsserver/globalPlugins").and_then(Value::as_array_mut) else {
        return false;
    };
    match plugins.iter().position(|p| p.get("name").and_then(Value::as_str) == Some(vue::MODULE_RESOLUTION_PLUGIN)) {
        Some(at) => plugins[at] = plugin,
        None => plugins.insert(vue_at + 1, plugin),
    }
    match toml::Value::try_from(current) {
        Ok(v) => cfg.initialization_options = Some(v),
        Err(e) => tracing::warn!("{}: cannot apply settings to initialization options: {e}", cfg.name),
    }
    true
}

/// Registers the tsserver plugin that adds the Vite / Rollup / esbuild path aliases of each
/// package under `server_root` to that package's tsserver projects' `paths`, below
/// tsconfig.json / jsconfig.json's own (#6020). Only vtsls hosts tsserver plugins (not
/// TypeScript 7's native server). No-op without aliases.
pub fn configure_path_aliases(cfg: &mut LanguageServerConfig, server_root: &Path, data_dir: &Path) -> bool {
    if cfg.name != "vtsls" || !cfg.tsserver_project {
        return false;
    }
    let packages = crate::languages::javascript::path_aliases::packages(server_root);
    if packages.is_empty() {
        return false;
    }
    let Some(plugin) = crate::languages::javascript::path_aliases::tsserver_plugin(data_dir, server_root, &packages)
    else {
        return false;
    };
    push_global_plugin(cfg, plugin);
    true
}

/// Registers CSS Modules Kit (`@css-modules-kit/ts-plugin`, installed under `location`) as a
/// vtsls global plugin when a tsconfig.json at, above or below `server_root` sets
/// `cmkOptions.enabled` (#6071). No-op elsewhere, and without the plugin (`None`).
pub fn configure_css_modules(cfg: &mut LanguageServerConfig, server_root: &Path, location: Option<&Path>) -> bool {
    if cfg.name != "vtsls" || !cfg.tsserver_project {
        return false;
    }
    let Some(location) = location.filter(|_| crate::languages::javascript::css_modules::enabled(server_root)) else {
        return false;
    };
    // Both are Volar plugins sharing the tools' one `@volar/typescript`, which decorates a
    // tsserver project once: only the first of them to load works. Outside a Vue project
    // CSS Modules Kit goes first; a Vue project keeps Vue's (`<style module>` is Vue's own).
    // ponytail: a monorepo whose root isn't the Vue package gives CSS Modules Kit the project.
    let before = (!vue::vue_project(server_root)).then_some(vue::PLUGIN);
    insert_global_plugin(cfg, crate::languages::javascript::css_modules::tsserver_plugin(location), before);
    true
}

/// Registers `@styled/typescript-styled-plugin` (installed under `location`) as a vtsls global
/// plugin when a package.json at, above or below `server_root` depends on styled-components or
/// emotion (#6900). No-op elsewhere, and without the plugin (`None`).
pub fn configure_styled(cfg: &mut LanguageServerConfig, server_root: &Path, location: Option<&Path>) -> bool {
    if cfg.name != "vtsls" || !cfg.tsserver_project {
        return false;
    }
    let Some(location) = location.filter(|_| crate::languages::javascript::styled::used(server_root)) else {
        return false;
    };
    push_global_plugin(cfg, crate::languages::javascript::styled::tsserver_plugin(location));
    true
}

/// Adds `plugin` to vtsls' `globalPlugins`, replacing an entry of the same name.
pub(crate) fn push_global_plugin(cfg: &mut LanguageServerConfig, plugin: Value) {
    insert_global_plugin(cfg, plugin, None);
}

/// Adds `plugin` to vtsls' `globalPlugins` (replacing an entry of the same name), in front of
/// the plugin named `before` when that one is there, else last.
fn insert_global_plugin(cfg: &mut LanguageServerConfig, plugin: Value, before: Option<&str>) {
    let mut current =
        cfg.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok()).unwrap_or_else(|| json!({}));
    let plugins = object_at(&mut current, &["vtsls", "tsserver"]).entry("globalPlugins").or_insert_with(|| json!([]));
    if !plugins.is_array() {
        *plugins = json!([]);
    }
    let plugins = plugins.as_array_mut().expect("made an array above");
    plugins.retain(|p| p.get("name") != plugin.get("name"));
    let at = before
        .and_then(|name| plugins.iter().position(|p| p.get("name").and_then(Value::as_str) == Some(name)))
        .unwrap_or(plugins.len());
    plugins.insert(at, plugin);
    match toml::Value::try_from(current) {
        Ok(v) => cfg.initialization_options = Some(v),
        Err(e) => tracing::warn!("{}: cannot apply settings to initialization options: {e}", cfg.name),
    }
}

/// Leaves out CSS's vtsls route (`languages/css.toml`) while the CSS Modules Kit plugin is not
/// installed: without it vtsls has nothing for CSS files.
pub fn drop_css_modules_route(servers: &mut Vec<LanguageServerConfig>) {
    servers.retain(|c| {
        c.name != "vtsls" || !c.root_markers.iter().any(|m| m == crate::languages::javascript::css_modules::MARKER)
    });
}

/// Lets vtsls load the tsserver plugins that the project's tsconfig.json / jsconfig.json
/// declare (Next.js) with any TypeScript version, from a plugin probe location under
/// `data_dir` that loads the project's packages (#6336). A plugin the IDE registers globally
/// keeps the IDE's copy, also when a tsconfig names it, so call this after those are
/// registered. No-op without declared plugins, and for TypeScript 7's native server.
pub fn configure_tsconfig_plugins(cfg: &mut LanguageServerConfig, server_root: &Path, data_dir: &Path) -> bool {
    if cfg.name != "vtsls" || !cfg.tsserver_project {
        return false;
    }
    let options = cfg.initialization_options.as_ref().and_then(|v| serde_json::to_value(v).ok());
    let global: Vec<String> = options
        .as_ref()
        .and_then(|v| v.pointer("/vtsls/tsserver/globalPlugins")?.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|p| p.get("name")?.as_str().map(str::to_owned))
        .collect();
    let mut declared = crate::languages::javascript::tsconfig_plugins::declared(server_root);
    declared.packages.retain(|name, _| !global.contains(name));
    let Some(location) =
        crate::languages::javascript::tsconfig_plugins::probe_location(data_dir, server_root, &declared)
    else {
        return false;
    };
    merge_init_options(cfg, json!({ "typescript": { "tsserver": { "pluginPaths": [location] } } }));
    true
}

/// Look up the server as the launcher does, with the selected or pinned Node first.
fn vue_server_package(root: &Path, server_root: &Path, s: &Settings, command: &str) -> Option<PathBuf> {
    let search = node_dir(root, s).map_or_else(search_path, |bin| path_with(&[&bin]).into());
    let bin = ide_core::tool_path::find_command(command, &search, server_root)?;
    vue::server_package(&bin.to_string_lossy(), &search)
}

/// vtsls needs the plugin from the same install. Keep the Tools / PATH lookup
/// for wrappers outside the package and never load a plugin from an untrusted pin.
pub(crate) fn vue_plugin_package(root: &Path, server_root: &Path, s: &Settings, trusted: bool) -> Option<PathBuf> {
    let server = s.language_servers.get(vue::SERVER);
    let command = |name: &str| tool_command(root, s, name).unwrap_or_else(|| name.into());
    let fallback = || vue::server_package(&command(vue::SERVER).to_string_lossy(), &search_path());
    if !trusted || server.is_some_and(|ls| !ls.enabled) {
        return fallback();
    }
    let name = server.and_then(|ls| non_empty(&ls.command)).unwrap_or(vue::SERVER);
    vue_server_package(root, server_root, s, &command(name).to_string_lossy()).or_else(fallback)
}

/// Whether Vue's tooling works on `lib`. Only Auto turns down a known older version.
pub(crate) fn vue_tsdk_compatible(lib: &Path, s: &Settings, minimum: (u64, u64)) -> bool {
    !matches!(s.languages.typescript.version.trim(), "" | "auto")
        || crate::discover::typescript_version(lib)
            .and_then(|v| semver::Version::parse(&v).ok())
            .is_none_or(|v| (v.major, v.minor) >= minimum)
}

/// vue-language-server loads TypeScript as a library (`--tsdk`, else its own
/// `require('typescript')`): the selected version, else its own, else the
/// project's — whichever still has the language-service API.
pub(crate) fn configure_vue_typescript(
    cfg: &mut LanguageServerConfig,
    root: &Path,
    ts_root: &Path,
    server_root: &Path,
    s: &Settings,
    trusted: bool,
) {
    // The server reads ts.server.protocol from typescript.js, which has it since 5.3.
    let usable = |lib: &PathBuf| has_ts_api(lib) && vue_tsdk_compatible(lib, s, (5, 3));
    let selected = tsdk_in(root, ts_root, server_root, s, trusted).filter(usable);
    let package = vue_server_package(root, server_root, s, &cfg.command)
        .or_else(|| vue::server_package(&cfg.command, &search_path()));
    let own = package.as_deref().and_then(own_typescript).filter(usable);
    let workspace = || trusted.then(|| workspace_tsdk_in(ts_root, server_root)).flatten().filter(usable);
    let lib = match selected {
        Some(lib) => Some(lib),
        None if own.is_some() => None,
        None => workspace(),
    };
    match lib {
        Some(lib) => cfg.args.push(format!("--tsdk={}", lib.to_string_lossy())),
        None if own.is_none() && package.is_some() => cfg.launch_error = Some(vue::missing_typescript_message()),
        None => {}
    }
}

/// ngserver loads TypeScript and `@angular/language-service` from probe
/// locations: its own package (it depends on both), then the project. A selected
/// TypeScript version goes first (`--tsdk`); the project's Angular version decides
/// the template syntax. Without its package the server can't start.
pub(crate) fn configure_angular(
    cfg: &mut LanguageServerConfig,
    root: &Path,
    ts_root: &Path,
    server_root: &Path,
    s: &Settings,
    trusted: bool,
) {
    // Found as the launcher finds it; missing, it asks to be installed.
    let path = cfg.env.get("PATH").map_or_else(search_path, OsString::from);
    let Some(bin) = ide_core::tool_path::find_command(&cfg.command, &path, server_root) else { return };
    let Some(package) = angular::server_package(&bin, &path, server_root, &cfg.env) else {
        cfg.launch_error = Some(angular::missing_package_message(&bin));
        return;
    };
    let package = package.to_string_lossy().into_owned();
    // The server splits the list at commas.
    if package.contains(',') {
        cfg.launch_error = Some(angular::comma_message(&package));
        return;
    }
    // Launch the server whose package is probed, not another one on the path.
    cfg.command = bin.to_string_lossy().into_owned();
    let project = server_root.to_string_lossy();
    let probes = if !trusted || project.contains(',') { package } else { format!("{package},{project}") };
    cfg.args.extend(["--ngProbeLocations".into(), probes.clone(), "--tsProbeLocations".into(), probes]);
    if let Some(lib) = tsdk_in(root, ts_root, server_root, s, trusted) {
        cfg.args.extend(["--tsdk".into(), lib.to_string_lossy().into_owned()]);
    }
    // The project root is an ancestor of the server's.
    if let Some(version) = angular::core_version(server_root) {
        cfg.args.extend(angular::version_args(&version));
    }
}
