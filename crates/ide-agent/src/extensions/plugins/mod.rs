//! Agent Plugins hub (`#6872`): native multi-harness bundle discovery, capability consent,
//! source labels for projected Skills/MCP/Memory views, marketplace browsing, and pinned
//! installation into each harness's own plugin store.

mod capabilities;
pub(crate) mod discover;
mod enable;
mod files;
mod inspect;
mod install;
mod json_edit;
mod marketplace;
mod native_store;
pub(crate) mod projection;
mod register;
#[cfg(test)]
mod tests;

use crate::model::{
    AgentPlugin, AgentPluginCatalog, AgentPluginConfigFieldKind, AgentPluginFormat, AgentPluginOrigin,
    AgentPluginState, AgentSkillSource, McpScope,
};
#[cfg(test)]
use discover::claude_config_dir_of;
pub use discover::discover_plugins;
use discover::source_slug;
pub use enable::set_plugin_enabled;
use ide_ai::SecretStore as EnvSecrets;
use ide_core::settings::{AgentPluginEntryPolicy, AgentPluginSettings};
pub use inspect::inspect_plugin_dir;
pub use install::{install_plugin, preview_plugin};
pub use marketplace::{browse_marketplace, discover_marketplaces};
pub use projection::{projected_mcp_servers, projected_memory_entries, projected_skill_roots};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// Maximum files allowed inside one installed agent plugin bundle.
pub const MAX_PLUGIN_FILES: usize = 512;

/// Maximum unpacked bytes allowed inside one installed agent plugin bundle (8 MiB).
pub const MAX_PLUGIN_BYTES: u64 = 8 << 20;

const SKIP_DIRS: &[&str] = &["node_modules", "target", "dist", "build", "out", "vendor", "coverage", ".git", ".idea"];

const MANIFEST_CANDIDATES: &[(&str, AgentPluginFormat)] = &[
    ("plugin.json", AgentPluginFormat::AgentPluginsV1),
    (".openidea/plugin.json", AgentPluginFormat::OpenIdea),
    (".claude-plugin/plugin.json", AgentPluginFormat::Claude),
    (".plugin/plugin.json", AgentPluginFormat::Copilot),
    (".github/plugin/plugin.json", AgentPluginFormat::Copilot),
    (".codex-plugin/plugin.json", AgentPluginFormat::Codex),
    ("gemini-extension.json", AgentPluginFormat::GeminiExtension),
];

const MARKETPLACE_MANIFEST_PATHS: &[&str] = &[
    "marketplace.json",
    ".claude-plugin/marketplace.json",
    ".plugin/marketplace.json",
    ".github/plugin/marketplace.json",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledPluginProvenance {
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subpath: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marketplace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marketplace_source: Option<String>,
}

/// Policy inputs resolved for a project or global Settings window.
#[derive(Clone, Debug)]
pub struct PluginsPolicy {
    pub user: AgentPluginSettings,
    pub workspace: AgentPluginSettings,
    pub workspace_trusted: bool,
    pub workspace_roots: Vec<PathBuf>,
    /// Capability approvals ([`capability_approval_key`]) the user granted on this machine. Kept
    /// apart from settings, which only hold plugin configuration.
    pub approved_capabilities: BTreeSet<String>,
}

impl Default for PluginsPolicy {
    fn default() -> Self {
        Self {
            user: AgentPluginSettings::default(),
            workspace: AgentPluginSettings::default(),
            workspace_trusted: true,
            workspace_roots: Vec::new(),
            approved_capabilities: BTreeSet::new(),
        }
    }
}

/// Key recording that the user approved `plugin`'s current executable capabilities, or `None`
/// when the plugin has nothing to approve.
pub fn capability_approval_key(plugin: &AgentPlugin) -> Option<String> {
    let hash = plugin.capabilities.capability_hash.as_deref()?;
    Some(format!("{}#{hash}", plugin_policy_key(plugin)))
}

/// Skill root projected by an enabled agent plugin into `skills.rs`.
#[derive(Clone, Debug)]
pub struct ProjectedSkillRoot {
    pub dir: PathBuf,
    pub plugin_id: String,
    pub plugin_name: String,
    pub source: AgentSkillSource,
}

pub fn normalize_provider_id(provider: &str) -> &str {
    let base = provider.strip_suffix("-acp").unwrap_or(provider);
    match base {
        "claude-code" => "claude",
        "github-copilot" | "copilot-cli" => "copilot",
        "gemini-cli" => "gemini",
        "cursor-agent" => "cursor",
        _ if base == "hermes" || base.starts_with("hermes-") => "hermes",
        _ => base,
    }
}

/// Resolves discovered plugins against Workspace Trust and native enablement.
pub fn resolve_plugins(
    discovered: Vec<AgentPlugin>,
    policy: &PluginsPolicy,
    _secrets: Option<&dyn EnvSecrets>,
) -> Vec<AgentPluginState> {
    let trusted = policy.workspace_trusted;
    discovered
        .into_iter()
        .map(|mut plugin| {
            let user_pol = lookup_entry_policy(&policy.user.entries, &plugin);
            let ws_pol = lookup_entry_policy(&policy.workspace.entries, &plugin);

            for field in &mut plugin.config_fields {
                if field.kind == AgentPluginConfigFieldKind::Secret {
                    field.value.clear();
                    field.has_secret = false;
                } else {
                    let val = ws_pol
                        .filter(|_| trusted)
                        .and_then(|p| p.config.get(&field.key))
                        .or_else(|| user_pol.and_then(|p| p.config.get(&field.key)))
                        .or(field.default_value.as_ref())
                        .cloned()
                        .unwrap_or_default();
                    field.value = val;
                }
            }

            if !trusted && plugin.scope == McpScope::Workspace {
                return AgentPluginState {
                    plugin,
                    enabled: false,
                    origin: AgentPluginOrigin::Trust,
                    consent_required: false,
                };
            }

            // A consent-requiring plugin without a computed hash can never match an approval.
            let consent_required = plugin.capabilities.requires_consent
                && !capability_approval_key(&plugin).is_some_and(|key| policy.approved_capabilities.contains(&key));
            let origin = if consent_required { AgentPluginOrigin::Consent } else { AgentPluginOrigin::None };

            AgentPluginState { enabled: plugin.default_enabled && !consent_required, plugin, origin, consent_required }
        })
        .collect()
}

/// Builds the full [`AgentPluginCatalog`] including discovered/configured marketplaces and projection counts.
pub fn resolve_catalog(
    discovered: Vec<AgentPlugin>,
    policy: &PluginsPolicy,
    home: Option<&Path>,
    _secrets: Option<&dyn EnvSecrets>,
) -> AgentPluginCatalog {
    let states = resolve_plugins(discovered, policy, _secrets);
    let mut projected_skills = 0u32;
    let mut projected_mcp_servers = 0u32;
    let mut projected_rules = 0u32;
    for s in &states {
        if s.enabled {
            projected_skills = projected_skills.saturating_add(s.plugin.capabilities.skill_count);
            projected_mcp_servers = projected_mcp_servers.saturating_add(s.plugin.capabilities.mcp_count);
            projected_rules = projected_rules.saturating_add(s.plugin.capabilities.rule_count);
        }
    }
    let marketplaces = discover_marketplaces(policy, home);
    AgentPluginCatalog { plugins: states, marketplaces, projected_skills, projected_mcp_servers, projected_rules }
}

/// Returns skill directories projected by enabled agent plugins (optionally filtered for `provider`).
/// The rows whose enablement decides what a plugin contributes: a workspace override (a row from a
/// project's native settings) replaces the user-scope row of the same installed plugin, so a
/// plugin disabled for the workspace is not projected through its globally enabled row.
fn effective_projection_states(states: &[AgentPluginState]) -> impl Iterator<Item = &AgentPluginState> {
    let overridden: HashSet<(&'static str, PathBuf)> = states
        .iter()
        .filter(|state| state.plugin.scope == McpScope::Workspace)
        .map(|state| (source_slug(state.plugin.source), state.plugin.root_path.0.clone()))
        .collect();
    states.iter().filter(move |state| {
        state.enabled
            && !(state.plugin.scope == McpScope::User
                && overridden.contains(&(source_slug(state.plugin.source), state.plugin.root_path.0.clone())))
    })
}

fn lookup_entry_policy<'a>(
    map: &'a BTreeMap<String, AgentPluginEntryPolicy>,
    plugin: &AgentPlugin,
) -> Option<&'a AgentPluginEntryPolicy> {
    map.get(&plugin_policy_key(plugin))
}

fn lookup_plugin_bool<'a>(map: &'a BTreeMap<String, bool>, name: &str, marketplace: Option<&str>) -> Option<&'a bool> {
    if let Some(m) = marketplace
        && let Some(v) = map.get(&format!("{name}@{m}")).or_else(|| map.get(&format!("{m}/{name}")))
    {
        return Some(v);
    }
    map.get(name)
}

fn plugin_base_id(name: &str, marketplace: Option<&str>) -> String {
    match marketplace.map(str::trim).filter(|m| !m.is_empty()) {
        Some(m) => format!("{}@{m}", sanitize_plugin_slug(name)),
        None => sanitize_plugin_slug(name),
    }
}

/// A row's id: harness, scope, `name@marketplace`, and a digest of the installed folder and the
/// owning workspace, so ids never depend on discovery order and a stale id cannot reach another
/// owner's row.
fn stable_plugin_id(plugin: &AgentPlugin) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(plugin.root_path.0.to_string_lossy().as_bytes());
    hasher.update(b"\0");
    if let Some(root) = &plugin.workspace_root {
        hasher.update(root.0.to_string_lossy().as_bytes());
    }
    let scope = match plugin.scope {
        McpScope::User => "user",
        McpScope::Workspace => "workspace",
    };
    format!(
        "{}:{scope}:{}#{}",
        source_slug(plugin.source),
        plugin_base_id(&plugin.name, plugin.marketplace.as_deref()),
        &hasher.finalize().to_hex()[..10]
    )
}

/// Stable `agents.plugins.entries` key (`<harness>:<plugin>@<marketplace>`). Unlike
/// [`AgentPlugin::id`], it does not depend on discovery order or on which other plugins exist.
pub fn plugin_policy_key(plugin: &AgentPlugin) -> String {
    format!("{}:{}", source_slug(plugin.source), plugin_base_id(&plugin.name, plugin.marketplace.as_deref()))
}

pub fn sanitize_plugin_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch == '.' {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 64 {
            break;
        }
    }
    let trimmed = out.trim_matches(['-', '.']);
    if trimmed.is_empty() { "plugin".into() } else { trimmed.to_owned() }
}

#[test]
fn a_configured_claude_directory_is_the_one_of_the_users_own_home() {
    let (own, other) = (Path::new("/home/me"), Path::new("/home/other"));
    let configured = || Some(PathBuf::from("/data/claude"));
    assert_eq!(claude_config_dir_of(own, Some(own), configured()), Path::new("/data/claude"));
    assert_eq!(claude_config_dir_of(other, Some(own), configured()), Path::new("/home/other/.claude"));
    assert_eq!(claude_config_dir_of(own, Some(own), None), Path::new("/home/me/.claude"));
}
