//! MCP servers.

use ide_core::IpcPath;
use ide_core::settings::McpTransport;
use serde::{Deserialize, Serialize};
use specta::Type;

/// Where an MCP server configuration is stored (`settings.toml` vs `.openidea/settings.toml`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum McpScope {
    User,
    Workspace,
}

/// A named environment variable or HTTP header for an MCP server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpKeyValue {
    pub name: String,
    pub value: String,
}

/// One configured Model Context Protocol (MCP) server.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpServer {
    pub id: String,
    pub name: String,
    pub scope: McpScope,
    pub transport: McpTransport,
    pub enabled: bool,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: Vec<McpKeyValue>,
    pub url: Option<String>,
    pub headers: Vec<McpKeyValue>,
    /// Agent provider ids this server is enabled for; empty means enabled for all agents.
    #[serde(default)]
    pub agents: Vec<String>,
    /// True when this Workspace server was added outside OpenIDEA and has not been approved yet.
    #[serde(default)]
    pub unapproved: bool,
    /// Parent agent plugin ID when this server is live-projected from an enabled agent plugin bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub plugin_id: Option<String>,
    /// Display name of the parent agent plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub plugin_name: Option<String>,
}

/// Payload for creating or updating a user or workspace MCP server.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpServerInput {
    #[serde(default)]
    pub id: Option<String>,
    pub name: String,
    pub scope: McpScope,
    pub transport: McpTransport,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: Vec<McpKeyValue>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub headers: Vec<McpKeyValue>,
    /// Agent provider ids this server is enabled for; empty means enabled for all agents.
    #[serde(default)]
    pub agents: Vec<String>,
}

pub(super) fn default_true() -> bool {
    true
}

/// An external MCP configuration file discovered on disk (user CLI config or workspace file).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpExternalSource {
    /// Stable source identifier (e.g. `"copilot-cli"`, `"jetbrains-air"`, `"claude-code"`, `"cursor"`, `"workspace-mcp"`, `"vscode-mcp"`).
    pub id: String,
    /// Human-readable source label (e.g. `"GitHub Copilot CLI"`).
    pub label: String,
    /// Absolute path of the discovered configuration file.
    pub path: IpcPath,
    /// Suggested target scope when importing this source into OpenIDEA settings.
    pub suggested_scope: McpScope,
    /// Agent provider ID this external CLI reads natively (`Some("copilot")`, `Some("claude")`, `Some("cursor")`, or `None`).
    pub native_provider: Option<String>,
    /// Servers found inside this external configuration file (values omitted for safety; imported directly on the host).
    pub servers: Vec<McpDiscoveredServer>,
}

/// Summary of one server discovered inside an external MCP configuration file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpDiscoveredServer {
    pub name: String,
    pub transport: McpTransport,
    pub enabled: bool,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    /// Environment variable names declared on this server (values stay on the host).
    pub env_keys: Vec<String>,
    /// HTTP header names declared on this server (values stay on the host).
    pub header_keys: Vec<String>,
}

/// Selection of one server from an external MCP configuration source to import.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpImportSelection {
    pub source_id: String,
    pub name: String,
}

/// One tool advertised by an MCP server during `tools/list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpToolSummary {
    pub name: String,
    pub description: Option<String>,
}

/// Result of testing/probing an MCP server (`initialize` + `tools/list`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct McpProbeResult {
    pub ok: bool,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    pub protocol_version: Option<String>,
    pub tools: Vec<McpToolSummary>,
    pub duration_ms: u32,
    pub error: Option<String>,
}
