//! Creating, deleting and renaming branches.

use super::check_rev;
use crate::api::Repo;
use crate::cli;
use crate::cli::run;
use crate::model::branch::{
    BranchCreation, BranchCreationOutcome, CheckoutMode, CheckoutOptions, CheckoutOutcome, DeletedBranch,
    UpstreamTracking,
};
use crate::model::rebase::HistoryTip;
use crate::repo::resolve;
use crate::write::checkout::{checkout_with, remote_branch_name, restore_head, switch_with};
use crate::write::push::check_local_branch;

use ide_core::{IdeError, IdeResult};

/// Creates `name` at `start` (default HEAD); a remote-tracking start point is tracked.
pub(crate) fn create_branch(
    r: &Repo,
    name: &str,
    start: Option<&str>,
    checkout: Option<&CheckoutOptions>,
    overwrite: bool,
    expected_tip: Option<&str>,
) -> IdeResult<BranchCreationOutcome> {
    let name = name.trim();
    let valid = !name.is_empty()
        && !name.starts_with('-')
        && name != "HEAD"
        && cli::run_raw(r.root(), &["check-ref-format", "--branch", name], None)?.code == Some(0);
    if !valid {
        return Err(IdeError::invalid(format!("'{name}' is not a valid branch name")));
    }
    let start = start.map(str::trim).filter(|s| !s.is_empty());
    let revision = check_rev(start.unwrap_or("HEAD"))?;
    let tip = run(r.root(), &["rev-parse", "--verify", &format!("{revision}^{{commit}}")], None)?
        .stdout_str()
        .trim()
        .to_string();
    let reference = format!("refs/heads/{name}");
    let previous_tip = if overwrite {
        let out = cli::run_raw(r.root(), &["rev-parse", "--verify", "-q", &reference], None)?;
        (out.code == Some(0)).then(|| out.stdout_str().trim().to_string())
    } else {
        None
    };
    if expected_tip.is_some() && previous_tip.as_deref() != expected_tip {
        return Err(branch_creation_changed(name));
    }
    // Git before 2.44 lets `switch -C` move a branch another worktree has checked out.
    if previous_tip.is_some()
        && checkout.is_some_and(|o| !o.ignore_other_worktrees)
        && r.branch_info()?.head.as_deref() != Some(name)
        && let Some(tree) = r.worktrees()?.into_iter().find(|t| t.branch.as_deref() == Some(name) && !t.prunable)
    {
        let checkout = CheckoutOutcome::CheckedOutInWorktree { branch: name.to_owned(), path: tree.path.0 };
        return Ok(BranchCreationOutcome { checkout, created: None });
    }
    let no_track = previous_tip.is_some() || start.is_some_and(|s| renamed_remote_start(r, name, s));
    let mut args = match (checkout.is_some(), overwrite) {
        (true, false) => vec!["switch", "-c", name],
        (true, true) => vec!["switch", "-C", name],
        (false, false) => vec!["branch"],
        (false, true) => vec!["branch", "--force"],
    };
    if no_track {
        args.push("--no-track");
    }
    if checkout.is_none() {
        args.extend(["--", name]);
    }
    args.extend(start);
    let checkout = match checkout {
        Some(options) => switch_with(r, name, args, options)?,
        None => {
            run(r.root(), &args, None)?;
            CheckoutOutcome::Done
        }
    };
    let created = checkout.switched().then_some(BranchCreation { tip, previous_tip });
    Ok(BranchCreationOutcome { checkout, created })
}

fn branch_creation_changed(name: &str) -> IdeError {
    IdeError::invalid(format!("Branch '{name}' changed during branch creation"))
}

pub(crate) fn undo_branch_creation(
    r: &Repo,
    name: &str,
    created: &BranchCreation,
    previous_head: Option<&HistoryTip>,
) -> IdeResult<()> {
    check_local_branch(r, name)?;
    let reference = format!("refs/heads/{name}");
    let tip = run(r.root(), &["rev-parse", "--verify", &reference], None)?.stdout_str();
    if tip.trim() != created.tip {
        return Err(branch_creation_changed(name));
    }
    if let Some(before) = previous_head {
        let current = r.branch_info()?;
        if current.head.as_deref() != Some(name)
            || current.head_commit.as_deref() != Some(created.tip.as_str())
            || current.operation.is_some()
        {
            return Err(branch_creation_changed(name));
        }
        if before.branch.as_deref() == Some(name) {
            if created.previous_tip.as_deref() != Some(before.commit.as_str()) {
                return Err(branch_creation_changed(name));
            }
            return restore_head(r, &before.commit, &created.tip, before.branch.as_deref());
        }
        let rev = check_rev(before.branch.as_deref().unwrap_or(&before.commit))?;
        if let Some(branch) = &before.branch {
            check_local_branch(r, branch)?;
        }
        let options = CheckoutOptions { mode: CheckoutMode::Smart, ..Default::default() };
        if !matches!(checkout_with(r, rev, false, &options)?, CheckoutOutcome::Done) {
            return Err(IdeError::invalid("Could not check out the previous branch"));
        }
    }
    if let Some(previous) = &created.previous_tip {
        if r.worktrees()?.iter().any(|tree| tree.branch.as_deref() == Some(name)) {
            return Err(branch_creation_changed(name));
        }
        let previous = check_rev(previous)?;
        let expected = check_rev(&created.tip)?;
        run(r.root(), &["update-ref", "-m", "undo branch creation", &reference, previous, expected], None)?;
        Ok(())
    } else {
        // Git checks all worktrees and clears the tracking config it may have added.
        if run(r.root(), &["rev-parse", "--verify", &reference], None)?.stdout_str().trim() != created.tip {
            return Err(branch_creation_changed(name));
        }
        delete_branch(r, name, true)
    }
}

/// Whether `start` is a remote-tracking branch with another name than the new branch
/// `name`. Git would make it the upstream, so pushing the new branch would go to the
/// start branch (`feature` from `origin/main` pushes to `main`); such a branch is left
/// without upstream and gets its own one on the first push. A remote branch under the
/// same name stays tracked.
pub(crate) fn renamed_remote_start(r: &Repo, name: &str, start: &str) -> bool {
    let Ok(out) = cli::run_raw(r.root(), &["rev-parse", "--verify", "--quiet", "--symbolic-full-name", start], None)
    else {
        return false;
    };
    let full = out.stdout_str().trim().to_string();
    let Some(rest) = full.strip_prefix("refs/remotes/").filter(|_| out.code == Some(0)) else { return false };
    let Ok(repo) = r.gix() else { return false };
    remote_branch_name(&repo, rest).is_some_and(|branch| branch != name)
}

pub(crate) fn delete_branch(r: &Repo, branch: &str, force: bool) -> IdeResult<()> {
    run(r.root(), &["branch", if force { "-D" } else { "-d" }, "--", branch], None).map(|_| ())
}

fn branch_deletion_receipt(r: &Repo, branch: &str) -> IdeResult<(DeletedBranch, Option<String>)> {
    check_local_branch(r, branch)?;
    let tip = run(r.root(), &["rev-parse", "--verify", "-q", &format!("refs/heads/{branch}^{{commit}}")], None)?
        .stdout_str()
        .trim()
        .to_string();
    let out = run(
        r.root(),
        &[
            "for-each-ref",
            "--format=%(upstream:short)%09%(upstream)%09%(upstream:remotename)%09%(upstream:remoteref)",
            &format!("refs/heads/{branch}"),
        ],
        None,
    )?;
    let output = out.stdout_str();
    let mut fields = output.trim_end_matches(['\r', '\n']).split('\t');
    let upstream = fields.next().filter(|name| !name.is_empty()).map(str::to_owned);
    let full_ref = fields.next().filter(|name| !name.is_empty()).map(str::to_owned);
    let remote = fields.next().filter(|name| !name.is_empty() && *name != ".");
    let remote_branch = fields.next().and_then(|name| name.strip_prefix("refs/heads/"));
    let remote_upstream = remote
        .zip(remote_branch)
        .map(|(remote, branch)| UpstreamTracking { remote: remote.to_owned(), branch: branch.to_owned() });
    Ok((
        DeletedBranch { name: branch.to_owned(), tip, upstream, remote_upstream, unmerged_base: None, unmerged: false },
        full_ref,
    ))
}

pub(crate) fn delete_branch_restorable(
    r: &Repo,
    branch: &str,
    expected: Option<(&str, &str)>,
) -> IdeResult<DeletedBranch> {
    let (mut deleted, upstream_ref) = branch_deletion_receipt(r, branch)?;
    if let Some((tip, upstream)) = expected
        && (deleted.tip != tip
            || deleted
                .remote_upstream
                .as_ref()
                .is_none_or(|tracking| format!("{}/{}", tracking.remote, tracking.branch) != upstream))
    {
        return Err(IdeError::invalid(format!("Tracking branch '{branch}' changed before it could be deleted")));
    }
    let out = cli::run_raw(r.root(), &["branch", "-d", "--", branch], None)?;
    deleted.unmerged = match out.code {
        Some(0) => false,
        _ if String::from_utf8_lossy(&out.stderr).contains("not fully merged") => {
            let repo = r.gix()?;
            deleted.unmerged_base = upstream_ref
                .as_deref()
                .and_then(|upstream| resolve(&repo, upstream).ok())
                .or_else(|| repo.head_id().ok().map(|id| id.detach()))
                .map(|id| id.to_string());
            run(r.root(), &["branch", "-D", "--", branch], None)?;
            true
        }
        code => return Err(cli::failure(&["branch"], &out.stderr, &out.stdout, code)),
    };
    Ok(deleted)
}

pub(crate) fn delete_merged_branch(r: &Repo, branch: &str, expected_tip: &str) -> IdeResult<DeletedBranch> {
    let (deleted, _) = branch_deletion_receipt(r, branch)?;
    if deleted.tip != expected_tip {
        return Err(IdeError::invalid(format!("Branch '{branch}' changed since the merge")));
    }
    // ':' cannot name a remote. With no upstream, Git checks HEAD for reachability
    // and still refuses to delete branches in use by any worktree.
    // The environment form accepts '=' in a branch name, which '-c key=value' splits.
    let index = std::env::var("GIT_CONFIG_COUNT").ok().and_then(|count| count.parse::<u32>().ok()).unwrap_or(0);
    let key = format!("branch.{branch}.remote");
    let count = index.saturating_add(1).to_string();
    cli::run_env(
        r.root(),
        &["branch", "-d", "--", branch],
        None,
        &[
            ("GIT_CONFIG_COUNT", count.as_ref()),
            (&format!("GIT_CONFIG_KEY_{index}"), key.as_ref()),
            (&format!("GIT_CONFIG_VALUE_{index}"), ":".as_ref()),
        ],
    )?;
    Ok(deleted)
}

pub(crate) fn restore_branch(r: &Repo, deleted: &DeletedBranch) -> IdeResult<()> {
    let tip = check_rev(&deleted.tip)?;
    run(r.root(), &["branch", "--", &deleted.name, tip], None)?;
    if let Some(tracking) = &deleted.remote_upstream {
        // Keep the configured upstream even if its remote-tracking ref was pruned.
        let remote_key = format!("branch.{}.remote", deleted.name);
        let merge_key = format!("branch.{}.merge", deleted.name);
        let merge = format!("refs/heads/{}", tracking.branch);
        run(r.root(), &["config", "--local", "--replace-all", "--", &remote_key, &tracking.remote], None)?;
        run(r.root(), &["config", "--local", "--replace-all", "--", &merge_key, &merge], None)?;
    } else if let Some(upstream) = &deleted.upstream {
        let target = format!("--set-upstream-to={upstream}");
        run(r.root(), &["branch", &target, "--", &deleted.name], None)?;
    }
    Ok(())
}

/// `unset_upstream` drops the tracking that `git branch -m` moves to the new name.
pub(crate) fn rename_branch(r: &Repo, from: &str, to: &str, unset_upstream: bool) -> IdeResult<()> {
    let to = to.trim();
    if to.is_empty() {
        return Err(IdeError::invalid("branch name is empty"));
    }
    if from == to {
        check_local_branch(r, from)?;
    } else {
        run(r.root(), &["branch", "-m", "--", from, to], None)?;
    }
    if unset_upstream {
        let args = ["branch", "--unset-upstream", "--", to];
        let out = cli::run_raw(r.root(), &args, None)?;
        let no_upstream = format!("fatal: branch '{to}' has no upstream information");
        if out.code != Some(0) && !String::from_utf8_lossy(&out.stderr).lines().any(|line| line == no_upstream) {
            let mut error = cli::failure(&args, &out.stderr, &out.stdout, out.code);
            if from != to {
                error.message =
                    format!("Renamed branch '{from}' to '{to}', but could not unset its upstream: {}", error.message);
            }
            return Err(error);
        }
    }
    Ok(())
}

/// The short name of a full branch ref (`refs/heads/x`, `refs/remotes/origin/x`) when it
/// names that same branch: git writes the name it is given into the merge message and the
/// reflog. A name a tag shares stays a full ref, the case IDEA also passes in full.
pub(crate) fn unambiguous_branch_name<'a>(r: &Repo, rev: &'a str) -> &'a str {
    let Some(short) = rev.strip_prefix("refs/heads/").or_else(|| rev.strip_prefix("refs/remotes/")) else {
        return rev;
    };
    // An ambiguous name prints nothing (git reports it on stderr).
    let full = cli::run_raw(r.root(), &["rev-parse", "--verify", "-q", "--symbolic-full-name", short], None);
    match full {
        Ok(out) if out.code == Some(0) && out.stdout_str().trim() == rev => short,
        _ => rev,
    }
}
