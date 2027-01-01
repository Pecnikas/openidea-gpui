//! Agent skills.

use crate::model::mcp::default_true;
use ide_core::IpcPath;
use ide_core::settings::AgentSkillMode;
use serde::{Deserialize, Serialize};
use specta::Type;

/// Which CLI's own folders a skill was discovered in (Settings › Agents › Skills groups by it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentSkillSource {
    /// The project's `.agents/skills` and `.openidea/skills`.
    #[default]
    Workspace,
    /// The user's `~/.agents/skills` (what `npx skills add` fills).
    User,
    /// Contributed by an enabled OpenIDEA plugin (`[[contributes.skills]]`).
    Plugin,
    /// The project's `.claude/skills`.
    ClaudeWorkspace,
    /// `~/.claude/skills`.
    ClaudeUser,
    /// The project's `.github/skills` (Copilot's repository skills).
    GithubWorkspace,
    /// `~/.copilot/skills` and `~/.copilot/installed-plugins/*`.
    CopilotUser,
    /// The project's `.codex/skills`.
    CodexWorkspace,
    /// `~/.codex/skills`.
    CodexUser,
    /// The project's `.cursor/skills`.
    CursorWorkspace,
    /// `~/.cursor/skills`.
    CursorUser,
}

impl AgentSkillSource {
    /// Whether skills of this source are only read, never delivered by OpenIDEA: the CLI
    /// discovers them itself, so "off" holds only where the CLI supports a native disable.
    pub fn discovered(&self) -> bool {
        !matches!(self, Self::Workspace | Self::User | Self::Plugin)
    }
}

/// One discovered skill: a folder with a `SKILL.md`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentSkill {
    /// The frontmatter `name`, else the folder's name.
    pub name: String,
    pub description: String,
    /// Optional `argument-hint` from frontmatter, completed in the `/` menu.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// Canonical folder holding `SKILL.md` (symlinks resolved, so duplicates collapse).
    pub path: IpcPath,
    pub source: AgentSkillSource,
    /// Other skill roots whose symlinked entry resolved to this same canonical `path`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also_in: Vec<AgentSkillSource>,
    /// False when frontmatter sets `user-invocable: false` (omitted from `/` completion).
    #[serde(default = "default_true")]
    pub user_invocable: bool,
    /// True when frontmatter sets `disable-model-invocation: true` (defaults to `slashOnly`).
    #[serde(default)]
    pub disable_model_invocation: bool,
    /// True when frontmatter sets `context: fork` (passed through natively to supporting CLIs).
    #[serde(default)]
    pub context_fork: bool,
    /// Optional `paths` / `globs` patterns from frontmatter (passed through natively to supporting CLIs).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    /// The `SKILL.md` passes validation (`name` matches its folder, `description` present).
    pub valid: bool,
    /// What validation found (`name` mismatch, missing or over-long description…).
    pub warnings: Vec<String>,
    /// Parent agent plugin ID when this skill comes from an agent plugin bundle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub plugin_id: Option<String>,
    /// Display name of the parent agent plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[specta(optional)]
    pub plugin_name: Option<String>,
}

/// A skill as Settings › Agents › Skills shows it: discovery plus the effective mode and
/// which layer decided it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AgentSkillState {
    pub skill: AgentSkill,
    pub mode: AgentSkillMode,
    /// What set `mode`: a session override, the workspace, the user's settings, workspace
    /// trust, or nothing (the default `auto`).
    pub origin: AgentSkillOrigin,
}

/// Which layer decided a skill's [`AgentSkillState::mode`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AgentSkillOrigin {
    #[default]
    None,
    Session,
    Workspace,
    User,
    /// An untrusted workspace's skills and policies may only turn skills off.
    Trust,
}
