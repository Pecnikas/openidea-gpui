//! Status read from `git status`.

use super::Entry;
use crate::api::Repo;
use crate::model::status::ChangeKind;
use crate::worktree::status::folding::{Entries, too_many_untracked};
use crate::worktree::status::in_process::{NETWORK_STAT_CONFIG, on_network};
use ide_core::ignored::IgnoredNames;
use ide_core::{CancellationToken, IdeResult};
use std::collections::{BTreeMap, HashSet};

/// Keeps `git status` from rewriting the index with refreshed stat data. Such a write is not
/// one of ours to the watcher, so it would schedule another refresh, which runs git again (#4792).
pub(super) fn read_only() -> [(&'static str, &'static std::ffi::OsStr); 1] {
    [("GIT_OPTIONAL_LOCKS", std::ffi::OsStr::new("0"))]
}

/// `-c` options for [`NETWORK_STAT_CONFIG`] when the work tree is on a network share.
fn network_args(r: &Repo) -> Vec<String> {
    if !on_network(r) {
        return Vec::new();
    }
    NETWORK_STAT_CONFIG.iter().flat_map(|(key, value)| ["-c".to_owned(), format!("{key}={value}")]).collect()
}

/// Runs `git status`; when rename detection needs a blob that cannot be fetched (Restricted Mode
/// sets `GIT_NO_LAZY_FETCH`, or the promisor remote is unreachable), retries once without it.
/// The message is stable because `cli::command` pins the C locale.
fn run_status(r: &Repo, mut args: Vec<&str>, cancel: Option<&CancellationToken>) -> IdeResult<crate::cli::Output> {
    let fallback = CancellationToken::new();
    let token = cancel.unwrap_or(&fallback);
    let out = crate::cli::run_raw_env_cancellable(r.root(), &args, None, &read_only(), token)?;
    if out.code == Some(0) {
        return Ok(out);
    }
    if String::from_utf8_lossy(&out.stderr).contains("promisor remote") {
        let at = args.iter().position(|a| *a == "status").map_or(args.len(), |i| i + 1);
        args.insert(at, "--no-renames");
        return crate::cli::run_env_cancellable(r.root(), &args, None, &read_only(), token);
    }
    Err(crate::cli::failure(&args, &out.stderr, &out.stdout, out.code))
}

#[cfg(test)]
pub(super) fn cli_status(r: &Repo, ignored: &IgnoredNames) -> IdeResult<Entries> {
    cli_status_cancellable(r, ignored, None)
}

/// `git status --porcelain=v2`: what git lists, unreadable directories skipped.
/// In Restricted Mode git compares content without the repository's clean/process
/// filters and doesn't ask submodules for their own status (which runs their config).
pub(super) fn cli_status_cancellable(
    r: &Repo,
    ignored: &IgnoredNames,
    cancel: Option<&CancellationToken>,
) -> IdeResult<Entries> {
    cli_status_paths(r, ignored, &[], cancel)
}

/// `git status` for `paths` only (empty: everything), parsed and filtered like the full one.
pub(super) fn cli_status_paths(
    r: &Repo,
    ignored: &IgnoredNames,
    paths: &[String],
    cancel: Option<&CancellationToken>,
) -> IdeResult<Entries> {
    let entries = cli_entries(r, ignored, paths, "all", cancel)?;
    if too_many_untracked(&entries) { cli_entries(r, ignored, paths, "normal", cancel) } else { Ok(entries) }
}

/// `--literal-pathspecs` keeps a `*` or `[` in a file name from being read as a pattern.
/// `untracked`: git's `--untracked-files` mode.
pub(super) fn cli_entries(
    r: &Repo,
    ignored: &IgnoredNames,
    paths: &[String],
    untracked: &str,
    cancel: Option<&CancellationToken>,
) -> IdeResult<Entries> {
    let fallback = CancellationToken::new();
    let token = cancel.unwrap_or(&fallback);
    let overrides = crate::cli::filter_overrides(r.root(), token)?;
    let mut args: Vec<&str> = overrides.iter().map(String::as_str).collect();
    let network = network_args(r);
    args.extend(network.iter().map(String::as_str));
    let mode = format!("--untracked-files={untracked}");
    args.extend(["--literal-pathspecs", "status", "--porcelain=v2", "-z", &mode]);
    if !crate::cli::execution::execution_allowed() {
        args.push("--ignore-submodules=dirty");
    }
    if !paths.is_empty() {
        args.push("--");
        args.extend(paths.iter().map(String::as_str));
    }
    let out = run_status(r, args, cancel)?;
    Ok(parse_porcelain_v2(&String::from_utf8_lossy(&out.stdout), ignored))
}

pub(super) fn parse_porcelain_v2(out: &str, ignored: &IgnoredNames) -> Entries {
    let kind = |c: u8| match c {
        b'M' | b'T' => Some(ChangeKind::Modified),
        b'A' | b'C' => Some(ChangeKind::Added),
        b'D' => Some(ChangeKind::Deleted),
        b'R' => Some(ChangeKind::Renamed),
        _ => None,
    };
    let mut map: BTreeMap<String, Entry> = BTreeMap::new();
    let mut conflicts: HashSet<String> = HashSet::new();
    let mut records = out.split('\0');
    while let Some(record) = records.next() {
        let (tag, rest) = record.split_once(' ').unwrap_or((record, ""));
        match tag {
            // `1 XY sub mH mI mW hH hI path`, `2 … Xscore path` + NUL + the original path.
            "1" | "2" => {
                let fields = if tag == "1" { 8 } else { 9 };
                let mut parts = rest.splitn(fields, ' ');
                let xy = parts.next().unwrap_or("..").as_bytes();
                let sub = parts.next();
                let Some(path) = parts.nth(fields - 3) else { continue };
                // S..U has only untracked content. The parent may still have a staged gitlink.
                let worktree = xy.get(1).copied().filter(|&c| c != b'M' || sub != Some("S..U")).and_then(kind);
                let e = map.entry(path.to_owned()).or_default();
                e.staged = xy.first().copied().and_then(kind);
                // Intent to add shows as `.A`. Git pairs an intent-to-add file with a deleted one
                // as a worktree rename (`.R`), which gitoxide (worktree renames off) reports as
                // an addition and a deletion. The deleted source may get its own record too.
                e.unstaged = match worktree {
                    Some(ChangeKind::Renamed) => Some(ChangeKind::Added),
                    other => other.or(e.unstaged),
                };
                if tag == "2" {
                    let from = records.next().unwrap_or_default();
                    if e.staged == Some(ChangeKind::Renamed) {
                        e.renamed_from = Some(from.to_owned());
                    }
                    if worktree == Some(ChangeKind::Renamed) {
                        map.entry(from.to_owned()).or_default().unstaged = Some(ChangeKind::Deleted);
                    }
                }
            }
            // `u XY sub m1 m2 m3 mW h1 h2 h3 path`
            "u" => {
                if let Some(path) = rest.splitn(10, ' ').nth(9) {
                    conflicts.insert(path.to_owned());
                    map.entry(path.to_owned()).or_default().unstaged = Some(ChangeKind::Conflicted);
                }
            }
            "?" if !rest.is_empty() && !ignored.is_ignored_path(rest) => {
                map.entry(rest.to_owned()).or_default().unstaged = Some(ChangeKind::Untracked);
            }
            _ => {}
        }
    }
    (map, conflicts)
}
