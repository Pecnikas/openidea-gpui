//! Unified Agent Memory hub (#6810): discovers curated instruction files, path-scoped
//! rules, and cross-session learned auto-memories across every coding agent (`claude`,
//! `codex`, `copilot`, `cursor`, `gemini`, `hermes`, `opencode`, and custom ACP agents),
//! deduplicates symlinks and `@AGENTS.md` imports, resolves `[agents.memory]` policies
//! under Workspace Trust without mutating tracked repository files, stages per-session
//! `_meta.openidea.memory` delivery for each driver.

pub(crate) mod discover;
mod edit;
mod hermes_config;
mod parse;
pub(crate) mod stage;
#[cfg(test)]
mod tests;

use crate::model::{
    AgentMemoryCatalog, AgentMemoryEntry, AgentMemoryOrigin, AgentMemoryOverrides, AgentMemorySource, AgentMemoryState,
};
use crate::providers::hermes;
use discover::build_provider_statuses;
pub use discover::discover_memories;
pub use edit::{create_memory, delete_memory, promote_memory, reset_provider_memory};
use ide_core::settings::{AgentMemoryEntryPolicy, AgentMemoryMode, AgentMemorySettings, AutoMemoryMode};
use serde::{Deserialize, Serialize};
pub use stage::{farm_dir, remove_farm, stage};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

const MAX_DESCRIPTION_CHARS: usize = 200;

const CLAUDE_MEMORY_INDEX_LINE_CAP: u32 = 200;

const CLAUDE_MEMORY_INDEX_WARN_LINES: u32 = 180;

const CLAUDE_MEMORY_INDEX_BYTE_CAP: u64 = 25 * 1024;

const CLAUDE_MEMORY_INDEX_WARN_BYTES: u64 = 22 * 1024;

const INSTRUCTION_WARN_LINES: u32 = 200;

const MAX_STAGED_SYSTEM_BYTES: usize = 32 * 1024;

const SKIP_MONOREPO_DIRS: &[&str] =
    &["node_modules", "target", "dist", "build", "out", "vendor", "coverage", ".git", ".openidea", ".idea"];

/// Both global and workspace `[agents.memory]` settings plus workspace roots and trust.
#[derive(Clone, Debug)]
pub struct MemoryPolicy {
    pub user: AgentMemorySettings,
    pub workspace: AgentMemorySettings,
    pub workspace_trusted: bool,
    pub workspace_roots: Vec<PathBuf>,
}

impl Default for MemoryPolicy {
    fn default() -> Self {
        Self {
            user: AgentMemorySettings::default(),
            workspace: AgentMemorySettings::default(),
            workspace_trusted: true,
            workspace_roots: Vec::new(),
        }
    }
}

/// Per-session memory payload attached to `session/new`, `session/load`, and `session/fork`
/// at `_meta.openidea.memory`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Delivery {
    pub auto_memory: AutoMemoryMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_auto_memory: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub claude_md_excludes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_instruction_files: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_add_dir: Option<PathBuf>,
    #[serde(skip_serializing_if = "is_false")]
    pub claude_additional_dirs_claude_md: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_use_memories: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_generate_memories: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub codex_developer_instructions: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub copilot_exclude_store_memory: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copilot_enable_memory: Option<bool>,
    #[serde(skip_serializing_if = "is_false")]
    pub copilot_disable_custom_instructions: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copilot_system_message: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

pub fn normalize_provider_id(provider: &str) -> &str {
    let base = provider.strip_suffix("-acp").unwrap_or(provider);
    if base == "hermes" || base.starts_with("hermes-") { "hermes" } else { base }
}

pub fn matches_agent_filter(agents: &[String], provider: &str) -> bool {
    if agents.is_empty() {
        return true;
    }
    let target = normalize_provider_id(provider);
    agents.iter().any(|raw| {
        let trimmed = raw.trim();
        trimmed.eq_ignore_ascii_case(provider) || normalize_provider_id(trimmed).eq_ignore_ascii_case(target)
    })
}

fn source_key(source: AgentMemorySource) -> &'static str {
    match source {
        AgentMemorySource::Workspace => "workspace",
        AgentMemorySource::ClaudeWorkspace => "claudeWorkspace",
        AgentMemorySource::ClaudeUser => "claudeUser",
        AgentMemorySource::ClaudeAuto => "claudeAuto",
        AgentMemorySource::GithubWorkspace => "githubWorkspace",
        AgentMemorySource::CopilotUser => "copilotUser",
        AgentMemorySource::CodexUser => "codexUser",
        AgentMemorySource::CodexAuto => "codexAuto",
        AgentMemorySource::CursorWorkspace => "cursorWorkspace",
        AgentMemorySource::GeminiWorkspace => "geminiWorkspace",
        AgentMemorySource::GeminiUser => "geminiUser",
        AgentMemorySource::HermesAuto => "hermesAuto",
    }
}

/// Builds a deterministic entry ID (`"<source>::<rel_key>"` with forward slashes).
pub fn entry_id(source: AgentMemorySource, rel: &str) -> String {
    let clean = rel.replace('\\', "/");
    let clean = clean.trim_start_matches('/');
    format!("{}::{clean}", source_key(source))
}

/// Resolves Hermes' root directory, honoring an isolated `home` override (such as tests or
/// custom sandboxes) before falling back to `%LOCALAPPDATA%\hermes` on Windows.
fn hermes_root(home: Option<&Path>) -> Option<PathBuf> {
    if let Some(h) = home {
        let dot_hermes = h.join(".hermes");
        if dot_hermes.exists() {
            return Some(dot_hermes);
        }
        #[cfg(windows)]
        if std::env::var_os("USERPROFILE").as_deref() != Some(h.as_os_str()) {
            return Some(dot_hermes);
        }
    }
    hermes::root(home)
}

/// Discovers all standalone memory entries across `workspaces` and `home`, then appends
/// projected rule/context entries from enabled agent plugins (deduplicated by canonical path).
pub fn discover_memories_with_plugins(
    workspaces: &[PathBuf],
    home: Option<&Path>,
    projected: Vec<AgentMemoryEntry>,
) -> Vec<AgentMemoryEntry> {
    let mut out = discover_memories(workspaces, home);
    let mut seen: HashSet<PathBuf> =
        out.iter().map(|e| dunce::canonicalize(&e.path.0).unwrap_or_else(|_| e.path.0.clone())).collect();
    for mut entry in projected {
        let canon = dunce::canonicalize(&entry.path.0).unwrap_or_else(|_| entry.path.0.clone());
        entry.path = canon.clone().into();
        if seen.insert(canon) {
            out.push(entry);
        }
    }
    out
}

/// Resolves the full [`AgentMemoryCatalog`] (entries + per-provider auto-memory statuses)
/// against `policy` and optional per-session `session_overrides`.
pub fn resolve_catalog(
    entries: Vec<AgentMemoryEntry>,
    session_overrides: Option<&AgentMemoryOverrides>,
    policy: &MemoryPolicy,
    home: Option<&Path>,
) -> AgentMemoryCatalog {
    let resolved_entries = resolve_entries(entries, session_overrides, policy);
    let (auto_memory, auto_memory_origin) = resolve_global_auto_memory(session_overrides, policy);
    let providers = build_provider_statuses(&resolved_entries, session_overrides, policy, home);
    AgentMemoryCatalog { entries: resolved_entries, providers, auto_memory, auto_memory_origin }
}

/// Resolves every discovered memory entry's effective [`AgentMemoryMode`] with precedence:
/// `Workspace Trust > Session Override > Workspace Settings > User Settings > Default (Auto)`.
pub fn resolve_entries(
    entries: Vec<AgentMemoryEntry>,
    session_overrides: Option<&AgentMemoryOverrides>,
    policy: &MemoryPolicy,
) -> Vec<AgentMemoryState> {
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.source.is_workspace() && !policy.workspace_trusted {
            out.push(AgentMemoryState {
                entry,
                mode: AgentMemoryMode::Off,
                agents: Vec::new(),
                origin: AgentMemoryOrigin::Trust,
            });
            continue;
        }
        let ws_pol = lookup_entry_policy(&policy.workspace.entries, &entry.id)
            .filter(|p| policy.workspace_trusted || p.mode == AgentMemoryMode::Off);
        let user_pol = lookup_entry_policy(&policy.user.entries, &entry.id);
        let agents = ws_pol
            .filter(|p| !p.agents.is_empty())
            .or_else(|| user_pol.filter(|p| !p.agents.is_empty()))
            .map(|p| p.agents.clone())
            .unwrap_or_default();

        let (mode, origin) =
            if let Some(chosen) = session_overrides.and_then(|s| lookup_session_entry(&s.entries, &entry.id)) {
                (chosen, AgentMemoryOrigin::Session)
            } else if let Some(ws) = ws_pol {
                (ws.mode, AgentMemoryOrigin::Workspace)
            } else if let Some(us) = user_pol {
                (us.mode, AgentMemoryOrigin::User)
            } else {
                (AgentMemoryMode::Auto, AgentMemoryOrigin::None)
            };
        out.push(AgentMemoryState { entry, mode, agents, origin });
    }
    out
}

pub fn resolve_global_auto_memory(
    session_overrides: Option<&AgentMemoryOverrides>,
    policy: &MemoryPolicy,
) -> (AutoMemoryMode, AgentMemoryOrigin) {
    if let Some(mode) = session_overrides.and_then(|s| s.auto_memory) {
        return (mode, AgentMemoryOrigin::Session);
    }
    let ws_mode = policy.workspace.auto_memory;
    if ws_mode != AutoMemoryMode::Inherit && (policy.workspace_trusted || ws_mode == AutoMemoryMode::Off) {
        return (ws_mode, AgentMemoryOrigin::Workspace);
    }
    if policy.user.auto_memory != AutoMemoryMode::Inherit {
        return (policy.user.auto_memory, AgentMemoryOrigin::User);
    }
    (AutoMemoryMode::Inherit, AgentMemoryOrigin::None)
}

/// Resolves the effective [`AutoMemoryMode`] for one `provider` (`claude`, `codex`, `copilot`, `hermes`, etc.).
pub fn resolve_provider_auto_memory(
    provider: &str,
    session_overrides: Option<&AgentMemoryOverrides>,
    policy: &MemoryPolicy,
) -> (AutoMemoryMode, AgentMemoryOrigin) {
    if let Some(mode) = session_overrides.and_then(|s| s.auto_memory) {
        return (mode, AgentMemoryOrigin::Session);
    }
    let key = normalize_provider_id(provider);
    if let Some(ws_prov) = policy.workspace.providers.get(key)
        && ws_prov.auto_memory != AutoMemoryMode::Inherit
        && (policy.workspace_trusted || ws_prov.auto_memory == AutoMemoryMode::Off)
    {
        return (ws_prov.auto_memory, AgentMemoryOrigin::Workspace);
    }
    if policy.workspace.auto_memory != AutoMemoryMode::Inherit
        && (policy.workspace_trusted || policy.workspace.auto_memory == AutoMemoryMode::Off)
    {
        return (policy.workspace.auto_memory, AgentMemoryOrigin::Workspace);
    }
    if let Some(user_prov) = policy.user.providers.get(key)
        && user_prov.auto_memory != AutoMemoryMode::Inherit
    {
        return (user_prov.auto_memory, AgentMemoryOrigin::User);
    }
    if policy.user.auto_memory != AutoMemoryMode::Inherit {
        return (policy.user.auto_memory, AgentMemoryOrigin::User);
    }
    (AutoMemoryMode::Inherit, AgentMemoryOrigin::None)
}

fn lookup_entry_policy<'a>(
    map: &'a BTreeMap<String, AgentMemoryEntryPolicy>,
    id: &str,
) -> Option<&'a AgentMemoryEntryPolicy> {
    map.get(id).or_else(|| map.iter().find(|(k, _)| k.eq_ignore_ascii_case(id)).map(|(_, v)| v))
}

fn lookup_session_entry(map: &BTreeMap<String, AgentMemoryMode>, id: &str) -> Option<AgentMemoryMode> {
    map.get(id).copied().or_else(|| map.iter().find(|(k, _)| k.eq_ignore_ascii_case(id)).map(|(_, v)| *v))
}
