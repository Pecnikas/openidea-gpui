//! Entering an installed plugin and its marketplace into the records of a harness.

use super::InstalledPluginProvenance;
use crate::extensions::plugins::discover::{claude_config_dir, copilot_installs_live};
use crate::extensions::plugins::enable::{native_config_guard, set_plugin_enabled_locked};
use crate::extensions::plugins::inspect::parse_jsonc;
use crate::extensions::plugins::json_edit::{
    indent_continuation_lines, insert_json_object_member, json_object_info, line_indent_at, read_json_object,
    scan_json_value, set_json_object_member, set_json_object_member_if_absent, set_json_top_level_value,
    skip_json_trivia, write_native_text,
};
use crate::extensions::plugins::marketplace::read_marketplace_name;
use crate::extensions::plugins::native_store::{native_settings_path, plugin_native_key};
use crate::model::{AgentPlugin, AgentPluginSource, McpScope};
use ide_core::{IdeError, IdeResult};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Records a Copilot install the way `copilot plugin install` does: an `installedPlugins` entry
/// in `~/.copilot/config.json` and, for marketplace plugins, the marketplace in
/// `extraKnownMarketplaces`. A workspace install stays off globally and is enabled by the
/// repository's `.github/copilot/settings.json`.
fn register_copilot_plugin(
    plugin: &AgentPlugin,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
    provenance: &InstalledPluginProvenance,
    enabled: bool,
) -> IdeResult<()> {
    let home = user_home.ok_or_else(|| IdeError::unavailable("Cannot locate user home directory"))?;
    let live = copilot_installs_live(
        plugin.source,
        &provenance.source_kind,
        provenance.marketplace.as_deref(),
        provenance.marketplace_source.as_deref(),
    );
    if !live {
        register_copilot_installed_record(home, plugin, provenance, enabled)?;
    }
    register_copilot_marketplace(plugin, user_home, workspace_root, provenance)
}

pub(super) fn register_copilot_installed_record(
    home: &Path,
    plugin: &AgentPlugin,
    provenance: &InstalledPluginProvenance,
    enabled: bool,
) -> IdeResult<()> {
    let config = home.join(".copilot/config.json");
    let installed_source = match (provenance.source_kind.as_str(), &provenance.owner, &provenance.repo) {
        ("github", Some(owner), Some(repo)) => {
            let mut source = json!({ "source": "github", "repo": format!("{owner}/{repo}") });
            if !provenance.subpath.is_empty() {
                source["path"] = json!(provenance.subpath);
            }
            source
        }
        _ => json!({ "source": "local", "path": provenance.local_path.clone().unwrap_or_default() }),
    };
    let record = json!({
        "name": plugin.name,
        "marketplace": plugin.marketplace.as_deref().filter(|m| *m != "_direct").unwrap_or_default(),
        "version": plugin.version,
        "installed_at": jiff::Timestamp::now().to_string(),
        "cache_path": plugin.root_path.0,
        "installed_source": installed_source,
        "enabled": enabled && plugin.scope == McpScope::User,
    });
    let record_text = serde_json::to_string_pretty(&record).map_err(|e| IdeError::internal(e.to_string()))?;
    let mut text = match std::fs::read_to_string(&config) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}\n".to_owned(),
        Err(e) => return Err(e.into()),
    };
    let invalid = |e: String| IdeError::invalid(format!("Invalid {}: {e}", config.display()));
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    match installed_plugin_items(&text).map_err(invalid)? {
        None => {
            let root = json_object_info(&text, 0).map_err(invalid)?;
            let array = format!("[\n  {}\n]", indent_continuation_lines(&record_text, "  ", "\n"));
            insert_json_object_member(&mut text, &root, "installedPlugins", &array);
        }
        Some(items) => {
            // Replace this plugin's record in place (dropping duplicates), or append it; every
            // other record and comment in the array stays as it is.
            let matching: Vec<(usize, usize)> = items
                .iter()
                .copied()
                .filter(|(start, end)| {
                    parse_jsonc(&text[*start..*end]).is_ok_and(|r| copilot_record_matches(&r, plugin))
                })
                .collect();
            if let Some(&(first_start, first_end)) = matching.first() {
                // Extra matches come after the first, so each has a previous element whose end
                // starts the `,` separator to remove with it.
                for &(start, end) in matching.iter().skip(1).rev() {
                    let previous_end = items.iter().map(|(_, e)| *e).filter(|e| *e <= start).max().unwrap_or(start);
                    text.replace_range(previous_end..end, "");
                }
                let indent = line_indent_at(&text, first_start);
                text.replace_range(first_start..first_end, &indent_continuation_lines(&record_text, &indent, newline));
            } else if let Some(&(last_start, last_end)) = items.last() {
                let indent = line_indent_at(&text, last_start);
                let value = indent_continuation_lines(&record_text, &indent, newline);
                text.insert_str(last_end, &format!(",{newline}{indent}{value}"));
            } else {
                let root = json_object_info(&text, 0).map_err(invalid)?;
                let member =
                    root.member("installedPlugins").ok_or_else(|| invalid("missing installedPlugins".into()))?;
                let (close, _) = json_array_items(&text, member.start).map_err(invalid)?;
                let close_indent = line_indent_at(&text, member.start);
                let indent = format!("{close_indent}  ");
                let value = indent_continuation_lines(&record_text, &indent, newline);
                text.insert_str(close, &format!("{newline}{indent}{value}{newline}{close_indent}"));
            }
        }
    }
    parse_jsonc(&text).map_err(|e| invalid(format!("after update: {e}")))?;
    write_native_text(&config, &text)
}

fn register_copilot_marketplace(
    plugin: &AgentPlugin,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
    provenance: &InstalledPluginProvenance,
) -> IdeResult<()> {
    if let Some(marketplace) = provenance.marketplace.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        let source = match (provenance.source_kind.as_str(), &provenance.owner, &provenance.repo) {
            ("github", Some(owner), Some(repo)) => json!({ "source": "github", "repo": format!("{owner}/{repo}") }),
            _ => {
                let path = provenance
                    .marketplace_source
                    .as_deref()
                    .map(PathBuf::from)
                    .map(|source| marketplace_root_dir(&source))
                    .ok_or_else(|| {
                        IdeError::invalid(format!(
                            "Cannot register Copilot marketplace `{marketplace}` without its source"
                        ))
                    })?;
                json!({ "source": "directory", "path": path.to_string_lossy() })
            }
        };
        let settings = native_settings_path(plugin.source, plugin.scope, user_home, workspace_root)?;
        set_json_object_member_if_absent(
            &settings,
            "extraKnownMarketplaces",
            marketplace,
            &json!({ "source": source }),
        )?;
    }
    Ok(())
}

/// The directory a marketplace manifest belongs to (`<root>/.claude-plugin/marketplace.json` → `<root>`).
fn marketplace_root_dir(source: &Path) -> PathBuf {
    if !source.is_file() {
        return source.to_path_buf();
    }
    let parent = source.parent().unwrap_or(source);
    for suffix in [".agents/plugins", ".github/plugin", ".claude-plugin", ".plugin"] {
        if parent.ends_with(suffix) {
            let depth = Path::new(suffix).components().count();
            return parent.ancestors().nth(depth).unwrap_or(parent).to_path_buf();
        }
    }
    parent.to_path_buf()
}

/// `name@marketplace`, the key Copilot uses for marketplace plugins in `enabledPlugins`.
pub(super) fn copilot_marketplace_key(plugin: &AgentPlugin) -> Option<String> {
    plugin
        .marketplace
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty() && *m != "_direct")
        .map(|m| format!("{}@{m}", plugin.name))
}

/// Whether a Copilot `installedPlugins` record is exactly this plugin: same cache path, or the same
/// name and marketplace (`""` for direct installs).
fn copilot_record_matches(record: &Value, plugin: &AgentPlugin) -> bool {
    if let Some(cache_path) = record.get("cache_path").and_then(Value::as_str) {
        let canon = dunce::canonicalize(cache_path).unwrap_or_else(|_| PathBuf::from(cache_path));
        if canon == plugin.root_path.0 {
            return true;
        }
    }
    let marketplace = plugin.marketplace.as_deref().filter(|m| *m != "_direct").unwrap_or_default();
    record.get("name").and_then(Value::as_str) == Some(plugin.name.as_str())
        && record.get("marketplace").and_then(Value::as_str).unwrap_or_default() == marketplace
}

pub(super) fn set_copilot_installed_enabled(
    config_path: &Path,
    plugin: &AgentPlugin,
    enabled: bool,
) -> IdeResult<bool> {
    let Ok(mut text) = std::fs::read_to_string(config_path) else { return Ok(false) };
    let invalid = |e: String| IdeError::invalid(format!("Invalid {}: {e}", config_path.display()));
    let Some(items) = installed_plugin_items(&text).map_err(invalid)? else { return Ok(false) };
    let mut updated = false;
    // Edit each matching record's `enabled` in place, last first so earlier offsets stay valid.
    for (start, end) in items.into_iter().rev() {
        let Ok(record) = parse_jsonc(&text[start..end]) else { continue };
        if !copilot_record_matches(&record, plugin) {
            continue;
        }
        let object = json_object_info(&text, start).map_err(invalid)?;
        let value = if enabled { "true" } else { "false" };
        match object.member("enabled") {
            Some(member) => text.replace_range(member.start..member.end, value),
            None => insert_json_object_member(&mut text, &object, "enabled", value),
        }
        updated = true;
    }
    if updated {
        parse_jsonc(&text).map_err(|e| invalid(format!("after update: {e}")))?;
        write_native_text(config_path, &text)?;
    }
    Ok(updated)
}

/// Spans of the `installedPlugins` array's elements, or `None` when the file has no such array.
fn installed_plugin_items(text: &str) -> Result<Option<Vec<(usize, usize)>>, String> {
    let root = json_object_info(text, 0)?;
    let Some(member) = root.member("installedPlugins") else { return Ok(None) };
    json_array_items(text, member.start).map(|(_, items)| Some(items))
}

/// The closing bracket and element spans of the JSON array starting at `from`.
fn json_array_items(text: &str, from: usize) -> Result<(usize, Vec<(usize, usize)>), String> {
    let open = skip_json_trivia(text, from);
    if text.as_bytes().get(open) != Some(&b'[') {
        return Err("expected a JSON array".to_owned());
    }
    let bytes = text.as_bytes();
    let mut i = skip_json_trivia(text, open + 1);
    let mut items = Vec::new();
    loop {
        match bytes.get(i) {
            Some(b']') => return Ok((i, items)),
            Some(b',') => i = skip_json_trivia(text, i + 1),
            Some(_) => {
                let end = scan_json_value(text, i)?;
                items.push((i, end));
                i = skip_json_trivia(text, end);
                if !matches!(bytes.get(i), Some(b',') | Some(b']')) {
                    return Err(format!("expected `,` or `]` after array element at byte {i}"));
                }
            }
            None => return Err("unterminated JSON array".to_owned()),
        }
    }
}

pub(super) fn register_native_plugin(
    plugin: &AgentPlugin,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
    provenance: &InstalledPluginProvenance,
    enabled: bool,
) -> IdeResult<()> {
    let _guard = native_config_guard();
    if plugin.source == AgentPluginSource::ClaudeUser {
        let home = user_home.ok_or_else(|| IdeError::unavailable("Cannot locate user home directory"))?;
        let path = claude_config_dir(home).join("plugins/installed_plugins.json");
        let mut root = read_json_object(&path)?;
        root.insert("version".to_owned(), json!(2));
        let plugins = root
            .entry("plugins")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .ok_or_else(|| IdeError::invalid(format!("{}.plugins is not an object", path.display())))?;
        let key = plugin_native_key(plugin);
        let scope = if plugin.scope == McpScope::Workspace { "project" } else { "user" };
        let installs = plugins.entry(key).or_insert_with(|| json!([]));
        let installs = installs
            .as_array_mut()
            .ok_or_else(|| IdeError::invalid(format!("{}.plugins entry is not an array", path.display())))?;
        let project_path = if plugin.scope == McpScope::Workspace {
            let workspace =
                workspace_root.ok_or_else(|| IdeError::invalid("Open a project to install workspace agent plugins"))?;
            Some(dunce::canonicalize(workspace).unwrap_or_else(|_| workspace.to_path_buf()))
        } else {
            None
        };
        installs.retain(|entry| {
            entry.get("scope").and_then(Value::as_str) != Some(scope)
                || project_path.as_ref().is_some_and(|path| {
                    entry.get("projectPath").and_then(Value::as_str) != Some(path.to_string_lossy().as_ref())
                })
        });
        let timestamp = jiff::Timestamp::now().to_string();
        let mut record = json!({
            "installPath": plugin.root_path.0,
            "version": plugin.version,
            "scope": scope,
            "installedAt": timestamp,
            "lastUpdated": timestamp,
        });
        if let Some(commit_sha) = &provenance.commit_sha {
            record["gitCommitSha"] = json!(commit_sha);
        }
        if let Some(project_path) = project_path {
            record["projectPath"] = json!(project_path);
        }
        installs.push(record);
        let plugins = root.get("plugins").cloned().unwrap_or_else(|| json!({}));
        set_json_top_level_value(&path, "version", &json!(2))?;
        set_json_top_level_value(&path, "plugins", &plugins)?;
        if let Some(marketplace) = provenance.marketplace.as_deref() {
            let marketplace_source = match (
                provenance.source_kind.as_str(),
                provenance.marketplace_source.as_deref(),
                provenance.owner.as_deref(),
                provenance.repo.as_deref(),
            ) {
                ("github", _, Some(owner), Some(repo)) => Some(json!({
                    "source": "github",
                    "repo": format!("{owner}/{repo}")
                })),
                ("local", Some(source), _, _) => {
                    let source = PathBuf::from(source);
                    let source_kind = if source.is_file() { "file" } else { "directory" };
                    Some(json!({
                        "source": source_kind,
                        "path": source.to_string_lossy()
                    }))
                }
                _ => None,
            };
            let Some(marketplace_source) = marketplace_source else {
                return Err(IdeError::invalid(format!(
                    "Cannot register Claude marketplace `{marketplace}` without its source"
                )));
            };
            let settings = native_settings_path(plugin.source, plugin.scope, user_home, workspace_root)?;
            set_json_object_member(
                &settings,
                "extraKnownMarketplaces",
                marketplace,
                &json!({ "source": marketplace_source }),
            )?;
        }
    } else if plugin.source == AgentPluginSource::CopilotUser {
        register_copilot_plugin(plugin, user_home, workspace_root, provenance, enabled)?;
    }
    set_plugin_enabled_locked(plugin, enabled, user_home, workspace_root)
}

fn read_codex_marketplaces(config: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(config)
        .ok()
        .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
        .and_then(|doc| {
            doc.get("marketplaces")
                .and_then(|m| m.as_table_like())
                .map(|t| t.iter().map(|(k, _)| k.to_owned()).collect())
        })
        .unwrap_or_default()
}

/// A local Codex marketplace root (`.agents/plugins/marketplace.json` or
/// `.claude-plugin/marketplace.json`, the manifests `codex plugin marketplace add` accepts) and its manifest.
fn codex_local_marketplace_root(source: &Path) -> Option<(PathBuf, PathBuf)> {
    let root = if source.is_file() {
        let parent = source.parent()?;
        if parent.ends_with(".agents/plugins") {
            parent.parent()?.parent()?.to_path_buf()
        } else if parent.ends_with(".claude-plugin") {
            parent.parent()?.to_path_buf()
        } else {
            return None;
        }
    } else {
        source.to_path_buf()
    };
    [".agents/plugins/marketplace.json", ".claude-plugin/marketplace.json"]
        .iter()
        .map(|rel| root.join(rel))
        .find(|manifest| manifest.is_file())
        .map(|manifest| (root, manifest))
}

/// How Codex finds `marketplace`: already in `~/.codex/config.toml` (`Ok(None)`), or a local
/// marketplace root to register the way `codex plugin marketplace add <path>` does (`Ok(Some(root))`).
pub(super) fn codex_marketplace_registration(
    user_home: Option<&Path>,
    marketplace: &str,
    marketplace_source: Option<&str>,
) -> Result<Option<PathBuf>, String> {
    let home = user_home.ok_or_else(|| "Cannot locate user home directory".to_owned())?;
    if read_codex_marketplaces(&home.join(".codex/config.toml")).contains(marketplace) {
        return Ok(None);
    }
    let local = marketplace_source
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .and_then(|path| codex_local_marketplace_root(&path));
    match local {
        Some((root, manifest)) if read_marketplace_name(&manifest).as_deref() == Some(marketplace) => Ok(Some(root)),
        _ => Err(format!(
            "Codex installs only from marketplaces it knows; add `{marketplace}` with `codex plugin marketplace add` first"
        )),
    }
}

/// Registers a local marketplace in `~/.codex/config.toml` exactly as `codex plugin marketplace add <path>` does.
pub(super) fn register_codex_local_marketplace(home: &Path, marketplace: &str, root: &Path) -> IdeResult<()> {
    let path = home.join(".codex/config.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| IdeError::invalid(format!("Invalid {}: {e}", path.display())))?;
    let leading = take_comment_only_trivia(&mut document);
    let marketplaces = document
        .entry("marketplaces")
        .or_insert_with(|| {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            toml_edit::Item::Table(table)
        })
        .as_table_mut()
        .ok_or_else(|| IdeError::invalid(format!("{} [marketplaces] is not a table", path.display())))?;
    if marketplaces.contains_key(marketplace) {
        return Ok(());
    }
    let mut entry = toml_edit::Table::new();
    entry["source_type"] = toml_edit::value("local");
    entry["source"] = toml_edit::value(root.to_string_lossy().as_ref());
    marketplaces.insert(marketplace, toml_edit::Item::Table(entry));
    write_native_text(&path, &format!("{leading}{document}"))
}

/// A TOML file holding only comments parses them as trailing trivia, which `toml_edit` would
/// print after newly added tables; take it so it can stay at the top.
pub(super) fn take_comment_only_trivia(document: &mut toml_edit::DocumentMut) -> String {
    if !document.as_table().is_empty() {
        return String::new();
    }
    let trailing = document.trailing().as_str().unwrap_or_default().to_owned();
    document.set_trailing("");
    trailing
}
