//! GitHub: repositories, pull requests and sign-in. An account signed in to in the IDE is served by the API
//! client of this crate ([`api`]), an account of the GitHub CLI by `gh`; [`Target`] chooses between them.
//!
//! Every function blocks; callers run them off the UI / command threads.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

mod account;
mod api;
mod checkout;
mod model;
pub mod oauth;
mod queries;
mod repository;
pub mod review;

pub use account::{
    GhAccountRepo, GhAccountRepos, NewRepository, account_repositories, create_repository, gh_clones_over_ssh,
    organizations, parse_account_repos, repositories, repository_exists, signed_in_user,
};
pub use api::Server;
pub use checkout::{PrHead, checkout_head, pull_request_head};
pub use model::*;
pub use queries::graphql;
pub use repository::{Found, GITHUB_COM, RepoId, Target, find, of_root};

use ide_core::cli_process::{CliTool, Decoding, Input};
use ide_core::project_env::TokenSource;
use ide_core::{CancellationToken, IdeError, IdeResult};
use ide_vcs::Repo;
use repository::Via;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

pub(crate) const GH: CliTool = CliTool::new("gh", Decoding::Utf8Lossy);

/// API calls normally answer within a few seconds.
const QUICK: Duration = Duration::from_secs(60);

/// Locates the gh executable (GUI apps on macOS have a minimal `PATH`, and the IDE can
/// install or remove a managed copy in its tools directory at runtime).
pub fn gh_executable() -> Option<PathBuf> {
    ide_core::tool_path::find_gh_executable()
}

/// Runs `gh` in `root` with `input` on its standard input. `token` is one for github.com: a call to another
/// server never gets it. Texts of the user go through `input`: other users of the machine can read arguments.
fn gh(root: &Path, token: Option<&TokenSource>, args: &[&str], input: Option<&str>) -> IdeResult<String> {
    let out = gh_output(root, token, args, input)?;
    if out.success { Ok(out.stdout) } else { Err(failure(&out.stderr, &out.stdout)) }
}

fn gh_output(
    root: &Path,
    token: Option<&TokenSource>,
    args: &[&str],
    input: Option<&str>,
) -> IdeResult<ide_core::cli_process::Output> {
    let exe =
        gh_executable().ok_or_else(|| IdeError::unavailable("gh executable not found; install the GitHub CLI"))?;
    let mut cmd = Command::new(exe);
    cmd.current_dir(root)
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("GH_PAGER", "cat")
        .env("NO_COLOR", "1")
        .env("CLICOLOR", "0")
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(token) = token {
        cmd.env("GH_TOKEN", token(None)?).env_remove("GITHUB_TOKEN");
    }
    tracing::debug!(?args, "gh");
    GH.run_with_input(cmd, input.map(Input::Threaded), QUICK, None)
}

fn failure(stderr: &str, stdout: &str) -> IdeError {
    let msg = [stderr, stdout].iter().map(|s| s.trim()).find(|s| !s.is_empty()).unwrap_or("gh failed").to_owned();
    match classify_failure(&msg) {
        GhAvailability::NotLoggedIn { message } | GhAvailability::NotGitHub { message } => {
            IdeError::unavailable(message)
        }
        _ => {
            if msg.to_ascii_lowercase().contains("could not resolve to a pullrequest") || msg.contains("HTTP 404") {
                IdeError::not_found(msg)
            } else {
                IdeError::internal(msg)
            }
        }
    }
}

/// What a call to a list returns.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Pages {
    One,
    /// Every page, one after the other or as an array of pages: gh before 2.48 knows only the former.
    Joined,
    /// The array of all pages.
    Listed,
}

impl Target {
    /// A call to the API of the target's server; the body of its answer. `{owner}` and `{repo}` in `endpoint`
    /// stand for the target's repository.
    pub(crate) fn call(&self, method: &str, endpoint: &str, body: Option<&str>, pages: Pages) -> IdeResult<String> {
        let endpoint = match endpoint.contains("{owner}") || endpoint.contains("{repo}") {
            true => endpoint.replace("{owner}", &self.repo()?.owner).replace("{repo}", &self.repo()?.name),
            false => endpoint.to_owned(),
        };
        let token = match &self.via {
            Via::Api(api) => return api.call(method, &endpoint, body, pages != Pages::One),
            Via::Gh(token) => token.as_ref(),
        };
        let mut args = vec!["api", "--hostname", &self.host, "--method", method, &endpoint];
        if body.is_some() {
            args.extend(["--input", "-"]);
        }
        match pages {
            Pages::One => {}
            Pages::Joined => args.push("--paginate"),
            Pages::Listed => args.extend(["--paginate", "--slurp"]),
        }
        let mut out = gh_output(&self.root, token, &args, body)?;
        // Recent gh refuses plain-text bodies with terminal escape sequences (coloured Actions job
        // logs) unless allowed; older gh lacks the flag. Only a GET is safe to send twice.
        if !out.success && method.eq_ignore_ascii_case("GET") && refused_escape_sequences(&out.stderr) {
            args.insert(1, "--allow-escape-sequences");
            out = gh_output(&self.root, token, &args, body)?;
        }
        if out.success { Ok(out.stdout) } else { Err(failure(&out.stderr, &out.stdout)) }
    }

    /// `gh <command> … --repo <host>/<owner>/<name>`.
    fn gh_command(&self, token: Option<&TokenSource>, args: &[&str]) -> IdeResult<String> {
        let repo = self.repo()?.with_host();
        let args: Vec<&str> = args.iter().copied().chain(["--repo", &repo]).collect();
        gh(&self.root, token, &args, None)
    }
}

fn parse<T>(r: serde_json::Result<T>) -> IdeResult<T> {
    r.map_err(|e| IdeError::new(ide_core::error::ErrorKind::Protocol, format!("unexpected gh output: {e}")))
}

/// The repository of `root`, free to execute: the host runs the `gh_*` commands only in a
/// trusted project.
fn trusted_repo(root: &Path) -> IdeResult<Repo> {
    let repo = Repo::discover(root)?.ok_or_else(|| IdeError::invalid("not a git repository"))?;
    repo.set_execution_allowed(true);
    Ok(repo)
}

/// Which GitHub repository `root` maps to and whether its account works.
pub fn availability(root: &Path) -> GhAvailability {
    match Target::of(root) {
        Ok(target) => availability_of(&target),
        Err(e) => match classify_failure(&e.message) {
            GhAvailability::NotGitHub { message } => GhAvailability::NotGitHub { message },
            _ if gh_executable().is_none() && e.kind != ide_core::error::ErrorKind::PermissionDenied => {
                GhAvailability::NotInstalled
            }
            other => other,
        },
    }
}

pub fn availability_of(target: &Target) -> GhAvailability {
    let token = match &target.via {
        Via::Api(_) => return queries::availability(target),
        Via::Gh(token) => token.as_ref(),
    };
    if gh_executable().is_none() {
        return GhAvailability::NotInstalled;
    }
    let (repo, login) = std::thread::scope(|s| {
        let repo = s.spawn(|| {
            let name = target.repo()?.with_host();
            gh(&target.root, token, &["repo", "view", &name, "--json", REPO_FIELDS], None)
        });
        let login = s.spawn(|| signed_in_user(target));
        (repo.join(), login.join())
    });
    match repo {
        Ok(Ok(text)) => match parse_repo(&text) {
            Ok(repo) => GhAvailability::Ready { repo, login: login.ok().and_then(Result::ok) },
            Err(e) => GhAvailability::Error { message: format!("unexpected gh output: {e}") },
        },
        Ok(Err(e)) => classify_failure(&e.message),
        Err(_) => GhAvailability::Error { message: "gh check panicked".into() },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PrStateFilter {
    Open,
    Closed,
    Merged,
    All,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrListQuery {
    pub state: PrStateFilter,
    pub author_me: bool,
    pub review_requested: bool,
    pub assignee_me: bool,
    /// Free text / GitHub search qualifiers.
    pub search: String,
    pub limit: u32,
}

/// `gh pr list` arguments for `q`.
pub fn list_args(q: &PrListQuery) -> Vec<String> {
    let mut args: Vec<String> = ["pr", "list", "--json", LIST_FIELDS].iter().map(|s| s.to_string()).collect();
    args.push("--limit".into());
    args.push(q.limit.clamp(1, 500).to_string());
    args.push("--state".into());
    args.push(
        match q.state {
            PrStateFilter::Open => "open",
            PrStateFilter::Closed => "closed",
            PrStateFilter::Merged => "merged",
            PrStateFilter::All => "all",
        }
        .into(),
    );
    if q.author_me {
        args.push("--author".into());
        args.push("@me".into());
    }
    if q.assignee_me {
        args.push("--assignee".into());
        args.push("@me".into());
    }
    let mut search: Vec<&str> = Vec::new();
    if q.review_requested {
        search.push("review-requested:@me");
    }
    if !q.search.trim().is_empty() {
        search.push(q.search.trim());
    }
    if !search.is_empty() {
        args.push("--search".into());
        args.push(search.join(" "));
    }
    args
}

/// The filters of `q` other than the state, as GitHub's search takes them.
pub(crate) fn search_terms(q: &PrListQuery) -> String {
    let own = [
        (q.author_me, "author:@me"),
        (q.assignee_me, "assignee:@me"),
        (q.review_requested, "review-requested:@me"),
        (true, q.search.trim()),
    ];
    own.into_iter().filter(|(on, text)| *on && !text.is_empty()).map(|(_, text)| text).collect::<Vec<_>>().join(" ")
}

pub fn list(target: &Target, q: &PrListQuery) -> IdeResult<Vec<PullRequestSummary>> {
    let token = match &target.via {
        Via::Api(_) => return queries::list(target, q),
        Via::Gh(token) => token.as_ref(),
    };
    let args = list_args(q);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    parse(parse_list(&target.gh_command(token, &refs)?))
}

pub fn view(target: &Target, number: u32) -> IdeResult<PullRequestDetails> {
    let token = match &target.via {
        Via::Api(_) => return queries::view(target, number),
        Via::Gh(token) => token.as_ref(),
    };
    parse(parse_view(&target.gh_command(token, &["pr", "view", &number.to_string(), "--json", VIEW_FIELDS])?))
}

/// Inline review comments of a pull request (every page).
pub fn review_comments(target: &Target, number: u32) -> IdeResult<Vec<PrReviewComment>> {
    let path = format!("repos/{{owner}}/{{repo}}/pulls/{number}/comments?per_page=100");
    parse(parse_review_comments(&target.call("GET", &path, None, Pages::Joined)?))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatePullRequest {
    pub title: String,
    pub body: String,
    pub base: String,
    pub draft: bool,
    /// Push the current branch (setting its upstream) before creating.
    pub push: bool,
}

impl CreatePullRequest {
    pub fn check(&self) -> IdeResult<()> {
        if self.title.trim().is_empty() {
            return Err(IdeError::invalid("the title must not be empty"));
        }
        if self.base.trim().is_empty() || self.base.starts_with('-') {
            return Err(IdeError::invalid("choose a base branch"));
        }
        Ok(())
    }
}

/// The current branch of `root` on GitHub, for a new pull request: pushed first when `push`, with its upstream
/// recorded.
pub fn push_head(
    root: &Path,
    push: bool,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<RepoBranch> {
    let repo = trusted_repo(root)?;
    if push {
        repo.push(false, true, cancel, on_output)?;
    }
    let branch = repo.current_branch()?.ok_or_else(|| IdeError::invalid("check out the branch to propose first"))?;
    let setting = |key: &str| repo.config_get(&format!("branch.{branch}.{key}")).ok().flatten();
    // The name on the server, which can differ from the local one.
    let name = setting("merge").and_then(|m| m.strip_prefix("refs/heads/").map(str::to_owned));
    let remote = setting("pushRemote").or_else(|| setting("remote")).unwrap_or_else(|| "origin".into());
    let remotes = repo.remotes()?;
    let url = remotes.iter().find(|r| r.name == remote).map_or(remote.as_str(), |r| r.url.as_str());
    let owner = RepoId::of_remote(&ide_ssh::resolve_ssh_remote_url(url)).map(|id| id.owner);
    Ok(RepoBranch { owner, branch: name.unwrap_or(branch) })
}

/// A branch and the owner of the repository it is in, when its remote says so.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoBranch {
    pub owner: Option<String>,
    pub branch: String,
}

/// Creates a pull request for `head`, which is on the server already; returns its URL.
pub fn create(target: &Target, req: &CreatePullRequest, head: &RepoBranch) -> IdeResult<String> {
    req.check()?;
    let repo = target.repo()?;
    let head = match &head.owner {
        Some(owner) if !owner.eq_ignore_ascii_case(&repo.owner) => format!("{owner}:{}", head.branch),
        _ => head.branch.clone(),
    };
    let body = serde_json::json!({
        "title": req.title.trim(), "body": req.body, "base": req.base.trim(), "head": head, "draft": req.draft,
    });
    let answer = target.call("POST", "repos/{owner}/{repo}/pulls", Some(&body.to_string()), Pages::One)?;
    let created: serde_json::Value = parse(serde_json::from_str(&answer))?;
    Ok(created["html_url"].as_str().unwrap_or_default().to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReviewEvent {
    Approve,
    RequestChanges,
    Comment,
}

/// Submits a review. Request changes and comment need a body.
pub fn submit_review(target: &Target, number: u32, event: ReviewEvent, body: &str) -> IdeResult<()> {
    if !matches!(event, ReviewEvent::Approve) && body.trim().is_empty() {
        return Err(IdeError::invalid("write a review comment first"));
    }
    let mut review = serde_json::json!({ "event": event.name() });
    if !body.trim().is_empty() {
        review["body"] = body.into();
    }
    let path = format!("repos/{{owner}}/{{repo}}/pulls/{number}/reviews");
    target.call("POST", &path, Some(&review.to_string()), Pages::One).map(drop)
}

impl ReviewEvent {
    pub(crate) fn name(self) -> &'static str {
        match self {
            ReviewEvent::Approve => "APPROVE",
            ReviewEvent::RequestChanges => "REQUEST_CHANGES",
            ReviewEvent::Comment => "COMMENT",
        }
    }
}

/// Adds a conversation comment.
pub fn add_comment(target: &Target, number: u32, body: &str) -> IdeResult<()> {
    if body.trim().is_empty() {
        return Err(IdeError::invalid("the comment is empty"));
    }
    let path = format!("repos/{{owner}}/{{repo}}/issues/{number}/comments");
    target.call("POST", &path, Some(&serde_json::json!({ "body": body }).to_string()), Pages::One).map(drop)
}

/// A GitHub API call: GraphQL (`endpoint` `graphql`, `body` `{"query", "variables"}`) or REST
/// (`repos/{owner}/{repo}/…`, the placeholders stand for the project's repository).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GhApiRequest {
    /// `GET`, `POST`, `PATCH`, `PUT`, `DELETE`.
    pub method: String,
    pub endpoint: String,
    /// JSON request body.
    pub body: Option<String>,
    /// Follow REST `Link` pages; the result is the array of all pages (`--slurp`).
    pub paginate: bool,
    /// The GitHub host (`ghe.example.com`); none: the host of the project's repository.
    #[serde(default)]
    pub host: Option<String>,
}

const METHODS: &[&str] = &["GET", "POST", "PATCH", "PUT", "DELETE"];

impl GhApiRequest {
    /// Refuses what isn't a call to a GitHub API path.
    pub fn check(&self) -> IdeResult<()> {
        if !METHODS.iter().any(|m| self.method.eq_ignore_ascii_case(m)) {
            return Err(IdeError::invalid(format!("unsupported HTTP method {}", self.method)));
        }
        let endpoint = self.endpoint.trim();
        if endpoint.is_empty() || endpoint.starts_with('-') || endpoint.contains("://") {
            return Err(IdeError::invalid(format!("not a GitHub API endpoint: {endpoint}")));
        }
        match self.host() {
            Some(host) if !is_host(host) => Err(IdeError::invalid(format!("not a GitHub host: {host}"))),
            _ => Ok(()),
        }
    }

    /// The host asked for, if any.
    pub fn host(&self) -> Option<&str> {
        self.host.as_deref().map(str::trim).filter(|h| !h.is_empty())
    }

    /// Whether the endpoint has placeholders for the project's repository.
    pub fn uses_repository(&self) -> bool {
        self.endpoint.contains("{owner}") || self.endpoint.contains("{repo}")
    }
}

/// `host` or `host:port`, as gh's `--hostname` takes it.
fn is_host(host: &str) -> bool {
    let (name, port) = host.split_once(':').unwrap_or((host, "1"));
    !name.is_empty()
        && !name.starts_with(['-', '.'])
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
        && !port.is_empty()
        && port.bytes().all(|b| b.is_ascii_digit())
}

/// The host of a repository URL from gh (`https://ghe.example.com/o/r` → `ghe.example.com`).
pub fn url_host(url: &str) -> Option<&str> {
    let rest = url.split_once("://")?.1;
    let host = rest.split('/').next()?;
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    is_host(host).then_some(host)
}

/// Runs `req` for the project at `root`; returns the response body (JSON text, empty for `204 No Content`).
pub fn api(root: &Path, req: &GhApiRequest) -> IdeResult<String> {
    req.check()?;
    let target = match req.host() {
        Some(host) if !req.uses_repository() => Target::on_host(root, host)?,
        _ => Target::of(root)?,
    };
    api_of(&target, req)
}

pub fn api_of(target: &Target, req: &GhApiRequest) -> IdeResult<String> {
    req.check()?;
    if let Some(host) = req.host().filter(|h| !h.eq_ignore_ascii_case(&target.host)) {
        return Err(IdeError::invalid(format!("the repository is on {}, not on {host}", target.host)));
    }
    let pages = if req.paginate { Pages::Listed } else { Pages::One };
    target.call(&req.method.to_ascii_uppercase(), req.endpoint.trim(), req.body.as_deref(), pages)
}

fn refused_escape_sequences(stderr: &str) -> bool {
    stderr.contains("--allow-escape-sequences")
}

/// Revisions to diff a pull request's files with, present in the local repository.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrDiffRevisions {
    /// Merge base of base and head (what GitHub's "Files changed" compares with).
    pub base: String,
    pub head: String,
    /// Changed files with rename information.
    pub files: Vec<ide_vcs::ChangedFile>,
    /// Worktree root the file paths are relative to.
    pub root: ide_core::IpcPath,
}

/// Makes sure the pull request's head and base commits are available locally
/// (fetching `refs/pull/<n>/head` and the base branch from the matching remote),
/// then returns the revisions to compare.
#[allow(clippy::too_many_arguments)]
pub fn prepare_diff(
    root: &Path,
    number: u32,
    head_oid: &str,
    base_oid: &str,
    base_ref: &str,
    name_with_owner: &str,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<PrDiffRevisions> {
    let repo = trusted_repo(root)?;
    if !repo.has_commit(head_oid) || !repo.has_commit(base_oid) {
        let remotes = repo.remotes()?;
        let remote = remote_for(&remotes, name_with_owner)
            .or_else(|| remotes.iter().find(|r| r.name == "origin"))
            .or(remotes.first())
            .ok_or_else(|| IdeError::invalid("the repository has no remotes"))?;
        let mut refspecs = vec![format!("refs/pull/{number}/head")];
        if !base_ref.is_empty() {
            refspecs.push(format!("refs/heads/{base_ref}"));
        }
        repo.fetch_refspecs(&remote.name, &refspecs, cancel, on_output)?;
        if !repo.has_commit(head_oid) {
            return Err(IdeError::not_found(format!("commit {head_oid} of #{number} could not be fetched")));
        }
    }
    let base = if repo.has_commit(base_oid) {
        repo.merge_base(base_oid, head_oid)?.unwrap_or_else(|| base_oid.to_owned())
    } else {
        format!("{head_oid}~1")
    };
    let files = repo.diff_files(&base, head_oid)?;
    Ok(PrDiffRevisions { base, head: head_oid.to_owned(), files, root: ide_core::IpcPath(repo.root().to_path_buf()) })
}

#[cfg(test)]
mod tests {
    #[test]
    fn recognises_gh_refusing_escape_sequences() {
        // gh 2.104's message for a coloured Actions job log.
        assert!(super::refused_escape_sequences(
            "the response contains terminal escape sequences; pass --allow-escape-sequences to output it anyway\n"
        ));
        assert!(!super::refused_escape_sequences("gh: Not Found (HTTP 404)"));
    }

    #[test]
    fn gh_executable_picks_up_newly_installed_binary_without_restart() {
        let dir = std::env::temp_dir().join(format!("openidea-gh-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let search = std::env::join_paths([&dir]).unwrap();
        assert_eq!(ide_core::tool_path::find_gh_in(None, &search, &[]), None);

        let gh = dir.join(if cfg!(windows) { "gh.exe" } else { "gh" });
        std::fs::write(&gh, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            ide_core::script::make_executable(&gh);
        }
        assert_eq!(ide_core::tool_path::find_gh_in(None, &search, &[]), Some(gh.clone()));

        let explicit = dir.join(if cfg!(windows) { "custom-gh.exe" } else { "custom-gh" });
        std::fs::write(&explicit, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            ide_core::script::make_executable(&explicit);
        }
        assert_eq!(ide_core::tool_path::find_gh_in(Some(&explicit), &search, &[]), Some(explicit));

        std::fs::remove_file(&gh).unwrap();
        assert_eq!(ide_core::tool_path::find_gh_in(None, &search, &[]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
