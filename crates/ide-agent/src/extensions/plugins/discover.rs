//! Finding the plugins installed in each harness's own store.

use super::{MANIFEST_CANDIDATES, MARKETPLACE_MANIFEST_PATHS, SKIP_DIRS, lookup_plugin_bool, stable_plugin_id};
use crate::extensions::plugins::files::sorted_dirs;
use crate::extensions::plugins::inspect::{inspect_plugin_dir, parse_jsonc};
use crate::extensions::plugins::json_edit::read_json_object;
use crate::extensions::plugins::marketplace::{resolve_marketplace_entry_source, safe_marketplace_subpath};
use crate::extensions::plugins::native_store::{
    json_plugin_enabled_map, native_plugin_enabled, read_codex_plugin_states,
};
use crate::model::{AgentPlugin, AgentPluginSource, McpScope};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// Discovers native harness plugin bundles across workspace and user scopes.
/// A canonical path may appear once per harness/scope so each native config owns its toggle.
pub fn discover_plugins(workspaces: &[PathBuf], home: Option<&Path>) -> Vec<AgentPlugin> {
    let mut out: Vec<AgentPlugin> = Vec::new();
    let mut path_index: Vec<(PathBuf, AgentPluginSource, McpScope, Option<PathBuf>)> = Vec::new();

    let mut seen_ws: HashSet<PathBuf> = HashSet::new();
    let mut all_ws: Vec<PathBuf> = Vec::new();
    for ws in workspaces {
        let canon = dunce::canonicalize(ws).unwrap_or_else(|_| ws.clone());
        if seen_ws.insert(canon) {
            all_ws.push(ws.clone());
        }
    }
    let base_ws = all_ws.clone();
    for ws in &base_ws {
        for sub in monorepo_plugin_subdirs(ws, 2) {
            let canon = dunce::canonicalize(&sub).unwrap_or_else(|_| sub.clone());
            if seen_ws.insert(canon) {
                all_ws.push(sub);
            }
        }
    }

    let mut push = |mut plugin: AgentPlugin| {
        let canon = dunce::canonicalize(&plugin.root_path.0).unwrap_or_else(|_| plugin.root_path.0.clone());
        plugin.root_path = canon.clone().into();
        let owner = plugin.workspace_root.as_ref().map(|root| root.0.clone());
        if path_index.iter().any(|(path, source, scope, workspace)| {
            path == &canon && *source == plugin.source && *scope == plugin.scope && *workspace == owner
        }) {
            return;
        }
        plugin.id = stable_plugin_id(&plugin);
        path_index.push((canon, plugin.source, plugin.scope, owner));
        out.push(plugin);
    };

    // Every harness keeps installed files in its user store; workspace rows are the user-store
    // plugins a workspace's native settings enable or disable.
    if let Some(home) = home {
        // GitHub Copilot (`~/.copilot/installed-plugins/*` + `config.json` / `settings.json`).
        for (dir, mkt, ext_enabled) in discover_copilot_plugins(&home.join(".copilot")) {
            if let Some(mut p) =
                inspect_plugin_dir(&dir, AgentPluginSource::CopilotUser, McpScope::User, mkt.as_deref(), true)
            {
                if let Some(en) = ext_enabled {
                    p.default_enabled = en;
                }
                push(p.clone());
                push_workspace_scoped_copies(&mut push, p, &all_ws, Some(home));
            }
        }

        // Copilot plugins a repository enables from a local marketplace, loaded live.
        for workspace in &all_ws {
            let repo_settings = workspace.join(".github/copilot/settings.json");
            for (key, enabled) in json_plugin_enabled_map(&repo_settings) {
                let Some((name, marketplace)) = key.rsplit_once('@') else { continue };
                let Some(dir) = copilot_live_plugin_dir_in(
                    &[repo_settings.clone(), home.join(".copilot/settings.json")],
                    name,
                    marketplace,
                ) else {
                    continue;
                };
                if let Some(mut p) = inspect_plugin_dir(
                    &dir,
                    AgentPluginSource::CopilotUser,
                    McpScope::Workspace,
                    Some(marketplace),
                    true,
                ) {
                    p.workspace_root = Some(workspace.clone().into());
                    p.default_enabled = enabled;
                    push(p);
                }
            }
        }

        // Claude Code (`~/.claude/plugins/installed_plugins.json` + `~/.claude/plugins/cache/*`).
        for discovered in discover_claude_plugins(&claude_config_dir(home)) {
            let ClaudeDiscoveredPlugin { dir, marketplace, enabled, scope, project_path } = discovered;
            if scope == McpScope::Workspace {
                for workspace in &all_ws {
                    if project_path.as_deref().is_some_and(|registered| {
                        dunce::canonicalize(registered).unwrap_or_else(|_| registered.to_path_buf())
                            != dunce::canonicalize(workspace).unwrap_or_else(|_| workspace.clone())
                    }) {
                        continue;
                    }
                    let Some(mut p) = inspect_plugin_dir(
                        &dir,
                        AgentPluginSource::ClaudeUser,
                        McpScope::Workspace,
                        marketplace.as_deref(),
                        true,
                    ) else {
                        continue;
                    };
                    let enabled = native_plugin_enabled(
                        AgentPluginSource::ClaudeUser,
                        McpScope::Workspace,
                        Some(home),
                        Some(workspace),
                        &p.name,
                        p.marketplace.as_deref(),
                    );
                    // A project install recorded for this workspace without an `enabledPlugins`
                    // entry is shown disabled, matching Claude Code, instead of being hidden.
                    match (enabled, project_path.is_some()) {
                        (Some(enabled), _) => p.default_enabled = enabled,
                        (None, true) => p.default_enabled = false,
                        (None, false) => continue,
                    }
                    p.workspace_root = Some(workspace.clone().into());
                    push(p);
                }
            } else if let Some(mut p) =
                inspect_plugin_dir(&dir, AgentPluginSource::ClaudeUser, McpScope::User, marketplace.as_deref(), true)
            {
                if let Some(en) = enabled.or_else(|| {
                    native_plugin_enabled(
                        AgentPluginSource::ClaudeUser,
                        McpScope::User,
                        Some(home),
                        None,
                        &p.name,
                        p.marketplace.as_deref(),
                    )
                }) {
                    p.default_enabled = en;
                }
                push(p.clone());
                push_workspace_scoped_copies(&mut push, p, &all_ws, Some(home));
            }
        }

        // OpenAI Codex (`~/.codex/plugins/cache/<marketplace>/<plugin>/<version>`).
        let codex_states = read_codex_plugin_states(&home.join(".codex/config.toml"));
        for (dir, mkt) in scan_versioned_plugin_container(&home.join(".codex/plugins/cache"), true) {
            if let Some(mut p) =
                inspect_plugin_dir(&dir, AgentPluginSource::CodexUser, McpScope::User, mkt.as_deref(), true)
            {
                if let Some(&en) = lookup_plugin_bool(&codex_states, &p.name, p.marketplace.as_deref()) {
                    p.default_enabled = en;
                }
                push(p.clone());
                push_workspace_scoped_copies(&mut push, p, &all_ws, Some(home));
            }
        }

        // Gemini CLI (`~/.gemini/extensions/*`).
        for dir in sorted_dirs(&home.join(".gemini/extensions")) {
            if let Some(mut p) = inspect_plugin_dir(&dir, AgentPluginSource::GeminiUser, McpScope::User, None, false) {
                p.default_enabled =
                    native_plugin_enabled(p.source, p.scope, Some(home), None, &p.name, p.marketplace.as_deref())
                        .unwrap_or(true);
                push(p.clone());
                push_workspace_scoped_copies(&mut push, p, &all_ws, Some(home));
            }
        }
    }

    out
}

fn push_workspace_scoped_copies(
    push: &mut impl FnMut(AgentPlugin),
    plugin: AgentPlugin,
    workspaces: &[PathBuf],
    home: Option<&Path>,
) {
    for workspace in workspaces {
        let Some(enabled) = native_plugin_enabled(
            plugin.source,
            McpScope::Workspace,
            home,
            Some(workspace),
            &plugin.name,
            plugin.marketplace.as_deref(),
        ) else {
            continue;
        };
        let mut scoped = plugin.clone();
        scoped.scope = McpScope::Workspace;
        scoped.workspace_root = Some(workspace.clone().into());
        scoped.default_enabled = enabled;
        push(scoped);
    }
}

pub(super) fn source_slug(src: AgentPluginSource) -> &'static str {
    match src {
        AgentPluginSource::CopilotUser => "copilot",
        AgentPluginSource::ClaudeUser => "claude",
        AgentPluginSource::CodexUser => "codex",
        AgentPluginSource::GeminiUser => "gemini",
    }
}

fn scan_plugin_container(container: &Path, two_level: bool) -> Vec<(PathBuf, Option<String>)> {
    let mut out = Vec::new();
    for entry in sorted_dirs(container) {
        let Some(name) = entry.file_name().and_then(|n| n.to_str()) else { continue };
        if name.starts_with('.') {
            continue;
        }
        if has_any_plugin_marker(&entry) || !two_level {
            out.push((entry, None));
        } else {
            let mkt = (name != "_direct").then(|| name.to_owned());
            for sub in sorted_dirs(&entry) {
                out.push((sub, mkt.clone()));
            }
        }
    }
    out
}

/// Orders version-like names with numeric runs compared by value (`v10.0` after `v2.0`).
fn natural_version_cmp(left: &str, right: &str) -> std::cmp::Ordering {
    fn chunks(raw: &str) -> Vec<Result<u128, &str>> {
        let mut out = Vec::new();
        let mut start = 0;
        let bytes = raw.as_bytes();
        while start < bytes.len() {
            let numeric = bytes[start].is_ascii_digit();
            let end = bytes[start..]
                .iter()
                .position(|b| b.is_ascii_digit() != numeric)
                .map_or(bytes.len(), |offset| start + offset);
            let part = &raw[start..end];
            out.push(if numeric { part.parse::<u128>().map_err(|_| part) } else { Err(part) });
            start = end;
        }
        out
    }
    let (left_chunks, right_chunks) = (chunks(left), chunks(right));
    for (l, r) in left_chunks.iter().zip(&right_chunks) {
        let ordering = match (l, r) {
            (Ok(l), Ok(r)) => l.cmp(r),
            (Ok(_), Err(_)) => std::cmp::Ordering::Greater,
            (Err(_), Ok(_)) => std::cmp::Ordering::Less,
            (Err(l), Err(r)) => l.cmp(r),
        };
        if ordering.is_ne() {
            return ordering;
        }
    }
    left_chunks.len().cmp(&right_chunks.len()).then_with(|| left.cmp(right))
}

pub(super) fn scan_versioned_plugin_container(container: &Path, local_wins: bool) -> Vec<(PathBuf, Option<String>)> {
    let mut out = Vec::new();
    for marketplace_dir in sorted_dirs(container) {
        let marketplace = marketplace_dir
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| *name != "_direct")
            .map(str::to_owned);
        for plugin_dir in sorted_dirs(&marketplace_dir) {
            let mut versions = sorted_dirs(&plugin_dir);
            if versions.is_empty() {
                continue;
            }
            if local_wins
                && let Some(local) =
                    versions.iter().position(|path| path.file_name().and_then(|name| name.to_str()) == Some("local"))
            {
                out.push((versions.swap_remove(local), marketplace.clone()));
                continue;
            }
            versions.sort_by(|left, right| {
                let left = left.file_name().and_then(|name| name.to_str()).unwrap_or_default();
                let right = right.file_name().and_then(|name| name.to_str()).unwrap_or_default();
                let parse = |raw: &str| semver::Version::parse(raw.strip_prefix('v').unwrap_or(raw));
                match (parse(left), parse(right)) {
                    (Ok(left), Ok(right)) => left.cmp(&right),
                    _ => natural_version_cmp(left, right),
                }
            });
            out.push((versions.pop().expect("non-empty plugin versions"), marketplace.clone()));
        }
    }
    out
}

fn has_any_plugin_marker(dir: &Path) -> bool {
    MANIFEST_CANDIDATES.iter().any(|(rel, _)| dir.join(rel).is_file())
        || dir.join("skills").is_dir()
        || dir.join("SKILL.md").is_file()
        || dir.join(".mcp.json").is_file()
        || dir.join("mcp.json").is_file()
}

fn discover_copilot_plugins(copilot_dir: &Path) -> Vec<(PathBuf, Option<String>, Option<bool>)> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    let disabled_by_settings: BTreeMap<String, bool> = std::fs::read_to_string(copilot_dir.join("settings.json"))
        .ok()
        .and_then(|t| parse_jsonc(&t).ok())
        .and_then(|v| v.get("enabledPlugins").and_then(Value::as_object).cloned())
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k, v.as_bool()?)))
        .collect();

    if let Ok(text) = std::fs::read_to_string(copilot_dir.join("config.json"))
        && let Ok(root) = parse_jsonc(&text)
        && let Some(installed) = root.get("installedPlugins").and_then(Value::as_array)
    {
        for item in installed {
            let Some(obj) = item.as_object() else { continue };
            let Some(raw_cache) =
                obj.get("cache_path").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
            else {
                continue;
            };
            let dir =
                if Path::new(raw_cache).is_relative() { copilot_dir.join(raw_cache) } else { PathBuf::from(raw_cache) };
            if !dir.is_dir() {
                continue;
            }
            let canon = dunce::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
            if !seen.insert(canon) {
                continue;
            }
            let mkt = obj
                .get("marketplace")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "_direct")
                .map(str::to_owned);
            let name = obj.get("name").and_then(Value::as_str).unwrap_or_default();
            let cfg_enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
            // Only marketplace plugins have an `enabledPlugins` key (`name@marketplace`).
            let settings_override =
                mkt.as_deref().and_then(|m| disabled_by_settings.get(&format!("{name}@{m}"))).copied();
            let effective = settings_override.unwrap_or(cfg_enabled);
            out.push((dir, mkt, Some(effective)));
        }
    }

    for (dir, mkt) in scan_plugin_container(&copilot_dir.join("installed-plugins"), true) {
        let canon = dunce::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if seen.insert(canon) {
            let folder = dir.file_name().and_then(|s| s.to_str()).unwrap_or_default();
            let settings_override =
                mkt.as_deref().and_then(|m| disabled_by_settings.get(&format!("{folder}@{m}"))).copied();
            out.push((dir, mkt, settings_override));
        }
    }

    // Plugins Copilot loads live from a local directory marketplace: only `enabledPlugins` and the
    // marketplace's `extraKnownMarketplaces` entry record them; nothing is copied.
    for (key, enabled) in &disabled_by_settings {
        let Some((name, marketplace)) = key.rsplit_once('@') else { continue };
        let Some(dir) = copilot_live_plugin_dir(copilot_dir, name, marketplace) else { continue };
        let canon = dunce::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if seen.insert(canon) {
            out.push((dir, Some(marketplace.to_owned()), Some(*enabled)));
        }
    }

    out
}

/// The folder of `name` in a local directory marketplace Copilot knows from `extraKnownMarketplaces`.
fn copilot_live_plugin_dir(copilot_dir: &Path, name: &str, marketplace: &str) -> Option<PathBuf> {
    copilot_live_plugin_dir_in(&[copilot_dir.join("settings.json")], name, marketplace)
}

/// Like [`copilot_live_plugin_dir`], reading `extraKnownMarketplaces` from the first of `settings`
/// files that declares `marketplace` (repository settings before user settings).
fn copilot_live_plugin_dir_in(settings: &[PathBuf], name: &str, marketplace: &str) -> Option<PathBuf> {
    let source = settings.iter().find_map(|path| {
        read_json_object(path).ok()?.get("extraKnownMarketplaces")?.get(marketplace)?.get("source").cloned()
    })?;
    if source.get("source").and_then(Value::as_str) != Some("directory") {
        return None;
    }
    let root = PathBuf::from(source.get("path").and_then(Value::as_str)?);
    let manifest = MARKETPLACE_MANIFEST_PATHS.iter().map(|rel| root.join(rel)).find(|path| path.is_file())?;
    let value = parse_jsonc(&std::fs::read_to_string(manifest).ok()?).ok()?;
    let plugin_root =
        safe_marketplace_subpath(value.pointer("/metadata/pluginRoot").and_then(Value::as_str).unwrap_or_default())?;
    let entry =
        value.get("plugins")?.as_array()?.iter().find(|item| item.get("name").and_then(Value::as_str) == Some(name))?;
    let (dir, _) = resolve_marketplace_entry_source(entry, &root, plugin_root);
    let dir = PathBuf::from(dir);
    dir.is_dir().then_some(dir)
}

/// Copilot loads plugins from a local directory marketplace in place instead of copying them.
pub(super) fn copilot_installs_live(
    source: AgentPluginSource,
    source_kind: &str,
    marketplace: Option<&str>,
    marketplace_source: Option<&str>,
) -> bool {
    source == AgentPluginSource::CopilotUser
        && source_kind == "local"
        && marketplace.is_some_and(|m| !m.trim().is_empty())
        && marketplace_source.is_some_and(|path| Path::new(path).is_absolute())
}

struct ClaudeDiscoveredPlugin {
    dir: PathBuf,
    marketplace: Option<String>,
    enabled: Option<bool>,
    scope: McpScope,
    project_path: Option<PathBuf>,
}

/// Claude Code's configuration directory (see [`crate::native::claude::cli::config_dir`]). The user's
/// environment only says where the one of their own home is.
pub(super) fn claude_config_dir(home: &Path) -> PathBuf {
    claude_config_dir_of(home, crate::manager::home_dir().as_deref(), crate::native::claude::cli::config_dir(&[]))
}

pub(super) fn claude_config_dir_of(home: &Path, own_home: Option<&Path>, configured: Option<PathBuf>) -> PathBuf {
    configured.filter(|_| own_home == Some(home)).unwrap_or_else(|| home.join(".claude"))
}

fn discover_claude_plugins(claude_dir: &Path) -> Vec<ClaudeDiscoveredPlugin> {
    let mut out = Vec::new();
    let mut seen: HashSet<(PathBuf, McpScope, Option<PathBuf>)> = HashSet::new();
    let mut registered_paths = HashSet::new();
    let mut registered_bases = HashSet::new();

    let enabled_map: BTreeMap<String, bool> = std::fs::read_to_string(claude_dir.join("settings.json"))
        .ok()
        .and_then(|t| parse_jsonc(&t).ok())
        .and_then(|v| v.get("enabledPlugins").and_then(Value::as_object).cloned())
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k, v.as_bool()?)))
        .collect();

    if let Ok(text) = std::fs::read_to_string(claude_dir.join("plugins/installed_plugins.json"))
        && let Ok(val) = parse_jsonc(&text)
    {
        // Supports both `{ "plugins": { "name@mkt": [ { "installPath": "..." } ] } }` and flat object/array forms.
        let plugins_val = val.get("plugins").unwrap_or(&val);
        if let Some(obj) = plugins_val.as_object() {
            for (key, entry_val) in obj {
                let (plug_name, mkt) = match key.split_once('@') {
                    Some((n, m)) => (n, (!m.is_empty()).then(|| m.to_owned())),
                    None => (key.as_str(), None),
                };
                let candidates: Vec<&Value> = match entry_val {
                    Value::Array(arr) => arr.iter().collect(),
                    v @ Value::Object(_) => vec![v],
                    _ => Vec::new(),
                };
                for c in candidates {
                    let Some(raw_path) = c
                        .get("installPath")
                        .or_else(|| c.get("path"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let dir = PathBuf::from(raw_path);
                    if !dir.is_dir() {
                        continue;
                    }
                    let scope = match c.get("scope").and_then(Value::as_str) {
                        Some("project") | Some("local") => McpScope::Workspace,
                        _ => McpScope::User,
                    };
                    let project_path = c
                        .get("projectPath")
                        .and_then(Value::as_str)
                        .filter(|path| !path.trim().is_empty())
                        .map(PathBuf::from);
                    let canon = dunce::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
                    registered_paths.insert(canon.clone());
                    if let Some(base) = dir.parent() {
                        registered_bases.insert(dunce::canonicalize(base).unwrap_or_else(|_| base.to_path_buf()));
                    }
                    if seen.insert((canon, scope, project_path.clone())) {
                        let en = lookup_plugin_bool(&enabled_map, plug_name, mkt.as_deref()).copied();
                        out.push(ClaudeDiscoveredPlugin {
                            dir,
                            marketplace: mkt.clone(),
                            enabled: en,
                            scope,
                            project_path,
                        });
                    }
                }
            }
        }
    }

    for (dir, mkt) in scan_versioned_plugin_container(&claude_dir.join("plugins/cache"), false) {
        let canon = dunce::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if registered_paths.contains(&canon) {
            continue;
        }
        if dir
            .parent()
            .is_some_and(|base| registered_bases.contains(&dunce::canonicalize(base).unwrap_or_else(|_| base.into())))
        {
            continue;
        }
        if seen.insert((canon, McpScope::User, None)) {
            let folder = dir.parent().and_then(Path::file_name).and_then(|s| s.to_str()).unwrap_or_default();
            let en = lookup_plugin_bool(&enabled_map, folder, mkt.as_deref()).copied();
            out.push(ClaudeDiscoveredPlugin {
                dir,
                marketplace: mkt,
                enabled: en,
                scope: McpScope::User,
                project_path: None,
            });
        }
    }

    out
}

pub(super) fn read_extra_known_marketplaces(ws: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for rel in [".claude/settings.json", ".github/copilot/settings.json"] {
        if let Ok(text) = std::fs::read_to_string(ws.join(rel))
            && let Ok(val) = parse_jsonc(&text)
            && let Some(obj) = val.get("extraKnownMarketplaces").and_then(Value::as_object)
        {
            for (_, spec) in obj {
                if let Some(repo) = spec.pointer("/source/repo").and_then(Value::as_str) {
                    out.push(repo.to_owned());
                } else if let Some(url) = spec.pointer("/source/url").and_then(Value::as_str) {
                    out.push(url.to_owned());
                }
            }
        }
    }
    out
}

fn monorepo_plugin_subdirs(root: &Path, max_depth: usize) -> Vec<PathBuf> {
    if max_depth == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for dir in sorted_dirs(root) {
        let Some(name) = dir.file_name().and_then(|s| s.to_str()) else { continue };
        if SKIP_DIRS.contains(&name) || name == ".openidea" {
            continue;
        }
        if [".claude/plugins", ".github/plugins", ".codex/plugins", ".cursor/plugins", ".gemini/extensions"]
            .iter()
            .any(|rel| dir.join(rel).is_dir())
        {
            out.push(dir.clone());
        }
        if max_depth > 1 {
            out.extend(monorepo_plugin_subdirs(&dir, max_depth - 1));
        }
    }
    out
}
