//! Creating, promoting, deleting and resetting memories.

use super::{hermes_root, normalize_provider_id};
use crate::extensions::memory::discover::{claude_auto_memory_dirs, markdown_files};
use crate::extensions::memory::parse::Frontmatter;
use crate::model::{
    AgentMemoryCreateTarget, AgentMemoryEntry, CreateAgentMemoryInput, McpScope, PromoteAgentMemoryInput,
};
use crate::providers::hermes;
use std::path::{Path, PathBuf};

// ─── File Operations: Create, Promote, Delete & Reset ───────────────────────────────

/// Creates a new instruction or rule file on disk and returns its path.
pub fn create_memory(
    input: &CreateAgentMemoryInput,
    workspace_root: Option<&Path>,
    home: Option<&Path>,
) -> Result<PathBuf, String> {
    let body = input.content.trim();
    if body.is_empty() {
        return Err("Memory content cannot be empty".into());
    }
    let clean_paths: Vec<String> = input.paths.iter().map(|p| p.trim().to_owned()).filter(|p| !p.is_empty()).collect();
    let desc = input.description.as_deref().map(str::trim).filter(|d| !d.is_empty());

    let (dest, formatted) = match (input.scope, input.target) {
        (McpScope::Workspace, AgentMemoryCreateTarget::AgentsMd) => {
            let ws = workspace_root.ok_or("Open a project to create workspace instructions")?;
            let dest = ws.join("AGENTS.md");
            let next = if dest.is_file() {
                let existing = std::fs::read_to_string(&dest).map_err(|e| e.to_string())?;
                format!("{}\n\n{body}\n", existing.trim_end())
            } else {
                format!("{body}\n")
            };
            (dest, next)
        }
        (McpScope::User, AgentMemoryCreateTarget::AgentsMd) => {
            let h = home.ok_or("Home directory is unavailable")?;
            let dest = h.join(".codex/AGENTS.md");
            let next = if dest.is_file() {
                let existing = std::fs::read_to_string(&dest).map_err(|e| e.to_string())?;
                format!("{}\n\n{body}\n", existing.trim_end())
            } else {
                format!("{body}\n")
            };
            (dest, next)
        }
        (scope, target) => {
            let slug = validate_slug(&input.name)?;
            let base = match scope {
                McpScope::Workspace => workspace_root.ok_or("Open a project to create workspace memory")?,
                McpScope::User => home.ok_or("Home directory is unavailable")?,
            };
            match target {
                AgentMemoryCreateTarget::ClaudeRule => {
                    let dest = base.join(".claude/rules").join(format!("{slug}.md"));
                    (dest, format_markdown_with_frontmatter(desc, "paths", &clean_paths, None, body))
                }
                AgentMemoryCreateTarget::CopilotInstruction => {
                    let dir = if scope == McpScope::Workspace {
                        base.join(".github/instructions")
                    } else {
                        base.join(".copilot/instructions")
                    };
                    let dest = dir.join(format!("{slug}.instructions.md"));
                    let globs = if clean_paths.is_empty() { vec!["**".into()] } else { clean_paths };
                    (dest, format_copilot_instruction(desc, &globs, body))
                }
                AgentMemoryCreateTarget::CursorRule => {
                    if scope != McpScope::Workspace {
                        return Err("Cursor `.mdc` rules live in a workspace (`.cursor/rules`)".into());
                    }
                    let dest = base.join(".cursor/rules").join(format!("{slug}.mdc"));
                    let always_apply = clean_paths.is_empty() && desc.is_none();
                    (dest, format_cursor_mdc(desc, &clean_paths, always_apply, body))
                }
                AgentMemoryCreateTarget::AgentsMd => unreachable!(),
            }
        }
    };

    if input.target != AgentMemoryCreateTarget::AgentsMd {
        // As New File: a rule of this name may be the user's own, so creating never replaces it.
        ide_vfs::create_file_bytes(&dest, formatted.as_bytes()).map_err(|e| e.message)?;
        return Ok(dest);
    }

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    ide_vfs::save_file(&dest, formatted.as_bytes()).map_err(|e| e.message)?;
    Ok(dest)
}

/// Promotes a learned auto-memory note into `<workspace>/AGENTS.md`, optionally removing the
/// source note afterwards.
pub fn promote_memory(
    input: &PromoteAgentMemoryInput,
    entries: &[AgentMemoryEntry],
    workspace_root: &Path,
) -> Result<PathBuf, String> {
    let source = entries
        .iter()
        .find(|e| e.id == input.source_id)
        .ok_or_else(|| format!("Memory entry `{}` was not found", input.source_id))?;
    let raw = std::fs::read_to_string(&source.path.0).map_err(|e| e.to_string())?;
    let fm = Frontmatter::parse(&raw);
    let body = raw.get(fm.body..).unwrap_or(raw.as_str()).trim();
    if body.is_empty() {
        return Err("Source memory note is empty".into());
    }

    let dest = workspace_root.join("AGENTS.md");
    let heading = input
        .heading
        .as_deref()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .map(|h| if h.starts_with('#') { h.to_owned() } else { format!("## {h}") });
    let block = match heading {
        Some(h) => format!("{h}\n\n{body}\n"),
        None => format!("{body}\n"),
    };
    let next = if dest.is_file() {
        let existing = std::fs::read_to_string(&dest).map_err(|e| e.to_string())?;
        if existing.trim().is_empty() { block } else { format!("{}\n\n{block}", existing.trim_end()) }
    } else {
        block
    };
    ide_vfs::save_file(&dest, next.as_bytes()).map_err(|e| e.message)?;

    if input.remove_source && source.writable {
        let _ = std::fs::remove_file(&source.path.0);
    }
    Ok(dest)
}

/// Deletes a writable memory entry (learned auto-memory notes).
pub fn delete_memory(id: &str, entries: &[AgentMemoryEntry]) -> Result<(), String> {
    let entry = entries.iter().find(|e| e.id == id).ok_or_else(|| format!("Memory entry `{id}` was not found"))?;
    if !entry.writable {
        return Err(
            "Curated instruction and rule files cannot be deleted here; open the file or set its mode to Off.".into()
        );
    }
    match std::fs::remove_file(&entry.path.0) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Clears local auto-memory files for `provider` (`claude`, `codex`, or `hermes`).
pub fn reset_provider_memory(provider: &str, workspaces: &[PathBuf], home: Option<&Path>) -> Result<u32, String> {
    let home = home.ok_or("Home directory is unavailable")?;
    let mut removed = 0u32;
    match normalize_provider_id(provider) {
        "claude" => {
            let dirs = claude_auto_memory_dirs(&home.join(".claude"), home, workspaces);
            // `autoMemoryDirectory` can name any folder.
            refuse_home_folder("Claude", &dirs, home)?;
            for dir in dirs {
                for f in resettable_notes(&dir) {
                    if std::fs::remove_file(f).is_ok() {
                        removed += 1;
                    }
                }
            }
        }
        "codex" => {
            let roots = [".codex/memories", ".codex/memories_v2"].map(|rel| home.join(rel));
            // Either folder may be a link.
            refuse_home_folder("Codex", &roots, home)?;
            for root in roots {
                for f in resettable_notes(&root) {
                    if std::fs::remove_file(f).is_ok() {
                        removed += 1;
                    }
                }
            }
        }
        "hermes" => {
            if let Some(root) = hermes_root(Some(home)) {
                let target_home = hermes::profile_home(&root, provider).unwrap_or(root);
                for fname in ["MEMORY.md", "USER.md"] {
                    let p = target_home.join("memories").join(fname);
                    if p.is_file() && std::fs::remove_file(p).is_ok() {
                        removed += 1;
                    }
                }
            }
        }
        other => return Err(format!("Local auto-memory reset is not supported for `{other}`")),
    }
    Ok(removed)
}

// ─── Internal Helpers: Parsing, Validation & Discovery ───────────────────────────────

/// In the home folder, or a folder above it, notes can't be told apart from the user's own files.
/// Every folder is checked before the first deletion, so a refused reset changes nothing.
fn refuse_home_folder(agent: &str, dirs: &[PathBuf], home: &Path) -> Result<(), String> {
    let real = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let real_home = real(home);
    match dirs.iter().find(|dir| real_home.starts_with(real(dir))) {
        Some(dir) => Err(format!(
            "{agent}'s memory folder `{}` contains your home folder, so nothing was deleted",
            dir.display()
        )),
        None => Ok(()),
    }
}

/// The notes a reset of the memory folder `dir` deletes. A link inside it leads to files that
/// aren't the agent's memory, so those stay; `dir` itself may be a link to where the notes live.
fn resettable_notes(dir: &Path) -> Vec<PathBuf> {
    // The walk is two levels deep, so checking each file's parent covers every folder under `dir`.
    let owned = |folder: &Path| folder == dir || std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir());
    markdown_files(dir, 2).into_iter().filter(|f| f.parent().is_some_and(owned)).collect()
}

fn validate_slug(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches(".instructions.md").trim_end_matches(".mdc").trim_end_matches(".md");
    if trimmed.is_empty() || trimmed.len() > 80 {
        return Err("Memory name must be 1–80 characters (letters, digits, hyphens, or underscores)".into());
    }
    if trimmed.contains("..") || trimmed.contains('/') || trimmed.contains('\\') {
        return Err("Memory name must not contain path separators or `..`".into());
    }
    if !trimmed.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("Memory name `{trimmed}` may only contain ASCII letters, digits, `-`, or `_`"));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn sanitize_slug(raw: &str) -> String {
    let mut out = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() { "memory".into() } else { trimmed.to_owned() }
}

fn format_markdown_with_frontmatter(
    description: Option<&str>,
    paths_key: &str,
    paths: &[String],
    category: Option<&str>,
    body: &str,
) -> String {
    if description.is_none() && paths.is_empty() && category.is_none() {
        return format!("{body}\n");
    }
    let mut out = String::from("---\n");
    if let Some(cat) = category {
        out.push_str(&format!("type: \"{}\"\n", cat.replace('"', "\\\"")));
    }
    if let Some(desc) = description {
        out.push_str(&format!("description: \"{}\"\n", desc.replace('"', "\\\"")));
    }
    if !paths.is_empty() {
        out.push_str(&format!("{paths_key}:\n"));
        for p in paths {
            out.push_str(&format!("  - \"{}\"\n", p.replace('"', "\\\"")));
        }
    }
    out.push_str("---\n\n");
    out.push_str(body);
    out.push('\n');
    out
}

fn format_copilot_instruction(description: Option<&str>, globs: &[String], body: &str) -> String {
    let mut out = String::from("---\n");
    if let Some(desc) = description {
        out.push_str(&format!("description: \"{}\"\n", desc.replace('"', "\\\"")));
    }
    let joined = globs.join(", ");
    out.push_str(&format!("applyTo: \"{}\"\n", joined.replace('"', "\\\"")));
    out.push_str("---\n\n");
    out.push_str(body);
    out.push('\n');
    out
}

fn format_cursor_mdc(description: Option<&str>, globs: &[String], always_apply: bool, body: &str) -> String {
    let mut out = String::from("---\n");
    if let Some(desc) = description {
        out.push_str(&format!("description: \"{}\"\n", desc.replace('"', "\\\"")));
    }
    if !globs.is_empty() {
        out.push_str(&format!("globs: {}\n", globs.join(", ")));
    }
    out.push_str(&format!("alwaysApply: {always_apply}\n---\n\n{body}\n"));
    out
}
