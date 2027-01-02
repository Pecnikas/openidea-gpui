//! The skills, MCP servers and memories enabled plugins bring.

use super::{PluginsPolicy, ProjectedSkillRoot, effective_projection_states, normalize_provider_id};
use crate::extensions::plugins::inspect::{
    collect_plugin_rule_files, collect_plugin_skill_dirs, extract_frontmatter_globs, first_body_summary,
    read_plugin_mcp_servers, resolved_config_map,
};
use crate::model::{
    AgentMemoryEntry, AgentMemoryKind, AgentMemorySource, AgentPlugin, AgentPluginSource, AgentPluginState,
    AgentSkillSource, McpKeyValue, McpScope, McpServer,
};
use ide_ai::SecretStore as EnvSecrets;
use std::path::{Path, PathBuf};

pub fn projected_skill_roots(states: &[AgentPluginState], provider: Option<&str>) -> Vec<ProjectedSkillRoot> {
    let mut roots = Vec::new();
    for state in effective_projection_states(states) {
        if let Some(provider) = provider
            && !matches!(
                (state.plugin.source, normalize_provider_id(provider)),
                (AgentPluginSource::ClaudeUser, "claude")
                    | (AgentPluginSource::CopilotUser, "copilot")
                    | (AgentPluginSource::CodexUser, "codex")
                    | (AgentPluginSource::GeminiUser, "gemini")
            )
        {
            continue;
        }
        let skill_source = match state.plugin.source {
            AgentPluginSource::CopilotUser => AgentSkillSource::CopilotUser,
            _ => AgentSkillSource::Plugin,
        };
        for dir in collect_plugin_skill_dirs(&state.plugin.root_path.0) {
            roots.push(ProjectedSkillRoot {
                dir,
                plugin_id: state.plugin.id.clone(),
                plugin_name: state.plugin.display_name.clone(),
                source: skill_source,
            });
        }
    }
    roots
}

/// Workspace root used for `${CLAUDE_PROJECT_DIR}`/`${WORKSPACE_FOLDER}`: the workspace that owns
/// a workspace row, otherwise the primary root.
pub(super) fn plugin_workspace_root<'a>(plugin: &'a AgentPlugin, roots: &'a [PathBuf]) -> Option<&'a Path> {
    plugin.workspace_root.as_ref().map(|root| root.0.as_path()).or_else(|| roots.first().map(PathBuf::as_path))
}

/// Returns inspectable MCP servers projected by enabled agent plugins. Native harnesses still
/// own execution and any secret userConfig resolution.
pub fn projected_mcp_servers(
    states: &[AgentPluginState],
    policy: &PluginsPolicy,
    home: Option<&Path>,
    _secrets: Option<&dyn EnvSecrets>,
) -> Vec<McpServer> {
    let mut out = Vec::new();
    for state in effective_projection_states(states) {
        let ws_root = plugin_workspace_root(&state.plugin, &policy.workspace_roots);
        let resolved_cfg = resolved_config_map(&state.plugin, policy, _secrets);
        let raw_servers = read_plugin_mcp_servers(
            &state.plugin.root_path.0,
            &state.plugin.id,
            home,
            ws_root,
            &state.plugin.config_fields,
            &resolved_cfg,
        );
        let scope = state.plugin.scope;
        for (name, srv) in raw_servers {
            if !srv.enabled {
                continue;
            }
            out.push(McpServer {
                id: format!("plugin:{}:{name}", state.plugin.id),
                name,
                scope,
                transport: srv.transport,
                enabled: true,
                command: srv.command,
                args: srv.args,
                env: srv.env.into_iter().map(|(name, value)| McpKeyValue { name, value }).collect(),
                url: srv.url,
                headers: srv.headers.into_iter().map(|(name, value)| McpKeyValue { name, value }).collect(),
                agents: srv.agents,
                unapproved: false,
                plugin_id: Some(state.plugin.id.clone()),
                plugin_name: Some(state.plugin.display_name.clone()),
            });
        }
    }
    out
}

/// Projects bundled Markdown rule / context files (`rules/*.md`, `rules/*.mdc`,
/// `com.github.copilot/rules/*.md`, `GEMINI.md`) from enabled agent plugins into `memory.rs`.
pub fn projected_memory_entries(states: &[AgentPluginState]) -> Vec<AgentMemoryEntry> {
    let mut out = Vec::new();
    for state in effective_projection_states(states) {
        let source = if state.plugin.scope == McpScope::Workspace {
            AgentMemorySource::Workspace
        } else {
            match state.plugin.source {
                AgentPluginSource::CopilotUser => AgentMemorySource::CopilotUser,
                AgentPluginSource::ClaudeUser => AgentMemorySource::ClaudeUser,
                AgentPluginSource::CodexUser => AgentMemorySource::CodexUser,
                AgentPluginSource::GeminiUser => AgentMemorySource::GeminiUser,
            }
        };
        for rule_path in collect_plugin_rule_files(&state.plugin.root_path.0) {
            let Ok(text) = std::fs::read_to_string(&rule_path) else { continue };
            let rel = rule_path
                .strip_prefix(&state.plugin.root_path.0)
                .ok()
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|| rule_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
            let id = format!("plugin::{}::{rel}", state.plugin.id);
            let title = format!("{} · {rel}", state.plugin.name);
            let is_gemini = rel.eq_ignore_ascii_case("GEMINI.md") || rel.ends_with("/GEMINI.md");
            let kind = if is_gemini { AgentMemoryKind::Instruction } else { AgentMemoryKind::Rule };
            let line_count = text.lines().count() as u32;
            let byte_len = text.len() as u64;
            let approx_tokens = ((text.chars().count() as u32).saturating_add(3)) / 4;
            let paths = extract_frontmatter_globs(&text);
            let desc =
                first_body_summary(&text).unwrap_or_else(|| format!("Bundled in plugin `{}`", state.plugin.name));
            out.push(AgentMemoryEntry {
                id,
                title,
                description: desc,
                kind,
                source,
                also_in: Vec::new(),
                path: rule_path.into(),
                paths,
                category: None,
                approx_tokens,
                line_count,
                byte_len,
                modified_ms: None,
                writable: false,
                valid: true,
                warnings: Vec::new(),
                plugin_id: Some(state.plugin.id.clone()),
                plugin_name: Some(state.plugin.display_name.clone()),
            });
        }
    }
    out
}
