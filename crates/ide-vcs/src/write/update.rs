//! Bringing branches up to their upstream.

use crate::api::Repo;
use crate::cli;
use crate::cli::run;
use crate::model::branch::{BranchUpdate, BranchUpdateStatus};
use crate::repo::gx;
use crate::write::push::{branch_upstream, check_local_branch, require_checked_out_branch};
use gix::bstr::ByteSlice;
use ide_core::error::ErrorKind;
use ide_core::workflow_settings::FetchTagsMode;
use ide_core::{CancellationToken, IdeError, IdeResult, IpcPath};

/// Fetches each remote once, then fast-forwards ref-only branches and checked-out worktrees.
pub(crate) fn update_branches(
    r: &Repo,
    branches: &[String],
    tags: FetchTagsMode,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<Vec<BranchUpdate>> {
    let mut fetched: Vec<(String, Result<(), String>)> = Vec::new();
    let mut out = Vec::with_capacity(branches.len());
    for branch in branches {
        check_local_branch(r, branch)?;
        let result = |status, message, worktree| BranchUpdate { branch: branch.clone(), status, message, worktree };
        let Some((remote, _)) = branch_upstream(r, branch) else {
            out.push(result(BranchUpdateStatus::NoUpstream, None, None));
            continue;
        };
        let fetch = match fetched.iter().find(|(name, _)| *name == remote) {
            Some((_, done)) => done.clone(),
            None => {
                let done = match fetch_for_update(r, &remote, tags, cancel, on_output) {
                    Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
                    done => done.map_err(|e| e.message),
                };
                fetched.push((remote, done.clone()));
                done
            }
        };
        let (status, message, worktree) = match fetch {
            Err(message) => (BranchUpdateStatus::Failed, Some(message), None),
            Ok(()) => match fast_forward(r, branch, cancel, on_output) {
                Ok(result) => result,
                Err(error) if error.kind == ErrorKind::Cancelled => return Err(error),
                Err(error) => (BranchUpdateStatus::Failed, Some(error.message), None),
            },
        };
        out.push(result(status, message, worktree));
    }
    Ok(out)
}

fn fast_forward(
    r: &Repo,
    branch: &str,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<(BranchUpdateStatus, Option<String>, Option<IpcPath>)> {
    let rev = |args: &[&str]| run(r.root(), args, None).ok().map(|o| o.stdout_str().trim().to_string());
    let ancestor = |a: &str, b: &str| {
        cli::run_raw(r.root(), &["merge-base", "--is-ancestor", a, b], None).is_ok_and(|o| o.code == Some(0))
    };
    let local = format!("refs/heads/{branch}");
    let tracked =
        rev(&["rev-parse", "--symbolic-full-name", &format!("{branch}@{{upstream}}")]).filter(|t| !t.is_empty());
    let target = tracked.as_deref().and_then(|t| rev(&["rev-parse", "-q", "--verify", &format!("{t}^{{commit}}")]));
    let (Some(tracked), Some(target), Some(tip)) = (tracked, target, rev(&["rev-parse", "-q", "--verify", &local]))
    else {
        return Ok((BranchUpdateStatus::Failed, Some(format!("the tracked branch of '{branch}' was not found")), None));
    };
    if tip == target || ancestor(&target, &tip) {
        return Ok((BranchUpdateStatus::UpToDate, None, None));
    }
    if !ancestor(&tip, &target) {
        return Ok((BranchUpdateStatus::NotFastForward, None, None));
    }

    let mut holders = r.worktrees()?.into_iter().filter(|worktree| worktree.branch.as_deref() == Some(branch));
    let holder = holders.next();
    if holders.next().is_some() {
        return Err(IdeError::invalid(format!("Branch '{branch}' is checked out in more than one worktree")));
    }
    let mut linked = None;
    if let Some(worktree) = holder.as_ref().filter(|worktree| worktree.prunable) {
        return Err(IdeError::invalid(format!(
            "Branch '{branch}' is checked out in a missing worktree at '{}'. Prune the worktree first.",
            worktree.path.0.display()
        )));
    }
    let updated = if let Some(worktree) = holder {
        let path = &worktree.path.0;
        let canonical = dunce::canonicalize(path)?;
        if canonical != dunce::canonicalize(r.root())? {
            let tree = gix::discover(path).map_err(gx)?;
            if tree.workdir().and_then(|root| dunce::canonicalize(root).ok()).as_deref() != Some(&canonical)
                || dunce::canonicalize(tree.common_dir())? != dunce::canonicalize(r.gix()?.common_dir())?
            {
                return Err(IdeError::invalid(format!(
                    "The worktree at '{}' no longer belongs to this repository",
                    path.display()
                )));
            }
            linked = Some(worktree.path.clone());
        }
        require_checked_out_branch(path, branch, cancel)
            .and_then(|()| cli::run_streaming(path, &["merge", "--ff-only", &target], cancel, on_output))
    } else {
        let refspec = format!("{tracked}:{local}");
        cli::run_streaming(r.root(), &["fetch", ".", &refspec], cancel, on_output)
    };
    match updated {
        Ok(()) => Ok((BranchUpdateStatus::Updated, None, linked)),
        Err(e) if e.kind == ErrorKind::Cancelled => Err(e),
        Err(e) => Ok((BranchUpdateStatus::Failed, Some(e.message), linked)),
    }
}

/// Update Project › Reset to the Remote Branch: fetches the current branch's tracked
/// branch and moves the branch to it, dropping local commits. Local changes are put
/// aside and brought back (an error with the conflicts left in place when they clash).
pub(crate) fn reset_to_upstream(
    r: &Repo,
    tags: FetchTagsMode,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    let head = run(r.root(), &["symbolic-ref", "-q", "--short", "HEAD"], None)
        .map_err(|_| IdeError::invalid("cannot reset: HEAD is detached"))?
        .stdout_str();
    let head = head.trim();
    let no_tracked =
        || IdeError::invalid(format!("no tracked branch configured for branch {head} or the branch doesn't exist"));
    let (remote, name) = branch_upstream(r, head).ok_or_else(no_tracked)?;
    fetch_for_update(r, &remote, tags, cancel, on_output)?;
    let tracked = format!("refs/remotes/{remote}/{name}");
    if run(r.root(), &["rev-parse", "-q", "--verify", &format!("{tracked}^{{commit}}")], None).is_err() {
        return Err(no_tracked());
    }
    crate::commit::preserve::around(r, "Local changes saved before reset", || {
        run(r.root(), &["reset", "-q", "--keep", &tracked], None).map(|_| ())
    })
}

fn fetch_for_update(
    r: &Repo,
    remote: &str,
    tags: FetchTagsMode,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    let mut args = vec!["fetch", "--progress"];
    args.extend(crate::remote::remotes::fetch_tag_args(tags, false));
    args.extend(["--", remote]);
    cli::run_streaming(r.root(), &args, cancel, on_output)
}

/// The remote the current branch pushes to (`origin`, or the only remote, by default).
/// The remote and ref HEAD's branch tracks when the ref has another name: a plain
/// `git push` refuses that under the default `push.default=simple`.
pub(super) fn renamed_upstream(r: &Repo) -> IdeResult<Option<(String, String)>> {
    let repo = r.gix()?;
    let Some(head) = repo.head_name().map_err(gx)? else { return Ok(None) };
    let direction = gix::remote::Direction::Fetch;
    let Some(Ok(merge)) = repo.branch_remote_ref_name(head.as_ref(), direction) else { return Ok(None) };
    if merge.as_ref() == head.as_ref() {
        return Ok(None);
    }
    let target = merge.as_bstr().to_str_lossy().into_owned();
    let short = head.as_ref().shorten().to_str_lossy().into_owned();
    Ok(repo
        .branch_remote_name(short.as_str(), direction)
        .map(|remote| (remote.as_bstr().to_str_lossy().into_owned(), target)))
}

pub(super) fn push_remote(r: &Repo) -> IdeResult<String> {
    let repo = r.gix()?;
    let from_branch = repo.head_name().map_err(gx)?.and_then(|head| {
        let short = head.as_ref().shorten().to_str_lossy().into_owned();
        repo.branch_remote_name(short.as_str(), gix::remote::Direction::Push)
            .map(|n| n.as_bstr().to_str_lossy().into_owned())
    });
    from_branch
        .or_else(|| {
            let names = repo.remote_names();
            if names.iter().any(|n| n.as_ref() as &[u8] == b"origin") {
                Some("origin".to_string())
            } else {
                names.iter().next().map(|n| n.to_string())
            }
        })
        .ok_or_else(|| IdeError::invalid("no remote configured"))
}
