//! Where each harness keeps its plugins and their settings.

use super::{lookup_plugin_bool, normalize_provider_id};
use crate::extensions::plugins::discover::claude_config_dir;
use crate::extensions::plugins::enable::{gemini_scope_path, gemini_workspace_owns_rule, read_gemini_plugin_enabled};
use crate::extensions::plugins::inspect::parse_jsonc;
use crate::extensions::plugins::install::native_plugin_install_version;
use crate::model::{AgentPlugin, AgentPluginFormat, AgentPluginSource, McpScope};
use ide_core::{IdeError, IdeResult};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) fn source_for_harness(harness: &str) -> IdeResult<AgentPluginSource> {
    match normalize_provider_id(harness) {
        "claude" => Ok(AgentPluginSource::ClaudeUser),
        "copilot" => Ok(AgentPluginSource::CopilotUser),
        "codex" => Ok(AgentPluginSource::CodexUser),
        "gemini" => Ok(AgentPluginSource::GeminiUser),
        other => Err(IdeError::invalid(format!("Unsupported agent plugin harness `{other}`"))),
    }
}

pub(super) fn supports_harness(formats: &[AgentPluginFormat], harness: &str) -> bool {
    match normalize_provider_id(harness) {
        "claude" => formats.contains(&AgentPluginFormat::Claude),
        "copilot" => {
            formats.contains(&AgentPluginFormat::Copilot)
                || formats.contains(&AgentPluginFormat::Claude)
                || formats.contains(&AgentPluginFormat::AgentPluginsV1)
        }
        "codex" => {
            formats.contains(&AgentPluginFormat::Codex)
                || formats.contains(&AgentPluginFormat::Claude)
                || formats.contains(&AgentPluginFormat::AgentPluginsV1)
        }
        "gemini" => formats.contains(&AgentPluginFormat::GeminiExtension),
        _ => false,
    }
}

/// The harness's plugin store; installs never write outside it.
fn native_store_root(source: AgentPluginSource, user_home: Option<&Path>) -> IdeResult<PathBuf> {
    let home = user_home.ok_or_else(|| IdeError::unavailable("Cannot locate user home directory"))?;
    Ok(home.join(match source {
        AgentPluginSource::ClaudeUser => return Ok(claude_config_dir(home).join("plugins/cache")),
        AgentPluginSource::CopilotUser => ".copilot/installed-plugins",
        AgentPluginSource::CodexUser => ".codex/plugins/cache",
        AgentPluginSource::GeminiUser => ".gemini/extensions",
    }))
}

/// A marketplace or plugin name used verbatim as one folder name, as the harness CLIs do.
pub(super) fn store_segment(raw: &str, what: &str) -> IdeResult<String> {
    let name = raw.trim();
    let safe = !name.is_empty()
        && !matches!(name, "." | "..")
        && !name.starts_with('.')
        && !name.chars().any(|c| matches!(c, '/' | '\\' | ':') || c.is_control());
    if safe { Ok(name.to_owned()) } else { Err(IdeError::invalid(format!("Invalid {what} name `{name}`"))) }
}

pub(super) fn native_plugin_dir(
    source: AgentPluginSource,
    user_home: Option<&Path>,
    marketplace: Option<&str>,
) -> IdeResult<PathBuf> {
    let store = native_store_root(source, user_home)?;
    let marketplace = marketplace.map(str::trim).filter(|m| !m.is_empty());
    Ok(match source {
        AgentPluginSource::ClaudeUser => store.join(store_segment(
            marketplace.ok_or_else(|| IdeError::invalid("Claude Code plugins require a named marketplace"))?,
            "marketplace",
        )?),
        AgentPluginSource::CopilotUser | AgentPluginSource::CodexUser => match marketplace {
            Some(m) => store.join(store_segment(m, "marketplace")?),
            None => store.join("_direct"),
        },
        AgentPluginSource::GeminiUser => store,
    })
}

pub(super) fn plugin_native_key(plugin: &AgentPlugin) -> String {
    plugin
        .marketplace
        .as_deref()
        .filter(|m| !m.is_empty() && *m != "_direct")
        .map(|m| format!("{}@{m}", plugin.name))
        .unwrap_or_else(|| plugin.name.clone())
}

pub(super) fn native_settings_path(
    source: AgentPluginSource,
    scope: McpScope,
    home: Option<&Path>,
    workspace_root: Option<&Path>,
) -> IdeResult<PathBuf> {
    let root = match scope {
        McpScope::User => home.ok_or_else(|| IdeError::unavailable("Cannot locate user home directory"))?,
        McpScope::Workspace => {
            workspace_root.ok_or_else(|| IdeError::invalid("Open a project to configure workspace agent plugins"))?
        }
    };
    Ok(match (source, scope) {
        (AgentPluginSource::ClaudeUser, McpScope::User) => claude_config_dir(root).join("settings.json"),
        (AgentPluginSource::ClaudeUser, McpScope::Workspace) => root.join(".claude/settings.json"),
        (AgentPluginSource::CopilotUser, McpScope::User) => root.join(".copilot/settings.json"),
        (AgentPluginSource::CopilotUser, McpScope::Workspace) => root.join(".github/copilot/settings.json"),
        (AgentPluginSource::CodexUser, McpScope::User) => root.join(".codex/config.toml"),
        (AgentPluginSource::CodexUser, McpScope::Workspace) => root.join(".codex/config.toml"),
        (AgentPluginSource::GeminiUser, _) => home
            .ok_or_else(|| IdeError::unavailable("Cannot locate user home directory"))?
            .join(".gemini/extensions/extension-enablement.json"),
    })
}

pub(super) fn read_codex_plugin_states(config_toml: &Path) -> BTreeMap<String, bool> {
    let Ok(text) = std::fs::read_to_string(config_toml) else { return BTreeMap::new() };
    let Ok(val) = toml::from_str::<toml::Value>(&text) else { return BTreeMap::new() };
    let Some(tbl) = val.get("plugins").and_then(toml::Value::as_table) else { return BTreeMap::new() };
    let mut out = BTreeMap::new();
    for (k, v) in tbl {
        if let Some(en) = v.get("enabled").and_then(toml::Value::as_bool) {
            out.insert(k.clone(), en);
        }
    }
    out
}

pub(super) fn native_plugin_enabled(
    source: AgentPluginSource,
    scope: McpScope,
    home: Option<&Path>,
    workspace_root: Option<&Path>,
    name: &str,
    marketplace: Option<&str>,
) -> Option<bool> {
    let path = native_settings_path(source, scope, home, workspace_root).ok()?;
    if source == AgentPluginSource::GeminiUser {
        let scope_path = gemini_scope_path(scope, home, workspace_root).ok()?;
        if scope == McpScope::Workspace && !gemini_workspace_owns_rule(&path, name, &scope_path) {
            return None;
        }
        return read_gemini_plugin_enabled(&path, name, &scope_path);
    }
    if source == AgentPluginSource::CopilotUser {
        // Copilot keys repository and user `enabledPlugins` by `name@marketplace` only.
        let key = format!("{name}@{}", marketplace.filter(|m| !m.is_empty() && *m != "_direct")?);
        return json_plugin_enabled_map(&path).get(&key).copied();
    }
    let map = if source == AgentPluginSource::CodexUser {
        read_codex_plugin_states(&path)
    } else {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| parse_jsonc(&text).ok())
            .and_then(|value| value.get("enabledPlugins").and_then(Value::as_object).cloned())
            .into_iter()
            .flatten()
            .filter_map(|(key, value)| value.as_bool().map(|enabled| (key, enabled)))
            .collect()
    };
    lookup_plugin_bool(&map, name, marketplace).copied()
}

/// Folder an install of `name` would occupy in `source`'s user store.
pub(super) fn native_install_dir(
    source: AgentPluginSource,
    name: &str,
    version: Option<&str>,
    tree_sha: Option<&str>,
    user_home: Option<&Path>,
    marketplace: Option<&str>,
) -> Option<PathBuf> {
    let container = native_plugin_dir(source, user_home, marketplace).ok()?;
    let slug = store_segment(name, "plugin").ok()?;
    Some(match source {
        AgentPluginSource::ClaudeUser | AgentPluginSource::CodexUser => {
            container.join(&slug).join(native_plugin_install_version(source, version, tree_sha))
        }
        AgentPluginSource::CopilotUser | AgentPluginSource::GeminiUser => container.join(slug),
    })
}

pub(super) fn json_plugin_enabled_map(path: &Path) -> BTreeMap<String, bool> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| parse_jsonc(&text).ok())
        .and_then(|value| value.get("enabledPlugins").and_then(Value::as_object).cloned())
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| value.as_bool().map(|enabled| (key, enabled)))
        .collect()
}
