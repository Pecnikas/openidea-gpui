//! A GitHub account, independent of any project: its repositories for "Get from Version Control" › GitHub, and
//! where it can create one.

use crate::repository::Target;
use crate::{GITHUB_COM, GhAvailability, Pages, classify_failure, gh, gh_executable, parse};
use ide_core::IdeResult;
use ide_core::error::ErrorKind;
use serde::{Deserialize, Serialize};

/// A repository of the signed-in account (owned, collaborator, or organization member).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GhAccountRepo {
    /// `owner/name`.
    pub name_with_owner: String,
    pub description: Option<String>,
    pub private: bool,
    pub fork: bool,
    pub archived: bool,
    /// What `git clone` takes: HTTPS, or SSH when gh's `git_protocol` is `ssh`.
    pub clone_url: String,
}

/// The account's repositories, or why they can't be listed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum GhAccountRepos {
    Ready {
        login: String,
        repos: Vec<GhAccountRepo>,
    },
    /// No `gh` executable was found.
    NotInstalled,
    /// `gh auth login` has not been run (or the token expired).
    NotLoggedIn {
        message: String,
    },
    Error {
        message: String,
    },
}

#[derive(Deserialize)]
struct RestRepo {
    full_name: String,
    description: Option<String>,
    #[serde(default)]
    private: bool,
    #[serde(default)]
    fork: bool,
    #[serde(default)]
    archived: bool,
    clone_url: String,
    ssh_url: String,
}

impl RestRepo {
    fn into_repo(self, ssh: bool) -> GhAccountRepo {
        GhAccountRepo {
            name_with_owner: self.full_name,
            description: self.description.filter(|d| !d.trim().is_empty()),
            private: self.private,
            fork: self.fork,
            archived: self.archived,
            clone_url: if ssh { self.ssh_url } else { self.clone_url },
        }
    }
}

/// `gh api --paginate --slurp user/repos` output: one array per page.
pub fn parse_account_repos(slurped: &str, ssh: bool) -> Result<Vec<GhAccountRepo>, serde_json::Error> {
    let pages: Vec<Vec<RestRepo>> = serde_json::from_str(slurped)?;
    Ok(pages.into_iter().flatten().map(|r| r.into_repo(ssh)).collect())
}

/// The login of the account the target's calls run as.
pub fn signed_in_user(target: &Target) -> IdeResult<String> {
    let user: serde_json::Value = parse(serde_json::from_str(&target.call("GET", "user", None, Pages::One)?))?;
    Ok(user["login"].as_str().unwrap_or_default().to_owned())
}

/// The account's repositories, most recently pushed first; `ssh`: with SSH addresses to clone from.
pub fn repositories(target: &Target, ssh: bool) -> IdeResult<Vec<GhAccountRepo>> {
    let path = "user/repos?per_page=100&sort=pushed&affiliation=owner,collaborator,organization_member";
    parse(parse_account_repos(&target.call("GET", path, None, Pages::Listed)?, ssh))
}

/// Whether the GitHub CLI clones from `host` over SSH.
pub fn gh_clones_over_ssh(host: &str) -> bool {
    let dir = std::env::temp_dir();
    gh(&dir, None, &["config", "get", "git_protocol", "--host", host], None).is_ok_and(|p| p.trim() == "ssh")
}

/// The organizations of the account.
pub fn organizations(target: &Target) -> IdeResult<Vec<String>> {
    #[derive(Deserialize)]
    struct Organization {
        login: String,
    }
    let pages = target.call("GET", "user/orgs?per_page=100", None, Pages::Listed)?;
    let pages: Vec<Vec<Organization>> = parse(serde_json::from_str(&pages))?;
    Ok(pages.into_iter().flatten().map(|o| o.login).collect())
}

/// Whether the account can see `owner/name`.
pub fn repository_exists(target: &Target, full_name: &str) -> IdeResult<bool> {
    match target.call("GET", &format!("repos/{full_name}"), None, Pages::One) {
        Ok(_) => Ok(true),
        Err(e) if e.kind == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// A repository to create.
#[derive(Clone, Debug)]
pub struct NewRepository {
    /// The organization; `None`: the account itself.
    pub organization: Option<String>,
    pub name: String,
    pub description: String,
    pub private: bool,
}

pub fn create_repository(target: &Target, new: &NewRepository) -> IdeResult<GhAccountRepo> {
    let path = match &new.organization {
        Some(org) => format!("orgs/{org}/repos"),
        None => "user/repos".to_owned(),
    };
    let body = serde_json::json!({ "name": new.name, "description": new.description, "private": new.private });
    let answer = target.call("POST", &path, Some(&body.to_string()), Pages::One)?;
    parse(serde_json::from_str::<RestRepo>(&answer)).map(|r| r.into_repo(false))
}

/// Lists the repositories of the account gh is signed in to, most recently pushed first.
pub fn account_repositories() -> GhAccountRepos {
    if gh_executable().is_none() {
        return GhAccountRepos::NotInstalled;
    }
    let read = || {
        let target = Target::of_gh(GITHUB_COM);
        let login = signed_in_user(&target)?;
        Ok(GhAccountRepos::Ready { login, repos: repositories(&target, gh_clones_over_ssh(GITHUB_COM))? })
    };
    read().unwrap_or_else(|e: ide_core::IdeError| match classify_failure(&e.message) {
        GhAvailability::NotLoggedIn { message } => GhAccountRepos::NotLoggedIn { message },
        _ => GhAccountRepos::Error { message: e.message },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_page_and_picks_the_configured_protocol() {
        let pages = r#"[
          [{"full_name":"me/app","description":"An app","private":true,"fork":false,"archived":false,
            "clone_url":"https://github.com/me/app.git","ssh_url":"git@github.com:me/app.git"}],
          [{"full_name":"org/lib","description":"","fork":true,
            "clone_url":"https://github.com/org/lib.git","ssh_url":"git@github.com:org/lib.git"}]
        ]"#;
        let https = parse_account_repos(pages, false).unwrap();
        assert_eq!(
            https,
            vec![
                GhAccountRepo {
                    name_with_owner: "me/app".into(),
                    description: Some("An app".into()),
                    private: true,
                    fork: false,
                    archived: false,
                    clone_url: "https://github.com/me/app.git".into(),
                },
                GhAccountRepo {
                    name_with_owner: "org/lib".into(),
                    description: None,
                    private: false,
                    fork: true,
                    archived: false,
                    clone_url: "https://github.com/org/lib.git".into(),
                },
            ]
        );
        let ssh = parse_account_repos(pages, true).unwrap();
        assert_eq!(ssh[1].clone_url, "git@github.com:org/lib.git");
        assert!(parse_account_repos("[]", false).unwrap().is_empty());
    }
}
