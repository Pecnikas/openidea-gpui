//! Reading a memory file: front matter, globs and imports.

use super::{
    CLAUDE_MEMORY_INDEX_BYTE_CAP, CLAUDE_MEMORY_INDEX_LINE_CAP, CLAUDE_MEMORY_INDEX_WARN_BYTES,
    CLAUDE_MEMORY_INDEX_WARN_LINES, INSTRUCTION_WARN_LINES, MAX_DESCRIPTION_CHARS, entry_id,
};
use crate::extensions::memory::discover::file_name;
use crate::model::{AgentMemoryEntry, AgentMemoryKind, AgentMemorySource};
use ide_core::output_encoding::strip_ansi;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(super) fn parse_claude_auto_note(path: &Path, rel: &str) -> Option<AgentMemoryEntry> {
    let mut entry = parse_entry(path, rel, AgentMemorySource::ClaudeAuto, Some(AgentMemoryKind::AutoNote), true, None)?;
    if file_name(path).as_deref() == Some("MEMORY.md") {
        if entry.line_count > CLAUDE_MEMORY_INDEX_LINE_CAP || entry.byte_len > CLAUDE_MEMORY_INDEX_BYTE_CAP {
            entry.valid = false;
            entry.warnings.push(format!(
                "`MEMORY.md` exceeds Claude Code's startup limit ({} lines / {} bytes; cap is {CLAUDE_MEMORY_INDEX_LINE_CAP} lines or 25 KB)",
                entry.line_count, entry.byte_len
            ));
        } else if entry.line_count >= CLAUDE_MEMORY_INDEX_WARN_LINES || entry.byte_len >= CLAUDE_MEMORY_INDEX_WARN_BYTES
        {
            entry.warnings.push(format!(
                "`MEMORY.md` is near Claude Code's 200-line / 25 KB startup truncation cap ({} lines)",
                entry.line_count
            ));
        }
    }
    Some(entry)
}

pub(super) fn parse_cursor_mdc(path: &Path, rel: &str) -> Option<AgentMemoryEntry> {
    let text = std::fs::read_to_string(path).ok()?;
    let meta = std::fs::metadata(path).ok()?;
    let fm = Frontmatter::parse(&text);
    let always_apply = fm.get("alwaysApply").is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let paths = if always_apply { Vec::new() } else { parse_globs(&fm) };
    let kind = if always_apply { AgentMemoryKind::Instruction } else { AgentMemoryKind::Rule };
    let title = fm
        .get("name")
        .map(|n| strip_ansi(n).trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| rel.to_owned());
    let description = fm.description(&text);
    let line_count = count_lines(&text);
    let byte_len = meta.len();
    let modified_ms = modified_millis(&meta);
    let mut warnings = Vec::new();
    if !always_apply && paths.is_empty() && fm.get("description").is_none_or(|d| d.trim().is_empty()) {
        warnings.push(
            "Manual Cursor rule (`alwaysApply: false` with no `globs` or `description`): only loads when `@`-mentioned"
                .into(),
        );
    }
    Some(AgentMemoryEntry {
        id: entry_id(AgentMemorySource::CursorWorkspace, rel),
        title,
        description,
        kind,
        source: AgentMemorySource::CursorWorkspace,
        also_in: Vec::new(),
        path: path.to_path_buf().into(),
        paths,
        category: None,
        approx_tokens: estimate_tokens(&text),
        line_count,
        byte_len,
        modified_ms,
        writable: false,
        valid: true,
        warnings,
        plugin_id: None,
        plugin_name: None,
    })
}

pub(super) fn parse_entry(
    path: &Path,
    rel: &str,
    source: AgentMemorySource,
    forced_kind: Option<AgentMemoryKind>,
    writable: bool,
    import_boundary: Option<&Path>,
) -> Option<AgentMemoryEntry> {
    let text = std::fs::read_to_string(path).ok()?;
    let meta = std::fs::metadata(path).ok()?;
    let fm = Frontmatter::parse(&text);
    let paths = parse_globs(&fm);
    let kind =
        forced_kind.unwrap_or(if paths.is_empty() { AgentMemoryKind::Instruction } else { AgentMemoryKind::Rule });
    let title = fm
        .get("name")
        .map(|n| strip_ansi(n).trim().to_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| rel.to_owned());
    let description = fm.description(&text);
    let category = fm
        .get("type")
        .or_else(|| fm.get("category"))
        .map(|c| strip_ansi(c).trim().to_owned())
        .filter(|c| !c.is_empty());
    let line_count = count_lines(&text);
    let byte_len = meta.len();
    let modified_ms = modified_millis(&meta);

    let mut warnings = Vec::new();
    if kind == AgentMemoryKind::Instruction && line_count > INSTRUCTION_WARN_LINES {
        warnings.push(format!(
            "{line_count} lines (over {INSTRUCTION_WARN_LINES}-line recommendation; consider moving procedures into path-scoped rules or skills)"
        ));
    }
    if let Some(boundary) = import_boundary
        && matches!(
            source,
            AgentMemorySource::Workspace
                | AgentMemorySource::ClaudeWorkspace
                | AgentMemorySource::ClaudeUser
                | AgentMemorySource::GithubWorkspace
                | AgentMemorySource::CopilotUser
        )
    {
        for broken in broken_imports(path, fm.body_text(&text), boundary) {
            warnings.push(format!("Unresolved `@{broken}` import"));
        }
    }

    Some(AgentMemoryEntry {
        id: entry_id(source, rel),
        title,
        description,
        kind,
        source,
        also_in: Vec::new(),
        path: path.to_path_buf().into(),
        paths,
        category,
        approx_tokens: estimate_tokens(&text),
        line_count,
        byte_len,
        modified_ms,
        writable,
        valid: true,
        warnings,
        plugin_id: None,
        plugin_name: None,
    })
}

/// Detects when a `CLAUDE.md` file contains only a single `@AGENTS.md` (or `@./AGENTS.md`)
/// import and no additional instructions, returning the canonical target path so the two
/// collapse into one unified row.
pub(super) fn sole_import_target(path: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    if trimmed.lines().count() != 1 {
        return None;
    }
    let rel = trimmed.strip_prefix('@')?.trim();
    if rel.is_empty() || rel.contains(char::is_whitespace) {
        return None;
    }
    let target = path.parent()?.join(rel);
    dunce::canonicalize(target).ok()
}

/// Checks `@path` imports outside Markdown fenced code blocks and inline code spans,
/// returning relative targets with a `.md` / `.mdc` / `.txt` / `.json` extension (or explicit `./` / `../`)
/// that do not exist on disk.
fn broken_imports(file_path: &Path, body: &str, _boundary: &Path) -> Vec<String> {
    let Some(base_dir) = file_path.parent() else { return Vec::new() };
    let mut missing = Vec::new();
    let mut seen = HashSet::new();
    let mut in_fence = false;

    for raw_line in body.lines() {
        let trimmed = raw_line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        for token in outside_inline_code_tokens(raw_line) {
            let Some(after_at) = token.strip_prefix('@') else { continue };
            let candidate = after_at.trim_end_matches([',', '.', ';', ')', ']']);
            if candidate.is_empty() || candidate.contains("://") || candidate.starts_with('~') {
                continue;
            }
            let looks_like_import = candidate.starts_with("./")
                || candidate.starts_with("../")
                || candidate.ends_with(".md")
                || candidate.ends_with(".mdc")
                || candidate.ends_with(".txt");
            if !looks_like_import {
                continue;
            }
            let resolved =
                if Path::new(candidate).is_absolute() { PathBuf::from(candidate) } else { base_dir.join(candidate) };
            if !resolved.exists() && seen.insert(candidate.to_owned()) {
                missing.push(candidate.to_owned());
            }
        }
    }
    missing
}

fn outside_inline_code_tokens(line: &str) -> Vec<&str> {
    let mut non_code = Vec::new();
    for (idx, part) in line.split('`').enumerate() {
        if idx % 2 == 0 {
            non_code.extend(part.split_whitespace());
        }
    }
    non_code
}

fn estimate_tokens(text: &str) -> u32 {
    let chars = text.chars().count();
    if chars == 0 { 0 } else { (chars.div_ceil(4)) as u32 }
}

fn count_lines(text: &str) -> u32 {
    if text.is_empty() { 0 } else { text.lines().count() as u32 }
}

fn modified_millis(meta: &std::fs::Metadata) -> Option<f64> {
    let mtime = meta.modified().ok()?;
    let dur = mtime.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(dur.as_millis() as f64)
}

fn truncate(s: &str) -> String {
    match s.char_indices().nth(MAX_DESCRIPTION_CHARS) {
        Some((i, _)) => format!("{}…", s[..i].trim_end()),
        None => s.to_owned(),
    }
}

fn unquote(value: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = value.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return inner;
        }
    }
    value
}

pub(super) struct Frontmatter {
    fields: Vec<(String, String)>,
    lists: Vec<(String, Vec<String>)>,
    pub(super) body: usize,
}

impl Frontmatter {
    pub(super) fn parse(text: &str) -> Self {
        let stripped = text.strip_prefix('\u{feff}').unwrap_or(text);
        let bom_len = text.len() - stripped.len();
        let mut lines = stripped.split_inclusive('\n');
        let mut offset = bom_len;
        let mut fields: Vec<(String, String)> = Vec::new();
        let mut lists: Vec<(String, Vec<String>)> = Vec::new();
        match lines.next() {
            Some(first) if first.trim_end() == "---" => offset += first.len(),
            _ => return Self { fields, lists, body: bom_len },
        }
        for line in lines {
            offset += line.len();
            let line = line.trim_end();
            if line == "---" {
                return Self { fields, lists, body: offset };
            }
            let unindented_list_item = (line == "-" || line.starts_with("- ") || line.starts_with("-\t"))
                && fields.last().is_some_and(|(_, v)| v.is_empty());
            if line.starts_with([' ', '\t']) || unindented_list_item {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix('-')
                    && (rest.is_empty() || rest.starts_with([' ', '\t']))
                    && let Some((key, _)) = fields.last()
                {
                    let item = unquote(rest.trim());
                    if !item.is_empty() {
                        if let Some((_, existing)) = lists.iter_mut().find(|(k, _)| k == key) {
                            existing.push(item.to_owned());
                        } else {
                            lists.push((key.clone(), vec![item.to_owned()]));
                        }
                    }
                    if unindented_list_item {
                        continue;
                    }
                }
                if let Some((_, value)) = fields.last_mut() {
                    if !value.is_empty() {
                        value.push(' ');
                    }
                    value.push_str(trimmed);
                }
                continue;
            }
            if let Some((key, value)) = line.split_once(':') {
                let value = value.trim();
                let value = if matches!(value, ">" | "|" | ">-" | "|-") { "" } else { unquote(value) };
                fields.push((key.trim().to_owned(), value.to_owned()));
            }
        }
        Self { fields: Vec::new(), lists: Vec::new(), body: bom_len }
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.fields.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str())
    }

    fn list(&self, key: &str) -> Option<&[String]> {
        self.lists.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_slice())
    }

    fn body_text<'a>(&self, text: &'a str) -> &'a str {
        text.get(self.body..).unwrap_or_default()
    }

    fn description(&self, text: &str) -> String {
        let raw =
            self.get("description").map(|d| strip_ansi(d).trim().to_owned()).filter(|d| !d.is_empty()).unwrap_or_else(
                || {
                    self.body_text(text)
                        .lines()
                        .map(strip_ansi)
                        .map(|l| l.trim().trim_start_matches(['#', '-', '*']).trim().to_owned())
                        .find(|l| !l.is_empty() && !l.starts_with("<!--"))
                        .unwrap_or_default()
                },
            );
        truncate(&raw)
    }
}

fn parse_globs(meta: &Frontmatter) -> Vec<String> {
    for key in ["paths", "applyTo", "globs"] {
        if let Some(items) = meta.list(key) {
            let cleaned: Vec<String> =
                items.iter().map(|s| strip_ansi(s).trim().to_owned()).filter(|s| !s.is_empty()).collect();
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
        if let Some(raw) = meta.get(key) {
            let trimmed = strip_ansi(raw);
            let inner = trimmed.trim().strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(trimmed.trim());
            let cleaned: Vec<String> =
                inner.split(',').map(|p| unquote(p.trim()).trim().to_owned()).filter(|p| !p.is_empty()).collect();
            if !cleaned.is_empty() {
                return cleaned;
            }
        }
    }
    Vec::new()
}
