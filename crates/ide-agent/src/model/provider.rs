//! Agents, their executables and sign-in.

use crate::model::session::{AgentCommand, AgentConfigOption};
use crate::model::task::AgentCapabilities;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentProvider {
    pub id: String,
    pub name: String,
    /// The command line that starts its ACP server.
    pub command: String,
    /// Executable and arguments actually launched, without flattening paths containing spaces.
    pub program: String,
    pub args: Vec<String>,
    /// Settings-managed suffix of `args`; absent for launches that cannot be edited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_args: Option<Vec<String>>,
    pub default_program: Option<String>,
    pub default_args: Vec<String>,
    pub login_hint: Option<String>,
    pub command_overridden: bool,
    pub command_editable: bool,
    pub command_read_only_reason: Option<AgentCommandReadOnlyReason>,
    /// Whether the command was found (on `PATH`).
    pub installed: bool,
    /// Command the project host can run to install this missing built-in CLI.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cli_install_command: Option<String>,
    /// Whether OpenIDEA can run this agent's sign-in flow directly in an embedded terminal.
    #[serde(default)]
    pub can_sign_in: bool,
    /// The built-in command can be owned by a global npm package.
    #[serde(default)]
    pub can_check_cli_update: bool,
    /// It takes model IDs it doesn't list, so one can be typed in.
    #[serde(default)]
    pub accepts_any_model: bool,
    /// The built-in agent this one is an instance of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    /// A built-in agent, of which another instance can be added.
    #[serde(default)]
    pub can_duplicate: bool,
    /// Environment variables it starts with (from its agent file).
    pub env: BTreeMap<String, String>,
    /// Settings (models, modes…) the agent offered last time it ran; empty before its first session.
    pub config: Vec<AgentConfigOption>,
    /// Thinking-level options by model value; absent models have not reported their levels.
    #[serde(default)]
    pub thought_levels: BTreeMap<String, Vec<AgentConfigOption>>,
    /// Slash commands it offered last time.
    pub commands: Vec<AgentCommand>,
    pub source: AgentSource,
}

/// The installs of a built-in agent's CLI that its Executable setting offers, and how to
/// sign in to the one it launches from a terminal.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentExecutables {
    /// The managed install first, then the ones on `PATH` in `PATH` order.
    pub installs: Vec<AgentExecutable>,
    /// The executable used for sign-in. Environment values stay with the backend launch.
    pub login_program: Option<String>,
    /// Qoder's own sign-in state. Omitted when unavailable or the CLI cannot report it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub signed_in: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentExecutable {
    pub path: String,
    /// `x.y.z` from `--version`; `None` when it did not answer.
    pub version: Option<String>,
    /// The copy OpenIDEA installed and updates.
    pub managed: bool,
    /// The one an empty setting (auto-detection) launches.
    pub auto: bool,
}

/// Why the executable cannot be changed in built-in agent settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentCommandReadOnlyReason {
    PackageRunner,
    Registry,
    CustomAgent,
}

/// An authenticated `github.com` account stored in GitHub CLI (`gh`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GhAuthAccount {
    pub login: String,
    pub active: bool,
}

/// GitHub Copilot's default sign-in status alongside the accounts available through `gh`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CopilotAuthStatus {
    pub authenticated: bool,
    pub login: Option<String>,
    pub auth_type: Option<String>,
    pub status_message: Option<String>,
    pub gh_installed: bool,
    pub gh_accounts: Vec<GhAuthAccount>,
}

/// The account Claude Code is signed in to. Not `Debug`, so account details stay out of logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeAuthStatus {
    pub signed_in: bool,
    /// Absent when signed in with an API key or a cloud provider.
    pub email: Option<String>,
    pub organization: Option<String>,
}

/// Output and completion of an interactive sign-in PTY started by the IDE.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AgentLoginEvent {
    Output { data: String },
    Exited { code: Option<i32> },
}

/// Where an agent comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AgentSource {
    Builtin,
    /// Defined by the user in `<config>/agents/<id>.toml`.
    Custom,
    /// Installed from the ACP Registry.
    Registry {
        version: String,
        /// A newer version the registry offers.
        update: Option<String>,
    },
}

/// What an agent says about itself when it starts (`initialize` only: no session, so no
/// MCP servers, hooks or sign-in run).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentProbe {
    pub provider: String,
    /// The agent's own name and version, when it reports them.
    pub name: Option<String>,
    pub version: Option<String>,
    /// How it is driven: `ACP v1`, `ACP v2` or `native`.
    pub protocol: String,
    pub capabilities: AgentCapabilities,
    /// Ways to sign in it offers.
    pub auth_methods: Vec<String>,
    /// Why it could not be started.
    pub error: Option<String>,
}

/// Payload for creating a custom ACP agent, or an instance of built-in `base` (which
/// launches as its base does when `command` is empty); the id becomes the
/// `<config>/agents/<id>.toml` file name.
#[derive(Clone, Debug, Deserialize, Serialize, Type)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CustomAgentInput {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub base: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// What importing one entry of a JetBrains `acp.json` file did.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AcpImportOutcome {
    /// The `agent_servers` key the entry was imported from.
    pub name: String,
    /// The id its agent file would get (also when skipped).
    pub id: String,
    pub saved: bool,
    /// Why the entry was skipped; empty when it was saved.
    #[serde(default)]
    pub reason: String,
}
