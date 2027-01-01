//! Previewing and installing a plugin pinned to a commit.

use super::{
    InstalledPluginProvenance, MANIFEST_CANDIDATES, MAX_PLUGIN_BYTES, MAX_PLUGIN_FILES, capability_approval_key,
    normalize_provider_id, sanitize_plugin_slug,
};
use crate::extensions::plugins::capabilities::{
    COPILOT_LSP_FILES, ExecutableCapabilities, resolve_executable_capabilities,
};
use crate::extensions::plugins::discover::{claude_config_dir, copilot_installs_live, source_slug};
use crate::extensions::plugins::enable::gemini_workspace_owns_rule;
use crate::extensions::plugins::files::{
    PluginFiles, ScannedPluginFiles, contained_join, is_command_rel_path, is_rule_rel_path, is_subagent_rel_path,
    resolve_local_source,
};
use crate::extensions::plugins::inspect::{
    classify_manifest_format, inspect_plugin_dir, parse_jsonc, record_format_harness,
};
use crate::extensions::plugins::json_edit::read_json_object;
use crate::extensions::plugins::marketplace::{
    INSTALL_SOURCES, local_marketplace_entries, local_marketplace_source, remote_marketplace_entries,
};
use crate::extensions::plugins::native_store::{
    json_plugin_enabled_map, native_install_dir, native_plugin_dir, read_codex_plugin_states, source_for_harness,
    store_segment, supports_harness,
};
use crate::extensions::plugins::register::{
    codex_marketplace_registration, register_codex_local_marketplace, register_native_plugin,
};
use crate::extensions::skill_installer::{
    FetchedSubtree, ParsedSource, RepoRef, SkillSourceFetcher, fetch_and_scan_subtree, parse_source,
    scan_local_subtree, write_staged_subtree,
};
use crate::model::{
    AgentPluginCapabilities, AgentPluginFormat, AgentPluginInstallTarget, AgentPluginPreview, AgentPluginSource,
    InstallAgentPluginRequest, McpScope,
};
use ide_core::{CancellationToken, IdeError, IdeResult};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Previews an agent plugin from a GitHub `owner/repo[/subpath][#ref]` spec or a local folder path,
/// computing executable capabilities (`stdio_commands`, `hook_files`, `capability_hash`) and static scan warnings.
pub fn preview_plugin(
    fetcher: &dyn SkillSourceFetcher,
    source: &str,
    subpath_override: Option<&str>,
    marketplace: Option<&str>,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
    cancel: &CancellationToken,
) -> IdeResult<AgentPluginPreview> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err(IdeError::invalid("Provide a GitHub repository (`owner/repo`) or local plugin directory"));
    }

    if let Some(local_dir) = resolve_local_source(trimmed, user_home, workspace_root)
        && local_dir.exists()
    {
        let local_canon = dunce::canonicalize(&local_dir)?;
        let target_dir = match subpath_override.filter(|s| !s.trim().is_empty()) {
            Some(sub) => contained_join(&local_canon, sub)?,
            None => local_canon.clone(),
        };
        let canon = dunce::canonicalize(&target_dir)?;
        if !canon.starts_with(&local_canon) {
            return Err(IdeError::invalid("Plugin subpath escapes its local root"));
        }
        let scanned = scan_local_subtree(&canon, MAX_PLUGIN_FILES, MAX_PLUGIN_BYTES, "plugin")?;
        let marketplace_source = marketplace
            .and_then(|name| local_marketplace_source(&local_dir, name))
            .map(|path| path.to_string_lossy().into_owned());
        let inspected = inspect_fetched_subtree(
            &scanned,
            canon.file_name().and_then(|s| s.to_str()).unwrap_or("plugin"),
            &local_marketplace_entries(marketplace_source.as_deref())?,
        )?;
        let targets = plugin_install_targets(
            &inspected.name,
            inspected.version.as_deref(),
            None,
            &inspected.formats,
            marketplace,
            marketplace_source.as_deref(),
            user_home,
            workspace_root,
        );
        return Ok(AgentPluginPreview {
            source_kind: "local".into(),
            owner: None,
            repo: None,
            git_ref: None,
            tree_sha: Some(scanned.tree_sha.clone()),
            commit_sha: None,
            subpath: String::new(),
            local_path: Some(canon.to_string_lossy().into_owned()),
            marketplace: marketplace.map(str::to_owned),
            marketplace_source,
            name: inspected.name,
            display_name: inspected.display_name,
            version: inspected.version,
            description: inspected.description,
            formats: inspected.formats,
            capabilities: inspected.capabilities,
            files: scanned.files,
            scan_warnings: scanned.scan_warnings,
            targets,
        });
    }

    let parsed = parse_source(trimmed)?;
    let git_ref = resolve_plugin_source_ref(fetcher, &parsed, cancel)?;
    let subpath =
        subpath_override.filter(|s| !s.trim().is_empty()).map(str::to_owned).or(parsed.subpath).unwrap_or_default();
    let commit_sha =
        fetcher.git_commit_sha(RepoRef { owner: &parsed.owner, repo: &parsed.repo, git_ref: &git_ref }, cancel)?;
    // Pin the commit's real root tree, not `git_tree(commit_sha)`: GitHub's
    // `/git/trees/{ref}` endpoint echoes the requested ref in `sha`, so when the
    // ref is a commit SHA the response's `sha` is the commit, not its root tree.
    // `install_plugin` compares the previewed tree against `git_commit_tree_sha`,
    // which only matches when the preview pins the commit's actual root tree SHA.
    let root_tree_sha = fetcher.git_commit_tree_sha(&parsed.owner, &parsed.repo, &commit_sha, cancel)?;
    let target = RepoRef { owner: &parsed.owner, repo: &parsed.repo, git_ref: &commit_sha };
    let scanned = fetch_and_scan_subtree(
        fetcher,
        target,
        &subpath,
        Some(&root_tree_sha),
        MAX_PLUGIN_FILES,
        MAX_PLUGIN_BYTES,
        "plugin",
        cancel,
    )?;
    let fallback_name = subpath.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(&parsed.repo);
    let entries = match marketplace {
        Some(_) => remote_marketplace_entries(fetcher, &parsed.owner, &parsed.repo, cancel)?,
        None => Vec::new(),
    };
    let inspected = inspect_fetched_subtree(&scanned, fallback_name, &entries)?;
    let targets = plugin_install_targets(
        &inspected.name,
        inspected.version.as_deref(),
        Some(&scanned.tree_sha),
        &inspected.formats,
        marketplace,
        marketplace.map(|_| trimmed),
        user_home,
        workspace_root,
    );

    Ok(AgentPluginPreview {
        source_kind: "github".into(),
        owner: Some(parsed.owner),
        repo: Some(parsed.repo),
        git_ref: Some(git_ref),
        tree_sha: Some(scanned.tree_sha),
        commit_sha: Some(commit_sha),
        subpath: scanned.normalized_subpath,
        local_path: None,
        marketplace: marketplace.map(str::to_owned),
        marketplace_source: marketplace.map(|_| trimmed.to_owned()),
        name: inspected.name,
        display_name: inspected.display_name,
        version: inspected.version,
        description: inspected.description,
        formats: inspected.formats,
        capabilities: inspected.capabilities,
        files: scanned.files,
        scan_warnings: scanned.scan_warnings,
        targets,
    })
}

/// Atomically installs a previewed agent plugin into the selected harness's native plugin directory,
/// enforcing static scan confirmation,
/// capability consent confirmation, and pinned `tree_sha` verification.
/// Returns `(installed_dir, capability_approval_key)`.
pub fn install_plugin(
    fetcher: &dyn SkillSourceFetcher,
    req: &InstallAgentPluginRequest,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
    cancel: &CancellationToken,
) -> IdeResult<(PathBuf, Option<String>)> {
    let source = source_for_harness(&req.harness)?;
    if matches!(source, AgentPluginSource::ClaudeUser | AgentPluginSource::CodexUser)
        && req.marketplace.as_deref().is_none_or(|marketplace| marketplace.trim().is_empty())
    {
        return Err(IdeError::invalid(format!(
            "`{}` plugins must be installed from a named marketplace",
            normalize_provider_id(&req.harness)
        )));
    }
    if source == AgentPluginSource::CopilotUser
        && req.scope == McpScope::Workspace
        && req.marketplace.as_deref().is_none_or(|marketplace| marketplace.trim().is_empty())
    {
        return Err(IdeError::invalid("Copilot repository settings can only enable plugins from a marketplace"));
    }

    let (scanned, fallback_name, prov) = match req.source_kind.as_str() {
        "local" => {
            let raw_local = req
                .local_path
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| IdeError::invalid("Missing local plugin folder path"))?;
            let local = resolve_local_source(raw_local.trim(), user_home, workspace_root).ok_or_else(|| {
                IdeError::invalid("Local plugin folders must be absolute, `~/…`, or `./…` relative to the project")
            })?;
            let canon = dunce::canonicalize(local)?;
            let sub = scan_local_subtree(&canon, MAX_PLUGIN_FILES, MAX_PLUGIN_BYTES, "plugin")?;
            let pinned = req
                .tree_sha
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| IdeError::invalid("Preview the plugin again before installing it"))?;
            if pinned != sub.tree_sha {
                return Err(IdeError::invalid(
                    "The local plugin folder changed after preview; preview the plugin again before installing it",
                ));
            }
            let hint = canon.file_name().and_then(|s| s.to_str()).unwrap_or("plugin").to_owned();
            let prov = InstalledPluginProvenance {
                source_kind: "local".into(),
                owner: None,
                repo: None,
                git_ref: None,
                tree_sha: None,
                commit_sha: None,
                subpath: String::new(),
                local_path: Some(canon.to_string_lossy().into_owned()),
                marketplace: req.marketplace.clone(),
                marketplace_source: req.marketplace_source.clone(),
            };
            (sub, hint, prov)
        }
        "github" => {
            let owner = req.owner.as_deref().ok_or_else(|| IdeError::invalid("Missing GitHub owner"))?;
            let repo = req.repo.as_deref().ok_or_else(|| IdeError::invalid("Missing GitHub repository"))?;
            let git_ref = req.git_ref.as_deref().ok_or_else(|| IdeError::invalid("Missing Git ref"))?;
            let tree_sha = req
                .tree_sha
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| IdeError::invalid("Preview the plugin again before installing it"))?;
            let commit_sha = req
                .commit_sha
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| IdeError::invalid("Preview the plugin again before installing it"))?;
            // `git_ref` names the previewed branch/tag; content is pinned by commit and tree SHA,
            // and the commit must actually record the pinned tree.
            let commit_tree = fetcher.git_commit_tree_sha(owner, repo, commit_sha, cancel)?;
            if !commit_tree.eq_ignore_ascii_case(tree_sha) {
                return Err(IdeError::invalid(
                    "The previewed commit does not contain the pinned plugin tree; preview the plugin again",
                ));
            }
            let sub = fetch_and_scan_subtree(
                fetcher,
                RepoRef { owner, repo, git_ref: commit_sha },
                &req.subpath,
                Some(tree_sha),
                MAX_PLUGIN_FILES,
                MAX_PLUGIN_BYTES,
                "plugin",
                cancel,
            )?;
            let hint = sub.normalized_subpath.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(repo).to_owned();
            let prov = InstalledPluginProvenance {
                source_kind: "github".into(),
                owner: Some(owner.to_owned()),
                repo: Some(repo.to_owned()),
                git_ref: Some(git_ref.to_owned()),
                tree_sha: Some(sub.tree_sha.clone()),
                commit_sha: Some(commit_sha.to_owned()),
                subpath: sub.normalized_subpath.clone(),
                local_path: None,
                marketplace: req.marketplace.clone(),
                marketplace_source: req.marketplace_source.clone(),
            };
            (sub, hint, prov)
        }
        other => return Err(IdeError::invalid(format!("Unsupported plugin source kind {other:?}"))),
    };

    if !scanned.scan_warnings.is_empty() && !req.confirm_warnings {
        return Err(IdeError::invalid(
            "Review and confirm the static security scan warnings before installing this plugin",
        ));
    }

    let entries = match (prov.marketplace.as_deref(), prov.owner.as_deref(), prov.repo.as_deref()) {
        (Some(_), Some(owner), Some(repo)) => remote_marketplace_entries(fetcher, owner, repo, cancel)?,
        (Some(_), ..) => local_marketplace_entries(prov.marketplace_source.as_deref())?,
        _ => Vec::new(),
    };
    let inspected = inspect_fetched_subtree(&scanned, &fallback_name, &entries)?;
    if let Some(reason) = plugin_install_blocker(
        source,
        &inspected.formats,
        req.marketplace.as_deref(),
        req.marketplace_source.as_deref(),
        user_home,
    ) {
        return Err(IdeError::invalid(reason));
    }
    let codex_marketplace_root = match (source, req.marketplace.as_deref()) {
        (AgentPluginSource::CodexUser, Some(marketplace)) => {
            codex_marketplace_registration(user_home, marketplace.trim(), req.marketplace_source.as_deref())
                .map_err(IdeError::invalid)?
        }
        _ => None,
    };
    if inspected.capabilities.requires_consent
        && (!req.approve_capabilities
            || req.approved_capability_hash.as_deref() != inspected.capabilities.capability_hash.as_deref())
    {
        return Err(IdeError::invalid(
            "Approve the commands this plugin runs before installing it; if they changed since the preview, preview it again",
        ));
    }

    let copilot_live =
        copilot_installs_live(source, &req.source_kind, req.marketplace.as_deref(), req.marketplace_source.as_deref());
    let home = user_home.ok_or_else(|| IdeError::unavailable("Cannot locate user home directory"))?;
    let target_container = native_plugin_dir(source, user_home, req.marketplace.as_deref())?;
    let (target_parent, folder_name) = match source {
        AgentPluginSource::ClaudeUser | AgentPluginSource::CodexUser => {
            let version = native_plugin_install_version(source, inspected.version.as_deref(), prov.tree_sha.as_deref());
            (target_container.join(store_segment(&inspected.name, "plugin")?), version)
        }
        AgentPluginSource::CopilotUser | AgentPluginSource::GeminiUser => {
            (target_container, store_segment(&inspected.name, "plugin")?)
        }
    };
    let final_dir = if copilot_live {
        PathBuf::from(prov.local_path.as_deref().unwrap_or_default())
    } else {
        // Anchored at home, so a symlinked store root (e.g. `~/.claude/plugins`) is refused too.
        let anchor = if target_parent.starts_with(home) { home.to_path_buf() } else { claude_config_dir(home) };
        std::fs::create_dir_all(&anchor)?;
        write_staged_subtree(
            &anchor,
            &target_parent,
            &folder_name,
            req.overwrite,
            "Plugin",
            &scanned.regular_files,
            &scanned.in_root_symlinks,
            &[],
        )?
    };

    // Re-inspect the installed directory on disk so `${PLUGIN_ROOT}` inside `stdio_commands`
    // produces the exact on-disk `capability_hash` that `resolve_plugins` checks!
    let installed =
        inspect_plugin_dir(&final_dir, source_for_harness(&req.harness)?, req.scope, req.marketplace.as_deref(), true);
    let Some(mut plugin) = installed else {
        if !copilot_live {
            let _ = std::fs::remove_dir_all(&final_dir);
        }
        return Err(IdeError::invalid(format!(
            "`{}` does not read the installed files as a plugin; nothing was registered",
            normalize_provider_id(&req.harness)
        )));
    };
    // The installed folder must run exactly what the preview showed and the user approved.
    if plugin.capabilities.capability_hash != inspected.folder_capability_hash {
        if !copilot_live {
            let _ = std::fs::remove_dir_all(&final_dir);
        }
        return Err(IdeError::invalid(
            "The installed plugin's executable capabilities differ from the preview; nothing was registered",
        ));
    }
    let approval_key = capability_approval_key(&plugin);
    if matches!(source, AgentPluginSource::ClaudeUser | AgentPluginSource::CodexUser) {
        plugin.version = Some(folder_name.clone());
    }
    if let (Some(root), Some(home), Some(marketplace)) =
        (&codex_marketplace_root, user_home, req.marketplace.as_deref())
    {
        register_codex_local_marketplace(home, marketplace.trim(), root)?;
    }
    register_native_plugin(&plugin, user_home, workspace_root, &prov, true)?;

    Ok((final_dir, approval_key))
}

/// Resolves a plugin source's Git ref. Explicit refs (`#ref`, `/tree/<ref>`) must exist; only the
/// ambiguous `@suffix` form falls back to the default branch, matching the skill installer.
pub(super) fn resolve_plugin_source_ref(
    fetcher: &dyn SkillSourceFetcher,
    parsed: &ParsedSource,
    cancel: &CancellationToken,
) -> IdeResult<String> {
    if let Some(explicit) = parsed.explicit_ref.as_deref() {
        return Ok(explicit.to_owned());
    }
    if let Some(candidate) = parsed.ref_or_skill.as_deref()
        && fetcher.git_tree(RepoRef { owner: &parsed.owner, repo: &parsed.repo, git_ref: candidate }, cancel).is_ok()
    {
        return Ok(candidate.to_owned());
    }
    fetcher.default_branch(&parsed.owner, &parsed.repo, cancel)
}

pub(super) fn native_plugin_install_version(
    source: AgentPluginSource,
    version: Option<&str>,
    tree_sha: Option<&str>,
) -> String {
    if let Some(version) = version.map(str::trim).filter(|version| valid_plugin_version_segment(version)) {
        return version.to_owned();
    }
    match source {
        AgentPluginSource::CodexUser => "local".to_owned(),
        AgentPluginSource::ClaudeUser => tree_sha
            .filter(|sha| sha.len() >= 12)
            .map(|sha| sha[..12].to_owned())
            .unwrap_or_else(|| "unknown".to_owned()),
        _ => unreachable!("only versioned plugin stores need a version"),
    }
}

fn valid_plugin_version_segment(version: &str) -> bool {
    !version.is_empty()
        && !matches!(version, "." | "..")
        && version.chars().all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '+'))
}

// ---------------------------------------------------------------------------
// Internal inspection & helper functions
// ---------------------------------------------------------------------------

pub(super) struct InspectedSubtreeMeta {
    name: String,
    display_name: String,
    version: Option<String>,
    description: String,
    formats: Vec<AgentPluginFormat>,
    /// Includes what the plugin's marketplace entry adds.
    pub(super) capabilities: AgentPluginCapabilities,
    /// The hash of what the plugin's folder alone runs, as [`inspect_plugin_dir`] computes it.
    folder_capability_hash: Option<String>,
}

pub(super) fn inspect_fetched_subtree(
    scanned: &FetchedSubtree,
    fallback_name: &str,
    marketplace_entries: &[Value],
) -> IdeResult<InspectedSubtreeMeta> {
    let mut formats = Vec::new();
    let mut name: Option<String> = None;
    let mut display_name: Option<String> = None;
    let mut version: Option<String> = None;
    let mut description = String::new();
    let mut native_harnesses = BTreeSet::new();

    let file_map: BTreeMap<String, &[u8]> =
        scanned.regular_files.iter().map(|(p, b, _)| (p.to_string_lossy().replace('\\', "/"), b.as_slice())).collect();
    let files = ScannedPluginFiles::new(&file_map, &scanned.in_root_symlinks);

    for (rel, fmt) in MANIFEST_CANDIDATES {
        let Some(bytes) = files.read(rel) else { continue };
        let Ok(val) = parse_jsonc(&String::from_utf8_lossy(&bytes)) else { continue };
        let actual_fmt = classify_manifest_format(rel, *fmt, &val);
        if !formats.contains(&actual_fmt) {
            formats.push(actual_fmt);
        }
        record_format_harness(actual_fmt, &val, &mut native_harnesses);
        if name.is_none() {
            name = val
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(sanitize_plugin_slug);
        }
        if display_name.is_none() {
            display_name = val
                .get("displayName")
                .or_else(|| val.pointer("/interface/displayName"))
                .or_else(|| val.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
        }
        if version.is_none() {
            version = val.get("version").and_then(Value::as_str).map(str::to_owned);
        }
        if description.is_empty()
            && let Some(d) = val.get("description").and_then(Value::as_str)
        {
            description = d.trim().to_owned();
        }
    }

    let plugin_name = name.clone().unwrap_or_else(|| sanitize_plugin_slug(fallback_name));
    let entries: Vec<&Value> = marketplace_entries
        .iter()
        .filter(|entry| {
            entry.get("name").and_then(Value::as_str).is_some_and(|name| sanitize_plugin_slug(name) == plugin_name)
        })
        .collect();
    let folder_capability_hash = resolve_executable_capabilities(&files, &[]).capability_hash;
    let executable = resolve_executable_capabilities(&files, &entries);
    native_harnesses.extend(executable.hook_harnesses.iter().cloned());

    let mut skill_names = Vec::new();
    let mut rule_count = 0u32;
    let mut subagent_count = 0u32;
    let mut command_count = 0u32;
    let mut has_lsp = false;
    let mut has_canvas_or_app = false;

    for rel in file_map.keys() {
        if rel == "SKILL.md" {
            skill_names.push(sanitize_plugin_slug(name.as_deref().unwrap_or(fallback_name)));
        } else if let Some(dir) = rel.strip_suffix("/SKILL.md")
            && let Some(folder) = dir.rsplit('/').next()
        {
            skill_names.push(folder.to_owned());
        } else if is_rule_rel_path(rel) {
            rule_count = rule_count.saturating_add(1);
        } else if is_subagent_rel_path(rel) {
            subagent_count = subagent_count.saturating_add(1);
            native_harnesses.insert(if rel.starts_with("com.github.copilot/") { "copilot" } else { "claude" }.into());
        } else if is_command_rel_path(rel) {
            command_count = command_count.saturating_add(1);
        } else if rel == ".lsp.json" || rel == "lsp.json" {
            has_lsp = true;
            native_harnesses.insert("claude".into());
        } else if COPILOT_LSP_FILES.contains(&rel.as_str()) {
            has_lsp = true;
            native_harnesses.insert("copilot".into());
        } else if rel == ".app.json" {
            has_canvas_or_app = true;
        }
    }
    skill_names.sort();
    skill_names.dedup();
    let ExecutableCapabilities {
        mcp_names,
        stdio_commands,
        lsp_commands,
        monitor_commands,
        extensions,
        hook_files,
        capability_hash,
        ..
    } = executable;
    if !extensions.is_empty() {
        has_canvas_or_app = true;
        native_harnesses.insert("copilot".into());
    }

    if formats.is_empty()
        && skill_names.is_empty()
        && mcp_names.is_empty()
        && rule_count == 0
        && hook_files.is_empty()
        && lsp_commands.is_empty()
        && monitor_commands.is_empty()
        && extensions.is_empty()
        && subagent_count == 0
        && command_count == 0
    {
        return Err(IdeError::invalid(
            "Selected directory does not contain an agent plugin manifest (`plugin.json`, `.claude-plugin/plugin.json`, etc.), skills, MCP configuration, hooks, subagents, or commands",
        ));
    }
    let requires_consent = capability_hash.is_some();

    let final_name = name.unwrap_or_else(|| sanitize_plugin_slug(fallback_name));
    let final_display = display_name.unwrap_or_else(|| final_name.clone());

    Ok(InspectedSubtreeMeta {
        name: final_name,
        display_name: final_display,
        version,
        description,
        formats,
        capabilities: AgentPluginCapabilities {
            skill_count: skill_names.len() as u32,
            skill_names,
            mcp_count: mcp_names.len() as u32,
            mcp_names: mcp_names.into_iter().collect(),
            rule_count,
            subagent_count,
            command_count,
            hook_files,
            stdio_commands,
            lsp_commands,
            monitor_commands,
            extensions,
            has_lsp,
            has_canvas_or_app,
            native_harnesses: native_harnesses.into_iter().collect(),
            capability_hash,
            requires_consent,
        },
        folder_capability_hash,
    })
}

/// Whether `source` records `name` (from `marketplace`) for the user and for `workspace_root`.
pub(super) fn plugin_installed_in(
    source: AgentPluginSource,
    name: &str,
    marketplace: Option<&str>,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
) -> (bool, bool) {
    let marketplace = marketplace.map(str::trim).filter(|m| !m.is_empty() && *m != "_direct");
    let key = marketplace.map(|m| format!("{name}@{m}"));
    match source {
        AgentPluginSource::ClaudeUser => {
            let (Some(home), Some(key)) = (user_home, key) else { return (false, false) };
            let records = read_json_object(&claude_config_dir(home).join("plugins/installed_plugins.json"))
                .ok()
                .and_then(|root| root.get("plugins").and_then(|p| p.get(&key)).and_then(Value::as_array).cloned())
                .unwrap_or_default();
            let user = records.iter().any(|r| r.get("scope").and_then(Value::as_str) == Some("user"));
            let workspace = workspace_root.is_some_and(|ws| {
                let ws = dunce::canonicalize(ws).unwrap_or_else(|_| ws.to_path_buf());
                records.iter().any(|r| {
                    r.get("scope").and_then(Value::as_str) == Some("project")
                        && r.get("projectPath")
                            .and_then(Value::as_str)
                            .is_some_and(|p| dunce::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p)) == ws)
                })
            });
            (user, workspace)
        }
        AgentPluginSource::CopilotUser => {
            let user = user_home.is_some_and(|home| {
                let records = read_json_object(&home.join(".copilot/config.json"))
                    .ok()
                    .and_then(|root| root.get("installedPlugins").and_then(Value::as_array).cloned())
                    .unwrap_or_default();
                records.iter().any(|r| {
                    r.get("name").and_then(Value::as_str) == Some(name)
                        && r.get("marketplace").and_then(Value::as_str).unwrap_or_default() == marketplace.unwrap_or("")
                }) || key
                    .as_ref()
                    .is_some_and(|k| json_plugin_enabled_map(&home.join(".copilot/settings.json")).contains_key(k))
            });
            let workspace = workspace_root.zip(key.as_ref()).is_some_and(|(ws, k)| {
                json_plugin_enabled_map(&ws.join(".github/copilot/settings.json")).contains_key(k)
            });
            (user, workspace)
        }
        AgentPluginSource::CodexUser => {
            let Some(key) = key else { return (false, false) };
            let user =
                user_home.is_some_and(|h| read_codex_plugin_states(&h.join(".codex/config.toml")).contains_key(&key));
            let workspace = workspace_root
                .is_some_and(|w| read_codex_plugin_states(&w.join(".codex/config.toml")).contains_key(&key));
            (user, workspace)
        }
        AgentPluginSource::GeminiUser => {
            let Some(home) = user_home else { return (false, false) };
            let installed = home.join(".gemini/extensions").join(name).is_dir();
            let workspace = installed
                && workspace_root.is_some_and(|ws| {
                    gemini_workspace_owns_rule(&home.join(".gemini/extensions/extension-enablement.json"), name, ws)
                });
            (installed, workspace)
        }
    }
}

/// Whether any harness records `name` from `marketplace` (marketplace browse badges).
pub(super) fn plugin_installed_anywhere(
    name: &str,
    marketplace: Option<&str>,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
) -> (bool, bool) {
    INSTALL_SOURCES.iter().fold((false, false), |(user, ws), source| {
        let (u, w) = plugin_installed_in(*source, name, marketplace, user_home, workspace_root);
        (user || u, ws || w)
    })
}

fn harness_manifest_hint(source: AgentPluginSource) -> &'static str {
    match source {
        AgentPluginSource::ClaudeUser => "Claude Code reads `.claude-plugin/plugin.json`",
        AgentPluginSource::CopilotUser => {
            "Copilot reads `plugin.json`, `.plugin/plugin.json`, `.github/plugin/plugin.json`, or `.claude-plugin/plugin.json`"
        }
        AgentPluginSource::CodexUser => {
            "Codex reads `.codex-plugin/plugin.json`, `.claude-plugin/plugin.json`, or an Agent Plugins `plugin.json`"
        }
        AgentPluginSource::GeminiUser => "Gemini CLI reads `gemini-extension.json`",
    }
}

/// Why `source` cannot install this plugin, if it cannot.
fn plugin_install_blocker(
    source: AgentPluginSource,
    formats: &[AgentPluginFormat],
    marketplace: Option<&str>,
    marketplace_source: Option<&str>,
    user_home: Option<&Path>,
) -> Option<String> {
    if !supports_harness(formats, source_slug(source)) {
        return Some(harness_manifest_hint(source).to_owned());
    }
    let marketplace = marketplace.map(str::trim).filter(|m| !m.is_empty());
    match source {
        AgentPluginSource::ClaudeUser if marketplace.is_none() => {
            Some("Claude Code installs plugins only from a named marketplace".to_owned())
        }
        AgentPluginSource::CodexUser => match marketplace {
            None => Some("Codex installs plugins only from a named marketplace".to_owned()),
            Some(m) => codex_marketplace_registration(user_home, m, marketplace_source).err(),
        },
        _ => None,
    }
}

/// Per-harness install eligibility and existing installs for a previewed plugin.
#[allow(clippy::too_many_arguments)]
fn plugin_install_targets(
    name: &str,
    version: Option<&str>,
    tree_sha: Option<&str>,
    formats: &[AgentPluginFormat],
    marketplace: Option<&str>,
    marketplace_source: Option<&str>,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
) -> Vec<AgentPluginInstallTarget> {
    INSTALL_SOURCES
        .iter()
        .map(|&source| {
            let reason = plugin_install_blocker(source, formats, marketplace, marketplace_source, user_home);
            let (installed_user, installed_workspace) =
                plugin_installed_in(source, name, marketplace, user_home, workspace_root);
            let workspace_supported =
                source != AgentPluginSource::CopilotUser || marketplace.is_some_and(|m| !m.trim().is_empty());
            let source_kind =
                if marketplace_source.is_some_and(|path| Path::new(path).is_absolute()) { "local" } else { "github" };
            let overwrite_required = !copilot_installs_live(source, source_kind, marketplace, marketplace_source)
                && native_install_dir(source, name, version, tree_sha, user_home, marketplace)
                    .is_some_and(|dir| std::fs::symlink_metadata(dir).is_ok());
            AgentPluginInstallTarget {
                harness: source_slug(source).to_owned(),
                supported: reason.is_none(),
                reason,
                workspace_supported,
                installed_user,
                installed_workspace,
                overwrite_required,
            }
        })
        .collect()
}
