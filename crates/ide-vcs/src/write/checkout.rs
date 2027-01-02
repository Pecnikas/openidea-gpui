//! Switching branches, and what stands in the way.

use super::check_rev;
use crate::api::Repo;
use crate::cli;
use crate::cli::run;
use crate::model::branch::{CheckoutMode, CheckoutOptions, CheckoutOutcome, DivergedLocal};
use crate::model::rebase::HistoryTip;
use crate::repo::{gx, resolve};
use crate::write::branch::unambiguous_branch_name;
use crate::write::index::unmerged_paths;
use crate::write::push::check_local_branch;

use ide_core::{IdeError, IdeResult};
use std::collections::BTreeSet;

pub(crate) fn checkout(r: &Repo, branch: &str, create: bool) -> IdeResult<()> {
    let branch = branch.trim();
    if branch.is_empty() {
        return Err(IdeError::invalid("branch name is empty"));
    }
    if create {
        return run(r.root(), &["switch", "-c", branch], None).map(|_| ());
    }
    let repo = r.gix()?;
    let local = format!("refs/heads/{branch}");
    if repo.try_find_reference(local.as_str()).map_err(gx)?.is_some() {
        return run(r.root(), &["switch", branch], None).map(|_| ());
    }
    let remote_ref = format!("refs/remotes/{branch}");
    if repo.try_find_reference(remote_ref.as_str()).map_err(gx)?.is_some()
        && let Some((_, name)) = branch.split_once('/')
    {
        let local = format!("refs/heads/{name}");
        if repo.try_find_reference(local.as_str()).map_err(gx)?.is_some() {
            return run(r.root(), &["switch", name], None).map(|_| ());
        }
        return run(r.root(), &["switch", "-c", name, "--track", branch], None).map(|_| ());
    }
    // A tag or commit: detached HEAD.
    resolve(&repo, branch)?;
    run(r.root(), &["switch", "--detach", branch], None).map(|_| ())
}

/// What a checkout of `branch` runs.
enum SwitchPlan {
    Switch {
        args: Vec<String>,
        target: String,
    },
    /// `git rebase <remote> <local>`.
    Rebase {
        local: String,
        remote: String,
    },
    Ahead {
        local: String,
        remote: String,
    },
}

fn switch_plan(r: &Repo, branch: &str, create: bool, diverged: Option<DivergedLocal>) -> IdeResult<SwitchPlan> {
    let switch = |args: &[&str], target: String| SwitchPlan::Switch {
        args: args.iter().map(|s| s.to_string()).collect(),
        target,
    };
    if create {
        return Ok(switch(&["switch", "-c", branch], "HEAD".into()));
    }
    let repo = r.gix()?;
    let detached = || Ok(switch(&["switch", "--detach", branch], resolve(&repo, branch)?.to_string()));
    // Revision expressions such as `HEAD~1` are not branch names.
    let candidate = format!("refs/heads/{branch}");
    if <&gix::refs::FullNameRef>::try_from(candidate.as_str()).is_err() {
        return detached();
    }
    let exists = |name: &str| repo.try_find_reference(name).map_err(gx).map(|r| r.is_some());
    let qualified = branch.starts_with("refs/");
    let local_name = branch.strip_prefix("refs/heads/");
    if let Some(name) = local_name.or_else(|| (!qualified).then_some(branch)) {
        let local = format!("refs/heads/{name}");
        if exists(&local)? {
            return Ok(switch(&["switch", "--no-guess", check_rev(name)?], local));
        }
        if local_name.is_some() {
            return Err(IdeError::not_found(format!("unknown revision {branch}")));
        }
    }
    let remote_name = branch.strip_prefix("refs/remotes/");
    if let Some(remote) = remote_name.or_else(|| (!qualified).then_some(branch)) {
        let remote_ref = format!("refs/remotes/{remote}");
        if exists(&remote_ref)?
            && let Some(name) = remote_branch_name(&repo, remote)
        {
            let name = check_rev(name)?;
            if !exists(&format!("refs/heads/{name}"))? {
                return Ok(switch(&["switch", "-c", name, "--track", &remote_ref], remote_ref.clone()));
            }
            // A local namesake with its own commits needs the user's choice.
            let range = format!("{remote_ref}..refs/heads/{name}");
            let ahead = run(r.root(), &["rev-list", "--count", &range], None)?.stdout_str().trim() != "0";
            return Ok(match (ahead, diverged) {
                (true, None) => SwitchPlan::Ahead { local: name.to_owned(), remote: remote.to_owned() },
                (true, Some(DivergedLocal::Rebase)) => SwitchPlan::Rebase {
                    local: name.to_owned(),
                    remote: unambiguous_branch_name(r, &remote_ref).to_owned(),
                },
                _ => switch(&["switch", "-C", name, "--track", &remote_ref], remote_ref.clone()),
            });
        }
        if remote_name.is_some() {
            return Err(IdeError::not_found(format!("unknown revision {branch}")));
        }
    }
    detached()
}

pub(super) fn remote_branch_name<'a>(repo: &gix::Repository, remote_ref: &'a str) -> Option<&'a str> {
    repo.remote_names()
        .iter()
        .filter_map(|remote| remote_ref.strip_prefix(&format!("{remote}/")))
        .min_by_key(|name| name.len())
        .or_else(|| remote_ref.split_once('/').map(|(_, name)| name))
}

pub(crate) fn checkout_affected_files(r: &Repo, branch: &str) -> IdeResult<Vec<String>> {
    let branch = check_rev(branch.trim())?;
    let SwitchPlan::Switch { target, .. } = switch_plan(r, branch, false, None)? else { return Ok(Vec::new()) };
    if !r.has_head()? || r.operation()?.is_some() {
        return Ok(Vec::new());
    }
    // The dry run leaves the index and worktree alone, but reports only the first failure.
    let dry = cli::run_raw(r.root(), &["read-tree", "--dry-run", "-m", "-u", "HEAD", &target], None)?;
    if dry.code == Some(0) {
        return Ok(Vec::new());
    }
    affected_tree_files(r, "HEAD", &target, false)
}

pub(crate) fn merge_affected_files(r: &Repo, branch: &str) -> IdeResult<Vec<String>> {
    if r.operation()?.is_some() {
        return Ok(Vec::new());
    }
    let branch = check_rev(branch.trim())?;
    let Some(head) = r.head()?.1 else { return Ok(Vec::new()) };
    let target = resolve(&r.gix()?, branch)?.to_string();
    let Some(base) = r.merge_base(&head, &target)? else { return Ok(Vec::new()) };
    if base == target {
        return Ok(Vec::new());
    }
    // A three-way merge can also refuse staged edits even on paths unchanged by the incoming branch.
    affected_tree_files(r, &base, &target, base != head)
}

fn affected_tree_files(r: &Repo, base: &str, target: &str, include_staged: bool) -> IdeResult<Vec<String>> {
    let changed = run(r.root(), &["diff", "--name-only", "-z", "--no-renames", base, target, "--"], None)?;
    let changed = changed.stdout_str();
    let changed: BTreeSet<_> = changed.split_terminator('\0').collect();
    let dirty = run(
        r.root(),
        &["--no-optional-locks", "status", "--porcelain=v1", "-z", "--untracked-files=no", "--no-renames"],
        None,
    )?;
    let dirty = dirty.stdout_str();
    let affected = dirty.split_terminator('\0').filter_map(|entry| {
        let path = entry.get(3..)?;
        if include_staged && !entry.starts_with(' ') {
            return Some(path.to_owned());
        }
        let prefix = format!("{path}/");
        let incoming = changed.contains(path)
            || path.match_indices('/').any(|(i, _)| changed.contains(&path[..i]))
            || changed.range(prefix.as_str()..).next().is_some_and(|changed| changed.starts_with(&prefix));
        incoming.then(|| path.to_owned())
    });
    Ok(affected.collect())
}

/// Files git refuses to overwrite with local changes, from its error message.
fn overwritten_files(stderr: &str) -> Option<Vec<String>> {
    listed_files(stderr, "local changes to the following files would be overwritten")
}

/// Untracked files git refuses to lose, from its error message: they would be *removed*
/// by the checkout (tracked here, absent from the target) or *overwritten* by it (present
/// in the target). Returns the files and whether they would be removed.
fn refused_untracked(stderr: &str) -> Option<(Vec<String>, bool)> {
    if let Some(files) = listed_files(stderr, "untracked working tree files would be removed") {
        return Some((files, true));
    }
    Some((listed_files(stderr, "untracked working tree files would be")?, false))
}

/// The branch git refused to check out or update because another worktree has it, from
/// its error message: a switch says `'<branch>' is already used by worktree at '<path>'`,
/// a forced update says `cannot force update the branch '<branch>' used by worktree at
/// '<path>'`; git before 2.42 says `'<branch>' is already checked out at '<path>'`.
pub(super) fn branch_of_other_worktree(stderr: &str) -> Option<(String, String)> {
    const MARKERS: [&str; 3] =
        ["' is already used by worktree at '", "' used by worktree at '", "' is already checked out at '"];
    let (before, path) = stderr.lines().find_map(|l| MARKERS.iter().find_map(|m| l.split_once(m)))?;
    let branch = before.rsplit('\'').next()?.to_string();
    Some((branch, path.strip_suffix('\'').unwrap_or(path).to_string()))
}

pub(super) fn listed_files(stderr: &str, header: &str) -> Option<Vec<String>> {
    let mut files = Vec::new();
    let mut in_list = false;
    for line in stderr.lines() {
        if let Some(path) = line.strip_prefix('\t') {
            if in_list {
                files.push(path.to_owned());
            }
        } else {
            in_list = line.contains(header);
        }
    }
    files.sort_unstable();
    files.dedup();
    (!files.is_empty()).then_some(files)
}

pub(crate) fn checkout_with(
    r: &Repo,
    branch: &str,
    create: bool,
    options: &CheckoutOptions,
) -> IdeResult<CheckoutOutcome> {
    let branch = branch.trim();
    if branch.is_empty() {
        return Err(IdeError::invalid("branch name is empty"));
    }
    if branch.starts_with('-') {
        return Err(IdeError::invalid(format!("invalid revision '{branch}'")));
    }
    let args = match switch_plan(r, branch, create, options.diverged)? {
        SwitchPlan::Ahead { local, remote } => return Ok(CheckoutOutcome::LocalBranchAhead { local, remote }),
        SwitchPlan::Rebase { local, remote } => {
            let local = check_rev(&local)?;
            let remote = check_rev(&remote)?;
            crate::commit::preserve::save(r, "Local changes saved before checkout")?;
            let out = cli::run_raw(r.root(), &["rebase", "--end-of-options", remote, local], None)?;
            if out.code == Some(0) {
                crate::commit::preserve::restore(r)?;
                return Ok(CheckoutOutcome::Done);
            }
            crate::commit::preserve::restore(r)?;
            let files = unmerged_paths(r)?;
            if files.is_empty() {
                return Err(cli::failure(&["rebase"], &out.stderr, &out.stdout, out.code));
            }
            return Ok(CheckoutOutcome::Conflicts { files });
        }
        SwitchPlan::Switch { args, .. } => args,
    };
    switch_with(r, branch, args.iter().map(String::as_str).collect(), options)
}

pub(super) fn switch_with(
    r: &Repo,
    branch: &str,
    mut argv: Vec<&str>,
    options: &CheckoutOptions,
) -> IdeResult<CheckoutOutcome> {
    if options.mode == CheckoutMode::Force {
        argv.push("--discard-changes");
    }
    if options.ignore_other_worktrees {
        argv.push("--ignore-other-worktrees");
    }
    let out = cli::run_raw(r.root(), &argv, None)?;
    if out.code == Some(0) {
        return Ok(CheckoutOutcome::Done);
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    if let Some((branch, path)) = branch_of_other_worktree(&stderr) {
        return Ok(CheckoutOutcome::CheckedOutInWorktree { branch, path: path.into() });
    }
    if let Some((files, removed)) = refused_untracked(&stderr) {
        return Ok(CheckoutOutcome::UntrackedFiles { files, removed });
    }
    let Some(files) = overwritten_files(&stderr) else {
        return Err(cli::failure(&argv, &out.stderr, &out.stdout, out.code));
    };
    if options.mode != CheckoutMode::Smart {
        return Ok(CheckoutOutcome::LocalChanges { files });
    }
    let restored =
        crate::commit::preserve::checkout(r, &format!("Uncommitted changes before checkout of {branch}"), || {
            run(r.root(), &argv, None).map(|_| ())
        })?;
    Ok(match restored {
        Ok(files) if files.is_empty() => CheckoutOutcome::Done,
        Ok(files) => CheckoutOutcome::Conflicts { files },
        Err(error) => CheckoutOutcome::RestoreFailed { message: error.message },
    })
}

/// Undo of a history rewrite: moves HEAD from `after` back to `before`, preserving local changes.
pub(crate) fn restore_head(r: &Repo, before: &str, after: &str, branch: Option<&str>) -> IdeResult<()> {
    let check = || {
        if r.operation()?.is_some() {
            return Err(IdeError::invalid("cannot undo while a merge, rebase or cherry-pick is in progress"));
        }
        let (current, head) = r.head()?;
        if head.as_deref() != Some(after) || branch.is_some_and(|expected| current.as_deref() != Some(expected)) {
            return Err(IdeError::invalid("the branch has changed since; undo is no longer possible"));
        }
        Ok(())
    };
    check()?;
    let before = check_rev(before)?;
    let tree = |rev: &str| run(r.root(), &["rev-parse", &format!("{rev}^{{tree}}")], None).map(|o| o.stdout_str());
    if tree(before)? == tree(after)? {
        let reference = branch.map_or_else(|| "HEAD".to_owned(), |branch| format!("refs/heads/{branch}"));
        run(r.root(), &["update-ref", "-m", "undo", &reference, before, after], None)?;
    } else {
        // Reset --keep preserves the files on disk but unstages previously staged changes.
        crate::commit::preserve::around(r, "Local changes saved before undo", || {
            check()?;
            run(r.root(), &["reset", "-q", "--keep", before, "--"], None).map(|_| ())
        })?;
    }
    Ok(())
}

/// Returns to the original checkout and restores the branch that was rebased.
pub(crate) fn restore_rebase_checkout(
    r: &Repo,
    before: &str,
    after: &str,
    branch: &str,
    checkout: &HistoryTip,
) -> IdeResult<()> {
    let before = check_rev(before)?;
    let after = check_rev(after)?;
    check_local_branch(r, branch)?;
    let reference = format!("refs/heads/{branch}");
    let checkout_commit = check_rev(&checkout.commit)?;
    let switch = if let Some(name) = &checkout.branch {
        check_local_branch(r, name)?;
        if name == branch {
            return Err(IdeError::invalid("Cannot restore the checkout to the rebased branch"));
        }
        vec!["switch", "--no-guess", name.as_str()]
    } else {
        vec!["switch", "--detach", checkout_commit]
    };
    let check = || {
        let (current, tip) = r.head()?;
        if r.operation()?.is_some() || current.as_deref() != Some(branch) || tip.as_deref() != Some(after) {
            return Err(IdeError::invalid("the branch has changed since; undo is no longer possible"));
        }
        if let Some(name) = &checkout.branch {
            let tip = resolve(&r.gix()?, &format!("refs/heads/{name}"))?;
            if Some(tip) != gix::ObjectId::from_hex(checkout_commit.as_bytes()).ok() {
                return Err(IdeError::invalid("The previous branch has changed since the rebase"));
            }
        }
        Ok(())
    };
    check()?;
    crate::commit::preserve::around(r, "Local changes saved before undo", || {
        check()?;
        // A refused switch leaves both refs untouched. Update the rebased branch by its exact
        // name and expected tip after it is no longer checked out.
        run(r.root(), &switch, None)?;
        if before != after {
            if r.worktrees()?.iter().any(|tree| !tree.prunable && tree.branch.as_deref() == Some(branch)) {
                return Err(IdeError::invalid("The rebased branch is now checked out"));
            }
            run(r.root(), &["update-ref", "-m", "undo checkout and rebase", &reference, before, after], None)?;
        }
        Ok(())
    })
}

/// Switches to the local branch `name` at `tip`, a commit that was fetched: creates the branch there, or
/// fast-forwards the one that exists. `upstream`, a remote (or URL) and the full name of a ref there, is recorded
/// for a branch that has none.
pub(crate) fn switch_to_fetched(r: &Repo, name: &str, tip: &str, upstream: (&str, &str)) -> IdeResult<()> {
    check_rev(name)?;
    check_rev(tip)?;
    let output = |args: &[&str]| cli::run_raw(r.root(), args, None);
    let local = output(&["rev-parse", "-q", "--verify", &format!("refs/heads/{name}^{{commit}}")])?;
    if local.code == Some(0) {
        let at = local.stdout_str().trim().to_owned();
        let ancestor = |a: &str, b: &str| output(&["merge-base", "--is-ancestor", a, b]).map(|o| o.code == Some(0));
        let behind = at != tip && ancestor(&at, tip)?;
        if at != tip && !behind && !ancestor(tip, &at)? {
            return Err(IdeError::invalid(format!(
                "The local branch {name} has commits that the fetched one does not. Rename it, or merge the two first."
            )));
        }
        run(r.root(), &["switch", name], None)?;
        if behind {
            run(r.root(), &["merge", "--ff-only", tip], None)?;
        }
    } else {
        run(r.root(), &["switch", "--no-track", "-c", name, tip], None)?;
    }
    let setting = |key: &str| format!("branch.{name}.{key}");
    if output(&["config", "--get", &setting("merge")])?.code != Some(0) {
        run(r.root(), &["config", &setting("remote"), upstream.0], None)?;
        run(r.root(), &["config", &setting("merge"), upstream.1], None)?;
    }
    Ok(())
}
