//! Marketplaces: finding, browsing and parsing them.

use super::{MANIFEST_CANDIDATES, MARKETPLACE_MANIFEST_PATHS, PluginsPolicy, sanitize_plugin_slug};
use crate::extensions::plugins::discover::{claude_config_dir, read_extra_known_marketplaces};
use crate::extensions::plugins::files::resolve_local_source;
use crate::extensions::plugins::inspect::{extract_author, extract_string_array, inspect_plugin_dir, parse_jsonc};
use crate::extensions::plugins::install::{plugin_installed_anywhere, resolve_plugin_source_ref};
use crate::extensions::skill_installer::{RepoRef, SkillSourceFetcher, parse_source};
use crate::model::{
    AgentMarketplaceBrowseResult, AgentMarketplaceCandidate, AgentMarketplaceInfo, AgentPluginSource, McpScope,
};
use ide_core::{CancellationToken, IdeError, IdeResult};
use serde_json::Value;
use std::collections::{BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};

/// Discovers configured and workspace-embedded marketplaces.
pub fn discover_marketplaces(policy: &PluginsPolicy, home: Option<&Path>) -> Vec<AgentMarketplaceInfo> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |source: String, scope: McpScope, discovered: bool, name_hint: Option<String>| {
        let trimmed = source.trim().to_owned();
        if trimmed.is_empty() || !seen.insert(trimmed.clone()) {
            return;
        }
        let name = name_hint.unwrap_or_else(|| marketplace_label_from_source(&trimmed));
        out.push(AgentMarketplaceInfo { id: trimmed.clone(), name, source: trimmed, scope, discovered });
    };

    for src in &policy.user.marketplaces {
        add(src.clone(), McpScope::User, false, None);
    }
    if policy.workspace_trusted {
        for src in &policy.workspace.marketplaces {
            add(src.clone(), McpScope::Workspace, false, None);
        }
        for ws in &policy.workspace_roots {
            for rel in MARKETPLACE_MANIFEST_PATHS {
                let candidate = ws.join(rel);
                if candidate.is_file() {
                    let name = read_marketplace_name(&candidate);
                    add(candidate.to_string_lossy().into_owned(), McpScope::Workspace, true, name);
                }
            }
            for src in read_extra_known_marketplaces(ws) {
                add(src, McpScope::Workspace, true, None);
            }
        }
    }
    if let Some(home) = home {
        // Claude's `known_marketplaces.json`
        if let Ok(text) = std::fs::read_to_string(claude_config_dir(home).join("plugins/known_marketplaces.json"))
            && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&ide_core::jsonc::strip(&text))
        {
            for (name, val) in map {
                if let Some(repo) = val.pointer("/source/repo").and_then(Value::as_str) {
                    add(repo.to_owned(), McpScope::User, true, Some(name));
                } else if let Some(loc) = val.get("installLocation").and_then(Value::as_str) {
                    add(loc.to_owned(), McpScope::User, true, Some(name));
                }
            }
        }
    }
    out
}

/// Browses a marketplace or plugin repository (`owner/repo[#ref]`, GitHub URL, or local directory/manifest path).
pub fn browse_marketplace(
    fetcher: &dyn SkillSourceFetcher,
    source: &str,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
    cancel: &CancellationToken,
) -> IdeResult<AgentMarketplaceBrowseResult> {
    let trimmed = source.trim();
    if trimmed.is_empty() {
        return Err(IdeError::invalid(
            "Enter a marketplace or repository such as `github/awesome-copilot`, `owner/repo`, or a local path",
        ));
    }

    // Local filesystem directory or `marketplace.json` path:
    if let Some(local_candidate) = resolve_local_source(trimmed, user_home, workspace_root)
        && local_candidate.exists()
    {
        return browse_local_marketplace(&local_candidate, trimmed, user_home, workspace_root);
    }

    let parsed = parse_source(trimmed)?;
    let git_ref = resolve_plugin_source_ref(fetcher, &parsed, cancel)?;
    let tree = fetcher.git_tree(RepoRef { owner: &parsed.owner, repo: &parsed.repo, git_ref: &git_ref }, cancel)?;

    let target = RepoRef { owner: &parsed.owner, repo: &parsed.repo, git_ref: &git_ref };

    // 1. Check for a `marketplace.json` manifest in the repository (under `parsed.subpath` if given, or root).
    let sub_prefix = parsed.subpath.as_deref().map(|s| format!("{s}/")).unwrap_or_default();
    for mkt_rel in MARKETPLACE_MANIFEST_PATHS {
        let candidate_path = format!("{sub_prefix}{mkt_rel}");
        if let Some(entry) = tree.tree.iter().find(|e| e.kind == "blob" && e.path == candidate_path) {
            let bytes = fetcher.read_blob(target, &entry.path, &entry.sha, 2 << 20, cancel)?;
            let text = String::from_utf8(bytes).map_err(|_| IdeError::invalid("marketplace.json is not UTF-8"))?;
            let (mkt_name, candidates) = parse_marketplace_json_remote(
                &text,
                &parsed.owner,
                &parsed.repo,
                &git_ref,
                parsed.subpath.as_deref(),
                user_home,
                workspace_root,
            )?;
            if !candidates.is_empty() {
                return Ok(AgentMarketplaceBrowseResult {
                    source: trimmed.to_owned(),
                    marketplace_name: mkt_name,
                    owner: Some(parsed.owner),
                    repo: Some(parsed.repo),
                    git_ref: Some(git_ref),
                    tree_sha: Some(tree.sha),
                    candidates,
                });
            }
        }
    }

    // 2. Fallback: scan the repository tree for direct plugin manifests (`plugin.json`, `.claude-plugin/plugin.json`, etc.).
    let mut plugin_roots: BTreeSet<String> = BTreeSet::new();
    for entry in &tree.tree {
        if entry.kind != "blob" {
            continue;
        }
        if !sub_prefix.is_empty() && !entry.path.starts_with(&sub_prefix) {
            continue;
        }
        for (manifest_rel, _) in MANIFEST_CANDIDATES {
            if entry.path == *manifest_rel {
                plugin_roots.insert(String::new());
            } else if let Some(dir) = entry.path.strip_suffix(&format!("/{manifest_rel}")) {
                plugin_roots.insert(dir.to_owned());
            }
        }
    }

    let mut candidates = Vec::new();
    for root_dir in plugin_roots {
        let prefix = if root_dir.is_empty() { String::new() } else { format!("{root_dir}/") };
        let mut name = root_dir
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| sanitize_plugin_slug(&parsed.repo));
        let mut display_name = name.clone();
        let mut version = None;
        let mut description = String::new();
        let mut author = None;
        let mut keywords = Vec::new();

        for (manifest_rel, _) in MANIFEST_CANDIDATES {
            let p = format!("{prefix}{manifest_rel}");
            if let Some(entry) = tree.tree.iter().find(|e| e.kind == "blob" && e.path == p)
                && let Ok(bytes) = fetcher.read_blob(target, &entry.path, &entry.sha, 256 * 1024, cancel)
                && let Ok(val) = parse_jsonc(&String::from_utf8_lossy(&bytes))
            {
                if let Some(n) = val.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    name = sanitize_plugin_slug(n);
                    display_name = n.to_owned();
                }
                if let Some(dn) = val
                    .get("displayName")
                    .or_else(|| val.pointer("/interface/displayName"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    display_name = dn.to_owned();
                }
                version = version.or_else(|| val.get("version").and_then(Value::as_str).map(str::to_owned));
                if description.is_empty()
                    && let Some(d) = val.get("description").and_then(Value::as_str)
                {
                    description = d.trim().to_owned();
                }
                author = author.or_else(|| extract_author(&val));
                if keywords.is_empty() {
                    keywords = extract_string_array(val.get("keywords"));
                }
                break;
            }
        }

        let source_spec = if root_dir.is_empty() {
            format!("{}/{}#{git_ref}", parsed.owner, parsed.repo)
        } else {
            format!("{}/{}/{root_dir}#{git_ref}", parsed.owner, parsed.repo)
        };
        let (already_user, already_ws) = plugin_installed_anywhere(&name, None, user_home, workspace_root);
        candidates.push(AgentMarketplaceCandidate {
            name,
            display_name,
            version,
            description,
            author,
            marketplace: None,
            source_spec,
            subpath: root_dir,
            keywords,
            already_installed_user: already_user,
            already_installed_workspace: already_ws,
        });
    }

    if candidates.is_empty() {
        return Err(IdeError::not_found(format!(
            "No marketplace.json or agent plugin manifests found in {}/{} ({git_ref})",
            parsed.owner, parsed.repo
        )));
    }

    Ok(AgentMarketplaceBrowseResult {
        source: trimmed.to_owned(),
        marketplace_name: format!("{}/{}", parsed.owner, parsed.repo),
        owner: Some(parsed.owner),
        repo: Some(parsed.repo),
        git_ref: Some(git_ref),
        tree_sha: Some(tree.sha),
        candidates,
    })
}

/// Every plugin entry of the marketplace manifests below `source`, a marketplace folder or file.
pub(super) fn local_marketplace_entries(source: Option<&str>) -> IdeResult<Vec<Value>> {
    let Some(source) = source.map(Path::new) else { return Ok(Vec::new()) };
    let files = if source.is_file() {
        vec![source.to_path_buf()]
    } else {
        MARKETPLACE_MANIFEST_PATHS.iter().map(|rel| source.join(rel)).filter(|path| path.is_file()).collect()
    };
    let mut out = Vec::new();
    for file in files {
        out.extend(marketplace_entries(&std::fs::read(file)?));
    }
    Ok(out)
}

/// [`local_marketplace_entries`] of a GitHub marketplace, on the branch an agent reads it from.
pub(super) fn remote_marketplace_entries(
    fetcher: &dyn SkillSourceFetcher,
    owner: &str,
    repo: &str,
    cancel: &CancellationToken,
) -> IdeResult<Vec<Value>> {
    let branch = fetcher.default_branch(owner, repo, cancel)?;
    let target = RepoRef { owner, repo, git_ref: &branch };
    let tree = fetcher.git_tree(target, cancel)?;
    let mut out = Vec::new();
    for entry in tree.tree.iter().filter(|e| e.kind == "blob" && MARKETPLACE_MANIFEST_PATHS.contains(&e.path.as_str()))
    {
        out.extend(marketplace_entries(&fetcher.read_blob(target, &entry.path, &entry.sha, 2 << 20, cancel)?));
    }
    Ok(out)
}

pub(super) fn marketplace_entries(manifest: &[u8]) -> Vec<Value> {
    parse_jsonc(&String::from_utf8_lossy(manifest))
        .ok()
        .and_then(|manifest| manifest.get("plugins").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

fn browse_local_marketplace(
    local_path: &Path,
    raw_source: &str,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
) -> IdeResult<AgentMarketplaceBrowseResult> {
    let mkt_file = if local_path.is_file() {
        Some(local_path.to_path_buf())
    } else {
        MARKETPLACE_MANIFEST_PATHS.iter().map(|rel| local_path.join(rel)).find(|p| p.is_file())
    };

    if let Some(mf) = mkt_file {
        let text = std::fs::read_to_string(&mf)?;
        let val = parse_jsonc(&text).map_err(|e| IdeError::invalid(format!("Invalid marketplace.json: {e}")))?;
        let mkt_name = val.get("name").and_then(Value::as_str).unwrap_or("local-marketplace").to_owned();
        let root_dir = local_path.is_dir().then_some(local_path).or_else(|| mf.parent()).unwrap_or(local_path);
        let plugin_root_prefix = val
            .pointer("/metadata/pluginRoot")
            .and_then(Value::as_str)
            .map(|s| s.trim().trim_matches('/'))
            .unwrap_or_default();
        let mut candidates = Vec::new();
        if let Some(arr) = val.get("plugins").and_then(Value::as_array) {
            for item in arr {
                let Some(raw_name) = item.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let name = sanitize_plugin_slug(raw_name);
                let display_name = item
                    .get("displayName")
                    .or_else(|| item.pointer("/interface/displayName"))
                    .and_then(Value::as_str)
                    .unwrap_or(raw_name)
                    .to_owned();
                let description = item.get("description").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
                let version = item.get("version").and_then(Value::as_str).map(str::to_owned);
                let author = extract_author(item);
                let keywords = extract_string_array(item.get("keywords"));
                let (source_spec, subpath) = resolve_marketplace_entry_source(item, root_dir, plugin_root_prefix);
                if source_spec.is_empty() {
                    continue;
                }
                let (already_user, already_ws) =
                    plugin_installed_anywhere(&name, Some(&mkt_name), user_home, workspace_root);
                candidates.push(AgentMarketplaceCandidate {
                    name,
                    display_name,
                    version,
                    description,
                    author,
                    marketplace: Some(mkt_name.clone()),
                    source_spec,
                    subpath,
                    keywords,
                    already_installed_user: already_user,
                    already_installed_workspace: already_ws,
                });
            }
        }
        return Ok(AgentMarketplaceBrowseResult {
            source: raw_source.to_owned(),
            marketplace_name: mkt_name,
            owner: None,
            repo: None,
            git_ref: None,
            tree_sha: None,
            candidates,
        });
    }

    // Direct local plugin folder. The source only selects how metadata is read; the target
    // harness is chosen at install time.
    if let Some(plug) = inspect_plugin_dir(local_path, AgentPluginSource::CopilotUser, McpScope::User, None, true) {
        let (already_user, already_ws) = plugin_installed_anywhere(&plug.name, None, user_home, workspace_root);
        return Ok(AgentMarketplaceBrowseResult {
            source: raw_source.to_owned(),
            marketplace_name: plug.display_name.clone(),
            owner: None,
            repo: None,
            git_ref: None,
            tree_sha: None,
            candidates: vec![AgentMarketplaceCandidate {
                name: plug.name,
                display_name: plug.display_name,
                version: plug.version,
                description: plug.description,
                author: plug.author,
                marketplace: None,
                source_spec: local_path.to_string_lossy().into_owned(),
                subpath: String::new(),
                keywords: Vec::new(),
                already_installed_user: already_user,
                already_installed_workspace: already_ws,
            }],
        });
    }

    Err(IdeError::not_found(format!("No marketplace.json or agent plugin found at {}", local_path.display())))
}

pub(super) fn resolve_marketplace_entry_source(
    item: &Value,
    local_root: &Path,
    plugin_root_prefix: &str,
) -> (String, String) {
    if !plugin_root_prefix.is_empty()
        && !Path::new(plugin_root_prefix).components().all(|c| matches!(c, Component::Normal(_)))
    {
        return (String::new(), String::new());
    }
    let Some(src) = item.get("source") else { return (String::new(), String::new()) };
    if let Some(rel) = src.as_str() {
        let clean = rel.trim().trim_start_matches("./").trim_matches('/');
        if clean.is_empty() || !Path::new(clean).components().all(|c| matches!(c, Component::Normal(_))) {
            return (String::new(), String::new());
        }
        let joined = if plugin_root_prefix.is_empty() {
            local_root.join(clean)
        } else {
            local_root.join(plugin_root_prefix).join(clean)
        };
        return (joined.to_string_lossy().into_owned(), String::new());
    }
    if let Some(obj) = src.as_object() {
        let kind = obj.get("source").and_then(Value::as_str).unwrap_or_default();
        match kind {
            "local" => {
                if let Some(p) = obj.get("path").and_then(Value::as_str) {
                    let clean = p.trim().trim_start_matches("./").trim_matches('/');
                    if clean.is_empty() || !Path::new(clean).components().all(|c| matches!(c, Component::Normal(_))) {
                        return (String::new(), String::new());
                    }
                    let joined = if plugin_root_prefix.is_empty() {
                        local_root.join(clean)
                    } else {
                        local_root.join(plugin_root_prefix).join(clean)
                    };
                    return (joined.to_string_lossy().into_owned(), String::new());
                }
            }
            "github" => {
                if let Some(repo) = obj.get("repo").and_then(Value::as_str).and_then(safe_marketplace_repo) {
                    let r = obj.get("ref").or_else(|| obj.get("sha")).and_then(Value::as_str);
                    let Ok(r) = r.map(|r| safe_marketplace_ref(r).ok_or(())).transpose() else {
                        return (String::new(), String::new());
                    };
                    let spec = match r {
                        Some(git_r) => format!("{repo}#{git_r}"),
                        None => repo.to_owned(),
                    };
                    return (spec, String::new());
                }
            }
            "git-subdir" => {
                if let Some(repo) =
                    obj.get("repo").or_else(|| obj.get("url")).and_then(Value::as_str).and_then(safe_marketplace_repo)
                {
                    let Some(path) =
                        safe_marketplace_subpath(obj.get("path").and_then(Value::as_str).unwrap_or_default())
                    else {
                        return (String::new(), String::new());
                    };
                    let r = obj.get("ref").or_else(|| obj.get("sha")).and_then(Value::as_str);
                    let Ok(r) = r.map(|r| safe_marketplace_ref(r).ok_or(())).transpose() else {
                        return (String::new(), String::new());
                    };
                    let spec = match r {
                        Some(git_r) => format!("{repo}#{git_r}"),
                        None => repo,
                    };
                    return (spec, path.to_owned());
                }
            }
            _ => {}
        }
    }
    (String::new(), String::new())
}

/// A marketplace-supplied repository subpath: only normal `/`-separated components.
pub(super) fn safe_marketplace_subpath(raw: &str) -> Option<&str> {
    let clean = raw.trim().trim_start_matches("./").trim_matches('/');
    if clean.is_empty() || clean == "." {
        return Some("");
    }
    clean
        .split('/')
        .all(|part| {
            !matches!(part, "" | "." | "..")
                && !part.contains(['#', '@', '\\', ':'])
                && !part.chars().any(char::is_control)
        })
        .then_some(clean)
}

pub(super) fn is_valid_env_var_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// A marketplace-supplied Git ref or SHA.
fn safe_marketplace_ref(raw: &str) -> Option<&str> {
    let r = raw.trim();
    (!r.is_empty()
        && !r.starts_with(['-', '/'])
        && !r.contains("..")
        && r.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/')))
    .then_some(r)
}

/// A marketplace-supplied GitHub repository: `owner/repo` or `https://github.com/owner/repo[.git]`.
fn safe_marketplace_repo(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let bare = trimmed.strip_prefix("https://github.com/").unwrap_or(trimmed).trim_end_matches('/');
    let bare = bare.strip_suffix(".git").unwrap_or(bare);
    let mut parts = bare.split('/');
    let (Some(owner), Some(repo), None) = (parts.next(), parts.next(), parts.next()) else { return None };
    let ok = |s: &str| {
        !s.is_empty()
            && !s.starts_with('.')
            && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    (ok(owner) && ok(repo)).then(|| format!("{owner}/{repo}"))
}

pub(super) fn parse_marketplace_json_remote(
    text: &str,
    owner: &str,
    repo: &str,
    git_ref: &str,
    base_subpath: Option<&str>,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
) -> IdeResult<(String, Vec<AgentMarketplaceCandidate>)> {
    let val = parse_jsonc(text).map_err(|e| IdeError::invalid(format!("Invalid marketplace.json: {e}")))?;
    let mkt_name =
        val.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(repo).to_owned();
    let Some(plugin_root_prefix) =
        safe_marketplace_subpath(val.pointer("/metadata/pluginRoot").and_then(Value::as_str).unwrap_or_default())
    else {
        return Err(IdeError::invalid("Marketplace metadata.pluginRoot must stay inside the repository"));
    };
    let Some(arr) = val.get("plugins").and_then(Value::as_array) else {
        return Ok((mkt_name, Vec::new()));
    };

    let mut out = Vec::new();
    for item in arr {
        let Some(raw_name) = item.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let name = sanitize_plugin_slug(raw_name);
        let display_name = item
            .get("displayName")
            .or_else(|| item.pointer("/interface/displayName"))
            .and_then(Value::as_str)
            .unwrap_or(raw_name)
            .to_owned();
        let description = item.get("description").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
        let version = item.get("version").and_then(Value::as_str).map(str::to_owned);
        let author = extract_author(item);
        let keywords = extract_string_array(item.get("keywords"));

        let (source_spec, subpath) = match item.get("source") {
            Some(Value::String(rel)) => {
                let Some(clean) = safe_marketplace_subpath(rel) else { continue };
                let mut parts: Vec<&str> = Vec::new();
                if let Some(b) = base_subpath.filter(|s| !s.is_empty()) {
                    parts.push(b);
                }
                if !plugin_root_prefix.is_empty() {
                    parts.push(plugin_root_prefix);
                }
                if !clean.is_empty() && clean != "." {
                    parts.push(clean);
                }
                let joined = parts.join("/");
                let spec = if joined.is_empty() {
                    format!("{owner}/{repo}#{git_ref}")
                } else {
                    format!("{owner}/{repo}/{joined}#{git_ref}")
                };
                (spec, joined)
            }
            Some(Value::Object(obj)) => match obj.get("source").and_then(Value::as_str).unwrap_or_default() {
                "local" => {
                    let Some(clean) =
                        safe_marketplace_subpath(obj.get("path").and_then(Value::as_str).unwrap_or_default())
                    else {
                        continue;
                    };
                    let mut parts: Vec<&str> = Vec::new();
                    if let Some(b) = base_subpath.filter(|s| !s.is_empty()) {
                        parts.push(b);
                    }
                    if !plugin_root_prefix.is_empty() {
                        parts.push(plugin_root_prefix);
                    }
                    if !clean.is_empty() && clean != "." {
                        parts.push(clean);
                    }
                    let joined = parts.join("/");
                    let spec = if joined.is_empty() {
                        format!("{owner}/{repo}#{git_ref}")
                    } else {
                        format!("{owner}/{repo}/{joined}#{git_ref}")
                    };
                    (spec, joined)
                }
                "github" => {
                    let Some(ext_repo) = obj.get("repo").and_then(Value::as_str).and_then(safe_marketplace_repo) else {
                        continue;
                    };
                    let r = obj.get("ref").or_else(|| obj.get("sha")).and_then(Value::as_str);
                    let Ok(r) = r.map(|r| safe_marketplace_ref(r).ok_or(())).transpose() else { continue };
                    let spec = match r {
                        Some(gr) => format!("{ext_repo}#{gr}"),
                        None => ext_repo.to_owned(),
                    };
                    (spec, String::new())
                }
                // `url` is the plain-git variant of `git-subdir` (external repo, optional
                // `path` subdirectory, optional pinned `ref`/`sha`); same validation applies.
                "url" | "git-subdir" => {
                    let Some(ext_repo) = obj
                        .get("repo")
                        .or_else(|| obj.get("url"))
                        .and_then(Value::as_str)
                        .and_then(safe_marketplace_repo)
                    else {
                        continue;
                    };
                    let Some(sub) =
                        safe_marketplace_subpath(obj.get("path").and_then(Value::as_str).unwrap_or_default())
                    else {
                        continue;
                    };
                    let sub = sub.to_owned();
                    let r = obj.get("ref").or_else(|| obj.get("sha")).and_then(Value::as_str);
                    let Ok(r) = r.map(|r| safe_marketplace_ref(r).ok_or(())).transpose() else { continue };
                    let spec = match r {
                        Some(gr) => format!("{ext_repo}#{gr}"),
                        None => ext_repo.to_owned(),
                    };
                    (spec, sub)
                }
                _ => continue,
            },
            _ => continue,
        };

        let (already_user, already_ws) = plugin_installed_anywhere(&name, Some(&mkt_name), user_home, workspace_root);
        out.push(AgentMarketplaceCandidate {
            name,
            display_name,
            version,
            description,
            author,
            marketplace: Some(mkt_name.clone()),
            source_spec,
            subpath,
            keywords,
            already_installed_user: already_user,
            already_installed_workspace: already_ws,
        });
    }

    Ok((mkt_name, out))
}

pub(super) const INSTALL_SOURCES: [AgentPluginSource; 4] = [
    AgentPluginSource::ClaudeUser,
    AgentPluginSource::CopilotUser,
    AgentPluginSource::CodexUser,
    AgentPluginSource::GeminiUser,
];

pub(super) fn read_marketplace_name(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let val = parse_jsonc(&text).ok()?;
    val.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn marketplace_label_from_source(source: &str) -> String {
    let clean = source.split('#').next().unwrap_or(source).trim_end_matches('/').trim_end_matches(".json");
    clean.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(source).to_owned()
}

pub(super) fn local_marketplace_source(start: &Path, marketplace: &str) -> Option<PathBuf> {
    let start = dunce::canonicalize(start).ok()?;
    if start.is_file() {
        return read_marketplace_name(&start).filter(|name| name == marketplace).map(|_| start);
    }
    start.ancestors().find_map(|dir| {
        MARKETPLACE_MANIFEST_PATHS
            .iter()
            .map(|relative| dir.join(relative))
            .find(|path| path.is_file() && read_marketplace_name(path).as_deref() == Some(marketplace))
            .map(|_| dir.to_path_buf())
    })
}
