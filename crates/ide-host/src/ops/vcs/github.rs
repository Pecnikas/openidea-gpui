//! GitHub repositories and pull requests (`ide-github`) for the project of the window.
//!
//! Git runs where the project is. The API calls of an account signed in to in the IDE are made on the machine of
//! the window, which has the tokens, also for a project on another machine (remote SSH / WSL / dev container);
//! without such an account they are made by the `gh` CLI of the project's machine.

use crate::Host;
use crate::ops::{Channel, blocking};
use ide_command::command;
use ide_core::{IdeError, IdeResult, RequestId};
use ide_github::review::{PrChange, ReviewState};
use ide_github::{
    CreatePullRequest, Found, GhAccountRepos, GhApiRequest, GhAvailability, PrDiffRevisions, PrHead, PrListQuery,
    PrReviewComment, PullRequestDetails, PullRequestSummary, RepoBranch, ReviewEvent, Target,
};
use std::path::{Path, PathBuf};

/// In the window of a project on another machine: the target for an account of this machine that serves the
/// project's repository, if there is one.
async fn target_here(host: &Host, window: &str, repo: &Option<PathBuf>) -> IdeResult<Option<Target>> {
    if host.remote_link().is_none() || host.github.accounts().is_empty() {
        return Ok(None);
    }
    let remotes = crate::ops::vcs::vcs_remotes(host, window, repo.clone()).await?;
    let mut chosen = Vec::new();
    for remote in &remotes {
        let key = format!("remote.{}.gh-resolved", remote.name);
        if let Ok(Some(value)) = crate::ops::vcs::vcs_config_get(host, window, repo.clone(), key).await {
            chosen.push((remote.name.clone(), value));
        }
    }
    let accounts = host.github.clone();
    blocking(move || {
        let access = crate::github_auth::access(&accounts, "");
        let chosen = |name: &str| chosen.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
        match ide_github::find(&remotes, chosen, |h| accounts.serving(h, None).is_some()) {
            Found::Repository(id) | Found::AskGh(Some(id)) => Target::here(access, id),
            _ => Ok(None),
        }
    })
    .await
}

/// In a remote window, answers an API command: here as an account of this machine, else on the project's machine.
macro_rules! in_remote_window {
    ($host:ident, $window:ident, $repo:ident, $name:literal, { $($key:literal: $arg:expr),* }, |$target:ident| $here:expr) => {
        if let Some(link) = $host.remote_link() {
            if let Some($target) = target_here($host, $window, &$repo).await? {
                return blocking(move || $here).await;
            }
            let mut call = link.call($name);
            call.path("repo", &$repo);
            $(call.arg($key, &$arg);)*
            return call.send().await;
        }
    };
}

/// The folder a call is about: the project repository `repo` names, else the project's
/// primary repository (a folder holding several repositories is not one itself).
fn root(host: &Host, window: &str, repo: Option<PathBuf>) -> IdeResult<PathBuf> {
    let project = host.project(window)?;
    if !project.git_enabled() {
        return Err(IdeError::unavailable("Git integration is disabled in Settings › Version Control › Git"));
    }
    let repos = project.repos();
    match repo {
        Some(at) => match repos.at_root(&at) {
            Some(r) => Ok(r.root().to_path_buf()),
            None => Err(IdeError::unavailable(format!("{} is not a git repository of the project", at.display()))),
        },
        None => Ok(repos.primary().map_or_else(|| project.root.clone(), |r| r.root().to_path_buf())),
    }
}

/// Emits `VcsChanged` after operations that move HEAD or refs (checkout, push).
fn vcs_changed(host: &Host, window: &str, root: &Path) {
    if let Ok(p) = host.project(window) {
        p.sink.emit(ide_core::IdeEvent::VcsChanged { root: ide_core::IpcPath(root.to_path_buf()) });
    }
}

/// The repositories of the account gh is signed in to ("Get from Version Control" › GitHub); needs no project.
#[command(trust = outside_restricted)]
pub async fn gh_account_repos() -> IdeResult<GhAccountRepos> {
    blocking(|| Ok(ide_github::account_repositories())).await
}

#[command(trust = trusted, remote = local)]
pub async fn gh_availability(host: &Host, window: &str, repo: Option<PathBuf>) -> IdeResult<GhAvailability> {
    in_remote_window!(host, window, repo, "gh_availability", {}, |t| Ok(ide_github::availability_of(&t)));
    let project = host.project(window)?;
    let (root, accounts) = (root(host, window, repo)?, host.github.clone());
    blocking(move || {
        crate::github_auth::apply_to_project(&accounts, &project);
        Ok(ide_github::availability(&root))
    })
    .await
}

#[command(trust = trusted, remote = local)]
pub async fn gh_pr_list(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    query: PrListQuery,
) -> IdeResult<Vec<PullRequestSummary>> {
    in_remote_window!(host, window, repo, "gh_pr_list", { "query": query }, |t| ide_github::list(&t, &query));
    let root = root(host, window, repo)?;
    blocking(move || ide_github::list(&Target::of(&root)?, &query)).await
}

#[command(trust = trusted, remote = local)]
pub async fn gh_pr_view(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    number: u32,
) -> IdeResult<PullRequestDetails> {
    in_remote_window!(host, window, repo, "gh_pr_view", { "number": number }, |t| ide_github::view(&t, number));
    let root = root(host, window, repo)?;
    blocking(move || ide_github::view(&Target::of(&root)?, number)).await
}

#[command(trust = trusted, remote = local)]
pub async fn gh_pr_review_comments(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    number: u32,
) -> IdeResult<Vec<PrReviewComment>> {
    in_remote_window!(host, window, repo, "gh_pr_review_comments", { "number": number }, |t| {
        ide_github::review_comments(&t, number)
    });
    let root = root(host, window, repo)?;
    blocking(move || ide_github::review_comments(&Target::of(&root)?, number)).await
}

/// The threads of pull request `number` with their resolved state, the files marked as viewed, the pending
/// review, and what the user may do.
#[command(trust = trusted, remote = local)]
pub async fn gh_pr_review_state(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    number: u32,
) -> IdeResult<ReviewState> {
    in_remote_window!(host, window, repo, "gh_pr_review_state", { "number": number }, |t| {
        ide_github::review::state(&t, number)
    });
    let root = root(host, window, repo)?;
    blocking(move || ide_github::review::state(&Target::of(&root)?, number)).await
}

/// Changes a review: resolves a thread, marks a file as viewed, adds to or submits a pending review, turns a
/// draft into a pull request that is ready and back, turns auto-merge on and off. Returns the id of what it made.
#[command(trust = trusted, remote = local)]
pub async fn gh_pr_change(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    change: PrChange,
) -> IdeResult<Option<String>> {
    in_remote_window!(host, window, repo, "gh_pr_change", { "change": change }, |t| {
        ide_github::review::change(&t, &change)
    });
    let root = root(host, window, repo)?;
    blocking(move || ide_github::review::change(&Target::of(&root)?, &change)).await
}

/// The branch of pull request `number`, which [`gh_pr_checkout_head`] checks out.
#[command(trust = trusted, remote = local)]
pub async fn gh_pr_head(host: &Host, window: &str, repo: Option<PathBuf>, number: u32) -> IdeResult<PrHead> {
    in_remote_window!(host, window, repo, "gh_pr_head", { "number": number }, |t| {
        ide_github::pull_request_head(&t, number)
    });
    let root = root(host, window, repo)?;
    blocking(move || ide_github::pull_request_head(&Target::of(&root)?, number)).await
}

/// The Git part of checking out a pull request: fetches the branch and switches to it.
#[command(trust = trusted)]
pub async fn gh_pr_checkout_head(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    request: RequestId,
    head: PrHead,
    on_output: Channel<String>,
) -> IdeResult<()> {
    let root = root(host, window, repo)?;
    let git = host.project(window)?.git_executable();
    let cancel = host.begin_request(request);
    let dir = root.clone();
    let result = blocking(move || {
        ide_vcs::with_git_executable(git.as_deref(), || {
            ide_github::checkout_head(&dir, &head, &cancel, &|line| {
                let _ = on_output.send(line);
            })
        })
    })
    .await;
    host.end_request(request);
    vcs_changed(host, window, &root);
    result
}

#[command(trust = trusted, remote = local)]
pub async fn gh_pr_checkout(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    request: RequestId,
    number: u32,
    on_output: Channel<String>,
) -> IdeResult<()> {
    let head = gh_pr_head(host, window, repo.clone(), number).await?;
    gh_pr_checkout_head(host, window, repo, request, head, on_output).await
}

/// The Git part of creating a pull request: where the current branch is on the server, pushed first when asked.
#[command(trust = trusted)]
pub async fn gh_pr_push_head(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    request: RequestId,
    push: bool,
    on_output: Channel<String>,
) -> IdeResult<RepoBranch> {
    let root = root(host, window, repo)?;
    let git = host.project(window)?.git_executable();
    let cancel = host.begin_request(request);
    let dir = root.clone();
    let result = blocking(move || {
        ide_vcs::with_git_executable(git.as_deref(), || {
            ide_github::push_head(&dir, push, &cancel, &|line| {
                let _ = on_output.send(line);
            })
        })
    })
    .await;
    host.end_request(request);
    vcs_changed(host, window, &root);
    result
}

/// Creates a pull request for `head`, which is on the server; returns its URL.
#[command(trust = trusted, remote = local)]
pub async fn gh_pr_create_from(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    pr: CreatePullRequest,
    head: RepoBranch,
) -> IdeResult<String> {
    in_remote_window!(host, window, repo, "gh_pr_create_from", { "pr": pr, "head": head }, |t| {
        ide_github::create(&t, &pr, &head)
    });
    let root = root(host, window, repo)?;
    blocking(move || ide_github::create(&Target::of(&root)?, &pr, &head)).await
}

/// Creates a pull request from the current branch (pushing it first when asked); returns its URL.
#[command(trust = trusted, remote = local)]
pub async fn gh_pr_create(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    request: RequestId,
    pr: CreatePullRequest,
    on_output: Channel<String>,
) -> IdeResult<String> {
    pr.check()?;
    let head = gh_pr_push_head(host, window, repo.clone(), request, pr.push, on_output).await?;
    gh_pr_create_from(host, window, repo, pr, head).await
}

#[command(trust = trusted, remote = local)]
pub async fn gh_pr_review(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    number: u32,
    event: ReviewEvent,
    body: String,
) -> IdeResult<()> {
    in_remote_window!(host, window, repo, "gh_pr_review", { "number": number, "event": event, "body": body }, |t| {
        ide_github::submit_review(&t, number, event, &body)
    });
    let root = root(host, window, repo)?;
    blocking(move || ide_github::submit_review(&Target::of(&root)?, number, event, &body)).await
}

#[command(trust = trusted, remote = local)]
pub async fn gh_pr_comment(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    number: u32,
    body: String,
) -> IdeResult<()> {
    in_remote_window!(host, window, repo, "gh_pr_comment", { "number": number, "body": body }, |t| {
        ide_github::add_comment(&t, number, &body)
    });
    let root = root(host, window, repo)?;
    blocking(move || ide_github::add_comment(&Target::of(&root)?, number, &body)).await
}

/// A GitHub GraphQL / REST call; returns the response body.
#[command(trust = trusted, remote = local)]
pub async fn gh_api(host: &Host, window: &str, repo: Option<PathBuf>, request: GhApiRequest) -> IdeResult<String> {
    in_remote_window!(host, window, repo, "gh_api", { "request": request }, |t| ide_github::api_of(&t, &request));
    let root = root(host, window, repo)?;
    blocking(move || ide_github::api(&root, &request)).await
}

/// Fetches what is missing to diff a pull request locally; returns the revisions to compare.
#[command(trust = trusted)]
#[allow(clippy::too_many_arguments)]
pub async fn gh_pr_prepare_diff(
    host: &Host,
    window: &str,
    repo: Option<PathBuf>,
    request: RequestId,
    number: u32,
    head_oid: String,
    base_oid: String,
    base_ref: String,
    name_with_owner: String,
    on_output: Channel<String>,
) -> IdeResult<PrDiffRevisions> {
    let root = root(host, window, repo)?;
    let git = host.project(window)?.git_executable();
    let cancel = host.begin_request(request);
    let result = blocking(move || {
        let output = |line: String| {
            let _ = on_output.send(line);
        };
        ide_vcs::with_git_executable(git.as_deref(), || {
            ide_github::prepare_diff(&root, number, &head_oid, &base_oid, &base_ref, &name_with_owner, &cancel, &output)
        })
    })
    .await;
    host.end_request(request);
    result
}

ide_command::domain!(
    github:
    gh_account_repos,
    gh_api,
    gh_availability,
    gh_pr_change,
    gh_pr_checkout,
    gh_pr_checkout_head,
    gh_pr_comment,
    gh_pr_create,
    gh_pr_create_from,
    gh_pr_head,
    gh_pr_list,
    gh_pr_prepare_diff,
    gh_pr_push_head,
    gh_pr_review,
    gh_pr_review_comments,
    gh_pr_review_state,
    gh_pr_view,
);

#[cfg(test)]
mod tests {
    use super::root;
    use crate::catalogue::TrustClass;
    use crate::rpc::Dispatcher;
    use crate::{Host, HostConfig};
    use ide_core::error::ErrorKind;
    use ide_workspace::SettingsScope;
    use std::path::Path;
    use std::sync::Arc;

    fn test_host(base: &Path) -> Host {
        Host::new(HostConfig {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            local_data_dir: base.join("local"),
            languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Arc::default(),
            sink_for: Box::new(|_| Arc::new(|_| {})),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        })
    }

    #[test]
    fn registers_github_commands_on_the_remote_rpc_dispatcher() {
        let dispatcher = Dispatcher::standard();
        assert_eq!(dispatcher.trust("gh_account_repos"), Some(TrustClass::OutsideRestricted));
        for name in [
            "gh_api",
            "gh_availability",
            "gh_pr_change",
            "gh_pr_checkout",
            "gh_pr_checkout_head",
            "gh_pr_comment",
            "gh_pr_create",
            "gh_pr_create_from",
            "gh_pr_head",
            "gh_pr_list",
            "gh_pr_prepare_diff",
            "gh_pr_push_head",
            "gh_pr_review",
            "gh_pr_review_comments",
            "gh_pr_review_state",
            "gh_pr_view",
        ] {
            assert_eq!(dispatcher.trust(name), Some(TrustClass::Trusted), "{name}");
        }
    }

    #[tokio::test]
    async fn authorizes_account_repos_without_a_project_and_scopes_repo_lookup_to_project() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path());
        assert!(host.authorize("main", TrustClass::OutsideRestricted).is_ok());
        let err = host.authorize("main", TrustClass::Trusted).unwrap_err();
        assert_eq!(err.kind, ErrorKind::NotFound);

        let proj_dir = dir.path().join("repo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        host.open_project("main", &proj_dir).unwrap();
        assert_eq!(root(&host, "main", None).unwrap(), dunce::canonicalize(&proj_dir).unwrap());
        let outsider = root(&host, "main", Some(dir.path().join("other"))).unwrap_err();
        assert_eq!(outsider.kind, ErrorKind::Unavailable);
    }

    #[tokio::test]
    async fn refuses_gh_while_git_integration_is_off() {
        let dir = tempfile::tempdir().unwrap();
        let host = test_host(dir.path());
        let proj_dir = dir.path().join("repo");
        std::fs::create_dir_all(&proj_dir).unwrap();
        host.global_settings.set(SettingsScope::Global, "vcs.git.enabled", serde_json::json!(false)).unwrap();
        host.open_project("main", &proj_dir).unwrap();
        let err = root(&host, "main", None).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Unavailable);
        assert!(err.message.contains("Git integration is disabled"), "{}", err.message);
    }
}
