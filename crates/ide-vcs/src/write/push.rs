//! Pushing, and why it was refused.

use super::check_rev;
use crate::api::Repo;
use crate::cli;
use crate::cli::run;
use crate::model::commit::{PushBranchOptions, PushTags};
use crate::remote::push_report;
use crate::repo::gx;
use crate::write::update::{push_remote, renamed_upstream};
use gix::bstr::ByteSlice;
use ide_core::error::{ErrorData, PushDivergence, PushRefStatus, PushReport};
use ide_core::{CancellationToken, IdeError, IdeResult};
use std::path::Path;

pub(crate) fn delete_remote_branch(
    r: &Repo,
    branch: &str,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    let repo = r.gix()?;
    let names: Vec<String> = repo.remote_names().iter().map(|n| n.to_string()).collect();
    // Longest matching remote name wins (remotes may contain '/').
    let (remote, name) = names
        .iter()
        .filter_map(|remote| branch.strip_prefix(remote.as_str())?.strip_prefix('/').map(|n| (remote.as_str(), n)))
        .max_by_key(|(remote, _)| remote.len())
        .ok_or_else(|| IdeError::invalid(format!("'{branch}' is not a remote branch")))?;
    if name.is_empty() || name.starts_with('-') || name == "HEAD" {
        return Err(IdeError::invalid(format!("invalid remote branch '{branch}'")));
    }
    let reference = format!("refs/heads/{name}");
    let missing = format!("error: unable to delete '{reference}': remote ref does not exist");
    let result =
        cli::run_streaming(r.root(), &["push", "--progress", "--delete", "--", remote, &reference], cancel, on_output);
    match result {
        Err(error) if error.message.lines().any(|line| line == missing) => {
            // Another repository may have just deleted the branch from the same remote.
            cli::run_streaming(r.root(), &["remote", "prune", "--", remote], cancel, on_output)
        }
        result => result,
    }
}

pub(crate) fn push(
    r: &Repo,
    o: crate::model::commit::PushOptions,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<PushReport> {
    let mut args: Vec<String> = vec!["push".into(), "--progress".into(), "--porcelain".into()];
    args.extend(force_args(o.force, o.force_with_lease, o.no_verify));
    if o.tags == Some(PushTags::CurrentBranch) {
        args.push("--follow-tags".into());
    }
    let remote = if o.set_upstream {
        let repo = r.gix()?;
        let head =
            repo.head_name().map_err(gx)?.ok_or_else(|| IdeError::invalid("cannot set upstream: HEAD is detached"))?;
        let short = head.as_ref().shorten().to_str_lossy().into_owned();
        let remote = repo
            .branch_remote_name(short.as_str(), gix::remote::Direction::Push)
            .map(|n| n.as_bstr().to_str_lossy().into_owned())
            .or_else(|| {
                let names = repo.remote_names();
                if names.iter().any(|n| n.as_ref() as &[u8] == b"origin") {
                    Some("origin".to_string())
                } else {
                    names.iter().next().map(|n| n.to_string())
                }
            })
            .ok_or_else(|| IdeError::invalid("no remote configured"))?;
        let remote = check_rev(&remote)?.to_owned();
        let short = check_rev(&short)?.to_owned();
        args.extend(["--set-upstream".into(), "--end-of-options".into(), remote.clone(), short]);
        Some(remote)
    } else if let Some((upstream_remote, target)) = renamed_upstream(r)? {
        let upstream_remote = check_rev(&upstream_remote)?.to_owned();
        let target = check_rev(&target)?;
        args.extend(["--end-of-options".into(), upstream_remote.clone(), format!("HEAD:{target}")]);
        Some(upstream_remote)
    } else if !o.force && !o.force_with_lease {
        push_remote(r).ok()
    } else {
        None
    };
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut report = PushReport::new(remote.clone().or_else(|| push_remote(r).ok()));
    if let Err(mut error) = push_report::run(&mut report, r.root(), &argv, cancel, on_output) {
        if !o.force
            && !o.force_with_lease
            && let Some(rejection) =
                remote.as_deref().and_then(|remote| tracked_push_rejection(r, remote, &error, cancel))
        {
            error.data = Some(rejection);
        }
        return Err(error);
    }
    push_all_tags(&mut report, r, o.tags, o.no_verify, cancel, on_output)?;
    Ok(report)
}

fn tracked_push_rejection(r: &Repo, remote: &str, error: &IdeError, cancel: &CancellationToken) -> Option<ErrorData> {
    let report = match &error.data {
        // A previous push URL may have accepted the branch itself. In that case the
        // result needs review instead of an automatic update and retry.
        Some(ErrorData::PushPartiallyApplied { report })
            if report
                .refs
                .iter()
                .all(|r| r.status == PushRefStatus::UpToDate || r.reference.starts_with("refs/tags/")) =>
        {
            Some(report)
        }
        None => None,
        _ => return None,
    };
    let mut rejected = error.message.lines().filter_map(|line| line.strip_prefix("!\t"));
    let (refs, reason) = rejected.next()?.split_once('\t')?;
    let known = reason == "[rejected] (non-fast-forward)";
    if (!known && reason != "[rejected] (fetch first)") || rejected.next().is_some() {
        return None;
    }
    let (source_ref, target_ref) = refs.split_once(':')?;
    let target = target_ref.strip_prefix("refs/heads/")?;
    let repo = r.gix().ok()?;
    let head = repo.head_name().ok()??;
    let head_ref = head.as_bstr().to_str_lossy();
    if source_ref != head_ref && source_ref != "HEAD" {
        return None;
    }
    let source = head.as_ref().shorten().to_str_lossy().into_owned();
    if branch_upstream(r, &source)? != (remote.to_owned(), target.to_owned()) {
        return None;
    }
    let tracking = crate::repo::refs::upstream_of(&repo, head.as_ref());
    let divergence = tracking
        .as_ref()
        .filter(|_| known)
        .and_then(|(_, tip)| push_divergence(r, &repo, &source, remote, target, *tip, cancel))
        .map(Box::new);
    let upstream = tracking.map_or_else(|| format!("{remote}/{target}"), |(name, _)| name);
    Some(ErrorData::PushRejected { source, upstream, divergence, report: report.cloned() })
}

pub(crate) fn push_selected(
    r: &Repo,
    selection: &crate::PushSelection,
    inspected: Option<&crate::PushInspection>,
    options: crate::model::commit::PushOptions,
    cancel: &CancellationToken,
    out: &dyn Fn(String),
) -> IdeResult<PushReport> {
    let (source_ref, target, tip) = selection.refs(r, cancel)?;
    let urls = crate::commit::ops::remote_push_urls(r, &selection.remote, cancel)?;
    let mut args = vec!["push".to_string(), "--progress".into(), "--porcelain".into()];
    let mut pinned = false;
    if inspected.is_some_and(|review| review.local_tip != tip) {
        return Err(IdeError::invalid(
            "Push source or destination changed. Open Push again to review the current branches.",
        ));
    }
    let expected = if options.force_with_lease { inspected } else { None };
    if let Some(expected) = expected {
        if expected.state == crate::PushTargetState::FetchRequired {
            return Err(IdeError::invalid("Fetch the remote commits before force pushing."));
        }
        if let Some(remote_tip) = expected.remote_tip.as_ref() {
            if urls.len() != 1
                || (!remote_tip.is_empty()
                    && (remote_tip.len() != tip.len() || !remote_tip.bytes().all(|b| b.is_ascii_hexdigit())))
            {
                return Err(IdeError::invalid(
                    "Push source or destination changed. Open Push again to review the current branches.",
                ));
            }
            args.push(format!("--force-with-lease={target}:{remote_tip}"));
            pinned = true;
        }
    }
    if !pinned
        && !options.force
        && selection.branch.is_none()
        && inspected.is_some_and(|review| review.remote_checked && review.remote_tip.as_deref() == Some(""))
    {
        // This destination was shown as a new branch. Refuse a concurrent creation.
        args.push(format!("--force-with-lease={target}:"));
        pinned = true;
    }
    let force = options.force && !pinned;
    if options.force_with_lease && !pinned && !force {
        args.push(format!("--force-with-lease={target}"));
    }
    if options.no_verify {
        args.push("--no-verify".into());
    }
    let set_upstream =
        options.set_upstream && source_ref.is_some() && selection.revision.is_none() && !selection.special_ref;
    if set_upstream {
        args.push("--set-upstream".into());
    }
    if let Some(tags) = options.tags {
        args.push(push_tags_arg(tags).into());
    }
    let source = if selection.revision.is_some() || (pinned && !set_upstream) {
        tip.as_str()
    } else {
        source_ref.as_deref().unwrap_or(&tip)
    };
    // Force applies to the selected destination only, even when tags travel with it.
    let prefix = if force { "+" } else { "" };
    args.extend(["--".into(), selection.remote.clone(), format!("{prefix}{source}:{target}")]);
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut report = PushReport::new(Some(selection.remote.clone()));
    if let Err(mut error) = push_report::run(&mut report, r.root(), &argv, cancel, out) {
        if !options.force
            && !options.force_with_lease
            && selection.revision.is_none()
            && let Some(rejection) = tracked_push_rejection(r, &selection.remote, &error, cancel)
        {
            error.data = Some(rejection);
        }
        return Err(error);
    }
    Ok(report)
}

fn push_divergence(
    r: &Repo,
    repo: &gix::Repository,
    source: &str,
    remote: &str,
    target: &str,
    tip: gix::ObjectId,
    cancel: &CancellationToken,
) -> Option<PushDivergence> {
    if crate::commit::ops::remote_push_urls(r, remote, cancel).ok()?.len() != 1 {
        return None;
    }
    let local_tip = repo.head_id().ok()?.to_string();
    let remote_tip = tip.to_string();
    let range = format!("{local_tip}...{remote_tip}");
    let counts = cli::run_cancellable(r.root(), &["rev-list", "--left-right", "--count", &range], cancel).ok()?;
    let counts = counts.stdout_str();
    let (local, incoming) = counts.trim().split_once('\t')?;
    let remote_commits: u32 = incoming.parse().ok()?;
    (local.parse::<u32>().ok()? > 0 && remote_commits > 0).then(|| PushDivergence {
        source: source.to_owned(),
        remote: remote.to_owned(),
        target: target.to_owned(),
        local_tip,
        remote_tip,
        remote_commits,
    })
}

pub(crate) fn force_push_rejected(
    r: &Repo,
    divergence: &PushDivergence,
    tags: Option<PushTags>,
    no_verify: bool,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<PushReport> {
    let PushDivergence { source, remote, target, local_tip, remote_tip, .. } = divergence;
    let (head, tip) = r.head()?;
    if head.as_ref() != Some(source)
        || tip.as_ref() != Some(local_tip)
        || branch_upstream(r, source).as_ref() != Some(&(remote.clone(), target.clone()))
        || crate::commit::ops::remote_push_urls(r, remote, cancel)?.len() != 1
        || remote_tip.len() != local_tip.len()
        || !remote_tip.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(IdeError::invalid(
            "Push source or destination changed. Open Push again to review the current branches.",
        ));
    }
    let target = format!("refs/heads/{target}");
    let lease = format!("--force-with-lease={target}:{remote_tip}");
    let refspec = format!("{local_tip}:{target}");
    let mut args = vec!["push", "--progress", "--porcelain", &lease];
    if no_verify {
        args.push("--no-verify");
    }
    if let Some(tags) = tags {
        args.push(push_tags_arg(tags));
    }
    args.extend(["--", remote, &refspec]);
    let mut report = PushReport::new(Some(remote.clone()));
    push_report::run(&mut report, r.root(), &args, cancel, on_output)?;
    Ok(report)
}

fn push_tags_arg(tags: PushTags) -> &'static str {
    match tags {
        PushTags::All => "--tags",
        PushTags::CurrentBranch => "--follow-tags",
    }
}

fn push_all_tags(
    report: &mut PushReport,
    r: &Repo,
    tags: Option<PushTags>,
    no_verify: bool,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<()> {
    if tags == Some(PushTags::All) {
        let remote = report
            .remote
            .clone()
            .map_or_else(|| push_remote(r), Ok)
            .map_err(|e| push_report::with_partial_push(e, report))?;
        let mut args = vec!["push", "--progress", "--porcelain"];
        if no_verify {
            args.push("--no-verify");
        }
        args.extend(["--tags", "--", remote.as_str()]);
        push_report::run(report, r.root(), &args, cancel, on_output)?;
    }
    Ok(())
}

/// `--force` / `--force-with-lease` and `--no-verify` of a push.
fn force_args(force: bool, force_with_lease: bool, no_verify: bool) -> Vec<String> {
    let mut args = Vec::new();
    if force {
        args.push("--force".into());
    } else if force_with_lease {
        args.push("--force-with-lease".into());
    }
    if no_verify {
        args.push("--no-verify".into());
    }
    args
}

pub(crate) fn has_hook(r: &Repo, name: &str) -> IdeResult<bool> {
    if name.is_empty() || name.contains(['/', '\\']) {
        return Err(IdeError::invalid(format!("invalid hook name '{name}'")));
    }
    let path = run(r.root(), &["rev-parse", "--git-path", &format!("hooks/{name}")], None)?.stdout_str();
    let path = r.root().join(path.trim());
    let Ok(meta) = std::fs::metadata(&path) else { return Ok(false) };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        Ok(meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    Ok(meta.is_file())
}

/// Remote and branch name a local branch pulls from (`branch.<b>.remote` / `.merge`).
pub(crate) fn branch_upstream(r: &Repo, branch: &str) -> Option<(String, String)> {
    let get = |key: &str| {
        let out = cli::run_raw(r.root(), &["config", "--get", key], None).ok()?;
        let v = out.stdout_str().trim().to_string();
        (out.code == Some(0) && !v.is_empty()).then_some(v)
    };
    let remote = get(&format!("branch.{branch}.remote"))?;
    let merge = get(&format!("branch.{branch}.merge"))?;
    let name = merge.strip_prefix("refs/heads/").unwrap_or(&merge).to_string();
    (remote != ".").then_some((remote, name))
}

pub(super) fn check_local_branch(r: &Repo, branch: &str) -> IdeResult<()> {
    let branch = check_rev(branch)?;
    run(r.root(), &["show-ref", "--verify", "--quiet", &format!("refs/heads/{branch}")], None)
        .map(|_| ())
        .map_err(|_| IdeError::invalid(format!("'{branch}' is not a local branch")))
}

pub(crate) fn require_checked_out_branch(root: &Path, branch: &str, cancel: &CancellationToken) -> IdeResult<()> {
    let actual = cli::run_cancellable_raw(root, &["symbolic-ref", "-q", "HEAD"], cancel)?;
    if actual.stdout_str().trim().strip_prefix("refs/heads/") == Some(branch) {
        return Ok(());
    }
    Err(IdeError::invalid(format!("Branch '{branch}' is no longer checked out")))
}

/// Pushes local `branch` (or only up to `opts.revision`) to its upstream; a branch
/// without one goes to the default remote under the same name and, when pushed whole,
/// gets it as upstream.
pub(crate) fn push_branch(
    r: &Repo,
    branch: &str,
    opts: PushBranchOptions<'_>,
    cancel: &CancellationToken,
    on_output: &dyn Fn(String),
) -> IdeResult<PushReport> {
    let PushBranchOptions {
        revision,
        target,
        remote: remote_override,
        force_with_lease,
        force,
        set_upstream,
        no_verify,
    } = opts;
    check_local_branch(r, branch)?;
    let remote_override = remote_override.map(str::trim).filter(|s| !s.is_empty());
    let (remote, mut name, untracked) = match (remote_override, branch_upstream(r, branch)) {
        // An explicit remote keeps the upstream's branch name but pushes elsewhere.
        (Some(remote), Some((_, name))) => (check_rev(remote)?.to_string(), name, false),
        (Some(remote), None) => (check_rev(remote)?.to_string(), branch.to_string(), revision.is_none()),
        (None, Some((remote, name))) => (remote, name, false),
        (None, None) => (push_remote(r)?, branch.to_string(), revision.is_none()),
    };
    if let Some(t) = target.map(str::trim).filter(|t| !t.is_empty()) {
        let valid =
            !t.starts_with('-') && cli::run_raw(r.root(), &["check-ref-format", "--branch", t], None)?.code == Some(0);
        if !valid {
            return Err(IdeError::invalid(format!("'{t}' is not a valid branch name")));
        }
        name = t.to_string();
    }
    let target = name;
    let source = match revision {
        Some(rev) => check_rev(rev)?.to_string(),
        None => format!("refs/heads/{branch}"),
    };
    let mut args: Vec<String> = vec!["push".into(), "--progress".into(), "--porcelain".into()];
    args.extend(force_args(force, force_with_lease, no_verify));
    if untracked || (set_upstream && revision.is_none()) {
        args.push("--set-upstream".into());
    }
    let mut report = PushReport::new(Some(remote.clone()));
    args.extend(["--".into(), remote, format!("{source}:refs/heads/{target}")]);
    let argv: Vec<&str> = args.iter().map(String::as_str).collect();
    push_report::run(&mut report, r.root(), &argv, cancel, on_output)?;
    Ok(report)
}
