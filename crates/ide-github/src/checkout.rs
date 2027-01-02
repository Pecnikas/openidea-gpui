//! Checking out a pull request with Git alone, whoever makes the API calls: the project's hooks and filters
//! run as in any other checkout and get no token.

use crate::repository::{RepoId, Target};
use crate::{Pages, parse, trusted_repo};
use ide_core::{CancellationToken, IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

/// The branch of a pull request, as far as checking it out needs it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrHead {
    pub number: u32,
    pub sha: String,
    pub branch: String,
    /// Who opened it from where: names the local branch when the plain name is taken.
    pub owner: Option<String>,
    /// The repository of the branch; `None` when it was deleted.
    pub repo: Option<RepoId>,
    /// The repository of the pull request, whose `refs/pull/<n>/head` it is as well.
    pub base: RepoId,
    pub default_branch: Option<String>,
    /// Addresses of `repo` (HTTPS, SSH) when the maintainers of `base` may push to the branch.
    pub push_to: Option<(String, String)>,
}

pub fn pull_request_head(target: &Target, number: u32) -> IdeResult<PrHead> {
    let text = target.call("GET", &format!("repos/{{owner}}/{{repo}}/pulls/{number}"), None, Pages::One)?;
    let pull: Value = parse(serde_json::from_str(&text))?;
    let text = |value: &Value| value.as_str().filter(|t| !t.is_empty()).map(str::to_owned);
    let (head, base) = (&pull["head"], target.repo()?.clone());
    let (Some(sha), Some(branch)) = (text(&head["sha"]), text(&head["ref"])) else {
        return Err(IdeError::not_found(format!("the branch of #{number} is unknown")));
    };
    let name = text(&head["repo"]["full_name"]);
    let repo = name.as_deref().and_then(|n| n.split_once('/')).map(|(owner, name)| RepoId {
        host: base.host.clone(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    });
    let push_to = (pull["maintainer_can_modify"] == true)
        .then(|| Some((text(&head["repo"]["clone_url"])?, text(&head["repo"]["ssh_url"])?)))
        .flatten();
    let default_branch = text(&pull["base"]["repo"]["default_branch"]);
    Ok(PrHead { number, sha, branch, owner: text(&head["user"]["login"]), repo, base, default_branch, push_to })
}

fn same(a: &RepoId, b: &RepoId) -> bool {
    a.host == b.host && a.full_name().eq_ignore_ascii_case(&b.full_name())
}

/// Fetches what is missing of `head` and switches to a local branch for it, as `gh pr checkout` does: the
/// branch keeps its name and tracks the one on the server; a fork's has the owner in front when the name means
/// something else here.
pub fn checkout_head(
    root: &Path,
    head: &PrHead,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    let repo = trusted_repo(root)?;
    let remotes = repo.remotes()?;
    let id = |url: &str| RepoId::of_remote(&ide_ssh::resolve_ssh_remote_url(url));
    let remote_of = |wanted: &RepoId| remotes.iter().find(|r| id(&r.url).is_some_and(|id| same(&id, wanted)));
    let base = remote_of(&head.base)
        .or_else(|| remotes.iter().find(|r| r.name == "origin"))
        .or(remotes.first())
        .ok_or_else(|| IdeError::invalid("the repository has no remotes"))?;
    let own = head.repo.as_ref().and_then(remote_of);
    let pull = format!("refs/pull/{}/head", head.number);
    if !repo.has_commit(&head.sha) {
        let (remote, refspec) = match own {
            Some(r) => (r, format!("+refs/heads/{0}:refs/remotes/{1}/{0}", head.branch, r.name)),
            None => (base, pull.clone()),
        };
        repo.fetch_refspecs(&remote.name, &[refspec], cancel, on_output)?;
        if !repo.has_commit(&head.sha) {
            let what = format!("commit {} of #{} could not be fetched", head.sha, head.number);
            return Err(IdeError::not_found(what));
        }
    }
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let branch_ref = format!("refs/heads/{}", head.branch);
    let ssh = !base.url.to_ascii_lowercase().starts_with("http");
    let pushes = head.push_to.as_ref().map(|(https, ssh_url)| if ssh { ssh_url.clone() } else { https.clone() });
    let (remote, upstream) = match (own, &pushes) {
        (Some(r), _) => (r.name.as_str(), branch_ref),
        (None, Some(url)) => (url.as_str(), branch_ref),
        (None, None) => (base.name.as_str(), pull),
    };
    let setting = |key: &str| repo.config_get(&format!("branch.{}.{key}", head.branch)).ok().flatten();
    let in_base = head.repo.as_ref().is_some_and(|r| same(r, &head.base));
    let taken = || {
        head.default_branch.as_deref() == Some(head.branch.as_str())
            || repo.has_commit(&format!("refs/heads/{}", head.branch))
                && (setting("remote").as_deref(), setting("merge").as_deref())
                    != (Some(remote), Some(upstream.as_str()))
    };
    let name = match &head.owner {
        Some(owner) if !in_base && taken() => format!("{owner}/{}", head.branch),
        _ => head.branch.clone(),
    };
    repo.switch_to_fetched(&name, &head.sha, (remote, &upstream))?;
    on_output(format!("Switched to branch '{name}'"));
    Ok(())
}
