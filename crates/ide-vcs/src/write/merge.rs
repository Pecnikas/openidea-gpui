//! Merging and rebasing.

use super::check_rev;
use crate::api::Repo;
use crate::cli;
use crate::cli::run;
use crate::commit::manage::{MergeOptions, MergeOutcome};
use crate::model::rebase::{BranchRebasePlan, CheckoutRebasePlan, HistoryTip};
use crate::repo::{gx, resolve};
use crate::write::branch::unambiguous_branch_name;
use crate::write::checkout::listed_files;
use crate::write::index::unmerged_paths;

use ide_core::{CancellationToken, IdeError, IdeResult};

/// Local changes are stashed and restored around the merge (IDEA's "save local changes").
pub(crate) fn merge(r: &Repo, branch: &str) -> IdeResult<()> {
    let branch = unambiguous_branch_name(r, check_rev(branch)?);
    crate::commit::preserve::around(r, "Local changes saved before merge", || {
        run(r.root(), &["merge", "--no-edit", branch], None).map(|_| ())
    })
}

pub(crate) fn merge_attempt(r: &Repo, args: &[&str], options: &MergeOptions, smart: bool) -> IdeResult<MergeOutcome> {
    let attempt = || {
        let out = cli::run_raw(r.root(), args, None)?;
        let stdout = out.stdout_str();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let conflicts = stdout
            .lines()
            .chain(stderr.lines())
            .any(|line| line.starts_with("CONFLICT (") || line.contains("Applying autostash resulted in conflicts"));
        if conflicts && !unmerged_paths(r)?.is_empty() {
            return Ok(MergeOutcome::Conflicts);
        }
        if out.code == Some(0) {
            if stdout.lines().chain(stderr.lines()).any(|line| {
                matches!(
                    line.trim_end_matches('.'),
                    "Already up to date" | "Already up-to-date" | "Already up to date. (nothing to squash)"
                )
            }) {
                return Ok(MergeOutcome::AlreadyUpToDate);
            }
            if options.squash {
                return Ok(MergeOutcome::Squashed);
            }
            if options.no_commit && r.operation()?.as_deref() == Some("merge") {
                return Ok(MergeOutcome::ReadyToCommit);
            }
            return Ok(MergeOutcome::Done);
        }
        if let Some(files) = merge_overwritten_files(r, &stderr)? {
            return Ok(MergeOutcome::LocalChanges { files });
        }
        Err(cli::failure(args, &out.stderr, &out.stdout, out.code))
    };
    if !smart {
        return attempt();
    }
    crate::commit::preserve::save(r, "Local changes saved before merge")?;
    let result = attempt();
    if matches!(result, Ok(MergeOutcome::Conflicts)) {
        return result;
    }
    let restored = crate::commit::preserve::restore(r);
    let value = match result {
        Ok(value) => value,
        Err(error) => return crate::commit::preserve::with_restored(Err(error), restored),
    };
    if let Err(error) = restored {
        if !unmerged_paths(r)?.is_empty() {
            return Ok(MergeOutcome::Conflicts);
        }
        return Err(error);
    }
    Ok(value)
}

fn merge_overwritten_files(r: &Repo, stderr: &str) -> IdeResult<Option<Vec<String>>> {
    const HEADER: &str = "local changes to the following files would be overwritten by merge";
    let mut files = listed_files(stderr, HEADER).unwrap_or_default();
    // The three-way strategy prints an undelimited list of staged paths, some of which may contain spaces.
    if stderr
        .lines()
        .zip(stderr.lines().skip(1))
        .any(|(header, line)| header.contains(HEADER) && line.starts_with("  "))
    {
        let staged = run(r.root(), &["diff", "--cached", "--name-only", "-z", "--no-renames", "--"], None)?;
        files.extend(staged.stdout_str().split_terminator('\0').map(ToOwned::to_owned));
        files.sort_unstable();
        files.dedup();
    }
    Ok((!files.is_empty()).then_some(files))
}

pub(crate) fn rebase(r: &Repo, onto: &str) -> IdeResult<()> {
    let onto = unambiguous_branch_name(r, check_rev(onto)?);
    crate::commit::preserve::around(r, "Local changes saved before rebase", || {
        run(r.root(), &["rebase", onto], None).map(|_| ())
    })
}

pub(crate) fn rebase_branch(
    r: &Repo,
    plan: &BranchRebasePlan,
    cancel: &CancellationToken,
    out: &dyn Fn(String),
) -> IdeResult<HistoryTip> {
    let target = check_rev(&plan.target)?;
    let check = || {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        if r.operation()?.is_some() || !unmerged_paths(r)?.is_empty() {
            return Err(IdeError::invalid("finish the Git operation or resolve the conflicts before rebasing"));
        }
        let (branch, commit) = r.head()?;
        if branch.is_none() || branch != plan.head.branch || commit.as_deref() != Some(plan.head.commit.as_str()) {
            return Err(IdeError::invalid("The current branch changed before rebase"));
        }
        if Some(resolve(&r.gix()?, target)?) != gix::ObjectId::from_hex(plan.onto.as_bytes()).ok() {
            return Err(IdeError::invalid("The target branch changed before rebase"));
        }
        Ok(())
    };
    check()?;
    crate::commit::preserve::around(r, "Local changes saved before rebase", || {
        check()?;
        cli::run_streaming(r.root(), &["rebase", unambiguous_branch_name(r, target)], cancel, out)?;
        completed_rebase(r, plan.head.branch.as_deref())
    })
}

fn completed_rebase(r: &Repo, expected: Option<&str>) -> IdeResult<HistoryTip> {
    if r.operation()?.as_deref() == Some("rebase") {
        return Err(IdeError::invalid("Rebase paused"));
    }
    let (branch, commit) = r.head()?;
    if branch.as_deref() == expected
        && let Some(commit) = commit
    {
        return Ok(HistoryTip { branch, commit });
    }
    Err(IdeError::invalid("The current branch changed during rebase"))
}

pub(crate) fn checkout_rebase(
    r: &Repo,
    plan: &CheckoutRebasePlan,
    cancel: &CancellationToken,
    out: &dyn Fn(String),
) -> IdeResult<HistoryTip> {
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    let branch = check_rev(&plan.branch)?;
    run(r.root(), &["check-ref-format", &format!("refs/heads/{branch}")], None)?;
    if plan.base.branch.as_deref() == Some(branch) {
        return Err(IdeError::invalid("check out another branch to rebase it onto the current branch"));
    }
    if r.operation()?.is_some() || !unmerged_paths(r)?.is_empty() {
        return Err(IdeError::invalid("finish the Git operation or resolve the conflicts before rebasing"));
    }
    if let Some(tree) = r.worktrees()?.into_iter().find(|tree| tree.branch.as_deref() == Some(branch) && !tree.prunable)
    {
        return Err(IdeError::invalid(format!("branch '{branch}' is checked out at {}", tree.path.0.display())));
    }

    check_checkout_rebase_refs(r, plan, branch)?;
    crate::commit::preserve::around(r, "Local changes saved before rebase", || {
        check_checkout_rebase_refs(r, plan, branch)?;
        if let Some(remote) = &plan.remote
            && (plan.branch_tip.is_none() || remote.drop_local_commits)
        {
            let start = format!("refs/remotes/{}", remote.name);
            let create = if plan.branch_tip.is_some() { "-C" } else { "-c" };
            cli::run_streaming(r.root(), &["switch", create, branch, &start], cancel, out)?;
            cli::run_streaming(r.root(), &["rebase", &plan.base.commit], cancel, out)?;
        } else {
            cli::run_streaming(r.root(), &["rebase", &plan.base.commit, branch], cancel, out)?;
        }
        completed_rebase(r, Some(branch))
    })
}

fn check_checkout_rebase_refs(r: &Repo, plan: &CheckoutRebasePlan, branch: &str) -> IdeResult<()> {
    let repo = r.gix()?;
    let (head, oid) = crate::repo::refs::head(&repo)?;
    let changed = || IdeError::invalid("a branch changed since checkout and rebase was requested; try again");
    if head != plan.base.branch || oid.as_deref() != Some(plan.base.commit.as_str()) {
        return Err(changed());
    }
    let mut local = repo.try_find_reference(format!("refs/heads/{branch}").as_str()).map_err(gx)?;
    let local_tip =
        local.as_mut().map(|reference| reference.peel_to_id().map(|id| id.to_string())).transpose().map_err(gx)?;
    if local_tip != plan.branch_tip {
        return Err(changed());
    }
    let Some(remote) = &plan.remote else {
        return local_tip.map(|_| ()).ok_or_else(changed);
    };
    let mut tracking =
        repo.try_find_reference(format!("refs/remotes/{}", remote.name).as_str()).map_err(gx)?.ok_or_else(changed)?;
    if gix::ObjectId::from_hex(remote.commit.as_bytes()).ok() != Some(tracking.peel_to_id().map_err(gx)?.detach()) {
        return Err(changed());
    }
    if let Some(local) = local
        && crate::repo::refs::upstream_of(&repo, local.name()).is_some_and(|(upstream, _)| upstream != remote.name)
    {
        return Err(IdeError::invalid(format!("branch '{branch}' tracks a different remote branch")));
    }
    Ok(())
}
