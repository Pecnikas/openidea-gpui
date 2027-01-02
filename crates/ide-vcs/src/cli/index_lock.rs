//! Waiting for another process that holds the index lock.

use super::{Output, add_args, command};
use crate::cli::capture::{StdoutSink, capture_with_stdout};
use crate::cli::errors::subcommand;
use crate::cli::session::CommandSession;
use ide_core::{CancellationToken, IdeResult};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// How long a write to the index waits for another process to release `index.lock`.
pub(crate) const INDEX_LOCK_WAIT: Duration = Duration::from_secs(2);

/// git reporting that it could not replace `.git/index`: on Windows the file cannot be
/// renamed over while another process still has it open, which is no `index.lock` conflict.
pub(super) const INDEX_WRITE_BLOCKED: &str = "fatal: Could not write new index file.";

/// The builtins that `retryable_index_conflict` leaves out because they may have done work when the lock fails.
pub(super) fn writes_index_unretried(args: &[&str]) -> bool {
    matches!(
        subcommand(args),
        "commit"
            | "update-index"
            | "merge"
            | "rebase"
            | "stash"
            | "cherry-pick"
            | "revert"
            | "am"
            | "pull"
            | "restore"
            | "checkout"
            | "apply"
            | "read-tree"
    )
}

/// Streaming commands are never retried, so every one that takes `index.lock` waits for a write-back of ours.
pub(super) fn writes_index_streaming(args: &[&str]) -> bool {
    writes_index_unretried(args) || matches!(subcommand(args), "reset" | "switch" | "add" | "rm")
}

pub(super) fn gate(root: &Path, writes: bool) -> Option<crate::cli::index_writes::IndexCommand> {
    let index = index_file(root).filter(|_| writes)?;
    Some(crate::cli::index_writes::IndexCommand::begin(&index))
}

pub(super) fn retryable_index_conflict(args: &[&str], out: &Output) -> bool {
    // These builtins take the index lock before changing the index, worktree or refs.
    // switch folds post-checkout hook failures to exit 1, unlike checkout/restore
    // path operations, whose hooks can return 128 after files have already changed.
    // Keep commit, update-index, merge, rebase, stash and streaming operations out:
    // a lock error there can follow partial work. Interactive modes are excluded too.
    let args = args.strip_prefix(&["--literal-pathspecs"]).unwrap_or(args);
    let Some((sub, options)) = args.split_first() else { return false };
    let flags = || options.iter().take_while(|arg| **arg != "--");
    // `restore --staged` alone changes only the index, like reset; restoring files does not.
    let unstage = *sub == "restore"
        && flags().any(|arg| matches!(*arg, "--staged" | "-S"))
        && !flags().any(|arg| matches!(*arg, "--worktree" | "-W"));
    if !(matches!(*sub, "switch" | "add" | "rm" | "reset") || unstage)
        || options
            .iter()
            .take_while(|arg| **arg != "--")
            .any(|arg| matches!(*arg, "-p" | "--patch" | "-i" | "--interactive" | "-e" | "--edit" | "--soft"))
        || out.code != Some(128)
        || !out.stdout.is_empty()
    {
        return false;
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let Some(first) = stderr.lines().next() else { return false };
    if let Some(path) = first.strip_prefix("fatal: Unable to create '") {
        return path
            .strip_suffix("': File exists.")
            .is_some_and(|path| path.ends_with("/index.lock") || path.ends_with("\\index.lock"));
    }
    // `.git/index` keeps its previous entries when the new file could not replace it, so
    // rerunning is safe for the builtins that take the lock before changing anything.
    // switch may already have updated the worktree by then, and `rm` without `--cached`
    // has deleted the files before it writes the index.
    if first == INDEX_WRITE_BLOCKED {
        return match *sub {
            "switch" => false,
            "rm" => options.contains(&"--cached"),
            _ => true,
        };
    }
    false
}

pub(super) fn run_raw_env_once(
    root: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    env: &[(&str, &std::ffi::OsStr)],
    cancel: &CancellationToken,
) -> IdeResult<Output> {
    let mut cmd = command(root)?;
    for (k, v) in env {
        cmd.env(k, v);
    }
    add_args(&mut cmd, args);
    tracing::debug!(?args, "git");
    let started = std::time::Instant::now();
    let refresh = IndexRefresh::before(root, args, env);
    let mut session = CommandSession::start(&mut cmd);
    // Uncapped: a mutating command's output is its result.
    let mut out =
        capture_with_stdout(cmd, stdin, cancel, StdoutSink::Buffer { max: usize::MAX }, usize::MAX, true, "git")?;
    tracing::debug!(?args, code = ?out.code, ms = started.elapsed().as_millis() as u64, "git ended");
    session.finish(out.code == Some(0), &String::from_utf8_lossy(&out.stderr));
    refresh.after();
    if diffs_outside_a_repository(args, &out)
        && let Some(reason) = untrusted(root, env)
    {
        out = Output { stdout: Vec::new(), stderr: reason, code: Some(128) };
    }
    Ok(out)
}

/// `git diff` that found no repository and fell back to comparing two paths (`--no-index`), whose
/// usage then rejects the repository options (`unknown option 'cached'`).
fn diffs_outside_a_repository(args: &[&str], out: &Output) -> bool {
    subcommand(args) == "diff"
        && !args.contains(&"--no-index")
        && out.code == Some(129)
        && String::from_utf8_lossy(&out.stderr).contains("git diff --no-index")
}

/// Git's own explanation when it doesn't trust the repository at `root` (owned by another user,
/// not listed in `safe.directory`): commands that need a repository stop with it, but `git diff`
/// treats the folder as no repository at all.
fn untrusted(root: &Path, env: &[(&str, &std::ffi::OsStr)]) -> Option<Vec<u8>> {
    let mut cmd = command(root).ok()?;
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd.args(["rev-parse", "--git-dir"]).stdin(Stdio::null()).output().ok()?;
    (!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("dubious ownership")).then_some(out.stderr)
}

/// `git diff` against the working tree rewrites the index when it meets files whose stat data
/// is stale (`diff.autoRefreshIndex`), even under `--no-optional-locks`. Like status's
/// write-back, that is a side effect of reading: recorded as ours, watchers don't report it as
/// a repository change. Otherwise a view that re-reads on repository changes re-triggers itself,
/// endlessly where git and gix disagree on stat data (Windows, #4792).
pub(super) struct IndexRefresh(Option<(PathBuf, crate::cli::index_writes::Stamp)>);

impl IndexRefresh {
    pub(super) fn before(root: &Path, args: &[&str], env: &[(&str, &std::ffi::OsStr)]) -> Self {
        let reads_worktree = subcommand(args) == "diff"
            && !args.iter().any(|a| matches!(*a, "--cached" | "--staged" | "--no-index"))
            && !env.iter().any(|(k, _)| *k == "GIT_INDEX_FILE");
        Self(reads_worktree.then(|| index_file(root)).flatten().map(|index| {
            let stamp = crate::cli::index_writes::stamp(&index);
            (index, stamp)
        }))
    }

    pub(super) fn after(self) {
        if let Some((index, stamp)) = self.0
            && !stamp.still_holds(&index)
        {
            crate::cli::index_writes::lock().record(&index);
        }
    }
}

/// The index of the working tree at `root`: `.git/index`, or a linked worktree's own index
/// in the gitdir its `.git` file names.
fn index_file(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git.join("index"));
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let dir = Path::new(text.trim().strip_prefix("gitdir:")?.trim());
    Some(root.join(dir).join("index"))
}
