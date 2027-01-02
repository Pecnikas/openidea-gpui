//! GitHub with the accounts signed in to in the IDE and those of the `gh` CLI. An account's calls run with that
//! account's token, so a choice never changes gh's own active account.

use super::{Account, AccountStatus, Forge, GitEnv, NewRepo, RemoteRepo, Visibility};
use ide_core::error::ErrorKind;
use ide_core::project_env::GitHubLogin;
use ide_core::{IdeError, IdeResult};
use ide_github::{GITHUB_COM, GhAccountRepo, GhAvailability, RepoId, Target};
use ide_host::github_accounts::GitHubAccounts;
use ide_host::github_auth;
use std::sync::Arc;

pub struct GitHub {
    own: Arc<GitHubAccounts>,
}

const NO_GH: &str = "gh executable not found; install the GitHub CLI";

impl GitHub {
    pub fn new(own: Arc<GitHubAccounts>) -> Self {
        Self { own }
    }

    /// The accounts of this machine: the IDE's own, then those of `gh` that are no second way to one of them.
    pub fn merge(own: &GitHubAccounts, cli: &[ide_agent::GhAuthAccount]) -> Vec<Account> {
        let mut accounts: Vec<Account> = own
            .accounts()
            .into_iter()
            .map(|a| Account {
                forge: "github",
                host: a.host().to_owned(),
                login: a.login.clone(),
                active: false,
                own: Some(a.id),
            })
            .collect();
        for a in cli {
            if !accounts.iter().any(|o| o.host == GITHUB_COM && o.login.eq_ignore_ascii_case(&a.login)) {
                let (host, login) = (GITHUB_COM.to_owned(), a.login.clone());
                accounts.push(Account { forge: "github", host, login, active: a.active, own: None });
            }
        }
        accounts
    }

    fn login(&self, account: &Account) -> IdeResult<GitHubLogin> {
        if let Some(id) = &account.own {
            let account = self.own.account(id).ok_or_else(|| IdeError::not_found("the GitHub account was removed"))?;
            return Ok(self.own.login_of(&account));
        }
        let gh = ide_core::tool_path::find_gh_executable().ok_or_else(|| IdeError::unavailable(NO_GH))?;
        Ok(github_auth::cli_login(gh, &account.login))
    }

    fn target(&self, account: &Account) -> IdeResult<Target> {
        Target::as_login(&account.host, &self.login(account)?)
    }
}

fn remote_repo(account: &Account, r: GhAccountRepo) -> RemoteRepo {
    RemoteRepo {
        web_url: format!("https://{}/{}", account.host, r.name_with_owner),
        full_name: r.name_with_owner,
        description: r.description,
        private: r.private,
        clone_url: r.clone_url,
    }
}

impl Forge for GitHub {
    fn id(&self) -> &'static str {
        "github"
    }

    fn name(&self) -> &'static str {
        "GitHub"
    }

    fn repo_of_remote(&self, url: &str) -> Option<String> {
        let id = RepoId::of_remote(url)?;
        let known = id.host == GITHUB_COM || self.own.accounts().iter().any(|a| a.host() == id.host);
        known.then(|| id.full_name())
    }

    fn sign_in_hint(&self) -> &'static str {
        "Log in in Git \u{203a} GitHub Accounts\u{2026}, or run `gh auth login` in a terminal"
    }

    fn accounts(&self) -> IdeResult<Vec<Account>> {
        let status = github_auth::global_status(&self.own, String::new());
        let accounts = Self::merge(&self.own, &status.accounts);
        if accounts.is_empty() && !status.gh_installed {
            return Err(IdeError::unavailable(format!("No GitHub account. {}", self.sign_in_hint())));
        }
        Ok(accounts)
    }

    fn status(&self, account: &Account, repo: Option<&str>) -> AccountStatus {
        let target = match self.target(account) {
            Ok(target) => target,
            Err(e) if e.message == NO_GH => return AccountStatus::NotInstalled,
            Err(e) => return AccountStatus::NotLoggedIn(e.message),
        };
        let answer = match repo {
            None => ide_github::signed_in_user(&target).map(|_| true),
            Some(repo) => ide_github::repository_exists(&target, repo),
        };
        match (answer, repo) {
            (Ok(true), _) => AccountStatus::Ready,
            (Ok(false), repo) => AccountStatus::NoAccess(repo.unwrap_or_default().to_owned()),
            (Err(e), Some(repo)) if e.message.contains("HTTP 403") => AccountStatus::NoAccess(repo.to_owned()),
            (Err(e), _) => match ide_github::classify_failure(&e.message) {
                GhAvailability::NotLoggedIn { message } => AccountStatus::NotLoggedIn(message),
                _ if e.kind == ErrorKind::Unavailable => AccountStatus::NotLoggedIn(e.message),
                _ => AccountStatus::Error(e.message),
            },
        }
    }

    fn repositories(&self, account: &Account) -> IdeResult<Vec<RemoteRepo>> {
        // The IDE's own accounts authenticate over HTTPS.
        let ssh = account.own.is_none() && ide_github::gh_clones_over_ssh(&account.host);
        let list = ide_github::repositories(&self.target(account)?, ssh)?;
        Ok(list.into_iter().map(|r| remote_repo(account, r)).collect())
    }

    fn owners(&self, account: &Account) -> IdeResult<Vec<String>> {
        let organizations = ide_github::organizations(&self.target(account)?)?;
        Ok(std::iter::once(account.login.clone()).chain(organizations).collect())
    }

    fn repo_exists(&self, account: &Account, full_name: &str) -> IdeResult<bool> {
        ide_github::repository_exists(&self.target(account)?, full_name)
    }

    fn create_repository(&self, account: &Account, new: &NewRepo) -> IdeResult<RemoteRepo> {
        let repo = ide_github::NewRepository {
            organization: new.owner.clone().filter(|owner| *owner != account.login),
            name: new.name.trim().to_owned(),
            description: new.description.trim().to_owned(),
            private: new.visibility != Visibility::Public,
        };
        let created = ide_github::create_repository(&self.target(account)?, &repo)?;
        Ok(remote_repo(account, created))
    }

    fn git_env(&self, account: &Account) -> GitEnv {
        if let Some(own) = account.own.as_ref().and_then(|id| self.own.account(id)) {
            return github_auth::git_as(&self.own, &own).into();
        }
        if account.host != GITHUB_COM {
            return GitEnv::default();
        }
        let config = ide_core::tool_path::find_gh_executable()
            .filter(|_| account.own.is_none())
            .map(|gh| ide_vcs::github_credential_config(&gh, &account.login))
            .filter(|config| !config.is_empty())
            .unwrap_or_else(ide_vcs::github_unavailable_config);
        ide_vcs::git_config_env(config).into()
    }
}
