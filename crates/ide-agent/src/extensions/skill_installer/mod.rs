//! Native Agent Skill browser, previewer, static security scanner, and subtree installer (#5115).
//!
//! Accepts the same direct GitHub source forms `npx skills add` accepts (`owner/repo`,
//! `owner/repo@ref_or_skill`, `owner/repo#ref`, `owner/repo/subpath[@ref]`,
//! `https://github.com/owner/repo[/tree/<ref>[/<subpath>]]`, and pasted
//! `https://skills.sh/<owner>/<repo>[/<skill>]` links), resolves the repository tree
//! through [`ide_tools::Http`] without spawning `git` or `npx`, scans `SKILL.md` and
//! bundled files before writing to disk, and installs only the selected skill's subtree
//! into `~/.agents/skills/<name>` (User) or `<workspace>/.agents/skills/<name>` (Workspace).

mod metadata;
pub(super) mod scan;
mod source;
#[cfg(test)]
mod tests;
pub(super) mod write;

use crate::model::McpScope;
use ide_core::{CancellationToken, IdeError, IdeResult};
use scan::fetch_and_scan_bundle;
pub(super) use scan::{FetchedSubtree, fetch_and_scan_subtree, scan_local_subtree};
use serde::{Deserialize, Serialize};
use source::normalize_subpath;
pub use source::{
    GitHubHttpFetcher, GitTree, GitTreeEntry, ParsedSource, RepoRef, SkillSourceFetcher, parse_source, source_fetcher,
    use_local_source,
};
use specta::Type;
use std::path::{Path, PathBuf};
pub(super) use write::write_staged_subtree;

/// Maximum JSON response size for GitHub repository metadata (1 MiB).
const MAX_REPO_META_BYTES: u64 = 1 << 20;

/// Maximum JSON response size for recursive Git tree listing (8 MiB).
const MAX_TREE_JSON_BYTES: u64 = 8 << 20;

/// Maximum total unpacked size of one installed skill subtree (2 MiB).
pub const MAX_SKILL_SUBTREE_BYTES: u64 = 2 << 20;

/// Maximum single blob size inside a skill subtree (1 MiB).
const MAX_SINGLE_BLOB_BYTES: u64 = 1 << 20;

/// Maximum number of files inside one installed skill subtree.
const MAX_SKILL_FILES: usize = 256;

const SCRIPT_EXTENSIONS: &[&str] = &[
    "sh", "bash", "zsh", "fish", "py", "ps1", "bat", "cmd", "js", "mjs", "cjs", "ts", "mts", "cts", "rb", "pl", "exe",
    "dll", "so", "dylib", "wasm",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSkillCandidate {
    /// Target folder name (`<name>` under `.agents/skills/<name>`).
    pub folder_name: String,
    /// Repository-relative directory holding `SKILL.md` (`""` when at repository root).
    pub subpath: String,
    pub file_count: u32,
    pub total_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSkillBrowseResult {
    pub owner: String,
    pub repo: String,
    pub git_ref: String,
    pub tree_sha: String,
    pub truncated: bool,
    pub skills: Vec<RemoteSkillCandidate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSkillFile {
    /// Path relative to the skill folder (e.g. `"SKILL.md"`, `"scripts/check.sh"`).
    pub path: String,
    pub size: u64,
    pub executable: bool,
    pub symlink: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum SkillScanWarningKind {
    HiddenUnicode,
    OutOfRootSymlink,
    ExecutableScript,
    AllowedToolsShell,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SkillScanWarning {
    pub kind: SkillScanWarningKind,
    pub file: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RemoteSkillPreview {
    pub owner: String,
    pub repo: String,
    pub git_ref: String,
    pub tree_sha: String,
    pub subpath: String,
    pub skill_name: String,
    pub description: String,
    pub skill_markdown: String,
    pub files: Vec<RemoteSkillFile>,
    pub scan_warnings: Vec<SkillScanWarning>,
    pub already_installed_user: bool,
    pub already_installed_workspace: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InstallRemoteSkillRequest {
    pub owner: String,
    pub repo: String,
    pub git_ref: String,
    /// Root tree SHA returned by the preview. The install reads exactly this tree, so commits pushed
    /// to `git_ref` after the user reviewed the preview are never installed.
    pub tree_sha: String,
    pub subpath: String,
    pub scope: McpScope,
    /// Must be `true` when the static security scan produces any warnings.
    #[serde(default)]
    pub confirm_warnings: bool,
    /// Must be `true` to replace an existing folder of the same name in `scope`.
    #[serde(default)]
    pub overwrite: bool,
}

fn valid_skill_name(name: &str) -> bool {
    (1..=64).contains(&name.len()) && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Resolves `source` and lists matching `SKILL.md` directories in the repository.
pub fn browse_skills(
    fetcher: &dyn SkillSourceFetcher,
    source: &str,
    cancel: &CancellationToken,
) -> IdeResult<RemoteSkillBrowseResult> {
    let parsed = parse_source(source)?;
    let (git_ref, tree, skill_filter) = if let Some(explicit_ref) = parsed.explicit_ref {
        let tree =
            fetcher.git_tree(RepoRef { owner: &parsed.owner, repo: &parsed.repo, git_ref: &explicit_ref }, cancel)?;
        (explicit_ref, tree, parsed.skill_filter)
    } else if let Some(suffix) = parsed.ref_or_skill {
        // Try `suffix` as a Git ref first; if absent, fall back to the default branch and treat `suffix` as a skill filter.
        match fetcher.git_tree(RepoRef { owner: &parsed.owner, repo: &parsed.repo, git_ref: &suffix }, cancel) {
            Ok(tree) => (suffix, tree, parsed.skill_filter),
            Err(_) => {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                let default_branch = fetcher.default_branch(&parsed.owner, &parsed.repo, cancel)?;
                let tree = fetcher
                    .git_tree(RepoRef { owner: &parsed.owner, repo: &parsed.repo, git_ref: &default_branch }, cancel)?;
                (default_branch, tree, Some(suffix))
            }
        }
    } else {
        let default_branch = fetcher.default_branch(&parsed.owner, &parsed.repo, cancel)?;
        let tree =
            fetcher.git_tree(RepoRef { owner: &parsed.owner, repo: &parsed.repo, git_ref: &default_branch }, cancel)?;
        (default_branch, tree, parsed.skill_filter)
    };

    let mut skill_dirs: Vec<(String, String)> = Vec::new();
    for entry in &tree.tree {
        if entry.kind != "blob" {
            continue;
        }
        if entry.path == "SKILL.md" {
            let fallback = sanitize_repo_as_skill_name(&parsed.repo);
            skill_dirs.push((String::new(), fallback));
        } else if let Some(dir) = entry.path.strip_suffix("/SKILL.md")
            && let Some(folder) = dir.rsplit('/').next()
            && !folder.starts_with('.')
        {
            skill_dirs.push((dir.to_owned(), folder.to_owned()));
        }
    }

    let mut candidates = Vec::new();
    for (dir, folder_name) in skill_dirs {
        if let Some(sub) = parsed.subpath.as_deref()
            && dir != sub
            && !dir.starts_with(&format!("{sub}/"))
        {
            continue;
        }
        if let Some(filter) = skill_filter.as_deref()
            && !folder_name.eq_ignore_ascii_case(filter)
            && !dir.eq_ignore_ascii_case(filter)
        {
            continue;
        }
        let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
        let mut file_count = 0u32;
        let mut total_bytes = 0u64;
        for e in &tree.tree {
            if e.kind == "blob" && (dir.is_empty() || e.path.starts_with(&prefix)) {
                file_count = file_count.saturating_add(1);
                total_bytes = total_bytes.saturating_add(e.size.unwrap_or(0));
            }
        }
        candidates.push(RemoteSkillCandidate { folder_name, subpath: dir, file_count, total_bytes });
    }
    candidates.sort_by(|a, b| a.folder_name.cmp(&b.folder_name).then_with(|| a.subpath.cmp(&b.subpath)));

    if candidates.is_empty() {
        return Err(IdeError::not_found(format!("No SKILL.md found in {}/{} ({git_ref})", parsed.owner, parsed.repo)));
    }

    Ok(RemoteSkillBrowseResult {
        owner: parsed.owner,
        repo: parsed.repo,
        git_ref,
        tree_sha: tree.sha,
        truncated: tree.truncated,
        skills: candidates,
    })
}

fn sanitize_repo_as_skill_name(repo: &str) -> String {
    let mut out = String::new();
    for c in repo.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if (c == '-' || c == '_' || c == '.') && !out.ends_with('-') {
            out.push('-');
        }
        if out.len() >= 64 {
            break;
        }
    }
    out.trim_matches('-').to_owned()
}

/// Previews a single skill from `target` (`subpath`) and runs the static security scan.
pub fn preview_skill(
    fetcher: &dyn SkillSourceFetcher,
    target: RepoRef<'_>,
    subpath: &str,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
    cancel: &CancellationToken,
) -> IdeResult<RemoteSkillPreview> {
    let RepoRef { owner, repo, git_ref } = target;
    let bundle = fetch_and_scan_bundle(fetcher, target, subpath, None, cancel)?;
    let already_installed_user = user_home.is_some_and(|h| h.join(".agents/skills").join(&bundle.skill_name).exists());
    let already_installed_workspace =
        workspace_root.is_some_and(|w| w.join(".agents/skills").join(&bundle.skill_name).exists());
    Ok(RemoteSkillPreview {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        git_ref: git_ref.to_owned(),
        tree_sha: bundle.tree_sha,
        subpath: normalize_subpath(subpath)?.unwrap_or_default(),
        skill_name: bundle.skill_name,
        description: bundle.description,
        skill_markdown: bundle.skill_markdown,
        files: bundle.files,
        scan_warnings: bundle.scan_warnings,
        already_installed_user,
        already_installed_workspace,
    })
}

/// Downloads only the skill's subtree, enforces static scan confirmation, and installs atomically
/// into `~/.agents/skills/<name>` (`McpScope::User`) or `<workspace>/.agents/skills/<name>` (`McpScope::Workspace`).
pub fn install_skill(
    fetcher: &dyn SkillSourceFetcher,
    req: &InstallRemoteSkillRequest,
    user_home: Option<&Path>,
    workspace_root: Option<&Path>,
    cancel: &CancellationToken,
) -> IdeResult<PathBuf> {
    // Anchored at the home or project folder: nothing below it may be a symlink, store included.
    let (anchor, target_root) = match req.scope {
        McpScope::User => {
            let home = user_home.ok_or_else(|| IdeError::unavailable("Cannot locate user home directory"))?;
            (home.to_path_buf(), home.join(".agents").join("skills"))
        }
        McpScope::Workspace => {
            let ws = workspace_root
                .ok_or_else(|| IdeError::invalid("Open a trusted project to install workspace skills"))?;
            (ws.to_path_buf(), ws.join(".agents").join("skills"))
        }
    };

    let bundle = fetch_and_scan_bundle(
        fetcher,
        RepoRef { owner: &req.owner, repo: &req.repo, git_ref: &req.git_ref },
        &req.subpath,
        Some(&req.tree_sha),
        cancel,
    )?;
    if !bundle.scan_warnings.is_empty() && !req.confirm_warnings {
        return Err(IdeError::invalid(
            "Review and confirm the static security scan warnings before installing this skill",
        ));
    }

    write_staged_subtree(
        &anchor,
        &target_root,
        &bundle.skill_name,
        req.overwrite,
        "Skill",
        &bundle.regular_files,
        &bundle.in_root_symlinks,
        &[],
    )
}
