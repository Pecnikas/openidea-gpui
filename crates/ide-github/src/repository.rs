//! Which GitHub repository a folder belongs to, and where its calls go.

use ide_core::error::ErrorKind;
use ide_core::project_env::{GitHubAccess, GitHubLogin, GitHubVia, TokenSource, github_access};
use ide_core::{IdeError, IdeResult};
use ide_vcs::{Remote, Repo};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const GITHUB_COM: &str = "github.com";

/// A repository and the server it is on.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepoId {
    /// `github.com`, `ghe.example.com`, with a port when it isn't the default one.
    pub host: String,
    pub owner: String,
    pub name: String,
}

impl RepoId {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// As gh's `--repo` takes it.
    pub(crate) fn with_host(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.name)
    }

    /// The repository a remote's URL names: HTTPS, SSH, git or `user@host:owner/name`, any letter case, with
    /// `www.` and `ssh.` in front of github.com. None for a path that isn't `owner/name`.
    pub fn of_remote(url: &str) -> Option<Self> {
        let url = url.trim();
        let (scheme, authority, path) = if let Some((scheme, rest)) = url.split_once("://") {
            let (authority, path) = rest.split_once('/')?;
            (scheme.to_ascii_lowercase(), authority, path)
        } else {
            let at = url.find([':', '/'])?;
            ("ssh".to_owned(), &url[..at], &url[at + 1..])
        };
        if !["https", "http", "ssh", "git"].contains(&scheme.as_str()) {
            return None;
        }
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h).to_ascii_lowercase();
        let (name, port) = match host.rsplit_once(':') {
            Some((name, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => (name, Some(port)),
            _ => (host.as_str(), None),
        };
        let bare = name.strip_prefix("www.").or_else(|| name.strip_prefix("ssh.")).unwrap_or(name);
        let name = if bare == GITHUB_COM { bare } else { name };
        // Only a web address says on which port the API is.
        let port = port
            .filter(|p| matches!((scheme.as_str(), *p), ("https", p) if p != "443") || scheme == "http" && *p != "80");
        let host = port.map_or_else(|| name.to_owned(), |p| format!("{name}:{p}"));
        if !crate::is_host(&host) {
            return None;
        }
        let path = path.trim_matches('/');
        let (owner, rest) = path.split_once('/')?;
        // A path below the repository (`/pull/3`) is GitHub's; elsewhere more parts mean GitLab's groups.
        let repo = match rest.split_once('/') {
            Some((repo, _)) if name == GITHUB_COM => repo,
            Some(_) => return None,
            None => rest,
        };
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        if owner.is_empty() || repo.is_empty() {
            return None;
        }
        Some(Self { host, owner: owner.to_owned(), name: repo.to_owned() })
    }

    /// `owner/name` or `host/owner/name`.
    fn of_name(name: &str, host: &str) -> Option<Self> {
        let parts: Vec<&str> = name.trim().split('/').collect();
        let (host, owner, name) = match parts.as_slice() {
            [owner, name] => (host, *owner, *name),
            [host, owner, name] => (*host, *owner, *name),
            _ => return None,
        };
        (!owner.is_empty() && !name.is_empty() && crate::is_host(host)).then(|| Self {
            host: host.to_ascii_lowercase(),
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }
}

/// What the remotes alone say about the project's repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    Repository(RepoId),
    /// A remote is on a server that may be a GitHub Enterprise one `gh` is signed in to; the repository to use
    /// when it isn't.
    AskGh(Option<RepoId>),
    Nothing,
}

/// Picks the repository the way `gh` does: the one the user chose with it (`remote.<name>.gh-resolved`), else
/// the first remote on a GitHub server, `upstream` before `github` before `origin`. `known`: a server the IDE
/// has an account of.
pub fn find(remotes: &[Remote], chosen: impl Fn(&str) -> Option<String>, known: impl Fn(&str) -> bool) -> Found {
    let mut remotes: Vec<&Remote> = remotes.iter().collect();
    remotes.sort_by_key(|r| match r.name.to_ascii_lowercase().as_str() {
        "upstream" => 0,
        "github" => 1,
        "origin" => 2,
        _ => 3,
    });
    let parsed: Vec<(&Remote, RepoId)> = remotes
        .into_iter()
        .filter_map(|r| Some((r, RepoId::of_remote(r.resolved_url.as_deref().unwrap_or(&r.url))?)))
        .collect();
    let github = |host: &str| host == GITHUB_COM || host.ends_with(".ghe.com") || known(host);
    for (remote, repo) in parsed.iter().filter(|(_, r)| github(&r.host)) {
        match chosen(&remote.name).as_deref() {
            Some("base") => return Found::Repository(repo.clone()),
            Some(name) => {
                if let Some(repo) = RepoId::of_name(name, &repo.host) {
                    return Found::Repository(repo);
                }
            }
            None => {}
        }
    }
    let first = parsed.iter().find(|(_, r)| github(&r.host)).map(|(_, r)| r.clone());
    match first {
        first if parsed.iter().any(|(_, r)| !github(&r.host)) => Found::AskGh(first),
        Some(repo) => Found::Repository(repo),
        None => Found::Nothing,
    }
}

/// The remotes of the repository at `root`, with the host aliases of `~/.ssh/config` resolved.
fn remotes(repo: &Repo) -> IdeResult<Vec<Remote>> {
    let mut remotes = repo.remotes()?;
    for r in &mut remotes {
        let resolved = ide_ssh::resolve_ssh_remote_url(&r.url);
        if resolved != r.url {
            r.resolved_url = Some(resolved);
        }
    }
    Ok(remotes)
}

fn no_remote() -> IdeError {
    // `classify_failure` reads this as `NotGitHub`, like gh's own words.
    IdeError::unavailable("none of the git remotes configured for this repository point to a known GitHub host")
}

/// The project's repository at `root`.
pub fn of_root(root: &Path, access: Option<&dyn GitHubAccess>) -> IdeResult<RepoId> {
    let repo = Repo::discover(root)?.ok_or_else(|| IdeError::unavailable("not a git repository"))?;
    let remotes = remotes(&repo)?;
    let known = |host: &str| {
        access.and_then(|a| a.login(host).ok().flatten()).is_some_and(|l| matches!(l.via, GitHubVia::Ide { .. }))
    };
    let chosen = |name: &str| repo.config_get(&format!("remote.{name}.gh-resolved")).ok().flatten();
    match find(&remotes, chosen, known) {
        Found::Repository(id) => Ok(id),
        Found::Nothing => Err(no_remote()),
        Found::AskGh(other) => match ask_gh(root, &remotes) {
            Ok(id) => Ok(id),
            Err(e) => other.ok_or(e),
        },
    }
}

/// gh knows which Enterprise servers it is signed in to. Its answer holds as long as the remotes.
fn ask_gh(root: &Path, remotes: &[Remote]) -> IdeResult<RepoId> {
    type Answer = (PathBuf, Vec<Remote>, RepoId);
    static ANSWERS: Mutex<Vec<Answer>> = Mutex::new(Vec::new());
    if let Some((_, _, id)) = ANSWERS.lock().iter().find(|(r, had, _)| r == root && had == remotes) {
        return Ok(id.clone());
    }
    if crate::gh_executable().is_none() {
        return Err(no_remote());
    }
    let text = crate::gh(root, None, &["repo", "view", "--json", "nameWithOwner,url"], None)?;
    let repo = crate::parse(crate::parse_repo(&text))?;
    let host = crate::url_host(&repo.url).unwrap_or(GITHUB_COM);
    let id = RepoId::of_name(&repo.name_with_owner, host).ok_or_else(no_remote)?;
    let mut answers = ANSWERS.lock();
    answers.retain(|(r, _, _)| r != root);
    answers.push((root.to_path_buf(), remotes.to_vec(), id.clone()));
    Ok(id)
}

pub(crate) enum Via {
    /// Through `gh`, with this account's token (github.com only), or as gh's own active account.
    Gh(Option<TokenSource>),
    Api(crate::api::Api),
}

impl Via {
    fn of(login: Option<GitHubLogin>, host: &str) -> IdeResult<Self> {
        let Some(login) = login else { return Ok(Via::Gh(None)) };
        Ok(match login.via {
            GitHubVia::Ide { server } => Via::Api(crate::api::Api::new(&server, login.token)?),
            GitHubVia::Cli => Via::Gh((host == GITHUB_COM).then_some(login.token)),
        })
    }
}

/// A server, usually one repository on it, and the account that calls it. Every call names the host: `gh` on
/// its own would take github.com.
pub struct Target {
    pub host: String,
    repo: Option<RepoId>,
    pub(crate) via: Via,
    /// Where `gh` runs: the project's environment applies there.
    pub(crate) root: PathBuf,
}

impl Target {
    /// The repository of the folder `root` as the account chosen for its project.
    pub fn of(root: &Path) -> IdeResult<Self> {
        let access = github_access(root);
        let repo = of_root(root, access.as_deref())?;
        Self::with(access, repo.host.clone(), Some(repo), root)
    }

    /// Calls to `host` as `login`, outside any project.
    pub fn as_login(host: &str, login: &GitHubLogin) -> IdeResult<Self> {
        let host = host.to_ascii_lowercase();
        let via = Via::of(Some(login.clone()), &host)?;
        Ok(Self { host, repo: None, via, root: std::env::temp_dir() })
    }

    /// Calls to `host` through `gh` as its own active account, outside any project.
    pub(crate) fn of_gh(host: &str) -> Self {
        Self { host: host.to_owned(), repo: None, via: Via::Gh(None), root: std::env::temp_dir() }
    }

    /// Calls to `host` that name their repository themselves.
    pub fn on_host(root: &Path, host: &str) -> IdeResult<Self> {
        Self::with(github_access(root), host.to_ascii_lowercase(), None, root)
    }

    /// `repo` as one of `access`'s accounts, for a project whose folder is on another machine. None: no account
    /// signed in to in the IDE serves it.
    pub fn here(access: Arc<dyn GitHubAccess>, repo: RepoId) -> IdeResult<Option<Self>> {
        let target = Self::with(Some(access), repo.host.clone(), Some(repo), Path::new(""))?;
        Ok(matches!(target.via, Via::Api(_)).then_some(target))
    }

    fn with(access: Option<Arc<dyn GitHubAccess>>, host: String, repo: Option<RepoId>, root: &Path) -> IdeResult<Self> {
        let login = access.map(|a| a.login(&host)).transpose()?.flatten();
        let via = Via::of(login, &host)?;
        Ok(Self { host, repo, via, root: root.to_path_buf() })
    }

    pub fn repo(&self) -> IdeResult<&RepoId> {
        self.repo.as_ref().ok_or_else(|| IdeError::new(ErrorKind::InvalidInput, "the call names no repository"))
    }

    /// Whether `gh` makes the calls.
    pub fn uses_gh(&self) -> bool {
        matches!(self.via, Via::Gh(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(host: &str, owner: &str, name: &str) -> Option<RepoId> {
        Some(RepoId { host: host.into(), owner: owner.into(), name: name.into() })
    }

    #[test]
    fn a_remote_names_its_host_and_repository() {
        let github = id("github.com", "o", "r");
        for url in [
            "org-123@github.com:o/r.git",
            "ssh://git@ssh.github.com:443/o/r.git",
            "ssh://git@github.com:22/o/r",
            "https://user:token@github.com/o/r.git",
            "https://www.github.com/o/r/pull/3",
            "HTTPS://GitHub.COM/o/r.git",
            "https://github.com:443/o/r",
            "github.com:o/r.git",
        ] {
            assert_eq!(RepoId::of_remote(url), github, "{url}");
        }
        assert_eq!(RepoId::of_remote("git@ghe.example.com:o/r.git"), id("ghe.example.com", "o", "r"));
        assert_eq!(RepoId::of_remote("https://ghe.example.com:8443/o/r"), id("ghe.example.com:8443", "o", "r"));
        assert_eq!(RepoId::of_remote("ssh://git@ghe.example.com:2222/o/r"), id("ghe.example.com", "o", "r"));
        for url in ["https://gitlab.com/a/b/c.git", "ftp://github.com/o/r", "https://github.com/o", "/srv/git/r.git"] {
            assert_eq!(RepoId::of_remote(url), None, "{url}");
        }
    }

    fn remote(name: &str, url: &str) -> Remote {
        Remote { name: name.into(), url: url.into(), resolved_url: None }
    }

    #[test]
    fn the_repository_is_the_one_gh_would_take() {
        let fork =
            [remote("origin", "git@github.com:me/app.git"), remote("upstream", "https://github.com/org/app.git")];
        let none = |_: &str| None;
        let org = Found::Repository(id("github.com", "org", "app").unwrap());
        let mine = Found::Repository(id("github.com", "me", "app").unwrap());
        assert_eq!(find(&fork, none, |_| false), org);
        assert_eq!(find(&fork, |n| (n == "origin").then(|| "base".into()), |_| false), mine);
        let named = find(&fork, |n| (n == "origin").then(|| "other/app".into()), |_| false);
        assert_eq!(named, Found::Repository(id("github.com", "other", "app").unwrap()));

        let enterprise = [remote("origin", "https://ghe.example.com/me/app.git")];
        assert_eq!(find(&enterprise, none, |_| false), Found::AskGh(None));
        let known = find(&enterprise, none, |h| h == "ghe.example.com");
        assert_eq!(known, Found::Repository(id("ghe.example.com", "me", "app").unwrap()));
        assert_eq!(find(&[remote("origin", "/srv/git/app.git")], none, |_| false), Found::Nothing);
    }
}
