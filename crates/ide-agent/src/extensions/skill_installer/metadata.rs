//! A skill's front matter and the tools it asks for.

use super::valid_skill_name;
use ide_core::{IdeError, IdeResult};

pub(super) struct ParsedSkillMetadata {
    pub(super) name: String,
    pub(super) description: String,
    pub(super) shell_tools: Vec<String>,
}

pub(super) fn parse_skill_markdown_metadata(folder_hint: &str, markdown: &str) -> IdeResult<ParsedSkillMetadata> {
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;

    let normalized = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    if let Some(after_open) = normalized.strip_prefix("---\n").or_else(|| normalized.strip_prefix("---\r\n")) {
        for raw_line in after_open.lines() {
            let trimmed_end = raw_line.trim_end_matches('\r');
            if matches!(trimmed_end.trim(), "---" | "...") {
                break;
            }
            let trimmed = trimmed_end.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('#')
                || trimmed_end.starts_with(' ')
                || trimmed_end.starts_with('\t')
            {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                let key = k.trim().to_ascii_lowercase();
                let val = unquote(v.trim());
                match key.as_str() {
                    "name" if !val.is_empty() => name = Some(val.to_owned()),
                    "description" if !val.is_empty() && !is_block_scalar_header(val) => {
                        description = Some(val.to_owned());
                    }
                    _ => {}
                }
            }
        }
    }

    let skill_name = name.unwrap_or_else(|| folder_hint.to_owned());
    if !valid_skill_name(&skill_name) {
        return Err(IdeError::invalid(format!(
            "Skill name {skill_name:?} must be 1-64 lowercase letters, digits, or hyphens"
        )));
    }
    let description = description.unwrap_or_default();
    Ok(ParsedSkillMetadata { name: skill_name, description, shell_tools: frontmatter_shell_tools(markdown) })
}

/// `|`, `>`, and their chomping/indentation variants (`>-`, `|+`, `|2-`, ...).
fn is_block_scalar_header(val: &str) -> bool {
    let mut chars = val.chars();
    matches!(chars.next(), Some('|' | '>')) && chars.all(|c| matches!(c, '+' | '-' | '1'..='9'))
}

/// Shell-capable entries granted by `allowed-tools` in the frontmatter.
///
/// This deliberately over-approximates YAML instead of parsing it: every token of the value — inline,
/// block scalar, flow or block sequence, continuation lines — is checked, and tokens a YAML loader could
/// turn into something else (aliases, escape sequences) count as grants. So does the value of a top-level
/// key that isn't written as a plain word, which may spell `allowed-tools` in another way. A false positive
/// only adds a warning; a missed grant hides one.
pub(super) fn frontmatter_shell_tools(markdown: &str) -> Vec<String> {
    let text = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let mut lines = text.split('\n').skip_while(|l| l.trim().is_empty());
    if lines.next().map(str::trim) != Some("---") {
        return Vec::new();
    }
    // An indented `---` is text of a block scalar. YAML 1.1 also breaks lines at the characters below.
    let lines: Vec<&str> = lines
        .take_while(|l| l.trim_end() != "---")
        .flat_map(|l| l.split(['\r', '\u{85}', '\u{2028}', '\u{2029}']))
        .collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    let is_content = |line: &str| !line.trim().is_empty() && !line.trim_start().starts_with('#');
    let top = lines.iter().find(|l| is_content(l)).map_or(0, |l| indent(l));
    let mut tools: Vec<String> = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let rest = match after_allowed_tools_key(line) {
            Some(rest) => rest,
            None if is_content(line) && indent(line) <= top && !is_harmless_top_level_line(line.trim_start()) => line,
            None => {
                i += 1;
                continue;
            }
        };
        let mut value = rest.to_owned();
        i += 1;
        while i < lines.len() && !is_plain_top_level_key(lines[i]) {
            value.push('\n');
            value.push_str(lines[i]);
            i += 1;
        }
        for token in value_tokens(&value) {
            let grants_shell = is_shell_tool_entry(&token) || token.starts_with('*') || token.contains('\\');
            if grants_shell && !tools.contains(&token) {
                tools.push(token);
            }
        }
    }
    tools
}

/// The text after an `allowed-tools` / `allowed_tools` / `allowedTools` key anywhere on `line`
/// (quoted keys and flow mappings included).
fn after_allowed_tools_key(line: &str) -> Option<&str> {
    let lower = line.to_ascii_lowercase();
    ["allowed-tools", "allowed_tools", "allowedtools", "allowed tools"]
        .iter()
        .filter_map(|key| lower.find(key).map(|pos| pos + key.len()))
        .min()
        .map(|end| &line[end..])
}

/// An unindented `key:` line whose key is a plain word, which ends the previous key's value.
fn is_plain_top_level_key(line: &str) -> bool {
    if !line.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_') {
        return false;
    }
    let Some((key, rest)) = line.split_once(':') else { return false };
    key.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ' '))
        && (rest.is_empty() || rest.starts_with([' ', '\t']))
}

/// A top-level line that cannot be an `allowed-tools` key: a plain or simply quoted key, or an item of a list.
fn is_harmless_top_level_line(line: &str) -> bool {
    let quoted_key = |quote: char| {
        line.strip_prefix(quote).and_then(|l| l.split_once(quote)).is_some_and(|(key, rest)| {
            !key.contains('\\')
                && rest.trim_start().strip_prefix(':').is_some_and(|v| v.is_empty() || v.starts_with(' '))
        })
    };
    is_plain_top_level_key(line)
        || line == "-"
        || line.starts_with("- ")
        || line.starts_with("-\t")
        || quoted_key('"')
        || quoted_key('\'')
}

/// Splits a YAML value into candidate tool entries, keeping `Tool(args with spaces, commas)` whole.
fn value_tokens(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0usize;
    let mut flush = |cur: &mut String| {
        let tok = cur.trim_start_matches([':', '-', '?', '&', '!', '|', '>']);
        if !tok.is_empty() && !is_block_scalar_header(tok) {
            out.push(tok.to_owned());
        }
        cur.clear();
    };
    for ch in value.chars() {
        match ch {
            '(' => {
                depth += 1;
                cur.push(ch);
            }
            ')' => {
                depth = depth.saturating_sub(1);
                cur.push(ch);
            }
            c if depth == 0 && (c.is_whitespace() || matches!(c, ',' | '[' | ']' | '{' | '}' | '"' | '\'')) => {
                flush(&mut cur)
            }
            _ => cur.push(ch),
        }
    }
    flush(&mut cur);
    out
}

fn is_shell_tool_entry(entry: &str) -> bool {
    let head = entry.split(['(', ':', '/']).next().unwrap_or(entry).trim().to_ascii_lowercase();
    matches!(
        head.as_str(),
        "*" | "bash"
            | "sh"
            | "zsh"
            | "shell"
            | "terminal"
            | "cmd"
            | "powershell"
            | "pwsh"
            | "run_command"
            | "exec"
            | "execute"
    )
}

fn unquote(value: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = value.strip_prefix(q).and_then(|v| v.strip_suffix(q)) {
            return inner;
        }
    }
    value
}
