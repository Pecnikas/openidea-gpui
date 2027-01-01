//! Agent plugins and their marketplaces.

use crate::model::mcp::McpScope;
use ide_core::IpcPath;
use serde::{Deserialize, Serialize};
use specta::Type;

/// Which workspace, user, or CLI store an agent plugin bundle was discovered in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentPluginSource {
    /// `~/.copilot/installed-plugins/{<marketplace>,_direct}/*`.
    #[default]
    CopilotUser,
    /// `~/.claude/plugins/installed_plugins.json` & `~/.claude/plugins/cache/*`.
    ClaudeUser,
    /// `~/.codex/plugins/cache/*`.
    CodexUser,
    /// `~/.gemini/extensions/*`.
    GeminiUser,
}

/// Manifest format(s) recognized inside an agent plugin directory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentPluginFormat {
    /// Vendor-neutral Agent Plugins 1.0 / 1.1 (`plugin.json` with `$schema`).
    #[default]
    AgentPluginsV1,
    /// `.openidea/plugin.json`.
    OpenIdea,
    /// `.claude-plugin/plugin.json`.
    Claude,
    /// `.plugin/plugin.json`, `.github/plugin/plugin.json`, or legacy root `plugin.json`.
    Copilot,
    /// `.codex-plugin/plugin.json`.
    Codex,
    /// `gemini-extension.json`.
    GeminiExtension,
}

/// Which policy layer decided an [`AgentPluginState::enabled`] status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentPluginOrigin {
    /// Native harness configuration owns the enabled state.
    #[default]
    None,
    /// Locked `Off` because the workspace is untrusted.
    Trust,
    /// Locked `Off` until executable capabilities (stdio MCP / lifecycle hooks) are approved.
    Consent,
}

/// Data type of a plugin `userConfig` / `variables` / `settings` option.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentPluginConfigFieldKind {
    #[default]
    String,
    Number,
    Boolean,
    Secret,
}

/// One configurable option declared by an agent plugin (`userConfig`, `variables`, or Gemini `settings`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPluginConfigField {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub kind: AgentPluginConfigFieldKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub default_value: Option<String>,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub env_var: Option<String>,
    /// Current non-sensitive value (always empty when `kind == Secret`).
    #[serde(default)]
    pub value: String,
    /// True when a secret is stored in OS Keychain for this field.
    #[serde(default)]
    pub has_secret: bool,
}

/// Summary of components and executable capabilities bundled inside an agent plugin.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPluginCapabilities {
    pub skill_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skill_names: Vec<String>,
    pub mcp_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_names: Vec<String>,
    pub rule_count: u32,
    pub subagent_count: u32,
    pub command_count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hook_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stdio_commands: Vec<String>,
    /// Language server commands (`.lsp.json`, `lsp.json`, a manifest's `lspServers`) the agent starts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lsp_commands: Vec<String>,
    /// Commands the agent keeps running in the background (`monitors/monitors.json`, a manifest's `monitors`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub monitor_commands: Vec<String>,
    /// Copilot extensions (JavaScript modules Copilot CLI runs with Node.js), by path in the plugin.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub has_lsp: bool,
    #[serde(default)]
    pub has_canvas_or_app: bool,
    /// Harnesses that have native non-portable components (hooks, subagents, canvases/apps, LSP) in this bundle.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub native_harnesses: Vec<String>,
    /// Deterministic BLAKE3 hex digest of executable capabilities (`stdio_commands`, `lsp_commands`, `monitor_commands`, `extensions` and `hook_files` contents).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub capability_hash: Option<String>,
    #[serde(default)]
    pub requires_consent: bool,
}

/// One discovered agent plugin bundle on disk (or built-in).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPlugin {
    pub id: String,
    pub name: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub version: Option<String>,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub marketplace: Option<String>,
    pub source: AgentPluginSource,
    /// Scope this bundle is installed in. Native plugin folders and enablement config are
    /// resolved relative to this scope.
    pub scope: McpScope,
    /// Workspace whose native configuration owns this row's enablement (workspace scope only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub workspace_root: Option<IpcPath>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also_in: Vec<AgentPluginSource>,
    pub formats: Vec<AgentPluginFormat>,
    pub root_path: IpcPath,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub manifest_path: Option<IpcPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub readme_path: Option<IpcPath>,
    pub default_enabled: bool,
    pub approx_tokens: u32,
    pub capabilities: AgentPluginCapabilities,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub config_fields: Vec<AgentPluginConfigField>,
    pub valid: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

/// Resolved agent plugin state paired with its policy origin and consent status.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPluginState {
    pub plugin: AgentPlugin,
    pub enabled: bool,
    pub origin: AgentPluginOrigin,
    /// True when executable stdio MCP / hook capabilities require user approval before enabling.
    pub consent_required: bool,
}

/// Summary of a configured or repository-discovered plugin marketplace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentMarketplaceInfo {
    pub id: String,
    pub name: String,
    pub source: String,
    pub scope: McpScope,
    /// True when discovered from a harness-native marketplace/configuration file.
    pub discovered: bool,
}

/// Full catalog returned to Settings › Agents › Plugins.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPluginCatalog {
    pub plugins: Vec<AgentPluginState>,
    pub marketplaces: Vec<AgentMarketplaceInfo>,
    pub projected_skills: u32,
    pub projected_mcp_servers: u32,
    pub projected_rules: u32,
}

/// One installable plugin entry listed inside a marketplace or repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentMarketplaceCandidate {
    pub name: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub version: Option<String>,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub marketplace: Option<String>,
    /// Source spec to pass to preview (`"owner/repo[/subpath][@ref]"` or local directory path).
    pub source_spec: String,
    pub subpath: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    pub already_installed_user: bool,
    pub already_installed_workspace: bool,
}

/// Result of browsing a marketplace (`owner/repo`, local marketplace path, or direct plugin repo).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentMarketplaceBrowseResult {
    pub source: String,
    pub marketplace_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub tree_sha: Option<String>,
    pub candidates: Vec<AgentMarketplaceCandidate>,
}

/// Whether a previewed plugin can be installed for one harness, and where it is already installed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPluginInstallTarget {
    pub harness: String,
    pub supported: bool,
    /// Why the harness cannot install this plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub reason: Option<String>,
    /// Whether this harness can enable the plugin for just one workspace.
    pub workspace_supported: bool,
    /// This harness already records the plugin for the user / for the current workspace.
    pub installed_user: bool,
    pub installed_workspace: bool,
    /// The harness store already holds this plugin version's folder, so installing replaces it.
    pub overwrite_required: bool,
}

/// Security and capability preview of an agent plugin bundle before installation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentPluginPreview {
    /// `"github"` or `"local"`.
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub owner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub tree_sha: Option<String>,
    /// Pinned commit SHA from preview when `source_kind == "github"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub subpath: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub local_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub marketplace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub marketplace_source: Option<String>,
    pub name: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub version: Option<String>,
    pub description: String,
    pub formats: Vec<AgentPluginFormat>,
    pub capabilities: AgentPluginCapabilities,
    pub files: Vec<RemoteSkillFile>,
    pub scan_warnings: Vec<SkillScanWarning>,
    /// Per-harness install eligibility and existing installs for this plugin and marketplace.
    pub targets: Vec<AgentPluginInstallTarget>,
}

/// Request payload to install a previewed agent plugin into a selected harness's native plugin directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InstallAgentPluginRequest {
    /// `"github"` or `"local"`.
    pub source_kind: String,
    #[serde(default)]
    #[specta(optional)]
    pub owner: Option<String>,
    #[serde(default)]
    #[specta(optional)]
    pub repo: Option<String>,
    #[serde(default)]
    #[specta(optional)]
    pub git_ref: Option<String>,
    /// Pinned root tree SHA from preview when `source_kind == "github"`.
    #[serde(default)]
    #[specta(optional)]
    pub tree_sha: Option<String>,
    /// Pinned commit SHA from preview when `source_kind == "github"`.
    #[serde(default)]
    #[specta(optional)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub subpath: String,
    #[serde(default)]
    #[specta(optional)]
    pub local_path: Option<String>,
    #[serde(default)]
    #[specta(optional)]
    pub marketplace: Option<String>,
    #[serde(default)]
    #[specta(optional)]
    pub marketplace_source: Option<String>,
    pub scope: McpScope,
    /// Native harness the plugin is installed for (`claude`, `copilot`, `codex`, or `gemini`).
    pub harness: String,
    #[serde(default)]
    pub approve_capabilities: bool,
    /// The preview's `capabilityHash` the user approved; the install is refused if the installed
    /// folder resolves to different executable capabilities.
    #[serde(default)]
    #[specta(optional)]
    pub approved_capability_hash: Option<String>,
    #[serde(default)]
    pub confirm_warnings: bool,
    #[serde(default)]
    pub overwrite: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSkillFile {
    /// Path relative to the skill folder (e.g. `"SKILL.md"`, `"scripts/check.sh"`).
    pub path: String,
    pub size: u64,
    pub executable: bool,
    pub symlink: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SkillScanWarningKind {
    HiddenUnicode,
    OutOfRootSymlink,
    ExecutableScript,
    AllowedToolsShell,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SkillScanWarning {
    pub kind: SkillScanWarningKind,
    pub file: String,
    pub message: String,
}
