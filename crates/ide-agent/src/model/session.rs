//! A session's settings, commands, usage and limits.

use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentTokens {
    pub input: u32,
    pub cached: u32,
    pub output: u32,
}

/// A task the agent runs in the background while the conversation goes on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentBackgroundTask {
    pub id: String,
    /// What it is, as the agent names it (`local_bash`, `local_agent`, `monitor`…).
    pub kind: String,
    pub description: String,
    /// When the client first saw it (ms since the epoch).
    pub started_ms: f64,
    /// The agent writes its output to a file, which `agent_background_output` reads.
    #[serde(default)]
    pub has_output: bool,
}

/// What a background task has printed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentBackgroundOutput {
    pub text: String,
    /// Where the next read goes on (a byte offset in the output).
    pub end: f64,
    /// `text` is the last part of the output and replaces what was read before.
    pub reset: bool,
}

/// An API request the agent is about to retry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentRetry {
    pub attempt: u32,
    pub max_retries: Option<u32>,
    /// When the next attempt starts (ms since the epoch).
    pub retry_at_ms: f64,
    pub error: Option<String>,
    /// Set when OpenIDEA holds an active turn in `Waiting for network` until `deadline_ms`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<f64>,
}

/// Token pricing (Credits per 1M tokens) and context window capacity for one tier.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentTokenPricing {
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    #[specta(optional)]
    pub cache_read: Option<f64>,
    #[serde(default)]
    #[specta(optional)]
    pub cache_write: Option<f64>,
    #[serde(default)]
    #[specta(optional)]
    pub context_tokens: Option<u32>,
}

/// Pricing and context-tier metadata attached to a model [`AgentConfigValue`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelPricing {
    /// `"low"`, `"medium"`, `"high"`, or `"very_high"`.
    #[serde(default)]
    #[specta(optional)]
    pub cost_tier: Option<String>,
    /// Request-based billing multiplier (e.g. `1.0`, `0.33`, `3.0`), when applicable.
    #[serde(default)]
    #[specta(optional)]
    pub multiplier: Option<f64>,
    /// Token pricing keyed by context tier (`"default"`, `"long_context"`).
    #[serde(default)]
    pub tiers: BTreeMap<String, AgentTokenPricing>,
}

/// One value of a select-type session setting.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfigValue {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
    /// Relative cost category from ACP `_meta` (`copilotPriceCategory`, e.g. `low`, `medium`, `high`, `very_high`).
    #[serde(default)]
    #[specta(optional)]
    pub cost_category: Option<String>,
    /// Usage multiplier from ACP `_meta` (`copilotUsage`, e.g. `1x`, `0x`, `3x`).
    #[serde(default)]
    #[specta(optional)]
    pub usage_multiplier: Option<String>,
    /// Detailed per-tier token pricing from `_meta.pricing` when available.
    #[serde(default)]
    #[specta(optional)]
    pub pricing: Option<Box<AgentModelPricing>>,
}

/// How a setting is changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentConfigVia {
    /// `session/set_config_option`.
    #[default]
    Option,
    /// `session/set_mode` (agents that report `modes` instead of a mode config option).
    Mode,
    /// `session/set_model` (agents that report `models` instead of a model config option).
    Model,
}

/// A session setting: an ACP select or boolean config option, or the older `modes` / `models`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfigOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// ACP category: `model`, `mode`, `thought_level`, or agent-specific.
    pub category: Option<String>,
    pub current: Option<String>,
    /// Initial default value reported by the agent, preserved across session updates for Reset.
    #[serde(default)]
    #[specta(optional)]
    pub default_value: Option<String>,
    pub values: Vec<AgentConfigValue>,
    pub via: AgentConfigVia,
    /// An ACP `type: "boolean"` option: `values` are its two states (`"false"`, `"true"`) and
    /// the setter sends a JSON bool rather than a string.
    #[serde(default)]
    #[specta(optional)]
    pub boolean: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentCommandSource {
    #[default]
    Command,
    Skill,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommandChoice {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommand {
    /// Without the leading `/`.
    pub name: String,
    pub description: String,
    /// What to type after the command, when it takes input.
    pub hint: Option<String>,
    #[serde(default)]
    pub source: AgentCommandSource,
    /// Fixed subcommand/argument choices advertised by the agent (e.g. `list`, `info` for `/skills`).
    #[serde(default)]
    pub choices: Vec<AgentCommandChoice>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsage {
    /// Tokens in the context window.
    pub used: u32,
    /// Size of the context window.
    pub size: u32,
    /// What the session has cost so far (ACP `usage_update.cost`), when the agent reports it.
    // Boxed so that `AgentEvent::Task` stays within clippy's `large_enum_variant` bound on Windows.
    #[serde(default)]
    pub cost: Option<Box<AgentCost>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentContextUsage {
    pub categories: Vec<AgentContextCategory>,
    pub total_tokens: u32,
    pub max_tokens: u32,
    pub model: String,
    pub is_auto_compact_enabled: Option<bool>,
    pub auto_compact_threshold: Option<u32>,
    /// Tokens reserved for model response / output buffer, when the agent reports it.
    #[serde(default)]
    pub reserved_tokens: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct AgentContextCategory {
    pub name: String,
    pub tokens: u32,
    pub kind: Option<String>,
    /// Visual section group (e.g. `"System"`, `"User Context"`).
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentCost {
    pub amount: f64,
    /// ISO 4217 code (e.g. `USD`), or `"credits"` for AI-credit billing.
    pub currency: String,
}

/// One usage-limit window of an agent's account.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentLimit {
    /// The window as the agent names it: `five_hour`, `seven_day`, `seven_day_opus`…
    pub window: String,
    /// Share of the window used, 0–100.
    pub used_percent: f64,
    /// When the window resets (ms since the epoch), if the agent said.
    pub resets_ms: Option<f64>,
}

/// Authoritative choices for new tasks, independent of any running session's settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentModelCatalog {
    pub provider: String,
    pub config: Vec<AgentConfigOption>,
    pub thought_levels: BTreeMap<String, Vec<AgentConfigOption>>,
    pub refreshing: bool,
    pub refreshed_at_ms: Option<f64>,
    pub retry_at_ms: Option<f64>,
    pub error: Option<String>,
}
