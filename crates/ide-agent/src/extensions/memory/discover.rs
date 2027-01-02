//! Finding the memories of every agent.

use super::{MemoryPolicy, hermes_root, resolve_provider_auto_memory};
use crate::extensions::SKIP_MONOREPO_DIRS;
use crate::extensions::memory::hermes_config::read_hermes_config_memory_mode;
use crate::extensions::memory::parse::{parse_claude_auto_note, parse_cursor_mdc, parse_entry, sole_import_target};
use crate::model::{
    AgentAutoMemoryStatus, AgentMemoryEntry, AgentMemoryKind, AgentMemoryOverrides, AgentMemorySource, AgentMemoryState,
};
use crate::providers::hermes;
use ide_core::settings::{AgentMemoryMode, AutoMemoryMode};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

/// Discovers all instruction files, path-scoped rules, and local auto-memory notes across
/// `workspaces` (including 2-level nested monorepo packages) and `home`.
/// Symlinked copies and thin `@AGENTS.md` wrapper files collapse onto the canonical entry,
/// recording secondary locations in [`AgentMemoryEntry::also_in`].
pub fn discover_memories(workspaces: &[PathBuf], home: Option<&Path>) -> Vec<AgentMemoryEntry> {
    let mut out: Vec<AgentMemoryEntry> = Vec::new();
    let mut path_index: BTreeMap<PathBuf, usize> = BTreeMap::new();
    let mut seen_workspaces: HashSet<PathBuf> = HashSet::new();
    let mut all_workspaces: Vec<(PathBuf, Option<String>)> = Vec::new();

    for ws in workspaces {
        let canon = dunce::canonicalize(ws).unwrap_or_else(|_| ws.clone());
        if seen_workspaces.insert(canon) {
            all_workspaces.push((ws.clone(), None));
        }
    }
    let multi_ws = all_workspaces.len() > 1;
    let base_workspaces: Vec<PathBuf> = all_workspaces.iter().map(|(w, _)| w.clone()).collect();
    for ws in &base_workspaces {
        for sub in monorepo_subdirs(ws, 2) {
            let sub_canon = dunce::canonicalize(&sub).unwrap_or_else(|_| sub.clone());
            if seen_workspaces.insert(sub_canon) {
                let prefix =
                    sub.strip_prefix(ws).ok().map(|p| p.to_string_lossy().replace('\\', "/")).filter(|s| !s.is_empty());
                all_workspaces.push((sub, prefix));
            }
        }
    }

    let mut push = |mut entry: AgentMemoryEntry| {
        let canon = dunce::canonicalize(&entry.path.0).unwrap_or_else(|_| entry.path.0.clone());
        entry.path = canon.clone().into();
        if let Some(&idx) = path_index.get(&canon) {
            let existing = &mut out[idx];
            if existing.source != entry.source && !existing.also_in.contains(&entry.source) {
                existing.also_in.push(entry.source);
            }
            return;
        }
        // Collapse a thin `CLAUDE.md` wrapper whose sole body is `@AGENTS.md` onto the sibling `AGENTS.md`.
        if matches!(entry.source, AgentMemorySource::ClaudeWorkspace)
            && let Some(imported) = sole_import_target(&canon)
            && let Some(&idx) = path_index.get(&imported)
        {
            let existing = &mut out[idx];
            if !existing.also_in.contains(&entry.source) {
                existing.also_in.push(entry.source);
            }
            return;
        }
        let idx = out.len();
        path_index.insert(canon, idx);
        out.push(entry);
    };

    for (ws, sub_prefix) in &all_workspaces {
        let ws_prefix = if multi_ws && sub_prefix.is_none() { file_name(ws) } else { sub_prefix.clone() };
        let qualify = |rel: &str| match &ws_prefix {
            Some(p) => format!("{p}/{rel}"),
            None => rel.to_owned(),
        };

        // 1. Portable Workspace instructions
        for file in ["AGENTS.md", "AGENTS.override.md"] {
            let p = ws.join(file);
            if p.is_file()
                && let Some(e) = parse_entry(
                    &p,
                    &qualify(file),
                    AgentMemorySource::Workspace,
                    Some(AgentMemoryKind::Instruction),
                    false,
                    Some(ws),
                )
            {
                push(e);
            }
        }

        // 2. Claude Code workspace instructions & rules
        for rel in ["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"] {
            let p = ws.join(rel);
            if p.is_file()
                && let Some(e) = parse_entry(
                    &p,
                    &qualify(rel),
                    AgentMemorySource::ClaudeWorkspace,
                    Some(AgentMemoryKind::Instruction),
                    false,
                    Some(ws),
                )
            {
                push(e);
            }
        }
        for p in markdown_files(&ws.join(".claude/rules"), 4) {
            let rel = rel_from(ws, &p);
            if let Some(e) = parse_entry(&p, &qualify(&rel), AgentMemorySource::ClaudeWorkspace, None, false, Some(ws))
            {
                push(e);
            }
        }

        // 3. GitHub Copilot repository instructions
        let copilot_main = ws.join(".github/copilot-instructions.md");
        if copilot_main.is_file()
            && let Some(e) = parse_entry(
                &copilot_main,
                &qualify(".github/copilot-instructions.md"),
                AgentMemorySource::GithubWorkspace,
                Some(AgentMemoryKind::Instruction),
                false,
                Some(ws),
            )
        {
            push(e);
        }
        for p in files_matching_suffix(&ws.join(".github/instructions"), ".instructions.md", 4) {
            let rel = rel_from(ws, &p);
            if let Some(e) = parse_entry(
                &p,
                &qualify(&rel),
                AgentMemorySource::GithubWorkspace,
                Some(AgentMemoryKind::Rule),
                false,
                Some(ws),
            ) {
                push(e);
            }
        }

        // 4. Cursor rules
        for p in files_matching_suffix(&ws.join(".cursor/rules"), ".mdc", 4) {
            let rel = rel_from(ws, &p);
            if let Some(e) = parse_cursor_mdc(&p, &qualify(&rel)) {
                push(e);
            }
        }
        let cursorrules = ws.join(".cursorrules");
        if cursorrules.is_file()
            && let Some(e) = parse_entry(
                &cursorrules,
                &qualify(".cursorrules"),
                AgentMemorySource::CursorWorkspace,
                Some(AgentMemoryKind::Instruction),
                false,
                Some(ws),
            )
        {
            push(e);
        }

        // 5. Gemini CLI workspace instruction
        let gemini_md = ws.join("GEMINI.md");
        if gemini_md.is_file()
            && let Some(e) = parse_entry(
                &gemini_md,
                &qualify("GEMINI.md"),
                AgentMemorySource::GeminiWorkspace,
                Some(AgentMemoryKind::Instruction),
                false,
                Some(ws),
            )
        {
            push(e);
        }
    }

    if let Some(home) = home {
        // Claude User (`~/.claude/CLAUDE.md`, `~/.claude/rules/**`)
        let claude_home = home.join(".claude");
        let claude_user_md = claude_home.join("CLAUDE.md");
        if claude_user_md.is_file()
            && let Some(e) = parse_entry(
                &claude_user_md,
                "CLAUDE.md",
                AgentMemorySource::ClaudeUser,
                Some(AgentMemoryKind::Instruction),
                false,
                Some(&claude_home),
            )
        {
            push(e);
        }
        for p in markdown_files(&claude_home.join("rules"), 4) {
            let rel = rel_from(&claude_home, &p);
            if let Some(e) = parse_entry(&p, &rel, AgentMemorySource::ClaudeUser, None, false, Some(&claude_home)) {
                push(e);
            }
        }

        // Claude Auto Memory (`~/.claude/projects/<escaped>/memory/**` or user `autoMemoryDirectory`)
        for mem_dir in claude_auto_memory_dirs(&claude_home, home, &base_workspaces) {
            for p in markdown_files(&mem_dir, 2) {
                let rel = rel_from(&mem_dir, &p);
                if let Some(e) = parse_claude_auto_note(&p, &rel) {
                    push(e);
                }
            }
        }

        // Copilot User (`~/.copilot/copilot-instructions.md`, `~/.copilot/instructions/**/*.instructions.md`)
        let copilot_home = home.join(".copilot");
        let copilot_user_md = copilot_home.join("copilot-instructions.md");
        if copilot_user_md.is_file()
            && let Some(e) = parse_entry(
                &copilot_user_md,
                "copilot-instructions.md",
                AgentMemorySource::CopilotUser,
                Some(AgentMemoryKind::Instruction),
                false,
                Some(&copilot_home),
            )
        {
            push(e);
        }
        for p in files_matching_suffix(&copilot_home.join("instructions"), ".instructions.md", 4) {
            let rel = rel_from(&copilot_home, &p);
            if let Some(e) = parse_entry(
                &p,
                &rel,
                AgentMemorySource::CopilotUser,
                Some(AgentMemoryKind::Rule),
                false,
                Some(&copilot_home),
            ) {
                push(e);
            }
        }

        // Codex User (`~/.codex/AGENTS.md`, `AGENTS.override.md`) & Auto (`~/.codex/memories*`)
        let codex_home = home.join(".codex");
        for file in ["AGENTS.md", "AGENTS.override.md"] {
            let p = codex_home.join(file);
            if p.is_file()
                && let Some(e) = parse_entry(
                    &p,
                    file,
                    AgentMemorySource::CodexUser,
                    Some(AgentMemoryKind::Instruction),
                    false,
                    Some(&codex_home),
                )
            {
                push(e);
            }
        }
        if let Some(codex_mem_root) = active_codex_memory_dir(&codex_home) {
            for file in ["MEMORY.md", "memory_summary.md"] {
                let p = codex_mem_root.join(file);
                if p.is_file()
                    && let Some(e) =
                        parse_entry(&p, file, AgentMemorySource::CodexAuto, Some(AgentMemoryKind::AutoNote), true, None)
                {
                    push(e);
                }
            }
            for p in markdown_files(&codex_mem_root.join("rollout_summaries"), 1) {
                let rel = rel_from(&codex_mem_root, &p);
                if let Some(e) =
                    parse_entry(&p, &rel, AgentMemorySource::CodexAuto, Some(AgentMemoryKind::AutoNote), true, None)
                {
                    push(e);
                }
            }
        }

        // Gemini User (`~/.gemini/GEMINI.md`)
        let gemini_user_md = home.join(".gemini/GEMINI.md");
        if gemini_user_md.is_file()
            && let Some(e) = parse_entry(
                &gemini_user_md,
                "GEMINI.md",
                AgentMemorySource::GeminiUser,
                Some(AgentMemoryKind::Instruction),
                false,
                None,
            )
        {
            push(e);
        }

        // Hermes profiles (`<hermes_root>/memories/{MEMORY.md,USER.md}` and `<hermes_root>/profiles/*/memories/*`)
        if let Some(hermes_root) = hermes_root(Some(home)) {
            for profile in hermes::profiles(&hermes_root) {
                let prof_home = if profile == "default" {
                    hermes_root.clone()
                } else {
                    hermes_root.join("profiles").join(&profile)
                };
                for (fname, cat) in [("MEMORY.md", "memory"), ("USER.md", "profile")] {
                    let p = prof_home.join("memories").join(fname);
                    if !p.is_file() {
                        continue;
                    }
                    let rel = if profile == "default" { fname.to_owned() } else { format!("{profile}/{fname}") };
                    if let Some(mut e) = parse_entry(
                        &p,
                        &rel,
                        AgentMemorySource::HermesAuto,
                        Some(AgentMemoryKind::AutoNote),
                        true,
                        None,
                    ) {
                        e.category = Some(cat.to_owned());
                        push(e);
                    }
                }
            }
        }
    }

    out
}

pub(super) fn build_provider_statuses(
    states: &[AgentMemoryState],
    session_overrides: Option<&AgentMemoryOverrides>,
    policy: &MemoryPolicy,
    home: Option<&Path>,
) -> Vec<AgentAutoMemoryStatus> {
    let stats_for = |src: AgentMemorySource| -> (u32, u32) {
        let mut count = 0u32;
        let mut tokens = 0u32;
        for s in states.iter().filter(|s| s.entry.source == src) {
            count += 1;
            if s.mode != AgentMemoryMode::Off {
                tokens = tokens.saturating_add(s.entry.approx_tokens);
            }
        }
        (count, tokens)
    };

    let (claude_notes, claude_tokens) = stats_for(AgentMemorySource::ClaudeAuto);
    let claude_dir = home.and_then(|h| {
        claude_auto_memory_dirs(&h.join(".claude"), h, &policy.workspace_roots).into_iter().next().or_else(|| {
            policy
                .workspace_roots
                .first()
                .map(|ws| h.join(".claude/projects").join(crate::native::claude::history::escape(ws)).join("memory"))
        })
    });
    let (claude_mode, claude_origin) = resolve_provider_auto_memory("claude", session_overrides, policy);

    let (codex_notes, codex_tokens) = stats_for(AgentMemorySource::CodexAuto);
    let codex_dir =
        home.and_then(|h| active_codex_memory_dir(&h.join(".codex")).or_else(|| Some(h.join(".codex/memories"))));
    let codex_rollouts =
        codex_dir.as_ref().map(|d| markdown_files(&d.join("rollout_summaries"), 1).len() as u32).unwrap_or(0);
    let (codex_mode, codex_origin) = resolve_provider_auto_memory("codex", session_overrides, policy);

    let (copilot_mode, copilot_origin) = resolve_provider_auto_memory("copilot", session_overrides, policy);

    let (hermes_notes, hermes_tokens) = stats_for(AgentMemorySource::HermesAuto);
    let hermes_dir = hermes_root(home).map(|r| r.join("memories"));
    let (mut hermes_mode, hermes_origin) = resolve_provider_auto_memory("hermes", session_overrides, policy);
    if hermes_mode == AutoMemoryMode::Inherit
        && let Some(root) = hermes_root(home)
        && let Some(cfg_mode) = read_hermes_config_memory_mode(&root)
    {
        hermes_mode = cfg_mode;
    }

    let (acp_mode, acp_origin) = resolve_provider_auto_memory("acp", session_overrides, policy);

    vec![
        AgentAutoMemoryStatus {
            provider: "claude".into(),
            label: "Claude Code".into(),
            mode: claude_mode,
            origin: claude_origin,
            note_count: claude_notes,
            rollout_count: 0,
            approx_tokens: claude_tokens,
            storage_path: claude_dir.map(Into::into),
            supports_auto_control: true,
            supports_file_exclusion: true,
            supports_reset: true,
        },
        AgentAutoMemoryStatus {
            provider: "codex".into(),
            label: "Codex".into(),
            mode: codex_mode,
            origin: codex_origin,
            note_count: codex_notes,
            rollout_count: codex_rollouts,
            approx_tokens: codex_tokens,
            storage_path: codex_dir.map(Into::into),
            supports_auto_control: true,
            supports_file_exclusion: false,
            supports_reset: true,
        },
        AgentAutoMemoryStatus {
            provider: "copilot".into(),
            label: "GitHub Copilot".into(),
            mode: copilot_mode,
            origin: copilot_origin,
            note_count: 0,
            rollout_count: 0,
            approx_tokens: 0,
            storage_path: home.map(|h| h.join(".copilot").into()),
            supports_auto_control: true,
            supports_file_exclusion: false,
            supports_reset: false,
        },
        AgentAutoMemoryStatus {
            provider: "hermes".into(),
            label: "Hermes Agent".into(),
            mode: hermes_mode,
            origin: hermes_origin,
            note_count: hermes_notes,
            rollout_count: 0,
            approx_tokens: hermes_tokens,
            storage_path: hermes_dir.map(Into::into),
            supports_auto_control: true,
            supports_file_exclusion: false,
            supports_reset: true,
        },
        AgentAutoMemoryStatus {
            provider: "acp".into(),
            label: "Cursor / Gemini / ACP".into(),
            mode: acp_mode,
            origin: acp_origin,
            note_count: 0,
            rollout_count: 0,
            approx_tokens: 0,
            storage_path: None,
            supports_auto_control: false,
            supports_file_exclusion: false,
            supports_reset: false,
        },
    ]
}

pub(super) fn claude_auto_memory_dirs(claude_home: &Path, home: &Path, workspaces: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: PathBuf| {
        if p.is_dir() {
            let canon = dunce::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if seen.insert(canon) {
                dirs.push(p);
            }
        }
    };

    // Custom `autoMemoryDirectory` in `~/.claude/settings.json`
    if let Ok(text) = std::fs::read_to_string(claude_home.join("settings.json"))
        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&ide_core::jsonc::strip(&text))
        && let Some(raw_dir) = val.get("autoMemoryDirectory").and_then(serde_json::Value::as_str).map(str::trim)
        && !raw_dir.is_empty()
    {
        let resolved =
            if let Some(rest) = raw_dir.strip_prefix("~/") { home.join(rest) } else { PathBuf::from(raw_dir) };
        if resolved.is_absolute() {
            push(resolved);
        }
    }

    let projects_root = claude_home.join("projects");
    for ws in workspaces {
        let canon_ws = dunce::canonicalize(ws).unwrap_or_else(|_| ws.clone());
        for candidate_ws in [ws.as_path(), canon_ws.as_path()] {
            let key = crate::native::claude::history::escape(candidate_ws);
            push(projects_root.join(key).join("memory"));
        }
    }
    dirs
}

fn active_codex_memory_dir(codex_home: &Path) -> Option<PathBuf> {
    let v2 = codex_home.join("memories_v2");
    if v2.is_dir() {
        return Some(v2);
    }
    let v1 = codex_home.join("memories");
    v1.is_dir().then_some(v1)
}

fn monorepo_subdirs(root: &Path, max_depth: usize) -> Vec<PathBuf> {
    if max_depth == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for dir in sorted_entries(root) {
        let Some(name) = file_name(&dir) else { continue };
        if SKIP_MONOREPO_DIRS.contains(&name.as_str()) {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&dir) else { continue };
        if !meta.file_type().is_dir() {
            continue;
        }
        let has_memory = dir.join("AGENTS.md").is_file()
            || dir.join("CLAUDE.md").is_file()
            || dir.join("GEMINI.md").is_file()
            || dir.join(".claude/rules").is_dir()
            || dir.join(".cursor/rules").is_dir();
        if has_memory {
            out.push(dir.clone());
        }
        if max_depth > 1 {
            out.extend(monorepo_subdirs(&dir, max_depth - 1));
        }
    }
    out
}

pub(super) fn markdown_files(root: &Path, max_depth: usize) -> Vec<PathBuf> {
    files_matching_suffix(root, ".md", max_depth)
}

fn files_matching_suffix(root: &Path, suffix: &str, max_depth: usize) -> Vec<PathBuf> {
    if max_depth == 0 || !root.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for path in sorted_entries(root) {
        if path.is_dir() {
            if max_depth > 1 {
                out.extend(files_matching_suffix(&path, suffix, max_depth - 1));
            }
        } else if file_name(&path).is_some_and(|n| n.ends_with(suffix)) {
            out.push(path);
        }
    }
    out
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| file_name(p).is_some_and(|n| !n.starts_with('.')))
        .collect();
    paths.sort();
    paths
}

pub(super) fn file_name(path: &Path) -> Option<String> {
    path.file_name()?.to_str().map(str::to_owned)
}

fn rel_from(base: &Path, path: &Path) -> String {
    path.strip_prefix(base).unwrap_or(path).to_string_lossy().replace('\\', "/")
}
