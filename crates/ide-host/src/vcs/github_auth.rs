//! Which GitHub account a project uses for the IDE's GitHub operations.
//!
//! Each project may pin a login in `vcs.github.account` (`.openidea/settings.toml`) or leave it empty
//! (`Automatic`). An account signed in to in the IDE ([`GitHubAccounts`]) wins over one of the GitHub CLI with the
//! same login. `Automatic` takes the IDE's account for the server of the repository, else it leaves `gh` to its own
//! active account; opening a project makes no GitHub API calls either way. When the user inspects GitHub settings
//! or Pull Requests with multiple `gh` keyring accounts, OpenIDEA probes the repository remote (`owner/repo`) to
//! suggest a matching non-active account ("Use <login> for this project").
//!
//! The choice goes to [`ide_core::project_env`] (for both `project.root` and `.worktrees`) as a [`GitHubAccess`]
//! that looks a token up for each call: the IDE's GitHub calls and git commands authenticate with it. Processes of
//! the project (runs, tests, terminals) get nothing of it.

use crate::Project;
use crate::github_accounts::GitHubAccounts;
use ide_agent::GhAuthAccount;
use ide_core::cli_process::{CliTool, Decoding};
use ide_core::project_env::{GitAccess, GitHubAccess, GitHubLogin, GitHubVia, TokenSource};
use ide_core::{CancellationToken, IdeError, IdeResult, gh_token};
use ide_github::GITHUB_COM;
use ide_ssh::askpass::{ScopedPassword, ServerPassword};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

const GH_TOOL: CliTool = CliTool::new("gh", Decoding::Utf8Lossy);
const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const CACHE_TTL: Duration = Duration::from_secs(10 * 60);

/// GitHub accounts available on this machine and which one applies to the project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GhProjectAccountStatus {
    pub gh_installed: bool,
    /// Accounts of the GitHub CLI.
    pub accounts: Vec<GhAuthAccount>,
    /// Value of `vcs.github.account` (`""` = Automatic).
    pub configured_account: String,
    /// Account login in use. An unavailable pinned login has no effective account.
    pub effective_account: Option<String>,
    /// Non-active `gh` account with access to this project's GitHub remote when `configured_account` is empty.
    pub suggested_account: Option<String>,
}

#[derive(Clone)]
struct CachedAutoAccount {
    login: Option<String>,
    at: Instant,
}

type AutoCacheMap = HashMap<(String, Vec<String>), CachedAutoAccount>;
static AUTO_CACHE: LazyLock<Mutex<AutoCacheMap>> = LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) fn is_valid_github_login(login: &str) -> bool {
    ide_vcs::is_github_login(login)
}

fn find_gh_executable() -> Option<PathBuf> {
    ide_core::tool_path::find_gh_executable()
}

fn clean_gh_command(program: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(std::env::temp_dir())
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env("CLICOLOR", "0");
    // Strip ambient tokens by setting empty then removing after `prepare`: `CliTool::run` calls
    // `ide_core::process::prepare`, which skips keys already present in `cmd.get_envs()`.
    for key in gh_token::AMBIENT_TOKENS {
        cmd.env_remove(key);
    }
    cmd
}

/// The token of a GitHub CLI account on github.com, asked for anew each time; `None`: it is not signed in.
fn gh_token_for_account(program: &Path, login: &str) -> IdeResult<Option<String>> {
    if !is_valid_github_login(login) {
        return Ok(None);
    }
    gh_token::read(program, GITHUB_COM, Some(login), gh_token::WAIT, &CancellationToken::new())
}

/// An account of the GitHub CLI on github.com.
pub fn cli_login(program: PathBuf, login: &str) -> GitHubLogin {
    let name = login.to_owned();
    let token: TokenSource =
        Arc::new(move |_| gh_token_for_account(&program, &name)?.ok_or_else(|| not_signed_in(&name)));
    GitHubLogin { login: login.to_owned(), via: GitHubVia::Cli, token }
}

fn not_signed_in(login: &str) -> IdeError {
    IdeError::unavailable(format!(
        "The GitHub account {login} chosen for this project is not signed in. Sign in to it or choose another one in \
         Git \u{203a} GitHub Accounts\u{2026}"
    ))
}

/// The accounts for a project that chose `configured` (empty: Automatic).
struct ProjectAccess {
    accounts: Arc<GitHubAccounts>,
    configured: String,
    gh: Option<PathBuf>,
}

/// The accounts for a project that chose the login `configured` (empty: Automatic).
pub fn access(accounts: &Arc<GitHubAccounts>, configured: &str) -> Arc<dyn GitHubAccess> {
    let configured = configured.trim().to_owned();
    Arc::new(ProjectAccess { accounts: accounts.clone(), configured, gh: find_gh_executable() })
}

impl ProjectAccess {
    /// The IDE's account for `host`. The project's choice is a login on github.com; on another server it only
    /// prefers the account with that name.
    fn own(&self, host: &str) -> Option<crate::github_accounts::GitHubAccount> {
        let chosen = Some(self.configured.as_str()).filter(|c| !c.is_empty());
        let found = self.accounts.serving(host, chosen);
        if chosen.is_none() || host.eq_ignore_ascii_case(GITHUB_COM) {
            return found;
        }
        found.or_else(|| self.accounts.serving(host, None))
    }
}

impl GitHubAccess for ProjectAccess {
    fn key(&self) -> String {
        format!(
            "{:p} {} {}",
            Arc::as_ptr(&self.accounts),
            self.configured,
            self.gh.as_deref().unwrap_or(Path::new("")).display()
        )
    }

    fn login(&self, host: &str) -> IdeResult<Option<GitHubLogin>> {
        if let Some(account) = self.own(host) {
            return Ok(Some(self.accounts.login_of(&account)));
        }
        if self.configured.is_empty() || !host.eq_ignore_ascii_case(GITHUB_COM) {
            return Ok(None);
        }
        match &self.gh {
            Some(gh) => Ok(Some(cli_login(gh.clone(), &self.configured))),
            None => Err(not_signed_in(&self.configured)),
        }
    }

    fn git(&self) -> GitAccess {
        let mut hosts: Vec<String> = self.accounts.accounts().iter().map(|a| a.host().to_owned()).collect();
        hosts.push(GITHUB_COM.to_owned());
        hosts.sort();
        hosts.dedup();
        let own: Vec<_> = hosts.iter().filter_map(|host| self.own(host)).collect();
        let mut config = Vec::new();
        if !self.configured.is_empty() && !own.iter().any(|a| a.host() == GITHUB_COM) {
            config = match &self.gh {
                Some(gh) => ide_vcs::github_credential_config(gh, &self.configured),
                None => Vec::new(),
            };
            if config.is_empty() {
                config = ide_vcs::github_unavailable_config();
            }
        }
        git_access(&self.accounts, &own, config)
    }
}

/// What lets one git command authenticate as `account` and nobody else of its server.
pub fn git_as(accounts: &Arc<GitHubAccounts>, account: &crate::github_accounts::GitHubAccount) -> GitAccess {
    git_access(accounts, std::slice::from_ref(account), Vec::new())
}

/// The tokens themselves stay out of git's environment: it gets a ticket that the askpass helper redeems when
/// git's transport asks, and that ends with the command.
fn git_access(
    accounts: &Arc<GitHubAccounts>,
    own: &[crate::github_accounts::GitHubAccount],
    mut config: Vec<(String, String)>,
) -> GitAccess {
    let mut access = GitAccess::default();
    if !own.is_empty() {
        let mut servers = Vec::new();
        for account in own {
            let server = &account.server;
            // An empty helper clears the user's own: it would answer as somebody else, and store this token.
            config.push((format!("credential.{server}.helper"), String::new()));
            config.push((format!("credential.{server}.useHttpPath"), "true".into()));
            config.push((format!("credential.{server}.username"), account.login.clone()));
            let token = accounts.login_of(account).token;
            let password = Arc::new(move || {
                token(None).inspect_err(|e| tracing::warn!("git gets no GitHub token: {}", e.message)).ok()
            });
            let prefix = format!("{server}/");
            servers.push(ServerPassword { prefix, user: account.login.clone(), password });
        }
        #[cfg(target_os = "linux")]
        let ticket = ScopedPassword::servers(servers, transports(own));
        #[cfg(not(target_os = "linux"))]
        let ticket = ScopedPassword::servers(servers);
        let (key, value) = ticket.env();
        access.env.push((key.into(), value.into()));
        access.guard = Some(Box::new(ticket));
    }
    access.env.extend(ide_vcs::git_config_env(config).into_iter().map(|(k, v)| (k.into(), v.into())));
    access
}

/// The programs that may redeem a ticket: git's HTTP transport and Git LFS.
#[cfg(target_os = "linux")]
fn transports(own: &[crate::github_accounts::GitHubAccount]) -> Vec<PathBuf> {
    let plain = own.iter().any(|a| a.server.starts_with("http://"));
    let http = [Some(true), plain.then_some(false)].into_iter().flatten();
    http.filter_map(|https| ide_vcs::git_http_transport(https).inspect_err(|e| tracing::warn!("{}", e.message)).ok())
        .chain(ide_vcs::git_lfs_program())
        .collect()
}

/// Access level of an account for a specific `owner/repo` on `github.com`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum RepoAccess {
    None = 0,
    Read = 1,
    Push = 2,
}

fn probe_repo_access(program: &Path, token: &str, owner: &str, name: &str) -> RepoAccess {
    let endpoint = format!("repos/{owner}/{name}");
    let mut cmd =
        clean_gh_command(program, &["api", "--hostname", "github.com", &endpoint, "--jq", ".permissions.push"]);
    cmd.env("GH_TOKEN", token);
    let Ok(out) = GH_TOOL.run(cmd, PROBE_TIMEOUT, None) else {
        return RepoAccess::None;
    };
    if !out.success {
        return RepoAccess::None;
    }
    if out.stdout.trim() == "true" { RepoAccess::Push } else { RepoAccess::Read }
}

fn pick_best_account(candidates: &[(GhAuthAccount, RepoAccess)]) -> Option<(&GhAuthAccount, bool)> {
    let active_access =
        candidates.iter().find(|(a, _)| a.active).map(|(_, access)| *access).unwrap_or(RepoAccess::None);
    // Prefer higher RepoAccess; break ties in favor of the globally active account.
    let (best, best_access) = candidates.iter().max_by_key(|(acc, access)| (*access, acc.active))?;
    if *best_access == RepoAccess::None {
        // Nobody could reach the repo (offline or SSO required): keep the active account.
        return candidates.iter().find(|(a, _)| a.active).or_else(|| candidates.first()).map(|(a, _)| (a, false));
    }
    let auto_detected = !best.active && *best_access > active_access;
    Some((best, auto_detected))
}

/// `(owner, repo)` of a github.com remote URL ([`ide_github::RepoId::of_remote`]).
pub fn parse_github_owner_repo(url: &str) -> Option<(String, String)> {
    ide_github::RepoId::of_remote(url).filter(|id| id.host == GITHUB_COM).map(|id| (id.owner, id.name))
}

fn primary_github_repo(project: &Project) -> Option<(String, String)> {
    let repos = project.repos();
    let mut ordered = Vec::new();
    if let Some(primary) = repos.primary() {
        ordered.push(primary);
    }
    for repo in repos.all() {
        if ordered.first().is_none_or(|p| p.root() != repo.root()) {
            ordered.push(repo);
        }
    }
    for repo in ordered {
        let Ok(mut remotes) = repo.remotes() else { continue };
        remotes.sort_by_key(|r| r.name != "origin");
        for remote in remotes {
            let url = remote.resolved_url.as_deref().unwrap_or(&remote.url);
            if let Some(coords) = parse_github_owner_repo(url) {
                return Some(coords);
            }
        }
    }
    None
}

fn auto_detect_account(program: &Path, accounts: &[GhAuthAccount], owner: &str, repo: &str) -> Option<(String, bool)> {
    // Fast path: the repository owner matches one of the signed-in accounts directly.
    if let Some(matched) = accounts.iter().find(|a| a.login.eq_ignore_ascii_case(owner)) {
        return Some((matched.login.clone(), !matched.active));
    }
    let key_repo = format!("{}/{}", owner.to_ascii_lowercase(), repo.to_ascii_lowercase());
    let key_logins: Vec<String> = accounts.iter().map(|a| format!("{}:{}", a.login, a.active)).collect();
    let cache_key = (key_repo, key_logins);
    if let Some(cached) = AUTO_CACHE.lock().get(&cache_key).cloned()
        && cached.at.elapsed() < CACHE_TTL
    {
        if let Some(login) = cached.login {
            let is_active = accounts.iter().any(|a| a.login == login && a.active);
            return Some((login, !is_active));
        }
        return None;
    }

    let tokens: Vec<(GhAuthAccount, Option<String>)> =
        accounts.iter().map(|acc| (acc.clone(), gh_token_for_account(program, &acc.login).ok().flatten())).collect();
    let results: Vec<(GhAuthAccount, RepoAccess)> = std::thread::scope(|s| {
        let handles: Vec<_> = tokens
            .into_iter()
            .map(|(acc, token)| {
                s.spawn(move || {
                    let access = match token {
                        Some(tok) => probe_repo_access(program, &tok, owner, repo),
                        None => RepoAccess::None,
                    };
                    (acc, access)
                })
            })
            .collect();
        handles.into_iter().filter_map(|h| h.join().ok()).collect()
    });
    let picked = pick_best_account(&results).map(|(acc, auto)| (acc.login.clone(), auto));
    AUTO_CACHE
        .lock()
        .insert(cache_key, CachedAutoAccount { login: picked.as_ref().map(|(l, _)| l.clone()), at: Instant::now() });
    picked
}

/// Resolves global status when no project is open.
pub fn global_status(own: &GitHubAccounts, configured_account: String) -> GhProjectAccountStatus {
    let configured_account = configured_account.trim().to_owned();
    let (gh_installed, accounts) = ide_agent::gh_authenticated_accounts();
    let effective_account = effective(own, &accounts, &configured_account);
    GhProjectAccountStatus { gh_installed, accounts, configured_account, effective_account, suggested_account: None }
}

/// The login github.com is called as.
fn effective(own: &GitHubAccounts, accounts: &[GhAuthAccount], configured: &str) -> Option<String> {
    let chosen = Some(configured).filter(|c| !c.is_empty());
    if let Some(account) = own.serving(GITHUB_COM, chosen) {
        return Some(account.login);
    }
    let found = match chosen {
        Some(login) => accounts.iter().find(|a| a.login.eq_ignore_ascii_case(login)),
        None => accounts.iter().find(|a| a.active).or_else(|| accounts.first()),
    };
    found.map(|a| a.login.clone())
}

/// Held while a project's account is stored: every settings change applies it on a thread of its own.
static APPLYING: Mutex<()> = Mutex::new(());

/// Gives [`ide_core::project_env`] the accounts for the project's `vcs.github.account` setting, without asking
/// `gh` or the network: each call looks its token up itself.
pub fn apply_to_project(accounts: &Arc<GitHubAccounts>, project: &Project) {
    let _applying = APPLYING.lock();
    if project.light || !project.is_trusted() {
        return remove_project_env(project);
    }
    let access = access(accounts, &project.settings.effective().vcs.github.account);
    ide_core::project_env::set_github_access(&project.root, Some(access.clone()));
    ide_core::project_env::set_github_access(project.agents.worktrees_dir(), Some(access));
}

/// Applies the project's explicit account setting and returns the full account status,
/// probing the project's GitHub remote to suggest a matching non-active `gh` account when
/// `vcs.github.account` is `Automatic` (`""`) and multiple `gh` accounts are signed in.
pub fn project_status(own: &Arc<GitHubAccounts>, project: &Project) -> GhProjectAccountStatus {
    let configured_account = project.settings.effective().vcs.github.account.trim().to_owned();
    if project.light || !project.is_trusted() {
        clear_project_env(project);
        return GhProjectAccountStatus { configured_account, ..GhProjectAccountStatus::default() };
    }
    apply_to_project(own, project);
    let Some(program) = find_gh_executable() else {
        let effective_account = effective(own, &[], &configured_account);
        return GhProjectAccountStatus { configured_account, effective_account, ..GhProjectAccountStatus::default() };
    };
    let (gh_installed, accounts) = ide_agent::gh_authenticated_accounts();
    let effective_account = effective(own, &accounts, &configured_account);
    let suggested_account =
        if configured_account.is_empty() && accounts.len() >= 2 && own.serving(GITHUB_COM, None).is_none() {
            primary_github_repo(project)
                .and_then(|(owner, repo)| auto_detect_account(&program, &accounts, &owner, &repo))
                .and_then(|(login, non_active_match)| non_active_match.then_some(login))
        } else {
            None
        };

    GhProjectAccountStatus { gh_installed, accounts, configured_account, effective_account, suggested_account }
}

pub fn clear_project_env(project: &Project) {
    let _applying = APPLYING.lock();
    remove_project_env(project);
}

fn remove_project_env(project: &Project) {
    ide_core::project_env::remove_all(&project.root);
    ide_core::project_env::remove_all(project.agents.worktrees_dir());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_owner_repo_across_https_ssh_and_scp_remotes() {
        assert_eq!(
            parse_github_owner_repo("https://github.com/Pecnikas/openidea-gpui.git"),
            Some(("Pecnikas".into(), "openidea-gpui".into()))
        );
        assert_eq!(
            parse_github_owner_repo("git@github.com:acme-corp/payments.git"),
            Some(("acme-corp".into(), "payments".into()))
        );
        assert_eq!(parse_github_owner_repo("ssh://git@github.com/alice/demo/"), Some(("alice".into(), "demo".into())));
        assert_eq!(parse_github_owner_repo("https://gitlab.com/foo/bar.git"), None);
    }

    #[test]
    fn parses_every_github_remote_form_the_web_version_knows() {
        let want = Some(("o".to_owned(), "r".to_owned()));
        for url in [
            "org-123@github.com:o/r.git",
            "git@github.com:o/r",
            "ssh://git@ssh.github.com:443/o/r.git",
            "ssh://git@github.com:22/o/r",
            "ssh://github.com/o/r/",
            "https://user:token@github.com/o/r.git",
            "https://www.github.com/o/r",
            "HTTPS://GitHub.COM/o/r.git",
            "git://github.com/o/r.git",
            "  https://github.com/o/r.git \n",
            "github.com:o/r.git",
        ] {
            assert_eq!(parse_github_owner_repo(url), want, "{url}");
        }
        for url in [
            "https://ghe.example.com/o/r",
            "git@gitlab.com:o/r.git",
            "https://github.com.evil.com/o/r",
            "ftp://github.com/o/r",
            "https://github.com/o",
        ] {
            assert_eq!(parse_github_owner_repo(url), None, "{url}");
        }
    }

    #[test]
    fn validates_github_logins_against_flag_injection() {
        assert!(is_valid_github_login("alice"));
        assert!(is_valid_github_login("alice-work"));
        assert!(is_valid_github_login("l0ng-ai"));
        assert!(!is_valid_github_login(""));
        assert!(!is_valid_github_login("--hostname"));
        assert!(!is_valid_github_login("bad space"));
    }

    #[test]
    fn picks_account_with_push_or_private_access_and_preserves_active_on_ties() {
        let personal = GhAuthAccount { login: "alice".into(), active: true };
        let work = GhAuthAccount { login: "alice-work".into(), active: false };

        // Private org repo: personal gets 404 (None), work gets Push -> auto-detects work.
        let private_org = vec![(personal.clone(), RepoAccess::None), (work.clone(), RepoAccess::Push)];
        let (picked, auto) = pick_best_account(&private_org).unwrap();
        assert_eq!(picked.login, "alice-work");
        assert!(auto);

        // Public org repo: personal gets Read, work gets Push -> auto-detects work.
        let public_org = vec![(personal.clone(), RepoAccess::Read), (work.clone(), RepoAccess::Push)];
        let (picked, auto) = pick_best_account(&public_org).unwrap();
        assert_eq!(picked.login, "alice-work");
        assert!(auto);

        // Third-party public repo: both get Read -> keeps active personal account without auto flag.
        let oss = vec![(personal.clone(), RepoAccess::Read), (work.clone(), RepoAccess::Read)];
        let (picked, auto) = pick_best_account(&oss).unwrap();
        assert_eq!(picked.login, "alice");
        assert!(!auto);
    }
}
