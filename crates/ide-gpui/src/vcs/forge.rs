//! Code hosting services (GitHub; GitLab beside it): the signed-in accounts and their access, the repositories an
//! account can clone and creating one to share a project. The Clone dialog has a tab per forge of [`all`], Share
//! Project takes one forge; pull or merge requests and CI stay with each forge's own views.
//!
//! Every call blocks (it runs a CLI or a request); callers run it off the UI thread.

mod github;

pub use github::GitHub;

use ide_core::IdeResult;
use std::sync::Arc;

/// A signed-in account of a forge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// The [`Forge::id`] it belongs to.
    pub forge: &'static str,
    pub host: String,
    pub login: String,
    /// The account the forge's own tool uses when none is chosen.
    pub active: bool,
    /// The id of an account signed in to in the IDE; `None` for one of the forge's own tool.
    pub own: Option<String>,
}

/// Environment that lets git authenticate as an account, for as long as this lives.
#[derive(Default)]
pub struct GitEnv {
    env: Vec<(String, String)>,
    _access: Option<Box<dyn std::any::Any + Send + Sync>>,
}

impl std::fmt::Debug for GitEnv {
    /// The names only: a value can be a ticket for the account.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.env.iter().map(|(name, _)| name)).finish()
    }
}

impl std::ops::Deref for GitEnv {
    type Target = [(String, String)];

    fn deref(&self) -> &Self::Target {
        &self.env
    }
}

impl From<Vec<(String, String)>> for GitEnv {
    fn from(env: Vec<(String, String)>) -> Self {
        Self { env, _access: None }
    }
}

impl From<ide_core::project_env::GitAccess> for GitEnv {
    fn from(access: ide_core::project_env::GitAccess) -> Self {
        let text = |s: std::ffi::OsString| s.to_string_lossy().into_owned();
        Self { env: access.env.into_iter().map(|(k, v)| (text(k), text(v))).collect(), _access: access.guard }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountStatus {
    Ready,
    /// The forge's tool is not installed.
    NotInstalled,
    /// The account is not signed in (or its token expired); the text says what to run.
    NotLoggedIn(String),
    /// Signed in, but the account cannot reach the repository.
    NoAccess(String),
    Error(String),
}

impl AccountStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Ready => "Signed in".into(),
            Self::NotInstalled => "Not installed".into(),
            Self::NotLoggedIn(_) => "Not signed in".into(),
            Self::NoAccess(repo) => format!("No access to {repo}"),
            Self::Error(e) => e.clone(),
        }
    }
}

/// A repository on a forge.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRepo {
    /// `owner/name` (GitLab: `group/subgroup/name`).
    pub full_name: String,
    pub description: Option<String>,
    pub private: bool,
    /// What `git clone` and `git remote add` take.
    pub clone_url: String,
    pub web_url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Public,
    Private,
    /// GitLab's internal projects.
    Internal,
}

/// Share Project: the repository to create.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewRepo {
    /// The organization or group; `None` for the account itself.
    pub owner: Option<String>,
    pub name: String,
    pub visibility: Visibility,
    pub description: String,
}

pub trait Forge: Send + Sync {
    /// `github`, `gitlab`.
    fn id(&self) -> &'static str;
    /// `GitHub`, `GitLab`.
    fn name(&self) -> &'static str;
    /// `owner/name` when `url` is a remote of this forge.
    fn repo_of_remote(&self, url: &str) -> Option<String>;
    /// What to run to sign in, for the hints of the views.
    fn sign_in_hint(&self) -> &'static str;
    fn accounts(&self) -> IdeResult<Vec<Account>>;
    /// Whether `account` works, and reaches `repo` (`owner/name`) when one is given.
    fn status(&self, account: &Account, repo: Option<&str>) -> AccountStatus;
    fn repositories(&self, account: &Account) -> IdeResult<Vec<RemoteRepo>>;
    /// Where the account can create a repository: its own login first, then its organizations or groups.
    fn owners(&self, account: &Account) -> IdeResult<Vec<String>>;
    fn repo_exists(&self, account: &Account, full_name: &str) -> IdeResult<bool>;
    fn create_repository(&self, account: &Account, repo: &NewRepo) -> IdeResult<RemoteRepo>;
    /// Environment for a `git clone` or `git push` of this forge's HTTPS URLs that authenticates as
    /// `account` instead of whoever the user's credential helper would answer as.
    fn git_env(&self, account: &Account) -> GitEnv {
        let _ = account;
        GitEnv::default()
    }
    /// What Share Project offers, the default first.
    fn visibilities(&self) -> &'static [Visibility] {
        &[Visibility::Private, Visibility::Public]
    }
}

/// The forges the views offer, in tab order.
pub fn all(host: &ide_host::Host) -> Vec<Arc<dyn Forge>> {
    vec![Arc::new(GitHub::new(host.github.clone()))]
}

/// Why `name` cannot name a new repository: the characters GitHub and GitLab both accept.
pub fn repo_name_problem(name: &str) -> Option<&'static str> {
    let n = name.trim();
    if n.is_empty() {
        return Some("Enter a repository name");
    }
    if n == "." || n == ".." || !n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        return Some("Use letters, digits, '-', '_' and '.' only");
    }
    None
}

/// The repository name a folder suggests: its name with anything a forge refuses replaced by `-`.
pub fn suggested_name(folder: &str) -> String {
    let name: String =
        folder.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '-' }).collect();
    name.trim_matches('-').to_owned()
}

#[cfg(test)]
mod tests {
    use super::{repo_name_problem, suggested_name};

    #[test]
    fn repository_names() {
        assert_eq!(repo_name_problem(" "), Some("Enter a repository name"));
        assert!(repo_name_problem("my app").is_some());
        assert!(repo_name_problem("..").is_some());
        assert_eq!(repo_name_problem("my-app_2.0"), None);
        assert_eq!(suggested_name("My Project (old)"), "My-Project--old");
    }
}
