//! Turning a plugin on or off in its harness's settings.

use crate::extensions::plugins::inspect::parse_jsonc;
use crate::extensions::plugins::json_edit::{
    read_json_object, set_json_plugin_enabled, set_json_top_level_value, write_native_text,
};
use crate::extensions::plugins::native_store::{native_settings_path, plugin_native_key};
use crate::extensions::plugins::register::{
    copilot_marketplace_key, set_copilot_installed_enabled, take_comment_only_trivia,
};
use crate::model::{AgentPlugin, AgentPluginSource, McpScope};
use ide_core::{IdeError, IdeResult};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn set_codex_plugin_enabled(path: &Path, key: &str, enabled: bool) -> IdeResult<()> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let mut document = if text.trim().is_empty() {
        toml_edit::DocumentMut::new()
    } else {
        text.parse::<toml_edit::DocumentMut>()
            .map_err(|e| IdeError::invalid(format!("Invalid {}: {e}", path.display())))?
    };
    let leading = take_comment_only_trivia(&mut document);
    if !document.contains_key("plugins") {
        let mut table = toml_edit::Table::new();
        table.set_implicit(true);
        document["plugins"] = toml_edit::Item::Table(table);
    }
    let plugins = document["plugins"]
        .as_table_mut()
        .ok_or_else(|| IdeError::invalid(format!("{} [plugins] is not a table", path.display())))?;
    if !plugins.contains_key(key) {
        plugins.insert(key, toml_edit::Item::Table(toml_edit::Table::new()));
    }
    let plugin = plugins[key]
        .as_table_mut()
        .ok_or_else(|| IdeError::invalid(format!("{} [plugins.{key}] is not a table", path.display())))?;
    plugin["enabled"] = toml_edit::value(enabled);
    write_native_text(path, &format!("{leading}{document}"))
}

pub(super) fn gemini_scope_path(
    scope: McpScope,
    home: Option<&Path>,
    workspace_root: Option<&Path>,
) -> IdeResult<PathBuf> {
    match scope {
        McpScope::User => {
            home.ok_or_else(|| IdeError::unavailable("Cannot locate user home directory")).map(Path::to_path_buf)
        }
        McpScope::Workspace => workspace_root
            .ok_or_else(|| IdeError::invalid("Open a project to configure workspace agent plugins"))
            .map(Path::to_path_buf),
    }
}

pub(super) fn gemini_enablement_rule(path: &Path, enabled: bool) -> String {
    let mut normalized = path.to_string_lossy().replace('\\', "/");
    if !normalized.starts_with('/') {
        normalized.insert(0, '/');
    }
    normalized = format!("{}/", normalized.trim_end_matches('/'));
    format!("{}{}*", if enabled { "" } else { "!" }, normalized)
}

fn gemini_rule_base(rule: &str) -> (String, bool, bool) {
    let (without_bang, disabled) = match rule.strip_prefix('!') {
        Some(value) => (value, true),
        None => (rule, false),
    };
    let (base, include_subdirs) = match without_bang.strip_suffix('*') {
        Some(value) => (value, true),
        None => (without_bang, false),
    };
    (base.to_owned(), disabled, include_subdirs)
}

/// Whether `extension-enablement.json` has a rule of the workspace's own (what
/// `gemini extensions enable/disable --scope workspace` writes there), as opposed to one it
/// inherits, such as the user-scope rule for the home folder.
pub(super) fn gemini_workspace_owns_rule(path: &Path, name: &str, workspace: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(path) else { return false };
    let Ok(root) = parse_jsonc(&text) else { return false };
    let (own_base, _, _) = gemini_rule_base(&gemini_enablement_rule(workspace, true));
    root.get(name)
        .and_then(|e| e.get("overrides"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|rule| gemini_rule_base(rule).0 == own_base)
}

pub(super) fn read_gemini_plugin_enabled(path: &Path, name: &str, scope_path: &Path) -> Option<bool> {
    let text = std::fs::read_to_string(path).ok()?;
    let root = parse_jsonc(&text).ok()?;
    let overrides = root.get(name)?.get("overrides")?.as_array()?.iter().filter_map(Value::as_str);
    let current = format!("{}/", scope_path.to_string_lossy().replace('\\', "/").trim_end_matches('/'));
    let current = if current.starts_with('/') { current } else { format!("/{current}") };
    let mut enabled = true;
    let mut matched = false;
    for rule in overrides {
        let (base, disabled, include_subdirs) = gemini_rule_base(rule);
        let applies = if include_subdirs { current.starts_with(&base) } else { current == base };
        if applies {
            enabled = !disabled;
            matched = true;
        }
    }
    matched.then_some(enabled)
}

fn set_gemini_plugin_enabled(path: &Path, name: &str, enabled: bool, scope_path: &Path) -> IdeResult<()> {
    let mut root = read_json_object(path)?;
    let extension = root
        .entry(name.to_owned())
        .or_insert_with(|| json!({ "overrides": [] }))
        .as_object_mut()
        .ok_or_else(|| IdeError::invalid(format!("{}.{} is not an object", path.display(), name)))?;
    let overrides = extension
        .entry("overrides")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| IdeError::invalid(format!("{}.{}.overrides is not an array", path.display(), name)))?;
    let rule = gemini_enablement_rule(scope_path, enabled);
    let (new_base, _, new_include_subdirs) = gemini_rule_base(&rule);
    overrides.retain(|value| {
        let Some(existing) = value.as_str() else { return true };
        let (base, _, include_subdirs) = gemini_rule_base(existing);
        if base == new_base {
            return false;
        }
        !(new_include_subdirs && include_subdirs && base.starts_with(&new_base))
    });
    overrides.push(json!(rule));
    let extension = root
        .get(name)
        .cloned()
        .ok_or_else(|| IdeError::invalid(format!("Missing Gemini extension state for `{name}`")))?;
    set_json_top_level_value(path, name, &extension)
}

/// Serializes read-modify-write edits of native harness configs within this process.
static NATIVE_CONFIG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(super) fn native_config_guard() -> std::sync::MutexGuard<'static, ()> {
    NATIVE_CONFIG_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Writes an enabled/disabled value to the native configuration owned by the harness.
pub fn set_plugin_enabled(
    plugin: &AgentPlugin,
    enabled: bool,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
) -> IdeResult<()> {
    let _guard = native_config_guard();
    set_plugin_enabled_locked(plugin, enabled, user_home, workspace_root)
}

pub(super) fn set_plugin_enabled_locked(
    plugin: &AgentPlugin,
    enabled: bool,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
) -> IdeResult<()> {
    // A workspace row is enabled in the workspace that discovered it, not the window's primary root.
    let workspace_root = plugin.workspace_root.as_ref().map(|root| root.0.as_path()).or(workspace_root);
    let path = native_settings_path(plugin.source, plugin.scope, user_home, workspace_root)?;
    match (plugin.source, plugin.scope) {
        (AgentPluginSource::GeminiUser, _) => {
            let scope_path = gemini_scope_path(plugin.scope, user_home, workspace_root)?;
            set_gemini_plugin_enabled(&path, &plugin.name, enabled, &scope_path)
        }
        (AgentPluginSource::CodexUser, _) => set_codex_plugin_enabled(&path, &plugin_native_key(plugin), enabled),
        (AgentPluginSource::ClaudeUser, _) => set_json_plugin_enabled(&path, &plugin_native_key(plugin), enabled),
        (AgentPluginSource::CopilotUser, McpScope::Workspace) => {
            let key = copilot_marketplace_key(plugin).ok_or_else(|| {
                IdeError::invalid("Copilot repository settings can only enable plugins from a marketplace")
            })?;
            set_json_plugin_enabled(&path, &key, enabled)
        }
        (AgentPluginSource::CopilotUser, McpScope::User) => {
            // Mirrors `copilot plugin enable/disable`: marketplace plugins keep `enabledPlugins` in
            // settings.json and their `installedPlugins` record in sync; direct installs only have the record.
            if let Some(key) = copilot_marketplace_key(plugin) {
                set_json_plugin_enabled(&path, &key, enabled)?;
            }
            let home = user_home.ok_or_else(|| IdeError::unavailable("Cannot locate user home directory"))?;
            let updated = set_copilot_installed_enabled(&home.join(".copilot/config.json"), plugin, enabled)?;
            if !updated && copilot_marketplace_key(plugin).is_none() {
                return Err(IdeError::not_found(format!(
                    "Copilot has no installed record for `{}`; reinstall it with Copilot",
                    plugin.name
                )));
            }
            Ok(())
        }
    }
}
