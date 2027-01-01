//! Agent memories.

use crate::model::mcp::McpScope;
use ide_core::IpcPath;
use ide_core::settings::{AgentMemoryMode, AutoMemoryMode};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;

/// Kind of discovered agent memory entry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentMemoryKind {
    /// Always-loaded instruction document (`AGENTS.md`, `CLAUDE.md`, `copilot-instructions.md`, `GEMINI.md`).
    #[default]
    Instruction,
    /// Path-scoped or conditional rule (`.claude/rules/*.md`, `*.instructions.md`, `.cursor/rules/*.mdc`).
    Rule,
    /// Agent-authored cross-session memory note (`MEMORY.md`, Claude topic files, Codex summaries, Hermes `USER.md`).
    AutoNote,
}

/// Which workspace, user, or CLI store a memory entry was discovered in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentMemorySource {
    /// Portable workspace instructions: `AGENTS.md`, `AGENTS.override.md`.
    #[default]
    Workspace,
    /// `CLAUDE.md`, `.claude/CLAUDE.md`, `CLAUDE.local.md`, `.claude/rules/**`.
    ClaudeWorkspace,
    /// `~/.claude/CLAUDE.md`, `~/.claude/rules/**`.
    ClaudeUser,
    /// `~/.claude/projects/<repo>/memory/**` (or custom `autoMemoryDirectory`).
    ClaudeAuto,
    /// `.github/copilot-instructions.md`, `.github/instructions/**/*.instructions.md`.
    GithubWorkspace,
    /// `~/.copilot/copilot-instructions.md`, `~/.copilot/instructions/**/*.instructions.md`.
    CopilotUser,
    /// `~/.codex/AGENTS.md`, `~/.codex/AGENTS.override.md`.
    CodexUser,
    /// `~/.codex/memories/**` / `~/.codex/memories_v2/**`.
    CodexAuto,
    /// `.cursor/rules/**/*.mdc`, `.cursorrules`.
    CursorWorkspace,
    /// `GEMINI.md`.
    GeminiWorkspace,
    /// `~/.gemini/GEMINI.md`.
    GeminiUser,
    /// `<hermes_profile>/memories/{MEMORY.md,USER.md}`.
    HermesAuto,
}

impl AgentMemorySource {
    /// True when the entry lives inside the current workspace and requires Workspace Trust.
    pub fn is_workspace(self) -> bool {
        matches!(
            self,
            Self::Workspace
                | Self::ClaudeWorkspace
                | Self::GithubWorkspace
                | Self::CursorWorkspace
                | Self::GeminiWorkspace
        )
    }

    /// True when the entry is an agent's learned cross-session auto-memory store.
    pub fn is_auto(self) -> bool {
        matches!(self, Self::ClaudeAuto | Self::CodexAuto | Self::HermesAuto)
    }
}

/// Which layer decided an [`AgentMemoryState::mode`] or [`AutoMemoryMode`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentMemoryOrigin {
    #[default]
    None,
    Session,
    Workspace,
    User,
    /// Locked `Off` because the workspace is untrusted.
    Trust,
}

/// One discovered instruction file, rule file, or learned auto-memory note.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentMemoryEntry {
    /// Stable identifier (`"<source>::<rel_key>"`).
    pub id: String,
    pub title: String,
    pub description: String,
    pub kind: AgentMemoryKind,
    pub source: AgentMemorySource,
    /// Secondary sources whose symlink or `@AGENTS.md` import resolved to this same canonical file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also_in: Vec<AgentMemorySource>,
    /// Canonical file path on disk.
    pub path: IpcPath,
    /// Normalized path-scoping globs (`paths:` in Claude, `applyTo:` in Copilot, `globs:` in Cursor).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// Optional memory category (`user`, `feedback`, `project`, `reference`, `profile`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub category: Option<String>,
    /// Approximate prompt token cost (~4 chars/token).
    pub approx_tokens: u32,
    pub line_count: u32,
    pub byte_len: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub modified_ms: Option<f64>,
    /// True when OpenIDEA allows deleting or promoting-and-removing this file (auto-memory notes).
    pub writable: bool,
    pub valid: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Parent agent plugin ID when this rule/instruction is live-projected from an enabled agent plugin bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub plugin_id: Option<String>,
    /// Display name of the parent agent plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub plugin_name: Option<String>,
}

/// A discovered memory entry paired with its resolved [`AgentMemoryMode`] and origin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentMemoryState {
    pub entry: AgentMemoryEntry,
    pub mode: AgentMemoryMode,
    /// Optional provider filter from `[agents.memory.entries.<id>]`; empty means all agents.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
    pub origin: AgentMemoryOrigin,
}

/// Live auto-memory status and capability summary for one agent family.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentAutoMemoryStatus {
    pub provider: String,
    pub label: String,
    pub mode: AutoMemoryMode,
    pub origin: AgentMemoryOrigin,
    pub note_count: u32,
    pub rollout_count: u32,
    pub approx_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub storage_path: Option<IpcPath>,
    pub supports_auto_control: bool,
    pub supports_file_exclusion: bool,
    pub supports_reset: bool,
}

/// Full catalog returned to Settings › Agents › Memory and the Composer `MemoryPicker`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentMemoryCatalog {
    pub entries: Vec<AgentMemoryState>,
    pub providers: Vec<AgentAutoMemoryStatus>,
    pub auto_memory: AutoMemoryMode,
    pub auto_memory_origin: AgentMemoryOrigin,
}

/// Per-session memory overrides stored on an [`AgentTask`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default, rename_all = "camelCase")]
pub struct AgentMemoryOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub auto_memory: Option<AutoMemoryMode>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub entries: BTreeMap<String, AgentMemoryMode>,
}

impl AgentMemoryOverrides {
    pub fn is_empty(&self) -> bool {
        self.auto_memory.is_none() && self.entries.is_empty()
    }
}

/// Target format when creating a new memory or instruction file from Settings › Agents › Memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentMemoryCreateTarget {
    /// `<workspace>/AGENTS.md` (or `~/.codex/AGENTS.md` in User scope).
    #[default]
    AgentsMd,
    /// `<workspace>/.claude/rules/<slug>.md` or `~/.claude/rules/<slug>.md`.
    ClaudeRule,
    /// `<workspace>/.github/instructions/<slug>.instructions.md` or `~/.copilot/instructions/<slug>.instructions.md`.
    CopilotInstruction,
    /// `<workspace>/.cursor/rules/<slug>.mdc`.
    CursorRule,
}

/// Payload for creating a new instruction or rule file.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CreateAgentMemoryInput {
    pub scope: McpScope,
    pub target: AgentMemoryCreateTarget,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    #[specta(optional)]
    pub description: Option<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    pub content: String,
}

/// Payload for promoting an auto-memory note into `AGENTS.md`.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PromoteAgentMemoryInput {
    pub source_id: String,
    #[serde(default)]
    #[specta(optional)]
    pub heading: Option<String>,
    #[serde(default)]
    pub remove_source: bool,
}
