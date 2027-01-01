//! Reading the manifest and components of a plugin folder.

use super::{MANIFEST_CANDIDATES, PluginsPolicy, lookup_entry_policy, plugin_base_id, sanitize_plugin_slug};
use crate::extensions::plugins::capabilities::{COPILOT_LSP_FILES, resolve_executable_capabilities};
use crate::extensions::plugins::files::{
    DiskPluginFiles, OpaqueFiles, count_files_with_exts, estimate_skill_header_tokens, resolve_dir_within,
    resolve_file_within, sorted_dirs, sorted_files_with_exts,
};
use crate::extensions::plugins::marketplace::is_valid_env_var_name;
use crate::model::{
    AgentPlugin, AgentPluginCapabilities, AgentPluginConfigField, AgentPluginConfigFieldKind, AgentPluginFormat,
    AgentPluginSource, McpScope,
};
use ide_ai::SecretStore as EnvSecrets;
use ide_core::settings::AgentMcpServer;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// Inspects a plugin directory on disk and builds an [`AgentPlugin`] when valid.
pub fn inspect_plugin_dir(
    dir: &Path,
    source: AgentPluginSource,
    scope: McpScope,
    marketplace_hint: Option<&str>,
    allow_manifestless: bool,
) -> Option<AgentPlugin> {
    if !dir.is_dir() {
        return None;
    }
    let folder_name = dir.file_name()?.to_str()?;
    if folder_name.starts_with('.') {
        return None;
    }

    let mut formats = Vec::new();
    let mut primary_manifest: Option<PathBuf> = None;
    let mut name: Option<String> = None;
    let mut display_name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut description = String::new();
    let mut author: Option<String> = None;
    let mut homepage: Option<String> = None;
    let mut repository: Option<String> = None;
    let mut license: Option<String> = None;
    let mut default_enabled = true;
    let mut warnings = Vec::new();
    let mut config_fields: Vec<AgentPluginConfigField> = Vec::new();
    let mut seen_cfg_keys: HashSet<String> = HashSet::new();
    let mut native_harnesses: BTreeSet<String> = BTreeSet::new();
    let mut has_lsp = false;
    let mut has_canvas_or_app = false;

    for (rel, candidate_fmt) in MANIFEST_CANDIDATES {
        let candidate_path = dir.join(rel);
        if !candidate_path.is_file() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&candidate_path) else {
            warnings.push(format!("Could not read `{rel}`"));
            continue;
        };
        let Ok(val) = parse_jsonc(&raw) else {
            warnings.push(format!("Invalid JSON in `{rel}`"));
            continue;
        };
        let actual_fmt = classify_manifest_format(rel, *candidate_fmt, &val);
        if primary_manifest.is_none() {
            primary_manifest = Some(candidate_path);
        }
        if !formats.contains(&actual_fmt) {
            formats.push(actual_fmt);
        }
        record_format_harness(actual_fmt, &val, &mut native_harnesses);

        if name.is_none() {
            name = val.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        }
        if display_name.is_none() {
            display_name = val
                .get("displayName")
                .or_else(|| val.pointer("/interface/displayName"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        if version.is_none() {
            version =
                val.get("version").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        }
        if description.is_empty()
            && let Some(d) = val.get("description").and_then(Value::as_str)
        {
            description = d.trim().to_owned();
        }
        if author.is_none() {
            author = extract_author(&val);
        }
        if homepage.is_none() {
            homepage =
                val.get("homepage").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        }
        if repository.is_none() {
            repository = extract_repo_url(&val);
        }
        if license.is_none() {
            license =
                val.get("license").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        }
        if let Some(de) = val.get("defaultEnabled").and_then(Value::as_bool) {
            default_enabled = de;
        }
        if val.get("lspServers").is_some() {
            has_lsp = true;
            native_harnesses.insert("claude".into());
        }
        if val.get("extensions").is_some_and(Value::is_string) || val.pointer("/extensions/com.openai/apps").is_some() {
            has_canvas_or_app = true;
            if val.get("extensions").is_some_and(Value::is_string) {
                native_harnesses.insert("copilot".into());
            }
            if val.pointer("/extensions/com.openai/apps").is_some() {
                native_harnesses.insert("codex".into());
            }
        }
        extract_manifest_config_fields(&val, &mut config_fields, &mut seen_cfg_keys);
    }

    let marketplace = marketplace_hint.filter(|m| !m.is_empty() && *m != "_direct").map(str::to_owned);

    // Discover bundled skills + approximate token budget:
    let mut skill_names = Vec::new();
    let mut approx_tokens = 0u32;
    for skill_root in collect_plugin_skill_dirs(dir) {
        if skill_root == dir && dir.join("SKILL.md").is_file() {
            if let Ok(text) = std::fs::read_to_string(dir.join("SKILL.md")) {
                let s_name = name.clone().unwrap_or_else(|| sanitize_plugin_slug(folder_name));
                approx_tokens = approx_tokens.saturating_add(estimate_skill_header_tokens(&text));
                skill_names.push(s_name);
            }
        } else {
            for sub in sorted_dirs(&skill_root) {
                let md = sub.join("SKILL.md");
                if md.is_file() {
                    if let Some(sn) = sub.file_name().and_then(|n| n.to_str()) {
                        skill_names.push(sn.to_owned());
                    }
                    if let Ok(text) = std::fs::read_to_string(&md) {
                        approx_tokens = approx_tokens.saturating_add(estimate_skill_header_tokens(&text));
                    }
                } else {
                    // Category subfolder (`<category>/<name>/SKILL.md`)
                    for cat_sub in sorted_dirs(&sub) {
                        let cat_md = cat_sub.join("SKILL.md");
                        if cat_md.is_file() {
                            if let Some(sn) = cat_sub.file_name().and_then(|n| n.to_str()) {
                                skill_names.push(sn.to_owned());
                            }
                            if let Ok(text) = std::fs::read_to_string(&cat_md) {
                                approx_tokens = approx_tokens.saturating_add(estimate_skill_header_tokens(&text));
                            }
                        }
                    }
                }
            }
        }
    }
    skill_names.sort();
    skill_names.dedup();

    // Discover bundled MCP servers (with default config values for token & stdio command summary):
    let raw_mcp = read_plugin_mcp_servers(dir, folder_name, None, None, &config_fields, &BTreeMap::new());
    let mut mcp_names = Vec::new();
    for srv_name in raw_mcp.keys() {
        mcp_names.push(srv_name.clone());
        approx_tokens = approx_tokens.saturating_add(180);
    }
    // Executable capabilities come from the same resolution a preview uses, so an approval given
    // at install time matches what the installed folder runs.
    let executable = resolve_executable_capabilities(&DiskPluginFiles(dir), &[]);
    native_harnesses.extend(executable.hook_harnesses.iter().cloned());

    // Rules, subagents, commands, hooks, LSP, apps:
    let rule_files = collect_plugin_rule_files(dir);
    for rf in &rule_files {
        if let Ok(t) = std::fs::read_to_string(rf) {
            approx_tokens = approx_tokens.saturating_add(((t.chars().count() as u32).saturating_add(3)) / 4);
        }
    }
    let claude_subagents = count_files_with_exts(&dir.join("agents"), &["md"]);
    let copilot_subagents = count_files_with_exts(&dir.join("com.github.copilot/agents"), &["md"]);
    let subagent_count = claude_subagents + copilot_subagents;
    if claude_subagents > 0 {
        native_harnesses.insert("claude".into());
    }
    if copilot_subagents > 0 {
        native_harnesses.insert("copilot".into());
    }
    let command_count = count_files_with_exts(&dir.join("commands"), &["md", "toml", "txt"])
        + count_files_with_exts(&dir.join("com.github.copilot/commands"), &["md"]);

    let hook_rel_names = executable.hook_files.clone();

    if dir.join(".lsp.json").is_file() || dir.join("lsp.json").is_file() {
        has_lsp = true;
        native_harnesses.insert("claude".into());
    }
    if dir.join(".app.json").is_file() {
        has_canvas_or_app = true;
        native_harnesses.insert("codex".into());
    }
    if COPILOT_LSP_FILES.iter().any(|rel| dir.join(rel).is_file()) {
        has_lsp = true;
        native_harnesses.insert("copilot".into());
    }
    if !executable.extensions.is_empty() {
        has_canvas_or_app = true;
        native_harnesses.insert("copilot".into());
    }

    if formats.is_empty() {
        if !allow_manifestless
            || (skill_names.is_empty()
                && mcp_names.is_empty()
                && rule_files.is_empty()
                && hook_rel_names.is_empty()
                && executable.lsp_commands.is_empty()
                && executable.monitor_commands.is_empty()
                && executable.extensions.is_empty()
                && subagent_count == 0
                && command_count == 0)
        {
            return None;
        }
        formats.push(AgentPluginFormat::Copilot);
    }

    let capability_hash = executable.capability_hash.clone();
    let requires_consent = capability_hash.is_some();

    let resolved_name = name.unwrap_or_else(|| sanitize_plugin_slug(folder_name));
    let resolved_display = display_name.unwrap_or_else(|| resolved_name.clone());
    let readme_path: Option<ide_core::IpcPath> =
        ["README.md", "readme.md", "Readme.md"].into_iter().map(|f| dir.join(f)).find(|p| p.is_file()).map(Into::into);

    let id = plugin_base_id(&resolved_name, marketplace.as_deref());

    if description.is_empty()
        && let Some(rp) = readme_path.as_ref()
        && let Ok(rt) = std::fs::read_to_string(&rp.0)
    {
        description = first_body_summary(&rt).unwrap_or_default();
    }

    let valid = warnings.is_empty();
    Some(AgentPlugin {
        id,
        name: resolved_name,
        display_name: resolved_display,
        version,
        description,
        author,
        homepage,
        repository,
        license,
        marketplace,
        source,
        scope,
        workspace_root: None,
        also_in: Vec::new(),
        formats,
        root_path: dir.to_path_buf().into(),
        manifest_path: primary_manifest.map(Into::into),
        readme_path,
        default_enabled,
        approx_tokens,
        capabilities: AgentPluginCapabilities {
            skill_count: skill_names.len() as u32,
            skill_names,
            mcp_count: mcp_names.len() as u32,
            mcp_names,
            rule_count: rule_files.len() as u32,
            subagent_count,
            command_count,
            hook_files: hook_rel_names,
            stdio_commands: executable.stdio_commands,
            lsp_commands: executable.lsp_commands,
            monitor_commands: executable.monitor_commands,
            extensions: executable.extensions,
            has_lsp,
            has_canvas_or_app,
            native_harnesses: native_harnesses.into_iter().collect(),
            capability_hash,
            requires_consent,
        },
        config_fields,
        valid,
        warnings,
    })
}

pub(super) fn compute_capability_hash(
    stdio_commands: &[String],
    lsp_commands: &[String],
    monitor_commands: &[String],
    hooks: &[(&str, &[u8])],
    opaque: &OpaqueFiles,
) -> Option<String> {
    if stdio_commands.is_empty()
        && lsp_commands.is_empty()
        && monitor_commands.is_empty()
        && hooks.is_empty()
        && opaque.is_empty()
    {
        return None;
    }
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"openidea-agent-plugin-caps-v1\0");
    let mut sorted_cmds = stdio_commands.to_vec();
    sorted_cmds.sort();
    for cmd in sorted_cmds {
        hasher.update(b"mcp:");
        hasher.update(cmd.as_bytes());
        hasher.update(b"\0");
    }
    // Only added when present, so the hash of a plugin without language servers stays as approved before.
    let mut sorted_lsp = lsp_commands.to_vec();
    sorted_lsp.sort();
    for cmd in sorted_lsp {
        hasher.update(b"lsp:");
        hasher.update(cmd.as_bytes());
        hasher.update(b"\0");
    }
    for (rel, bytes) in hooks {
        hasher.update(b"hook:");
        hasher.update(rel.as_bytes());
        hasher.update(b":");
        hasher.update(bytes);
        hasher.update(b"\0");
    }
    for cmd in monitor_commands {
        hasher.update(b"monitor:");
        hasher.update(cmd.as_bytes());
        hasher.update(b"\0");
    }
    for (rel, digest) in opaque {
        hasher.update(b"file:");
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        if let Some(digest) = digest {
            hasher.update(digest.as_bytes());
        }
        hasher.update(b"\0");
    }
    Some(hasher.finalize().to_hex().to_string())
}

pub(super) fn classify_manifest_format(rel: &str, candidate: AgentPluginFormat, val: &Value) -> AgentPluginFormat {
    if rel == "plugin.json" {
        let is_v1 = val
            .get("$schema")
            .and_then(Value::as_str)
            .is_some_and(|s| s.contains("agent-plugins") || s.contains("agentplugins"));
        if is_v1 { AgentPluginFormat::AgentPluginsV1 } else { AgentPluginFormat::Copilot }
    } else {
        candidate
    }
}

pub(super) fn record_format_harness(fmt: AgentPluginFormat, val: &Value, harnesses: &mut BTreeSet<String>) {
    match fmt {
        AgentPluginFormat::Claude => {
            if val.get("hooks").is_some()
                || val.get("agents").is_some()
                || val.get("commands").is_some()
                || val.get("lspServers").is_some()
            {
                harnesses.insert("claude".into());
            }
        }
        AgentPluginFormat::Copilot => {
            if val.get("hooks").is_some() || val.get("extensions").is_some() || val.get("agents").is_some() {
                harnesses.insert("copilot".into());
            }
        }
        AgentPluginFormat::Codex => {
            if val.get("hooks").is_some() || val.get("apps").is_some() {
                harnesses.insert("codex".into());
            }
        }
        AgentPluginFormat::GeminiExtension => {
            harnesses.insert("gemini".into());
        }
        AgentPluginFormat::AgentPluginsV1 => {
            if val.pointer("/extensions/com.openai").is_some() {
                harnesses.insert("codex".into());
            }
            if val.pointer("/extensions/com.github.copilot").is_some() {
                harnesses.insert("copilot".into());
            }
        }
        AgentPluginFormat::OpenIdea => {}
    }
}

pub(super) fn classify_hook_harness(rel: &str, harnesses: &mut BTreeSet<String>) {
    let lower = rel.to_ascii_lowercase();
    if lower.contains("copilot") {
        harnesses.insert("copilot".into());
    } else if lower.contains("codex") {
        harnesses.insert("codex".into());
    } else {
        harnesses.insert("claude".into());
    }
}

pub(super) fn collect_plugin_skill_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    let mut push = |p: PathBuf| {
        if p.is_dir() {
            let c = dunce::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if seen.insert(c) {
                dirs.push(p);
            }
        }
    };

    for (rel, _) in MANIFEST_CANDIDATES {
        let mp = root.join(rel);
        if let Ok(raw) = std::fs::read_to_string(&mp)
            && let Ok(val) = parse_jsonc(&raw)
            && let Some(skills_val) = val.get("skills")
        {
            match skills_val {
                Value::String(s) => {
                    if let Some(d) = resolve_dir_within(root, s) {
                        push(d);
                    }
                }
                Value::Array(arr) => {
                    for item in arr.iter().filter_map(Value::as_str) {
                        if let Some(d) = resolve_dir_within(root, item) {
                            push(d);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    if root.join("skills").is_dir() {
        push(root.join("skills"));
    } else if root.join("SKILL.md").is_file() {
        push(root.to_path_buf());
    }
    dirs
}

pub(super) fn collect_plugin_rule_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push_file = |p: PathBuf| {
        if p.is_file() {
            let c = dunce::canonicalize(&p).unwrap_or_else(|_| p.clone());
            if seen.insert(c) {
                out.push(p);
            }
        }
    };

    for rel_dir in ["rules", "com.github.copilot/rules"] {
        for f in sorted_files_with_exts(&root.join(rel_dir), &["md", "mdc", "markdown"]) {
            push_file(f);
        }
    }
    let gemini_manifest = root.join("gemini-extension.json");
    if gemini_manifest.is_file() {
        let ctx_name = std::fs::read_to_string(&gemini_manifest)
            .ok()
            .and_then(|t| parse_jsonc(&t).ok())
            .and_then(|v| v.get("contextFileName").and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_else(|| "GEMINI.md".into());
        if let Some(f) = resolve_file_within(root, &ctx_name) {
            push_file(f);
        }
    }
    out
}

/// Hook files and inline hook objects a plugin manifest declares (`hooks`, or Codex's
/// `extensions.com.openai.hooks`): plugin-relative paths, and `(<manifest>#<field>, JSON)` pairs
/// that stand in for inline objects in the consent list and capability hash.
pub(super) fn manifest_hook_declarations(
    manifest_rel: &str,
    manifest: &Value,
) -> (Vec<String>, Vec<(String, Vec<u8>)>) {
    let mut paths = Vec::new();
    let mut inline = Vec::new();
    let fields = [
        ("hooks", manifest.get("hooks")),
        ("extensions.com.openai.hooks", manifest.pointer("/extensions/com.openai/hooks")),
    ];
    for (field, decl) in fields {
        let Some(decl) = decl else { continue };
        let (items, indexed): (Vec<&Value>, bool) = match decl {
            Value::Array(items) => (items.iter().collect(), true),
            other => (vec![other], false),
        };
        for (index, item) in items.into_iter().enumerate() {
            match item {
                Value::String(raw) => paths.push(raw.trim().to_owned()),
                Value::Object(_) => {
                    let label = if indexed {
                        format!("{manifest_rel}#{field}[{index}]")
                    } else {
                        format!("{manifest_rel}#{field}")
                    };
                    inline.push((label, serde_json::to_vec(item).unwrap_or_default()));
                }
                _ => {}
            }
        }
    }
    (paths, inline)
}

pub(super) fn read_plugin_mcp_servers(
    plugin_root: &Path,
    plugin_id: &str,
    home: Option<&Path>,
    workspace_root: Option<&Path>,
    config_fields: &[AgentPluginConfigField],
    resolved_cfg: &BTreeMap<String, String>,
) -> BTreeMap<String, AgentMcpServer> {
    let mut merged = BTreeMap::new();

    for default_rel in [".mcp.json", "mcp.json", ".github/mcp.json"] {
        if let Some(path) = resolve_file_within(plugin_root, default_rel) {
            merged.extend(crate::extensions::mcp::read_external_mcp_file(&path));
        }
    }

    for (rel, _) in MANIFEST_CANDIDATES {
        let Some(manifest_path) = resolve_file_within(plugin_root, rel) else { continue };
        let Ok(raw) = std::fs::read_to_string(&manifest_path) else { continue };
        let Ok(val) = parse_jsonc(&raw) else { continue };
        let Some(mcp_val) = val.get("mcpServers") else { continue };
        extract_mcp_from_manifest_value(plugin_root, mcp_val, &mut merged);
    }

    let root_s = plugin_root.to_string_lossy();
    let _ = (plugin_id, home);
    let data_dir = plugin_root.join(".plugin-data");
    let data_s = data_dir.to_string_lossy();
    let ws_s = workspace_root.map(|w| w.to_string_lossy().into_owned()).unwrap_or_default();

    let expand = |raw: &str| -> String {
        let mut out = raw
            .replace("${PLUGIN_ROOT}", &root_s)
            .replace("${CLAUDE_PLUGIN_ROOT}", &root_s)
            .replace("${COPILOT_PLUGIN_ROOT}", &root_s)
            .replace("${CURSOR_PLUGIN_ROOT}", &root_s)
            .replace("${extensionPath}", &root_s)
            .replace("${PLUGIN_DATA}", &data_s)
            .replace("${CLAUDE_PLUGIN_DATA}", &data_s)
            .replace("${COPILOT_PLUGIN_DATA}", &data_s);
        if !ws_s.is_empty() {
            out = out.replace("${CLAUDE_PROJECT_DIR}", &ws_s).replace("${WORKSPACE_FOLDER}", &ws_s);
        }
        for (k, v) in resolved_cfg {
            out = out.replace(&format!("${{user_config.{k}}}"), v);
            out = out.replace(&format!("${{{k}}}"), v);
        }
        out
    };

    for srv in merged.values_mut() {
        if let Some(cmd) = srv.command.as_mut() {
            *cmd = expand(cmd);
        }
        for arg in &mut srv.args {
            *arg = expand(arg);
        }
        if let Some(url) = srv.url.as_mut() {
            *url = expand(url);
        }
        for val in srv.env.values_mut() {
            *val = expand(val);
        }
        for val in srv.headers.values_mut() {
            *val = expand(val);
        }
        // Inject Gemini `settings[].envVar` or explicit `env_var` bindings when set:
        for field in config_fields {
            if let Some(env_name) = field.env_var.as_deref()
                && let Some(v) = resolved_cfg.get(&field.key).filter(|s| !s.is_empty())
            {
                srv.env.entry(env_name.to_owned()).or_insert_with(|| v.clone());
            }
        }
    }

    merged
}

fn extract_mcp_from_manifest_value(plugin_root: &Path, mcp_val: &Value, out: &mut BTreeMap<String, AgentMcpServer>) {
    match mcp_val {
        Value::String(rel) => {
            if let Some(p) = resolve_file_within(plugin_root, rel) {
                out.extend(crate::extensions::mcp::read_external_mcp_file(&p));
            }
        }
        Value::Array(items) => {
            for item in items {
                extract_mcp_from_manifest_value(plugin_root, item, out);
            }
        }
        Value::Object(_) => {
            let wrapper = json!({ "mcpServers": mcp_val });
            if let Ok(parsed) = crate::extensions::mcp::parse_mcp_value(&wrapper) {
                out.extend(parsed);
            }
        }
        _ => {}
    }
}

pub(super) fn resolved_config_map(
    plugin: &AgentPlugin,
    policy: &PluginsPolicy,
    _secrets: Option<&dyn EnvSecrets>,
) -> BTreeMap<String, String> {
    let trusted = policy.workspace_trusted;
    let user_pol = lookup_entry_policy(&policy.user.entries, plugin);
    let ws_pol = lookup_entry_policy(&policy.workspace.entries, plugin);
    let mut out = BTreeMap::new();
    for field in &plugin.config_fields {
        let val = if field.kind == AgentPluginConfigFieldKind::Secret {
            None
        } else {
            ws_pol
                .filter(|_| trusted)
                .and_then(|p| p.config.get(&field.key))
                .or_else(|| user_pol.and_then(|p| p.config.get(&field.key)))
                .or(field.default_value.as_ref())
                .filter(|v| !v.is_empty())
                .cloned()
        };
        if let Some(v) = val {
            out.insert(field.key.clone(), v);
        }
    }
    out
}

fn extract_manifest_config_fields(val: &Value, out: &mut Vec<AgentPluginConfigField>, seen: &mut HashSet<String>) {
    // 1. Claude Code `userConfig`: `{ "<key>": { "type": "string|number|boolean", "title", "description", "sensitive", "default" } }`
    if let Some(obj) = val.get("userConfig").and_then(Value::as_object) {
        for (key, spec) in obj {
            let Some(spec_obj) = spec.as_object() else { continue };
            if !seen.insert(key.clone()) {
                continue;
            }
            let sensitive = spec_obj.get("sensitive").and_then(Value::as_bool) == Some(true);
            let kind = if sensitive {
                AgentPluginConfigFieldKind::Secret
            } else {
                match spec_obj.get("type").and_then(Value::as_str).unwrap_or("string") {
                    "number" | "integer" => AgentPluginConfigFieldKind::Number,
                    "boolean" => AgentPluginConfigFieldKind::Boolean,
                    _ => AgentPluginConfigFieldKind::String,
                }
            };
            let title = spec_obj
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(key)
                .to_owned();
            let description =
                spec_obj.get("description").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
            let default_value = scalar_to_string(spec_obj.get("default"));
            out.push(AgentPluginConfigField {
                key: key.clone(),
                title,
                description,
                kind,
                default_value,
                required: spec_obj.get("required").and_then(Value::as_bool) == Some(true),
                env_var: Some(format!("CLAUDE_PLUGIN_OPTION_{}", key.to_ascii_uppercase().replace('-', "_"))),
                value: String::new(),
                has_secret: false,
            });
        }
    }

    // 2. Agent Plugins `variables`: JSON-Schema subset with per-variable defaults and required keys.
    if let Some(vars) = val.get("variables").and_then(Value::as_object) {
        let req_set: HashSet<&str> =
            vars.get("required").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
        let props = vars.get("properties").and_then(Value::as_object).unwrap_or(vars);
        for (key, spec) in props {
            if key == "type" || key == "required" || key == "properties" {
                continue;
            }
            let Some(spec_obj) = spec.as_object() else { continue };
            if !seen.insert(key.clone()) {
                continue;
            }
            let lower = key.to_ascii_lowercase();
            let is_secret = spec_obj.get("sensitive").and_then(Value::as_bool) == Some(true)
                || lower.contains("token")
                || lower.contains("secret")
                || lower.contains("password")
                || lower.contains("api_key")
                || lower.contains("apikey");
            let kind = if is_secret {
                AgentPluginConfigFieldKind::Secret
            } else {
                match spec_obj.get("type").and_then(Value::as_str).unwrap_or("string") {
                    "number" | "integer" => AgentPluginConfigFieldKind::Number,
                    "boolean" => AgentPluginConfigFieldKind::Boolean,
                    _ => AgentPluginConfigFieldKind::String,
                }
            };
            let title = spec_obj
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(key)
                .to_owned();
            let description =
                spec_obj.get("description").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
            out.push(AgentPluginConfigField {
                key: key.clone(),
                title,
                description,
                kind,
                default_value: scalar_to_string(spec_obj.get("default")),
                required: req_set.contains(key.as_str()),
                env_var: None,
                value: String::new(),
                has_secret: false,
            });
        }
    }

    // 3. Gemini `settings`: `[ { "name", "description", "envVar", "sensitive" } ]`
    if let Some(arr) = val.get("settings").and_then(Value::as_array) {
        for item in arr {
            let Some(obj) = item.as_object() else { continue };
            // Gemini requires `envVar`; the human-readable `name` is not a valid variable name.
            let Some(env_var) =
                obj.get("envVar").and_then(Value::as_str).map(str::trim).filter(|s| is_valid_env_var_name(s))
            else {
                continue;
            };
            if !seen.insert(env_var.to_owned()) {
                continue;
            }
            let sensitive = obj.get("sensitive").and_then(Value::as_bool) == Some(true);
            let title = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(env_var)
                .to_owned();
            let description =
                obj.get("description").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_owned();
            out.push(AgentPluginConfigField {
                key: env_var.to_owned(),
                title,
                description,
                kind: if sensitive { AgentPluginConfigFieldKind::Secret } else { AgentPluginConfigFieldKind::String },
                default_value: None,
                required: false,
                env_var: Some(env_var.to_owned()),
                value: String::new(),
                has_secret: false,
            });
        }
    }
}

fn scalar_to_string(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub(super) fn parse_jsonc(raw: &str) -> Result<Value, serde_json::Error> {
    serde_json::from_str(&ide_core::jsonc::strip(raw))
}

pub(super) fn extract_author(val: &Value) -> Option<String> {
    if let Some(s) = val.get("author").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_owned());
    }
    val.pointer("/author/name")
        .or_else(|| val.pointer("/owner/name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn extract_repo_url(val: &Value) -> Option<String> {
    if let Some(s) = val.get("repository").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        return Some(s.to_owned());
    }
    val.pointer("/repository/url").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

pub(super) fn extract_string_array(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
        .collect()
}

pub(super) fn extract_frontmatter_globs(markdown: &str) -> Vec<String> {
    let text = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let Some(after) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut in_list = false;
    for raw_line in after.lines() {
        let line = raw_line.trim_end_matches('\r');
        if matches!(line.trim(), "---" | "...") {
            break;
        }
        if in_list {
            let trimmed = line.trim();
            if let Some(item) = trimmed.strip_prefix('-').map(str::trim) {
                let clean = item.trim_matches(['"', '\'']).trim();
                if !clean.is_empty() {
                    out.push(clean.to_owned());
                }
                continue;
            } else if !trimmed.is_empty() && !line.starts_with([' ', '\t']) {
                in_list = false;
            }
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            if matches!(key.as_str(), "paths" | "applyto" | "globs") {
                let val = v.trim();
                if val.is_empty() {
                    in_list = true;
                } else {
                    let clean = val.trim_matches(['[', ']', '"', '\'']);
                    for part in clean.split(',') {
                        let p = part.trim().trim_matches(['"', '\'']).trim();
                        if !p.is_empty() {
                            out.push(p.to_owned());
                        }
                    }
                }
            }
        }
    }
    out
}

pub(super) fn first_body_summary(markdown: &str) -> Option<String> {
    let text = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let body = if let Some(after) = text.strip_prefix("---\n").or_else(|| text.strip_prefix("---\r\n")) {
        after.split_once("\n---\n").or_else(|| after.split_once("\r\n---\r\n")).map(|(_, b)| b).unwrap_or(after)
    } else {
        text
    };
    for line in body.lines() {
        let trimmed = line.trim().trim_start_matches('#').trim();
        if !trimmed.is_empty() && !trimmed.starts_with("![") && !trimmed.starts_with("```") {
            let capped: String = trimmed.chars().take(160).collect();
            return Some(capped);
        }
    }
    None
}
