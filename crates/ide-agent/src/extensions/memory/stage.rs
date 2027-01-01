//! Handing the chosen memories to an agent that starts.

use super::{Delivery, MAX_STAGED_SYSTEM_BYTES, hermes_root, matches_agent_filter, normalize_provider_id};
use crate::extensions::memory::discover::file_name;
use crate::extensions::memory::edit::sanitize_slug;
use crate::extensions::memory::hermes_config::write_hermes_config_memory_mode;
use crate::extensions::memory::parse::Frontmatter;
use crate::model::{AgentMemorySource, AgentMemoryState};
use crate::providers::hermes;
use ide_core::settings::{AgentMemoryMode, AutoMemoryMode};
use std::path::{Path, PathBuf};

/// Directory under `<store_dir>/session-memory/<task_id>` holding per-session staged rules.
pub fn farm_dir(store_dir: &Path, task_id: &str) -> PathBuf {
    store_dir.join("session-memory").join(task_id)
}

/// Removes a deleted task's staged memory folder, if any.
pub fn remove_farm(store_dir: &Path, task_id: &str) {
    let _ = std::fs::remove_dir_all(farm_dir(store_dir, task_id));
}

/// Computes the per-session [`Delivery`] payload (`_meta.openidea.memory`) for `provider`,
/// staging non-native rules into `farm` where needed (e.g. Claude `.claude/rules/`).
pub fn stage(
    farm: &Path,
    provider: &str,
    states: &[AgentMemoryState],
    auto_memory: AutoMemoryMode,
    cwd: &Path,
    home: Option<&Path>,
) -> std::io::Result<Delivery> {
    let norm = normalize_provider_id(provider);
    let mut out = Delivery { auto_memory, ..Delivery::default() };

    let claude_rules_dir = farm.join(".claude/rules");
    match std::fs::remove_dir_all(&claude_rules_dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }

    match norm {
        "claude" => {
            out.claude_auto_memory = match auto_memory {
                AutoMemoryMode::Inherit => None,
                AutoMemoryMode::ReadWrite => Some(true),
                // Claude Code has one boolean (`autoMemoryEnabled`): ReadOnly and Off both stop background writes;
                // existing `MEMORY.md` entries that remain `Auto`/`Always` can still be staged as read-only rules.
                AutoMemoryMode::ReadOnly | AutoMemoryMode::Off => Some(false),
            };

            let mut agents_md_active = false;
            let mut agents_md_off = false;
            let mut claude_md_active = false;

            for state in states {
                let effective_on = state.mode != AgentMemoryMode::Off && matches_agent_filter(&state.agents, provider);
                let p = state.entry.path.0.as_path();
                let fname = file_name(p).unwrap_or_default();

                if matches!(state.entry.source, AgentMemorySource::Workspace) && fname == "AGENTS.md" {
                    if effective_on {
                        agents_md_active = true;
                    } else {
                        agents_md_off = true;
                    }
                }
                if matches!(state.entry.source, AgentMemorySource::ClaudeWorkspace)
                    && matches!(fname.as_str(), "CLAUDE.md" | "CLAUDE.local.md")
                    && effective_on
                {
                    claude_md_active = true;
                }

                if !effective_on {
                    if !state.entry.source.is_auto() {
                        out.claude_md_excludes.push(p.to_string_lossy().replace('\\', "/"));
                    }
                    continue;
                }

                // Stage `Always` rules from other agents, or a `ReadOnly` `ClaudeAuto` `MEMORY.md`,
                // into `<farm>/.claude/rules/`.
                let stage_into_claude = (auto_memory == AutoMemoryMode::ReadOnly
                    && state.entry.source == AgentMemorySource::ClaudeAuto
                    && fname == "MEMORY.md")
                    || (state.mode == AgentMemoryMode::Always
                        && !matches!(
                            state.entry.source,
                            AgentMemorySource::ClaudeWorkspace | AgentMemorySource::ClaudeUser
                        ));

                if stage_into_claude {
                    stage_claude_rule(&claude_rules_dir, state)?;
                }
            }

            if agents_md_active && claude_md_active {
                out.claude_instruction_files = Some("claude-md-and-agents-md".into());
            } else if agents_md_off {
                out.claude_instruction_files = Some("claude-md".into());
            }

            if claude_rules_dir.exists() {
                out.claude_add_dir = Some(farm.to_path_buf());
                out.claude_additional_dirs_claude_md = true;
            }
        }
        "codex" => {
            match auto_memory {
                AutoMemoryMode::Inherit => {}
                AutoMemoryMode::ReadWrite => {
                    out.codex_use_memories = Some(true);
                    out.codex_generate_memories = Some(true);
                }
                AutoMemoryMode::ReadOnly => {
                    out.codex_use_memories = Some(true);
                    out.codex_generate_memories = Some(false);
                }
                AutoMemoryMode::Off => {
                    out.codex_use_memories = Some(false);
                    out.codex_generate_memories = Some(false);
                }
            }
            let extra = collect_staged_text(states, provider, cwd, home, |s| {
                s.mode == AgentMemoryMode::Always
                    && !matches!(s.entry.source, AgentMemorySource::CodexUser | AgentMemorySource::CodexAuto)
            });
            if !extra.is_empty() {
                out.codex_developer_instructions = Some(extra);
            }
        }
        "copilot" => {
            match auto_memory {
                AutoMemoryMode::Inherit => {}
                AutoMemoryMode::ReadWrite => {
                    out.copilot_enable_memory = Some(true);
                }
                AutoMemoryMode::ReadOnly => {
                    out.copilot_enable_memory = Some(true);
                    out.copilot_exclude_store_memory = true;
                }
                AutoMemoryMode::Off => {
                    out.copilot_enable_memory = Some(false);
                    out.copilot_exclude_store_memory = true;
                }
            }
            let native_instructions: Vec<&AgentMemoryState> = states
                .iter()
                .filter(|s| {
                    matches!(
                        s.entry.source,
                        AgentMemorySource::Workspace
                            | AgentMemorySource::ClaudeWorkspace
                            | AgentMemorySource::GithubWorkspace
                            | AgentMemorySource::CopilotUser
                    )
                })
                .collect();
            if !native_instructions.is_empty()
                && native_instructions
                    .iter()
                    .all(|s| s.mode == AgentMemoryMode::Off || !matches_agent_filter(&s.agents, provider))
            {
                out.copilot_disable_custom_instructions = true;
            }
            let extra = collect_staged_text(states, provider, cwd, home, |s| {
                s.mode == AgentMemoryMode::Always
                    && !matches!(s.entry.source, AgentMemorySource::GithubWorkspace | AgentMemorySource::CopilotUser)
            });
            if !extra.is_empty() {
                out.copilot_system_message = Some(extra);
            }
        }
        "hermes" => {
            if auto_memory != AutoMemoryMode::Inherit
                && let Some(root) = hermes_root(home)
                && let Some(prof_home) = hermes::profile_home(&root, provider)
            {
                write_hermes_config_memory_mode(&prof_home, auto_memory)
                    .unwrap_or_else(|e| tracing::warn!("setting the memory of Hermes: {e}"));
            }
        }
        _ => {}
    }

    Ok(out)
}

fn stage_claude_rule(rules_dir: &Path, state: &AgentMemoryState) -> std::io::Result<()> {
    let Ok(raw) = std::fs::read_to_string(&state.entry.path.0) else {
        return Ok(());
    };
    std::fs::create_dir_all(rules_dir)?;
    let fm = Frontmatter::parse(&raw);
    let body = raw.get(fm.body..).unwrap_or(raw.as_str()).trim();
    if body.is_empty() {
        return Ok(());
    }
    let slug = sanitize_slug(&state.entry.id);
    let out_text = if state.mode != AgentMemoryMode::Always && !state.entry.paths.is_empty() {
        let mut header = String::from("---\npaths:\n");
        for p in &state.entry.paths {
            header.push_str(&format!("  - \"{}\"\n", p.replace('"', "\\\"")));
        }
        header.push_str("---\n\n");
        header.push_str(body);
        header.push('\n');
        header
    } else {
        format!("{body}\n")
    };
    std::fs::write(rules_dir.join(format!("{slug}.md")), out_text)
}

fn collect_staged_text<F>(
    states: &[AgentMemoryState],
    provider: &str,
    _cwd: &Path,
    _home: Option<&Path>,
    include: F,
) -> String
where
    F: Fn(&AgentMemoryState) -> bool,
{
    let mut buf = String::new();
    for state in states {
        if state.mode == AgentMemoryMode::Off || !matches_agent_filter(&state.agents, provider) {
            continue;
        }
        if !include(state) {
            continue;
        }
        // Path-scoped rules only enter un-scoped system prompts when explicitly set to `Always`.
        if state.mode != AgentMemoryMode::Always && !state.entry.paths.is_empty() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&state.entry.path.0) else {
            continue;
        };
        let fm = Frontmatter::parse(&raw);
        let body = raw.get(fm.body..).unwrap_or(raw.as_str()).trim();
        if body.is_empty() {
            continue;
        }
        let chunk = format!("## Memory ({})\n{}\n\n", state.entry.title, body);
        if buf.len() + chunk.len() > MAX_STAGED_SYSTEM_BYTES {
            break;
        }
        buf.push_str(&chunk);
    }
    buf.trim().to_owned()
}
