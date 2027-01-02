//! Where skills come from: GitHub, or a local folder.

use super::{MAX_REPO_META_BYTES, MAX_TREE_JSON_BYTES, valid_skill_name};
use crate::extensions::skill_installer::scan::validate_rel_skill_file;
use base64::Engine as _;
use ide_core::error::{ErrorData, ErrorKind};
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_tools::Http;
use serde::Deserialize;
use std::path::PathBuf;

const GITHUB_API: &str = "https://api.github.com";

/// Parsed user source input (`owner/repo[/subpath][@ref]`, GitHub URL, or `skills.sh` URL).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedSource {
    pub owner: String,
    pub repo: String,
    /// Explicit `#ref`, `/tree/<ref>`, or `subpath@ref`.
    pub explicit_ref: Option<String>,
    /// `@suffix` on bare `owner/repo@suffix`, which may be either a Git ref or a skill name.
    pub ref_or_skill: Option<String>,
    /// Explicit repository subpath filter (normalized forward-slash relative path, no `SKILL.md` leaf).
    pub subpath: Option<String>,
    /// Explicit skill folder name filter (e.g. from `https://skills.sh/owner/repo/skill`).
    pub skill_filter: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GitTree {
    pub sha: String,
    #[serde(default)]
    pub truncated: bool,
    pub tree: Vec<GitTreeEntry>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GitTreeEntry {
    pub path: String,
    pub mode: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub sha: String,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Clone, Copy, Debug)]
pub struct RepoRef<'a> {
    pub owner: &'a str,
    pub repo: &'a str,
    pub git_ref: &'a str,
}

pub trait SkillSourceFetcher: Send + Sync {
    fn default_branch(&self, owner: &str, repo: &str, cancel: &CancellationToken) -> IdeResult<String>;
    fn git_commit_sha(&self, target: RepoRef<'_>, cancel: &CancellationToken) -> IdeResult<String>;
    /// The root tree SHA recorded in commit `commit_sha`.
    fn git_commit_tree_sha(
        &self,
        owner: &str,
        repo: &str,
        commit_sha: &str,
        cancel: &CancellationToken,
    ) -> IdeResult<String>;
    fn git_tree(&self, target: RepoRef<'_>, cancel: &CancellationToken) -> IdeResult<GitTree>;
    fn read_blob(
        &self,
        target: RepoRef<'_>,
        repo_path: &str,
        blob_sha: &str,
        max_bytes: u64,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<u8>>;
}

pub struct GitHubHttpFetcher {
    json_http: Http,
    unauth_json_http: Http,
    raw_http: Http,
}

impl GitHubHttpFetcher {
    pub fn new(search_path: &std::ffi::OsStr) -> IdeResult<Self> {
        let json_http = Http::new(search_path)?.https_only().accept("application/vnd.github+json");
        let unauth_json_http =
            Http::new(search_path)?.https_only().without_github_auth().accept("application/vnd.github+json");
        let raw_http = Http::new(search_path)?.https_only().without_github_auth();
        Ok(Self { json_http, unauth_json_http, raw_http })
    }

    /// Retries unauthenticated when an expired ambient `GITHUB_TOKEN` / `gh` login returns HTTP 401 on a public repo.
    fn get_github_json(&self, url: &str, max_bytes: u64, cancel: &CancellationToken) -> IdeResult<String> {
        match self.json_http.get_text_limited(url, Some(max_bytes), cancel) {
            Ok(body) => Ok(body),
            Err(err) if !cancel.is_cancelled() && err.data == Some(ErrorData::HttpStatus { status: 401 }) => {
                self.unauth_json_http.get_text_limited(url, Some(max_bytes), cancel)
            }
            Err(err) => Err(err),
        }
    }
}

/// A folder served in place of GitHub: `owner/repo` is `<root>/<owner>/<repo>`.
static LOCAL_SOURCE: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Serves every `owner/repo` from `<root>/<owner>/<repo>` instead of GitHub, for tests that install
/// from a local folder; `None` goes back to GitHub.
pub fn use_local_source(root: Option<PathBuf>) {
    *LOCAL_SOURCE.lock().unwrap_or_else(|e| e.into_inner()) = root;
}

/// The fetcher skill and plugin installs read from: GitHub, or the folder [`use_local_source`] set.
pub fn source_fetcher(search_path: &std::ffi::OsStr) -> IdeResult<Box<dyn SkillSourceFetcher>> {
    match LOCAL_SOURCE.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        Some(root) => Ok(Box::new(LocalDirFetcher { root })),
        None => Ok(Box::new(GitHubHttpFetcher::new(search_path)?)),
    }
}

impl SkillSourceFetcher for Box<dyn SkillSourceFetcher> {
    fn default_branch(&self, owner: &str, repo: &str, cancel: &CancellationToken) -> IdeResult<String> {
        (**self).default_branch(owner, repo, cancel)
    }

    fn git_commit_sha(&self, target: RepoRef<'_>, cancel: &CancellationToken) -> IdeResult<String> {
        (**self).git_commit_sha(target, cancel)
    }

    fn git_commit_tree_sha(
        &self,
        owner: &str,
        repo: &str,
        commit: &str,
        cancel: &CancellationToken,
    ) -> IdeResult<String> {
        (**self).git_commit_tree_sha(owner, repo, commit, cancel)
    }

    fn git_tree(&self, target: RepoRef<'_>, cancel: &CancellationToken) -> IdeResult<GitTree> {
        (**self).git_tree(target, cancel)
    }

    fn read_blob(
        &self,
        target: RepoRef<'_>,
        repo_path: &str,
        blob_sha: &str,
        max_bytes: u64,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<u8>> {
        (**self).read_blob(target, repo_path, blob_sha, max_bytes, cancel)
    }
}

/// Every ref of a repository is its folder as it is now; ids are git blob ids of the files.
pub(super) struct LocalDirFetcher {
    pub(super) root: PathBuf,
}

impl LocalDirFetcher {
    fn dir(&self, owner: &str, repo: &str) -> IdeResult<PathBuf> {
        validate_repo_coord(owner, "owner")?;
        validate_repo_coord(repo, "repository")?;
        let dir = self.root.join(owner).join(repo);
        if dir.is_dir() { Ok(dir) } else { Err(IdeError::not_found(format!("{owner}/{repo} was not found"))) }
    }

    fn tree(&self, owner: &str, repo: &str) -> IdeResult<GitTree> {
        let dir = self.dir(owner, repo)?;
        let mut entries = Vec::new();
        let mut pending = vec![dir.clone()];
        while let Some(at) = pending.pop() {
            for item in std::fs::read_dir(&at).map_err(|e| IdeError::internal(e.to_string()))? {
                let path = item.map_err(|e| IdeError::internal(e.to_string()))?.path();
                if path.file_name().is_some_and(|n| n == ".git") {
                    continue;
                }
                if path.is_dir() {
                    pending.push(path);
                    continue;
                }
                let bytes = std::fs::read(&path).map_err(|e| IdeError::internal(e.to_string()))?;
                #[cfg(unix)]
                let executable = std::os::unix::fs::PermissionsExt::mode(
                    &std::fs::metadata(&path).map_err(|e| IdeError::internal(e.to_string()))?.permissions(),
                ) & 0o111
                    != 0;
                #[cfg(not(unix))]
                let executable = false;
                let rel = path.strip_prefix(&dir).unwrap_or(&path).to_string_lossy().replace('\\', "/");
                entries.push(GitTreeEntry {
                    path: rel,
                    mode: if executable { "100755" } else { "100644" }.into(),
                    kind: "blob".into(),
                    sha: git_blob_id(&bytes),
                    size: Some(bytes.len() as u64),
                });
            }
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let listing: String = entries.iter().map(|e| format!("{} {} {}\n", e.mode, e.sha, e.path)).collect();
        Ok(GitTree { sha: git_blob_id(listing.as_bytes()), truncated: false, tree: entries })
    }
}

impl SkillSourceFetcher for LocalDirFetcher {
    fn default_branch(&self, owner: &str, repo: &str, _cancel: &CancellationToken) -> IdeResult<String> {
        self.dir(owner, repo).map(|_| "main".to_owned())
    }

    fn git_commit_sha(&self, target: RepoRef<'_>, _cancel: &CancellationToken) -> IdeResult<String> {
        self.tree(target.owner, target.repo).map(|t| t.sha)
    }

    fn git_commit_tree_sha(
        &self,
        owner: &str,
        repo: &str,
        _commit: &str,
        _cancel: &CancellationToken,
    ) -> IdeResult<String> {
        self.tree(owner, repo).map(|t| t.sha)
    }

    fn git_tree(&self, target: RepoRef<'_>, _cancel: &CancellationToken) -> IdeResult<GitTree> {
        self.tree(target.owner, target.repo)
    }

    fn read_blob(
        &self,
        target: RepoRef<'_>,
        repo_path: &str,
        blob_sha: &str,
        max_bytes: u64,
        _cancel: &CancellationToken,
    ) -> IdeResult<Vec<u8>> {
        let rel = validate_rel_skill_file(repo_path)?;
        let bytes = std::fs::read(self.dir(target.owner, target.repo)?.join(rel))
            .map_err(|e| IdeError::not_found(format!("{repo_path}: {e}")))?;
        if git_blob_id(&bytes) != blob_sha {
            return Err(IdeError::new(ErrorKind::Protocol, format!("{repo_path} changed since it was listed")));
        }
        if bytes.len() as u64 > max_bytes {
            return Err(IdeError::invalid(format!("{repo_path} is too large")));
        }
        Ok(bytes)
    }
}

#[derive(Deserialize)]
struct RepoMeta {
    default_branch: String,
}

#[derive(Deserialize)]
struct BlobResponse {
    #[serde(default)]
    encoding: String,
    #[serde(default)]
    content: String,
}

impl SkillSourceFetcher for GitHubHttpFetcher {
    fn default_branch(&self, owner: &str, repo: &str, cancel: &CancellationToken) -> IdeResult<String> {
        validate_repo_coord(owner, "owner")?;
        validate_repo_coord(repo, "repository")?;
        let url = format!("{GITHUB_API}/repos/{owner}/{repo}");
        let body = self.get_github_json(&url, MAX_REPO_META_BYTES, cancel)?;
        let meta: RepoMeta = serde_json::from_str(&body)
            .map_err(|e| IdeError::new(ErrorKind::Protocol, format!("{owner}/{repo}: invalid GitHub metadata: {e}")))?;
        validate_git_ref(&meta.default_branch)?;
        Ok(meta.default_branch)
    }

    fn git_tree(&self, target: RepoRef<'_>, cancel: &CancellationToken) -> IdeResult<GitTree> {
        let RepoRef { owner, repo, git_ref } = target;
        validate_repo_coord(owner, "owner")?;
        validate_repo_coord(repo, "repository")?;
        validate_git_ref(git_ref)?;
        let encoded_ref = encode_url_segment(git_ref);
        let url = format!("{GITHUB_API}/repos/{owner}/{repo}/git/trees/{encoded_ref}?recursive=1");
        let body = self.get_github_json(&url, MAX_TREE_JSON_BYTES, cancel)?;
        serde_json::from_str(&body)
            .map_err(|e| IdeError::new(ErrorKind::Protocol, format!("{owner}/{repo}@{git_ref}: invalid Git tree: {e}")))
    }

    fn git_commit_sha(&self, target: RepoRef<'_>, cancel: &CancellationToken) -> IdeResult<String> {
        #[derive(Deserialize)]
        struct CommitMeta {
            sha: String,
        }

        let RepoRef { owner, repo, git_ref } = target;
        validate_repo_coord(owner, "owner")?;
        validate_repo_coord(repo, "repository")?;
        validate_git_ref(git_ref)?;
        let encoded_ref = encode_url_segment(git_ref);
        let url = format!("{GITHUB_API}/repos/{owner}/{repo}/commits/{encoded_ref}");
        let body = self.get_github_json(&url, MAX_REPO_META_BYTES, cancel)?;
        let meta: CommitMeta = serde_json::from_str(&body).map_err(|e| {
            IdeError::new(ErrorKind::Protocol, format!("{owner}/{repo}@{git_ref}: invalid GitHub commit: {e}"))
        })?;
        if !is_git_object_id(&meta.sha) {
            return Err(IdeError::new(
                ErrorKind::Protocol,
                format!("{owner}/{repo}@{git_ref}: invalid GitHub commit SHA"),
            ));
        }
        Ok(meta.sha)
    }

    fn git_commit_tree_sha(
        &self,
        owner: &str,
        repo: &str,
        commit_sha: &str,
        cancel: &CancellationToken,
    ) -> IdeResult<String> {
        #[derive(Deserialize)]
        struct TreeRef {
            sha: String,
        }
        #[derive(Deserialize)]
        struct GitCommit {
            tree: TreeRef,
        }

        validate_repo_coord(owner, "owner")?;
        validate_repo_coord(repo, "repository")?;
        if !is_git_object_id(commit_sha) {
            return Err(IdeError::invalid("Invalid commit SHA"));
        }
        let url = format!("{GITHUB_API}/repos/{owner}/{repo}/git/commits/{commit_sha}");
        let body = self.get_github_json(&url, MAX_REPO_META_BYTES, cancel)?;
        let commit: GitCommit = serde_json::from_str(&body).map_err(|e| {
            IdeError::new(ErrorKind::Protocol, format!("{owner}/{repo}@{commit_sha}: invalid Git commit: {e}"))
        })?;
        if !is_git_object_id(&commit.tree.sha) {
            return Err(IdeError::new(ErrorKind::Protocol, format!("{owner}/{repo}@{commit_sha}: invalid tree SHA")));
        }
        Ok(commit.tree.sha)
    }

    fn read_blob(
        &self,
        target: RepoRef<'_>,
        repo_path: &str,
        blob_sha: &str,
        max_bytes: u64,
        cancel: &CancellationToken,
    ) -> IdeResult<Vec<u8>> {
        let RepoRef { owner, repo, git_ref } = target;
        validate_repo_coord(owner, "owner")?;
        validate_repo_coord(repo, "repository")?;
        validate_git_ref(git_ref)?;
        if !is_git_object_id(blob_sha) {
            return Err(IdeError::invalid("invalid Git blob SHA"));
        }
        // Base64 expands by ~4/3 plus JSON wrapper.
        let json_limit = max_bytes.saturating_mul(2).saturating_add(4096);
        let blob_url = format!("{GITHUB_API}/repos/{owner}/{repo}/git/blobs/{blob_sha}");
        let bytes = match self.get_github_json(&blob_url, json_limit, cancel) {
            Ok(text) => {
                let parsed: BlobResponse = serde_json::from_str(&text)
                    .map_err(|e| IdeError::new(ErrorKind::Protocol, format!("invalid Git blob JSON: {e}")))?;
                if parsed.encoding != "base64" {
                    return Err(IdeError::new(
                        ErrorKind::Protocol,
                        format!("unsupported Git blob encoding {:?}", parsed.encoding),
                    ));
                }
                let cleaned: Vec<u8> = parsed.content.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(cleaned)
                    .map_err(|e| IdeError::new(ErrorKind::Protocol, format!("invalid base64 blob: {e}")))?;
                if bytes.len() as u64 > max_bytes {
                    return Err(IdeError::invalid(format!("{repo_path}: exceeds {} KiB limit", max_bytes >> 10)));
                }
                bytes
            }
            Err(api_err) => {
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                // Fallback for unauthenticated public GitHub API rate limits.
                let encoded_ref = encode_url_segment(git_ref);
                let encoded_path = repo_path.split('/').map(encode_url_segment).collect::<Vec<_>>().join("/");
                let raw_url = format!("https://raw.githubusercontent.com/{owner}/{repo}/{encoded_ref}/{encoded_path}");
                let tmp = tempfile::NamedTempFile::new()?;
                let silent = |_: ide_tools::InstallEvent| {};
                self.raw_http.download(&raw_url, tmp.path(), Some(max_bytes), cancel, &silent).map_err(|_| api_err)?;
                let bytes = std::fs::read(tmp.path())?;
                if bytes.len() as u64 > max_bytes {
                    return Err(IdeError::invalid(format!("{repo_path}: exceeds {} KiB limit", max_bytes >> 10)));
                }
                bytes
            }
        };
        // The raw fallback reads `git_ref`, which may have moved since the tree was listed.
        if !git_blob_id(&bytes).eq_ignore_ascii_case(blob_sha) {
            return Err(IdeError::new(
                ErrorKind::Protocol,
                format!("{repo_path}: downloaded content does not match Git blob {blob_sha}"),
            ));
        }
        Ok(bytes)
    }
}

/// A 40-digit hex SHA-1 Git object id (GitHub does not host SHA-256 repositories).
pub(super) fn is_git_object_id(id: &str) -> bool {
    id.len() == 40 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Git's object id for a blob holding `bytes`.
pub(super) fn git_blob_id(bytes: &[u8]) -> String {
    use sha1::Digest as _;
    let mut hasher = sha1::Sha1::new();
    hasher.update(format!("blob {}\0", bytes.len()).as_bytes());
    hasher.update(bytes);
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn encode_url_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(super) fn validate_repo_coord(value: &str, what: &str) -> IdeResult<()> {
    if value.is_empty()
        || value.len() > 100
        || value == "."
        || value == ".."
        || !value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(IdeError::invalid(format!("Invalid GitHub {what} {value:?}")));
    }
    Ok(())
}

pub(super) fn validate_git_ref(git_ref: &str) -> IdeResult<()> {
    if git_ref.is_empty()
        || git_ref.len() > 200
        || git_ref.starts_with('-')
        || git_ref.contains("..")
        || git_ref.bytes().any(|b| b.is_ascii_control() || matches!(b, b' ' | b'?' | b'#' | b'\\' | b'~' | b'^' | b':'))
    {
        return Err(IdeError::invalid(format!("Invalid Git ref {git_ref:?}")));
    }
    Ok(())
}

pub(super) fn normalize_subpath(raw: &str) -> IdeResult<Option<String>> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Ok(None);
    }
    let stripped = trimmed.strip_suffix("/SKILL.md").unwrap_or(if trimmed == "SKILL.md" { "" } else { trimmed });
    if stripped.is_empty() {
        return Ok(None);
    }
    let mut parts = Vec::new();
    for seg in stripped.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.contains('\\') {
            return Err(IdeError::invalid(format!("Invalid skill path {raw:?}")));
        }
        parts.push(seg);
    }
    Ok(Some(parts.join("/")))
}

/// Parses `owner/repo[/path][@ref]`, `owner/repo#ref`, GitHub URLs, and `skills.sh` URLs.
pub fn parse_source(input: &str) -> IdeResult<ParsedSource> {
    let s = input.trim();
    if s.is_empty() {
        return Err(IdeError::invalid("Enter a GitHub repository such as owner/repo or owner/repo@skill"));
    }

    // Pasted https://skills.sh/<owner>/<repo>[/<skill>] URL -> resolve directly from GitHub.
    if let Some(rest) = s.strip_prefix("https://skills.sh/").or_else(|| s.strip_prefix("http://skills.sh/")) {
        let rest = rest.split(['?', '#']).next().unwrap_or(rest).trim_matches('/');
        let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() < 2 || parts.len() > 3 {
            return Err(IdeError::invalid("Expected https://skills.sh/<owner>/<repo>[/<skill>]"));
        }
        validate_repo_coord(parts[0], "owner")?;
        validate_repo_coord(parts[1], "repository")?;
        let skill_filter = if parts.len() == 3 {
            let name = parts[2].trim();
            if !valid_skill_name(name) {
                return Err(IdeError::invalid(format!("Invalid skill name {name:?}")));
            }
            Some(name.to_owned())
        } else {
            None
        };
        return Ok(ParsedSource {
            owner: parts[0].to_owned(),
            repo: parts[1].to_owned(),
            explicit_ref: None,
            ref_or_skill: None,
            subpath: None,
            skill_filter,
        });
    }

    // Full GitHub HTTPS URL.
    if let Some(rest) = s.strip_prefix("https://github.com/").or_else(|| s.strip_prefix("http://github.com/")) {
        let (path_part, hash_ref) = match rest.split_once('#') {
            Some((p, h)) if !h.is_empty() => (p, Some(h)),
            _ => (rest.split('?').next().unwrap_or(rest), None),
        };
        let parts: Vec<&str> = path_part.trim_matches('/').split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() < 2 {
            return Err(IdeError::invalid("Expected https://github.com/<owner>/<repo>"));
        }
        let owner = parts[0];
        let repo = parts[1].strip_suffix(".git").unwrap_or(parts[1]);
        validate_repo_coord(owner, "owner")?;
        validate_repo_coord(repo, "repository")?;
        if parts.len() == 2 {
            if let Some(r) = hash_ref {
                validate_git_ref(r)?;
            }
            return Ok(ParsedSource {
                owner: owner.to_owned(),
                repo: repo.to_owned(),
                explicit_ref: hash_ref.map(str::to_owned),
                ref_or_skill: None,
                subpath: None,
                skill_filter: None,
            });
        }
        if matches!(parts[2], "tree" | "blob") {
            if parts.len() < 4 {
                return Err(IdeError::invalid("Expected https://github.com/<owner>/<repo>/tree/<ref>[/<path>]"));
            }
            let git_ref = parts[3];
            validate_git_ref(git_ref)?;
            let subpath = if parts.len() > 4 { normalize_subpath(&parts[4..].join("/"))? } else { None };
            return Ok(ParsedSource {
                owner: owner.to_owned(),
                repo: repo.to_owned(),
                explicit_ref: Some(git_ref.to_owned()),
                ref_or_skill: None,
                subpath,
                skill_filter: None,
            });
        }
        return Err(IdeError::invalid(
            "Unsupported GitHub URL path; use https://github.com/<owner>/<repo>[/tree/<ref>/<path>]",
        ));
    }

    if s.contains("://") {
        return Err(IdeError::invalid("Only GitHub (`owner/repo`) sources are supported"));
    }

    // Shorthand: `owner/repo[/subpath][@ref|#ref]` or `owner/repo@skill`.
    let (lhs, explicit_hash_ref) = match s.split_once('#') {
        Some((l, r)) => {
            validate_git_ref(r)?;
            (l, Some(r.to_owned()))
        }
        None => (s, None),
    };
    let (path_spec, at_suffix) = match lhs.rsplit_once('@') {
        Some((l, r)) if explicit_hash_ref.is_none() => {
            if r.is_empty() {
                return Err(IdeError::invalid("Missing ref or skill name after `@`"));
            }
            validate_git_ref(r)?;
            (l, Some(r.to_owned()))
        }
        _ => (lhs, None),
    };
    let segs: Vec<&str> = path_spec.trim_matches('/').split('/').filter(|p| !p.is_empty()).collect();
    if segs.len() < 2 {
        return Err(IdeError::invalid("Expected `<owner>/<repo>` (for example `vercel-labs/agent-skills`)"));
    }
    let owner = segs[0];
    let repo = segs[1].strip_suffix(".git").unwrap_or(segs[1]);
    validate_repo_coord(owner, "owner")?;
    validate_repo_coord(repo, "repository")?;
    let subpath = if segs.len() > 2 { normalize_subpath(&segs[2..].join("/"))? } else { None };

    // When a subpath is already present (`owner/repo/skills/foo@v1`), `@v1` is unambiguously a Git ref.
    // On bare `owner/repo@suffix`, `suffix` may be either a Git ref (`main`, `v1.0.0`) or a skill name (`find-skills`).
    let (explicit_ref, ref_or_skill) = if let Some(h) = explicit_hash_ref {
        (Some(h), None)
    } else if subpath.is_some() {
        (at_suffix, None)
    } else {
        (None, at_suffix)
    };

    Ok(ParsedSource {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
        explicit_ref,
        ref_or_skill,
        subpath,
        skill_filter: None,
    })
}
